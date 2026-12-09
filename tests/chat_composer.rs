//! `gz chat ask` composer options and `gz chat models` against a stub chat
//! service, checked against what the web composer sends
//! (ground-zero useChatStreaming.js `sendMessage`) and what the chat
//! service accepts (gz-chat-eks api/routes/chat/request_models.py,
//! capabilities.py): model and effort from the site's catalog, the
//! permission level as `approvalPolicy`, attachments as `docIds` with
//! `useRag`, ontology context, plan mode, and the approval events.

mod route_stub;

use route_stub::{plain, sse, work_dir, Reply, Stub, JSON, OK, SSE};
use serde_json::{json, Value};

const CAPABILITIES: &str = r#"{
    "schemaVersion": 1,
    "defaultGroundzeroMode": "sonnet",
    "defaultReasoningEffort": "low",
    "groundzeroModes": [
        {"value": "opus", "label": "Claude Opus 5", "reasoningEfforts": ["low", "high", "max"], "contextWindowTokens": 1000000},
        {"value": "sonnet", "label": "Claude Sonnet 5", "reasoningEfforts": ["low", "medium"]}
    ],
    "attachments": {"maxFilesPerRequest": 3, "maxFileBytes": 1000, "extensions": [".pdf", ".csv", ".txt"]},
    "features": {"approvalPolicies": ["ask", "confirm_destructive", "auto"]}
}"#;

const CONNECTIONS: &str =
    r#"[{"Id": 4, "Name": "team-gpt", "type": "OPENAI", "modelId": "gpt-6"}]"#;

