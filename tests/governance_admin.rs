//! `gz govern engines` and `gz govern classification` against a stub
//! lakehouse provider, checked against its routes (iceberg-provider
//! app_routes/governance_admin.py) and the web's calls
//! (lakehouseGovernanceUtils.js): exact paths, query and bodies, the table
//! view and `-o json`, confirmation, and what a 403 or 404 tells the user.

mod route_stub;

use route_stub::{plain, work_dir, Reply, Stub, JSON};
use serde_json::{json, Value};

const ENGINES: &str = "/lakehouse/governance/engines";
const CLASSIFICATION: &str = "/lakehouse/governance/table-classification";
const TABLE: [&str; 6] = [
    "--warehouse",
    "Main",
    "--database",
    "sales",
    "--table",
    "customers",
];

fn text(out: &std::process::Output) -> String {
    plain(&[out.stdout.as_slice(), out.stderr.as_slice()].concat())
}

fn ok(response: Value) -> Reply {
    Reply::json(json!({"status": 200, "response": response}).to_string())
}

fn refused(status: &'static str, message: &str) -> Reply {
    let code: u16 = status[..3].parse().unwrap();
    Reply::with(
        status,
        JSON,
        json!({"status": code, "response": {"message": message}}).to_string(),
    )
}

fn engine(name: &str, enabled: bool, reason: Option<&str>) -> Value {
    json!({"engineName": name, "enabled": enabled, "reason": reason,
           "updatedBy": "root", "updatedAt": "2026-12-01T10:00:00+00:00"})
}

fn args<'a>(head: &[&'a str], tail: &[&'a str]) -> Vec<&'a str> {
    [head, tail].concat()
}

fn table_query() -> Vec<(String, String)> {
    [
        ("warehouseName", "Main"),
        ("databaseName", "sales"),
        ("tableName", "customers"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

// ---------- engines ----------

#[test]
fn engines_list_shows_each_rule_as_blocked_or_allowed() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/engines",
        ok(json!({"engines": [
            engine("ApacheIceberg", true, None),
            engine("Trino", false, Some("not approved")),
        ]})),
    )]);
    let dir = work_dir("governance-admin", "engines-list");

    let out = stub.gz(&dir, &["govern", "engines", "list"]);

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    let trino = shown.lines().find(|l| l.contains("Trino")).unwrap_or("");
    assert!(
        trino.contains("blocked") && trino.contains("not approved") && trino.contains("root"),
        "{shown}"
    );
    let iceberg = shown
        .lines()
        .find(|l| l.contains("ApacheIceberg"))
        .unwrap_or("");
    assert!(iceberg.contains("allowed"), "{shown}");
    let request = stub.request("GET", ENGINES);
    assert_eq!(request.target, ENGINES);
}

#[test]
fn engines_list_json_is_the_providers_reply() {
    let reply = json!({"engines": [engine("Trino", false, Some("audit"))]});
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/engines",
        ok(reply.clone()),
    )]);
    let dir = work_dir("governance-admin", "engines-json");

    let out = stub.gz(&dir, &["-o", "json", "govern", "engines", "list"]);

    assert!(out.status.success(), "{}", text(&out));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["response"], reply);
}

#[test]
fn engines_list_with_no_rules_says_every_engine_is_allowed() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/engines",
        ok(json!({"engines": []})),
    )]);
    let dir = work_dir("governance-admin", "engines-empty");

    let out = stub.gz(&dir, &["govern", "engines", "list"]);

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("every engine is allowed"),
        "{}",
        text(&out)
    );
}

#[test]
fn engines_block_puts_enabled_false_and_the_reason() {
    let stub = Stub::serve(vec![(
        "PUT /lakehouse/governance/engines/ApacheIceberg",
        ok(engine("ApacheIceberg", false, Some("audit"))),
    )]);
    let dir = work_dir("governance-admin", "engines-block");

    let out = stub.gz(
        &dir,
        &[
            "govern",
            "engines",
            "block",
            "ApacheIceberg",
            "--reason",
            "audit",
            "--yes",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("PUT", "/lakehouse/governance/engines/ApacheIceberg");
    assert_eq!(request.body(), json!({"enabled": false, "reason": "audit"}));
    let shown = text(&out);
    assert!(shown.contains("ApacheIceberg is blocked"), "{shown}");
}

#[test]
fn engines_allow_encodes_the_name_and_sends_a_null_reason() {
    let stub = Stub::serve(vec![(
        "PUT /lakehouse/governance/engines/My%20Engine",
        ok(engine("My Engine", true, None)),
    )]);
    let dir = work_dir("governance-admin", "engines-allow");

    let out = stub.gz(&dir, &["--json", "govern", "engines", "allow", "My Engine"]);

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("PUT", "/lakehouse/governance/engines/My%20Engine");
    assert_eq!(request.body(), json!({"enabled": true, "reason": null}));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["response"]["engineName"], "My Engine");
}

#[test]
fn engines_block_without_a_terminal_needs_yes() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("governance-admin", "engines-block-confirm");

    let out = stub.gz(&dir, &["govern", "engines", "block", "Trino"]);

    assert!(!out.status.success());
    assert!(text(&out).contains("--yes"), "{}", text(&out));
    assert!(stub.requests().is_empty());
}

