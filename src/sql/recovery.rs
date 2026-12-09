//! What a lakehouse session says about its last driver restart, from
//! `GET /lakehouse/sessionqueries/{sessionId}` (groundzero-iceberg-provider-api
//! app_routes/session_state.py:65, iceberg/ledger_answers.py:142): the
//! caller's running and interrupted statements and the driver's recovery
//! report. The wording follows the web editor
//! (ground-zero pages/lakehouse/TabsContainer/lakehouseRecoveryModel.js) and
//! the provider's own interruption messages (ledger_answers.py:28-44).

use serde_json::Value;

/// A statement's status while it runs (ledger_answers.py:19).
const RUNNING: &str = "RUNNING";
/// `statementKind` of a statement that changes a table.
const WRITE: &str = "write";

const SESSION_BACK: &str = "Session restarted. It is running again.";
const NOT_RESTORED_HEADING: &str =
    "After the session restarted, these could not be put back. Set them again if you need them:";
const RAN_AGAIN: &str = "ran again by itself after the restart; its result comes as usual";
const NOT_FINISHED: &str = "did not finish. Run it again.";
const SAVED: &str = "its changes were saved before the restart, so do not run it again.";
const NOT_SAVED: &str = "nothing was saved, so it is safe to run again.";
const UNKNOWN_WRITE: &str =
    "it may have changed the table. Check the table before running it again.";

/// The recovery report and statements of one session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionQueries {
    pub queries: Vec<SessionQuery>,
    pub recovery: Option<Recovery>,
}

/// One of the caller's running or interrupted statements.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionQuery {
    pub statement: String,
    pub fate: Fate,
}

/// What the restart did to a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// Still running and never interrupted.
    Running,
    /// The driver ran it again after the restart.
    RanAgain,
    /// A read cut short.
    RerunNeeded,
    /// A write cut short before anything of it was saved: safe to rerun.
    WriteNotSaved,
    /// A write whose changes were saved before the restart.
    WriteSaved,
    /// A write nobody could tell was saved or not.
    WriteUnknown,
}

