//! `gz agents alerts | versions | clone | templates | assist-instructions |
//! dry-run | replay | external-access | client-tokens` against a stub agent
//! builder: each command's exact request and what it prints. Each gz run has
//! its own config folder; nothing leaves 127.0.0.1.

mod common;

use common::Recorded;
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const AGENT: &str = "3f2b6c1e-8a4d-4c2b-9e1f-0a1b2c3d4e5f";
const RULE: &str = "7d0c1b2a-3e4f-4a5b-8c6d-7e8f9a0b1c2d";
const TOKEN_ID: &str = "11111111-2222-4333-8444-555555555555";
const RUN: &str = "99999999-8888-4777-8666-555555555555";
const SECRET: &str = "gzi_s3cr3t-value-never-logged-WXYZ";

/// One canned answer: method, path with query, status line, JSON body.
type Route = (&'static str, String, &'static str, Value);

/// An agent builder that answers `routes` (404 for anything else) and
/// records every request.
fn serve(routes: Vec<Route>) -> (u16, Arc<Mutex<Vec<Recorded>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(request) = common::read_request(&mut stream) else {
                continue;
            };
            log.lock().unwrap().push(request.clone());
            let answer = routes.iter().find(|(method, target, _, _)| {
                *method == request.method && *target == request.target
            });
            match answer {
                Some((_, _, status, body)) if body.is_null() => {
                    common::respond(&mut stream, status, "application/json", "")
                }
                Some((_, _, status, body)) => {
                    common::respond(&mut stream, status, "application/json", &body.to_string())
                }
                None => common::respond(
                    &mut stream,
                    "404 Not Found",
                    "application/json",
                    r#"{"detail":"no such route"}"#,
                ),
            }
        }
    });
    (port, seen)
}

fn config_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("gz-agent-lifecycle-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(port: u16, name: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in ["GZ_DOMAIN", "GZ_AUTH_HOST", "GZ_API_KEY"] {
        cmd.env_remove(var);
    }
    cmd.args(args)
        .env("XDG_CONFIG_HOME", config_dir(name))
        .env("GZ_PROFILE", "agent-lifecycle-test")
        .env("GZ_HOST", format!("http://127.0.0.1:{port}"))
        .env("GZ_TOKEN", "stub-test-token")
        .env("GZ_SITE", "acme")
        .env("GZ_CLIENT", "dev")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    common::plain(&[out.stdout.as_slice(), out.stderr.as_slice()].concat())
}

fn json_out(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("not JSON: {}", text(out)))
}

fn agent(rest: &str) -> String {
    format!("/v1/agents/{AGENT}{rest}")
}

/// The requests the stub saw, as `(method, target, body)`.
fn requests(seen: &Arc<Mutex<Vec<Recorded>>>) -> Vec<(String, String, Value)> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|r| (r.method.clone(), r.target.clone(), r.body.clone()))
        .collect()
}

fn one_request(seen: &Arc<Mutex<Vec<Recorded>>>) -> (String, String, Value) {
    let all = requests(seen);
    assert_eq!(all.len(), 1, "{all:?}");
    all.into_iter().next().unwrap()
}

fn rule() -> Value {
    json!({
        "id": RULE, "agentId": AGENT, "kind": "run_failures", "threshold": 0.1,
        "windowMinutes": 30, "minRuns": 5, "cooldownMinutes": 60, "enabled": true,
        "lastFiredAt": null, "createdBy": "kim", "emailTo": ["ops@acme.com"], "emailCc": [],
        "emailFrom": "alerts@acme.com", "lastEmail": null
    })
}

fn draft(version: u64) -> Value {
    json!({"id": "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee", "name": "copy", "version": version,
        "approvalStatus": "draft"})
}