#[test]
fn engines_remove_deletes_the_rule() {
    let stub = Stub::serve(vec![(
        "DELETE /lakehouse/governance/engines/Trino",
        ok(json!({"engineName": "Trino", "deleted": true})),
    )]);
    let dir = work_dir("governance-admin", "engines-remove");

    let out = stub.gz(&dir, &["govern", "engines", "remove", "Trino", "--yes"]);

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("DELETE", "/lakehouse/governance/engines/Trino");
    assert!(request.raw.is_empty(), "DELETE sends no body");
    assert!(text(&out).contains("allowed again"), "{}", text(&out));
}

#[test]
fn engines_remove_without_a_terminal_needs_yes() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("governance-admin", "engines-remove-confirm");

    let out = stub.gz(&dir, &["govern", "engines", "remove", "Trino"]);

    assert!(!out.status.success());
    assert!(text(&out).contains("--yes"), "{}", text(&out));
    assert!(stub.requests().is_empty());
}

#[test]
fn engines_remove_of_an_engine_without_a_rule_says_it_is_allowed() {
    let stub = Stub::serve(vec![(
        "DELETE /lakehouse/governance/engines/trino",
        refused("404 Not Found", "Engine is not in the registry"),
    )]);
    let dir = work_dir("governance-admin", "engines-remove-404");

    let out = stub.gz(&dir, &["govern", "engines", "remove", "trino", "--yes"]);

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(shown.contains("Engine is not in the registry"), "{shown}");
    assert!(shown.contains("gz govern engines list"), "{shown}");
}

#[test]
fn engines_list_for_a_non_admin_says_who_may_manage_engines() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/engines",
        refused("403 Forbidden", "Only a site admin can manage this."),
    )]);
    let dir = work_dir("governance-admin", "engines-403");

    let out = stub.gz(&dir, &["govern", "engines", "list"]);

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(
        shown.contains("Only a site admin can manage this."),
        "{shown}"
    );
    assert!(shown.contains("Admin group"), "{shown}");
}

#[test]
fn engines_refuse_a_name_with_a_slash_before_sending() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("governance-admin", "engines-slash");

    let out = stub.gz(&dir, &["govern", "engines", "allow", "ApacheIceberg/1.5.0"]);

    assert!(!out.status.success());
    assert!(text(&out).contains("before the slash"), "{}", text(&out));
    assert!(stub.requests().is_empty());
}

// ---------- classification ----------

#[test]
fn classification_show_sends_the_table_in_the_query() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/table-classification",
        ok(
            json!({"classification": {"classification": "restricted", "tags": {"owner": "finance"},
            "setBy": "alice", "setAt": "2026-12-01T10:00:00+00:00"}}),
        ),
    )]);
    let dir = work_dir("governance-admin", "class-show");

    let out = stub.gz(&dir, &args(&["govern", "classification", "show"], &TABLE));

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("GET", CLASSIFICATION);
    assert_eq!(request.query(), table_query());
    let shown = text(&out);
    let line = shown
        .lines()
        .find(|l| l.contains("Main.sales.customers"))
        .unwrap_or("");
    assert!(
        line.contains("restricted") && line.contains("owner=finance") && line.contains("alice"),
        "{shown}"
    );
}

#[test]
fn classification_show_of_an_unclassified_table_says_how_to_classify_it() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/table-classification",
        ok(json!({"classification": null})),
    )]);
    let dir = work_dir("governance-admin", "class-none");

    let out = stub.gz(&dir, &args(&["govern", "classification", "show"], &TABLE));

    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("has no classification"), "{shown}");
    assert!(
        shown.contains("gz govern classification set --warehouse Main"),
        "{shown}"
    );
}

#[test]
fn classification_set_puts_the_table_level_and_tags() {
    let stub = Stub::serve(vec![(
        "PUT /lakehouse/governance/table-classification",
        ok(
            json!({"classification": {"classification": "confidential", "tags": {"owner": "finance"},
            "setBy": "alice", "setAt": "2026-12-01T10:00:00+00:00"}}),
        ),
    )]);
    let dir = work_dir("governance-admin", "class-set");

    let out = stub.gz(
        &dir,
        &args(
            &["govern", "classification", "set"],
            &[&TABLE[..], &["confidential", "--tag", "owner=finance"]].concat(),
        ),
    );

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("PUT", CLASSIFICATION);
    assert_eq!(request.target, CLASSIFICATION, "the table goes in the body");
    assert_eq!(
        request.body(),
        json!({"warehouseName": "Main", "databaseName": "sales", "tableName": "customers",
               "classification": "confidential", "tags": {"owner": "finance"}})
    );
    assert!(
        text(&out).contains("Classified Main.sales.customers as confidential"),
        "{}",
        text(&out)
    );
}

