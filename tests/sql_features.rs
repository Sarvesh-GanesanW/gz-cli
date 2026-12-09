//! `gz sql` features that follow the web editor, against a stub lakehouse
//! provider: progressive estimates while a script's query runs, answer
//! reuse, worker counts on session starts, and query history.

mod common;

use common::{plain, read_request, respond, Recorded};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

/// A stub reply: HTTP status line and JSON body.
type Answer = (&'static str, Value);

/// `answer(request, path, n)`: `n` counts the earlier requests to `path`.
fn stub(
    answer: impl Fn(&Recorded, &str, usize) -> Answer + Send + 'static,
) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(request) = read_request(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(request.clone());
            let path = request.target.split('?').next().unwrap_or_default();
            let count = counts.entry(path.to_string()).or_default();
            let (status, body) = answer(&request, path, *count);
            *count += 1;
            respond(&mut stream, status, "application/json", &body.to_string());
        }
    });
    (base, log)
}

const OK: &str = "200 OK";

fn ok(response: Value) -> Answer {
    (OK, json!({"status": 200, "response": response}))
}

/// The routes every session-starting run reads first.
fn lakehouse_basics(path: &str) -> Option<Answer> {
    Some(match path {
        "/lakehouse/warehouse" => ok(json!([
            {"id": 1108, "name": "GZWarehousePROD"},
            {"id": 1114, "name": "Lineage"},
        ])),
        "/rte/compute" => (
            OK,
            json!([
                {"Id": 1000, "Name": "mini", "Description": "Mini"},
                {"Id": 1006, "Name": "small", "Description": "Small"},
            ]),
        ),
        "/lakehouse/startsession" => ok(json!({"sessionId": "s1"})),
        "/lakehouse/stopsession" => ok(json!({})),
        "/lakehouse/queryresults/s1/q1" => ok(json!({
            "schema": [{"name": "region", "type": "string"}, {"name": "revenue", "type": "double"}],
            "data": [{"region": "North", "revenue": 41234567.5}],
            "pageNumber": 1, "hasMore": false, "totalRecords": 1,
        })),
        _ => return None,
    })
}

fn not_found() -> Answer {
    ("404 Not Found", json!({"message": "no route"}))
}

/// The web's contract fixture (Utils/__tests__/fixtures/queryEstimateReply.json).
fn estimate_fixture() -> Value {
    json!({
        "queryExecutionId": "q1",
        "status": "RUNNING",
        "estimate": {
            "version": 7, "phase": "estimating", "fractionRead": 0.12,
            "tasksRead": 37, "tasksTotal": 312, "confidence": 0.95, "elapsedMs": 4200,
            "schema": [
                {"name": "region", "type": "string"}, {"name": "revenue", "type": "double"}
            ],
            "columns": ["key", "estimate"],
            "rows": [
                {"values": ["North", 41234567.5], "margins": [null, 824691.35]}
            ],
            "groupsSeen": 1, "rowsShown": 1, "rowsTotal": 1, "groupsFinal": false,
            "notes": [], "columnNotes": [null, null]
        }
    })
}

/// How a progressive query ends once it has shown an estimate.
#[derive(Clone, Copy)]
enum Ending {
    Succeeds,
    Cancelled,
}