fn client_token(with_secret: bool) -> Value {
    let mut token = json!({
        "tokenId": TOKEN_ID, "name": "acme-prod", "customerRef": "acme", "connectionName": "agentconn",
        "status": "active", "expiresAt": null, "createdBy": "kim", "createdAt": "2026-12-01T10:00:00Z",
        "lastUsedAt": null, "revokedBy": null, "revokedAt": null, "rateLimitPerMinute": 60
    });
    if with_secret {
        token["token"] = json!(SECRET);
    }
    token
}

// ---------- alerts ----------

#[test]
fn alerts_list_shows_each_rule_readably() {
    let (port, seen) = serve(vec![(
        "GET",
        agent("/alerts"),
        "200 OK",
        json!({"items": [rule()]}),
    )]);

    let out = gz(port, "alerts-list", &["agents", "alerts", "list", AGENT]);

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(
        shown.contains("≥ 10%") && shown.contains("30 min"),
        "{shown}"
    );
    assert!(shown.contains("ops@acme.com"), "{shown}");
    assert_eq!(
        one_request(&seen),
        ("GET".into(), agent("/alerts"), Value::Null)
    );
}

#[test]
fn alerts_create_sends_the_rule_and_its_email() {
    let (port, seen) = serve(vec![("POST", agent("/alerts"), "201 Created", rule())]);

    let out = gz(
        port,
        "alerts-create",
        &[
            "--json",
            "agents",
            "alerts",
            "create",
            AGENT,
            "--kind",
            "run-failures",
            "--threshold",
            "10%",
            "--window-minutes",
            "30",
            "--email-to",
            "ops@acme.com",
            "--email-to",
            "kim",
            "--email-cc",
            "lead@acme.com",
            "--email-from",
            "alerts@acme.com",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let (method, target, body) = one_request(&seen);
    assert_eq!((method.as_str(), target), ("POST", agent("/alerts")));
    assert_eq!(
        body,
        json!({"kind": "run_failures", "threshold": "0.1", "windowMinutes": 30, "minRuns": 5,
            "cooldownMinutes": 60, "emailTo": ["ops@acme.com", "kim"], "emailCc": ["lead@acme.com"],
            "emailFrom": "alerts@acme.com"})
    );
    assert_eq!(json_out(&out), rule());
}

#[test]
fn alerts_create_refuses_a_rate_above_one_before_sending() {
    let (port, seen) = serve(vec![]);

    let out = gz(
        port,
        "alerts-create-bad",
        &[
            "agents",
            "alerts",
            "create",
            AGENT,
            "--kind",
            "run-failures",
            "--threshold",
            "5",
        ],
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("--threshold 5%"), "{}", text(&out));
    assert!(requests(&seen).is_empty());
}

#[test]
fn alerts_edit_patches_only_the_given_fields() {
    let path = agent(&format!("/alerts/{RULE}"));
    let (port, seen) = serve(vec![("PATCH", path.clone(), "200 OK", rule())]);

    let out = gz(
        port,
        "alerts-edit",
        &[
            "agents",
            "alerts",
            "edit",
            AGENT,
            RULE,
            "--threshold",
            "0.2",
            "--disable",
            "--no-email",
            "--clear-email-from",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("alert rule changed"), "{}", text(&out));
    assert_eq!(
        one_request(&seen),
        (
            "PATCH".into(),
            path,
            json!({"threshold": "0.2", "enabled": false, "emailTo": [], "emailFrom": null})
        )
    );
}

#[test]
fn alerts_edit_of_a_missing_rule_says_how_to_find_one() {
    let (port, _seen) = serve(vec![]);

    let out = gz(
        port,
        "alerts-edit-missing",
        &["agents", "alerts", "edit", AGENT, RULE, "--enable"],
    );

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(
        shown.contains(&format!("gz agents alerts list {AGENT}")),
        "{shown}"
    );
}

#[test]
fn alerts_delete_asks_unless_yes() {
    let path = agent(&format!("/alerts/{RULE}"));
    let (port, seen) = serve(vec![(
        "DELETE",
        path.clone(),
        "204 No Content",
        Value::Null,
    )]);

    let refused = gz(
        port,
        "alerts-delete-no",
        &["agents", "alerts", "delete", AGENT, RULE],
    );
    assert!(!refused.status.success());
    assert!(text(&refused).contains("--yes"), "{}", text(&refused));
    assert!(requests(&seen).is_empty());

    let out = gz(
        port,
        "alerts-delete",
        &["agents", "alerts", "delete", AGENT, RULE, "--yes"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("deleted"), "{}", text(&out));
    assert_eq!(one_request(&seen), ("DELETE".into(), path, Value::Null));
}

#[test]
fn alerts_test_email_goes_to_the_caller() {
    let (port, seen) = serve(vec![(
        "POST",
        agent("/alerts/test-email"),
        "200 OK",
        json!({"sentTo": "kim@acme.com", "recipients": 2, "messageId": "m-1"}),
    )]);

    let out = gz(
        port,
        "alerts-test",
        &[
            "agents",
            "alerts",
            "test-email",
            AGENT,
            "--email-to",
            "ops@acme.com",
            "--email-cc",
            "kim",
            "--email-from",
            "alerts@acme.com",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out)
            .contains("sent to you at kim@acme.com; the alert itself would reach 2 recipients"),
        "{}",
        text(&out)
    );
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            agent("/alerts/test-email"),
            json!({"emailTo": ["ops@acme.com"], "emailCc": ["kim"], "emailFrom": "alerts@acme.com"})
        )
    );
}

#[test]
fn alerts_senders_lists_addresses_and_domains() {
    let listed = json!({"senders": [{"email": "alerts@acme.com", "verified": true}],
        "domains": ["acme.groundzero.cloud"], "listAvailable": true});
    let (port, seen) = serve(vec![(
        "GET",
        agent("/mail-senders"),
        "200 OK",
        listed.clone(),
    )]);

    let out = gz(
        port,
        "alerts-senders",
        &["agents", "alerts", "senders", AGENT],
    );
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("alerts@acme.com"), "{shown}");
    assert!(
        shown.contains("any address at: acme.groundzero.cloud"),
        "{shown}"
    );

    let out = gz(
        port,
        "alerts-senders-json",
        &["--json", "agents", "alerts", "senders", AGENT],
    );
    assert_eq!(json_out(&out), listed);
    assert_eq!(requests(&seen).len(), 2);
}

#[test]
fn alerts_governance_email_shows_the_setting() {
    let setting = json!({"enabled": true, "emailCc": ["lead@acme.com"], "emailFrom": "gov@acme.com",
        "owner": "kim", "lastEmail": {"status": "sent", "at": "2026-12-02T09:00:00Z", "error": null}});
    let (port, seen) = serve(vec![(
        "GET",
        agent("/governance-alert-email"),
        "200 OK",
        setting,
    )]);

    let out = gz(
        port,
        "gov-get",
        &["agents", "alerts", "governance-email", AGENT],
    );

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(
        shown.contains("gov@acme.com") && shown.contains("lead@acme.com"),
        "{shown}"
    );
    assert!(shown.contains("sent 2026-12-02T09:00:00Z"), "{shown}");
    assert_eq!(one_request(&seen).1, agent("/governance-alert-email"));
}

#[test]
fn alerts_set_governance_email_keeps_what_is_not_given() {
    let path = agent("/governance-alert-email");
    let current = json!({"enabled": false, "emailCc": ["lead@acme.com"], "emailFrom": "gov@acme.com",
        "owner": "kim", "lastEmail": null});
    let mut saved = current.clone();
    saved["enabled"] = json!(true);
    let (port, seen) = serve(vec![
        ("GET", path.clone(), "200 OK", current),
        ("PUT", path.clone(), "200 OK", saved.clone()),
    ]);

    let out = gz(
        port,
        "gov-set",
        &[
            "--json",
            "agents",
            "alerts",
            "set-governance-email",
            AGENT,
            "--on",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let all = requests(&seen);
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].0.as_str(), &all[0].1), ("GET", &path));
    assert_eq!(
        all[1],
        (
            "PUT".into(),
            path,
            json!({"enabled": true, "emailCc": ["lead@acme.com"], "emailFrom": "gov@acme.com"})
        )
    );
    assert_eq!(json_out(&out), saved);
}

