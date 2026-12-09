//! The agent inbox, file attachments, team agents and publications against
//! a stub agent builder: each test checks the exact requests gz sends and
//! what it prints. Config is isolated through XDG_CONFIG_HOME.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

// Only `plain` is used here.
#[allow(dead_code)]
mod common;

use common::plain;

const AGENT: &str = "0a5e1c2d-0000-4000-8000-00000000a001";
const MEMBER_A: &str = "0a5e1c2d-0000-4000-8000-00000000b001";
const MEMBER_B: &str = "0a5e1c2d-0000-4000-8000-00000000b002";
const CATALOG_ID: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

/// One request as the server saw it.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A reply: status line, extra headers, content type and body.
struct Reply {
    status: &'static str,
    content_type: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn reply(status: &'static str, body: Value) -> Reply {
    Reply {
        status,
        content_type: "application/json",
        headers: Vec::new(),
        body: body.to_string().into_bytes(),
    }
}

fn read(stream: &mut TcpStream) -> Option<Seen> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let head_end = loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            Some((key.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    let length = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    while raw.len() < head_end + length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    Some(Seen {
        method,
        target,
        headers,
        body: raw[head_end..head_end + length].to_vec(),
    })
}

fn send(stream: &mut TcpStream, reply: &Reply) {
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.content_type,
        reply.body.len()
    );
    for (key, value) in &reply.headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).ok();
    stream.write_all(&reply.body).ok();
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Serves every request with `route`, recording each.
fn serve(route: fn(&Seen) -> Reply) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(request) = read(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(request.clone());
            send(&mut stream, &route(&request));
        }
    });
    (base, log)
}

fn workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-agent-features-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config/gz")).unwrap();
    std::fs::create_dir_all(dir.join("files")).unwrap();
    dir
}

fn gz(dir: &Path, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "agent-features-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .env_remove("GZ_API_KEY")
        .stdin(std::process::Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

fn requests(log: &Log) -> Vec<Seen> {
    log.lock().unwrap().clone()
}

fn path_of(target: &str) -> &str {
    target.split('?').next().unwrap_or(target)
}

// ---------- tool-approval inbox ----------

fn inbox_page() -> Value {
    json!({"total": 1, "items": [{
        "runId": "run-1",
        "agentId": AGENT,
        "agentName": "invoice-bot",
        "sessionId": "s-1",
        "startedBy": "ana",
        "requestedAt": "2026-12-09T10:00:00Z",
        "expiresAt": null,
        "interrupts": [
            {"id": "i1", "name": "tool_approval", "toolName": "read_dataset",
             "reason": "Approve the read_dataset tool call.",
             "inputPreview": {"dataset": "sales"}, "sessionGrantable": true},
            {"id": "i2", "name": "tool_approval", "toolName": "delete_dataset",
             "inputPreview": {"dataset": "old"}, "sessionGrantable": false,
             "alias": "cleaner", "agentId": MEMBER_A, "childRunId": "child-1",
             "subagentInterruptId": "p-1"},
        ],
    }]})
}

fn inbox_route(request: &Seen) -> Reply {
    match (request.method.as_str(), path_of(&request.target)) {
        ("GET", "/v1/tool-approvals") => reply("200 OK", inbox_page()),
        ("POST", path) if path == format!("/v1/agents/{AGENT}/runs/run-1/resume") => reply(
            "200 OK",
            json!({"runId": "run-2", "agentId": AGENT, "status": "completed",
                   "response": "Read sales; left old in place."}),
        ),
        _ => reply("404 Not Found", json!({"message": "no route"})),
    }
}

#[test]
fn inbox_lists_every_paused_call_with_the_member_that_asked() {
    let dir = workspace("inbox");
    let (base, log) = serve(inbox_route);
    let out = gz(&dir, &base, &["agents", "inbox"]);
    let stdout = plain(&out.stdout);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    for part in [
        "invoice-bot",
        "run-1",
        "read_dataset",
        "delete_dataset",
        "cleaner",
        "dataset=sales",
        "allowed",
        "ana",
    ] {
        assert!(stdout.contains(part), "missing {part} in\n{stdout}");
    }
    assert!(plain(&out.stderr).contains("gz agents answer <RUN>"));
    let seen = requests(&log);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].target, "/v1/tool-approvals?limit=100&offset=0");

    let out = gz(&dir, &base, &["-o", "json", "agents", "inbox"]);
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["total"], 1);
    assert_eq!(value["items"][0]["interrupts"][1]["childRunId"], "child-1");
}

