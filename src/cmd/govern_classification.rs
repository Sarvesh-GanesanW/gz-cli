//! `gz govern classification`: a lakehouse table's sensitivity level, which
//! decides which access tiers the catalog vends the table's credentials to.
//!
//! Verified contracts (iceberg-provider app_routes/governance_admin.py:222-290,
//! utils/governance_admin.py:222-300; web lakehouseGovernanceUtils.js:27-50):
//! - `GET /lakehouse/governance/table-classification?warehouseName&databaseName&tableName`
//!   → `{status, response: {classification: {classification, tags, setBy, setAt} | null}}`
//! - `PUT` the same path with `{warehouseName, databaseName, tableName, classification,
//!   tags?}`; `classification` is one of `store.CLASSIFICATIONS` (public, internal,
//!   confidential, restricted, governanceLog.py:114-124), `tags` an object
//! - `DELETE` the same path with the table in the query → `{classification: null}`;
//!   404 "Table has no classification" when there is none
//!
//! Every route needs `All` on the table's database (403 with the authorizer's
//! message otherwise), and 404s an unknown warehouse or table.

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::{Confirm, TableRef};
use crate::cmd::lakehouse::parse_tags;
use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const SVC: &str = "lakehouse";
const CLASSIFICATION: &str = "/lakehouse/governance/table-classification";

#[derive(Args, Debug)]
#[command(
    about = "A table's classification: which access tiers may be vended its data",
    long_about = "A table's classification (public, internal, confidential or restricted) \
limits who the lakehouse catalog vends the table's storage credentials to: only access \
tiers cleared for that level get them. A table with no classification may be vended to \
every tier.\n\n\
Reading or changing a classification needs All on the table's database."
)]
pub struct ClassificationArgs {
    #[command(subcommand)]
    pub action: ClassificationAction,
}

#[derive(Subcommand, Debug)]
pub enum ClassificationAction {
    #[command(
        about = "The classification in force for a table",
        visible_alias = "get"
    )]
    Show {
        #[command(flatten)]
        table: TableRef,
    },
    #[command(
        about = "Classify a table",
        long_about = "Classifies a table. The newest classification is the one enforced; \
earlier ones stay as its history until `clear` removes them all. The tags given with \
--tag are saved with this classification and replace the earlier ones."
    )]
    Set {
        #[command(flatten)]
        table: TableRef,
        #[arg(value_enum, help = "public, internal, confidential or restricted")]
        level: Level,
        #[arg(
            long = "tag",
            value_name = "KEY=VALUE",
            help = "A tag saved with the classification (repeatable)"
        )]
        tags: Vec<String>,
    },
    #[command(
        about = "Remove a table's classification and its history",
        visible_alias = "rm"
    )]
    Clear {
        #[command(flatten)]
        table: TableRef,
        #[command(flatten)]
        confirm: Confirm,
    },
}

/// `store.CLASSIFICATIONS`, least to most sensitive.
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Public,
    Internal,
    Confidential,
    Restricted,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Confidential => "confidential",
            Self::Restricted => "restricted",
        }
    }
}

pub async fn run(rt: &Runtime, args: &ClassificationArgs) -> Result<()> {
    match &args.action {
        ClassificationAction::Show { table } => show(rt, table).await,
        ClassificationAction::Set { table, level, tags } => {
            set(rt, table, *level, parse_tags(tags)?).await
        }
        ClassificationAction::Clear { table, confirm } => {
            crate::cmd::confirm(
                confirm.yes,
                &format!(
                    "Remove the classification of {} and its history? Every access tier may then be vended the table.",
                    name(table)
                ),
            )?;
            clear(rt, table).await
        }
    }
}

/// The command that shows a table's classification, for next-step hints.
pub fn show_command(table: &TableRef) -> String {
    format!(
        "gz govern classification show --warehouse {} --database {} --table {}",
        table.warehouse, table.database, table.table
    )
}

/// The hint after listing a warehouse's governed tables.
pub fn warehouse_hint(warehouse: &str) -> String {
    format!(
        "See or set a table's classification: gz govern classification show --warehouse {warehouse} --database <db> --table <table>"
    )
}

fn name(table: &TableRef) -> String {
    format!("{}.{}.{}", table.warehouse, table.database, table.table)
}

/// The table as the routes name it, in the query (GET, DELETE) or the body (PUT).
fn table_fields(table: &TableRef) -> Vec<(String, String)> {
    vec![
        ("warehouseName".to_string(), table.warehouse.clone()),
        ("databaseName".to_string(), table.database.clone()),
        ("tableName".to_string(), table.table.clone()),
    ]
}

/// The PUT body, as the web's `setTableClassification` sends it; `tags`
/// only when given.
fn set_body(table: &TableRef, level: Level, tags: Map<String, Value>) -> Value {
    let mut body: Map<String, Value> = table_fields(table)
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    body.insert("classification".to_string(), json!(level.as_str()));
    if !tags.is_empty() {
        body.insert("tags".to_string(), Value::Object(tags));
    }
    Value::Object(body)
}

