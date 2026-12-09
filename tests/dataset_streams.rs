//! `gz datasets streams` against stub ETL, dataset and data providers: the
//! exact request each command sends and what it prints. Answers follow the
//! web's contract fixtures (datasetStreamRoutesContract.json,
//! streamContract.json).

mod common;

use common::{plain, read_request, respond, Recorded};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const KEY: &str = "41:426fe9ae9fce2c1fc59d409fc30ba3e962a2f36663aadcdd7156d8f8edf2c2af";

fn listing() -> Value {
    json!({"success": true, "streams": [
        {"datasetId": 41, "datasetName": "orders", "streamKey": KEY, "kind": "shared",
         "status": "running", "health": "lagging", "startedBy": "alice",
         "startedAt": "2026-11-18T18:44:42.438Z", "alwaysOn": true, "streamJobId": 3,
         "stats": {"recordsPerSecond": 10.0, "totalRecords": 4200}},
        {"datasetId": 9, "datasetName": "events", "streamKey": "9", "kind": "shared",
         "status": "running", "health": null, "alwaysOn": false, "stats": null}]})
}

fn job() -> Value {
    json!({"streamJobId": 3, "datasetId": 41, "datasetName": "orders", "enabled": true,
           "state": "running", "owner": "alice", "computeId": 3,
           "rteName": "gz-rte-duckdb:1.0.0", "restartEnabled": true,
           "sink": {"connection": "lake", "database": "sales", "table": "orders_live",
                    "mode": "append", "commitSeconds": 60, "addColumns": true,
                    "partitionHint": null},
           "currentJobIdentifier": "41f09d410c0843ff9d74342fd795f33b",
           "restarts24h": 1, "openAlerts": 0, "codeCurrent": true, "health": null})
}

fn alerts() -> Value {
    json!({"success": true,
           "rules": [{"ruleId": 14, "kind": "lag", "enabled": true, "thresholdSeconds": 30,
                      "thresholdRecords": null, "forMinutes": 2, "openIncidentState": "open"}],
           "recipients": ["ops@tenant.example"], "sender": "stream-alerts@tenant.example",
           "defaults": {"rules": [
               {"kind": "failed", "enabled": true, "thresholdSeconds": null, "thresholdRecords": null, "forMinutes": null},
               {"kind": "no_records", "enabled": false, "thresholdSeconds": null, "thresholdRecords": null, "forMinutes": 10}],
               "recipients": ["alice@tenant.example"]},
           "mayChange": true})
}