#[test]
fn classification_set_without_tags_sends_the_webs_body() {
    let stub = Stub::serve(vec![(
        "PUT /lakehouse/governance/table-classification",
        ok(
            json!({"classification": {"classification": "public", "tags": {},
            "setBy": "alice", "setAt": "2026-12-01T10:00:00+00:00"}}),
        ),
    )]);
    let dir = work_dir("governance-admin", "class-set-plain");

    let out = stub.gz(
        &dir,
        &args(
            &["-o", "json", "govern", "classification", "set"],
            &[&TABLE[..], &["public"]].concat(),
        ),
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("PUT", CLASSIFICATION).body(),
        json!({"warehouseName": "Main", "databaseName": "sales", "tableName": "customers",
               "classification": "public"})
    );
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        printed["response"]["classification"]["classification"],
        "public"
    );
}

#[test]
fn classification_set_refuses_an_unknown_level_before_sending() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("governance-admin", "class-bad-level");

    let out = stub.gz(
        &dir,
        &args(
            &["govern", "classification", "set"],
            &[&TABLE[..], &["secret"]].concat(),
        ),
    );

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(
        shown.contains("public") && shown.contains("restricted"),
        "{shown}"
    );
    assert!(stub.requests().is_empty());
}

#[test]
fn classification_clear_deletes_with_the_table_in_the_query() {
    let stub = Stub::serve(vec![(
        "DELETE /lakehouse/governance/table-classification",
        ok(json!({"classification": null})),
    )]);
    let dir = work_dir("governance-admin", "class-clear");

    let out = stub.gz(
        &dir,
        &args(
            &["govern", "classification", "clear"],
            &[&TABLE[..], &["--yes"]].concat(),
        ),
    );

    assert!(out.status.success(), "{}", text(&out));
    let request = stub.request("DELETE", CLASSIFICATION);
    assert_eq!(request.query(), table_query());
    assert!(request.raw.is_empty(), "DELETE sends no body");
    assert!(
        text(&out).contains("Cleared the classification"),
        "{}",
        text(&out)
    );
}

#[test]
fn classification_clear_without_a_terminal_needs_yes() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("governance-admin", "class-clear-confirm");

    let out = stub.gz(&dir, &args(&["govern", "classification", "clear"], &TABLE));

    assert!(!out.status.success());
    assert!(text(&out).contains("--yes"), "{}", text(&out));
    assert!(stub.requests().is_empty());
}

#[test]
fn classification_without_all_on_the_database_names_the_permission() {
    let stub = Stub::serve(vec![(
        "PUT /lakehouse/governance/table-classification",
        refused("403 Forbidden", "User bob is not authorized"),
    )]);
    let dir = work_dir("governance-admin", "class-403");

    let out = stub.gz(
        &dir,
        &args(
            &["govern", "classification", "set"],
            &[&TABLE[..], &["internal"]].concat(),
        ),
    );

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(shown.contains("User bob is not authorized"), "{shown}");
    assert!(
        shown.contains("needs All on database sales in warehouse Main"),
        "{shown}"
    );
}

#[test]
fn classification_show_of_an_unknown_table_says_how_to_check_names() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/table-classification",
        refused("404 Not Found", "Table not found"),
    )]);
    let dir = work_dir("governance-admin", "class-404");

    let out = stub.gz(&dir, &args(&["govern", "classification", "show"], &TABLE));

    assert!(!out.status.success());
    let shown = text(&out);
    assert!(shown.contains("Table not found"), "{shown}");
    assert!(shown.contains("gz table namespace Main sales"), "{shown}");
}

// ---------- next steps from existing governance views ----------

#[test]
fn get_policy_points_to_the_tables_classification() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/table-policy",
        ok(json!({"policy": null})),
    )]);
    let dir = work_dir("governance-admin", "policy-hint");

    let out = stub.gz(&dir, &args(&["govern", "get-policy"], &TABLE));

    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains(
            "gz govern classification show --warehouse Main --database sales --table customers"
        ),
        "{}",
        text(&out)
    );
}

#[test]
fn governed_tables_points_to_classification_but_json_stays_clean() {
    let stub = Stub::serve(vec![(
        "GET /lakehouse/governance/governed-tables/Main",
        ok(json!([{"namespace": "sales", "tableName": "customers", "reasons": ["rowFilter"]}])),
    )]);
    let dir = work_dir("governance-admin", "governed-hint");

    let out = stub.gz(&dir, &["govern", "governed-tables", "Main"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("gz govern classification show --warehouse Main"),
        "{}",
        text(&out)
    );

    let json_out = stub.gz(&dir, &["--json", "govern", "governed-tables", "Main"]);
    assert!(json_out.status.success(), "{}", text(&json_out));
    assert!(!text(&json_out).contains("gz govern classification"));
}
