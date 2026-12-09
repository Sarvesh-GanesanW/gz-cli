//! The tool-approval inbox: paused agent runs the caller may answer, and
//! answering them.
//!
//! Contract (agent builder `origin/main`):
//! - `GET /v1/tool-approvals?limit&offset` (routers/approvals.py
//!   `list_tool_approvals`, limit 1-100) → `{items, total}`. Each item is
//!   `{runId, agentId, agentName, sessionId, startedBy, requestedAt,
//!   expiresAt, interrupts}` (site migration 0043 `fn_r_agent_tool_approvals`).
//!   Only root runs are listed: a sub-agent's or team member's pending calls
//!   appear in its parent's `interrupts`, tagged with `alias`, `agentId`,
//!   `childRunId` and `subagentInterruptId` (approvals.py `PendingApproval`,
//!   child_runs.py `child_interrupts`).
//! - `POST /v1/agents/{agentId}/runs/{runId}/resume` with
//!   `{interruptResponses: [{interruptId, decision, remember?}], stream}`
//!   (schemas.py `InterventionResume`): every pending call is answered in one
//!   request; `remember: "session"` only with `approved`, and only where the
//!   call says `sessionGrantable` (approvals.py `with_session_grantability`).
//!
//! The web inbox sends exactly that body with `stream: false`
//! (approval/ToolApprovalInbox.js `answer`, shared/interventionModel.js
//! `interruptResponseOf`).

use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::ToolDecision;
use crate::cmd::job_fix::now_ms;
use crate::cmd::{seg, Runtime};
use crate::http::ApiClient;
use crate::output::{self, OutputFormat};
use crate::tui::format::{epoch_ms, relative_time};

const AGENTS: &str = "agents";
const INBOX: &str = "/v1/tool-approvals";
/// The route's largest page.
const PAGE: usize = 100;
/// Stops paging a list that never ends.
const MAX_PAGES: usize = 50;
const PREVIEW_CHARS: usize = 60;
/// The resume answers once the run has gone as far as it can, which may
/// take as long as the agent works; the web waits without a limit.
const RESUME_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const PAUSED_STATUS: &str = "interrupted";
/// What the web calls a paused call that has no tool name.
const UNNAMED_TOOL: &str = "Protected tool call";

/// The decisions the server takes (`InterventionResponse.decision`).
const APPROVED: &str = "approved";
const DENIED: &str = "denied";

/// `gz agents inbox`.
pub async fn inbox(rt: &Runtime) -> Result<()> {
    let pending = pending_runs(&rt.http).await?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"items": pending, "total": pending.len()}))
            .await;
    }
    let rows = inbox_rows(&pending, now_ms());
    if rows.is_empty() {
        output::info("no tool calls are waiting for your decision");
        return Ok(());
    }
    rt.show_columns(
        &Value::Array(rows),
        &[
            "agent",
            "run",
            "tool",
            "askedBy",
            "input",
            "waiting",
            "expires",
            "session",
            "startedBy",
        ],
    )?;
    if !rt.quiet {
        eprintln!(
            "{}",
            output::dim("answer: gz agents answer <RUN> approve|approve-session|deny")
        );
    }
    Ok(())
}

/// What `gz agents answer` was asked to do.
pub struct AnswerRequest<'a> {
    pub run: &'a str,
    pub decision: Option<ToolDecision>,
    pub approve: &'a [String],
    pub approve_session: &'a [String],
    pub deny: &'a [String],
}

