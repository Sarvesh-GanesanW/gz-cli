//! What to tell the user about a session's last driver restart when gz
//! first shows the session (the shell's start on a kept session, the TUI's
//! SQL view) or watched it come back, as the web editor decides
//! (ground-zero pages/lakehouse/TabsContainer/lakehouseRecoveryModel.js
//! `sessionRecoveryNews`, useLakehouseSessionRecovery.js):
//!
//! - a restart gz watched is always reported;
//! - one found on first look is reported when it is under ten minutes old,
//!   or when something was not put back, however old;
//! - a restart already acknowledged is not reported again. One that put
//!   everything back is acknowledged by being reported; one that did not
//!   stays until dismissed (`\dismiss` in the shell, `d` in the TUI).
//!
//! Acknowledged restarts are kept per session id in
//! `sql_restarts_seen.json` beside the config, for 30 days like the web's.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::sql::recovery::{self, Recovery, SessionQueries};

/// A restart older than this is no longer news to a first look
/// (`RECENT_RECOVERY_MS`).
pub const RECENT_RECOVERY_MS: i64 = 10 * 60 * 1000;
/// Longer than any session lives (`SEEN_RESTART_TTL_MS`).
const SEEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const SEEN_FILE: &str = "sql_restarts_seen.json";
const SESSION_BACK: &str = "Session restarted. It is running again.";

/// What to say, and whether it waits to be dismissed.
#[derive(Debug, Clone, PartialEq)]
pub struct News {
    pub lines: Vec<String>,
    /// The restart's driver start count when its not-restored list must be
    /// dismissed before it stops showing.
    pub pending_dismissal: Option<u64>,
}

/// The news of `recovery`, or `None` when there is nothing new.
pub fn news(
    recovery: Option<&Recovery>,
    came_back: bool,
    seen_start_count: Option<u64>,
    now_ms: i64,
) -> Option<News> {
    let Some(recovery) = recovery else {
        return came_back.then(|| News {
            lines: vec![SESSION_BACK.to_string()],
            pending_dismissal: None,
        });
    };
    if seen_start_count.is_some_and(|seen| seen >= recovery.driver_start_count) {
        return None;
    }
    let is_recent = recovery
        .recovered_at_ms
        .is_some_and(|at| now_ms - at <= RECENT_RECOVERY_MS);
    let has_not_restored = !recovery.not_restored.is_empty();
    if !came_back && !is_recent && !has_not_restored {
        return None;
    }
    let mut lines = vec![recovery::headline(Some(recovery))];
    lines.extend(recovery::not_restored_lines(&recovery.not_restored));
    Some(News {
        lines,
        pending_dismissal: has_not_restored.then_some(recovery.driver_start_count),
    })
}

/// The news of what `session` answered, acknowledging a restart that put
/// everything back. `came_back` adds what the restart did to each
/// statement, as the shell reports a restart it watched.
pub fn report(
    store: &SeenStore,
    session: &str,
    found: &SessionQueries,
    came_back: bool,
    now_ms: i64,
) -> Option<News> {
    let told = told(found, came_back, store.seen(session), now_ms)?;
    if let (None, Some(recovery)) = (told.pending_dismissal, found.recovery.as_ref()) {
        // Best effort: unsaved, the restart is only reported once more.
        let _ = store.acknowledge(session, recovery.driver_start_count, now_ms);
    }
    Some(told)
}

/// [`news`] of what the session answered; a restart gz watched also says
/// what it did to each statement.
pub fn told(
    found: &SessionQueries,
    came_back: bool,
    seen_start_count: Option<u64>,
    now_ms: i64,
) -> Option<News> {
    let mut told = news(found.recovery.as_ref(), came_back, seen_start_count, now_ms)?;
    if came_back {
        told.lines = recovery::report_lines(found);
    }
    Some(told)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    #[serde(rename = "startCount")]
    start_count: u64,
    #[serde(rename = "atMs")]
    at_ms: i64,
}

/// Restarts acknowledged on this machine, by session id.
#[derive(Debug, Clone)]
pub struct SeenStore {
    path: Option<PathBuf>,
}

impl SeenStore {
    /// The store beside gz's config file.
    pub fn beside_config() -> Self {
        let path = crate::config::config_path()
            .ok()
            .and_then(|config| Some(config.parent()?.join(SEEN_FILE)));
        Self { path }
    }

