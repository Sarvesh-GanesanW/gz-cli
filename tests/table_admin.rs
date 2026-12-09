//! `gz table layout/partition/sort-order`, `branch`, `tag`, `dropped`,
//! `restore` and `maintenance` against a stub lakehouse provider: the
//! request each sends, and what it prints.

mod common;

use common::{plain, read_request, respond, Recorded};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const TABLE: &str = "/lakehouse/tables/Lineage/sales/orders";

fn snapshot(id: u64, parent: Option<u64>, day: u32) -> Value {
    json!({
        "snapshotId": id.to_string(),
        "parentSnapshotId": parent.map(|p| p.to_string()),
        "committedAt": format!("2026-09-{day:02}T09:00:00+00:00"),
        "operation": "append",
        "summary": {"added-records": "10", "total-records": "10"},
    })
}

fn versions() -> Value {
    json!({
        "currentSnapshotId": "104",
        "snapshots": [snapshot(104, Some(103), 4), snapshot(103, None, 3)],
        "branches": [{"name": "main", "snapshotId": "104"}],
        "tags": [],
    })
}

fn layout() -> Value {
    json!({
        "partitionSpec": [{"name": "order_date_day", "column": "order_date", "transform": "day"}],
        "sortOrder": [{"column": "region", "transform": "identity", "direction": "desc", "nullOrder": "nulls-last"}],
    })
}

fn ok(response: Value) -> (&'static str, Value) {
    ("200 OK", json!({"status": 200, "response": response}))
}

fn refused(status: &'static str, code: u16, message: &str) -> (&'static str, Value) {
    (
        status,
        json!({"status": code, "response": {"message": message}}),
    )
}

