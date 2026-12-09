//! An agent's lifecycle beyond create and update: saved versions (list,
//! show, diff, restore), clone, starter templates, instruction assistance,
//! dry runs and run replay.
//!
//! Routes: agent builder lifecycle_api.py (`/v1/agents/{id}/versions…`,
//! `/clone`, `/v1/agent-templates…`, `/v1/agents/instruction-assist`,
//! `/dry-run`, `/runs/{run}/replay`); bodies from lifecycle_schemas.py;
//! called as the web app's agentUtils.js does.

use std::time::Duration;

use anyhow::{bail, Result};
use owo_colors::OwoColorize;
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{AgentTemplatesAction, AgentVersionsAction};
use crate::cmd::agent_api::{agent_path, joined, next_step, tag_map, AGENTS};
use crate::cmd::{confirm, read_text_arg, seg, Runtime};
use crate::output::{self, OutputFormat};

const VERSION_COLUMNS: &[&str] = &[
    "version",
    "savedBy",
    "savedAt",
    "approvalStatus",
    "isPublished",
    "isCurrent",
];
const TEMPLATE_COLUMNS: &[&str] = &["key", "name", "description", "tools"];
/// The agent builder's page size for versions (routers/common.py `Limit`).
const DEFAULT_VERSION_PAGE: usize = 20;
const MAX_VERSION_PAGE: usize = 100;
/// A dry run or replay answers when the whole run has finished, so it is
/// held open far longer than gz's usual request timeout.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Instruction assistance is one model call.
const ASSIST_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const NONE_TEXT: &str = "(none)";

pub async fn versions(rt: &Runtime, action: &AgentVersionsAction) -> Result<()> {
    match action {
        AgentVersionsAction::List { id, offset } => list_versions(rt, id, *offset).await,
        AgentVersionsAction::Show { id, version } => {
            let saved = get(rt, &version_path(id, *version, ""))
                .await
                .map_err(|err| next_step(err, 404, &versions_hint(id)))?;
            rt.show(saved).await
        }
        AgentVersionsAction::Diff {
            id,
            version,
            against,
        } => {
            let query: Vec<(String, String)> = against
                .iter()
                .map(|other| ("against".to_string(), other.to_string()))
                .collect();
            let diff = rt
                .http
                .request_json(
                    AGENTS,
                    Method::GET,
                    &version_path(id, *version, "/diff"),
                    &query,
                    None,
                )
                .await
                .map_err(|err| next_step(err, 404, &versions_hint(id)))?;
            if rt.format != OutputFormat::Table {
                return rt.show(diff).await;
            }
            print!("{}", diff_text(&diff, against.is_none()));
            Ok(())
        }
        AgentVersionsAction::Restore {
            id,
            version,
            expected_version,
        } => {
            let mut body = json!({});
            if let Some(expected) = expected_version {
                body["expectedVersion"] = json!(expected);
            }
            let agent = send(rt, &version_path(id, *version, "/restore"), body)
                .await
                .map_err(|err| next_step(err, 409, &versions_hint(id)))?;
            show_draft(
                rt,
                agent,
                &format!("version {version} restored as a new draft"),
            )
        }
    }
}

/// `gz agents clone`: `AgentClone` (lifecycle_schemas.py).
pub async fn clone(
    rt: &Runtime,
    id: &str,
    copy: &NewAgent<'_>,
    from_version: Option<u32>,
) -> Result<()> {
    let mut body = copy.body()?;
    if let Some(version) = from_version {
        body["version"] = json!(version);
    }
    let agent = send(rt, &agent_path(id, "/clone"), body)
        .await
        .map_err(|err| next_step(err, 404, &versions_hint(id)))?;
    show_draft(rt, agent, &format!("{id} copied"))
}

pub async fn templates(rt: &Runtime, action: &AgentTemplatesAction) -> Result<()> {
    match action {
        AgentTemplatesAction::List => {
            let catalog = get(rt, "/v1/agent-templates").await?;
            if rt.format != OutputFormat::Table {
                return rt.show(catalog).await;
            }
            rt.show_columns(&template_rows(&catalog), TEMPLATE_COLUMNS)
        }
        AgentTemplatesAction::Show { key } => {
            let catalog = get(rt, "/v1/agent-templates").await?;
            rt.show(template_named(&catalog, key)?).await
        }
        AgentTemplatesAction::Create {
            key,
            name,
            description,
            tags,
            new_id,
        } => {
            let agent = NewAgent {
                name,
                description: description.as_deref(),
                tags,
                id: new_id.as_deref(),
            };
            let path = format!("/v1/agent-templates/{}/agents", seg(key));
            let created = send(rt, &path, agent.body()?).await.map_err(|err| {
                next_step(err, 404, "See the templates: gz agents templates list")
            })?;
            show_draft(rt, created, &format!("{name} created from {key}"))
        }
    }
}

