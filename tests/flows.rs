//! `gz flows` against a stub Flow Builder service (flowprovider, under
//! `/v1`): the exact method, path, query and body of every route, what gz
//! prints, and its exit codes. Plus agent sub-agents against a stub agent
//! builder.

mod common;

use common::{plain, read_request, respond, Recorded};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

type Reply = Option<(&'static str, &'static str, String)>;
type Routes = fn(&str, &str) -> Reply;

/// Serves `routes(method, path)`; unknown routes get 404.
fn stub(routes: Routes) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(request) = read_request(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(request.clone());
            let path = request
                .target
                .split('?')
                .next()
                .unwrap_or_default()
                .to_string();
            match routes(&request.method, &path) {
                Some((status, content_type, body)) => {
                    respond(&mut stream, status, content_type, &body)
                }
                None => respond(&mut stream, "404 Not Found", "application/json", "{}"),
            }
        }
    });
    (base, log)
}

fn sse(events: &[(&str, Value)]) -> String {
    let mut body = String::new();
    for (i, (kind, data)) in events.iter().enumerate() {
        let mut data = data.clone();
        data["type"] = json!(kind);
        body.push_str(&format!("id: {}\nevent: {kind}\ndata: {data}\n\n", i + 1));
    }
    body.push_str("event: done\ndata: [DONE]\n\n");
    body
}

fn ok(body: Value) -> Reply {
    Some(("200 OK", "application/json", body.to_string()))
}

fn reply(status: &'static str, body: Value) -> Reply {
    Some((status, "application/json", body.to_string()))
}

fn events(body: String) -> Reply {
    Some(("200 OK", "text/event-stream", body))
}

fn workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-flows-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(dir: &PathBuf, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "flows-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .env_remove("EDITOR")
        .env_remove("VISUAL")
        .stdin(std::process::Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

/// Runs gz and fails the test with its stderr when it fails.
fn gz_ok(dir: &PathBuf, base: &str, args: &[&str]) -> String {
    let out = gz(dir, base, args);
    assert!(
        out.status.success(),
        "gz {args:?} failed:\n{}",
        plain(&out.stderr)
    );
    format!("{}{}", plain(&out.stdout), plain(&out.stderr))
}

fn gz_fails(dir: &PathBuf, base: &str, args: &[&str]) -> String {
    let out = gz(dir, base, args);
    assert!(!out.status.success(), "gz {args:?} should fail");
    plain(&out.stderr)
}

fn find<'a>(log: &'a [Recorded], method: &str, path: &str) -> &'a Recorded {
    log.iter()
        .find(|r| r.method == method && r.target.split('?').next() == Some(path))
        .unwrap_or_else(|| panic!("no {method} {path} in {log:#?}"))
}

fn query_of(request: &Recorded) -> &str {
    request
        .target
        .split_once('?')
        .map_or("", |(_, query)| query)
}

fn sent(log: &Arc<Mutex<Vec<Recorded>>>, method: &str, path: &str) -> Recorded {
    find(&log.lock().unwrap(), method, path).clone()
}

fn nothing_sent(log: &Arc<Mutex<Vec<Recorded>>>, method: &str) {
    let log = log.lock().unwrap();
    assert!(
        log.iter().all(|r| r.method != method),
        "no {method} expected: {log:#?}"
    );
}

const DRAFT_YAML: &str = "\
limits:
  spendUsd: 25
parameters:
  region: EU
steps:
  - id: start
    kind: manual_trigger
  - id: prepare
    kind: set_values
    config:
      values:
        region: \"{{ parameters.region }}\"
wires:
  - {from: start, to: prepare}
";

fn draft_json() -> Value {
    json!({
        "limits": {"spendUsd": 25},
        "parameters": {"region": "EU"},
        "steps": [
            {"id": "start", "kind": "manual_trigger"},
            {"id": "prepare", "kind": "set_values", "config": {"values": {"region": "{{ parameters.region }}"}}},
        ],
        "wires": [{"from": "start", "to": "prepare"}],
    })
}

fn flow_record() -> Value {
    json!({
        "flowId": 7, "name": "eu-summary", "projectId": 1, "owner": "ada",
        "liveVersion": 2, "isPaused": false, "maxActiveRuns": 1,
        "draftRevision": 4, "draft": draft_json(), "problems": [],
    })
}

// ---- flows ----

#[test]
fn list_sends_each_project_and_the_summary_flag() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows") => ok(json!({"items": [{
            "flowId": 7, "name": "eu-summary", "projectId": 1, "liveVersion": 2, "isPaused": false,
            "summary": {"recentRuns": [{"status": "succeeded"}, {"status": "failed"}], "needsYou": 1},
        }]})),
        _ => None,
    });
    let dir = workspace("list");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "list",
            "--project",
            "1",
            "--project",
            "2",
            "--summary",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/flows")),
        "projectId=1&projectId=2&summary=true"
    );
    assert!(shown.contains("eu-summary"), "{shown}");
}

#[test]
fn create_from_a_file_sends_project_name_description_and_draft() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows") => reply(
            "201 Created",
            json!({"flowId": 7, "name": "eu-summary", "problems": []}),
        ),
        _ => None,
    });
    let dir = workspace("create");
    std::fs::write(dir.join("flow.yaml"), DRAFT_YAML).unwrap();
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "create",
            "--project",
            "1",
            "--name",
            "eu-summary",
            "--description",
            "EU",
            "-f",
            "flow.yaml",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows").body,
        json!({"projectId": 1, "name": "eu-summary", "description": "EU", "draft": draft_json()})
    );
    assert!(shown.contains("created flow 7 (eu-summary)"), "{shown}");
}

