//! `gz sql history <warehouse>`: your statements on a warehouse, newest
//! first, one page at a time (see [`crate::sql::query_history`]).

use anyhow::Result;
use serde_json::Value;

use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};
use crate::sql::query_history::{self, HistoryRequest};

pub async fn history(rt: &Runtime, warehouse: &str, request: &HistoryRequest) -> Result<()> {
    request.check()?;
    let page = query_history::fetch(&rt.http, warehouse, request).await?;
    if rt.format != OutputFormat::Table {
        rt.show(page.clone()).await?;
    } else {
        show_table(rt, warehouse, &page)?;
    }
    if let Some(cursor) = page["nextCursor"].as_str().filter(|c| !c.is_empty()) {
        if !rt.quiet {
            output::info(&format!(
                "Older statements: {}",
                request.next_command(warehouse, cursor)
            ));
        }
    }
    Ok(())
}

fn show_table(rt: &Runtime, warehouse: &str, page: &Value) -> Result<()> {
    let rows = query_history::rows(page);
    if !rt.quiet {
        output::info(&heading(warehouse, page));
    }
    if rows.is_empty() {
        println!("{}", query_history::empty_message(page));
        return Ok(());
    }
    let table: Vec<Value> = rows.iter().map(query_history::table_row).collect();
    output::print_with_columns(
        &Value::Array(table),
        OutputFormat::Table,
        rt.limit,
        query_history::TABLE_COLUMNS,
    )
}

/// `alice's statements on Sales, newest first · last 7 days`.
fn heading(warehouse: &str, page: &Value) -> String {
    let who = page["userName"]
        .as_str()
        .map(|user| format!("{user}'s statements"))
        .unwrap_or_else(|| "Statements".to_string());
    let span = match page["lookbackDays"].as_u64() {
        Some(0) => "all time".to_string(),
        Some(1) => "last day".to_string(),
        Some(days) => format!("last {days} days"),
        None => format!("last {} days", query_history::DEFAULT_LOOKBACK_DAYS),
    };
    format!("{who} on {warehouse}, newest first · {span}")
}