/// `gz agents assist-instructions`: `AgentInstructionAssist`.
pub async fn assist(
    rt: &Runtime,
    goal: Option<&str>,
    instructions: Option<&str>,
    tools: &[String],
) -> Result<()> {
    let mut body = json!({"tools": tools});
    if let Some(goal) = goal {
        body["goal"] = json!(read_text_arg(goal)?.trim());
    }
    if let Some(instructions) = instructions {
        body["instructions"] = json!(read_text_arg(instructions)?.trim());
    }
    let reply = rt
        .http
        .request_json_timeout(
            AGENTS,
            Method::POST,
            "/v1/agents/instruction-assist",
            Some(body),
            ASSIST_TIMEOUT,
        )
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let Some(suggestion) = reply["suggestion"].as_str() else {
        bail!("the agent builder returned no suggestion; try again");
    };
    println!("{}", suggestion.trim_end());
    output::info(
        "nothing was saved · apply it with gz agents update <agent> --data '{\"instructions\": …}'",
    );
    Ok(())
}

/// `gz agents dry-run`: `AgentDryRun`.
pub async fn dry_run(rt: &Runtime, id: &str, message: &str) -> Result<()> {
    let body = json!({"message": read_text_arg(message)?});
    let result = preview(rt, &agent_path(id, "/dry-run"), body).await?;
    show_preview(rt, &result)
}

/// How a replay runs.
pub struct ReplayOptions {
    pub current_draft: bool,
    pub for_real: bool,
    pub yes: bool,
}

/// `gz agents replay`: `AgentRunReplay`; a dry run unless `for_real`.
pub async fn replay(rt: &Runtime, id: &str, run: &str, options: &ReplayOptions) -> Result<()> {
    if options.for_real {
        confirm(
            options.yes,
            &format!("Replay run {run} for real? Its tools run again and repeat what they changed"),
        )?;
    }
    let body = json!({"dryRun": !options.for_real, "useCurrentDraft": options.current_draft});
    let path = agent_path(id, &format!("/runs/{}/replay", seg(run)));
    let result = preview(rt, &path, body).await.map_err(|err| {
        next_step(
            err,
            404,
            &format!("See the agent's runs: gz agents runs {id}"),
        )
    })?;
    show_preview(rt, &result)
}

/// A new agent's name, description, tags and optional id, shared by clone
/// and create-from-template.
pub struct NewAgent<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub tags: &'a [String],
    pub id: Option<&'a str>,
}

impl NewAgent<'_> {
    fn body(&self) -> Result<Value> {
        let mut body = json!({"name": self.name});
        if let Some(description) = self.description {
            body["description"] = json!(description);
        }
        if !self.tags.is_empty() {
            body["tags"] = tag_map(self.tags)?;
        }
        if let Some(id) = self.id {
            body["id"] = json!(id);
        }
        Ok(body)
    }
}

async fn get(rt: &Runtime, path: &str) -> Result<Value> {
    rt.http
        .request_json(AGENTS, Method::GET, path, &[], None)
        .await
}

async fn send(rt: &Runtime, path: &str, body: Value) -> Result<Value> {
    rt.http
        .request_json(AGENTS, Method::POST, path, &[], Some(body))
        .await
}

async fn preview(rt: &Runtime, path: &str, body: Value) -> Result<Value> {
    rt.http
        .request_json_timeout(AGENTS, Method::POST, path, Some(body), PREVIEW_TIMEOUT)
        .await
}

fn version_path(id: &str, version: u32, rest: &str) -> String {
    agent_path(id, &format!("/versions/{version}{rest}"))
}

fn versions_hint(id: &str) -> String {
    format!("See the saved versions: gz agents versions list {id}")
}

