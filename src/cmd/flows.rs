//! `gz flows`: the Flow Builder, against its backend, the `flowprovider`
//! service (see [`flow_api`]). This module holds the flows themselves and the
//! catalogs; drafts and versions live in [`flow_draft`], runs and waits in
//! [`flow_run`], triggers, backfills and schedules in [`flow_triggers`], and
//! file feeds in [`flow_feeds`].

use anyhow::{bail, Context, Result};
use owo_colors::OwoColorize;
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::FlowsAction;
use crate::cmd::flow_api::{self, flow_path, problem_lines};
use crate::cmd::{confirm, flow_draft, flow_feeds, flow_run, flow_triggers, seg, Runtime};
use crate::output::{self, OutputFormat};

/// `gz flows step-kinds --help`: what a draft's steps can carry beyond their
/// kind's own settings (validation.py, flows/spend.py, README "Spend caps").
pub const STEP_KINDS_HELP: &str = "\
Every step is {id, kind, title, config, retry?, join?}:
  retry   {maxAttempts, backoffSeconds}: try a failed step again (backoff doubles, at most 1h)
  join    all (default) or any: how a step with several wires into it decides to run
Settings are read from config; any key a kind does not list is a problem.

Steps worth knowing:
  agent         Run an agent. sessionId continues a conversation: set it to an earlier
                Agent step's {{ steps.<step>.output.sessionId }} and the agent remembers
                that step's turns. Leave it out for a new conversation.
  repeat_until  Run a flow round after round: flowId (the loop body), parameters (with
                {{ round }} and {{ previous.<end step>.<field> }}), until (an If condition
                over the run plus round and result), maxRounds (1-20).
  for_each      Run a flow once per item: items, flowId, parameters ({{ item }}, {{ index }}),
                maxParallel (1-20), onItemFailure (stop or continue).
  sub_flow      Run another flow's live version and wait for it.
  branch        If: condition {type: field, path, operator, value}, combined with
                {type: all|any, conditions} or {type: not, condition}; ports true and false.

A spend cap is not a step: put limits: {spendUsd: 25} at the top of the draft.
It covers a run and every run it starts (Run flow, For each, Repeat until).";

/// `gz flows draft --help`: the draft document and how gz keeps revisions.
pub const DRAFT_HELP: &str = "\
A draft is the Flow Builder's document, as YAML or JSON:
  steps       [{id, kind, title, config, retry?, join?}]   kinds: gz flows step-kinds
  wires       [{from, to, port?}]                        port defaults to the step's first
  parameters  {name: default}                           steps read {{ parameters.name }}
  runAs       {connection: <Groundzero Flows connection>} needed by schedules, webhooks, backfills
  limits      {spendUsd: 25}                            spend cap for a run and its child runs
  testPins    kept by gz flows draft pin/unpin
Other keys (canvas groups, positions) are layout: kept, never read by the engine.

Saving needs the revision you started from, so nobody's change is lost: a pulled
file's first line records it (# gz flow draft · flow 12 · revision 3).

Examples:
  gz flows draft pull 12 && $EDITOR flow-12.yaml && gz flows draft push 12 -f flow-12.yaml
  gz flows draft edit 12
  gz flows draft validate -f flow.yaml";

/// A starting draft for `gz flows init`: a test-friendly flow that shows the
/// settings people ask about (agent sessions, Repeat until, spend caps).
pub const EXAMPLE: &str = r#"# A Groundzero flow draft (the Flow Builder's document).
# Check it:      gz flows draft validate -f flow.yaml
# Create it:     gz flows create --project <id> --name invoice-review -f flow.yaml
# Step kinds:    gz flows step-kinds   (gz flows step-kinds repeat_until for one)

# runAs:                      # schedules, webhooks and backfills need a Groundzero Flows connection
#   connection: Nightly runner
limits:
  spendUsd: 25                # spend cap in dollars for a run and every run it starts
parameters:
  region: EU                  # run parameters and their defaults: {{ parameters.region }}

