//! `gz resources`, `gz jobs lineage movement|versions`, `gz jobs insights`
//! and `run-insight`, and `gz notebooks run|run-status|run-stop` against
//! stub providers: the exact request each sends and what it prints.

mod common;

use common::{plain, read_request, respond, Recorded};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const RUN_ID: &str = "0123456789abcdef0123456789abcdef";

fn resource_page(offset: u64) -> Value {
    let results = if offset == 0 {
        json!([
            {"kind": "job", "id": 7, "name": "nightly", "createdBy": "ana",
             "createdOn": "2026-11-01T10:00:00+00:00", "isDeleted": false},
            {"kind": "lakehouse_database", "id": 9, "name": "sales", "createdBy": "",
             "createdOn": "2026-10-01T10:00:00+00:00", "isDeleted": true}])
    } else {
        json!([{"kind": "dataset", "id": 3, "name": "orders", "createdBy": "bo",
                "createdOn": "2026-09-01T10:00:00+00:00", "isDeleted": false}])
    };
    let shown = results.as_array().unwrap().len() as u64;
    json!({"results": results, "total": 3, "creators": ["", "ana", "bo"],
           "hasMore": offset + shown < 3, "limit": 2, "offset": offset})
}

fn movement() -> Value {
    json!({"movement": {"schemaVersion": "1.0", "graph": {
        "centerAssetId": 2,
        "assets": [{"assetId": 1, "qualifiedName": "raw.orders"},
                   {"assetId": 2, "qualifiedName": "mart.orders"}],
        "relations": [{"relationId": 9, "sourceAssetId": 1, "targetAssetId": 2,
                       "jobVersionId": 5, "runId": 77}],
        "jobVersions": [{"jobVersionId": 5, "jobId": 41, "jobName": "nightly_orders"}]},
        "presentation": {"datasets": [], "visualizations": [], "dashboards": []},
        "truncation": {"omitted": {"assetCount": 0}}, "unresolved": {}}})
}

fn versions(offset: u64) -> Value {
    let number = 3 - offset;
    json!({"schemaVersion": "1.0", "versions": [{
        "assetVersionId": 100 + number, "versionNumber": number, "schemaHash": "ab",
        "schema": {"columns": [{"name": "id"}, {"name": "total"}]},
        "changeSummary": {"added": [{"name": "total"}], "removed": [], "changed": []},
        "observedOn": "2026-11-01T10:00:00Z",
        "latestObservation": {"jobVersionId": 5, "runId": 77}}],
        "total": 3, "returned": 1, "limit": 1, "offset": offset,
        "nextOffset": if offset < 2 { json!(offset + 1) } else { Value::Null },
        "hasMore": offset < 2})
}

fn insight_content() -> Value {
    json!({"summary": "Executors sit idle half the run.",
           "findings": [{"kind": "cpu", "severity": "high", "title": "Idle executors",
                         "message": "CPU stays under 20%", "recommendation": "Use 2 workers",
                         "confidence": "high", "evidenceIds": ["e1"]}],
           "warnings": [{"code": "partial", "message": "One stage lacked metrics", "evidenceIds": []}]})
}

fn notebook_run(status: &str, finished: bool) -> Value {
    json!({"success": true, "run": {"runId": RUN_ID, "status": status, "isFinished": finished,
        "startedBy": "ana", "createdAt": "2026-11-08T10:00:00Z", "startedAt": "2026-11-08T10:00:05Z",
        "finishedAt": if finished { json!("2026-11-08T10:02:05Z") } else { Value::Null },
        "durationSeconds": if finished { json!(120) } else { Value::Null },
        "error": if status == "Failed" { json!("Cell 4 raised KeyError") } else { Value::Null },
        "outputs": {"rows": 42}, "cellCount": 9, "executedCellCount": 9,
        "executedNotebookKey": "runs/0123/out.ipynb"}})
}