async fn show(rt: &Runtime, table: &TableRef) -> Result<()> {
    let reply = rt
        .http
        .request_json(SVC, Method::GET, CLASSIFICATION, &table_fields(table), None)
        .await
        .map_err(|err| explain(err, table))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    let current = &reply["response"]["classification"];
    if current.is_null() {
        output::info(&format!(
            "{} has no classification, so every access tier may be vended it.",
            name(table)
        ));
        output::info(&format!("Classify it with: {}", set_command(table)));
        return Ok(());
    }
    print_classification(rt, table, current)
}

async fn set(rt: &Runtime, table: &TableRef, level: Level, tags: Map<String, Value>) -> Result<()> {
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::PUT,
            CLASSIFICATION,
            &[],
            Some(set_body(table, level, tags)),
        )
        .await
        .map_err(|err| explain(err, table))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    output::success(&format!("Classified {} as {}", name(table), level.as_str()));
    print_classification(rt, table, &reply["response"]["classification"])
}

async fn clear(rt: &Runtime, table: &TableRef) -> Result<()> {
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::DELETE,
            CLASSIFICATION,
            &table_fields(table),
            None,
        )
        .await
        .map_err(|err| explain(err, table))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    output::success(&format!(
        "Cleared the classification of {}; every access tier may be vended it",
        name(table)
    ));
    Ok(())
}

fn print_classification(rt: &Runtime, table: &TableRef, current: &Value) -> Result<()> {
    rt.show_columns(
        &Value::Array(vec![row(table, current)]),
        &["table", "classification", "tags", "setBy", "setAt"],
    )
}

/// One display row; tags as `key=value` pairs.
fn row(table: &TableRef, current: &Value) -> Value {
    let tags = current["tags"]
        .as_object()
        .map(|tags| {
            tags.iter()
                .map(|(key, value)| match value {
                    Value::String(text) => format!("{key}={text}"),
                    other => format!("{key}={other}"),
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    json!({
        "table": name(table),
        "classification": current["classification"],
        "tags": if tags.is_empty() { Value::Null } else { json!(tags) },
        "setBy": current["setBy"],
        "setAt": current["setAt"],
    })
}

fn set_command(table: &TableRef) -> String {
    format!(
        "gz govern classification set --warehouse {} --database {} --table {} <public|internal|confidential|restricted>",
        table.warehouse, table.database, table.table
    )
}

/// Adds what to do next to the failures a classification command can meet.
fn explain(err: anyhow::Error, table: &TableRef) -> anyhow::Error {
    let said = crate::http::readable_error(&format!("{err:#}"));
    if said.starts_with("HTTP 403") {
        return anyhow::anyhow!(
            "{said}\nA table's classification needs All on database {} in warehouse {}; ask a site admin or the database owner to grant it, or to run this.",
            table.database,
            table.warehouse
        );
    }
    if said.starts_with("HTTP 404") && said.contains("no classification") {
        return anyhow::anyhow!("{said}\n{} has nothing to clear.", name(table));
    }
    if said.starts_with("HTTP 404") {
        return anyhow::anyhow!(
            "{said}\nCheck the names (they match exactly): gz warehouse list, then gz table namespace {} {}",
            table.warehouse,
            table.database
        );
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> TableRef {
        TableRef {
            warehouse: "sales".to_string(),
            database: "crm".to_string(),
            table: "customers".to_string(),
        }
    }

    #[test]
    fn set_sends_the_table_and_level_like_the_web() {
        let body = set_body(&table(), Level::Restricted, Map::new());
        assert_eq!(
            body,
            json!({"warehouseName": "sales", "databaseName": "crm",
                   "tableName": "customers", "classification": "restricted"})
        );
    }

    #[test]
    fn tags_go_in_the_body_as_an_object() {
        let tags = parse_tags(&["owner=finance".to_string(), "pii=yes".to_string()]).unwrap();
        let body = set_body(&table(), Level::Internal, tags);
        assert_eq!(body["tags"], json!({"owner": "finance", "pii": "yes"}));
    }

    #[test]
    fn a_tag_without_an_equals_sign_is_refused() {
        let err = parse_tags(&["owner".to_string()]).unwrap_err().to_string();
        assert!(err.contains("KEY=VALUE"), "{err}");
    }

    #[test]
    fn the_row_names_the_table_and_lists_tags() {
        let current = json!({"classification": "confidential", "tags": {"owner": "finance"},
            "setBy": "alice", "setAt": "2026-12-01T00:00:00+00:00"});
        let shown = row(&table(), &current);
        assert_eq!(shown["table"], "sales.crm.customers");
        assert_eq!(shown["tags"], "owner=finance");
        assert_eq!(shown["setBy"], "alice");
    }

    #[test]
    fn a_403_names_the_permission_needed() {
        let err = anyhow::anyhow!(
            "PUT https://x/lakehouse/governance/table-classification → HTTP 403 Forbidden: User does not have All on crm"
        );
        let said = explain(err, &table()).to_string();
        assert!(
            said.contains("needs All on database crm in warehouse sales"),
            "{said}"
        );
    }

    #[test]
    fn a_404_for_an_unclassified_table_says_nothing_to_clear() {
        let err = anyhow::anyhow!(
            "DELETE https://x/lakehouse/governance/table-classification → HTTP 404 Not Found: Table has no classification"
        );
        let said = explain(err, &table()).to_string();
        assert!(said.contains("nothing to clear"), "{said}");
    }
}