steps:
  - id: start
    kind: manual_trigger
    title: Run by hand
  - id: draft
    kind: agent
    title: Draft the summary
    config:
      agentId: 00000000-0000-4000-8000-000000000001   # gz agents list
      message: "Summarise this week's invoices for {{ parameters.region }}"
  - id: shorten
    kind: agent
    title: Shorten it in the same conversation
    config:
      agentId: 00000000-0000-4000-8000-000000000001
      message: Shorten your summary to five lines
      sessionId: "{{ steps.draft.output.sessionId }}"   # continues the draft step's session
  - id: review
    kind: repeat_until
    title: Review until clean
    config:
      flowId: 1                 # the loop body: a published flow (gz flows list)
      parameters:
        round: "{{ round }}"
      until:
        type: field
        path: result.check.outcome.clean
        operator: eq
        value: true
      maxRounds: 5
  - id: sign_off
    kind: approval
    title: Finance sign-off
    config:
      approvers: [ada]          # user names, or group:<name>
      message: Post this week's invoice summary?
      timeoutSeconds: 86400
  - id: posted
    kind: set_values
    title: Mark as posted
    config:
      values:
        summary: "{{ steps.shorten.output.answer }}"

wires:
  - {from: start, to: draft}
  - {from: draft, to: shorten}
  - {from: shorten, to: review}
  - {from: review, to: sign_off, port: pass}
  - {from: sign_off, to: posted, port: pass}
"#;

const LIST_COLUMNS: &[&str] = &[
    "flowId",
    "name",
    "projectId",
    "liveVersion",
    "isPaused",
    "owner",
    "lastRunStatus",
    "lastRunAt",
    "nextFireAt",
    "activeRuns",
];

pub async fn run(rt: &Runtime, action: &FlowsAction) -> Result<()> {
    match action {
        FlowsAction::List { project, summary } => list(rt, project, *summary).await,
        FlowsAction::Get { flow } => get(rt, *flow).await,
        FlowsAction::Create {
            project,
            name,
            description,
            file,
            template,
        } => {
            let draft = match (file, template) {
                (Some(file), _) => Some(flow_draft::load(file)?.document),
                (None, Some(template)) => Some(template_draft(rt, template).await?),
                (None, None) => None,
            };
            create(rt, *project, name, description.as_deref(), draft).await
        }
        FlowsAction::Update {
            flow,
            name,
            description,
            owner,
            max_active_runs,
        } => {
            let mut changes = Map::new();
            insert_some(&mut changes, "name", name.as_deref().map(Value::from));
            insert_some(
                &mut changes,
                "description",
                description.as_deref().map(Value::from),
            );
            insert_some(&mut changes, "owner", owner.as_deref().map(Value::from));
            insert_some(
                &mut changes,
                "maxActiveRuns",
                max_active_runs.map(Value::from),
            );
            if changes.is_empty() {
                bail!(
                    "nothing to change: pass --name, --description, --owner or --max-active-runs"
                );
            }
            update(
                rt,
                *flow,
                Value::Object(changes),
                &format!("flow {flow} updated"),
            )
            .await
        }
        FlowsAction::Pause { flow } => {
            let message = format!(
                "flow {flow} paused; its triggers start no runs until `gz flows resume {flow}`"
            );
            update(rt, *flow, json!({"isPaused": true}), &message).await
        }
        FlowsAction::Resume { flow } => {
            update(
                rt,
                *flow,
                json!({"isPaused": false}),
                &format!("flow {flow} resumed"),
            )
            .await
        }
        FlowsAction::Delete { flow, yes } => {
            confirm(
                *yes,
                &format!("Delete flow {flow} with its versions, triggers and run history?"),
            )?;
            flow_api::send(rt, Method::DELETE, &flow_path(*flow, ""), None).await?;
            flow_api::done(
                rt,
                &format!("flow {flow} deleted"),
                json!({"deleted": flow}),
            )
        }
        FlowsAction::Init {
            path,
            template,
            force,
        } => init(rt, path, template.as_deref(), *force).await,
        FlowsAction::Templates => templates(rt).await,
        FlowsAction::StepKinds { kind } => step_kinds(rt, kind.as_deref()).await,
        FlowsAction::Draft { action } => flow_draft::draft(rt, action).await,
        FlowsAction::Versions { action } => flow_draft::versions(rt, action).await,
        FlowsAction::Run(args) => flow_run::start(rt, args).await,
        FlowsAction::Runs { action } => flow_run::runs(rt, action).await,
        FlowsAction::Waits { action } => flow_run::waits(rt, action).await,
        FlowsAction::Triggers { action } => flow_triggers::triggers(rt, action).await,
        FlowsAction::Backfills { action } => flow_triggers::backfills(rt, action).await,
        FlowsAction::Cost { flow, file } => flow_draft::cost(rt, *flow, file.as_deref()).await,
        FlowsAction::MailSenders { flow } => mail_senders(rt, *flow).await,
        FlowsAction::ServiceAccount => service_account(rt).await,
        FlowsAction::Feeds { action } => flow_feeds::feeds(rt, action).await,
    }
}

