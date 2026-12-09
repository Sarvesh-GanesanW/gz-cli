//! Lakehouse › tables and warehouses: branches and tags, write branches,
//! partitioning and sort order, scheduled maintenance and dropped tables,
//! as `gz table branch/tag/partition/sort-order/maintenance/restore` do
//! them. Requests and checks come from `cmd::table_tools`, so the TUI and
//! the CLI send the same bodies (contracts in those modules).

use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::data_branch::check_write_branch;
use crate::cmd::lakehouse_table::LakehouseTable;
use crate::cmd::seg;
use crate::cmd::table_tools::args::Strategy;
use crate::cmd::table_tools::refs::{check_ref_name, create_body, ref_path, RefKind};
use crate::cmd::table_tools::{dropped, layout, maintenance};
use crate::http::ApiClient;
use crate::sql::session::{pick_compute, Lakehouse};
use crate::table_history::TableName;
use crate::tui::app::Tone;
use crate::tui::format::{text_of, Format};
use crate::tui::nav::{Source, Verb};
use crate::tui::screen::{
    ActionKind, ActionSpec, After, Choices, Column, FieldKind, FormField, FormSpec, RelatedSpec,
    RequestSpec,
};
use crate::tui::views::Ctx;

const SVC: &str = "lakehouse";
const WRITE_BRANCH_RULE: &str = "[A-Za-z0-9_-]{1,64}";
const WRITE_BRANCH_MESSAGE: &str = "1 to 64 letters, digits, '_' or '-'";
const REF_KINDS: &[(&str, &str)] = &[("tag", "Tag"), ("branch", "Branch")];

/// The table a Lakehouse › tables row names (`catalog` is its warehouse).
fn table_of(row: &Value) -> Result<LakehouseTable, String> {
    let name = TableName::parse(&format!(
        "{}.{}",
        text_of(&row["databaseName"]),
        text_of(&row["tableName"])
    ))
    .map_err(|e| format!("{e:#}"))?;
    Ok(LakehouseTable {
        warehouse: text_of(&row["catalog"]),
        name,
    })
}

fn ref_kind(values: &Value) -> RefKind {
    match values["kind"].as_str() {
        Some("branch") => RefKind::Branch,
        _ => RefKind::Tag,
    }
}

fn kind_word(kind: RefKind) -> &'static str {
    match kind {
        RefKind::Branch => "Branch",
        RefKind::Tag => "Tag",
    }
}

fn text_value(values: &Value, name: &str) -> String {
    values[name].as_str().unwrap_or_default().trim().to_string()
}

/// Sends one request in the background; `done` words the success.
fn send(
    ctx: &mut Ctx,
    label: &str,
    request: (Method, String, Option<Value>),
    done: String,
    failed: &'static str,
) {
    let (method, path, body) = request;
    ctx.run_task(label.to_string(), move |client: ApiClient| {
        let (method, path, body, done) = (method.clone(), path.clone(), body.clone(), done.clone());
        async move {
            client
                .request_json(SVC, method, &path, &[], body)
                .await
                .map_err(|e| {
                    format!(
                        "{failed}: {}",
                        crate::http::readable_error(&format!("{e:#}"))
                    )
                })?;
            Ok(json!({"message": done}))
        }
    });
}

// ---------- branches and tags ----------

const CREATE_REF_FORM: FormSpec = FormSpec {
    title: "Create branch or tag",
    submit: "Create",
    fields: &[
        FormField::new(
            "kind",
            "Kind",
            FieldKind::Select(Choices::Static(REF_KINDS)),
        )
        .required(),
        FormField::new("name", "Name", FieldKind::Text)
            .required()
            .max_len(200)
            .pattern("[^/]+", "A name can't contain '/'"),
        FormField::new("snapshot", "Snapshot id", FieldKind::Text)
            .pattern("[0-9]+", "A snapshot id is a whole number")
            .hint("From the preview's history; empty for the current snapshot"),
    ],
};

