//! `gz usage` reports against stub chat and agent builder services, checked
//! against their routes (gz-chat-eks api/routes/budgets.py `/chat/metrics`;
//! gz-agent-builder consumption_api.py and routers/reporting.py): the date
//! range goes as the servers take it, figures are shown as sent, admin-only
//! reports say so on a 403, and the per-agent export is saved byte for byte.

mod route_stub;

use route_stub::{plain, work_dir, Reply, Stub, JSON};
use serde_json::{json, Value};

fn chat_metrics() -> Value {
    json!({
        "site": "acme", "scope": "tenant", "username": "alice",
        "period": {"from": "2026-11-01T00:00:00+00:00", "to": "2026-12-01T00:00:00+00:00"},
        "usage": {"requestCount": 12, "invocationCount": 30, "usageUnknownInvocationCount": 0,
                  "inputTokens": 1000, "outputTokens": 200, "cacheReadInputTokens": 50,
                  "cacheWriteInputTokens": 5, "totalTokens": 1255, "ragEmbeddingTokens": 0, "ragRerankQueries": 0},
        "costUsd": {"input": "0.10", "output": "0.20", "cacheRead": "0.01", "cacheWrite": "0.02",
                    "query": "0", "total": "0.330000000000000000"},
        "modelMetrics": [{"modelId": "claude-opus-5", "requestCount": 9, "invocationCount": 20,
                          "inputTokens": 800, "outputTokens": 150, "cacheReadInputTokens": 50,
                          "cacheWriteInputTokens": 5, "totalTokens": 1005, "ragEmbeddingTokens": 0,
                          "ragRerankQueries": 0, "inputCostUsd": "0.08", "outputCostUsd": "0.15",
                          "cacheReadCostUsd": "0.01", "cacheWriteCostUsd": "0.02", "queryCostUsd": "0",
                          "totalCostUsd": "0.260000000000000000", "usageUnknownInvocationCount": 0,
                          "avgOutputTokensPerSecond": 61.5, "medianTimeToFirstTokenMs": 820}],
        "agentMetrics": [{"agentType": "subagent", "requestCount": 2, "invocationCount": 4, "totalTokens": 90, "totalCostUsd": "0.01"}],
        "featureMetrics": [{"feature": "chat", "surface": "home", "channel": "web", "modelBilling": "platform",
                            "requestCount": 12, "invocationCount": 30, "inputTokens": 1000, "outputTokens": 200,
                            "cacheReadInputTokens": 50, "cacheWriteInputTokens": 5, "ragRerankQueries": 0,
                            "totalCostUsd": "0.33", "estimatedInvocationCount": 0, "estimatedCostUsd": "0",
                            "usageUnknownInvocationCount": 0}],
        "userMetrics": [{"username": "alice", "requestCount": 12, "invocationCount": 30, "totalTokens": 1255, "totalCostUsd": "0.33"}],
        "budget": {}
    })
}

fn chat_stub() -> Stub {
    Stub::serve(vec![
        ("GET /chat/metrics", Reply::json(chat_metrics().to_string())),
        (
            "GET /chat/budget-status",
            Reply::json(
                r#"{"usedCents": 33, "limitCents": null, "usedUsd": "0.33", "windowDays": 30}"#,
            ),
        ),
    ])
}

#[test]
fn usage_by_each_breakdown_sends_the_range_and_shows_the_servers_rows() {
    let stub = chat_stub();
    let dir = work_dir("usage", "breakdowns");
    for (by, key) in [
        ("model", "modelMetrics"),
        ("feature", "featureMetrics"),
        ("user", "userMetrics"),
        ("agent", "agentMetrics"),
    ] {
        let out = stub.gz(
            &dir,
            &[
                "--json",
                "usage",
                "--by",
                by,
                "--from",
                "2026-11-01",
                "--to",
                "2026-11-30",
            ],
        );
        assert!(out.status.success(), "{by}: {}", plain(&out.stderr));
        let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(shown["items"], chat_metrics()[key], "{by}");
        assert_eq!(shown["by"], by);
        assert_eq!(shown["period"], chat_metrics()["period"]);
    }
    let seen = stub.all("GET", "/chat/metrics");
    assert_eq!(seen.len(), 4);
    for request in seen {
        assert_eq!(
            request.query(),
            [
                ("from".to_string(), "2026-11-01T00:00:00Z".to_string()),
                ("to".to_string(), "2026-12-01T00:00:00Z".to_string())
            ]
        );
    }

    let table = stub.gz(
        &dir,
        &[
            "usage",
            "--by",
            "model",
            "--from",
            "2026-11-01T09:30:00+05:30",
        ],
    );
    let text = plain(&table.stdout);
    assert!(table.status.success(), "{}", plain(&table.stderr));
    assert!(
        text.contains(
            "AI chat usage by model · 2026-11-01T00:00:00+00:00 → 2026-12-01T00:00:00+00:00"
        ),
        "{text}"
    );
    for cell in ["claude-opus-5", "0.26", "61.5", "820"] {
        assert!(text.contains(cell), "missing {cell} in {text}");
    }
    let last = stub.requests().pop().unwrap();
    assert_eq!(
        last.query(),
        [("from".to_string(), "2026-11-01T09:30:00+05:30".to_string())]
    );
}