fn insert_some(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        map.insert(key.to_string(), value);
    }
}

/// `projectId` once per project, as flowUtils.js `listFlows` sends them.
pub fn project_query(projects: &[i64]) -> Vec<(String, String)> {
    projects
        .iter()
        .map(|id| ("projectId".to_string(), id.to_string()))
        .collect()
}

async fn list(rt: &Runtime, projects: &[i64], summary: bool) -> Result<()> {
    let mut query = project_query(projects);
    if summary {
        query.push(("summary".to_string(), "true".to_string()));
    }
    let listed = flow_api::get(rt, "/flows", &query).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let items = listed["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        output::info(
            "no flows you may see · create one: gz flows create --project <id> --name <name>",
        );
        return Ok(());
    }
    if !summary {
        return rt.show_columns(&listed, LIST_COLUMNS);
    }
    let rows: Vec<Value> = items.iter().map(summary_row).collect();
    flow_api::table(
        rt,
        rows,
        &[
            "flowId",
            "name",
            "projectId",
            "liveVersion",
            "isPaused",
            "starts",
            "nextRunAt",
            "recent",
            "needsYou",
        ],
    )
}

/// The home view of one flow: what it is, its recent runs and what needs you.
fn summary_row(flow: &Value) -> Value {
    let recent: String = flow["lastRuns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|run| run_mark(run["status"].as_str().unwrap_or_default()))
        .collect();
    let failed = flow["needsYou"]["failedNotRerun"].as_u64().unwrap_or(0);
    let waits = flow["needsYou"]["waitsYouCanAnswer"].as_u64().unwrap_or(0);
    let mut needs = Vec::new();
    if failed > 0 {
        needs.push(format!("{failed} failed"));
    }
    if waits > 0 {
        needs.push(format!("{waits} to approve"));
    }
    json!({
        "flowId": flow["flowId"],
        "name": flow["name"],
        "projectId": flow["projectId"],
        "liveVersion": flow["liveVersion"],
        "isPaused": flow["isPaused"],
        "starts": join_strings(&flow["triggerKinds"]),
        "nextRunAt": flow["nextRunAt"],
        "recent": (!recent.is_empty()).then_some(recent),
        "needsYou": (!needs.is_empty()).then(|| needs.join(", ")),
    })
}

/// One character per run, newest first, as the home's run strip.
fn run_mark(status: &str) -> char {
    match status {
        "succeeded" => '✓',
        "failed" => '✗',
        "cancelled" => '–',
        "waiting" => '⏸',
        _ => '·',
    }
}

fn join_strings(list: &Value) -> Option<String> {
    let parts: Vec<&str> = list.as_array()?.iter().filter_map(Value::as_str).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

async fn get(rt: &Runtime, flow: i64) -> Result<()> {
    let found = flow_api::get(rt, &flow_path(flow, ""), &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(found).await;
    }
    let steps = json!(found["draft"]["steps"].as_array().map_or(0, Vec::len));
    let draft = &found["draft"];
    println!(
        "{}",
        format!(
            "flow {flow} · {}",
            found["name"].as_str().unwrap_or_default()
        )
        .bold()
    );
    flow_api::record(&[
        ("description", &found["description"]),
        ("project", &found["projectId"]),
        ("owner", &found["owner"]),
        ("live version", &found["liveVersion"]),
        ("paused", &found["isPaused"]),
        ("max active runs", &found["maxActiveRuns"]),
        ("draft revision", &found["draftRevision"]),
        ("draft steps", &steps),
        ("runs as", &draft["runAs"]["connection"]),
        ("spend cap (USD)", &draft["limits"]["spendUsd"]),
        ("updated by", &found["updatedBy"]),
        ("updated at", &found["updatedAt"]),
    ]);
    print_problems(&found["problems"]);
    output::info(&format!(
        "draft: gz flows draft pull {flow} · runs: gz flows runs list {flow} · triggers: gz flows triggers list {flow}"
    ));
    Ok(())
}

/// Lists a draft's problems as warnings; nothing when it has none.
pub fn print_problems(problems: &Value) {
    let lines = problem_lines(problems);
    if lines.is_empty() {
        return;
    }
    output::warn(&format!(
        "the draft has {} problem{} to fix before it can publish:",
        lines.len(),
        if lines.len() == 1 { "" } else { "s" }
    ));
    for line in lines {
        eprintln!("  · {line}");
    }
}

async fn create(
    rt: &Runtime,
    project: i64,
    name: &str,
    description: Option<&str>,
    draft: Option<Value>,
) -> Result<()> {
    let mut body = json!({"projectId": project, "name": name});
    if let Some(description) = description {
        body["description"] = json!(description);
    }
    if let Some(draft) = draft {
        body["draft"] = draft;
    }
    let created = flow_api::send(rt, Method::POST, "/flows", Some(body)).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(created).await;
    }
    let id = created["flowId"]
        .as_i64()
        .context("the flow service returned no flowId")?;
    output::success(&format!("created flow {id} ({name})"));
    print_problems(&created["problems"]);
    output::info(&format!(
        "next: gz flows draft edit {id} · test it: gz flows run {id} --test · publish: gz flows versions publish {id}"
    ));
    Ok(())
}

async fn update(rt: &Runtime, flow: i64, changes: Value, message: &str) -> Result<()> {
    let changed = flow_api::send(rt, Method::PATCH, &flow_path(flow, ""), Some(changes)).await?;
    flow_api::done(rt, message, changed)
}

async fn template_list(rt: &Runtime) -> Result<Vec<Value>> {
    let listed = flow_api::get(rt, "/flow-templates", &[]).await?;
    Ok(listed["items"].as_array().cloned().unwrap_or_default())
}

/// A template's draft, by its id.
async fn template_draft(rt: &Runtime, id: &str) -> Result<Value> {
    let templates = template_list(rt).await?;
    let Some(template) = templates.iter().find(|t| t["id"].as_str() == Some(id)) else {
        let ids: Vec<&str> = templates.iter().filter_map(|t| t["id"].as_str()).collect();
        bail!(
            "no template '{id}'; the templates are {} (gz flows templates)",
            ids.join(", ")
        );
    };
    Ok(template["draft"].clone())
}

async fn templates(rt: &Runtime) -> Result<()> {
    let listed = flow_api::get(rt, "/flow-templates", &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let rows: Vec<Value> = listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            json!({
                "id": t["id"],
                "title": t["title"],
                "steps": join_strings(&t["stepKinds"]),
                "toFill": join_strings(&t["toFill"]),
                "description": t["description"],
            })
        })
        .collect();
    flow_api::table(rt, rows, &["id", "title", "steps", "toFill", "description"])?;
    output::info("start from one: gz flows create --project <id> --name <name> --template <id>");
    Ok(())
}