/// What the driver put back when it last restarted.
#[derive(Debug, Clone, PartialEq)]
pub struct Recovery {
    /// How many times the session's driver has started; each restart adds
    /// one, so it names the restart a report is about.
    pub driver_start_count: u64,
    /// When the driver came back (epoch ms), if the report says.
    pub recovered_at_ms: Option<i64>,
    /// Kinds put back and how many of each, in the report's order.
    pub restored: Vec<(String, u64)>,
    pub not_restored: Vec<NotRestored>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NotRestored {
    pub kind: String,
    pub name: String,
    pub reason: String,
}

/// Reads the route's `response` object.
pub fn parse(response: &Value) -> SessionQueries {
    SessionQueries {
        queries: response["queries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse_query)
            .collect(),
        recovery: response["recovery"]
            .as_object()
            .map(|_| parse_recovery(&response["recovery"])),
    }
}

fn parse_query(query: &Value) -> Option<SessionQuery> {
    let statement = query["statement"].as_str()?.trim().to_string();
    Some(SessionQuery {
        statement,
        fate: fate_of(query),
    })
}

/// The web's `isRunAgainByServer` and `interruptionOf` in one.
fn fate_of(query: &Value) -> Fate {
    let is_interrupted = query["interrupted"].as_bool() == Some(true);
    let is_running = query["status"].as_str() == Some(RUNNING);
    let attempt = query["attempt"].as_u64().unwrap_or(1);
    if attempt > 1 || (is_running && is_interrupted) {
        return Fate::RanAgain;
    }
    if !is_interrupted {
        return Fate::Running;
    }
    let interruption = &query["interruption"];
    if interruption["statementKind"].as_str() != Some(WRITE) {
        return Fate::RerunNeeded;
    }
    match interruption["committed"].as_bool() {
        Some(true) => Fate::WriteSaved,
        Some(false) => Fate::WriteNotSaved,
        None => Fate::WriteUnknown,
    }
}

fn parse_recovery(recovery: &Value) -> Recovery {
    let restored = recovery["restored"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(kind, count)| Some((kind.clone(), count.as_u64()?)))
        .filter(|(_, count)| *count > 0)
        .collect();
    let not_restored = recovery["notRestored"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| NotRestored {
            kind: item["kind"].as_str().unwrap_or_default().to_string(),
            name: item["name"].as_str().unwrap_or_default().to_string(),
            reason: item["reason"].as_str().unwrap_or_default().to_string(),
        })
        .collect();
    Recovery {
        driver_start_count: recovery["driverStartCount"].as_u64().unwrap_or(0),
        recovered_at_ms: crate::tui::format::epoch_ms(&recovery["recoveredAt"]),
        restored,
        not_restored,
    }
}

/// The lines to show once the session runs again: what was put back, what
/// was not, and each statement the restart touched.
pub fn report_lines(found: &SessionQueries) -> Vec<String> {
    let mut lines = vec![headline(found.recovery.as_ref())];
    if let Some(recovery) = found.recovery.as_ref() {
        lines.extend(not_restored_lines(&recovery.not_restored));
    }
    lines.extend(found.queries.iter().filter_map(|query| {
        Some(format!(
            "  {}: {}",
            first_line(&query.statement),
            fate_text(query.fate)?
        ))
    }));
    lines
}

pub(crate) fn headline(recovery: Option<&Recovery>) -> String {
    let Some(recovery) = recovery else {
        return SESSION_BACK.to_string();
    };
    if !recovery.not_restored.is_empty() {
        return "Session restarted. Some of what was set in it could not be put back:".to_string();
    }
    let summary = recovery
        .restored
        .iter()
        .map(|(kind, count)| counted_kind(kind, *count))
        .collect::<Vec<_>>()
        .join(", ");
    if summary.is_empty() {
        SESSION_BACK.to_string()
    } else {
        format!("Session restarted. What was set in it is back: {summary}.")
    }
}

pub(crate) fn not_restored_lines(items: &[NotRestored]) -> Vec<String> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![NOT_RESTORED_HEADING.to_string()];
    lines.extend(items.iter().map(|item| {
        let label = capitalized(format!("{} {}", kind_name(&item.kind), item.name).trim());
        if item.reason.is_empty() {
            format!("  {label}")
        } else {
            format!("  {label}: {}", item.reason)
        }
    }));
    lines
}

/// What to say of a statement; nothing for one that simply still runs.
fn fate_text(fate: Fate) -> Option<&'static str> {
    match fate {
        Fate::Running => None,
        Fate::RanAgain => Some(RAN_AGAIN),
        Fate::RerunNeeded => Some(NOT_FINISHED),
        Fate::WriteSaved => Some(SAVED),
        Fate::WriteNotSaved => Some(NOT_SAVED),
        Fate::WriteUnknown => Some(UNKNOWN_WRITE),
    }
}

fn first_line(statement: &str) -> String {
    let first = statement.lines().next().unwrap_or_default();
    if statement.lines().nth(1).is_some() {
        format!("{first} …")
    } else {
        first.to_string()
    }
}

fn kind_name(kind: &str) -> String {
    match kind {
        "namespace" => "current database".into(),
        "setting" => "setting".into(),
        "variable" => "variable".into(),
        "temp_view" => "temporary view".into(),
        "global_temp_view" => "global temporary view".into(),
        "temp_function" => "temporary function".into(),
        other => other.replace('_', " "),
    }
}