// ---------- versions, clone, templates ----------

#[test]
fn versions_list_pages_with_limit_and_offset() {
    let target = agent("/versions?limit=2&offset=4");
    let page = json!({"items": [
        {"version": 5, "savedBy": "kim", "savedAt": "2026-12-01T10:00:00Z", "approvalStatus": null,
            "isPublished": false, "isCurrent": true},
        {"version": 4, "savedBy": "kim", "savedAt": "2026-11-30T10:00:00Z", "approvalStatus": "approved",
            "isPublished": true, "isCurrent": false}
    ], "total": 9});
    let (port, seen) = serve(vec![("GET", target.clone(), "200 OK", page)]);

    let out = gz(
        port,
        "versions-list",
        &[
            "--limit", "2", "agents", "versions", "list", AGENT, "--offset", "4",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("approved"), "{shown}");
    assert!(
        shown.contains(&format!(
            "2 of 9 · next page: gz agents versions list {AGENT} --offset 6"
        )),
        "{shown}"
    );
    assert_eq!(one_request(&seen), ("GET".into(), target, Value::Null));
}

#[test]
fn versions_show_returns_the_saved_definition() {
    let saved = json!({"version": 3, "savedBy": "kim", "definition": {"name": "helper", "instructions": "Be brief."}});
    let (port, seen) = serve(vec![("GET", agent("/versions/3"), "200 OK", saved.clone())]);

    let out = gz(
        port,
        "versions-show",
        &["--json", "agents", "versions", "show", AGENT, "3"],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(json_out(&out), saved);
    assert_eq!(one_request(&seen).1, agent("/versions/3"));
}

#[test]
fn versions_diff_reads_line_by_line_and_json_is_the_servers() {
    let diff = json!({"fromVersion": 2, "toVersion": 4, "changes": [
        {"path": "instructions", "before": "Be brief.\nCite sources.", "after": "Be brief.\nCite every source."},
        {"path": "modelId", "before": "model-a", "after": "model-b"}
    ]});
    let (port, seen) = serve(vec![
        (
            "GET",
            agent("/versions/2/diff?against=4"),
            "200 OK",
            diff.clone(),
        ),
        ("GET", agent("/versions/2/diff"), "200 OK", diff.clone()),
    ]);

    let out = gz(
        port,
        "versions-diff",
        &["agents", "versions", "diff", AGENT, "2", "--against", "4"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(
        shown.contains("2 fields changed from version 2 to version 4"),
        "{shown}"
    );
    assert!(
        shown.contains("  - Cite sources.\n  + Cite every source.\n"),
        "{shown}"
    );
    assert!(
        shown.contains("modelId\n  - model-a\n  + model-b\n"),
        "{shown}"
    );

    let out = gz(
        port,
        "versions-diff-json",
        &["--json", "agents", "versions", "diff", AGENT, "2"],
    );
    assert_eq!(json_out(&out), diff);
    let targets: Vec<String> = requests(&seen).into_iter().map(|r| r.1).collect();
    assert_eq!(
        targets,
        [
            agent("/versions/2/diff?against=4"),
            agent("/versions/2/diff")
        ]
    );
}

#[test]
fn versions_restore_makes_a_draft_and_says_it_needs_approval() {
    let (port, seen) = serve(vec![(
        "POST",
        agent("/versions/2/restore"),
        "200 OK",
        draft(6),
    )]);

    let out = gz(
        port,
        "versions-restore",
        &[
            "agents",
            "versions",
            "restore",
            AGENT,
            "2",
            "--expected-version",
            "5",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(
        shown.contains("version 2 restored as a new draft"),
        "{shown}"
    );
    assert!(shown.contains("gz agents submit-approval"), "{shown}");
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            agent("/versions/2/restore"),
            json!({"expectedVersion": 5})
        )
    );
}

#[test]
fn clone_sends_name_version_tags_and_id() {
    let (port, seen) = serve(vec![("POST", agent("/clone"), "201 Created", draft(1))]);
    let new_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    let out = gz(
        port,
        "clone",
        &[
            "--json",
            "agents",
            "clone",
            AGENT,
            "--name",
            "copy",
            "--description",
            "A copy",
            "--from-version",
            "3",
            "--tag",
            "project-id=12",
            "--new-id",
            new_id,
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            agent("/clone"),
            json!({"name": "copy", "description": "A copy", "version": 3, "tags": {"project-id": "12"},
                "id": new_id})
        )
    );
    assert_eq!(json_out(&out), draft(1));
}

fn catalog() -> Value {
    json!({"items": [
        {"key": "data-analyst", "name": "Data analyst", "description": "Answers questions about datasets.",
            "instructions": "You are a data analyst.", "tools": ["get_datasets", "query_data_provider"]},
        {"key": "etl-troubleshooter", "name": "ETL troubleshooter", "description": "Explains failures.",
            "instructions": "You investigate ETL jobs.", "tools": ["get_jobs"]}
    ]})
}

#[test]
fn templates_list_and_show() {
    let (port, seen) = serve(vec![(
        "GET",
        "/v1/agent-templates".to_string(),
        "200 OK",
        catalog(),
    )]);

    let out = gz(port, "templates-list", &["agents", "templates", "list"]);
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(
        shown.contains("data-analyst") && shown.contains("get_datasets, query_data_provider"),
        "{shown}"
    );

    let out = gz(
        port,
        "templates-show",
        &[
            "--json",
            "agents",
            "templates",
            "show",
            "etl-troubleshooter",
        ],
    );
    assert_eq!(json_out(&out), catalog()["items"][1]);

    let out = gz(
        port,
        "templates-show-bad",
        &["agents", "templates", "show", "nope"],
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("templates: data-analyst, etl-troubleshooter"),
        "{}",
        text(&out)
    );
    assert_eq!(requests(&seen).len(), 3);
}

#[test]
fn templates_create_posts_to_the_template() {
    let path = "/v1/agent-templates/data-analyst/agents".to_string();
    let (port, seen) = serve(vec![("POST", path.clone(), "201 Created", draft(1))]);

    let out = gz(
        port,
        "templates-create",
        &[
            "agents",
            "templates",
            "create",
            "data-analyst",
            "--name",
            "analyst",
            "--tag",
            "project-id=7",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("analyst created from data-analyst"),
        "{}",
        text(&out)
    );
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            path,
            json!({"name": "analyst", "tags": {"project-id": "7"}})
        )
    );
}

// ---------- assist, dry run, replay ----------

#[test]
fn assist_instructions_prints_the_suggestion() {
    let path = "/v1/agents/instruction-assist".to_string();
    let reply = json!({"suggestion": "You answer sales questions.\nQuery before answering.", "modelId": "m"});
    let (port, seen) = serve(vec![("POST", path.clone(), "200 OK", reply)]);

    let out = gz(
        port,
        "assist",
        &[
            "agents",
            "assist-instructions",
            "--goal",
            "Answer sales questions",
            "--tool",
            "get_datasets",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .starts_with("You answer sales questions.\nQuery before answering.\n"),
        "{}",
        text(&out)
    );
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            path,
            json!({"goal": "Answer sales questions", "tools": ["get_datasets"]})
        )
    );
}

#[test]
fn assist_instructions_needs_a_goal_or_instructions() {
    let (port, seen) = serve(vec![]);
    let out = gz(port, "assist-none", &["agents", "assist-instructions"]);
    assert!(!out.status.success());
    assert!(requests(&seen).is_empty());
}

fn preview_reply() -> Value {
    json!({"agentId": AGENT, "runId": RUN, "status": "completed", "response": "I would create the job.",
        "dryRun": {"toolCalls": [{"toolName": "create_job", "valid": true, "errors": []}]}})
}

#[test]
fn dry_run_shows_the_answer_and_simulated_calls() {
    let (port, seen) = serve(vec![("POST", agent("/dry-run"), "200 OK", preview_reply())]);

    let out = gz(
        port,
        "dry-run",
        &["agents", "dry-run", AGENT, "Make a nightly job"],
    );

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.starts_with("I would create the job."), "{shown}");
    assert!(
        shown.contains("✓ create_job  valid input, not executed"),
        "{shown}"
    );
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            agent("/dry-run"),
            json!({"message": "Make a nightly job"})
        )
    );
}