#[test]
fn create_from_a_template_sends_the_templates_draft() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flow-templates") => ok(json!({"items": [
            {"id": "webhook-then-message", "title": "Webhook, then a message", "draft": {"steps": [{"id": "hook", "kind": "webhook_trigger"}], "wires": []}},
        ]})),
        ("POST", "/v1/flows") => ok(json!({"flowId": 8, "name": "hooked", "problems": []})),
        _ => None,
    });
    let dir = workspace("template");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "create",
            "--project",
            "1",
            "--name",
            "hooked",
            "--template",
            "webhook-then-message",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows").body,
        json!({"projectId": 1, "name": "hooked", "draft": {"steps": [{"id": "hook", "kind": "webhook_trigger"}], "wires": []}})
    );
}

#[test]
fn get_shows_the_flow_and_its_draft_settings() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7") => ok(flow_record()),
        _ => None,
    });
    let dir = workspace("get");
    let shown = gz_ok(&dir, &base, &["flows", "get", "7"]);
    sent(&log, "GET", "/v1/flows/7");
    assert!(shown.contains("flow 7 · eu-summary"), "{shown}");
    assert!(shown.contains("draft revision   4"), "{shown}");
    assert!(shown.contains("spend cap (USD)  25"), "{shown}");
}

#[test]
fn update_pause_and_resume_patch_only_what_changes() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("PATCH", "/v1/flows/7") => ok(flow_record()),
        _ => None,
    });
    let dir = workspace("update");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "update",
            "7",
            "--name",
            "eu",
            "--max-active-runs",
            "3",
        ],
    );
    assert_eq!(
        sent(&log, "PATCH", "/v1/flows/7").body,
        json!({"name": "eu", "maxActiveRuns": 3})
    );
    log.lock().unwrap().clear();
    gz_ok(&dir, &base, &["flows", "pause", "7"]);
    assert_eq!(
        sent(&log, "PATCH", "/v1/flows/7").body,
        json!({"isPaused": true})
    );
    log.lock().unwrap().clear();
    gz_ok(&dir, &base, &["flows", "resume", "7"]);
    assert_eq!(
        sent(&log, "PATCH", "/v1/flows/7").body,
        json!({"isPaused": false})
    );
}

#[test]
fn delete_asks_first_and_sends_nothing_without_yes() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("DELETE", "/v1/flows/7") => ok(json!({"deleted": true})),
        _ => None,
    });
    let dir = workspace("delete");
    let refused = gz_fails(&dir, &base, &["flows", "delete", "7"]);
    assert!(refused.contains("--yes"), "{refused}");
    nothing_sent(&log, "DELETE");
    gz_ok(&dir, &base, &["flows", "delete", "7", "--yes"]);
    sent(&log, "DELETE", "/v1/flows/7");
}

// ---- drafts ----

#[test]
fn pull_then_push_sends_the_pulled_revision_and_moves_the_header() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7") => ok(flow_record()),
        ("PUT", "/v1/flows/7/draft") => {
            ok(json!({"flowId": 7, "draftRevision": 5, "problems": []}))
        }
        _ => None,
    });
    let dir = workspace("pullpush");
    gz_ok(
        &dir,
        &base,
        &["flows", "draft", "pull", "7", "--file", "flow.yaml"],
    );
    let pulled = std::fs::read_to_string(dir.join("flow.yaml")).unwrap();
    assert!(
        pulled.starts_with("# gz flow draft · flow 7 · revision 4"),
        "{pulled}"
    );
    let shown = gz_ok(
        &dir,
        &base,
        &["flows", "draft", "push", "7", "-f", "flow.yaml"],
    );
    assert_eq!(
        sent(&log, "PUT", "/v1/flows/7/draft").body,
        json!({"expectedRevision": 4, "draft": draft_json()})
    );
    assert!(shown.contains("revision 5"), "{shown}");
    let moved = std::fs::read_to_string(dir.join("flow.yaml")).unwrap();
    assert!(
        moved.starts_with("# gz flow draft · flow 7 · revision 5"),
        "{moved}"
    );
}

#[test]
fn a_stale_push_says_someone_else_saved_and_how_to_go_on() {
    let (base, _) = stub(|method, path| match (method, path) {
        ("PUT", "/v1/flows/7/draft") => reply(
            "409 Conflict",
            json!({"error": "DraftChanged", "message": "Flow 7's draft was saved by someone else since you opened it", "details": {"draftRevision": 6}}),
        ),
        _ => None,
    });
    let dir = workspace("stale");
    std::fs::write(dir.join("flow.yaml"), DRAFT_YAML).unwrap();
    let refused = gz_fails(
        &dir,
        &base,
        &[
            "flows",
            "draft",
            "push",
            "7",
            "-f",
            "flow.yaml",
            "--revision",
            "3",
        ],
    );
    assert!(refused.contains("saved by someone else"), "{refused}");
    assert!(refused.contains("gz flows draft pull 7"), "{refused}");
}

#[test]
fn a_push_without_a_revision_is_refused_before_sending() {
    let (base, log) = stub(|_, _| None);
    let dir = workspace("norev");
    std::fs::write(dir.join("flow.yaml"), DRAFT_YAML).unwrap();
    let refused = gz_fails(
        &dir,
        &base,
        &["flows", "draft", "push", "7", "-f", "flow.yaml"],
    );
    assert!(refused.contains("--revision"), "{refused}");
    nothing_sent(&log, "PUT");
}