fn reply(request: &Recorded) -> (&'static str, Value) {
    let body = &request.body;
    match (request.method.as_str(), request.target.as_str()) {
        ("GET", "/dataset/41") => (
            "200 OK",
            json!({
            "Id": 41, "Name": "orders", "ConnectionNames": ["events"],
            "DataSourceQuery": "select 1",
            "TransformationQuery": "select * from t where region in {{Region.value}}",
            "Config": {"rteName": "gz-rte-duckdb-sklearn:1.0.0", "computeId": 1000,
                       "minimumWorkers": 2, "streaming": true}}),
        ),
        ("POST", "/etl/dataset-stream/list") => ("200 OK", listing()),
        ("POST", "/etl/dataset-stream/start") if body["joinOnly"] == json!(true) => (
            "200 OK",
            json!({
            "success": true, "streaming": false, "joined": false, "streamKey": KEY, "kind": "shared"}),
        ),
        ("POST", "/etl/dataset-stream/start") => (
            "200 OK",
            json!({
            "success": true, "streaming": true, "joined": false, "sessionId": "s-1",
            "streamKey": KEY, "kind": "shared", "seq": 1}),
        ),
        ("POST", "/etl/dataset-stream/stop") => {
            ("200 OK", json!({"success": true, "stopped": [KEY]}))
        }
        ("POST", "/getdata/streamFrames") => (
            "200 OK",
            json!({"success": true, "streams": [
            {"streamKey": KEY, "datasetId": 41, "state": "frame", "frame": {
                "seq": 4, "asOf": "2026-11-01T10:00:00.000Z", "status": "live", "message": null,
                "sessionId": "s-1", "rows": [{"region": "EU", "orders": 8}],
                "schema": [{"name": "region", "type": "string"}, {"name": "orders", "type": "long"}],
                "truncated": false}}]}),
        ),
        ("POST", "/etl/dataset-stream/job/get") => (
            "200 OK",
            json!({"success": true, "job": job(), "mayChange": true}),
        ),
        ("POST", "/etl/dataset-stream/runs") => (
            "200 OK",
            json!({"success": true, "runs": [
            {"jobIdentifier": "41f09d410c0843ff9d74342fd795f33b", "status": "stopped",
             "startedBy": "alice", "startedAt": "2026-11-18T18:44:42.438Z",
             "endedAt": "2026-11-18T19:44:42.438Z", "endReason": "Restarted by alice",
             "stats": {"totalRecords": 4200}}],
            "next": {"startedAt": "2026-11-18T09:59:58.123456Z", "jobIdentifier": "history-2"}}),
        ),
        ("POST", "/etl/dataset-stream/run") => (
            "200 OK",
            json!({"success": true,
            "jobIdentifier": body["jobIdentifier"], "status": "running"}),
        ),
        ("POST", "/etl/dataset-stream/job/save") => (
            "200 OK",
            json!({"success": true,
            "job": job(), "check": {"refusal": "The connection's user svc-lake lacks Update on sales.orders_live."},
            "mayChange": true}),
        ),
        (
            "POST",
            "/etl/dataset-stream/job/restart"
            | "/etl/dataset-stream/job/turn-off"
            | "/etl/dataset-stream/job/take-over"
            | "/etl/dataset-stream/job/reset-checkpoint",
        ) => (
            "200 OK",
            json!({"success": true, "job": job(), "mayChange": true}),
        ),
        ("POST", "/etl/dataset-stream/sink/check") => (
            "200 OK",
            json!({"success": true,
            "external": false, "tableExists": true, "fineGrainedPolicies": false,
            "writer": "svc-lake", "actions": {"Insert": true}, "allowedModes": ["append"],
            "refusal": null}),
        ),
        ("POST", "/etl/dataset-stream/alerts/get" | "/etl/dataset-stream/alerts/save") => {
            ("200 OK", alerts())
        }
        ("POST", "/etl/dataset-stream/alerts/test") => {
            ("200 OK", json!({"success": true, "queued": true}))
        }
        ("POST", "/etl/dataset-stream/alerts/senders") => (
            "200 OK",
            json!({"success": true,
            "senders": [{"email": "stream-alerts@tenant.example", "verified": true}],
            "domains": ["tenant.example"], "listAvailable": true}),
        ),
        _ => (
            "404 Not Found",
            json!({"success": false, "message": "no such route"}),
        ),
    }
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
    let dir = std::env::temp_dir().join(format!("gz-streams-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(dir: &Path, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "streams-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

fn calls(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect()
}

/// The bodies sent, in order, as `(path, body)`.
fn bodies(log: &Log) -> Vec<(String, Value)> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| (r.target.clone(), r.body.clone()))
        .collect()
}

fn succeeded(out: &Output) -> String {
    assert!(out.status.success(), "{}", plain(&out.stderr));
    plain(&out.stdout) + &plain(&out.stderr)
}

fn failed(out: &Output) -> String {
    assert!(!out.status.success(), "{}", plain(&out.stdout));
    plain(&out.stderr)
}

fn streams(dir: &Path, base: &str, args: &[&str]) -> Output {
    gz(dir, base, &[&["datasets", "streams"][..], args].concat())
}

#[test]
fn list_shows_health_first_and_filters_by_dataset() {
    let dir = temp_dir("list");
    let (base, log) = stub();
    let text = succeeded(&streams(&dir, &base, &["list", "--dataset", "41"]));
    assert_eq!(
        bodies(&log),
        [("/etl/dataset-stream/list".to_string(), json!({}))]
    );
    assert!(
        text.contains("orders (41)") && text.contains("lagging"),
        "{text}"
    );
    assert!(!text.contains("events"), "{text}");
    let out = streams(&dir, &base, &["list", "-o", "json"]);
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(shown.as_array().unwrap().len(), 2);
}

#[test]
fn start_renders_filters_into_the_saved_code() {
    let dir = temp_dir("start");
    let (base, log) = stub();
    let text = succeeded(&streams(
        &dir,
        &base,
        &["start", "41", "--filter", "Region.value=('EU')"],
    ));
    assert_eq!(
        bodies(&log),
        [
            ("/dataset/41".to_string(), Value::Null),
            (
                "/etl/dataset-stream/start".to_string(),
                json!({"ConnectionNames": ["events"], "computeId": 1000,
                       "rteName": "gz-rte-duckdb-sklearn:1.0.0", "datasetName": "orders",
                       "datasetId": 41, "query": "select * from t where region in ('EU')",
                       "minimumWorkers": 2, "gpuSize": 0, "modelName": [], "importModel": false,
                       "mode": "shared", "joinOnly": false})
            ),
        ]
    );
    assert!(
        text.contains(&format!("started shared stream {KEY}")),
        "{text}"
    );
    assert!(
        text.contains(&format!("gz datasets streams watch 41 --stream {KEY}")),
        "{text}"
    );
}

#[test]
fn start_refuses_missing_filter_values_and_join_only_with_nothing_running() {
    let dir = temp_dir("start-bad");
    let (base, log) = stub();
    let err = failed(&streams(&dir, &base, &["start", "41"]));
    assert!(err.contains("--filter Region.value=VALUE"), "{err}");
    assert_eq!(calls(&log), ["GET /dataset/41"], "nothing starts");
    let err = failed(&streams(
        &dir,
        &base,
        &["start", "41", "--filter", "Region.value=x", "--join-only"],
    ));
    assert!(err.contains("leaving out --join-only"), "{err}");
}

#[test]
fn watch_once_prints_the_latest_frame_of_the_only_running_stream() {
    let dir = temp_dir("watch");
    let (base, log) = stub();
    let text = succeeded(&streams(&dir, &base, &["watch", "41", "--once"]));
    assert_eq!(
        calls(&log),
        [
            "POST /etl/dataset-stream/list",
            "POST /getdata/streamFrames"
        ]
    );
    assert!(
        text.contains("frame 4 · live · as of 2026-11-01T10:00:00.000Z · 1 rows"),
        "{text}"
    );
    assert!(text.contains("EU") && text.contains('8'), "{text}");
}

#[test]
fn stop_asks_first_and_names_one_stream_or_all() {
    let dir = temp_dir("stop");
    let (base, log) = stub();
    let err = failed(&streams(&dir, &base, &["stop", "41"]));
    assert!(err.contains("--yes"), "{err}");
    assert!(calls(&log).is_empty());
    let text = succeeded(&streams(
        &dir,
        &base,
        &["stop", "41", "--stream", KEY, "--yes"],
    ));
    assert_eq!(
        bodies(&log),
        [(
            "/etl/dataset-stream/stop".to_string(),
            json!({"datasetId": 41, "streamKey": KEY})
        )]
    );
    assert!(text.contains("stopped 1 stream"), "{text}");
}

#[test]
fn runs_of_the_always_on_stream_go_by_its_job_and_page_with_before() {
    let dir = temp_dir("runs");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "datasets",
            "streams",
            "runs",
            "41",
            "--always-on",
            "--limit",
            "20",
            "--before",
            "2026-11-18T10:00:00Z/history-1",
        ],
    ));
    assert_eq!(
        bodies(&log),
        [
            (
                "/etl/dataset-stream/job/get".to_string(),
                json!({"datasetId": 41})
            ),
            (
                "/etl/dataset-stream/runs".to_string(),
                json!({"datasetId": 41, "streamJobId": 3, "limit": 20,
                "before": {"startedAt": "2026-11-18T10:00:00Z", "jobIdentifier": "history-1"}})
            ),
        ]
    );
    assert!(text.contains("Restarted by alice"), "{text}");
    assert!(
        text.contains("next page: --before 2026-11-18T09:59:58.123456Z/history-2"),
        "{text}"
    );
    log.lock().unwrap().clear();
    succeeded(&streams(
        &dir,
        &base,
        &[
            "run",
            "41",
            "41f09d410c0843ff9d74342fd795f33b",
            "--stream",
            KEY,
        ],
    ));
    assert_eq!(
        bodies(&log),
        [(
            "/etl/dataset-stream/run".to_string(),
            json!({"datasetId": 41, "jobIdentifier": "41f09d410c0843ff9d74342fd795f33b", "streamKey": KEY})
        )]
    );
}