#[test]
fn the_totals_panel_takes_a_range_too() {
    let stub = chat_stub();
    let dir = work_dir("usage", "panel");
    let out = stub.gz(&dir, &["usage", "--from", "2026-11-01"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let text = plain(&out.stdout);
    assert!(text.contains("tenant · 2026-11-01 → 2026-12-01"), "{text}");
    assert!(text.contains("$0.33"), "{text}");
    assert_eq!(
        stub.request("GET", "/chat/metrics").query(),
        [("from".to_string(), "2026-11-01T00:00:00Z".to_string())]
    );
    stub.request("GET", "/chat/budget-status");
}

#[test]
fn a_date_the_server_would_refuse_is_caught_first() {
    let stub = chat_stub();
    let dir = work_dir("usage", "bad-date");
    for (args, says) in [
        (
            ["usage", "--by", "user", "--from", "2026-11-01T09:30:00"],
            "--from `2026-11-01T09:30:00` has no time zone, which the server requires; add one, e.g. 2026-11-01T09:30:00Z for UTC",
        ),
        (
            ["usage", "--by", "user", "--to", "yesterday"],
            "--to `yesterday` is not a date",
        ),
    ] {
        let out = stub.gz(&dir, &args);
        assert!(!out.status.success());
        assert!(plain(&out.stderr).contains(says), "{}", plain(&out.stderr));
    }
    assert!(stub.requests().is_empty());
}

fn agent_stub(admin_status: &'static str) -> Stub {
    let forbidden = r#"{"error": "AdminRequired", "message": "This operation requires the Admin Cognito group"}"#;
    let admin = |body: Value| {
        if admin_status == "403 Forbidden" {
            Reply::with(admin_status, JSON, forbidden)
        } else {
            Reply::json(body.to_string())
        }
    };
    Stub::serve(vec![
        (
            "GET /v1/agents",
            Reply::json(
                r#"{"items": [{"id": "0b9c2a4e-1111-4a5b-9c3d-2e7f00000001", "name": "Triage"}], "limit": 100, "offset": 0}"#,
            ),
        ),
        (
            "GET /v1/agents/metrics/models",
            Reply::json(
                json!({"period": {"from": "2026-10-31T18:30:00Z", "to": "2026-11-08T00:00:00Z", "timeZone": "UTC"},
                       "items": [
                           {"agentId": "a1", "agentName": "Triage", "modelMetrics": [
                               {"modelId": "m1", "runCount": 3, "totalTokens": 900, "estimatedModelCostUsd": "0.120000"}]},
                           {"agentId": "a2", "agentName": "Idle", "modelMetrics": []}]})
                .to_string(),
            ),
        ),
        (
            "GET /v1/admin/usage/metrics",
            admin(json!({"usageCount": 7, "estimatedModelCostUsd": "1.250000",
                         "modelMetrics": [{"modelId": "m1", "serviceTier": "standard", "usageCount": 7}],
                         "sourceMetrics": [{"usageType": "liveRun", "usageCount": 5}],
                         "userMetrics": [{"createdBy": "bob", "usageCount": 7, "lastUsedAt": "2026-11-07T10:00:00Z"}]})),
        ),
        (
            "GET /v1/admin/usage/records",
            admin(json!({"items": [{"usageId": 9, "usageType": "liveRun", "agentName": "Triage", "createdBy": "alice",
                                    "estimatedModelCostUsd": "0.010000"}], "limit": 50, "offset": 0})),
        ),
        (
            "GET /v1/metrics",
            Reply::json(
                json!({"usageCount": 2, "estimatedModelCostUsd": "0.020000",
                       "modelMetrics": [{"modelId": "m1", "usageCount": 2}],
                       "sourceMetrics": [{"usageType": "savedTest", "usageCount": 2}],
                       "records": [{"usageId": 1, "usageType": "savedTest", "agentName": "Triage"},
                                   {"usageId": 2, "usageType": "savedTest", "agentName": "Triage"}],
                       "limit": 2, "offset": 4})
                .to_string(),
            ),
        ),
        (
            "GET /v1/agents/0b9c2a4e-1111-4a5b-9c3d-2e7f00000001/metrics/export",
            Reply::json("{\n  \"agent\": {\n    \"id\": \"0b9c2a4e-1111-4a5b-9c3d-2e7f00000001\"\n  },\n  \"schemaVersion\": 1\n}")
                .header(
                    "Content-Disposition",
                    r#"attachment; filename="Triage-metrics-20261209T100000Z.json""#,
                ),
        ),
    ])
}

#[test]
fn agent_models_need_both_ends_and_list_one_row_per_agent_and_model() {
    let stub = agent_stub("200 OK");
    let dir = work_dir("usage", "agent-models");
    let out = stub.gz(
        &dir,
        &[
            "usage",
            "agent-models",
            "--from",
            "2026-11-01T00:00:00+05:30",
            "--to",
            "2026-11-07",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(
        stub.request("GET", "/v1/agents/metrics/models").query(),
        [
            ("from".to_string(), "2026-11-01T00:00:00+05:30".to_string()),
            ("to".to_string(), "2026-11-08T00:00:00Z".to_string())
        ]
    );
    let text = plain(&out.stdout);
    assert!(
        text.contains("Agent runs by model · 2026-10-31T18:30:00Z → 2026-11-08T00:00:00Z"),
        "{text}"
    );
    for cell in ["Triage", "m1", "0.12", "Idle"] {
        assert!(text.contains(cell), "missing {cell} in {text}");
    }

    let open = stub.gz(&dir, &["usage", "agent-models", "--to", "2026-11-30"]);
    assert!(open.status.success(), "{}", plain(&open.stderr));
    let last = stub.all("GET", "/v1/agents/metrics/models").pop().unwrap();
    assert_eq!(
        last.query(),
        [
            ("from".to_string(), "2026-11-01T00:00:00Z".to_string()),
            ("to".to_string(), "2026-12-01T00:00:00Z".to_string())
        ],
        "an open start is 30 days before the end"
    );
}

#[test]
fn admin_reports_say_who_may_read_them_on_a_403() {
    let stub = agent_stub("403 Forbidden");
    let dir = work_dir("usage", "forbidden");
    for (args, what) in [
        (
            vec!["usage", "agents", "--by", "user"],
            "Site-wide agent usage",
        ),
        (vec!["usage", "agent-records"], "Agent usage records"),
    ] {
        let out = stub.gz(&dir, &args);
        let stderr = plain(&out.stderr);
        assert!(!out.status.success());
        assert!(
            stderr.contains(&format!(
                "{what} is for site administrators (the Admin group)"
            )),
            "{stderr}"
        );
        assert!(stderr.contains("gz usage my-agents"), "{stderr}");
        assert!(
            stderr.contains("This operation requires the Admin Cognito group"),
            "{stderr}"
        );
    }
}

#[test]
fn admin_reports_show_totals_breakdowns_and_records() {
    let stub = agent_stub("200 OK");
    let dir = work_dir("usage", "admin");
    let totals = stub.gz(&dir, &["usage", "agents", "--from", "2026-11-01"]);
    let text = plain(&totals.stdout);
    assert!(totals.status.success(), "{}", plain(&totals.stderr));
    assert!(text.contains("Agent usage across the site"), "{text}");
    assert!(text.contains("1.25"), "{text}");
    assert_eq!(
        stub.request("GET", "/v1/admin/usage/metrics").query(),
        [("from".to_string(), "2026-11-01T00:00:00Z".to_string())]
    );
    let users = stub.gz(&dir, &["usage", "agents", "--by", "user"]);
    assert!(
        plain(&users.stdout).contains("bob"),
        "{}",
        plain(&users.stdout)
    );

    let records = stub.gz(
        &dir,
        &[
            "usage",
            "agent-records",
            "--usage-type",
            "liveRun",
            "--created-by",
            "alice",
            "--limit",
            "50",
            "--offset",
            "0",
        ],
    );
    assert!(records.status.success(), "{}", plain(&records.stderr));
    assert_eq!(
        stub.request("GET", "/v1/admin/usage/records").query(),
        [
            ("usageType".to_string(), "liveRun".to_string()),
            ("createdBy".to_string(), "alice".to_string()),
            ("limit".to_string(), "50".to_string()),
            ("offset".to_string(), "0".to_string())
        ]
    );
    assert!(plain(&records.stdout).contains("0.01"));
    let too_big = stub.gz(&dir, &["usage", "agent-records", "--limit", "500"]);
    assert!(plain(&too_big.stderr).contains("--limit must be between 1 and 100"));
}

#[test]
fn my_agent_records_page_and_say_how_to_go_on() {
    let stub = agent_stub("200 OK");
    let dir = work_dir("usage", "mine");
    let out = stub.gz(
        &dir,
        &[
            "usage",
            "my-agents",
            "--by",
            "records",
            "--usage-type",
            "savedTest",
            "--limit",
            "2",
            "--offset",
            "4",
        ],
    );
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        stub.request("GET", "/v1/metrics").query(),
        [
            ("usageType".to_string(), "savedTest".to_string()),
            ("limit".to_string(), "2".to_string()),
            ("offset".to_string(), "4".to_string())
        ]
    );
    assert!(
        stderr.contains("more: gz usage my-agents --by records --offset 6"),
        "{stderr}"
    );
    let json_out = stub.gz(&dir, &["--json", "usage", "my-agents"]);
    let shown: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(shown["estimatedModelCostUsd"], "0.020000");
    assert_eq!(shown["records"].as_array().unwrap().len(), 2);
}

#[test]
fn the_agent_export_is_saved_as_the_server_sent_it() {
    let stub = agent_stub("200 OK");
    let dir = work_dir("usage", "export");
    let agent = "0b9c2a4e-1111-4a5b-9c3d-2e7f00000001";
    let out = stub.gz(
        &dir,
        &[
            "usage",
            "agent-export",
            agent,
            "--from",
            "2026-11-01",
            "--to",
            "2026-11-30",
        ],
    );
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let saved = std::fs::read_to_string(dir.join("Triage-metrics-20261209T100000Z.json")).unwrap();
    assert_eq!(
        saved,
        "{\n  \"agent\": {\n    \"id\": \"0b9c2a4e-1111-4a5b-9c3d-2e7f00000001\"\n  },\n  \"schemaVersion\": 1\n}"
    );
    let request = stub.request("GET", &format!("/v1/agents/{agent}/metrics/export"));
    assert_eq!(
        request.query(),
        [
            ("from".to_string(), "2026-11-01T00:00:00Z".to_string()),
            ("to".to_string(), "2026-12-01T00:00:00Z".to_string())
        ]
    );
    assert!(plain(&out.stdout).contains("saved Triage-metrics-20261209T100000Z.json"));

    let again = stub.gz(&dir, &["usage", "agent-export", agent]);
    assert!(!again.status.success());
    assert!(plain(&again.stderr).contains("already exists; pass --force"));
    let elsewhere = stub.gz(
        &dir,
        &["--json", "usage", "agent-export", agent, "--out", "m.json"],
    );
    assert!(elsewhere.status.success(), "{}", plain(&elsewhere.stderr));
    let shown: Value = serde_json::from_slice(&elsewhere.stdout).unwrap();
    assert_eq!(shown["file"], "m.json");
    assert!(dir.join("m.json").exists());
    let named_again = stub.gz(&dir, &["usage", "agent-export", agent, "--out", "m.json"]);
    assert!(plain(&named_again.stderr).contains("m.json already exists; pass --force"));
    let export_path = format!("/v1/agents/{agent}/metrics/export");
    assert_eq!(
        stub.all("GET", &export_path).len(),
        3,
        "an --out file that exists is refused before the download"
    );

    let by_name = stub.gz(
        &dir,
        &["usage", "agent-export", "Triage", "--out", "by-name.json"],
    );
    assert!(by_name.status.success(), "{}", plain(&by_name.stderr));
    assert_eq!(
        stub.all("GET", &export_path).len(),
        4,
        "the name was swapped for the agent's id"
    );
    assert!(dir.join("by-name.json").exists());
}