fn reply(request: &Recorded) -> (&'static str, Value) {
    let path = request.target.split('?').next().unwrap_or_default();
    let table_route = path.strip_prefix(TABLE).unwrap_or_default();
    match (request.method.as_str(), path, table_route) {
        ("GET", "/lakehouse/warehouse", _) => ok(json!([{"id": 1114, "name": "Lineage"}])),
        ("GET", "/rte/compute", _) => (
            "200 OK",
            json!([{"Id": 1000, "Name": "mini", "Description": "Mini"},
                   {"Id": 1001, "Name": "small", "Description": "Small"}]),
        ),
        ("GET", _, "/versions") => ok(versions()),
        ("GET", _, "/layout") | ("PUT", _, "/partitioning") | ("PUT", _, "/sort-order") => {
            ok(layout())
        }
        ("PUT", _, "/branches/backfill") => (
            "201 CREATED",
            json!({"status": 201, "response": {
            "name": "backfill", "snapshotId": request.body["snapshotId"].as_str().unwrap_or("104")}}),
        ),
        ("PUT", _, "/tags/month-end") => (
            "201 CREATED",
            json!({"status": 201, "response": {
            "name": "month-end", "snapshotId": request.body["snapshotId"].as_str().unwrap_or("104")}}),
        ),
        ("DELETE", _, "/branches/backfill") => ok(json!({"name": "backfill", "deleted": true})),
        ("DELETE", _, "/tags/month-end") => ok(json!({"name": "month-end", "deleted": true})),
        ("PUT", _, "/write-branches/nightly_fix") => (
            "201 CREATED",
            json!({"status": 201, "response": {
            "name": "nightly_fix", "snapshotId": "104", "writable": true}}),
        ),
        ("POST", _, "/write-branches/nightly_fix/publish") => ok(json!({
            "name": "nightly_fix", "published": true, "previousSnapshotId": "104",
            "currentSnapshotId": "106", "snapshots": [
                {"snapshotId": "106", "operation": "append"}, {"snapshotId": "105", "operation": "append"}]})),
        ("POST", _, "/write-branches/stale/publish") => refused(
            "409 Conflict",
            409,
            "main has commits the branch does not; publishing would drop them",
        ),
        ("GET", "/lakehouse/dropped-tables/Lineage", _) => ok(json!({"droppedTables": [
            {"dropId": 42, "databaseName": "sales", "tableName": "orders", "droppedBy": "ana",
             "droppedAt": "2026-11-08T10:00:00+00:00", "metadataLocation": "s3://b/m.json"},
            {"dropId": 7, "databaseName": "sales", "tableName": "orders", "droppedBy": "bo",
             "droppedAt": "2026-10-01T10:00:00+00:00", "metadataLocation": "s3://b/n.json"},
        ]})),
        ("POST", "/lakehouse/dropped-tables/Lineage/42/restore", _) => ok(json!({
            "databaseName": "sales", "tableName": "orders", "restored": true,
            "note": "Access rules, row filters, masks and classification were removed by the drop. Set them again."})),
        ("POST", "/lakehouse/dropped-tables/Lineage/7/restore", _) => refused(
            "409 Conflict",
            409,
            "A table named sales.orders exists now. Rename or drop it, then restore again.",
        ),
        ("GET", "/lakehouse/maintenance/Lineage/schedules", _) => ok(json!({"schedules": [
            {"databaseName": "sales", "tableName": "orders", "expireSnapshots": true,
             "compaction": true, "strategy": "sort", "sortOrder": "order_date DESC",
             "computeId": 1001, "lastExpireAt": "2026-11-08T01:00:00+00:00",
             "lastExpireStatus": "ok", "lastCompactionAt": null, "lastCompactionStatus": null,
             "lastError": null, "updatedBy": "ana", "updatedAt": "2026-11-07T10:00:00+00:00"}]})),
        ("PUT", "/lakehouse/maintenance/Lineage/tables/sales/orders", _) => ok(json!({
            "schedule": {"databaseName": "sales", "tableName": "orders",
                         "expireSnapshots": request.body["expireSnapshots"],
                         "compaction": request.body["compaction"],
                         "strategy": request.body["strategy"],
                         "sortOrder": request.body["sortOrder"]},
            "cronJob": {"cronJobName": "lakehouse-maintain-lineage", "namespace": "acme",
                        "schedule": request.body["cronExpression"].as_str().unwrap_or("0 1 * * *"),
                        "action": "created"}})),
        ("DELETE", "/lakehouse/maintenance/Lineage/tables/sales/orders", _) => {
            ok(json!({"deleted": true, "cronJobDeleted": true}))
        }
        ("POST", "/lakehouse/maintenance/Lineage/run", _) => ok(json!({
        "warehouseName": "Lineage", "results": [
            {"tableName": "sales.orders", "task": "expire", "status": "ok", "snapshotsExpired": 3},
            {"tableName": "sales.orders", "task": "compaction", "status": "started", "sessionId": "s9"},
        ]})),
        _ => ("404 Not Found", json!({})),
    }
}