#[test]
fn replay_is_a_dry_run_unless_for_real_is_confirmed() {
    let path = agent(&format!("/runs/{RUN}/replay"));
    let mut reply = preview_reply();
    reply["replayOfRunId"] = json!(RUN);
    reply["replayedAgentVersion"] = json!(4);
    let (port, seen) = serve(vec![("POST", path.clone(), "200 OK", reply.clone())]);

    let out = gz(
        port,
        "replay",
        &["agents", "replay", AGENT, RUN, "--current-draft"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains(&format!("replay of {RUN} on version 4")),
        "{}",
        text(&out)
    );

    let refused = gz(
        port,
        "replay-real-no",
        &["agents", "replay", AGENT, RUN, "--for-real"],
    );
    assert!(!refused.status.success());
    assert!(text(&refused).contains("--yes"), "{}", text(&refused));

    let out = gz(
        port,
        "replay-real",
        &[
            "--json",
            "agents",
            "replay",
            AGENT,
            RUN,
            "--for-real",
            "--yes",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(json_out(&out), reply);

    let bodies: Vec<Value> = requests(&seen).into_iter().map(|r| r.2).collect();
    assert_eq!(
        bodies,
        [
            json!({"dryRun": true, "useCurrentDraft": true}),
            json!({"dryRun": false, "useCurrentDraft": false})
        ]
    );
}

// ---------- external access and client tokens ----------

#[test]
fn external_access_status_says_how_to_turn_it_on() {
    let (port, seen) = serve(vec![(
        "GET",
        agent("/external-access"),
        "200 OK",
        json!({"enabled": false}),
    )]);

    let out = gz(
        port,
        "access-status",
        &["agents", "external-access", "status", AGENT],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("external access is off"),
        "{}",
        text(&out)
    );
    assert_eq!(one_request(&seen).1, agent("/external-access"));
}

#[test]
fn external_access_enable_writes_the_token_to_out_only() {
    let path = agent("/external-access");
    let created = json!({"enabled": true, "token": SECRET, "connectionName": "agentconn", "createdBy": "kim",
        "createdAt": "2026-12-09T10:00:00Z", "lastUsedAt": null});
    let (port, seen) = serve(vec![
        ("GET", path.clone(), "200 OK", json!({"enabled": false})),
        ("POST", path.clone(), "201 Created", created),
    ]);
    let file = config_dir("access-enable-out").join("token.txt");
    std::fs::remove_file(&file).ok();

    let out = gz(
        port,
        "access-enable",
        &[
            "--json",
            "agents",
            "external-access",
            "enable",
            AGENT,
            "--connection",
            "agentconn",
            "--out",
            file.to_str().unwrap(),
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains(SECRET), "{}", text(&out));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{SECRET}\n")
    );
    let reply = json_out(&out);
    assert_eq!(reply["token"], "…WXYZ");
    assert_eq!(reply["tokenSavedTo"], file.to_str().unwrap());
    let all = requests(&seen);
    assert_eq!(
        all[1],
        ("POST".into(), path, json!({"connectionName": "agentconn"}))
    );
}

#[test]
fn external_access_enable_asks_before_replacing_a_live_token() {
    let path = agent("/external-access");
    let (port, seen) = serve(vec![(
        "GET",
        path,
        "200 OK",
        json!({"enabled": true, "connectionName": "agentconn"}),
    )]);

    let out = gz(
        port,
        "access-enable-again",
        &[
            "agents",
            "external-access",
            "enable",
            AGENT,
            "--connection",
            "agentconn",
        ],
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("--yes"), "{}", text(&out));
    assert_eq!(requests(&seen).len(), 1, "only the status was read");
}

#[test]
fn external_access_disable_deletes() {
    let path = agent("/external-access");
    let (port, seen) = serve(vec![(
        "DELETE",
        path.clone(),
        "204 No Content",
        Value::Null,
    )]);

    let out = gz(
        port,
        "access-disable",
        &["agents", "external-access", "disable", AGENT, "--yes"],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("external access is off"),
        "{}",
        text(&out)
    );
    assert_eq!(one_request(&seen), ("DELETE".into(), path, Value::Null));
}

#[test]
fn client_tokens_list_never_shows_a_secret() {
    let target =
        agent("/external-access/tokens?from=2026-11-01T00%3A00%3A00Z&to=2026-12-01T00%3A00%3A00Z");
    let mut listed = client_token(true);
    listed["runCount"] = json!(12);
    let (port, seen) = serve(vec![(
        "GET",
        target.clone(),
        "200 OK",
        json!({"items": [listed]}),
    )]);

    let range = [
        "--from",
        "2026-11-01T00:00:00Z",
        "--to",
        "2026-12-01T00:00:00Z",
    ];
    let table = gz(
        port,
        "tokens-list",
        &[&["agents", "client-tokens", "list", AGENT][..], &range].concat(),
    );
    let json = gz(
        port,
        "tokens-list-json",
        &[
            &["--json", "agents", "client-tokens", "list", AGENT][..],
            &range,
        ]
        .concat(),
    );

    assert!(table.status.success(), "{}", text(&table));
    assert!(text(&table).contains("acme-prod"), "{}", text(&table));
    for out in [&table, &json] {
        assert!(!text(out).contains(SECRET), "{}", text(out));
    }
    let items = json_out(&json)["items"].clone();
    assert_eq!(items[0]["runCount"], 12);
    assert!(items[0].get("token").is_none());
    assert!(
        requests(&seen).iter().all(|r| r.1 == target),
        "{:?}",
        requests(&seen)
    );
}

#[test]
fn client_tokens_list_refuses_a_time_without_offset() {
    let (port, seen) = serve(vec![]);
    let out = gz(
        port,
        "tokens-list-bad",
        &[
            "agents",
            "client-tokens",
            "list",
            AGENT,
            "--from",
            "2026-11-01",
        ],
    );
    assert!(!out.status.success());
    assert!(text(&out).contains("UTC offset"), "{}", text(&out));
    assert!(requests(&seen).is_empty());
}

#[test]
fn client_tokens_create_shows_the_secret_once() {
    let path = agent("/external-access/tokens");
    let (port, seen) = serve(vec![(
        "POST",
        path.clone(),
        "201 Created",
        client_token(true),
    )]);

    let out = gz(
        port,
        "tokens-create",
        &[
            "agents",
            "client-tokens",
            "create",
            AGENT,
            "--connection",
            "agentconn",
            "--name",
            "acme-prod",
            "--customer",
            "acme",
            "--expires-at",
            "2027-01-01T00:00:00Z",
            "--rate-limit",
            "60",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let stdout = common::plain(&out.stdout);
    assert_eq!(stdout.matches(SECRET).count(), 1, "{stdout}");
    assert!(
        stdout.contains(&format!("client token  {SECRET}")),
        "{stdout}"
    );
    assert!(!common::plain(&out.stderr).contains(SECRET));
    assert!(text(&out).contains("shown only once"), "{}", text(&out));
    assert_eq!(
        one_request(&seen),
        (
            "POST".into(),
            path,
            json!({"connectionName": "agentconn", "name": "acme-prod", "customerRef": "acme",
                "expiresAt": "2027-01-01T00:00:00Z", "rateLimitPerMinute": 60})
        )
    );
}

#[test]
fn client_tokens_create_refuses_an_existing_out_file_before_asking() {
    let (port, seen) = serve(vec![]);
    let file = config_dir("tokens-create-exists").join("token.txt");
    std::fs::write(&file, "old secret\n").unwrap();

    let out = gz(
        port,
        "tokens-create-exists",
        &[
            "agents",
            "client-tokens",
            "create",
            AGENT,
            "--connection",
            "c",
            "--name",
            "n",
            "--customer",
            "r",
            "--out",
            file.to_str().unwrap(),
        ],
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("already exists"), "{}", text(&out));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old secret\n");
    assert!(requests(&seen).is_empty());
}

#[test]
fn client_tokens_create_failure_leaves_no_out_file() {
    let (port, _seen) = serve(vec![]);
    let file = config_dir("tokens-create-fails").join("token.txt");
    std::fs::remove_file(&file).ok();

    let out = gz(
        port,
        "tokens-create-fails",
        &[
            "agents",
            "client-tokens",
            "create",
            AGENT,
            "--connection",
            "c",
            "--name",
            "n",
            "--customer",
            "r",
            "--out",
            file.to_str().unwrap(),
        ],
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("GZAGENT"), "{}", text(&out));
    assert!(!file.exists());
}

#[test]
fn client_tokens_edit_sets_or_clears_the_limit() {
    let path = agent(&format!("/external-access/tokens/{TOKEN_ID}"));
    let (port, seen) = serve(vec![(
        "PATCH",
        path.clone(),
        "200 OK",
        json!({"tokenId": TOKEN_ID, "rateLimitPerMinute": null}),
    )]);

    let out = gz(
        port,
        "tokens-edit",
        &[
            "agents",
            "client-tokens",
            "edit",
            AGENT,
            TOKEN_ID,
            "--rate-limit",
            "120",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("now allows 120 requests a minute"),
        "{}",
        text(&out)
    );
    let out = gz(
        port,
        "tokens-edit-default",
        &[
            "--json",
            "agents",
            "client-tokens",
            "edit",
            AGENT,
            TOKEN_ID,
            "--default-rate-limit",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        json_out(&out),
        json!({"tokenId": TOKEN_ID, "rateLimitPerMinute": null})
    );

    let bodies: Vec<Value> = requests(&seen).into_iter().map(|r| r.2).collect();
    assert_eq!(
        bodies,
        [
            json!({"rateLimitPerMinute": 120}),
            json!({"rateLimitPerMinute": null})
        ]
    );
}

#[test]
fn client_tokens_rotate_json_carries_the_new_secret_once() {
    let path = agent(&format!("/external-access/tokens/{TOKEN_ID}/rotate"));
    let (port, seen) = serve(vec![(
        "POST",
        path.clone(),
        "201 Created",
        client_token(true),
    )]);

    let out = gz(
        port,
        "tokens-rotate",
        &[
            "--json",
            "agents",
            "client-tokens",
            "rotate",
            AGENT,
            TOKEN_ID,
            "--yes",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(json_out(&out)["token"], SECRET);
    assert_eq!(one_request(&seen), ("POST".into(), path, json!({})));
}

#[test]
fn client_tokens_revoke_asks_then_deletes() {
    let path = agent(&format!("/external-access/tokens/{TOKEN_ID}"));
    let (port, seen) = serve(vec![(
        "DELETE",
        path.clone(),
        "204 No Content",
        Value::Null,
    )]);

    let refused = gz(
        port,
        "tokens-revoke-no",
        &["agents", "client-tokens", "revoke", AGENT, TOKEN_ID],
    );
    assert!(!refused.status.success());
    assert!(requests(&seen).is_empty());

    let out = gz(
        port,
        "tokens-revoke",
        &[
            "agents",
            "client-tokens",
            "revoke",
            AGENT,
            TOKEN_ID,
            "--yes",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("revoked; its usage history is kept"),
        "{}",
        text(&out)
    );
    assert_eq!(one_request(&seen), ("DELETE".into(), path, Value::Null));
}