#[test]
fn validate_sends_the_file_and_fails_on_problems() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flow-drafts/validate") => ok(json!({"isValid": false, "problems": [
            {"path": "steps[1].config.values", "message": "Set 1 to 100 values", "step": "prepare"},
        ]})),
        _ => None,
    });
    let dir = workspace("validate");
    std::fs::write(dir.join("flow.yaml"), DRAFT_YAML).unwrap();
    let refused = gz_fails(
        &dir,
        &base,
        &["flows", "draft", "validate", "-f", "flow.yaml"],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flow-drafts/validate").body,
        json!({"draft": draft_json()})
    );
    assert!(refused.contains("Set 1 to 100 values"), "{refused}");
}

#[test]
fn pin_and_unpin_send_the_current_revision() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7") => ok(flow_record()),
        ("PUT", "/v1/flows/7/draft/test-pins/prepare") => ok(flow_record()),
        ("DELETE", "/v1/flows/7/draft/test-pins/prepare") => ok(flow_record()),
        _ => None,
    });
    let dir = workspace("pins");
    gz_ok(
        &dir,
        &base,
        &["flows", "draft", "pin", "7", "prepare", "--from-run", "r-1"],
    );
    assert_eq!(
        sent(&log, "PUT", "/v1/flows/7/draft/test-pins/prepare").body,
        json!({"expectedRevision": 4, "fromRunId": "r-1"})
    );
    gz_ok(&dir, &base, &["flows", "draft", "unpin", "7", "prepare"]);
    assert_eq!(
        query_of(&sent(&log, "DELETE", "/v1/flows/7/draft/test-pins/prepare")),
        "expectedRevision=4"
    );
}

#[test]
fn cost_sends_a_file_as_the_draft_to_price() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/cost-estimate") => ok(json!({
            "label": "Estimate from the last 3 finished runs",
            "live": {"version": 2, "perRunUsd": 1.5},
            "draft": {"perRunUsd": 2.25},
            "differenceUsd": 0.75,
            "steps": [{"stepKey": "prepare", "kind": "set_values", "change": "changed",
                       "live": {"perRunUsd": 1.5, "basis": "history"}, "draft": {"perRunUsd": 2.25, "basis": "history"},
                       "differenceUsd": 0.75}],
            "runsConsidered": 3, "computeUsdPerHour": 0.2,
        })),
        _ => None,
    });
    let dir = workspace("cost");
    std::fs::write(dir.join("flow.yaml"), DRAFT_YAML).unwrap();
    let shown = gz_ok(&dir, &base, &["flows", "cost", "7", "-f", "flow.yaml"]);
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/cost-estimate").body,
        json!({"draft": draft_json()})
    );
    assert!(shown.contains("live v2  $1.50 a run"), "{shown}");
    assert!(shown.contains("change    $0.75"), "{shown}");
}

// ---- versions ----

#[test]
fn publish_sends_the_drafts_revision_and_note() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7") => ok(flow_record()),
        ("POST", "/v1/flows/7/versions") => ok(json!({"version": 3, "isLive": true})),
        _ => None,
    });
    let dir = workspace("publish");
    let refused = gz_fails(
        &dir,
        &base,
        &["flows", "versions", "publish", "7", "--note", "weekly"],
    );
    assert!(refused.contains("--yes"), "{refused}");
    nothing_sent(&log, "POST");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows", "versions", "publish", "7", "--note", "weekly", "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/versions").body,
        json!({"expectedRevision": 4, "note": "weekly"})
    );
    assert!(shown.contains("published flow 7 version 3"), "{shown}");
}

#[test]
fn a_draft_with_problems_is_not_published() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7") => {
            let mut flow = flow_record();
            flow["problems"] = json!([{"path": "runAs", "message": "Pick a connection to run as"}]);
            ok(flow)
        }
        _ => None,
    });
    let dir = workspace("publishbad");
    let refused = gz_fails(&dir, &base, &["flows", "versions", "publish", "7", "--yes"]);
    assert!(refused.contains("Pick a connection to run as"), "{refused}");
    nothing_sent(&log, "POST");
}

#[test]
fn versions_list_show_and_set_live() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/versions") => ok(json!({"items": [
            {"version": 2, "isLive": true, "note": "weekly", "publishedBy": "ada", "publishedAt": "2026-12-01T10:00:00Z"},
        ]})),
        ("GET", "/v1/flows/7/versions/2") => {
            ok(json!({"version": 2, "note": "weekly", "definition": draft_json()}))
        }
        ("PUT", "/v1/flows/7/live-version") => ok(json!({"liveVersion": 1})),
        _ => None,
    });
    let dir = workspace("versions");
    assert!(gz_ok(&dir, &base, &["flows", "versions", "list", "7"]).contains("weekly"));
    let shown = gz_ok(&dir, &base, &["flows", "versions", "show", "7", "2"]);
    assert!(shown.contains("prepare"), "{shown}");
    gz_ok(
        &dir,
        &base,
        &["flows", "versions", "set-live", "7", "1", "--yes"],
    );
    assert_eq!(
        sent(&log, "PUT", "/v1/flows/7/live-version").body,
        json!({"version": 1})
    );
}

// ---- runs ----

fn run_detail(status: &str) -> Value {
    json!({
        "runId": "r-9", "flowId": 7, "status": status, "isTest": false, "version": 2,
        "spendCapUsd": 25, "spentUsd": 0.5, "error": if status == "failed" { json!("Step “Prepare” failed: boom") } else { Value::Null },
        "steps": [
            {"stepRunId": 1, "stepKey": "start", "stepKind": "manual_trigger", "attempt": 1, "status": "succeeded",
             "startedAt": "2026-12-09T10:00:00Z", "finishedAt": "2026-12-09T10:00:00Z"},
            {"stepRunId": 2, "stepKey": "prepare", "stepKind": "set_values", "attempt": 1,
             "status": if status == "failed" { "failed" } else { "succeeded" },
             "error": if status == "failed" { json!("boom") } else { Value::Null },
             "startedAt": "2026-12-09T10:00:00Z", "finishedAt": "2026-12-09T10:00:02Z"},
        ],
        "waits": [],
    })
}