fn stub() -> (String, Arc<Mutex<Vec<Recorded>>>) {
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
    let dir = std::env::temp_dir().join(format!("gz-tableadmin-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gz(dir: &Path, base: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gz"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "tableadmin-test")
        .env("GZ_HOST", base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

/// The requests other than the warehouse lookup, as `METHOD path`.
fn calls(log: &Arc<Mutex<Vec<Recorded>>>) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .filter(|call| call != "GET /lakehouse/warehouse")
        .collect()
}

fn body_of(log: &Arc<Mutex<Vec<Recorded>>>, method: &str, path: &str) -> Value {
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

#[test]
fn layout_shows_partition_fields_and_sort_order() {
    let dir = temp_dir("layout");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["table", "layout", "Lineage.sales.orders"],
    ));
    assert!(
        text.contains("Layout of Lineage.sales.orders\n  Partitioned by\n    order_date_day  day of order_date\n  Sorted by\n    1. region desc, nulls last"),
        "{text}"
    );
    assert_eq!(calls(&log), [format!("GET {TABLE}/layout")]);

    let json_out = gz(
        &dir,
        &base,
        &[
            "table",
            "layout",
            "sales.orders",
            "--warehouse",
            "Lineage",
            "-o",
            "json",
        ],
    );
    let shown: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(shown["response"], layout());
}

#[test]
fn partition_changes_ask_before_removing_and_send_both_lists() {
    let dir = temp_dir("partition");
    let (base, log) = stub();
    let args = [
        "table",
        "partition",
        "Lineage.sales.orders",
        "--add",
        "order_date:day",
        "--add",
        "customer_id:bucket[16]:customer_bucket",
        "--remove",
        "order_date_month",
    ];
    let stderr = failed(&gz(&dir, &base, &args));
    assert!(stderr.contains("pass --yes"), "{stderr}");
    assert!(
        calls(&log).is_empty(),
        "nothing is changed before the answer"
    );

    let text = succeeded(&gz(&dir, &base, &[&args[..], &["--yes"]].concat()));
    assert!(
        text.contains("Partitioning of Lineage.sales.orders changed"),
        "{text}"
    );
    assert!(text.contains("order_date_day  day of order_date"), "{text}");
    assert_eq!(
        body_of(&log, "PUT", &format!("{TABLE}/partitioning")),
        json!({"add": [
            {"column": "order_date", "transform": "day"},
            {"column": "customer_id", "transform": "bucket[16]", "name": "customer_bucket"},
        ], "remove": ["order_date_month"]})
    );
}

#[test]
fn an_unknown_transform_is_refused_before_any_request() {
    let dir = temp_dir("partition-bad");
    let (base, log) = stub();
    let stderr = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "partition",
            "Lineage.sales.orders",
            "--add",
            "id:bucket",
        ],
    ));
    assert!(
        stderr.contains("unknown transform 'bucket': use identity, year, month, day, hour, bucket[N] or truncate[N]"),
        "{stderr}"
    );
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn sort_order_sends_each_field_with_the_providers_defaults() {
    let dir = temp_dir("sort");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "sort-order",
            "Lineage.sales.orders",
            "--by",
            "order_date:desc",
            "--by",
            "created_at:nulls-last:day",
        ],
    ));
    assert!(
        text.contains("Lineage.sales.orders has a new sort order"),
        "{text}"
    );
    assert_eq!(
        body_of(&log, "PUT", &format!("{TABLE}/sort-order")),
        json!({"fields": [
            {"column": "order_date", "direction": "desc", "nullOrder": "last"},
            {"column": "created_at", "direction": "asc", "nullOrder": "last", "transform": "day"},
        ]})
    );

    let (base, log) = stub();
    succeeded(&gz(
        &dir,
        &base,
        &["table", "sort-order", "Lineage.sales.orders", "--none"],
    ));
    assert_eq!(
        body_of(&log, "PUT", &format!("{TABLE}/sort-order")),
        json!({"fields": []})
    );
    let both = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "sort-order",
            "Lineage.sales.orders",
            "--none",
            "--by",
            "a",
        ],
    ));
    assert!(both.contains("cannot be used with"), "{both}");
}

#[test]
fn branches_start_where_at_says_and_tags_default_to_the_current_snapshot() {
    let dir = temp_dir("refs");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "create",
            "Lineage.sales.orders",
            "backfill",
            "--at",
            "previous",
        ],
    ));
    assert!(
        text.contains("Branch backfill of Lineage.sales.orders points at snapshot 103"),
        "{text}"
    );
    assert_eq!(
        body_of(&log, "PUT", &format!("{TABLE}/branches/backfill")),
        json!({"snapshotId": "103"})
    );

    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "tag",
            "create",
            "Lineage.sales.orders",
            "month-end",
        ],
    ));
    assert!(
        text.contains("Tag month-end of Lineage.sales.orders points at snapshot 104"),
        "{text}"
    );
    assert_eq!(
        body_of(&log, "PUT", &format!("{TABLE}/tags/month-end")),
        json!({})
    );
}

