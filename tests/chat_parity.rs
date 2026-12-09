//! `gz chat` and `gz agents` against stub chat and agent builder servers,
//! checked against the routes, fields and events the services and the web
//! app use: continuing a chat keeps its model and files, cut-short answers
//! are not reported as finished, links to what a run created are shown,
//! log analysis streams, conversation lists filter by page, lineage asks for
//! an asset's insight, and catalog imports can accept losing delegates.

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

mod common;

use common::{plain, read_request, respond, Recorded};

/// `METHOD path` → (status line, content type, body).
type Routes = HashMap<&'static str, (&'static str, &'static str, String)>;

struct Stub {
    base: String,
    log: Arc<Mutex<Vec<Recorded>>>,
}

impl Stub {
    fn serve(routes: Vec<(&'static str, &'static str, &'static str, String)>) -> Self {
        let routes: Routes = routes
            .into_iter()
            .map(|(key, status, kind, body)| (key, (status, kind, body)))
            .collect();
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
                let key = format!(
                    "{} {}",
                    request.method,
                    request.target.split('?').next().unwrap()
                );
                match routes.get(key.as_str()) {
                    Some((status, kind, body)) => respond(&mut stream, status, kind, body),
                    None => respond(&mut stream, "404 Not Found", JSON, "{}"),
                }
            }
        });
        Self { base, log }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.log.lock().unwrap().clone()
    }

    fn request(&self, method: &str, path: &str) -> Recorded {
        self.requests()
            .into_iter()
            .find(|r| r.method == method && r.target.split('?').next() == Some(path))
            .unwrap_or_else(|| panic!("no {method} {path} in {:?}", self.requests()))
    }
}

const JSON: &str = "application/json";
const SSE: &str = "text/event-stream";
const OK: &str = "200 OK";

fn sse(events: &[serde_json::Value]) -> String {
    let mut body = String::new();
    for (i, event) in events.iter().enumerate() {
        body.push_str(&format!("id: {}\ndata: {event}\n\n", i + 1));
    }
    body + "data: [DONE]\n\n"
}