async fn list_versions(rt: &Runtime, id: &str, offset: Option<u32>) -> Result<()> {
    let limit = rt
        .limit
        .unwrap_or(DEFAULT_VERSION_PAGE)
        .min(MAX_VERSION_PAGE);
    let mut query = vec![("limit".to_string(), limit.to_string())];
    if let Some(offset) = offset {
        query.push(("offset".to_string(), offset.to_string()));
    }
    let page = rt
        .http
        .request_json(
            AGENTS,
            Method::GET,
            &agent_path(id, "/versions"),
            &query,
            None,
        )
        .await?;
    rt.show_columns(&page, VERSION_COLUMNS)?;
    if rt.format == OutputFormat::Table {
        let shown = page["items"].as_array().map_or(0, Vec::len);
        let start = offset.unwrap_or(0) as usize;
        let total = page["total"].as_u64().unwrap_or_default() as usize;
        if start + shown < total {
            output::info(&format!(
                "{shown} of {total} · next page: gz agents versions list {id} --offset {}",
                start + shown
            ));
        }
    }
    Ok(())
}

/// An agent the server saved as a draft: what happened, then where it is
/// and how it goes live.
fn show_draft(rt: &Runtime, agent: Value, done: &str) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&agent, rt.format, rt.limit);
    }
    let id = agent["id"].as_str().unwrap_or_default();
    output::success(&format!(
        "{done}: {} ({id}) is now at version {}",
        agent["name"].as_str().unwrap_or_default(),
        agent["version"]
    ));
    output::info(&format!(
        "a draft serves no one until approved · gz agents submit-approval {id}"
    ));
    Ok(())
}

fn template_rows(catalog: &Value) -> Value {
    let rows = catalog["items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    json!({
                        "key": item["key"],
                        "name": item["name"],
                        "description": item["description"],
                        "tools": joined(&item["tools"]),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Value::Array(rows)
}

fn template_named(catalog: &Value, key: &str) -> Result<Value> {
    let items = catalog["items"].as_array().cloned().unwrap_or_default();
    if let Some(found) = items.iter().find(|item| item["key"] == key) {
        return Ok(found.clone());
    }
    let keys: Vec<&str> = items
        .iter()
        .filter_map(|item| item["key"].as_str())
        .collect();
    bail!("no agent template '{key}'; templates: {}", keys.join(", "))
}

/// `{fromVersion, toVersion, changes: [{path, before, after}]}` as text: each
/// changed field, then its lines taken out (-) and put in (+).
fn diff_text(diff: &Value, to_draft: bool) -> String {
    let to = if to_draft {
        format!("version {} (current draft)", diff["toVersion"])
    } else {
        format!("version {}", diff["toVersion"])
    };
    let from = format!("version {}", diff["fromVersion"]);
    let changes = diff["changes"].as_array().cloned().unwrap_or_default();
    if changes.is_empty() {
        return format!("{from} and {to} are the same\n");
    }
    let mut text = format!(
        "{} field{} changed from {from} to {to}\n",
        changes.len(),
        if changes.len() == 1 { "" } else { "s" }
    );
    for change in &changes {
        let path = change["path"].as_str().unwrap_or("?");
        text.push_str(&format!("\n{}\n", path.bold()));
        text.push_str(&field_diff(&change["before"], &change["after"]));
    }
    text
}

/// One field's change, line by line, so a long instruction shows only the
/// lines that differ.
fn field_diff(before: &Value, after: &Value) -> String {
    let before = value_text(before);
    let after = value_text(after);
    let lines = similar::TextDiff::from_lines(&before, &after);
    let mut text = String::new();
    for change in lines.iter_all_changes() {
        let line = change.value().trim_end_matches('\n');
        let shown = match change.tag() {
            similar::ChangeTag::Delete => format!("  - {line}").red().to_string(),
            similar::ChangeTag::Insert => format!("  + {line}").green().to_string(),
            similar::ChangeTag::Equal => output::dim(&format!("    {line}")),
        };
        text.push_str(&shown);
        text.push('\n');
    }
    text
}

/// A field value as lines of text: strings as written, anything else as
/// indented JSON, and a missing value as "(none)". Always ends in a newline,
/// so a last line that changed is compared like any other.
fn value_text(value: &Value) -> String {
    let text = match value {
        Value::Null => NONE_TEXT.to_string(),
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    };
    format!("{}\n", text.trim_end_matches('\n'))
}

fn show_preview(rt: &Runtime, result: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(result, rt.format, rt.limit);
    }
    print!("{}", preview_text(result));
    Ok(())
}