#[test]
fn removing_a_branch_or_tag_asks_first_and_never_removes_main() {
    let dir = temp_dir("refs-remove");
    let (base, log) = stub();
    let stderr = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "tag",
            "remove",
            "Lineage.sales.orders",
            "month-end",
        ],
    ));
    assert!(
        stderr.contains("Its snapshot can expire") && stderr.contains("pass --yes"),
        "{stderr}"
    );
    let stderr = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "remove",
            "Lineage.sales.orders",
            "main",
            "--yes",
        ],
    ));
    assert!(stderr.contains("main can't be removed"), "{stderr}");
    assert!(calls(&log).is_empty());

    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "remove",
            "Lineage.sales.orders",
            "backfill",
            "--yes",
        ],
    ));
    assert!(
        text.contains("Branch backfill of Lineage.sales.orders removed"),
        "{text}"
    );
    succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "tag",
            "remove",
            "Lineage.sales.orders",
            "month-end",
            "-y",
        ],
    ));
    assert_eq!(
        calls(&log),
        [
            format!("DELETE {TABLE}/branches/backfill"),
            format!("DELETE {TABLE}/tags/month-end"),
        ]
    );
}

#[test]
fn a_write_branch_is_made_and_published() {
    let dir = temp_dir("write-branch");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "create",
            "Lineage.sales.orders",
            "nightly_fix",
            "--write",
        ],
    ));
    assert!(
        text.contains("Write branch nightly_fix of Lineage.sales.orders starts at snapshot 104"),
        "{text}"
    );
    let bad = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "create",
            "Lineage.sales.orders",
            "has space",
            "--write",
        ],
    ));
    assert!(
        bad.contains("a write branch name must be 1 to 64 letters"),
        "{bad}"
    );

    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "publish",
            "Lineage.sales.orders",
            "nightly_fix",
            "--yes",
        ],
    ));
    assert!(
        text.contains("Lineage.sales.orders: main moved from 104 to 106 (2 commit(s)); branch nightly_fix removed"),
        "{text}"
    );
    assert_eq!(
        calls(&log),
        [
            format!("PUT {TABLE}/write-branches/nightly_fix"),
            format!("POST {TABLE}/write-branches/nightly_fix/publish"),
        ]
    );

    let stderr = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "branch",
            "publish",
            "Lineage.sales.orders",
            "stale",
            "--yes",
        ],
    ));
    assert!(
        stderr.contains("stale was not published to Lineage.sales.orders"),
        "{stderr}"
    );
    assert!(
        stderr.contains("main has commits the branch does not"),
        "{stderr}"
    );
}

#[test]
fn dropped_tables_list_and_a_name_restores_its_newest_drop() {
    let dir = temp_dir("dropped");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["table", "dropped", "--warehouse", "Lineage"],
    ));
    for part in ["42", "7", "ana", "orders"] {
        assert!(text.contains(part), "missing {part} in {text}");
    }
    assert!(
        !text.contains("s3://"),
        "the metadata file is not a column: {text}"
    );
    let json_out = gz(
        &dir,
        &base,
        &["table", "dropped", "--warehouse", "Lineage", "-o", "json"],
    );
    let shown: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(
        shown["response"]["droppedTables"][0]["metadataLocation"], "s3://b/m.json",
        "-o json shows every field"
    );

    let text = succeeded(&gz(
        &dir,
        &base,
        &["table", "restore", "sales.orders", "--warehouse", "Lineage"],
    ));
    assert!(text.contains("Restored sales.orders in Lineage"), "{text}");
    assert!(text.contains("Set them again"), "{text}");
    assert_eq!(
        calls(&log),
        [
            "GET /lakehouse/dropped-tables/Lineage",
            "GET /lakehouse/dropped-tables/Lineage",
            "GET /lakehouse/dropped-tables/Lineage",
            "POST /lakehouse/dropped-tables/Lineage/42/restore",
        ]
    );

    let stderr = failed(&gz(
        &dir,
        &base,
        &["table", "restore", "7", "--warehouse", "Lineage"],
    ));
    assert!(stderr.contains("drop 7 was not restored"), "{stderr}");
    assert!(
        stderr.contains("Rename or drop it, then restore again"),
        "{stderr}"
    );
    let stderr = failed(&gz(
        &dir,
        &base,
        &[
            "table",
            "restore",
            "sales.returns",
            "--warehouse",
            "Lineage",
        ],
    ));
    assert!(
        stderr.contains("has no dropped table sales.returns"),
        "{stderr}"
    );
}