fn version_two() -> Reply {
    ok(json!({"version": 2, "definition": draft_json()}))
}

#[test]
fn a_real_run_asks_first_then_follows_to_the_end() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/runs") => {
            reply("202 Accepted", json!({"runId": "r-9", "status": "queued"}))
        }
        ("GET", "/v1/flows/7/runs/r-9") => ok(run_detail("succeeded")),
        ("GET", "/v1/flows/7/versions/2") => version_two(),
        _ => None,
    });
    let dir = workspace("run");
    let refused = gz_fails(&dir, &base, &["flows", "run", "7"]);
    assert!(refused.contains("--yes"), "{refused}");
    nothing_sent(&log, "POST");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "run",
            "7",
            "--param",
            "region=APAC",
            "--param",
            "limit=5",
            "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/runs").body,
        json!({"draft": false, "parameters": {"region": "APAC", "limit": 5}})
    );
    assert!(shown.contains("run r-9 succeeded"), "{shown}");
}

#[test]
fn a_test_sends_every_test_option_and_detaches() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/runs") => reply(
            "202 Accepted",
            json!({"runId": "t-1", "status": "queued", "isTest": true}),
        ),
        _ => None,
    });
    let dir = workspace("test");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "run",
            "7",
            "--test",
            "--stop-after",
            "prepare",
            "--continue-from",
            "t-0",
            "--input-from",
            "last-run",
            "--allow-real-run",
            "email",
            "--detach",
            "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/runs").body,
        json!({"draft": true, "stopAfter": "prepare", "continueFrom": "t-0", "inputFrom": "lastRun", "allowRealRun": ["email"]})
    );
    assert!(shown.contains("t-1"), "{shown}");
}

#[test]
fn a_failed_run_exits_non_zero_with_a_rerun_hint() {
    let (base, _) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/runs/r-9") => ok(run_detail("failed")),
        ("GET", "/v1/flows/7/versions/2") => version_two(),
        _ => None,
    });
    let dir = workspace("failed");
    let refused = gz_fails(
        &dir,
        &base,
        &["flows", "runs", "show", "7", "r-9", "--watch"],
    );
    assert!(refused.contains("boom"), "{refused}");
    assert!(
        refused.contains("gz flows runs rerun 7 r-9 --from-step prepare"),
        "{refused}"
    );
}

#[test]
fn a_waiting_run_without_a_terminal_says_how_to_answer() {
    let (base, _) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/runs/r-9") => {
            let mut run = run_detail("waiting");
            run["steps"][1]["status"] = json!("waiting");
            run["waits"] = json!([{"waitId": 13, "stepRunId": 2, "kind": "approval", "status": "open",
                                   "approvers": ["ada"], "message": "Post it?"}]);
            ok(run)
        }
        ("GET", "/v1/flows/7/versions/2") => version_two(),
        _ => None,
    });
    let dir = workspace("waiting");
    let refused = gz_fails(
        &dir,
        &base,
        &["flows", "runs", "show", "7", "r-9", "--watch"],
    );
    assert!(
        refused.contains("gz flows waits decide 7 r-9 13 --approve"),
        "{refused}"
    );
}

#[test]
fn runs_list_pages_with_the_last_runs_time_and_id() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/runs/r-5") => {
            ok(json!({"runId": "r-5", "createdAt": "2026-12-09T10:00:00+00:00"}))
        }
        ("GET", "/v1/flows/7/runs") => ok(json!({
            "items": [{"runId": "r-4", "status": "succeeded"}, {"runId": "r-3", "status": "failed"}],
            "counts": {"succeeded": 12, "failed": 1, "retried": 2},
        })),
        _ => None,
    });
    let dir = workspace("runlist");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows", "runs", "list", "7", "--status", "retried", "--limit", "2", "--after", "r-5",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/flows/7/runs")),
        "limit=2&status=retried&beforeCreatedAt=2026-12-09T10%3A00%3A00%2B00%3A00&beforeRunId=r-5"
    );
    assert!(
        shown.contains("12 succeeded · 1 failed · 2 retried"),
        "{shown}"
    );
    assert!(
        shown.contains("gz flows runs list 7 --after r-3"),
        "{shown}"
    );
}

#[test]
fn cancel_and_rerun_from_a_step() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/runs/r-9") => ok(run_detail("failed")),
        ("POST", "/v1/flows/7/runs/r-9/cancel") => {
            ok(json!({"runId": "r-9", "status": "cancelled"}))
        }
        ("POST", "/v1/flows/7/runs/r-9/rerun") => {
            reply("202 Accepted", json!({"runId": "r-10", "status": "queued"}))
        }
        _ => None,
    });
    let dir = workspace("cancel");
    gz_fails(&dir, &base, &["flows", "runs", "cancel", "7", "r-9"]);
    nothing_sent(&log, "POST");
    assert!(gz_ok(
        &dir,
        &base,
        &["flows", "runs", "cancel", "7", "r-9", "--yes"]
    )
    .contains("cancelled"));
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "runs",
            "rerun",
            "7",
            "r-9",
            "--from-step",
            "prepare",
            "--detach",
            "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/runs/r-9/rerun").body,
        json!({"fromStep": "prepare"})
    );
    assert!(shown.contains("r-10"), "{shown}");
}

// ---- waits ----