#[test]
fn job_set_merges_over_the_saved_job_and_warns_of_a_refused_table() {
    let dir = temp_dir("job-set");
    let (base, log) = stub();
    let text = succeeded(&streams(
        &dir,
        &base,
        &[
            "job",
            "set",
            "41",
            "--sink-mode",
            "upsert",
            "--partition-hint",
            "event_date >= '2026-11-20'",
            "--auto-restart",
            "off",
            "--restart-now",
        ],
    ));
    let sent = bodies(&log);
    assert_eq!(
        sent[0],
        (
            "/etl/dataset-stream/job/get".to_string(),
            json!({"datasetId": 41})
        )
    );
    assert_eq!(
        sent[1],
        (
            "/etl/dataset-stream/job/save".to_string(),
            json!({"datasetId": 41, "enabled": true, "restartEnabled": false, "computeId": 3,
                   "rteName": "gz-rte-duckdb:1.0.0",
                   "sink": {"connection": "lake", "database": "sales", "table": "orders_live",
                            "mode": "upsert", "commitSeconds": 60, "addColumns": true,
                            "partitionHint": "event_date >= '2026-11-20'"},
                   "restart": true})
        )
    );
    assert!(text.contains("sales.orders_live via lake"), "{text}");
    assert!(text.contains("lacks Update on sales.orders_live"), "{text}");
}

