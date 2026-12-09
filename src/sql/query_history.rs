//! A user's query history on a warehouse:
//! `GET /lakehouse/queryhistory/{warehouseName}` with `limit`, `cursor`,
//! `lookbackDays` and (admins only) `userName`
//! (groundzero-iceberg-provider-api app_routes/query_history.py, limits in
//! iceberg/auditlogshelper.py:28-31). Rows read as the web's history
//! dialog shows them (ground-zero pages/lakehouse/History/queryHistoryModel.js).

use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::seg;
use crate::http::ApiClient;
use crate::sql::reuse::grouped;

const SVC: &str = "lakehouse";
/// The most the provider returns per page (`MAX_LIMIT`).
pub const MAX_LIMIT: u32 = 500;
/// Days looked back when none is asked for (`DEFAULT_LOOKBACK_DAYS`).
pub const DEFAULT_LOOKBACK_DAYS: u32 = 7;
/// The furthest the provider looks back (`MAX_LOOKBACK_DAYS`).
pub const MAX_LOOKBACK_DAYS: u32 = 3650;
/// What the provider answers a non-admin asking for someone else's history.
const NOT_ADMIN: &str = "HTTP 403";
const NOT_FOUND: &str = "HTTP 404";
const NO_TIME: &str = "—";
// The audit response of a progressive query stopped with an estimate on show.
const ESTIMATE_STOP_MARK: &str = "an estimate from ";

/// What to ask for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryRequest {
    pub limit: Option<u32>,
    pub cursor: Option<String>,
    pub lookback_days: Option<u32>,
    pub user: Option<String>,
}

impl HistoryRequest {
    /// Refuses what the provider would refuse or quietly cap.
    pub fn check(&self) -> Result<()> {
        if let Some(limit) = self.limit {
            if !(1..=MAX_LIMIT).contains(&limit) {
                bail!("--page-size must be from 1 to {MAX_LIMIT} statements per page");
            }
        }
        if let Some(days) = self.lookback_days {
            if days > MAX_LOOKBACK_DAYS {
                bail!(
                    "--lookback-days goes back at most {MAX_LOOKBACK_DAYS} days (0 means no limit)"
                );
            }
        }
        if self.user.as_deref().is_some_and(|u| u.trim().is_empty()) {
            bail!("--user needs a user name");
        }
        Ok(())
    }

    fn params(&self) -> Vec<(String, String)> {
        let mut params = Vec::new();
        let mut push = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                params.push((key.to_string(), value));
            }
        };
        push("limit", self.limit.map(|n| n.to_string()));
        push("cursor", self.cursor.clone());
        push("lookbackDays", self.lookback_days.map(|n| n.to_string()));
        push("userName", self.user.clone());
        params
    }

    /// The command that reads the page after one ending at `cursor`.
    pub fn next_command(&self, warehouse: &str, cursor: &str) -> String {
        let mut command = format!("gz sql history {} --cursor {cursor}", quoted(warehouse));
        if let Some(limit) = self.limit {
            command.push_str(&format!(" --page-size {limit}"));
        }
        if let Some(days) = self.lookback_days {
            command.push_str(&format!(" --lookback-days {days}"));
        }
        if let Some(user) = &self.user {
            command.push_str(&format!(" --user {}", quoted(user)));
        }
        command
    }
}