#[test]
fn waits_are_decided_and_reminded() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/runs/r-9/waits/13/decision") => {
            ok(json!({"waitId": 13, "status": "rejected"}))
        }
        ("POST", "/v1/flows/7/runs/r-9/waits/13/remind") => reply(
            "409 Conflict",
            json!({"error": "SenderMissing", "message": "This approval step does not say who reminders come from."}),
        ),
        _ => None,
    });
    let dir = workspace("waits");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "waits",
            "decide",
            "7",
            "r-9",
            "13",
            "--reject",
            "--comment",
            "not this week",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/runs/r-9/waits/13/decision").body,
        json!({"decision": "rejected", "comment": "not this week"})
    );
    assert!(shown.contains("fail port"), "{shown}");
    let refused = gz_fails(&dir, &base, &["flows", "waits", "remind", "7", "r-9", "13"]);
    sent(&log, "POST", "/v1/flows/7/runs/r-9/waits/13/remind");
    assert!(refused.contains("gz flows mail-senders 7"), "{refused}");
}

// ---- triggers, schedules, backfills ----

#[test]
fn a_schedule_trigger_sends_cron_zone_and_catch_up() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/triggers") => {
            ok(json!({"triggerId": 39, "name": "nightly", "kind": "schedule"}))
        }
        _ => None,
    });
    let dir = workspace("schedule");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "add",
            "7",
            "--kind",
            "schedule",
            "--name",
            "nightly",
            "--cron",
            "0 2 * * *",
            "--time-zone",
            "Europe/London",
            "--catch-up",
            "every-missed",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/triggers").body,
        json!({"kind": "schedule", "name": "nightly", "isEnabled": true, "cronExpression": "0 2 * * *",
               "timeZone": "Europe/London", "catchUp": "every_missed"})
    );
}

#[test]
fn a_feed_trigger_carries_its_feed_and_statuses() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/triggers") => ok(json!({"triggerId": 40})),
        _ => None,
    });
    let dir = workspace("feedtrigger");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "add",
            "7",
            "--kind",
            "file-feed",
            "--name",
            "orders",
            "--feed",
            "3",
            "--status",
            "loaded",
            "--status",
            "failed",
            "--disabled",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/triggers").body,
        json!({"kind": "file_feed", "name": "orders", "isEnabled": false,
               "config": {"feedId": 3, "statuses": ["loaded", "failed"]}})
    );
}

const WEBHOOK_TOKEN: &str = "whk_secret_token_shown_once_0123456789";

#[test]
fn a_webhook_token_goes_to_a_private_file_and_never_to_the_screen() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/triggers") => ok(
            json!({"triggerId": 46, "name": "from-crm", "kind": "webhook", "token": WEBHOOK_TOKEN}),
        ),
        ("PATCH", "/v1/flows/7/triggers/46") => {
            ok(json!({"triggerId": 46, "kind": "webhook", "token": "whk_rotated_token_0123456789"}))
        }
        _ => None,
    });
    let dir = workspace("webhook");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "add",
            "7",
            "--kind",
            "webhook",
            "--name",
            "from-crm",
            "--out",
            "token.txt",
        ],
    );
    assert!(!shown.contains(WEBHOOK_TOKEN), "{shown}");
    assert_eq!(
        std::fs::read_to_string(dir.join("token.txt"))
            .unwrap()
            .trim(),
        WEBHOOK_TOKEN
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("token.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(shown.contains("/v1/webhooks/acme"), "{shown}");
    gz_fails(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "rotate-token",
            "7",
            "46",
            "--out",
            "new.txt",
        ],
    );
    nothing_sent(&log, "PATCH");
    let rotated = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "rotate-token",
            "7",
            "46",
            "--yes",
            "--out",
            "new.txt",
        ],
    );
    assert_eq!(
        sent(&log, "PATCH", "/v1/flows/7/triggers/46").body,
        json!({"rotateToken": true})
    );
    assert!(
        !rotated.contains("whk_rotated_token_0123456789"),
        "{rotated}"
    );
}

#[test]
fn firing_a_webhook_sends_the_token_as_a_bearer_and_the_data_as_body() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/webhooks/acme") => reply("202 Accepted", json!({"runId": "r-11"})),
        _ => None,
    });
    let dir = workspace("fire");
    std::fs::write(dir.join("token.txt"), format!("{WEBHOOK_TOKEN}\n")).unwrap();
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "fire",
            "--token-file",
            "token.txt",
            "--data",
            r#"{"order": 7}"#,
            "--yes",
        ],
    );
    let call = sent(&log, "POST", "/v1/webhooks/acme");
    assert_eq!(call.body, json!({"order": 7}));
    assert_eq!(
        call.authorization.as_deref(),
        Some(format!("Bearer {WEBHOOK_TOKEN}").as_str())
    );
    assert!(shown.contains("r-11"), "{shown}");
    assert!(!shown.contains(WEBHOOK_TOKEN), "{shown}");
}

#[test]
fn a_trigger_update_merges_one_setting_into_the_whole_config() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/flows/7/triggers") => ok(json!({"items": [
            {"triggerId": 40, "kind": "table_change", "name": "orders", "isEnabled": false,
             "config": {"table": "Lakehouse.sales.orders", "operations": ["append"]}},
        ]})),
        ("PATCH", "/v1/flows/7/triggers/40") => ok(json!({"triggerId": 40})),
        ("DELETE", "/v1/flows/7/triggers/40") => ok(json!({"deleted": true})),
        _ => None,
    });
    let dir = workspace("trigupdate");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "triggers",
            "update",
            "7",
            "40",
            "--operation",
            "delete",
            "--enable",
        ],
    );
    assert_eq!(
        sent(&log, "PATCH", "/v1/flows/7/triggers/40").body,
        json!({"isEnabled": true, "config": {"table": "Lakehouse.sales.orders", "operations": ["delete"]}})
    );
    gz_fails(&dir, &base, &["flows", "triggers", "delete", "7", "40"]);
    nothing_sent(&log, "DELETE");
    gz_ok(
        &dir,
        &base,
        &["flows", "triggers", "delete", "7", "40", "--yes"],
    );
    sent(&log, "DELETE", "/v1/flows/7/triggers/40");
}