#[test]
fn job_actions_confirm_then_post_the_dataset() {
    let dir = temp_dir("job-actions");
    let (base, log) = stub();
    for action in ["restart", "turn-off", "take-over", "reset-checkpoint"] {
        let err = failed(&streams(&dir, &base, &["job", action, "41"]));
        assert!(err.contains("--yes"), "{action}: {err}");
        succeeded(&streams(&dir, &base, &["job", action, "41", "--yes"]));
    }
    assert_eq!(
        calls(&log),
        [
            "POST /etl/dataset-stream/job/restart",
            "POST /etl/dataset-stream/job/turn-off",
            "POST /etl/dataset-stream/job/take-over",
            "POST /etl/dataset-stream/job/reset-checkpoint",
        ]
    );
    assert!(bodies(&log)
        .iter()
        .all(|(_, body)| body == &json!({"datasetId": 41})));
    log.lock().unwrap().clear();
    let text = succeeded(&streams(&dir, &base, &["job", "get", "41"]));
    assert!(
        text.contains("alice") && text.contains("41f09d410c0843ff9d74342fd795f33b"),
        "{text}"
    );
}

#[test]
fn sink_check_sends_the_target_and_mode() {
    let dir = temp_dir("sink-check");
    let (base, log) = stub();
    let text = succeeded(&streams(
        &dir,
        &base,
        &[
            "sink-check",
            "41",
            "--connection",
            "lake",
            "--database",
            "sales",
            "--table",
            "orders_live",
            "--mode",
            "replace",
            "--add-columns",
            "off",
        ],
    ));
    assert_eq!(
        bodies(&log),
        [(
            "/etl/dataset-stream/sink/check".to_string(),
            json!({"datasetId": 41, "connection": "lake", "database": "sales", "table": "orders_live",
                 "mode": "replace", "addColumns": false})
        )]
    );
    assert!(text.contains("may write this table"), "{text}");
}

#[test]
fn alerts_set_changes_only_the_named_rules_and_keeps_recipients() {
    let dir = temp_dir("alerts");
    let (base, log) = stub();
    let text = succeeded(&streams(
        &dir,
        &base,
        &["alerts", "get", "41", "--stream", KEY],
    ));
    assert_eq!(
        bodies(&log),
        [(
            "/etl/dataset-stream/alerts/get".to_string(),
            json!({"datasetId": 41, "streamKey": KEY})
        )]
    );
    assert!(
        text.contains("ops@tenant.example") && text.contains("no_records"),
        "{text}"
    );
    log.lock().unwrap().clear();
    succeeded(&streams(
        &dir,
        &base,
        &[
            "alerts",
            "set",
            "41",
            "--rule",
            "lag=on,records=500",
            "--rule",
            "no_records=on",
        ],
    ));
    assert_eq!(
        bodies(&log)[1],
        (
            "/etl/dataset-stream/alerts/save".to_string(),
            json!({"datasetId": 41,
                   "rules": [{"kind": "lag", "enabled": true, "thresholdSeconds": 30,
                              "thresholdRecords": 500, "forMinutes": 2},
                             {"kind": "no_records", "enabled": true, "forMinutes": 10}],
                   "recipients": ["ops@tenant.example"],
                   "sender": "stream-alerts@tenant.example"})
        )
    );
    log.lock().unwrap().clear();
    let text = succeeded(&streams(
        &dir,
        &base,
        &["alerts", "test", "41", "--recipient", "me@tenant.example"],
    ));
    assert_eq!(
        bodies(&log)[1],
        (
            "/etl/dataset-stream/alerts/test".to_string(),
            json!({"datasetId": 41, "recipients": ["me@tenant.example"], "sender": "stream-alerts@tenant.example"})
        )
    );
    assert!(
        text.contains("test alert queued to me@tenant.example"),
        "{text}"
    );
    let text = succeeded(&streams(&dir, &base, &["alerts", "senders", "41"]));
    assert!(text.contains("stream-alerts@tenant.example"), "{text}");
    let err = failed(&streams(
        &dir,
        &base,
        &["alerts", "set", "41", "--rule", "failed=on,minutes=3"],
    ));
    assert!(err.contains("takes no minutes"), "{err}");
}