/// `gz agents answer`: finds the run in the inbox, answers each of its
/// paused calls, and prints how the run went on.
pub async fn answer(rt: &Runtime, request: &AnswerRequest<'_>) -> Result<()> {
    let item = find_pending_run(&rt.http, request.run).await?;
    let calls = pending_calls(&item["interrupts"]);
    if calls.is_empty() {
        bail!(
            "run {} lists no tool calls to answer; check it with: gz agents inbox",
            request.run
        );
    }
    let choices = choices_for(&calls, request)?;
    let responses = calls
        .iter()
        .zip(&choices)
        .map(|(call, choice)| interrupt_response(call, *choice))
        .collect::<Result<Vec<_>, _>>()
        .map_err(anyhow::Error::msg)?;
    let agent_id = item["agentId"]
        .as_str()
        .context("the inbox entry has no agent id")?;
    let path = format!(
        "/v1/agents/{}/runs/{}/resume",
        seg(agent_id),
        seg(request.run)
    );
    let body = json!({"interruptResponses": responses, "stream": false});
    let result = rt
        .http
        .request_json_timeout(AGENTS, Method::POST, &path, Some(body), RESUME_TIMEOUT)
        .await
        .map_err(|err| anyhow::anyhow!("{}", answer_failure(&format!("{err:#}"))))?;
    report_resumed(rt, &result).await
}

/// Every paused run in the inbox, a page at a time.
async fn pending_runs(http: &ApiClient) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    for page in 0..MAX_PAGES {
        let query = page_query(page * PAGE);
        let answer = http
            .request_json(AGENTS, Method::GET, INBOX, &query, None)
            .await
            .map_err(|err| anyhow::anyhow!("{}", inbox_failure(&format!("{err:#}"))))?;
        let batch = answer["items"].as_array().cloned().unwrap_or_default();
        let total = answer["total"].as_u64().unwrap_or(0) as usize;
        let got = batch.len();
        items.extend(batch);
        if got < PAGE || items.len() >= total {
            break;
        }
    }
    Ok(items)
}

/// The inbox entry of `run`, or why it can't be answered.
async fn find_pending_run(http: &ApiClient, run: &str) -> Result<Value> {
    pending_runs(http)
        .await?
        .into_iter()
        .find(|item| text_of(&item["runId"]) == run)
        .with_context(|| {
            format!(
                "run {run} is not waiting for your decision: it was answered, expired, or is \
                 not one you may answer. See what is waiting: gz agents inbox"
            )
        })
}

fn page_query(offset: usize) -> Vec<(String, String)> {
    vec![
        ("limit".to_string(), PAGE.to_string()),
        ("offset".to_string(), offset.to_string()),
    ]
}

/// The inbox route answers 401/403/404 until it is deployed or allowed.
fn inbox_failure(error: &str) -> String {
    let message = crate::http::readable_error(error);
    if message.starts_with("HTTP 404") {
        return format!("{message}\nThis site's agent builder has no tool-approval inbox yet.");
    }
    message
}

/// Server refusals of a resume, worded as the web words them
/// (shared/interventionModel.js `INTERVENTION_ERRORS`). gz errors keep the
/// server's message, which names the case.
fn answer_failure(error: &str) -> String {
    let message = crate::http::readable_error(error);
    if message.starts_with("HTTP 403") {
        return format!(
            "{message}\nAnswering needs Invoke on the agent for your own runs, or Approve on it \
             for others' runs; ask the agent's owner or an admin."
        );
    }
    if message.starts_with("HTTP 409") || message.starts_with("HTTP 410") {
        return format!("{message}\nSee what is still waiting: gz agents inbox");
    }
    message
}

/// The run's answer, or the next pause if it stopped again. A resumed run
/// answers like an invocation, with the new pause's `interrupts` on top
/// (agent builder services/invocation/responses.py `_run_response`).
async fn report_resumed(rt: &Runtime, result: &Value) -> Result<()> {
    let run = text_of(&result["runId"]);
    if rt.format != OutputFormat::Table {
        rt.show(result.clone()).await?;
    } else if let Some(text) = result["response"].as_str().filter(|t| !t.trim().is_empty()) {
        println!("{}", text.trim_end());
    }
    let status = result["status"].as_str().unwrap_or("finished");
    if status == PAUSED_STATUS {
        bail!(
            "the run continued and paused again\n{}",
            paused_message(&run, result)
        );
    }
    if let Some(why) = crate::cmd::stream::failure_reason(status, result["stopReason"].as_str()) {
        bail!("{why} (run {run})");
    }
    if rt.format == OutputFormat::Table {
        output::success(&format!("answered; the run continued as {run} ({status})"));
    }
    Ok(())
}