#[test]
fn schedules_flows_lists_every_flow_schedule() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/schedules") => ok(json!({"items": [
            {"flowId": 7, "flowName": "eu-summary", "triggerId": 39, "name": "nightly", "kind": "schedule",
             "cronExpression": "30 3 * * 1-5", "timeZone": "Europe/London", "isEnabled": true,
             "flowIsPaused": false, "liveVersion": 2, "nextRunAt": "2026-12-10T03:30:00+00:00", "lastRun": null},
        ]})),
        _ => None,
    });
    let dir = workspace("schedules");
    let shown = gz_ok(&dir, &base, &["schedules", "flows", "--project", "1"]);
    assert_eq!(query_of(&sent(&log, "GET", "/v1/schedules")), "projectId=1");
    assert!(shown.contains("30 3 * * 1-5 (Europe/London)"), "{shown}");
}

#[test]
fn backfills_are_created_listed_and_cancelled() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/flows/7/backfills") => {
            ok(json!({"backfillId": 41, "logicalDates": ["a", "b", "c"]}))
        }
        ("GET", "/v1/flows/7/backfills") => {
            ok(json!({"items": [{"backfillId": 41, "status": "running", "dateCount": 3}]}))
        }
        ("POST", "/v1/flows/7/backfills/41/cancel") => {
            ok(json!({"backfillId": 41, "status": "cancelled"}))
        }
        _ => None,
    });
    let dir = workspace("backfills");
    let refused = gz_fails(
        &dir,
        &base,
        &[
            "flows",
            "backfills",
            "create",
            "7",
            "--from",
            "2026-12-01",
            "--to",
            "2026-12-04T00:00:00Z",
            "--trigger",
            "39",
            "--yes",
        ],
    );
    assert!(refused.contains("UTC offset"), "{refused}");
    nothing_sent(&log, "POST");
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "backfills",
            "create",
            "7",
            "--from",
            "2026-12-01T00:00:00Z",
            "--to",
            "2026-12-04T00:00:00Z",
            "--trigger",
            "39",
            "--order",
            "newest-first",
            "--max-at-once",
            "2",
            "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/flows/7/backfills").body,
        json!({"rangeStart": "2026-12-01T00:00:00Z", "rangeEnd": "2026-12-04T00:00:00Z", "triggerId": 39,
               "runOrder": "newest_first", "maxAtOnce": 2})
    );
    assert!(
        shown.contains("backfill 41 created for 3 date(s)"),
        "{shown}"
    );
    assert!(gz_ok(&dir, &base, &["flows", "backfills", "list", "7"]).contains("running"));
    gz_ok(
        &dir,
        &base,
        &["flows", "backfills", "cancel", "7", "41", "--yes"],
    );
    sent(&log, "POST", "/v1/flows/7/backfills/41/cancel");
}

// ---- catalogs ----

#[test]
fn step_kinds_templates_senders_service_account_and_agent_flows() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/step-kinds") => ok(json!({"items": [
            {"kind": "repeat_until", "title": "Repeat until", "about": "Run a flow round after round.",
             "ports": ["pass", "fail"], "isTrigger": false, "settings": ["flowId", "maxRounds", "parameters", "until"],
             "emptyConfigProblems": ["Say when to stop"], "testPolicy": "runs"},
        ]})),
        ("GET", "/v1/flow-templates") => ok(json!({"items": [
            {"id": "webhook-then-message", "title": "Webhook, then a message", "stepKinds": ["webhook_trigger", "message"], "toFill": ["post"]},
        ]})),
        ("GET", "/v1/flows/7/mail-senders") => ok(
            json!({"senders": [{"email": "ops@acme.test", "verified": true}], "domains": [], "listAvailable": true}),
        ),
        ("GET", "/v1/service-account") => ok(json!({"isServiceAccount": true})),
        ("GET", "/v1/agents/00000000-0000-4000-8000-000000000001/flows") => ok(json!({
            "flows": [{"flowId": 7, "name": "eu-summary", "projectId": 1, "liveVersion": 2, "inLive": true, "inDraft": false,
                       "steps": [{"key": "draft", "title": "Draft", "kind": "agent"}]}],
            "hiddenCount": 2,
        })),
        _ => None,
    });
    let dir = workspace("catalogs");
    let kinds = gz_ok(&dir, &base, &["flows", "step-kinds", "repeat_until"]);
    assert!(
        kinds.contains("flowId, maxRounds, parameters, until"),
        "{kinds}"
    );
    assert!(gz_ok(&dir, &base, &["flows", "templates"]).contains("webhook-then-message"));
    assert!(gz_ok(&dir, &base, &["flows", "mail-senders", "7"]).contains("ops@acme.test"));
    assert!(gz_ok(&dir, &base, &["flows", "service-account"]).contains("yes"));
    let used = gz_ok(
        &dir,
        &base,
        &["agents", "flows", "00000000-0000-4000-8000-000000000001"],
    );
    assert!(used.contains("eu-summary"), "{used}");
    assert!(used.contains("2 more flows"), "{used}");
    sent(
        &log,
        "GET",
        "/v1/agents/00000000-0000-4000-8000-000000000001/flows",
    );
}