fn run_routes(events: &[Value]) -> Vec<(&'static str, Reply)> {
    vec![
        ("GET /chat/capabilities", Reply::json(CAPABILITIES)),
        ("GET /connection", Reply::json(CONNECTIONS)),
        (
            "GET /etl/ontology/models",
            Reply::json(
                r#"{"items": [{"id": 7, "name": "Sales"}, {"id": 3, "name": "Finance"}], "limit": 100, "offset": 0}"#,
            ),
        ),
        (
            "POST /chat/upload/presigned-url",
            Reply::json(
                r#"{"uploadUrl": "{BASE}/s3/put?sig=x", "contentType": "application/pdf", "s3Key": "chat/uploads/u/a.pdf", "bucket": "docs"}"#,
            ),
        ),
        ("PUT /s3/put", Reply::json("")),
        (
            "POST /chat/upload",
            Reply::json(r#"{"documentId": "doc-new", "message": "uploaded"}"#),
        ),
        (
            "GET /chat/conversations/c1",
            Reply::json(
                r#"{"conversationId": "c1", "conversationName": "Q3", "modelProvider": "GZ", "groundzeroMode": "opus", "reasoningEffort": "high", "documentIds": ["doc-old"], "messages": []}"#,
            ),
        ),
        (
            "POST /chat/runs",
            Reply::with("202 Accepted", JSON, r#"{"runId": "r1"}"#),
        ),
        (
            "GET /chat/runs/r1/events",
            Reply::with(OK, SSE, sse(events)),
        ),
    ]
}

fn completed() -> Vec<Value> {
    vec![
        json!({"type": "llm_chunk", "text": "Done."}),
        json!({"type": "run_status", "status": "completed"}),
    ]
}

#[test]
fn a_new_chat_sends_every_composer_choice_like_the_web() {
    let stub = Stub::serve(run_routes(&completed()));
    let dir = work_dir("composer", "new");
    std::fs::write(dir.join("a.pdf"), b"%PDF-1.7 tiny").unwrap();
    let out = stub.gz(
        &dir,
        &[
            "chat",
            "ask",
            "Summarise the report",
            "--model",
            "team-gpt",
            "--effort",
            "xhigh",
            "--permission",
            "auto",
            "--attach",
            "a.pdf",
            "--ontology-model",
            "Sales",
            "--ontology-model=Finance",
            "--ontology-model",
            "7",
            "--plan",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(
        stub.all("GET", "/etl/ontology/models").len(),
        1,
        "both ontology model names come from one listing"
    );

    let ticket = stub.request("POST", "/chat/upload/presigned-url");
    assert_eq!(
        ticket.query(),
        [("filename".to_string(), "a.pdf".to_string())]
    );
    let put = stub.request("PUT", "/s3/put");
    assert_eq!(put.raw, b"%PDF-1.7 tiny");
    assert_eq!(put.header("content-type"), Some("application/pdf"));
    assert_eq!(
        put.header("authorization"),
        None,
        "presigned PUTs carry no token"
    );
    assert_eq!(
        stub.request("POST", "/chat/upload").body(),
        json!({"s3Key": "chat/uploads/u/a.pdf", "bucket": "docs"})
    );

    let mut body = stub.request("POST", "/chat/runs").body();
    let id = body["conversationId"].as_str().unwrap().to_string();
    assert_eq!(id.len(), 36, "a new chat gets a fresh UUID");
    body.as_object_mut().unwrap().remove("conversationId");
    assert_eq!(
        body,
        json!({
            "userInput": "Summarise the report",
            "conversationName": "Summarise the report",
            "assistantMode": "chat",
            "supportsActionConfirmations": true,
            "approvalPolicy": "auto",
            "planMode": true,
            "useOntology": true,
            "ontologyModelIds": [7, 3],
            "modelProvider": "OPENAI",
            "modelConnectionName": "team-gpt",
            "modelId": "gpt-6",
            "reasoningEffort": "xhigh",
            "docIds": ["doc-new"],
            "useRag": true,
        })
    );
    assert!(
        plain(&out.stderr).contains("attached a.pdf"),
        "{}",
        plain(&out.stderr)
    );
}

#[test]
fn continuing_keeps_the_chats_model_and_files_and_adds_new_ones() {
    let stub = Stub::serve(run_routes(&completed()));
    let dir = work_dir("composer", "continue");
    std::fs::write(dir.join("b.csv"), b"a,b\n1,2\n").unwrap();
    let out = stub.gz(
        &dir,
        &[
            "chat", "ask", "-c", "c1", "And Q4?", "--effort", "max", "--attach", "b.csv",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(
        stub.request("POST", "/chat/runs").body(),
        json!({
            "userInput": "And Q4?",
            "conversationId": "c1",
            "assistantMode": "chat",
            "supportsActionConfirmations": true,
            "approvalPolicy": "ask",
            "planMode": false,
            "useOntology": true,
            "groundzeroMode": "opus",
            "reasoningEffort": "max",
            "docIds": ["doc-old", "doc-new"],
            "useRag": true,
        })
    );
}

#[test]
fn a_plain_ask_sends_the_web_defaults_without_reading_the_catalog() {
    let stub = Stub::serve(run_routes(&completed()));
    let dir = work_dir("composer", "plain");
    let out = stub.gz(&dir, &["chat", "ask", "Hello"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let mut body = stub.request("POST", "/chat/runs").body();
    body.as_object_mut().unwrap().remove("conversationId");
    // The web's defaults: Ask, no plan, ontology context on with the
    // server picking the models (no `ontologyModelIds`).
    assert_eq!(
        body,
        json!({
            "userInput": "Hello",
            "conversationName": "Hello",
            "assistantMode": "chat",
            "supportsActionConfirmations": true,
            "approvalPolicy": "ask",
            "planMode": false,
            "useOntology": true,
            "useRag": false,
        })
    );
    assert!(stub.all("GET", "/chat/capabilities").is_empty());
}

#[test]
fn no_ontology_turns_the_context_off_and_refuses_picked_models() {
    let stub = Stub::serve(run_routes(&completed()));
    let dir = work_dir("composer", "no-ontology");
    let out = stub.gz(&dir, &["chat", "ask", "Hello", "--no-ontology"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let mut body = stub.request("POST", "/chat/runs").body();
    body.as_object_mut().unwrap().remove("conversationId");
    assert_eq!(
        body,
        json!({
            "userInput": "Hello",
            "conversationName": "Hello",
            "assistantMode": "chat",
            "supportsActionConfirmations": true,
            "approvalPolicy": "ask",
            "planMode": false,
            "useOntology": false,
            "useRag": false,
        })
    );

    let both = stub.gz(
        &dir,
        &[
            "chat",
            "ask",
            "Hello",
            "--no-ontology",
            "--ontology-model",
            "7",
        ],
    );
    assert!(!both.status.success());
    assert!(
        plain(&both.stderr).contains("cannot be used with"),
        "{}",
        plain(&both.stderr)
    );
    assert_eq!(stub.all("POST", "/chat/runs").len(), 1);
}

#[test]
fn choices_the_site_does_not_offer_are_refused_before_anything_is_sent() {
    let old_server = r#"{"defaultGroundzeroMode": "sonnet", "defaultReasoningEffort": "low",
        "groundzeroModes": [{"value": "sonnet", "label": "Claude Sonnet 5", "reasoningEfforts": ["low", "medium"]}],
        "attachments": {"extensions": [".pdf"]}, "features": {}}"#;
    let mut routes = run_routes(&completed());
    routes[0] = ("GET /chat/capabilities", Reply::json(old_server));
    let stub = Stub::serve(routes);
    let dir = work_dir("composer", "refused");
    std::fs::write(dir.join("run.sh"), b"echo hi").unwrap();

    let cases: [(&[&str], &str); 4] = [
        (
            &["chat", "ask", "q", "--permission", "auto"],
            "does not offer the Auto permission level; use --permission ask",
        ),
        (
            &["chat", "ask", "q", "--model", "gpt-9"],
            "no model `gpt-9` on this site. Choose one of: sonnet, conn:OPENAI:team-gpt",
        ),
        (
            &["chat", "ask", "q", "--effort", "max"],
            "Claude Sonnet 5 offers reasoning effort low or medium; `max` is not one of them",
        ),
        (
            &["chat", "ask", "q", "--attach", "run.sh"],
            "the chat does not take .sh files (run.sh); it takes pdf",
        ),
    ];
    for (args, says) in cases {
        let out = stub.gz(&dir, args);
        let stderr = plain(&out.stderr);
        assert!(!out.status.success(), "{args:?} should fail");
        assert!(stderr.contains(says), "{args:?}: {stderr}");
    }
    assert!(stub.all("POST", "/chat/runs").is_empty());
    assert!(stub.all("POST", "/chat/upload/presigned-url").is_empty());
}

#[test]
fn approval_decisions_and_the_auto_review_note_are_shown() {
    let events = vec![
        json!({"type": "approval_decision", "source": "agent", "approved": true, "auto": true,
               "grant": "review", "toolName": "create_filter", "toolUseId": "t1",
               "summary": "GZ will create filter Region", "decidedBy": "alice",
               "decidedAt": "2026-12-09T10:00:00+00:00", "reason": "You asked for a Region filter."}),
        json!({"type": "approval_decision", "source": "agent", "approved": true, "auto": true,
               "grant": "conversation", "toolName": "mcp:jira:search_issues", "toolUseId": "t2",
               "summary": "Search Jira", "decidedBy": "alice", "decidedAt": "2026-12-09T10:00:01+00:00"}),
        json!({"type": "interrupt", "source": "agent", "interrupt_id": "v1:approval:5",
               "message": "GZ will delete dashboard Sales",
               "action_preview": {"tool_name": "delete_dashboard", "summary": "GZ will delete dashboard Sales",
                                  "destructive": true, "reviewNote": "Deleting a dashboard needs your approval."}}),
        json!({"type": "run_status", "status": "interrupted"}),
    ];
    let stub = Stub::serve(run_routes(&events));
    let dir = work_dir("composer", "decisions");
    let out = stub.gz(&dir, &["chat", "ask", "Tidy up", "--permission", "auto"]);
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    for line in [
        "✓ Ran without asking: Create filter, allowed by Auto review: You asked for a Region filter.",
        "✓ Ran without asking: search_issues on jira, allowed for this chat",
        "paused: approval needed for GZ will delete dashboard Sales",
        "auto review: Deleting a dashboard needs your approval.",
        "gz chat approve r1 --interrupt 'v1:approval:5'",
    ] {
        assert!(stderr.contains(line), "missing {line:?} in {stderr}");
    }
    assert_eq!(
        stub.request("POST", "/chat/runs").body()["approvalPolicy"],
        "auto"
    );
}

#[test]
fn chat_models_lists_the_choices_with_their_efforts() {
    let stub = Stub::serve(run_routes(&completed()));
    let dir = work_dir("composer", "models");
    let out = stub.gz(&dir, &["--json", "chat", "models"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let rows: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        rows,
        json!([
            {"model": "opus", "label": "Claude Opus 5", "kind": "Groundzero", "efforts": "low, high, max",
             "default": false, "defaultEffort": null, "contextWindowTokens": 1000000, "modelId": null, "issue": null},
            {"model": "sonnet", "label": "Claude Sonnet 5", "kind": "Groundzero", "efforts": "low, medium",
             "default": true, "defaultEffort": "low", "contextWindowTokens": null, "modelId": null, "issue": null},
            {"model": "conn:OPENAI:team-gpt", "label": "team-gpt (openai)", "kind": "connection (openai)",
             "efforts": "low, medium, high, xhigh, max", "default": false, "defaultEffort": null,
             "contextWindowTokens": null, "modelId": "gpt-6", "issue": null},
        ])
    );
    let table = stub.gz(&dir, &["chat", "models"]);
    let text = plain(&table.stdout);
    assert!(text.contains("conn:OPENAI:team-gpt"), "{text}");
    assert!(text.contains("low, medium"), "{text}");
}