/// Why a paused run stopped and the command that answers it.
pub(crate) fn paused_message(run_id: &str, run: &Value) -> String {
    format!(
        "run {run_id} is paused waiting for approval of {}\n\
         approve: gz agents answer {run_id} approve   (or approve-session, deny; see gz agents inbox)",
        waiting_on(run)
    )
}

/// The paused calls of a run or inbox entry, named as the inbox names them:
/// `delete_dataset, writer/publish`.
pub(crate) fn waiting_on(run: &Value) -> String {
    let interrupts = run["interrupts"]
        .as_array()
        .or(run["result"]["interrupts"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if interrupts.is_empty() {
        return "a tool call".to_string();
    }
    interrupts
        .iter()
        .map(call_label)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The pending calls of an inbox entry: those with an id to answer by
/// (interventionModel.js `unansweredInterruptsOf`).
pub(crate) fn pending_calls(interrupts: &Value) -> Vec<Value> {
    interrupts
        .as_array()
        .into_iter()
        .flatten()
        .filter(|call| call["id"].as_str().is_some_and(|id| !id.is_empty()))
        .cloned()
        .collect()
}

/// The resume entry for one call (interventionModel.js
/// `interruptResponseOf`), or why the choice is not allowed on it.
pub(crate) fn interrupt_response(
    call: &Value,
    choice: ToolDecision,
) -> std::result::Result<Value, String> {
    let id = &call["id"];
    match choice {
        ToolDecision::Approve => Ok(json!({"interruptId": id, "decision": APPROVED})),
        ToolDecision::Deny => Ok(json!({"interruptId": id, "decision": DENIED})),
        ToolDecision::ApproveSession if is_session_grantable(call) => {
            Ok(json!({"interruptId": id, "decision": APPROVED, "remember": "session"}))
        }
        ToolDecision::ApproveSession => Err(format!(
            "{} can't be approved for the session: the server allows that only on API runs of \
             a published agent, and never for destructive tools. Approve it once instead.",
            call_label(call)
        )),
    }
}

/// Whether the server lets this call be approved for the rest of its
/// session (interventionModel.js `isSessionGrantable`).
fn is_session_grantable(call: &Value) -> bool {
    call["sessionGrantable"] == Value::Bool(true)
}

/// One choice per call, in order: a flag naming the call wins over the
/// positional decision. Every call must be answered.
fn choices_for(calls: &[Value], request: &AnswerRequest<'_>) -> Result<Vec<ToolDecision>> {
    let mut choices: Vec<Option<ToolDecision>> = vec![None; calls.len()];
    let named = [
        (request.approve, ToolDecision::Approve),
        (request.approve_session, ToolDecision::ApproveSession),
        (request.deny, ToolDecision::Deny),
    ];
    for (keys, choice) in named {
        for key in keys {
            let at = call_index(calls, key)?;
            if choices[at].is_some_and(|earlier| earlier != choice) {
                bail!("{key} was given two different answers");
            }
            choices[at] = Some(choice);
        }
    }
    let unanswered: Vec<String> = calls
        .iter()
        .zip(&choices)
        .filter(|(_, choice)| choice.is_none())
        .map(|(call, _)| call_label(call))
        .collect();
    match request.decision {
        Some(default) => Ok(choices.into_iter().map(|c| c.unwrap_or(default)).collect()),
        None if unanswered.is_empty() => Ok(choices.into_iter().flatten().collect()),
        None => bail!(
            "every paused call of the run must be answered together; still unanswered: {}\n\
             Add a decision for the rest, e.g.: gz agents answer {} deny …",
            unanswered.join(", "),
            request.run
        ),
    }
}

/// The call a flag names: its interrupt id, its tool, or `alias/tool` for a
/// member's call. A tool name must pick out one call.
fn call_index(calls: &[Value], key: &str) -> Result<usize> {
    if let Some(at) = calls
        .iter()
        .position(|call| call["id"].as_str() == Some(key))
    {
        return Ok(at);
    }
    let matching: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| call_label(call) == key || tool_of(call) == key)
        .map(|(at, _)| at)
        .collect();
    match matching.as_slice() {
        [at] => Ok(*at),
        [] => bail!(
            "the run has no paused call {key}; its calls are: {}",
            calls.iter().map(call_label).collect::<Vec<_>>().join(", ")
        ),
        _ => bail!(
            "{key} matches {} paused calls; name each by its interrupt id (gz agents inbox -o json)",
            matching.len()
        ),
    }
}

fn tool_of(call: &Value) -> &str {
    call["toolName"].as_str().unwrap_or(UNNAMED_TOOL)
}

/// `tool`, or `alias/tool` for a call a sub-agent or team member asked for.
fn call_label(call: &Value) -> String {
    match call["alias"].as_str() {
        Some(alias) => format!("{alias}/{}", tool_of(call)),
        None => tool_of(call).to_string(),
    }
}

/// One table row per pending call.
fn inbox_rows(items: &[Value], now_ms: i64) -> Vec<Value> {
    items
        .iter()
        .flat_map(|item| {
            pending_calls(&item["interrupts"])
                .into_iter()
                .map(move |call| inbox_row(item, &call, now_ms))
        })
        .collect()
}

fn inbox_row(item: &Value, call: &Value, now_ms: i64) -> Value {
    let when = |key: &str| epoch_ms(&item[key]).map(|at| relative_time(at, now_ms));
    json!({
        "agent": item["agentName"],
        "run": item["runId"],
        "tool": tool_of(call),
        "askedBy": call["alias"],
        "input": input_summary(&call["inputPreview"]),
        "waiting": when("requestedAt"),
        "expires": when("expiresAt"),
        "session": if is_session_grantable(call) { "allowed" } else { "no" },
        "startedBy": item["startedBy"],
    })
}

/// `key=value, …` of a call's (server-redacted) input, cut to fit a cell.
fn input_summary(preview: &Value) -> Option<String> {
    let text = match preview {
        Value::Null => return None,
        Value::Object(map) if map.is_empty() => return None,
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| format!("{key}={}", scalar(value)))
            .collect::<Vec<_>>()
            .join(", "),
        other => scalar(other),
    };
    Some(shorten(&text, PREVIEW_CHARS))
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn shorten(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls() -> Vec<Value> {
        pending_calls(&json!([
            {"id": "i1", "toolName": "read_dataset", "sessionGrantable": true},
            {"id": "i2", "toolName": "delete_dataset", "sessionGrantable": false},
            {"id": "i3", "toolName": "read_dataset", "alias": "billing"},
            {"id": "", "toolName": "ignored"},
        ]))
    }

    fn request<'a>(
        decision: Option<ToolDecision>,
        approve: &'a [String],
        session: &'a [String],
        deny: &'a [String],
    ) -> AnswerRequest<'a> {
        AnswerRequest {
            run: "r1",
            decision,
            approve,
            approve_session: session,
            deny,
        }
    }

    #[test]
    fn calls_without_an_id_are_not_pending() {
        assert_eq!(calls().len(), 3);
    }

    #[test]
    fn responses_match_the_web_body() {
        let calls = calls();
        assert_eq!(
            interrupt_response(&calls[0], ToolDecision::Approve).unwrap(),
            json!({"interruptId": "i1", "decision": "approved"})
        );
        assert_eq!(
            interrupt_response(&calls[0], ToolDecision::ApproveSession).unwrap(),
            json!({"interruptId": "i1", "decision": "approved", "remember": "session"})
        );
        assert_eq!(
            interrupt_response(&calls[1], ToolDecision::Deny).unwrap(),
            json!({"interruptId": "i2", "decision": "denied"})
        );
    }

    #[test]
    fn session_approval_is_refused_where_the_server_forbids_it() {
        let error = interrupt_response(&calls()[1], ToolDecision::ApproveSession).unwrap_err();
        assert!(
            error.contains("delete_dataset can't be approved for the session"),
            "{error}"
        );
        let member = interrupt_response(&calls()[2], ToolDecision::ApproveSession).unwrap_err();
        assert!(member.starts_with("billing/read_dataset"), "{member}");
    }

    #[test]
    fn flags_name_calls_by_id_tool_or_member_and_the_decision_fills_the_rest() {
        let deny = vec!["delete_dataset".to_string()];
        let session = vec!["i1".to_string()];
        let choices = choices_for(
            &calls(),
            &request(Some(ToolDecision::Approve), &[], &session, &deny),
        )
        .unwrap();
        assert_eq!(
            choices,
            vec![
                ToolDecision::ApproveSession,
                ToolDecision::Deny,
                ToolDecision::Approve
            ]
        );
        let member = vec!["billing/read_dataset".to_string()];
        let choices = choices_for(
            &calls(),
            &request(Some(ToolDecision::Deny), &member, &[], &[]),
        )
        .unwrap();
        assert_eq!(choices[2], ToolDecision::Approve);
    }

    #[test]
    fn an_ambiguous_tool_name_or_a_missing_answer_is_an_error() {
        let read = vec!["read_dataset".to_string()];
        let error = choices_for(
            &calls(),
            &request(Some(ToolDecision::Deny), &read, &[], &[]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("matches 2 paused calls"), "{error}");
        let one = vec!["i1".to_string()];
        let error = choices_for(&calls(), &request(None, &one, &[], &[]))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("still unanswered: delete_dataset, billing/read_dataset"),
            "{error}"
        );
        let error = choices_for(&calls(), &request(None, &["nope".to_string()], &[], &[]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("has no paused call nope"), "{error}");
    }

    #[test]
    fn rows_flatten_calls_and_summarise_input() {
        let item = json!({
            "runId": "r1", "agentName": "Sales", "startedBy": "ana",
            "requestedAt": "2026-12-09T10:00:00Z", "expiresAt": null,
            "interrupts": [
                {"id": "i1", "toolName": "run_query", "inputPreview": {"sql": "select  1", "limit": 5}},
                {"id": "i2", "toolName": "send_email", "alias": "mailer", "sessionGrantable": true},
            ],
        });
        let now = epoch_ms(&json!("2026-12-09T10:05:00Z")).unwrap();
        let rows = inbox_rows(&[item], now);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["input"], "limit=5, sql=select 1");
        assert_eq!(rows[0]["waiting"], "5m ago");
        assert_eq!(rows[0]["askedBy"], Value::Null);
        assert_eq!(rows[0]["session"], "no");
        assert_eq!(rows[1]["askedBy"], "mailer");
        assert_eq!(rows[1]["session"], "allowed");
        assert_eq!(rows[1]["input"], Value::Null);
    }

    #[test]
    fn long_input_is_cut_to_a_cell() {
        let long = json!({"sql": "x".repeat(200)});
        let summary = input_summary(&long).unwrap();
        assert_eq!(summary.chars().count(), PREVIEW_CHARS);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn paused_message_names_member_calls_and_the_answer_command() {
        let run = json!({"result": {"interrupts": [
            {"id": "i1", "toolName": "delete_dataset"},
            {"id": "i2", "toolName": "publish", "alias": "writer"},
        ]}});
        let message = paused_message("run-1", &run);
        assert!(
            message.contains("approval of delete_dataset, writer/publish"),
            "{message}"
        );
        assert!(
            message.contains("gz agents answer run-1 approve"),
            "{message}"
        );
    }
}