async fn init(rt: &Runtime, path: &str, template: Option<&str>, force: bool) -> Result<()> {
    let text = match template {
        Some(id) => flow_draft::draft_text(&template_draft(rt, id).await?, None)?,
        None => EXAMPLE.to_string(),
    };
    flow_draft::write_new_file(path, &text, force)?;
    output::success(&format!(
        "wrote {path} · check it: gz flows draft validate -f {path} · create: gz flows create --project <id> --name <name> -f {path}"
    ));
    Ok(())
}

async fn step_kinds(rt: &Runtime, kind: Option<&str>) -> Result<()> {
    let listed = flow_api::get(rt, "/step-kinds", &[]).await?;
    let items = listed["items"].as_array().cloned().unwrap_or_default();
    let Some(kind) = kind else {
        if rt.format != OutputFormat::Table {
            return rt.show(listed).await;
        }
        let rows: Vec<Value> = items.iter().map(kind_row).collect();
        flow_api::table(
            rt,
            rows,
            &["kind", "title", "ports", "trigger", "inTest", "about"],
        )?;
        output::info("one kind's settings: gz flows step-kinds <kind> · draft fields: gz flows step-kinds --help");
        return Ok(());
    };
    let Some(found) = items
        .iter()
        .find(|item| item["kind"].as_str() == Some(kind))
    else {
        bail!("no step kind '{kind}'; list them with gz flows step-kinds");
    };
    if rt.format != OutputFormat::Table {
        return rt.show(found.clone()).await;
    }
    let ports = if found["portsFrom"].as_str() == Some("cases") {
        "one per case's port, then default".to_string()
    } else {
        join_strings(&found["ports"]).unwrap_or_else(|| "none (ends the run)".to_string())
    };
    println!("{} ({kind})", found["title"].as_str().unwrap_or(kind));
    println!("  {}", found["about"].as_str().unwrap_or_default());
    println!("  ports      {ports}");
    println!("  in a test  {}", test_policy(found["testPolicy"].as_str()));
    println!(
        "  settings   {}",
        join_strings(&found["settings"]).unwrap_or_else(|| "none".to_string())
    );
    let needs: Vec<&str> = found["emptyConfigProblems"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !needs.is_empty() {
        println!("  an empty one still needs:");
        for need in needs {
            println!("    · {need}");
        }
    }
    Ok(())
}

fn kind_row(kind: &Value) -> Value {
    json!({
        "kind": kind["kind"],
        "title": kind["title"],
        "ports": if kind["portsFrom"].as_str() == Some("cases") {
            Some("cases, default".to_string())
        } else {
            join_strings(&kind["ports"])
        },
        "trigger": kind["isTrigger"],
        "inTest": kind["testPolicy"],
        "about": kind["about"],
    })
}

/// What a kind does in a draft test (flows/test_mode.py `TestPolicy`).
fn test_policy(policy: Option<&str>) -> &'static str {
    match policy {
        Some("runs") => "runs as usual",
        Some("adapts") => "runs, changed so it touches nothing outside (see gz flows run --help)",
        Some("notRun") => "not run; name it in --allow-real-run to run it for real",
        _ => "unknown",
    }
}