fn reply(request: &Recorded) -> (&'static str, Value) {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    let query = decode(query);
    let offset = |default: u64| {
        query
            .split('&')
            .find_map(|p| p.strip_prefix("offset="))
            .and_then(|o| o.parse().ok())
            .unwrap_or(default)
    };
    match (request.method.as_str(), path) {
        ("GET", "/etl/catalog/resources") if query.contains("q=bad") => (
            "422 Unprocessable Entity",
            json!({"message": "createdFrom must include a timezone"}),
        ),
        ("GET", "/etl/catalog/resources") => ("200 OK", resource_page(offset(0))),
        ("GET", "/etl/lineage/assets/3601/movement") => ("200 OK", movement()),
        ("GET", "/etl/lineage/assets/3601/versions") => ("200 OK", versions(offset(0))),
        ("GET", "/etl/consumption-metrics/jobs/3013/insights") => (
            "200 OK",
            json!({
            "schemaVersion": "1.0", "jobId": 3013, "provider": "spark",
            "period": {"from": "2026-11-01T00:00:00Z", "to": "2026-12-01T00:00:00Z"},
            "inputHash": "h1", "stale": false, "analysis": {},
            "insight": {"inputHash": "h1", "generatedAt": "2026-12-01T01:00:00Z",
                        "content": insight_content()}}),
        ),
        ("POST", "/etl/observability/jobs/3013/insights") => (
            "200 OK",
            json!({
            "schemaVersion": "1.0", "jobId": 3013, "inputHash": "h1", "cached": true,
            "insight": insight_content(), "generatedAt": "2026-12-01T01:00:00Z"}),
        ),
        ("GET", "/etl/consumption-metrics/exec-1") => (
            "200 OK",
            json!({
            "executionId": "exec-1", "status": "succeeded",
            "insight": {"model": {"name": "Claude"}, "generatedAt": "2026-11-08T11:00:00Z",
                        "stale": false, "content": insight_content()}}),
        ),
        ("GET", "/etl/consumption-metrics/exec-2") => {
            ("200 OK", json!({"executionId": "exec-2", "insight": null}))
        }
        ("POST", "/etl/observability/executions/exec-1/insights") => (
            "202 Accepted",
            json!({
            "schemaVersion": "1.0", "executionId": "exec-1", "inputHash": "h2", "status": "pending"}),
        ),
        ("POST", "/etl/observability/executions/exec-3/insights") => (
            "409 Conflict",
            json!({"message": "Telemetry for this run is not collected yet."}),
        ),
        ("POST", "/jupyter/runs") => (
            "201 Created",
            json!({
            "success": true, "runId": RUN_ID, "kind": "notebook-run", "projectId": 4,
            "notebookId": 17, "isNew": true}),
        ),
        ("GET", p) if p == format!("/jupyter/runs/4/17/{RUN_ID}") => {
            ("200 OK", notebook_run("Failed", true))
        }
        ("GET", p) if p == format!("/jupyter/runs/4/18/{RUN_ID}") => {
            ("200 OK", notebook_run("Succeeded", true))
        }
        ("POST", p) if p == format!("/jupyter/runs/4/17/{RUN_ID}/stop") => {
            ("200 OK", notebook_run("Stopping", false))
        }
        _ => ("404 Not Found", json!({"message": "no such route"})),
    }
}

/// Percent-decodes a query string, so tests read it as sent.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

type Log = Arc<Mutex<Vec<Recorded>>>;

fn stub() -> (String, Log) {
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
            let (status, body) = reply(&request);
            respond(&mut stream, status, "application/json", &body.to_string());
        }
    });
    (base, log)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-catalogruns-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(dir: &Path, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "catalogruns-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

/// Every request as `METHOD path?query`, the query decoded.
fn calls(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, decode(&r.target)))
        .collect()
}

fn body_of(log: &Log, method: &str, path: &str) -> Value {
    log.lock()
        .unwrap()
        .iter()
        .find(|r| r.method == method && r.target == path)
        .map(|r| r.body.clone())
        .unwrap_or_else(|| panic!("no {method} {path}"))
}

fn succeeded(out: &Output) -> String {
    assert!(out.status.success(), "{}", plain(&out.stderr));
    plain(&out.stdout) + &plain(&out.stderr)
}