fn counted_kind(kind: &str, count: u64) -> String {
    if kind == "namespace" {
        return format!("the {}", kind_name(kind));
    }
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {}{plural}", kind_name(kind))
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The provider's own test report (tests/test_lakehouse_query_recovery.py:422).
    fn provider_reply() -> Value {
        json!({
            "queries": [
                {"queryExecutionId": "a", "status": "RUNNING", "interrupted": false,
                 "interruption": null, "statement": "SELECT 1", "attempt": 1},
                {"queryExecutionId": "b", "status": "RUNNING", "interrupted": false,
                 "interruption": null, "statement": "SELECT 2", "attempt": 2},
                {"queryExecutionId": "c", "status": "FAILED", "interrupted": true,
                 "interruption": {"statementKind": "write", "committed": true},
                 "statement": "INSERT INTO t VALUES (1)", "statementKind": "write", "attempt": 1},
                {"queryExecutionId": "d", "status": "FAILED", "interrupted": true,
                 "interruption": {"statementKind": "write", "committed": false},
                 "statement": "DELETE FROM t", "statementKind": "write", "attempt": 1},
                {"queryExecutionId": "e", "status": "FAILED", "interrupted": true,
                 "interruption": {"statementKind": "write", "committed": null},
                 "statement": "UPDATE t SET a = 1", "statementKind": "write", "attempt": 1},
                {"queryExecutionId": "f", "status": "FAILED", "interrupted": true,
                 "interruption": {"statementKind": "read", "committed": null},
                 "statement": "SELECT 3\nFROM t", "statementKind": "read", "attempt": 1}
            ],
            "recovery": {
                "driverStartCount": 2,
                "recoveredAt": "2026-11-12T10:00:00+00:00",
                "restored": {"namespace": 1, "setting": 2, "variable": 3, "temp_view": 2,
                             "global_temp_view": 0, "temp_function": 1},
                "notRestored": [{"kind": "temp_view", "name": "v2", "reason": "Its table is gone."}]
            }
        })
    }

    #[test]
    fn statements_are_told_apart_by_what_the_restart_did() {
        let found = parse(&provider_reply());
        let fates: Vec<Fate> = found.queries.iter().map(|q| q.fate).collect();
        assert_eq!(
            fates,
            vec![
                Fate::Running,
                Fate::RanAgain,
                Fate::WriteSaved,
                Fate::WriteNotSaved,
                Fate::WriteUnknown,
                Fate::RerunNeeded,
            ]
        );
    }

    #[test]
    fn the_report_names_what_was_not_put_back_and_each_touched_statement() {
        let text = report_lines(&parse(&provider_reply())).join("\n");
        assert!(
            text.starts_with("Session restarted. Some of what"),
            "{text}"
        );
        assert!(
            text.contains("  Temporary view v2: Its table is gone."),
            "{text}"
        );
        assert!(text.contains("SELECT 2: ran again by itself"), "{text}");
        assert!(
            text.contains("INSERT INTO t VALUES (1): its changes were saved"),
            "{text}"
        );
        assert!(text.contains("DELETE FROM t: nothing was saved"), "{text}");
        assert!(
            text.contains("UPDATE t SET a = 1: it may have changed"),
            "{text}"
        );
        assert!(
            text.contains("SELECT 3 …: did not finish. Run it again."),
            "{text}"
        );
        assert!(
            !text.contains("SELECT 1"),
            "a plain running statement is not news: {text}"
        );
    }

    #[test]
    fn a_full_recovery_summarises_what_is_back() {
        let found = parse(&json!({
            "queries": [],
            "recovery": {"driverStartCount": 2, "restored": {"namespace": 1, "setting": 1, "temp_view": 2}, "notRestored": []}
        }));
        assert_eq!(
            report_lines(&found),
            vec!["Session restarted. What was set in it is back: the current database, 1 setting, 2 temporary views."]
        );
    }

    #[test]
    fn no_report_still_says_the_session_is_back() {
        let found = parse(&json!({"queries": [], "recovery": null}));
        assert_eq!(found.recovery, None);
        assert_eq!(report_lines(&found), vec![SESSION_BACK]);
    }
}