// ---- file feeds ----

fn feed_record() -> Value {
    json!({
        "feedId": 3, "name": "orders-landing", "status": "live", "projectId": 1,
        "connectionName": "retail", "folder": "landing/orders/", "filePattern": "orders_*.csv", "format": "csv",
        "target": {"connection": "Lakehouse", "namespace": "sales", "table": "orders"},
        "usedBy": [{"flowId": 7, "flowName": "eu-summary", "triggerId": 40, "name": "orders", "isEnabled": true}],
    })
}

#[test]
fn feeds_are_listed_read_created_and_changed() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/file-feeds") => ok(json!({"items": [feed_record()]})),
        ("GET", "/v1/file-feeds/3") => ok(feed_record()),
        ("POST", "/v1/file-feeds") => ok(json!({"feedId": 4})),
        ("PATCH", "/v1/file-feeds/3") => ok(feed_record()),
        ("POST", "/v1/file-feeds/3/pause") => ok(feed_record()),
        ("POST", "/v1/file-feeds/3/resume") => ok(feed_record()),
        _ => None,
    });
    let dir = workspace("feeds");
    let listed = gz_ok(&dir, &base, &["flows", "feeds", "list", "--project", "1"]);
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/file-feeds")),
        "projectId=1"
    );
    assert!(listed.contains("Lakehouse.sales.orders"), "{listed}");
    assert!(gz_ok(&dir, &base, &["flows", "feeds", "get", "3"]).contains("eu-summary"));

    gz_ok(&dir, &base, &["flows", "feeds", "init", "feed.yaml"]);
    gz_ok(
        &dir,
        &base,
        &["flows", "feeds", "create", "-f", "feed.yaml"],
    );
    let created = sent(&log, "POST", "/v1/file-feeds").body;
    assert_eq!(created["connectionName"], "retail");
    assert_eq!(
        created["target"],
        json!({"connection": "Lakehouse", "namespace": "sales", "table": "orders"})
    );
    assert_eq!(created["runAs"], "Nightly runner");

    std::fs::write(dir.join("change.yaml"), "schemaMode: evolving\n").unwrap();
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "update",
            "3",
            "-f",
            "change.yaml",
            "--load-every",
            "900",
        ],
    );
    assert_eq!(
        sent(&log, "PATCH", "/v1/file-feeds/3").body,
        json!({"schemaMode": "evolving", "loadEverySeconds": 900})
    );
    gz_ok(&dir, &base, &["flows", "feeds", "pause", "3"]);
    sent(&log, "POST", "/v1/file-feeds/3/pause");
    gz_ok(&dir, &base, &["flows", "feeds", "resume", "3"]);
    sent(&log, "POST", "/v1/file-feeds/3/resume");
}

#[test]
fn feed_delete_and_replay_ask_first() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("DELETE", "/v1/file-feeds/3") => ok(json!({"deleted": true})),
        ("POST", "/v1/file-feeds/3/replay") => ok(json!({"replayed": 2})),
        _ => None,
    });
    let dir = workspace("feeddelete");
    gz_fails(&dir, &base, &["flows", "feeds", "delete", "3"]);
    gz_fails(
        &dir,
        &base,
        &["flows", "feeds", "replay", "3", "--file-id", "5"],
    );
    nothing_sent(&log, "DELETE");
    nothing_sent(&log, "POST");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "delete",
            "3",
            "--keep-loader-job",
            "--yes",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "DELETE", "/v1/file-feeds/3")),
        "keepLoaderJob=true"
    );
    let shown = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "replay",
            "3",
            "--file-id",
            "5",
            "--file-id",
            "6",
            "--yes",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/file-feeds/3/replay").body,
        json!({"fileIds": [5, 6]})
    );
    assert!(shown.contains("2 file(s) load again"), "{shown}");
}

#[test]
fn feed_batches_files_and_health_send_their_filters() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/file-feeds/3/batches") => {
            ok(json!({"items": [{"batchId": 9, "status": "loaded"}]}))
        }
        ("GET", "/v1/file-feeds/3/files") => ok(json!({
            "items": [{"fileId": 21, "name": "orders_1.csv", "state": "failed"}],
            "counts": {"pending": 2, "loaded": 7, "failed": 1, "all": 10},
        })),
        ("GET", "/v1/file-feeds/3/health") => ok(json!({
            "status": "live", "arrivalStatus": "onTime", "pendingFiles": 2, "costThisWeekUsd": 1.25,
            "hours": [{"hour": "2026-12-09T10:00:00Z", "loaded": 3}, {"hour": "2026-12-09T11:00:00Z", "loaded": 0}],
        })),
        _ => None,
    });
    let dir = workspace("feedlists");
    gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "batches",
            "3",
            "--before",
            "12",
            "--from",
            "2026-12-01T00:00:00Z",
            "--limit",
            "20",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/file-feeds/3/batches")),
        "limit=20&beforeBatchId=12&from=2026-12-01T00%3A00%3A00Z"
    );
    let files = gz_ok(
        &dir,
        &base,
        &[
            "flows", "feeds", "files", "3", "--state", "failed", "--batch", "9", "--search",
            "orders", "--limit", "1",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/file-feeds/3/files")),
        "state=failed&batchId=9&search=orders&limit=1"
    );
    assert!(
        files.contains("10 files: 2 pending · 7 loaded · 1 failed"),
        "{files}"
    );
    assert!(
        files.contains("gz flows feeds files 3 --after 21"),
        "{files}"
    );
    let health = gz_ok(
        &dir,
        &base,
        &["flows", "feeds", "health", "3", "--hours", "48"],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/file-feeds/3/health")),
        "hours=48"
    );
    assert!(health.contains("$1.25"), "{health}");
}