fn failed(out: &Output) -> String {
    assert!(!out.status.success(), "{}", plain(&out.stdout));
    plain(&out.stderr)
}

fn json_of(out: &Output) -> Value {
    assert!(out.status.success(), "{}", plain(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", plain(&out.stdout)))
}

// ---------- gz resources ----------

#[test]
fn resources_send_every_filter_and_show_the_webs_columns() {
    let dir = temp_dir("resources");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "resources",
            "--search",
            "ord",
            "--kind",
            "job",
            "--kind",
            "lakehouse-database",
            "--status",
            "active",
            "--created-by",
            "ana",
            "--created-from",
            "2026-11-01",
            "--created-before",
            "2026-12-01T08:30",
            "--sort",
            "name",
            "--order",
            "asc",
            "--offset",
            "0",
            "--limit",
            "2",
        ],
    ));
    assert_eq!(
        calls(&log),
        ["GET /etl/catalog/resources?q=ord&kinds=job,lakehouse_database&status=active&createdBy=ana&createdFrom=2026-11-01T00:00:00Z&createdBefore=2026-12-01T08:30:00Z&sort=name&order=asc&limit=2&offset=0"]
    );
    for expected in [
        "nightly",
        "ETL Job",
        "Lakehouse database",
        "deleted",
        "1-2 of 3 · next page: --offset 2",
    ] {
        assert!(text.contains(expected), "{expected} in {text}");
    }
}

#[test]
fn resources_all_reads_every_page_and_creators_lists_who_made_them() {
    let dir = temp_dir("resources-all");
    let (base, log) = stub();
    let shown = json_of(&gz(&dir, &base, &["resources", "--all", "-o", "json"]));
    assert_eq!(shown["results"].as_array().unwrap().len(), 3);
    assert_eq!(
        calls(&log),
        [
            "GET /etl/catalog/resources?q=&status=all&sort=createdOn&order=desc&limit=100&offset=0",
            "GET /etl/catalog/resources?q=&status=all&sort=createdOn&order=desc&limit=100&offset=2",
        ]
    );
    let creators = succeeded(&gz(&dir, &base, &["resources", "--creators"]));
    assert!(
        creators.contains("(no creator)") && creators.contains("ana\nbo"),
        "{creators}"
    );
}

#[test]
fn resources_refusals_say_what_to_fix() {
    let dir = temp_dir("resources-bad");
    let (base, log) = stub();
    let err = failed(&gz(&dir, &base, &["resources", "--search", "bad"]));
    assert!(err.contains("createdFrom must include a timezone"), "{err}");
    let err = failed(&gz(
        &dir,
        &base,
        &["resources", "--created-from", "last week"],
    ));
    assert!(err.contains("--created-from takes a UTC date"), "{err}");
    let err = failed(&gz(&dir, &base, &["resources", "--limit", "500"]));
    assert!(err.contains("--limit is a page of 1 to 100"), "{err}");
    assert_eq!(calls(&log).len(), 1, "local checks send nothing");
}

// ---------- gz jobs lineage ----------

#[test]
fn lineage_movement_lists_each_hop_with_its_proof() {
    let dir = temp_dir("movement");
    let (base, log) = stub();
    let text = succeeded(&gz(&dir, &base, &["jobs", "lineage", "movement", "3601"]));
    assert_eq!(calls(&log), ["GET /etl/lineage/assets/3601/movement"]);
    assert!(text.contains("raw.orders"), "{text}");
    assert!(text.contains("job nightly_orders"), "{text}");
    assert!(text.contains("runtime"), "{text}");
    let shown = json_of(&gz(
        &dir,
        &base,
        &["jobs", "lineage", "movement", "3601", "-o", "json"],
    ));
    assert_eq!(shown, movement(), "json shows the provider's answer whole");
}