#[test]
fn answer_sends_the_web_resume_body_and_prints_the_answer() {
    let dir = workspace("answer");
    let (base, log) = serve(inbox_route);
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "answer",
            "run-1",
            "deny",
            "--approve-session",
            "read_dataset",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(plain(&out.stdout).contains("Read sales; left old in place."));
    assert!(plain(&out.stdout).contains("the run continued as run-2 (completed)"));
    let seen = requests(&log);
    let resume = seen.iter().find(|r| r.method == "POST").expect("a resume");
    assert_eq!(
        resume.target,
        format!("/v1/agents/{AGENT}/runs/run-1/resume")
    );
    assert_eq!(
        resume.json(),
        json!({"interruptResponses": [
            {"interruptId": "i1", "decision": "approved", "remember": "session"},
            {"interruptId": "i2", "decision": "denied"},
        ], "stream": false})
    );
}

#[test]
fn answer_refuses_a_session_approval_the_server_forbids_before_sending() {
    let dir = workspace("answer-session");
    let (base, log) = serve(inbox_route);
    let out = gz(
        &dir,
        &base,
        &["agents", "answer", "run-1", "approve-session"],
    );
    assert!(!out.status.success());
    let stderr = plain(&out.stderr);
    assert!(
        stderr.contains("cleaner/delete_dataset can't be approved for the session"),
        "{stderr}"
    );
    assert!(requests(&log).iter().all(|r| r.method == "GET"));
}

#[test]
fn answering_a_run_that_is_not_waiting_points_at_the_inbox() {
    let dir = workspace("answer-missing");
    let (base, log) = serve(inbox_route);
    let out = gz(&dir, &base, &["agents", "answer", "run-9", "approve"]);
    assert!(!out.status.success());
    let stderr = plain(&out.stderr);
    assert!(
        stderr.contains("run run-9 is not waiting for your decision"),
        "{stderr}"
    );
    assert!(stderr.contains("gz agents inbox"), "{stderr}");
    assert!(requests(&log).iter().all(|r| r.method == "GET"));
}

// ---------- documents on invoke ----------

const PDF_BYTES: &[u8] = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n";
const EVENTS: &str = concat!(
    "id: 1\ndata: {\"type\":\"llm_chunk\",\"text\":\"Two invoices found.\"}\n\n",
    "id: 2\ndata: {\"type\":\"run_status\",\"status\":\"completed\"}\n\n",
    "data: [DONE]\n\n",
);

fn documents_route(request: &Seen) -> Reply {
    let documents = format!("/v1/agents/{AGENT}/documents");
    let invoke = format!("/v1/agents/{AGENT}/preview");
    let events = format!("/v1/agents/{AGENT}/runs/run-1/events");
    match (request.method.as_str(), path_of(&request.target)) {
        ("PUT", path) if path == documents => reply(
            "201 Created",
            json!({"objectKey": "gz-agent-uploads/a/ana/u1/scan.pdf", "name": "scan.pdf",
                   "sizeBytes": PDF_BYTES.len(), "kind": "pdf"}),
        ),
        ("POST", path) if path == invoke => reply(
            "202 Accepted",
            json!({"runId": "run-1", "sessionId": "s-1"}),
        ),
        ("GET", path) if path == events => Reply {
            status: "200 OK",
            content_type: "text/event-stream",
            headers: Vec::new(),
            body: EVENTS.as_bytes().to_vec(),
        },
        _ => reply("404 Not Found", json!({"message": "no route"})),
    }
}