#[test]
fn feed_preview_and_cost_send_the_folder_and_window() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("POST", "/v1/file-feeds/preview") => ok(json!({
            "items": [{"name": "orders_1.csv", "matches": true, "sizeBytes": 120}], "matched": 1, "listed": 3, "truncated": false,
        })),
        ("GET", "/v1/file-feeds/cost-estimate") => ok(json!({
            "windows": [{"windowSeconds": 300, "expectedMonthlyUsd": 2.22, "batchesPerMonthExpected": 1200,
                         "maxMonthlyUsd": 14.62, "batchesPerMonthMax": 8640}],
            "selected": {"windowSeconds": 900, "expectedMonthlyUsd": 2.0, "batchesPerMonthExpected": 1000,
                         "maxMonthlyUsd": 5.02, "batchesPerMonthMax": 2880},
            "filesPerDay": 40.0,
            "assumptions": {"loadSecondsPerBatch": 30.0, "computeUsdPerHour": 0.2, "watchUsdPerMonth": 0.22},
        })),
        _ => None,
    });
    let dir = workspace("feedpreview");
    let preview = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "preview",
            "--connection",
            "retail",
            "--folder",
            "landing/",
            "--pattern",
            "orders_*.csv",
            "--subfolders",
        ],
    );
    assert_eq!(
        sent(&log, "POST", "/v1/file-feeds/preview").body,
        json!({"connectionName": "retail", "folder": "landing/", "filePattern": "orders_*.csv", "includeSubfolders": true})
    );
    assert!(preview.contains("1 of 3 files match"), "{preview}");
    let cost = gz_ok(
        &dir,
        &base,
        &[
            "flows",
            "feeds",
            "cost",
            "--window",
            "900",
            "--files-per-day",
            "40",
            "--feed",
            "3",
        ],
    );
    assert_eq!(
        query_of(&sent(&log, "GET", "/v1/file-feeds/cost-estimate")),
        "windowSeconds=900&filesPerDay=40&feedId=3"
    );
    assert!(cost.contains("15m"), "{cost}");
    assert!(cost.contains("40 files a day"), "{cost}");
}

// Agent ids are UUIDs: anything else is looked up as a name.
#[test]
fn add_sub_agent_patches_the_whole_list() {
    let (base, log) = stub(|method, path| match (method, path) {
        ("GET", "/v1/agents/1a37e97d-893f-47ea-af39-ef5ba85b0001") => ok(
            json!({"id": "1a37e97d-893f-47ea-af39-ef5ba85b0001", "subAgents": [{"agentId": "c1", "alias": "billing"}]}),
        ),
        ("PATCH", "/v1/agents/1a37e97d-893f-47ea-af39-ef5ba85b0001") => {
            ok(json!({"id": "1a37e97d-893f-47ea-af39-ef5ba85b0001"}))
        }
        _ => None,
    });
    let dir = workspace("subagents");
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "add-sub-agent",
            "1a37e97d-893f-47ea-af39-ef5ba85b0001",
            "1a37e97d-893f-47ea-af39-ef5ba85b0c02",
            "--alias",
            "refunds",
            "--description",
            "Issues refunds",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let log = log.lock().unwrap();
    assert_eq!(
        find(
            &log,
            "PATCH",
            "/v1/agents/1a37e97d-893f-47ea-af39-ef5ba85b0001"
        )
        .body,
        json!({"subAgents": [
            {"agentId": "c1", "alias": "billing"},
            {"agentId": "1a37e97d-893f-47ea-af39-ef5ba85b0c02", "alias": "refunds", "description": "Issues refunds"},
        ]})
    );
}

#[test]
fn invoke_shows_called_agents_and_handoffs() {
    let (base, _) = stub(|method, path| match (method, path) {
        ("POST", "/v1/agents/1a37e97d-893f-47ea-af39-ef5ba85b0001/invoke") => {
            ok(json!({"runId": "r1", "sessionId": "s1"}))
        }
        ("GET", "/v1/agents/1a37e97d-893f-47ea-af39-ef5ba85b0001/runs/r1/events") => {
            events(sse(&[
                (
                    "subagent_started",
                    json!({"subagentId": "sa_1", "name": "billing", "agentId": "c1"}),
                ),
                (
                    "subagent_tool",
                    json!({"subagentId": "sa_1", "toolName": "run_sql", "status": "started"}),
                ),
                (
                    "subagent_finished",
                    json!({"subagentId": "sa_1", "status": "completed", "summary": "Invoice 42 is paid", "durationMs": 800}),
                ),
                (
                    "handoff",
                    json!({"fromAlias": "billing", "toAlias": "refunds", "reason": "customer wants a refund"}),
                ),
                ("llm_chunk", json!({"text": "Invoice 42 was paid on time."})),
                ("run_status", json!({"status": "completed"})),
            ]))
        }
        _ => None,
    });
    let dir = workspace("invoke");
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "invoke",
            "1a37e97d-893f-47ea-af39-ef5ba85b0001",
            "Was invoice 42 paid?",
        ],
    );
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(plain(&out.stdout).contains("Invoice 42 was paid on time."));
    // Shared crate::subagents rendering: one line when a called agent
    // starts, one when it ends, and one per swarm handoff.
    assert!(stderr.contains("⚙ Agent(billing) … started"), "{stderr}");
    assert!(
        stderr.contains("⚙ Agent(billing) ✓ done (800ms)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("⇢ billing → refunds (customer wants a refund)"),
        "{stderr}"
    );
}