#[test]
fn lineage_versions_page_with_offset_or_read_them_all() {
    let dir = temp_dir("versions");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "jobs", "lineage", "versions", "3601", "--offset", "1", "--limit", "1",
        ],
    ));
    assert_eq!(
        calls(&log),
        ["GET /etl/lineage/assets/3601/versions?limit=1&offset=1"]
    );
    assert!(text.contains("job version 5, run 77"), "{text}");
    assert!(
        text.contains("2-2 of 3 versions · next page: --offset 2"),
        "{text}"
    );
    log.lock().unwrap().clear();
    let all = json_of(&gz(
        &dir,
        &base,
        &["jobs", "lineage", "versions", "3601", "--all", "-o", "json"],
    ));
    assert_eq!(
        all["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["versionNumber"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert_eq!(
        calls(&log),
        [
            "GET /etl/lineage/assets/3601/versions?limit=100&offset=0",
            "GET /etl/lineage/assets/3601/versions?limit=100&offset=1",
            "GET /etl/lineage/assets/3601/versions?limit=100&offset=2",
        ]
    );
}

// ---------- gz jobs insights / run-insight ----------

#[test]
fn job_insights_read_and_generate_over_the_named_period() {
    let dir = temp_dir("job-insights");
    let (base, log) = stub();
    let period = [
        "--from",
        "2026-11-01",
        "--to",
        "2026-12-01",
        "--provider",
        "spark",
    ];
    let text = succeeded(&gz(
        &dir,
        &base,
        &[&["jobs", "insights", "3013"][..], &period].concat(),
    ));
    assert_eq!(
        calls(&log),
        ["GET /etl/consumption-metrics/jobs/3013/insights?from=2026-11-01T00:00:00Z&to=2026-12-01T00:00:00Z&provider=spark"]
    );
    assert!(text.contains("Executors sit idle half the run."), "{text}");
    assert!(
        text.contains("Idle executors") && text.contains("Use 2 workers"),
        "{text}"
    );
    assert!(text.contains("One stage lacked metrics"), "{text}");
    log.lock().unwrap().clear();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[&["jobs", "insights", "3013", "--generate"][..], &period].concat(),
    ));
    assert_eq!(
        calls(&log),
        ["POST /etl/observability/jobs/3013/insights?from=2026-11-01T00:00:00Z&to=2026-12-01T00:00:00Z&provider=spark"]
    );
    assert!(
        text.contains("Insight ready (unchanged input; the saved one)"),
        "{text}"
    );
}

#[test]
fn run_insight_reads_the_runs_insight_or_says_how_to_make_one() {
    let dir = temp_dir("run-insight");
    let (base, log) = stub();
    let text = succeeded(&gz(&dir, &base, &["jobs", "run-insight", "exec-1"]));
    assert_eq!(calls(&log), ["GET /etl/consumption-metrics/exec-1"]);
    assert!(text.contains("By Claude"), "{text}");
    assert!(text.contains("Executors sit idle half the run."), "{text}");
    let text = succeeded(&gz(&dir, &base, &["jobs", "run-insight", "exec-2"]));
    assert!(
        text.contains("gz jobs run-insight exec-2 --generate"),
        "{text}"
    );
    let shown = json_of(&gz(
        &dir,
        &base,
        &["jobs", "run-insight", "exec-1", "-o", "json"],
    ));
    assert_eq!(
        shown["insight"]["content"]["summary"],
        "Executors sit idle half the run."
    );
}

#[test]
fn run_insight_generate_waits_for_the_pending_insight() {
    let dir = temp_dir("run-insight-generate");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["jobs", "run-insight", "exec-1", "--generate"],
    ));
    assert_eq!(
        calls(&log),
        [
            "POST /etl/observability/executions/exec-1/insights",
            "GET /etl/consumption-metrics/exec-1",
        ]
    );
    assert!(text.contains("Insight generation started"), "{text}");
    assert!(text.contains("Idle executors"), "{text}");
    let err = failed(&gz(
        &dir,
        &base,
        &["jobs", "run-insight", "exec-3", "--generate"],
    ));
    assert!(
        err.contains("Telemetry for this run is not collected yet."),
        "{err}"
    );
}