fn create_ref(row: &Value, values: &Value, ctx: &mut Ctx) {
    let kind = ref_kind(values);
    let name = text_value(values, "name");
    let snapshot = text_value(values, "snapshot");
    let checked = check_ref_name(kind, &name)
        .map_err(|e| format!("{e:#}"))
        .and_then(|()| table_of(row));
    let table = match checked {
        Ok(table) => table,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let snapshot = (!snapshot.is_empty()).then_some(snapshot.as_str());
    let body = create_body(snapshot);
    let done = format!("{} {name} created on {}", kind_word(kind), table.name);
    send(
        ctx,
        "create the branch or tag",
        (Method::PUT, ref_path(&table, kind, &name), Some(body)),
        done,
        "Not created",
    );
}

pub const CREATE_REF: ActionSpec = ActionSpec::new(
    'b',
    "Create branch or tag",
    ActionKind::FormCustom(&CREATE_REF_FORM, create_ref),
);

const REMOVE_REF_FORM: FormSpec = FormSpec {
    title: "Remove branch or tag",
    submit: "Remove",
    fields: &[
        FormField::new(
            "kind",
            "Kind",
            FieldKind::Select(Choices::Static(REF_KINDS)),
        )
        .required(),
        FormField::new("name", "Name", FieldKind::Text)
            .required()
            .pattern("[^/]+", "A name can't contain '/'")
            .hint("Snapshots only it kept can then expire"),
    ],
};

fn remove_ref(row: &Value, values: &Value, ctx: &mut Ctx) {
    let kind = ref_kind(values);
    let name = text_value(values, "name");
    if kind == RefKind::Branch && name == "main" {
        return ctx.toast(Tone::Error, "main can't be removed: it is the table itself");
    }
    let table = match check_ref_name(kind, &name)
        .map_err(|e| format!("{e:#}"))
        .and_then(|()| table_of(row))
    {
        Ok(table) => table,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let done = format!("{} {name} removed from {}", kind_word(kind), table.name);
    send(
        ctx,
        "remove the branch or tag",
        (Method::DELETE, ref_path(&table, kind, &name), None),
        done,
        "Not removed",
    );
}

pub const REMOVE_REF: ActionSpec = ActionSpec::new(
    'x',
    "Remove branch or tag",
    ActionKind::FormCustom(&REMOVE_REF_FORM, remove_ref),
);

const WRITE_BRANCH_FORM: FormSpec = FormSpec {
    title: "Create write branch",
    submit: "Create",
    fields: &[FormField::new("name", "Name", FieldKind::Text)
        .required()
        .pattern(WRITE_BRANCH_RULE, WRITE_BRANCH_MESSAGE)
        .hint("Starts at the current snapshot; a Spark run with spark.wap.branch set to it writes there")],
};

fn write_branch_table(row: &Value, values: &Value) -> Result<(LakehouseTable, String), String> {
    let name = text_value(values, "name");
    check_write_branch(&name, "A write branch name").map_err(|e| format!("{e:#}"))?;
    Ok((table_of(row)?, name))
}

fn create_write_branch(row: &Value, values: &Value, ctx: &mut Ctx) {
    let (table, name) = match write_branch_table(row, values) {
        Ok(found) => found,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let path = table.path(&format!("write-branches/{}", seg(&name)));
    let done = format!("Write branch {name} created on {}", table.name);
    send(
        ctx,
        "create the write branch",
        (Method::PUT, path, None),
        done,
        "Not created",
    );
}

pub const CREATE_WRITE_BRANCH: ActionSpec = ActionSpec::new(
    'w',
    "Create write branch",
    ActionKind::FormCustom(&WRITE_BRANCH_FORM, create_write_branch),
);

const PUBLISH_FORM: FormSpec = FormSpec {
    title: "Publish write branch",
    submit: "Publish",
    fields: &[FormField::new("name", "Write branch", FieldKind::Text)
        .required()
        .pattern(WRITE_BRANCH_RULE, WRITE_BRANCH_MESSAGE)
        .hint("main moves to what it holds and the branch is removed; refused if main moved on")],
};

fn publish_write_branch(row: &Value, values: &Value, ctx: &mut Ctx) {
    let (table, name) = match write_branch_table(row, values) {
        Ok(found) => found,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let path = table.path(&format!("write-branches/{}/publish", seg(&name)));
    let done = format!("{name} published to {}", table.name);
    send(
        ctx,
        "publish the write branch",
        (Method::POST, path, None),
        done,
        "Not published",
    );
}

pub const PUBLISH_WRITE_BRANCH: ActionSpec = ActionSpec::new(
    'P',
    "Publish write branch",
    ActionKind::FormCustom(&PUBLISH_FORM, publish_write_branch),
);

// ---------- layout ----------

/// Comma-separated specs as a list; commas never appear inside one.
fn specs(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|spec| !spec.is_empty())
        .map(str::to_string)
        .collect()
}

const PARTITION_FORM: FormSpec = FormSpec {
    title: "Change partitioning",
    submit: "Save",
    fields: &[
        FormField::new("add", "Add", FieldKind::Text).hint(
            "COLUMN[:TRANSFORM[:NAME]], comma-separated; identity, year, month, day, hour, bucket[N], truncate[N]",
        ),
        FormField::new("remove", "Remove", FieldKind::Text)
            .hint("Partition field names, comma-separated; existing files keep their layout"),
    ],
};

fn change_partitioning(row: &Value, values: &Value, ctx: &mut Ctx) {
    let body = layout::partitioning_body(
        &specs(&text_value(values, "add")),
        &specs(&text_value(values, "remove")),
    );
    let (body, table) = match body
        .map_err(|e| format!("{e:#}"))
        .and_then(|b| Ok((b, table_of(row)?)))
    {
        Ok(found) => found,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let done = format!("Partitioning of {} changed", table.name);
    send(
        ctx,
        "change the partitioning",
        (Method::PUT, table.path("partitioning"), Some(body)),
        done,
        "Not changed",
    );
}

pub const CHANGE_PARTITIONING: ActionSpec = ActionSpec::new(
    'L',
    "Change partitioning",
    ActionKind::FormCustom(&PARTITION_FORM, change_partitioning),
);

const SORT_FORM: FormSpec = FormSpec {
    title: "Set sort order",
    submit: "Save",
    fields: &[
        FormField::new("by", "Sort by", FieldKind::Text).hint(
            "COLUMN[:asc|desc][:nulls-first|nulls-last][:TRANSFORM], comma-separated, in order",
        ),
        FormField::new("unsorted", "Make the table unsorted", FieldKind::Checkbox),
    ],
};

fn sort_body(values: &Value) -> Result<Value, String> {
    let by = specs(&text_value(values, "by"));
    let unsorted = values["unsorted"] == json!(true);
    match (by.is_empty(), unsorted) {
        (true, false) => Err("Name the columns to sort by, or tick unsorted".into()),
        (false, true) => Err("Leave Sort by empty to make the table unsorted".into()),
        _ => layout::sort_order_body(&by).map_err(|e| format!("{e:#}")),
    }
}

fn set_sort_order(row: &Value, values: &Value, ctx: &mut Ctx) {
    let (body, table) = match sort_body(values).and_then(|b| Ok((b, table_of(row)?))) {
        Ok(found) => found,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let done = format!("Sort order of {} saved", table.name);
    send(
        ctx,
        "set the sort order",
        (Method::PUT, table.path("sort-order"), Some(body)),
        done,
        "Not saved",
    );
}

pub const SET_SORT_ORDER: ActionSpec = ActionSpec::new(
    'S',
    "Set sort order",
    ActionKind::FormCustom(&SORT_FORM, set_sort_order),
);

const LAYOUT_COLUMNS: &[Column] = &[
    Column::new(
        "Partitioned by",
        &["partitionSpec"],
        Format::NamesOf("name"),
    ),
    Column::new("Sorted by", &["sortOrder"], Format::NamesOf("column")),
];

pub const LAYOUT: RelatedSpec = RelatedSpec {
    title: "Layout",
    source: Source::get(
        "lakehouse",
        "/lakehouse/tables/{catalog}/{databaseName}/{tableName}/layout",
    ),
    columns: LAYOUT_COLUMNS,
    when: None,
    empty: "The layout could not be read",
    limit: 1,
};

// ---------- scheduled maintenance ----------

const STRATEGIES: &[(&str, &str)] = &[
    ("binpack", "Combine small files"),
    ("sort", "Combine and sort"),
];

const MAINTENANCE_FORM: FormSpec = FormSpec {
    title: "Schedule maintenance",
    submit: "Save",
    fields: &[
        FormField::new(
            "expireSnapshots",
            "Expire old snapshots",
            FieldKind::Checkbox,
        ),
        FormField::new("compaction", "Compact files", FieldKind::Checkbox),
        FormField::new(
            "strategy",
            "Compaction",
            FieldKind::Select(Choices::Static(STRATEGIES)),
        )
        .required(),
        FormField::new("sortOrder", "Sort by", FieldKind::Text)
            .hint("Engine sort text for Combine and sort, e.g. order_date DESC, region"),
        FormField::new("compute", "Compute size", FieldKind::Text)
            .hint("Name or id; empty for the smallest"),
        FormField::new("cron", "Warehouse run", FieldKind::Text)
            .required()
            .default(maintenance::DEFAULT_CRON)
            .hint("minute hour day month weekday; one run for the whole warehouse"),
    ],
};

fn maintenance_settings(values: &Value) -> Result<maintenance::ScheduleSettings, String> {
    let strategy = match values["strategy"].as_str() {
        Some("sort") => Strategy::Sort,
        _ => Strategy::Binpack,
    };
    let sort_order = text_value(values, "sortOrder");
    let settings = maintenance::ScheduleSettings {
        expire_snapshots: values["expireSnapshots"] == json!(true),
        compaction: values["compaction"] == json!(true),
        strategy,
        sort_order: (!sort_order.is_empty()).then_some(sort_order),
        compute_id: None,
        cron: Some(text_value(values, "cron")),
    };
    settings.check().map_err(|e| format!("{e:#}"))?;
    Ok(settings)
}

async fn compute_id(client: &ApiClient, wanted: &str) -> Result<Option<i64>, String> {
    if wanted.is_empty() {
        return Ok(None);
    }
    let computes = Lakehouse::new(client.clone())
        .computes()
        .await
        .map_err(|e| format!("Compute sizes could not be read: {e:#}"))?;
    pick_compute(&computes, wanted)
        .map(|compute| Some(compute.id))
        .ok_or_else(|| format!("No compute size '{wanted}'"))
}

fn schedule_maintenance(row: &Value, values: &Value, ctx: &mut Ctx) {
    let (settings, table) = match maintenance_settings(values).and_then(|s| Ok((s, table_of(row)?)))
    {
        Ok(found) => found,
        Err(why) => return ctx.toast(Tone::Error, why),
    };
    let compute = text_value(values, "compute");
    ctx.run_task("schedule maintenance", move |client: ApiClient| {
        let (mut settings, table, compute) = (settings.clone(), table.clone(), compute.clone());
        async move {
            settings.compute_id = compute_id(&client, &compute).await?;
            let body = settings.body().map_err(|e| format!("{e:#}"))?;
            let reply = client
                .request_json(
                    SVC,
                    Method::PUT,
                    &maintenance::table_path(&table),
                    &[],
                    Some(body),
                )
                .await
                .map_err(|e| {
                    format!(
                        "Not scheduled: {}",
                        crate::http::readable_error(&format!("{e:#}"))
                    )
                })?;
            let saved = &reply["response"];
            Ok(json!({"message": format!(
                "{}: {} at \"{}\"",
                table.name,
                maintenance::tasks_text(&saved["schedule"]),
                saved["cronJob"]["schedule"].as_str().unwrap_or_default()
            )}))
        }
    });
}

pub const SCHEDULE_MAINTENANCE: ActionSpec = ActionSpec::new(
    'M',
    "Schedule maintenance",
    ActionKind::FormCustom(&MAINTENANCE_FORM, schedule_maintenance),
)
.admin_only();

pub const UNSCHEDULE_MAINTENANCE: ActionSpec = ActionSpec::new(
    'U',
    "Stop scheduled maintenance",
    ActionKind::Request(RequestSpec {
        source: Source::new(
            "lakehouse",
            Verb::Delete,
            "/lakehouse/maintenance/{catalog}/tables/{databaseName}/{tableName}",
            None,
        ),
        success: "No longer maintained on a schedule",
        after: After::Refresh,
    }),
)
.confirm("Take {databaseName}.{tableName} out of scheduled maintenance?")
.admin_only();

const SCHEDULE_COLUMNS: &[Column] = &[
    Column::new("Database", &["databaseName"], Format::Text),
    Column::new("Table", &["tableName"], Format::Text),
    Column::new("Expire", &["expireSnapshots"], Format::Bool).width(6),
    Column::new("Compact", &["compaction"], Format::Bool).width(7),
    Column::new("Strategy", &["strategy"], Format::Text).width(8),
    Column::new("Last expiry", &["lastExpireStatus"], Format::Text).width(11),
    Column::new("Last compaction", &["lastCompactionStatus"], Format::Text).width(15),
    Column::new("Error", &["lastError"], Format::Text),
];

/// Hidden for anyone but site admins: the route answers others 403.
pub const SCHEDULES: RelatedSpec = RelatedSpec {
    title: "Scheduled maintenance",
    source: Source::get("lakehouse", "/lakehouse/maintenance/{name}/schedules"),
    columns: SCHEDULE_COLUMNS,
    when: None,
    empty: "No table is under scheduled maintenance",
    limit: 50,
};

pub const RUN_MAINTENANCE: ActionSpec = ActionSpec::new(
    'M',
    "Run table maintenance now",
    ActionKind::Request(RequestSpec {
        source: Source::new(
            "lakehouse",
            Verb::Post,
            "/lakehouse/maintenance/{name}/run",
            None,
        ),
        success: "Maintenance ran; each table's last run shows how it went",
        after: After::Refresh,
    }),
)
.confirm("Run the maintenance of {name} now? It expires snapshots and starts up to 5 compactions, each on a Spark session.")
.admin_only();

// ---------- dropped tables ----------

const DROPPED_COLUMNS: &[Column] = &[
    Column::new("Drop id", &["dropId"], Format::Text).width(7),
    Column::new("Database", &["databaseName"], Format::Text),
    Column::new("Table", &["tableName"], Format::Text),
    Column::new("Dropped by", &["droppedBy"], Format::Text),
    Column::new("Dropped", &["droppedAt"], Format::RelTime).width(10),
];

pub const DROPPED_TABLES: RelatedSpec = RelatedSpec {
    title: "Dropped tables",
    source: Source::get("lakehouse", "/lakehouse/dropped-tables/{name}"),
    columns: DROPPED_COLUMNS,
    when: None,
    empty: "No dropped table to restore (only tables dropped without PURGE are kept)",
    limit: 50,
};

const RESTORE_FORM: FormSpec = FormSpec {
    title: "Restore a dropped table",
    submit: "Restore",
    fields: &[FormField::new(
        "dropId",
        "Drop id",
        FieldKind::Number {
            min: Some(1.0),
            max: None,
        },
    )
    .required()
    .hint("From Dropped tables; it comes back under its old name")],
};

fn restore_dropped(row: &Value, values: &Value, ctx: &mut Ctx) {
    let Some(id) = values["dropId"].as_u64() else {
        return ctx.toast(Tone::Error, "Enter the drop id from Dropped tables");
    };
    let warehouse = text_of(&row["name"]);
    let path = dropped::restore_path(&warehouse, id);
    ctx.run_task("restore the dropped table", move |client: ApiClient| {
        let path = path.clone();
        async move {
            let reply = client
                .request_json(SVC, Method::POST, &path, &[], None)
                .await
                .map_err(|e| {
                    format!(
                        "Not restored: {}",
                        crate::http::readable_error(&format!("{e:#}"))
                    )
                })?;
            let restored = &reply["response"];
            Ok(json!({"message": format!(
                "Restored {}.{}. Set its access rules again before sharing it",
                text_of(&restored["databaseName"]),
                text_of(&restored["tableName"])
            )}))
        }
    });
}

pub const RESTORE_DROPPED: ActionSpec = ActionSpec::new(
    'R',
    "Restore a dropped table",
    ActionKind::FormCustom(&RESTORE_FORM, restore_dropped),
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_row_names_its_warehouse_database_and_table() {
        let row = json!({"catalog": "Lineage", "databaseName": "sales", "tableName": "orders"});
        assert_eq!(table_of(&row).unwrap().to_string(), "Lineage.sales.orders");
    }

    #[test]
    fn sort_forms_need_columns_or_an_explicit_unsorted() {
        assert!(sort_body(&json!({"by": "", "unsorted": false})).is_err());
        assert!(sort_body(&json!({"by": "a", "unsorted": true})).is_err());
        assert_eq!(
            sort_body(&json!({"by": "", "unsorted": true})).unwrap(),
            json!({"fields": []})
        );
        assert_eq!(
            sort_body(&json!({"by": "a:desc, b", "unsorted": false})).unwrap()["fields"][1],
            json!({"column": "b", "direction": "asc", "nullOrder": "first"})
        );
    }

    #[test]
    fn maintenance_forms_are_checked_like_the_cli() {
        let values = json!({"expireSnapshots": true, "compaction": true, "strategy": "sort",
                            "sortOrder": "order_date DESC", "cron": "30 2 * * *"});
        assert_eq!(
            maintenance_settings(&values).unwrap().body().unwrap(),
            json!({"expireSnapshots": true, "compaction": true, "strategy": "sort",
                   "sortOrder": "order_date DESC", "cronExpression": "30 2 * * *"})
        );
        let bad_cron =
            json!({"expireSnapshots": true, "strategy": "binpack", "cron": "0 25 * * *"});
        assert!(maintenance_settings(&bad_cron)
            .unwrap_err()
            .contains("hour"));
    }

    use crate::tui::clock::Now;
    use crate::tui::fetch::Request;
    use crate::tui::test_stub::{self, Reply};

    type FormFn = fn(&Value, &Value, &mut Ctx);

    fn orders() -> Value {
        json!({"catalog": "Lineage", "databaseName": "sales", "tableName": "orders", "name": "Lineage"})
    }

    /// Runs a form action's task against a stub answering `replies`;
    /// returns the requests the stub saw and the task's answer.
    async fn run(action: FormFn, values: Value, replies: Vec<Reply>) -> (Vec<String>, Value) {
        let (mut next_id, mut outbox) = (1, Vec::new());
        let mut ctx = Ctx::new(Now::system(), None, None, &mut next_id, &mut outbox);
        action(&orders(), &values, &mut ctx);
        assert!(ctx.into_effects().is_empty(), "the action toasted instead");
        let Some(Request::Task(task)) = outbox.pop() else {
            panic!("the action queued no task");
        };
        let (base, server) = test_stub::serve(replies).await;
        let answer = task.start(test_stub::client(&base)).await.unwrap();
        (server.await.unwrap(), answer)
    }

    fn ok(response: &str) -> Reply {
        Reply::json(&format!(r#"{{"status": 200, "response": {response}}}"#))
    }

    fn body(request: &str) -> Value {
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    #[tokio::test]
    async fn creating_a_tag_puts_its_snapshot() {
        let values = json!({"kind": "tag", "name": "month end", "snapshot": "104"});
        let (seen, answer) = run(
            create_ref,
            values,
            vec![ok(r#"{"name": "month end", "snapshotId": "104"}"#)],
        )
        .await;
        assert!(
            seen[0].starts_with("PUT /lakehouse/tables/Lineage/sales/orders/tags/month%20end "),
            "{}",
            seen[0]
        );
        assert_eq!(body(&seen[0]), json!({"snapshotId": "104"}));
        assert_eq!(answer["message"], "Tag month end created on sales.orders");
    }

    #[tokio::test]
    async fn a_branch_without_a_snapshot_starts_at_the_current_one() {
        let values = json!({"kind": "branch", "name": "backfill", "snapshot": ""});
        let (seen, _) = run(create_ref, values, vec![ok("{}")]).await;
        assert!(
            seen[0].starts_with("PUT /lakehouse/tables/Lineage/sales/orders/branches/backfill ")
        );
        assert_eq!(body(&seen[0]), json!({}));
    }

    #[tokio::test]
    async fn removing_and_publishing_go_to_their_routes() {
        let (seen, _) = run(
            remove_ref,
            json!({"kind": "branch", "name": "backfill"}),
            vec![ok(r#"{"name": "backfill", "deleted": true}"#)],
        )
        .await;
        assert!(
            seen[0].starts_with("DELETE /lakehouse/tables/Lineage/sales/orders/branches/backfill ")
        );
        let (seen, answer) = run(
            publish_write_branch,
            json!({"name": "nightly_fix"}),
            vec![ok(r#"{"published": true}"#)],
        )
        .await;
        assert!(seen[0].starts_with(
            "POST /lakehouse/tables/Lineage/sales/orders/write-branches/nightly_fix/publish "
        ));
        assert_eq!(answer["message"], "nightly_fix published to sales.orders");
        let (seen, _) = run(
            create_write_branch,
            json!({"name": "nightly_fix"}),
            vec![ok("{}")],
        )
        .await;
        assert!(seen[0]
            .starts_with("PUT /lakehouse/tables/Lineage/sales/orders/write-branches/nightly_fix "));
    }

    #[tokio::test]
    async fn layout_changes_send_the_clis_bodies() {
        let (seen, _) = run(
            change_partitioning,
            json!({"add": "order_date:day, id:bucket[16]:id_bucket", "remove": "order_date_month"}),
            vec![ok("{}")],
        )
        .await;
        assert!(seen[0].starts_with("PUT /lakehouse/tables/Lineage/sales/orders/partitioning "));
        assert_eq!(
            body(&seen[0]),
            json!({"add": [
                {"column": "order_date", "transform": "day"},
                {"column": "id", "transform": "bucket[16]", "name": "id_bucket"},
            ], "remove": ["order_date_month"]})
        );
        let (seen, _) = run(
            set_sort_order,
            json!({"by": "order_date:desc", "unsorted": false}),
            vec![ok("{}")],
        )
        .await;
        assert!(seen[0].starts_with("PUT /lakehouse/tables/Lineage/sales/orders/sort-order "));
        assert_eq!(
            body(&seen[0]),
            json!({"fields": [{"column": "order_date", "direction": "desc", "nullOrder": "last"}]})
        );
    }

    #[tokio::test]
    async fn scheduling_resolves_the_compute_by_name() {
        let values = json!({"expireSnapshots": true, "compaction": true, "strategy": "binpack",
                            "sortOrder": "", "compute": "small", "cron": "0 1 * * *"});
        let (seen, answer) = run(
            schedule_maintenance,
            values,
            vec![
                Reply::json(r#"[{"Id": 1001, "Name": "small", "Description": "Small"}]"#),
                ok(r#"{"schedule": {"expireSnapshots": true, "compaction": true, "strategy": "binpack"},
                       "cronJob": {"schedule": "0 1 * * *"}}"#),
            ],
        )
        .await;
        assert!(seen[0].starts_with("GET /rte/compute "), "{}", seen[0]);
        assert!(seen[1].starts_with("PUT /lakehouse/maintenance/Lineage/tables/sales/orders "));
        assert_eq!(
            body(&seen[1]),
            json!({"expireSnapshots": true, "compaction": true, "strategy": "binpack",
                   "computeId": 1001, "cronExpression": "0 1 * * *"})
        );
        assert_eq!(
            answer["message"],
            "sales.orders: expire snapshots and compact (combine small files) at \"0 1 * * *\""
        );
    }

    #[tokio::test]
    async fn restoring_posts_the_drop_id_of_the_warehouse() {
        let (seen, answer) = run(
            restore_dropped,
            json!({"dropId": 42}),
            vec![ok(
                r#"{"databaseName": "sales", "tableName": "orders", "restored": true}"#,
            )],
        )
        .await;
        assert!(seen[0].starts_with("POST /lakehouse/dropped-tables/Lineage/42/restore "));
        assert!(answer["message"]
            .as_str()
            .unwrap()
            .starts_with("Restored sales.orders"));
    }

    #[test]
    fn bad_input_is_refused_before_anything_is_sent() {
        let (mut next_id, mut outbox) = (1, Vec::new());
        let mut ctx = Ctx::new(Now::system(), None, None, &mut next_id, &mut outbox);
        remove_ref(
            &orders(),
            &json!({"kind": "branch", "name": "main"}),
            &mut ctx,
        );
        change_partitioning(
            &orders(),
            &json!({"add": "id:void", "remove": ""}),
            &mut ctx,
        );
        assert_eq!(ctx.into_effects().len(), 2);
        assert!(outbox.is_empty());
    }
}