fn quoted(text: &str) -> String {
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c))
    {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// One page: the provider's `response` object.
pub async fn fetch(http: &ApiClient, warehouse: &str, request: &HistoryRequest) -> Result<Value> {
    let path = format!("/lakehouse/queryhistory/{}", seg(warehouse));
    match http
        .request_json(SVC, Method::GET, &path, &request.params(), None)
        .await
    {
        Ok(value) => Ok(value["response"].clone()),
        Err(err) => Err(explained(err, warehouse, request)),
    }
}

/// The server's refusal with what to do about it.
fn explained(err: anyhow::Error, warehouse: &str, request: &HistoryRequest) -> anyhow::Error {
    let text = format!("{err:#}");
    let message = crate::http::readable_error(&text);
    if text.contains(NOT_ADMIN) && request.user.is_some() {
        return anyhow::anyhow!(
            "{message}\nReading another user's history needs a site admin. Leave out --user to read your own, or ask a site admin to read theirs."
        );
    }
    if text.contains(NOT_FOUND) {
        return anyhow::anyhow!(
            "{message}\nNo warehouse named {warehouse} on this site; `gz warehouse list` shows them."
        );
    }
    err
}

/// One history record as the web's dialog shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryRow {
    pub ran_at: String,
    pub statement: String,
    pub database: String,
    pub status: String,
    /// The server's error for a failed statement.
    pub failure: String,
    /// `37% estimate` for a statement stopped with an estimate on show.
    pub estimate_stop: Option<String>,
    pub duration_ms: Option<f64>,
    pub rows_returned: Option<u64>,
    pub rows_scanned: Option<u64>,
}

/// The page's records as rows.
pub fn rows(response: &Value) -> Vec<HistoryRow> {
    response["records"]
        .as_array()
        .into_iter()
        .flatten()
        .map(row)
        .collect()
}