/// Running for three status polls, with an estimate, then `ending`.
fn progressive_query(ending: Ending) -> impl Fn(&Recorded, &str, usize) -> Answer {
    move |_request, path, n| {
        if let Some(answer) = lakehouse_basics(path) {
            return answer;
        }
        match path {
            "/lakehouse/submitquery" => (
                OK,
                json!({"status": 200, "queryExecutionId": "q1",
                       "response": {"status": "RUNNING", "queryExecutionId": "q1", "progressive": true}}),
            ),
            "/lakehouse/querystatus/s1/q1" if n < 3 => {
                ok(json!({"status": "RUNNING", "progressive": true}))
            }
            "/lakehouse/querystatus/s1/q1" => match ending {
                Ending::Succeeds => ok(json!({"status": "SUCCEEDED", "totalRecords": 1})),
                Ending::Cancelled => ok(json!({"status": "CANCELLED"})),
            },
            "/lakehouse/queryestimate/s1/q1" if n == 0 => ok(estimate_fixture()),
            "/lakehouse/queryestimate/s1/q1" => ok(json!({
                "queryExecutionId": "q1", "status": "RUNNING",
                "estimate": {"unchanged": true, "version": 7},
            })),
            _ => not_found(),
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-sql-features-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(dir: &Path, base: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    cmd.env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "sql-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme");
    cmd
}

fn script(dir: &Path, sql: &str) -> PathBuf {
    let file = dir.join("q.sql");
    std::fs::write(&file, sql).unwrap();
    file
}

fn run_file(dir: &Path, base: &str, extra: &[&str]) -> std::process::Output {
    let file = script(dir, "select region, sum(revenue) from orders group by 1;");
    gz(dir, base)
        .args(["sql", "run-file"])
        .arg(&file)
        .args(["--warehouse", "gzwarehouseprod", "--compute", "mini"])
        .args(extra)
        .output()
        .unwrap()
}

fn targets(log: &Arc<Mutex<Vec<Recorded>>>, path: &str) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.target.split('?').next() == Some(path))
        .map(|r| r.target.clone())
        .collect()
}

/// The body of the first POST to `path`.
fn body_of(log: &Arc<Mutex<Vec<Recorded>>>, path: &str) -> Value {
    log.lock()
        .unwrap()
        .iter()
        .find(|r| r.method == "POST" && r.target.split('?').next() == Some(path))
        .map(|r| r.body.clone())
        .unwrap_or_else(|| panic!("nothing posted to {path}"))
}

#[test]
fn a_script_shows_the_running_estimate_on_stderr_and_only_rows_on_stdout() {
    let dir = temp_dir("estimate");
    let (base, log) = stub(progressive_query(Ending::Succeeds));
    let out = run_file(&dir, &base, &["-o", "csv"]);
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "region,revenue\nNorth,41234567.5\n"
    );
    assert!(stderr.contains("Estimate · 12% read"), "{stderr}");
    assert_eq!(body_of(&log, "/lakehouse/submitquery")["progressive"], true);
    let estimates = targets(&log, "/lakehouse/queryestimate/s1/q1");
    assert_eq!(estimates[0], "/lakehouse/queryestimate/s1/q1");
    assert!(
        estimates[1..]
            .iter()
            .all(|t| t == "/lakehouse/queryestimate/s1/q1?after=7"),
        "later reads ask only for newer versions: {estimates:?}"
    );
}

#[test]
fn a_stopped_query_keeps_its_estimate_marked_as_not_exact() {
    let dir = temp_dir("stopped");
    let (base, _log) = stub(progressive_query(Ending::Cancelled));
    let out = run_file(&dir, &base, &[]);
    let stderr = plain(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("Stopped · estimate from 12% read"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "Query stopped. An estimate from 12% of the data is shown; it is not an exact answer."
        ),
        "{stderr}"
    );
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// A statement the session answers from a stored answer (`reuse` on the
/// submit reply), finished inline.
fn reused_query(reuse: Value) -> impl Fn(&Recorded, &str, usize) -> Answer {
    move |_request, path, _n| {
        if let Some(answer) = lakehouse_basics(path) {
            return answer;
        }
        match path {
            "/lakehouse/submitquery" => (
                OK,
                json!({"status": 200, "queryExecutionId": "q1", "response": {
                    "status": "RUNNING", "queryExecutionId": "q1", "reuse": reuse.clone(),
                }}),
            ),
            "/lakehouse/querystatus/s1/q1" => ok(json!({"status": "SUCCEEDED", "totalRecords": 1})),
            _ => not_found(),
        }
    }
}

#[test]
fn a_reused_answer_is_named_on_stderr_with_what_it_means() {
    let dir = temp_dir("reuse");
    let (base, _log) = stub(reused_query(
        json!({"kind": "appended", "appendedRows": 1200, "reason": "appends only"}),
    ));
    let out = run_file(&dir, &base, &["-o", "csv"]);
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("Reused · 1,200 new rows merged: "),
        "{stderr}"
    );
    assert!(
        stderr.contains("Only the 1,200 rows added to its tables since were read and merged in."),
        "{stderr}"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "region,revenue\nNorth,41234567.5\n"
    );
}