async fn mail_senders(rt: &Runtime, flow: i64) -> Result<()> {
    let senders = flow_api::get(rt, &flow_path(flow, "/mail-senders"), &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(senders).await;
    }
    if senders["listAvailable"].as_bool() == Some(false) {
        output::info("the site's senders can't be listed here; type the sender's address in the step's `from`");
        return Ok(());
    }
    let listed = senders["senders"].as_array().map_or(0, Vec::len);
    if listed > 0 {
        rt.show_columns(
            &json!({"items": senders["senders"]}),
            &["email", "verified"],
        )?;
    }
    if let Some(domains) = join_strings(&senders["domains"]) {
        println!("verified domains: {domains}");
    }
    if listed == 0 && senders["domains"].as_array().is_none_or(Vec::is_empty) {
        output::info("no verified senders on this site yet; an administrator verifies them in the admin console");
    }
    Ok(())
}

async fn service_account(rt: &Runtime) -> Result<()> {
    let answer = flow_api::get(rt, "/service-account", &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(answer).await;
    }
    if answer["isServiceAccount"].as_bool() == Some(true) {
        println!("yes: you sign in as a Groundzero Flows connection's account");
    } else {
        println!("no: you are not a Groundzero Flows connection's account");
    }
    Ok(())
}

/// `gz agents flows <agent>`: the flows that use an agent, as its page lists them.
pub async fn agent_flows(rt: &Runtime, agent: &str) -> Result<()> {
    let path = format!("/agents/{}/flows", seg(agent));
    let answer = flow_api::get(rt, &path, &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(answer).await;
    }
    let hidden = answer["hiddenCount"].as_u64().unwrap_or(0);
    let rows: Vec<Value> = answer["flows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|flow| {
            let steps: Vec<String> = flow["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|step| {
                    step["title"]
                        .as_str()
                        .or(step["key"].as_str())
                        .unwrap_or("?")
                        .to_string()
                })
                .collect();
            let used_in = match (flow["inLive"].as_bool(), flow["inDraft"].as_bool()) {
                (Some(true), Some(true)) => "live, draft",
                (Some(true), _) => "live",
                _ => "draft",
            };
            json!({
                "flowId": flow["flowId"],
                "name": flow["name"],
                "projectId": flow["projectId"],
                "liveVersion": flow["liveVersion"],
                "usedIn": used_in,
                "steps": steps.join(", "),
            })
        })
        .collect();
    if rows.is_empty() && hidden == 0 {
        output::info(&format!("no flow uses agent {agent}"));
        return Ok(());
    }
    if !rows.is_empty() {
        flow_api::table(
            rt,
            rows,
            &[
                "flowId",
                "name",
                "projectId",
                "liveVersion",
                "usedIn",
                "steps",
            ],
        )?;
    }
    if hidden > 0 {
        output::info(&format!(
            "{hidden} more flow{} you may not see use{} it",
            if hidden == 1 { "" } else { "s" },
            if hidden == 1 { "s" } else { "" }
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_is_a_draft_with_the_documented_settings() {
        let draft: Value = serde_yaml::from_str(EXAMPLE).unwrap();
        assert_eq!(draft["limits"]["spendUsd"], 25);
        let steps = draft["steps"].as_array().unwrap();
        let kind = |id: &str| steps.iter().find(|s| s["id"] == id).unwrap().clone();
        assert_eq!(
            kind("shorten")["config"]["sessionId"],
            "{{ steps.draft.output.sessionId }}"
        );
        assert_eq!(kind("review")["kind"], "repeat_until");
        assert_eq!(kind("review")["config"]["maxRounds"], 5);
        let wires = draft["wires"].as_array().unwrap();
        assert!(wires
            .iter()
            .all(|w| steps.iter().any(|s| s["id"] == w["from"])));
    }

    #[test]
    fn a_summary_row_reads_the_home_strip_and_what_needs_you() {
        let row = summary_row(&json!({
            "flowId": 4, "name": "n", "triggerKinds": ["schedule", "webhook"],
            "lastRuns": [{"status": "failed"}, {"status": "succeeded"}, {"status": "waiting"}],
            "needsYou": {"failedNotRerun": 1, "waitsYouCanAnswer": 2},
        }));
        assert_eq!(row["starts"], "schedule, webhook");
        assert_eq!(row["recent"], "✗✓⏸");
        assert_eq!(row["needsYou"], "1 failed, 2 to approve");
        let quiet = summary_row(&json!({"flowId": 5, "lastRuns": [], "needsYou": {}}));
        assert!(quiet["needsYou"].is_null());
        assert!(quiet["recent"].is_null());
    }

    #[test]
    fn projects_repeat_in_the_query() {
        assert_eq!(
            project_query(&[3, 9]),
            vec![
                ("projectId".to_string(), "3".to_string()),
                ("projectId".to_string(), "9".to_string())
            ]
        );
    }
}
