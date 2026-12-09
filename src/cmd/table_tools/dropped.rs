//! `gz table dropped` and `gz table restore`: tables dropped without purge,
//! and registering one again under its old name.
//!
//! Endpoints (groundzero-iceberg-provider-api app_routes/dropped_tables.py
//! `list_dropped_tables`, `restore_dropped_table`; utils/dropped_tables.py
//! `_dropped`; the web app's getDroppedTables and restoreDroppedTable,
//! lakehouseTableUtils.js, from Table/DroppedTables.js):
//! - `GET /lakehouse/dropped-tables/{wh}` → `{droppedTables: [{dropId,
//!   databaseName, tableName, metadataLocation, droppedBy, droppedAt,
//!   restoredBy, restoredAt}]}`, newest first, only those the caller may
//!   restore (CreateTable in the database)
//! - `POST /lakehouse/dropped-tables/{wh}/{dropId}/restore` (no body) →
//!   `{databaseName, tableName, restored, note}`; 409 when a table of that
//!   name exists or its database is gone, 410 when its files are gone
//!
//! The route restores under the old name only; it takes no new name.

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::Value;

use super::args::{RestoreArgs, WarehouseTarget};
use super::{refused, warehouse_name};
use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::table_history::TableName;

const SVC: &str = "lakehouse";
pub(crate) const DROPPED_COLUMNS: [&str; 5] = [
    "dropId",
    "databaseName",
    "tableName",
    "droppedBy",
    "droppedAt",
];

pub(crate) fn list_path(warehouse: &str) -> String {
    format!("/lakehouse/dropped-tables/{}", seg(warehouse))
}

pub(crate) fn restore_path(warehouse: &str, drop_id: u64) -> String {
    format!("{}/{drop_id}/restore", list_path(warehouse))
}

fn dropped_of(reply: &Value) -> Vec<Value> {
    reply["response"]["droppedTables"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// The newest drop of `table` among `dropped` (the provider lists newest
/// first).
fn newest_drop(dropped: &[Value], table: &TableName) -> Option<u64> {
    dropped
        .iter()
        .find(|row| row["databaseName"] == table.database && row["tableName"] == table.table)
        .and_then(|row| row["dropId"].as_u64())
}

async fn fetch(rt: &Runtime, warehouse: &str) -> Result<Value> {
    rt.http
        .request_json(SVC, Method::GET, &list_path(warehouse), &[], None)
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("cannot list the dropped tables of {warehouse}"),
                "Apply the site migrations if the site has no dropped_table table",
            )
        })
}

pub async fn list(rt: &Runtime, args: &WarehouseTarget) -> Result<()> {
    let warehouse = warehouse_name(rt, args.warehouse.as_deref()).await?;
    let reply = fetch(rt, &warehouse).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let dropped = dropped_of(&reply);
    if dropped.is_empty() {
        output::info(&format!(
            "No dropped table of {warehouse} to restore. Only tables dropped without PURGE are kept, and only those you could create again are listed."
        ));
        return Ok(());
    }
    rt.show_columns(&Value::Array(dropped), &DROPPED_COLUMNS)
}

/// The drop `--dropped` names: an id as given, or the newest drop of a
/// `DATABASE.TABLE`.
async fn drop_id(rt: &Runtime, warehouse: &str, named: &str) -> Result<u64> {
    if let Ok(id) = named.trim().parse::<u64>() {
        return Ok(id);
    }
    let table = TableName::parse(named)
        .context("name the dropped table by its drop id or as DATABASE.TABLE")?;
    let dropped = dropped_of(&fetch(rt, warehouse).await?);
    match newest_drop(&dropped, &table) {
        Some(id) => Ok(id),
        None => bail!(
            "{warehouse} has no dropped table {table} you can restore; `gz table dropped --warehouse {warehouse}` lists the ones kept"
        ),
    }
}

pub async fn restore(rt: &Runtime, args: &RestoreArgs) -> Result<()> {
    let warehouse = warehouse_name(rt, args.warehouse.as_deref()).await?;
    let id = drop_id(rt, &warehouse, &args.dropped).await?;
    let reply = rt
        .http
        .request_json(SVC, Method::POST, &restore_path(&warehouse, id), &[], None)
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("drop {id} was not restored"),
                &format!("`gz table dropped --warehouse {warehouse}` lists what can be"),
            )
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let restored = &reply["response"];
    output::success(&format!(
        "Restored {}.{} in {warehouse}, with its data and history as they were when it was dropped",
        restored["databaseName"].as_str().unwrap_or("?"),
        restored["tableName"].as_str().unwrap_or("?"),
    ));
    if let Some(note) = restored["note"].as_str() {
        output::warn(note);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_encode_the_warehouse() {
        assert_eq!(
            restore_path("Ware house", 42),
            "/lakehouse/dropped-tables/Ware%20house/42/restore"
        );
    }

    #[test]
    fn a_name_restores_its_newest_drop() {
        let dropped = [
            json!({"dropId": 9, "databaseName": "sales", "tableName": "orders"}),
            json!({"dropId": 7, "databaseName": "sales", "tableName": "orders"}),
            json!({"dropId": 5, "databaseName": "sales", "tableName": "returns"}),
        ];
        let orders = TableName::parse("sales.orders").unwrap();
        assert_eq!(newest_drop(&dropped, &orders), Some(9));
        let missing = TableName::parse("sales.Orders").unwrap();
        assert_eq!(newest_drop(&dropped, &missing), None);
    }
}