#[test]
fn json_results_carry_the_reuse_fields_and_their_meaning() {
    let dir = temp_dir("reuse-json");
    let (base, _log) = stub(reused_query(json!({"kind": "same"})));
    let out = run_file(&dir, &base, &["-o", "json"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let results: Value = serde_json::from_slice(&out.stdout).unwrap();
    let reuse = &results[0]["reuse"];
    assert_eq!(reuse["kind"], "same");
    assert_eq!(reuse["reused"], true);
    assert_eq!(reuse["label"], "Reused");
    assert!(reuse["meaning"]
        .as_str()
        .unwrap()
        .contains("have not changed since"));
}

#[test]
fn worker_flags_go_to_the_session_a_script_starts() {
    let dir = temp_dir("script-workers");
    let (base, log) = stub(reused_query(json!({"kind": "none"})));
    let out = run_file(&dir, &base, &["--min-workers", "4", "--max-workers", "8"]);
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(
        body_of(&log, "/lakehouse/startsession"),
        json!({"computeId": 1000, "warehouseId": 1108, "minimumWorkers": 4, "maximumWorkers": 8})
    );
}

#[test]
fn start_session_sends_the_named_ids_and_worker_counts() {
    let dir = temp_dir("start-session");
    let (base, log) = stub(|_request, path, _n| lakehouse_basics(path).unwrap_or_else(not_found));
    let out = gz(&dir, &base)
        .args(["-o", "json", "sql", "start-session"])
        .args([
            "--warehouse",
            "lineage",
            "--compute",
            "small",
            "--max-workers",
            "10",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", plain(&out.stderr));
    assert_eq!(
        body_of(&log, "/lakehouse/startsession"),
        json!({"computeId": 1006, "warehouseId": 1114, "minimumWorkers": 2, "maximumWorkers": 10})
    );
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["response"]["sessionId"], "s1");
}

#[test]
fn start_session_refuses_a_worker_limit_the_provider_would_refuse() {
    let dir = temp_dir("start-session-refused");
    let (base, log) = stub(|_request, path, _n| lakehouse_basics(path).unwrap_or_else(not_found));
    let out = gz(&dir, &base)
        .args([
            "sql",
            "start-session",
            "--warehouse",
            "lineage",
            "--compute",
            "small",
        ])
        .args(["--max-workers", "1001"])
        .output()
        .unwrap();
    let stderr = plain(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("--max-workers 1001 is out of range"),
        "{stderr}"
    );
    assert!(stderr.contains("Pick 1 to 1000."), "{stderr}");
    assert!(log.lock().unwrap().is_empty(), "nothing is sent");
}

#[test]
fn start_session_checks_worker_counts_given_in_data() {
    let dir = temp_dir("start-session-data");
    let (base, log) = stub(|_request, path, _n| lakehouse_basics(path).unwrap_or_else(not_found));
    let out = gz(&dir, &base)
        .args(["sql", "start-session", "--compute", "mini"])
        .args(["--data", r#"{"warehouseId": 1108, "maximumWorkers": 5000}"#])
        .output()
        .unwrap();
    let stderr = plain(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("maximumWorkers must be a whole number from 1 to 1000."),
        "{stderr}"
    );
    assert!(log.lock().unwrap().is_empty(), "nothing is sent");
}

/// Two pages of history: the first has more; a non-admin asking for
/// another user is refused as the provider does.
fn history(request: &Recorded, path: &str, _n: usize) -> Answer {
    if path != "/lakehouse/queryhistory/Sales%20WH" {
        return not_found();
    }
    if request.target.contains("userName=bob") {
        return (
            "403 Forbidden",
            json!({"status": 403, "response": {"message": "Only a site admin can read another user's history."}}),
        );
    }
    ok(json!({
        "records": [
            {"timestamp": "2026-12-01T10:00:00Z", "userId": "alice", "database": "sales",
             "status": "Succeeded", "execution_time_ms": 1500, "result_count": 12,
             "rows_scanned": 3400, "query": "SELECT region, count(*) FROM orders GROUP BY 1"},
            {"timestamp": "2026-12-01T09:00:00Z", "userId": "alice", "database": "sales",
             "status": "Failed", "execution_time_ms": 20, "query": "SELECT nope",
             "response": "Table or view not found: nope"}
        ],
        "limit": 2, "lookbackDays": 30, "hasMore": true, "nextCursor": "c-2",
        "sort": "desc", "table": "audit_log", "userName": "alice"
    }))
}

#[test]
fn history_sends_the_asked_paging_and_prints_a_table_with_the_next_page() {
    let dir = temp_dir("history");
    let (base, log) = stub(history);
    let out = gz(&dir, &base)
        .args([
            "sql",
            "history",
            "Sales WH",
            "--page-size",
            "2",
            "--lookback-days",
            "30",
        ])
        .output()
        .unwrap();
    let stdout = plain(&out.stdout);
    let stderr = plain(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(
        targets(&log, "/lakehouse/queryhistory/Sales%20WH"),
        vec!["/lakehouse/queryhistory/Sales%20WH?limit=2&lookbackDays=30"]
    );
    assert!(
        stderr.contains("alice's statements on Sales WH, newest first · last 30 days"),
        "{stderr}"
    );
    assert!(stdout.contains("SELECT nope"), "{stdout}");
    assert!(stdout.contains("Failed"), "{stdout}");
    assert!(
        stderr.contains(
            "Older statements: gz sql history 'Sales WH' --cursor c-2 --page-size 2 --lookback-days 30"
        ),
        "{stderr}"
    );
}

#[test]
fn history_json_is_the_providers_page_and_a_cursor_reads_on() {
    let dir = temp_dir("history-json");
    let (base, log) = stub(history);
    let out = gz(&dir, &base)
        .args([
            "-o", "json", "sql", "history", "Sales WH", "--cursor", "c-2",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", plain(&out.stderr));
    let page: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(page["nextCursor"], "c-2");
    assert_eq!(
        page["records"][1]["response"],
        "Table or view not found: nope"
    );
    assert_eq!(
        targets(&log, "/lakehouse/queryhistory/Sales%20WH"),
        vec!["/lakehouse/queryhistory/Sales%20WH?cursor=c-2"]
    );
}

#[test]
fn history_for_another_user_explains_the_admin_refusal() {
    let dir = temp_dir("history-403");
    let (base, _log) = stub(history);
    let out = gz(&dir, &base)
        .args(["sql", "history", "Sales WH", "--user", "bob"])
        .output()
        .unwrap();
    let stderr = plain(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("Only a site admin can read another user's history."),
        "{stderr}"
    );
    assert!(
        stderr.contains("Leave out --user to read your own"),
        "{stderr}"
    );
}

#[test]
fn history_refuses_a_page_size_the_provider_would_refuse() {
    let dir = temp_dir("history-bad");
    let (base, log) = stub(history);
    let out = gz(&dir, &base)
        .args(["sql", "history", "Sales WH", "--page-size", "501"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        plain(&out.stderr).contains("--page-size must be from 1 to 500"),
        "{}",
        plain(&out.stderr)
    );
    assert!(log.lock().unwrap().is_empty(), "nothing is sent");
}