#[test]
fn invoke_uploads_each_file_raw_then_names_it_in_documents() {
    let dir = workspace("files");
    let file = dir.join("files/scan.pdf");
    std::fs::write(&file, PDF_BYTES).unwrap();
    let (base, log) = serve(documents_route);
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "invoke",
            AGENT,
            "Summarise the invoice",
            "--draft",
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(plain(&out.stdout).contains("Two invoices found."));
    assert!(plain(&out.stderr).contains("attached scan.pdf"));
    let seen = requests(&log);
    let upload = &seen[0];
    assert_eq!(upload.method, "PUT");
    assert_eq!(
        upload.target,
        format!("/v1/agents/{AGENT}/documents?fileName=scan.pdf")
    );
    assert_eq!(upload.header("content-type"), Some("application/pdf"));
    assert_eq!(upload.body, PDF_BYTES);
    let start = &seen[1];
    assert_eq!(start.target, format!("/v1/agents/{AGENT}/preview"));
    assert_eq!(
        start.json(),
        json!({"message": "Summarise the invoice", "background": true, "documents": [
            {"objectKey": "gz-agent-uploads/a/ana/u1/scan.pdf", "name": "scan.pdf"}
        ]})
    );
}

#[test]
fn a_file_the_server_would_refuse_is_refused_before_any_request() {
    let dir = workspace("files-refused");
    let text = dir.join("files/notes.txt");
    std::fs::write(&text, "hello").unwrap();
    let fake = dir.join("files/fake.pdf");
    std::fs::write(&fake, "not a pdf").unwrap();
    let (base, log) = serve(documents_route);
    for (file, expected) in [
        (&text, "only .xml, .item, .dtsx, .pdf"),
        (&fake, "fake.pdf does not contain PDF data"),
    ] {
        let out = gz(
            &dir,
            &base,
            &[
                "agents",
                "invoke",
                AGENT,
                "hi",
                "--file",
                file.to_str().unwrap(),
            ],
        );
        assert!(!out.status.success());
        let stderr = plain(&out.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    }
    assert!(requests(&log).is_empty());
}

#[test]
fn an_upload_403_explains_that_attaching_needs_modify() {
    let dir = workspace("files-403");
    let file = dir.join("files/scan.pdf");
    std::fs::write(&file, PDF_BYTES).unwrap();
    let (base, log) = serve(|_| {
        reply(
            "403 Forbidden",
            json!({"error": "AccessDenied", "message": "You do not have \"Modify\" permission on agent."}),
        )
    });
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "invoke",
            AGENT,
            "hi",
            "--file",
            file.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let stderr = plain(&out.stderr);
    assert!(stderr.contains("needs Modify"), "{stderr}");
    assert!(stderr.contains("run without --file"), "{stderr}");
    assert!(requests(&log).iter().all(|r| r.method == "PUT"));
}

// ---------- team agents ----------

fn team_agent() -> Value {
    json!({
        "id": AGENT, "name": "invoice_team", "version": 4,
        "subAgents": [],
        "team": {
            "mode": "swarm",
            "members": [{"agentId": MEMBER_A, "alias": "reader", "description": "Reads PDFs"}],
            "entry": "reader",
            "limits": {"maxHandoffs": 300, "maxSteps": 300, "timeoutSeconds": null},
            "ignoredFields": ["modelId", "temperature", "topP", "maxTokens", "tools"],
        },
    })
}

fn team_route(request: &Seen) -> Reply {
    let agent = format!("/v1/agents/{AGENT}");
    match (request.method.as_str(), path_of(&request.target)) {
        ("GET", "/etl/etlProjects") => reply(
            "200 OK",
            json!([{"Id": 7, "Name": "Sales"}, {"Id": 8, "Name": "Ops"}]),
        ),
        ("POST", "/v1/agents") => {
            let mut created = request.json();
            created["version"] = json!(1);
            reply("201 Created", created)
        }
        ("GET", path) if path == agent => reply("200 OK", team_agent()),
        ("PATCH", path) if path == agent => {
            let mut updated = team_agent();
            updated["team"] = request.json()["team"].clone();
            updated["version"] = json!(5);
            reply("200 OK", updated)
        }
        _ => reply("404 Not Found", json!({"message": "no route"})),
    }
}

#[test]
fn team_create_posts_the_team_builder_body() {
    let dir = workspace("team-create");
    let (base, log) = serve(team_route);
    let member_a = format!("{MEMBER_A}:reader:Reads invoice PDFs");
    let member_b = format!("{MEMBER_B}:ledger");
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "team",
            "create",
            "--project",
            "7",
            "--name",
            "invoice_team",
            "--mode",
            "swarm",
            "--member",
            &member_a,
            "--member",
            &member_b,
            "--entry",
            "ledger",
            "--instructions",
            "Handle invoices end to end.",
            "--max-handoffs",
            "12",
            "--timeout-seconds",
            "900",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(plain(&out.stdout).contains("created team invoice_team"));
    let seen = requests(&log);
    let create = seen.iter().find(|r| r.method == "POST").expect("a create");
    let body = create.json();
    assert!(body["id"].as_str().is_some_and(|id| id.len() == 36));
    assert_eq!(body["name"], "invoice_team");
    assert_eq!(body["instructions"], "Handle invoices end to end.");
    assert_eq!(
        body["tags"],
        json!({"project-id": "7", "project-name": "Sales"})
    );
    assert_eq!(body["metadata"]["projectName"], "Sales");
    assert!(body.get("modelId").is_none());
    assert_eq!(
        body["team"],
        json!({
            "mode": "swarm",
            "members": [
                {"agentId": MEMBER_A, "alias": "reader", "description": "Reads invoice PDFs"},
                {"agentId": MEMBER_B, "alias": "ledger", "description": ""},
            ],
            "entry": "ledger",
            "limits": {"maxHandoffs": 12, "timeoutSeconds": 900},
        })
    );
}

#[test]
fn team_add_member_patches_the_whole_team_at_the_version_read() {
    let dir = workspace("team-add");
    let (base, log) = serve(team_route);
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "team",
            "add-member",
            AGENT,
            MEMBER_B,
            "--alias",
            "ledger",
            "--description",
            "Books payments",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let stdout = plain(&out.stdout);
    assert!(
        stdout.contains("ledger") && stdout.contains("Books payments"),
        "{stdout}"
    );
    let seen = requests(&log);
    let patch = seen.iter().find(|r| r.method == "PATCH").expect("a patch");
    assert_eq!(
        patch.json(),
        json!({
            "expectedVersion": 4,
            "team": {
                "mode": "swarm",
                "members": [
                    {"agentId": MEMBER_A, "alias": "reader", "description": "Reads PDFs"},
                    {"agentId": MEMBER_B, "alias": "ledger", "description": "Books payments"},
                ],
                "entry": "reader",
                "limits": {"maxHandoffs": 300, "maxSteps": 300, "timeoutSeconds": null},
            },
        })
    );
}

#[test]
fn team_set_mode_and_limits_send_only_what_the_schema_allows() {
    let dir = workspace("team-mode");
    let (base, log) = serve(team_route);
    let out = gz(
        &dir,
        &base,
        &["agents", "team", "set-mode", AGENT, "orchestrator"],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "team",
            "set-limits",
            AGENT,
            "--max-steps",
            "40",
            "--timeout-seconds",
            "60",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let patches: Vec<Value> = requests(&log)
        .iter()
        .filter(|r| r.method == "PATCH")
        .map(Seen::json)
        .collect();
    assert_eq!(patches[0]["team"]["mode"], "orchestrator");
    assert!(patches[0]["team"].get("entry").is_none());
    assert_eq!(
        patches[1]["team"]["limits"],
        json!({"maxHandoffs": 300, "maxSteps": 40, "timeoutSeconds": 60})
    );
    let out = gz(
        &dir,
        &base,
        &["agents", "team", "set-limits", AGENT, "--max-steps", "301"],
    );
    assert!(!out.status.success());
}

#[test]
fn team_show_lists_settings_and_members() {
    let dir = workspace("team-show");
    let (base, _log) = serve(team_route);
    let out = gz(&dir, &base, &["agents", "team", "show", AGENT]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let stdout = plain(&out.stdout);
    for part in [
        "invoice_team",
        "swarm",
        "entry",
        "reader",
        "Reads PDFs",
        "starts",
        "none of its own",
    ] {
        assert!(stdout.contains(part), "missing {part} in\n{stdout}");
    }
    let out = gz(
        &dir,
        &base,
        &["-o", "json", "agents", "team", "show", AGENT],
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["team"]["mode"], "swarm");
}

#[test]
fn add_sub_agent_on_a_team_points_to_the_team_commands() {
    let dir = workspace("team-subagent");
    let (base, log) = serve(team_route);
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "add-sub-agent",
            AGENT,
            MEMBER_B,
            "--alias",
            "ledger",
        ],
    );
    assert!(!out.status.success());
    let stderr = plain(&out.stderr);
    assert!(stderr.contains("is a team (swarm)"), "{stderr}");
    assert!(stderr.contains("gz agents team add-member"), "{stderr}");
    assert!(requests(&log).iter().all(|r| r.method == "GET"));
}

// ---------- publications ----------

const ARTIFACT: &str = r#"{"agent":{"name":"invoice-bot"},"formatVersion":2}"#;
/// SHA-256 of `ARTIFACT`.
fn artifact_sha() -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(ARTIFACT.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn publications_route(request: &Seen) -> Reply {
    let catalog = format!("/v1/admin/publications/{CATALOG_ID}");
    let catalog_download = format!("{catalog}/download");
    match (request.method.as_str(), path_of(&request.target)) {
        ("DELETE", path) if path == catalog => Reply {
            status: "204 No Content",
            content_type: "application/json",
            headers: Vec::new(),
            body: Vec::new(),
        },
        ("GET", path) if path == "/v1/publications/42/download" || path == catalog_download => {
            Reply {
                status: "200 OK",
                content_type: "application/json",
                headers: vec![
                    (
                        "Content-Disposition",
                        "attachment; filename=\"invoice-bot-v3.json\"".to_string(),
                    ),
                    ("X-Agent-Artifact-SHA256", artifact_sha()),
                ],
                body: ARTIFACT.as_bytes().to_vec(),
            }
        }
        _ => reply("404 Not Found", json!({"message": "no route"})),
    }
}

#[test]
fn withdraw_deletes_the_catalog_entry() {
    let dir = workspace("withdraw");
    let (base, log) = serve(publications_route);
    let out = gz(
        &dir,
        &base,
        &["agents", "withdraw-publication", CATALOG_ID, "--yes"],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(plain(&out.stdout).contains("withdrew publication"));
    let seen = requests(&log);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(
        seen[0].target,
        format!("/v1/admin/publications/{CATALOG_ID}")
    );

    let out = gz(&dir, &base, &["agents", "withdraw-publication", CATALOG_ID]);
    assert!(
        !out.status.success(),
        "without a terminal it must ask for --yes"
    );
    assert!(plain(&out.stderr).contains("--yes"));
    assert_eq!(requests(&log).len(), 1);
}

#[test]
fn download_writes_the_artifact_to_the_file_and_checks_it() {
    let dir = workspace("download");
    let (base, log) = serve(publications_route);
    let folder = dir.join("files");
    let out = gz(
        &dir,
        &base,
        &[
            "agents",
            "download-publication",
            "42",
            "--out",
            folder.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert!(
        !plain(&out.stdout).contains(ARTIFACT),
        "the artifact must not reach the terminal"
    );
    let saved = folder.join("invoice-bot-v3.json");
    assert_eq!(std::fs::read(&saved).unwrap(), ARTIFACT.as_bytes());
    assert!(plain(&out.stdout).contains("SHA-256 checked"));

    let again = gz(
        &dir,
        &base,
        &[
            "agents",
            "download-publication",
            "42",
            "--out",
            saved.to_str().unwrap(),
        ],
    );
    assert!(!again.status.success());
    assert!(plain(&again.stderr).contains("--force"));

    let file = dir.join("files/catalog.json");
    let out = gz(
        &dir,
        &base,
        &[
            "-o",
            "json",
            "agents",
            "download-publication",
            CATALOG_ID,
            "--out",
            file.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["checksumVerified"], true);
    assert_eq!(value["sha256"], artifact_sha());
    assert_eq!(std::fs::read(&file).unwrap(), ARTIFACT.as_bytes());
    let targets: Vec<String> = requests(&log).iter().map(|r| r.target.clone()).collect();
    assert_eq!(
        targets,
        vec![
            "/v1/publications/42/download".to_string(),
            format!("/v1/admin/publications/{CATALOG_ID}/download"),
        ],
        "an existing --out file is refused before downloading"
    );
}