/// A dry run or replay as the web's DryRunResult shows it: the answer, then
/// each state-changing tool call that was simulated, then the run.
fn preview_text(result: &Value) -> String {
    let status = result["status"].as_str().unwrap_or("unknown");
    let mut text = match result["response"]
        .as_str()
        .filter(|answer| !answer.is_empty())
    {
        Some(answer) => format!("{}\n", answer.trim_end()),
        None => format!("Run ended with status {status}.\n"),
    };
    if let Some(calls) = result["dryRun"]["toolCalls"].as_array() {
        text.push_str(&simulated_calls_text(calls));
    }
    let mut about = format!("run {} · {status}", result["runId"].as_str().unwrap_or("—"));
    if let Some(replayed) = result["replayOfRunId"].as_str() {
        about.push_str(&format!(
            " · replay of {replayed} on version {}",
            result["replayedAgentVersion"]
        ));
    }
    if result.get("dryRun").is_some() {
        about.push_str(" · dry run: nothing was changed");
    }
    text.push_str(&format!("\n{}\n", output::dim(&about)));
    text
}

fn simulated_calls_text(calls: &[Value]) -> String {
    if calls.is_empty() {
        return format!("\n{}\n", output::dim("no state-changing tool was called"));
    }
    let mut text = format!("\n{}\n", output::dim("simulated tool calls"));
    for call in calls {
        let name = call["toolName"].as_str().unwrap_or("?");
        let line = if call["valid"].as_bool() == Some(true) {
            format!("  {} {name}  valid input, not executed", "✓".green())
        } else {
            format!(
                "  {} {name}  invalid input: {}",
                "✗".red(),
                joined(&call["errors"]).replace(", ", "; ")
            )
        };
        text.push_str(&line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn diffs_show_only_the_lines_that_changed() {
        let diff = json!({"fromVersion": 2, "toVersion": 5, "changes": [
            {"path": "instructions", "before": "Be brief.\nCite sources.", "after": "Be brief.\nCite every source."},
            {"path": "metadata.maxTurns", "before": null, "after": 8},
        ]});
        let text = plain(&diff_text(&diff, true));
        assert!(
            text.starts_with("2 fields changed from version 2 to version 5 (current draft)"),
            "{text}"
        );
        assert!(text.contains("    Be brief.\n"), "{text}");
        assert!(
            text.contains("  - Cite sources.\n  + Cite every source.\n"),
            "{text}"
        );
        assert!(
            text.contains("metadata.maxTurns\n  - (none)\n  + 8\n"),
            "{text}"
        );
    }

    #[test]
    fn an_empty_diff_says_so() {
        let diff = json!({"fromVersion": 3, "toVersion": 4, "changes": []});
        assert_eq!(
            diff_text(&diff, false),
            "version 3 and version 4 are the same\n"
        );
    }

    #[test]
    fn previews_list_each_simulated_call() {
        let result = json!({
            "runId": "r1", "status": "completed", "response": "Done.",
            "dryRun": {"toolCalls": [
                {"toolName": "create_job", "valid": true, "errors": []},
                {"toolName": "drop_table", "valid": false, "errors": ["$.name is required", "$.x bad"]}
            ]},
            "replayOfRunId": "r0", "replayedAgentVersion": 4
        });
        let text = plain(&preview_text(&result));
        assert!(text.starts_with("Done.\n"), "{text}");
        assert!(
            text.contains("✓ create_job  valid input, not executed"),
            "{text}"
        );
        assert!(
            text.contains("✗ drop_table  invalid input: $.name is required; $.x bad"),
            "{text}"
        );
        assert!(
            text.contains("run r1 · completed · replay of r0 on version 4 · dry run"),
            "{text}"
        );
    }

    #[test]
    fn a_silent_run_reports_its_status() {
        let text = plain(&preview_text(&json!({"runId": "r", "status": "failed"})));
        assert!(text.starts_with("Run ended with status failed."), "{text}");
        assert!(!text.contains("dry run"), "{text}");
    }

    #[test]
    fn unknown_templates_list_the_real_ones() {
        let catalog = json!({"items": [{"key": "data-analyst"}, {"key": "etl-troubleshooter"}]});
        assert!(template_named(&catalog, "data-analyst").is_ok());
        let err = template_named(&catalog, "nope").unwrap_err().to_string();
        assert!(err.contains("data-analyst, etl-troubleshooter"), "{err}");
    }

    #[test]
    fn new_agents_send_only_what_was_given() {
        let tags = vec!["project-id=12".to_string()];
        let agent = NewAgent {
            name: "copy",
            description: None,
            tags: &tags,
            id: None,
        };
        assert_eq!(
            agent.body().unwrap(),
            json!({"name": "copy", "tags": {"project-id": "12"}})
        );
    }
}
