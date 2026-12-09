//! Small pieces shared by the agent lifecycle commands (alerts, versions,
//! external access): the agent builder path of an agent, and server errors
//! turned into ones that say what to do next.

use anyhow::anyhow;

use crate::cmd::seg;

/// The agent builder's service name in gz's config.
pub(crate) const AGENTS: &str = "agents";

/// `/v1/agents/{id}{rest}`, the id percent-encoded.
pub(crate) fn agent_path(id: &str, rest: &str) -> String {
    format!("/v1/agents/{}{rest}", seg(id))
}

/// `err` with `next` added when the server answered `status`; any other
/// failure is returned unchanged.
pub(crate) fn next_step(err: anyhow::Error, status: u16, next: &str) -> anyhow::Error {
    let readable = crate::http::readable_error(&format!("{err:#}"));
    if readable.starts_with(&format!("HTTP {status} ")) {
        anyhow!("{readable}\n{next}")
    } else {
        err
    }
}

/// One line per item, or `—` for none, for a table cell.
pub(crate) fn joined(items: &serde_json::Value) -> String {
    let names: Vec<&str> = items
        .as_array()
        .map(|list| list.iter().filter_map(|item| item.as_str()).collect())
        .unwrap_or_default();
    if names.is_empty() {
        "—".to_string()
    } else {
        names.join(", ")
    }
}

/// `KEY=VALUE` flags as a JSON object of tags.
pub(crate) fn tag_map(pairs: &[String]) -> anyhow::Result<serde_json::Value> {
    let mut tags = serde_json::Map::new();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .filter(|(key, _)| !key.trim().is_empty())
            .ok_or_else(|| anyhow!("--tag must be KEY=VALUE, got '{pair}'"))?;
        tags.insert(key.trim().to_string(), serde_json::json!(value));
    }
    Ok(serde_json::Value::Object(tags))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn adds_the_next_step_only_for_the_named_status() {
        let missing = anyhow!(
            "GET https://x/v1/agents/a/alerts/r → HTTP 404 Not Found: Alert rule not found"
        );
        let hinted = next_step(missing, 404, "List them: gz agents alerts list a");
        assert_eq!(
            hinted.to_string(),
            "HTTP 404 Not Found: Alert rule not found\nList them: gz agents alerts list a"
        );
        let other = anyhow!("GET https://x → HTTP 500 Internal Server Error: boom");
        assert!(next_step(other, 404, "nope")
            .to_string()
            .contains("HTTP 500"));
    }

    #[test]
    fn reads_tags() {
        let tags = tag_map(&["team=ops".to_string(), "note=a=b".to_string()]).unwrap();
        assert_eq!(tags, json!({"team": "ops", "note": "a=b"}));
        assert!(tag_map(&["oops".to_string()]).is_err());
        assert!(tag_map(&["=x".to_string()]).is_err());
    }

    #[test]
    fn joins_lists_for_cells() {
        assert_eq!(joined(&json!(["a", "b"])), "a, b");
        assert_eq!(joined(&json!([])), "—");
        assert_eq!(joined(&json!(null)), "—");
    }
}
