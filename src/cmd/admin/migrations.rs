//! `gz admin migrations status`: each site database's migration state from
//! Site Manager's `GET /admin/migrations/status` (amplify/functions/
//! site-manager controllers/migrations_controller.py, site_migrations/
//! runner.py `site_status`). The route answers only the admin console
//! (`has_site_db is False`) and the Admin group. It is read-only; migrations
//! are applied by Site Manager's own auto-migrator, never from gz.

use anyhow::Result;
use reqwest::Method;
use serde_json::{json, Value};

use super::access::{explain_forbidden, require_console};
use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const ADMIN: &str = "admin";
const STATUS_PATH: &str = "/admin/migrations/status";
const WHAT: &str = "Reading site migrations";
const COLUMNS: [&str; 8] = [
    "site",
    "version",
    "latest",
    "pending",
    "pendingFiles",
    "changedAfterApply",
    "unknownVersions",
    "error",
];

pub(super) async fn status(rt: &Runtime, site: Option<&str>) -> Result<()> {
    require_console(rt)?;
    let reply = rt
        .http
        .request_json(ADMIN, Method::GET, STATUS_PATH, &[], None)
        .await
        .map_err(|err| explain_forbidden(err, WHAT))?;
    let Value::Array(sites) = reply else {
        anyhow::bail!("unexpected migration status from Site Manager: {reply}");
    };
    let shown: Vec<Value> = sites
        .into_iter()
        .filter(|row| site.is_none_or(|site| row["site"] == site))
        .collect();
    if let (Some(site), true) = (site, shown.is_empty()) {
        anyhow::bail!("Site Manager has no site named {site}; see `gz admin sites`");
    }
    if rt.format != OutputFormat::Table {
        return rt.show(Value::Array(shown)).await;
    }
    let rows: Vec<Value> = shown.iter().map(status_row).collect();
    rt.show_columns(&Value::Array(rows.clone()), &COLUMNS)?;
    output::info(&summary(&rows));
    Ok(())
}

fn joined(list: &Value) -> Value {
    let items: Vec<String> = list
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            item.as_str()
                .map_or_else(|| item.to_string(), str::to_string)
        })
        .collect();
    if items.is_empty() {
        Value::Null
    } else {
        json!(items.join(", "))
    }
}

/// One table row. A site Site Manager could not read carries only `error`.
fn status_row(site: &Value) -> Value {
    let pending = site["pending"].as_array().map(Vec::len);
    json!({
        "site": site["site"],
        "version": if site["tracked"] == false { json!("untracked") } else { site["version"].clone() },
        "latest": site["latest"],
        "pending": pending,
        "pendingFiles": joined(&site["pending"]),
        "changedAfterApply": joined(&site["changedAfterApply"]),
        "unknownVersions": joined(&site["unknownVersions"]),
        "error": site["error"],
    })
}

fn summary(rows: &[Value]) -> String {
    let unreadable = rows.iter().filter(|row| !row["error"].is_null()).count();
    let behind = rows
        .iter()
        .filter(|row| row["pending"].as_u64().unwrap_or(0) > 0)
        .count();
    let current = rows.len() - unreadable - behind;
    let mut parts = vec![format!("{current} up to date")];
    if behind > 0 {
        parts.push(format!("{behind} with pending migrations"));
    }
    if unreadable > 0 {
        parts.push(format!("{unreadable} unreadable"));
    }
    format!("{} sites: {}", rows.len(), parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_counts_and_names_the_pending_files() {
        let row = status_row(&json!({"site": "acme", "tracked": true, "version": 67,
            "latest": 68, "pending": ["0068_dataset_shared_window_cost.sql"],
            "changedAfterApply": [], "unknownVersions": []}));
        assert_eq!(row["pending"], 1);
        assert_eq!(row["pendingFiles"], "0068_dataset_shared_window_cost.sql");
        assert_eq!(row["changedAfterApply"], Value::Null);
        assert_eq!(row["version"], 67);
    }

    #[test]
    fn an_untracked_site_and_an_unreadable_one_read_as_such() {
        let untracked = status_row(&json!({"site": "old", "tracked": false, "version": 0,
            "latest": 68, "pending": [], "changedAfterApply": [], "unknownVersions": [70]}));
        assert_eq!(untracked["version"], "untracked");
        assert_eq!(untracked["unknownVersions"], "70");
        let failed = status_row(&json!({"site": "gone", "error": "No site named gone"}));
        assert_eq!(failed["error"], "No site named gone");
        assert_eq!(failed["pending"], Value::Null);
    }

    #[test]
    fn the_summary_counts_each_state() {
        let rows = [
            json!({"pending": 0, "error": null}),
            json!({"pending": 2, "error": null}),
            json!({"pending": null, "error": "boom"}),
        ];
        assert_eq!(
            summary(&rows),
            "3 sites: 1 up to date, 1 with pending migrations, 1 unreadable"
        );
    }
}