fn config_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-chat-parity-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(name: &str, stub: &Stub, args: &[&str]) -> Output {
    let dir = config_dir(name);
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .current_dir(&dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "chat-parity-test")
        .env("GZ_HOST", &stub.base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn continuing_a_chat_keeps_its_model_and_files() {
    let stub = Stub::serve(vec![
        (
            "GET /chat/conversations/c1",
            OK,
            JSON,
            r#"{"conversationId":"c1","conversationName":"Q3","modelProvider":"GZ","groundzeroMode":"opus","reasoningEffort":"high","documentIds":["d1","d2"],"messages":[]}"#.into(),
        ),
        ("POST /chat/runs", "202 Accepted", JSON, r#"{"runId":"r1"}"#.into()),
        (
            "GET /chat/runs/r1/events",
            OK,
            SSE,
            sse(&[
                serde_json::json!({"type": "llm_chunk", "text": "Same files."}),
                serde_json::json!({"type": "run_status", "status": "completed"}),
            ]),
        ),
    ]);
    let out = gz("continue", &stub, &["chat", "ask", "-c", "c1", "and Q4?"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let body = stub.request("POST", "/chat/runs").body;
    assert_eq!(body["conversationId"], "c1");
    assert_eq!(body["groundzeroMode"], "opus");
    assert_eq!(body["reasoningEffort"], "high");
    assert_eq!(body["docIds"], serde_json::json!(["d1", "d2"]));
    assert_eq!(body["useRag"], true);
    assert!(
        body.get("conversationName").is_none(),
        "an old chat keeps its name"
    );
}

#[test]
fn a_cut_short_answer_fails_and_links_are_printed() {
    let stub = Stub::serve(vec![
        (
            "POST /chat/runs",
            "202 Accepted",
            JSON,
            r#"{"runId":"r1"}"#.into(),
        ),
        (
            "GET /chat/runs/r1/events",
            OK,
            SSE,
            sse(&[
                serde_json::json!({"type": "llm_chunk", "text": "Half an answer"}),
                serde_json::json!({"type": "redirect", "source": "agent", "url": "https://acme.dev.groundzero.cloud/notebooks/3", "entity_type": "notebook", "entity_id": 3, "entity_name": "Churn"}),
                serde_json::json!({"type": "generation_limit", "source": "llm_direct", "reason": "total_timeout", "detail": "Response generation stopped: maximum time limit (900s) reached."}),
                serde_json::json!({"type": "run_status", "status": "completed"}),
            ]),
        ),
    ]);
    let out = gz("cut-short", &stub, &["chat", "ask", "Build a notebook"]);
    let stderr = plain(&out.stderr);
    assert!(!out.status.success(), "a cut-short answer is not a success");
    assert!(
        stderr.contains("↗ notebook Churn: https://acme.dev.groundzero.cloud/notebooks/3"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the answer is incomplete. Response generation stopped: maximum time limit (900s) reached."),
        "{stderr}"
    );
    assert!(
        stderr.contains("gz chat ask -c "),
        "says how to continue: {stderr}"
    );
}

#[test]
fn analyse_logs_streams_the_diagnosis() {
    let stub = Stub::serve(vec![(
        "POST /chat/analyse-logs",
        OK,
        SSE,
        format!(
            ":ok\n\n{}",
            sse(&[
                serde_json::json!({"type": "started", "conversationId": "c9", "conversationName": "Log Analysis - u", "modelId": "m"}),
                serde_json::json!({"type": "llm_chunk", "text": "The S3 path "}),
                serde_json::json!({"type": "llm_chunk", "text": "is missing."}),
                serde_json::json!({"type": "completed", "governanceReceipt": {}}),
            ])
        ),
    )]);
    let logs = config_dir("logs-file").join("job.log");
    std::fs::write(&logs, "ERROR NoSuchKey\n").unwrap();
    let at_logs = format!("@{}", logs.display());
    let out = gz(
        "analyse",
        &stub,
        &[
            "chat",
            "analyse-logs",
            "--logs",
            &at_logs,
            "--data",
            r#"{"connectorType":"S3"}"#,
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(stdout.trim(), "The S3 path is missing.");
    assert!(!stdout.contains("data:"), "no raw frames");
    let body = stub.request("POST", "/chat/analyse-logs").body;
    assert_eq!(
        body,
        serde_json::json!({"logs": "ERROR NoSuchKey\n", "connectorType": "S3"})
    );
}

#[test]
fn analyse_logs_reports_a_stopped_analysis() {
    let stub = Stub::serve(vec![(
        "POST /chat/analyse-logs",
        OK,
        SSE,
        sse(&[serde_json::json!({"type": "stopped", "governanceReceipt": {}})]),
    )]);
    let out = gz(
        "analyse-stopped",
        &stub,
        &["chat", "analyse-logs", "--logs", "boom"],
    );
    assert!(!out.status.success());
    assert!(
        plain(&out.stderr).contains("stopped before an answer was finished"),
        "{}",
        plain(&out.stderr)
    );
}

#[test]
fn chat_list_filters_by_page() {
    let stub = Stub::serve(vec![(
        "GET /chat/conversations",
        OK,
        JSON,
        r#"{"conversations":[]}"#.into(),
    )]);
    let out = gz(
        "list",
        &stub,
        &[
            "chat",
            "list",
            "--entity-type",
            "etlJob",
            "--entity-id",
            "42",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let target = stub.request("GET", "/chat/conversations").target;
    assert_eq!(
        target,
        "/chat/conversations?assistantMode=codegenie&entityType=etlJob&entityId=42"
    );
    let half = gz(
        "list-half",
        &stub,
        &["chat", "list", "--entity-type", "dataset"],
    );
    assert!(!half.status.success(), "both parts are needed");
}

#[test]
fn lineage_asks_for_an_assets_insight() {
    let stub = Stub::serve(vec![(
        "POST /chat/data-lineage/assets/9/insight",
        OK,
        JSON,
        r#"{"summary":"Orders feed revenue.","insights":[],"warnings":[]}"#.into(),
    )]);
    let out = gz("lineage", &stub, &["--json", "chat", "lineage", "9"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["summary"], "Orders feed revenue.");
    assert_eq!(stub.requests().len(), 1);
}

const NOT_PORTABLE: &str = r#"{"error":"PublicationDelegationNotPortable","message":"This agent delegates to agents on its source site, which this site does not have: researcher, writer. Import again with acknowledgeDelegationRemoval to install it without them."}"#;

#[test]
fn an_import_that_would_drop_delegates_says_which_flag_accepts_it() {
    let stub = Stub::serve(vec![(
        "POST /v1/admin/publications/pub-1/import",
        "409 Conflict",
        JSON,
        NOT_PORTABLE.into(),
    )]);
    let out = gz(
        "import-refused",
        &stub,
        &["agents", "import-publication", "pub-1", "--project", "7"],
    );
    let stderr = plain(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("does not have: researcher, writer."),
        "{stderr}"
    );
    assert!(
        stderr
            .contains("gz agents import-publication pub-1 --project 7 --accept-delegation-removal"),
        "{stderr}"
    );
    let body = stub
        .request("POST", "/v1/admin/publications/pub-1/import")
        .body;
    assert!(body.get("acknowledgeDelegationRemoval").is_none());
}

#[test]
fn an_import_can_accept_dropping_delegates() {
    let stub = Stub::serve(vec![(
        "POST /v1/admin/publications/pub-1/import",
        OK,
        JSON,
        r#"{"id":"a1","name":"lead","removed_delegation":{"subAgents":[{"alias":"researcher"}],"team":null}}"#.into(),
    )]);
    let out = gz(
        "import-accepted",
        &stub,
        &[
            "agents",
            "import-publication",
            "pub-1",
            "--project",
            "7",
            "--accept-delegation-removal",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(
        plain(&out.stderr).contains("installed without its delegates: researcher"),
        "{}",
        plain(&out.stderr)
    );
    let body = stub
        .request("POST", "/v1/admin/publications/pub-1/import")
        .body;
    assert_eq!(
        body,
        serde_json::json!({"projectId": 7, "conflictStrategy": "fail", "acknowledgeDelegationRemoval": true})
    );
}