    #[cfg(test)]
    pub fn at(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn read(&self) -> BTreeMap<String, Seen> {
        self.path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// The last restart of `session` already acknowledged.
    pub fn seen(&self, session: &str) -> Option<u64> {
        self.read().get(session).map(|seen| seen.start_count)
    }

    /// Marks `session`'s restart `start_count` as told, dropping entries
    /// past their 30 days.
    pub fn acknowledge(&self, session: &str, start_count: u64, now_ms: i64) -> Result<()> {
        let path = self
            .path
            .as_ref()
            .context("no config folder to keep acknowledged restarts in")?;
        let mut all = self.read();
        all.retain(|_, seen| now_ms - seen.at_ms <= SEEN_TTL_MS);
        all.insert(
            session.to_string(),
            Seen {
                start_count,
                at_ms: now_ms,
            },
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(&all)?;
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_765_000_000_000;

    fn found(minutes_ago: i64, not_restored: bool) -> SessionQueries {
        let at = crate::tui::format::iso8601_utc(NOW - minutes_ago * 60 * 1000);
        let missing = if not_restored {
            json!([{"kind": "temp_view", "name": "recent_orders",
                    "reason": "The table it reads no longer exists."}])
        } else {
            json!([])
        };
        recovery::parse(&json!({
            "queries": [],
            "recovery": {"driverStartCount": 2, "recoveredAt": at,
                         "restored": {"setting": 1}, "notRestored": missing}
        }))
    }

    fn store(name: &str) -> SeenStore {
        let dir =
            std::env::temp_dir().join(format!("gz-restart-news-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        SeenStore::at(dir.join(SEEN_FILE))
    }

    #[test]
    fn a_first_look_reports_only_a_recent_restart() {
        let recent = found(9, false);
        let told = news(recent.recovery.as_ref(), false, None, NOW).unwrap();
        assert_eq!(
            told.lines,
            vec!["Session restarted. What was set in it is back: 1 setting."]
        );
        assert_eq!(told.pending_dismissal, None);
        let old = found(11, false);
        assert_eq!(news(old.recovery.as_ref(), false, None, NOW), None);
        assert!(
            news(old.recovery.as_ref(), true, None, NOW).is_some(),
            "a watched restart is always news"
        );
    }

    #[test]
    fn what_was_not_put_back_is_reported_however_old_until_dismissed() {
        let old = found(600, true);
        let told = news(old.recovery.as_ref(), false, None, NOW).unwrap();
        assert_eq!(
            told.lines,
            vec![
                "Session restarted. Some of what was set in it could not be put back:",
                "After the session restarted, these could not be put back. Set them again if you need them:",
                "  Temporary view recent_orders: The table it reads no longer exists.",
            ]
        );
        assert_eq!(told.pending_dismissal, Some(2));
        assert_eq!(news(old.recovery.as_ref(), false, Some(2), NOW), None);
    }

    #[test]
    fn without_a_report_only_a_watched_restart_is_news() {
        assert_eq!(news(None, false, None, NOW), None);
        assert_eq!(
            news(None, true, None, NOW).unwrap().lines,
            vec![SESSION_BACK]
        );
    }

    #[test]
    fn a_complete_restart_is_acknowledged_once_reported() {
        let store = store("ack");
        let recent = found(1, false);
        assert!(report(&store, "s1", &recent, false, NOW).is_some());
        assert_eq!(store.seen("s1"), Some(2));
        assert_eq!(report(&store, "s1", &recent, false, NOW), None);
        let missing = found(1, true);
        assert!(report(&store, "s2", &missing, false, NOW).is_some());
        assert_eq!(store.seen("s2"), None, "waits for \\dismiss");
        store.acknowledge("s2", 2, NOW).unwrap();
        assert_eq!(report(&store, "s2", &missing, false, NOW), None);
    }

    #[test]
    fn old_acknowledgements_are_dropped() {
        let store = store("ttl");
        store.acknowledge("old", 1, NOW - SEEN_TTL_MS - 1).unwrap();
        store.acknowledge("new", 3, NOW).unwrap();
        assert_eq!(store.seen("old"), None);
        assert_eq!(store.seen("new"), Some(3));
    }
}