#[test]
fn maintenance_lists_sets_removes_and_runs() {
    let dir = temp_dir("maintenance");
    let (base, log) = stub();
    let text = succeeded(&gz(
        &dir,
        &base,
        &["table", "maintenance", "list", "--warehouse", "Lineage"],
    ));
    assert!(
        text.contains("order_date DESC") && text.contains("1001"),
        "{text}"
    );

    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "maintenance",
            "set",
            "Lineage.sales.orders",
            "--expire-snapshots",
            "--compaction",
            "--strategy",
            "sort",
            "--sort-order",
            "order_date DESC",
            "--compute",
            "small",
            "--cron",
            "30 2 * * *",
        ],
    ));
    assert!(
        text.contains("Lineage.sales.orders: expire snapshots and compact (sort by order_date DESC) on the warehouse's run at \"30 2 * * *\" (CronJob lakehouse-maintain-lineage, created)"),
        "{text}"
    );
    assert_eq!(
        body_of(
            &log,
            "PUT",
            "/lakehouse/maintenance/Lineage/tables/sales/orders"
        ),
        json!({"expireSnapshots": true, "compaction": true, "strategy": "sort",
               "sortOrder": "order_date DESC", "computeId": 1001, "cronExpression": "30 2 * * *"})
    );

    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "maintenance",
            "remove",
            "Lineage.sales.orders",
            "--yes",
        ],
    ));
    assert!(text.contains("its run was removed too"), "{text}");
    let text = succeeded(&gz(
        &dir,
        &base,
        &[
            "table",
            "maintenance",
            "run",
            "--warehouse",
            "Lineage",
            "--yes",
        ],
    ));
    assert!(text.contains("s9") && text.contains("started"), "{text}");
    assert_eq!(
        calls(&log),
        [
            "GET /lakehouse/maintenance/Lineage/schedules",
            "GET /rte/compute",
            "PUT /lakehouse/maintenance/Lineage/tables/sales/orders",
            "DELETE /lakehouse/maintenance/Lineage/tables/sales/orders",
            "POST /lakehouse/maintenance/Lineage/run",
        ]
    );
}

#[test]
fn maintenance_settings_are_checked_before_any_request() {
    let dir = temp_dir("maintenance-bad");
    let (base, log) = stub();
    let cases: [(&[&str], &str); 4] = [
        (
            &["--expire-snapshots", "--cron", "0 25 * * *"],
            "out of range for the hour",
        ),
        (
            &["--compaction", "--strategy", "sort"],
            "--strategy sort needs --sort-order",
        ),
        (
            &["--expire-snapshots", "--strategy", "binpack"],
            "--compaction",
        ),
        (&[], "--expire-snapshots"),
    ];
    for (flags, says) in cases {
        let args = [
            &["table", "maintenance", "set", "Lineage.sales.orders"][..],
            flags,
        ]
        .concat();
        let stderr = failed(&gz(&dir, &base, &args));
        assert!(stderr.contains(says), "{flags:?}: {stderr}");
    }
    assert!(log.lock().unwrap().is_empty());
    let stderr = failed(&gz(
        &dir,
        &base,
        &["table", "maintenance", "run", "--warehouse", "Lineage"],
    ));
    assert!(stderr.contains("pass --yes"), "{stderr}");
    assert!(calls(&log).is_empty());
}