// ---------- gz notebooks run ----------

#[test]
fn notebooks_run_sends_every_option_and_waits_with_an_exit_code() {
    let dir = temp_dir("nb-run");
    let (base, log) = stub();
    let params = dir.join("params.json");
    std::fs::write(&params, r#"{"limit": 5, "flags": [1]}"#).unwrap();
    let params_arg = format!("@{}", params.display());
    let out = gz(
        &dir,
        &base,
        &[
            "notebooks",
            "run",
            "4",
            "17",
            "--compute",
            "1006",
            "--rte",
            "gz-rte-duckdb-sklearn:1.0.0",
            "--gpu",
            "1",
            "--connection",
            "pg",
            "--params",
            &params_arg,
            "--param",
            "region=north",
            "--param",
            "limit=100",
            "--run-timeout",
            "7200",
            "--name",
            "nightly",
            "--idempotency-key",
            "flow-42",
            "--wait",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "a failed run exits 2: {}",
        plain(&out.stderr)
    );
    assert_eq!(
        body_of(&log, "POST", "/jupyter/runs"),
        json!({"projectId": 4, "notebookId": 17, "computeId": 1006,
               "rteName": "gz-rte-duckdb-sklearn:1.0.0", "gpuSize": 1, "timeoutSeconds": 7200,
               "connectionNames": ["pg"],
               "parameters": {"limit": 100, "flags": [1], "region": "north"},
               "runName": "nightly", "idempotencyKey": "flow-42"})
    );
    assert_eq!(
        calls(&log),
        [
            "POST /jupyter/runs".to_string(),
            format!("GET /jupyter/runs/4/17/{RUN_ID}")
        ]
    );
    let text = plain(&out.stdout) + &plain(&out.stderr);
    assert!(text.contains("Cell 4 raised KeyError"), "{text}");
    assert!(text.contains("9 of 9 cells"), "{text}");
}

#[test]
fn notebooks_run_without_wait_prints_how_to_follow() {
    let dir = temp_dir("nb-run-nowait");
    let (base, _log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "notebooks",
            "run",
            "4",
            "17",
            "--compute",
            "1006",
            "--rte",
            "gz-rte-duckdb:1",
        ],
    ));
    assert!(
        text.contains(&format!("notebook run {RUN_ID} started")),
        "{text}"
    );
    assert!(
        text.contains(&format!("gz notebooks run-status 4 17 {RUN_ID}")),
        "{text}"
    );
    let err = failed(&gz(
        &dir,
        &base,
        &[
            "notebooks",
            "run",
            "4",
            "17",
            "--compute",
            "1",
            "--rte",
            "x",
            "--param",
            "class=1",
        ],
    ));
    assert!(err.contains("Python variable names"), "{err}");
}

#[test]
fn notebooks_run_status_and_stop() {
    let dir = temp_dir("nb-status");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["notebooks", "run-status", "4", "18", RUN_ID, "--wait"],
    ));
    assert!(text.contains("Succeeded · 9 of 9 cells"), "{text}");
    assert!(text.contains("runs/0123/out.ipynb"), "{text}");
    let shown = json_of(&gz(
        &dir,
        &base,
        &["notebooks", "run-status", "4", "17", RUN_ID, "-o", "json"],
    ));
    assert_eq!(shown["status"], "Failed");
    let err = failed(&gz(
        &dir,
        &base,
        &["notebooks", "run-stop", "4", "17", RUN_ID],
    ));
    assert!(err.contains("--yes"), "stopping asks first: {err}");
    log.lock().unwrap().clear();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["notebooks", "run-stop", "4", "17", RUN_ID, "--yes"],
    ));
    assert_eq!(
        calls(&log),
        [format!("POST /jupyter/runs/4/17/{RUN_ID}/stop")]
    );
    assert!(text.contains("Stopping"), "{text}");
    let err = failed(&gz(
        &dir,
        &base,
        &["notebooks", "run-status", "4", "17", "not-a-run"],
    ));
    assert!(err.contains("32-character runId"), "{err}");
}