fn row(record: &Value) -> HistoryRow {
    let status = status_label(record["status"].as_str().unwrap_or_default());
    let response = text(&record["response"]);
    HistoryRow {
        ran_at: text(&record["timestamp"]),
        statement: text(&record["query"]).trim().to_string(),
        database: text(&record["database"]),
        failure: if status == "Failed" {
            response.clone()
        } else {
            String::new()
        },
        estimate_stop: (status == "Stopped")
            .then(|| estimate_stop(&response))
            .flatten(),
        status,
        duration_ms: number(&record["execution_time_ms"]),
        rows_returned: number(&record["result_count"]).map(|n| n as u64),
        rows_scanned: number(&record["rows_scanned"]).map(|n| n as u64),
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// An audit status (its case varies by writer) as a word (`statusOf`).
pub fn status_label(status: &str) -> String {
    let lower = status.to_lowercase();
    let label = if lower.starts_with("succ") {
        "Succeeded"
    } else if lower.starts_with("fail") || lower.starts_with("error") {
        "Failed"
    } else if lower.starts_with("cancel") || lower.starts_with("stop") {
        "Stopped"
    } else if lower.starts_with("run") {
        "Running"
    } else if status.is_empty() {
        "Unknown"
    } else {
        return status.to_string();
    };
    label.to_string()
}

/// `37% estimate` from "… An estimate from 37% of the data was shown …".
fn estimate_stop(response: &str) -> Option<String> {
    let lower = response.to_lowercase();
    let at = lower.find(ESTIMATE_STOP_MARK)? + ESTIMATE_STOP_MARK.len();
    let rest = &response[at..];
    let (percent, after) = rest.split_once('%')?;
    let is_percent = percent == "<1"
        || (!percent.is_empty() && percent.chars().all(|c| c.is_ascii_digit() || c == '.'));
    (is_percent && after.trim_start().starts_with("of the data"))
        .then(|| format!("{percent}% estimate"))
}

/// `360 ms`, `4.20 s`, `12.5 s`, `1.5 min` (the web's `formatDuration`).
pub fn format_duration(ms: Option<f64>) -> String {
    let Some(ms) = ms.filter(|ms| *ms > 0.0) else {
        return NO_TIME.to_string();
    };
    if ms >= 60_000.0 {
        let digits = if ms < 600_000.0 { 1 } else { 0 };
        return format!("{:.*} min", digits, ms / 60_000.0);
    }
    if ms < 1000.0 {
        return format!("{} ms", ms.round() as u64);
    }
    let digits = if ms < 10_000.0 { 2 } else { 1 };
    format!("{:.*} s", digits, ms / 1000.0)
}

/// The row for a table: the columns the web's dialog shows.
pub fn table_row(row: &HistoryRow) -> Value {
    let status = match &row.estimate_stop {
        Some(stop) => format!("{} · {stop}", row.status),
        None => row.status.clone(),
    };
    let count = |n: Option<u64>| n.map(grouped).unwrap_or_else(|| NO_TIME.to_string());
    json!({
        "ran": row.ran_at.replacen('T', " ", 1),
        "statement": row.statement.split_whitespace().collect::<Vec<_>>().join(" "),
        "status": status,
        "took": format_duration(row.duration_ms),
        "rows": count(row.rows_returned),
        "read": count(row.rows_scanned),
        "database": row.database,
        "error": row.failure,
    })
}

/// Columns of [`table_row`], in order.
pub const TABLE_COLUMNS: &[&str] = &[
    "ran",
    "statement",
    "status",
    "took",
    "rows",
    "read",
    "database",
    "error",
];

/// What to say when a page has no statements.
pub fn empty_message(response: &Value) -> String {
    match response["lookbackDays"].as_u64() {
        Some(0) => "No statements found.".to_string(),
        Some(1) => "Nothing run in the last day.".to_string(),
        Some(days) => format!("Nothing run in the last {days} days."),
        None => "No statements found.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_send_only_what_was_asked() {
        let request = HistoryRequest {
            limit: Some(25),
            cursor: Some("eyJh".into()),
            lookback_days: Some(0),
            user: Some("bob".into()),
        };
        assert_eq!(
            request.params(),
            vec![
                ("limit".to_string(), "25".to_string()),
                ("cursor".to_string(), "eyJh".to_string()),
                ("lookbackDays".to_string(), "0".to_string()),
                ("userName".to_string(), "bob".to_string()),
            ]
        );
        assert!(HistoryRequest::default().params().is_empty());
        assert_eq!(
            request.next_command("Sales WH", "abc"),
            "gz sql history 'Sales WH' --cursor abc --page-size 25 --lookback-days 0 --user bob"
        );
    }

    #[test]
    fn out_of_range_options_are_refused_up_front() {
        let limit = |n| HistoryRequest {
            limit: Some(n),
            ..Default::default()
        };
        assert!(limit(0).check().is_err());
        assert!(limit(501).check().is_err());
        assert!(limit(500).check().is_ok());
        let days = HistoryRequest {
            lookback_days: Some(3651),
            ..Default::default()
        };
        assert!(days.check().is_err());
    }

    #[test]
    fn records_read_like_the_webs_dialog() {
        let page = json!({"records": [
            {"timestamp": "2026-12-09T10:00:00.123", "query": "  select *\n  from t ", "status": "SUCCEEDED",
             "execution_time_ms": 4200, "result_count": 1180, "rows_scanned": 1234567, "database": "sales"},
            {"timestamp": "2026-12-09T09:00:00", "query": "select 2", "status": "error",
             "response": "Table not found", "execution_time_ms": "360"},
            {"timestamp": "2026-12-09T08:00:00", "query": "select sum(x) from t", "status": "CANCELLED",
             "response": "Query was stopped. An estimate from 37% of the data was shown; it is not an exact answer."}
        ]});
        let rows = rows(&page);
        let first = table_row(&rows[0]);
        assert_eq!(first["statement"], "select * from t");
        assert_eq!(first["took"], "4.20 s");
        assert_eq!(first["rows"], "1,180");
        assert_eq!(first["read"], "1,234,567");
        assert_eq!(first["ran"], "2026-12-09 10:00:00.123");
        let failed = table_row(&rows[1]);
        assert_eq!(failed["status"], "Failed");
        assert_eq!(failed["error"], "Table not found");
        assert_eq!(failed["took"], "360 ms");
        assert_eq!(failed["rows"], "—");
        assert_eq!(table_row(&rows[2])["status"], "Stopped · 37% estimate");
    }

    #[test]
    fn durations_match_the_web() {
        assert_eq!(format_duration(None), "—");
        assert_eq!(format_duration(Some(0.0)), "—");
        assert_eq!(format_duration(Some(12_500.0)), "12.5 s");
        assert_eq!(format_duration(Some(90_000.0)), "1.5 min");
        assert_eq!(format_duration(Some(720_000.0)), "12 min");
        assert_eq!(status_label("weird"), "weird");
    }
}
