//! `gz agents alerts`: an agent's alert rules (failure rate or spend over a
//! window), the email they send, the test email, the verified senders, and
//! governance alert email.
//!
//! Routes: agent builder lifecycle_api.py (`/v1/agents/{id}/alerts`,
//! `/alerts/test-email`, `/mail-senders`, `/governance-alert-email`); bodies
//! from lifecycle_schemas.py; called as the web app's agentUtils.js does
//! (`getAgentAlertRules` … `saveAgentGovernanceAlertEmail`).

use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::{
    AgentAlertsAction, AlertEmailArgs, AlertEmailEditArgs, AlertKind, AlertLimitArgs,
    AlertLimitEditArgs,
};
use crate::cmd::agent_api::{agent_path, joined, next_step, AGENTS};
use crate::cmd::{confirm, seg, Runtime};
use crate::output::{self, OutputFormat};

const RULE_COLUMNS: &[&str] = &[
    "id",
    "kind",
    "threshold",
    "window",
    "minRuns",
    "cooldown",
    "enabled",
    "emailTo",
    "emailCc",
    "emailFrom",
    "lastFiredAt",
    "lastEmail",
];
/// Above this a run-failures threshold is not a rate (`AgentAlertRuleCreate`).
const MAX_FAILURE_RATE: f64 = 1.0;
const PERCENT: f64 = 100.0;

pub async fn run(rt: &Runtime, action: &AgentAlertsAction) -> Result<()> {
    match action {
        AgentAlertsAction::List { id } => list(rt, id).await,
        AgentAlertsAction::Create {
            id,
            kind,
            limits,
            email,
        } => {
            let body = create_body(*kind, limits, email)?;
            let rule = send(rt, Method::POST, &agent_path(id, "/alerts"), body).await?;
            show_rule(rt, rule, "alert rule added")
        }
        AgentAlertsAction::Edit {
            id,
            rule,
            limits,
            enable,
            disable,
            email,
        } => {
            let body = edit_body(limits, enabled_flag(*enable, *disable), email)?;
            let path = rule_path(id, rule);
            let changed = send(rt, Method::PATCH, &path, body)
                .await
                .map_err(|err| next_step(err, 404, &list_hint(id)))?;
            show_rule(rt, changed, "alert rule changed")
        }
        AgentAlertsAction::Delete { id, rule, yes } => {
            confirm(*yes, &format!("Delete alert rule {rule}?"))?;
            rt.http
                .request_json(AGENTS, Method::DELETE, &rule_path(id, rule), &[], None)
                .await
                .map_err(|err| next_step(err, 404, &list_hint(id)))?;
            done(rt, &format!("alert rule {rule} deleted"))
        }
        AgentAlertsAction::TestEmail { id, to, cc, from } => {
            let body = json!({"emailTo": to, "emailCc": cc, "emailFrom": from});
            let sent = send(
                rt,
                Method::POST,
                &agent_path(id, "/alerts/test-email"),
                body,
            )
            .await
            .map_err(|err| next_step(err, 422, &senders_hint(id)))?;
            show_test_email(rt, sent)
        }
        AgentAlertsAction::Senders { id } => senders(rt, id).await,
        AgentAlertsAction::GovernanceEmail { id } => {
            let settings = get(rt, &agent_path(id, "/governance-alert-email")).await?;
            show_governance(rt, settings)
        }
        AgentAlertsAction::SetGovernanceEmail {
            id,
            on,
            off,
            cc,
            no_cc,
            from,
            clear_email_from,
        } => {
            let path = agent_path(id, "/governance-alert-email");
            let change = GovernanceChange {
                enabled: enabled_flag(*on, *off),
                cc: list_change(cc, *no_cc),
                from: sender_change(from.as_deref(), *clear_email_from),
            };
            if change.is_empty() {
                bail!("nothing to change: give --on, --off, --email-cc, --no-cc, --email-from or --clear-email-from");
            }
            let current = get(rt, &path).await?;
            let saved = send(rt, Method::PUT, &path, change.applied_to(&current))
                .await
                .map_err(|err| next_step(err, 422, &senders_hint(id)))?;
            if rt.format == OutputFormat::Table {
                output::success("governance alert email saved");
            }
            show_governance(rt, saved)
        }
    }
}

async fn get(rt: &Runtime, path: &str) -> Result<Value> {
    rt.http
        .request_json(AGENTS, Method::GET, path, &[], None)
        .await
}

async fn send(rt: &Runtime, method: Method, path: &str, body: Value) -> Result<Value> {
    rt.http
        .request_json(AGENTS, method, path, &[], Some(body))
        .await
}

fn rule_path(id: &str, rule: &str) -> String {
    agent_path(id, &format!("/alerts/{}", seg(rule)))
}

fn list_hint(id: &str) -> String {
    format!("See the agent's rules: gz agents alerts list {id}")
}

fn senders_hint(id: &str) -> String {
    format!("See the senders alert email may come from: gz agents alerts senders {id}")
}

/// `Some(true)` for the "on" flag, `Some(false)` for "off", else `None`
/// (clap refuses both at once).
fn enabled_flag(on: bool, off: bool) -> Option<bool> {
    match (on, off) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// A replacement list, `[]` when cleared, or `None` to keep the stored one.
fn list_change(items: &[String], clear: bool) -> Option<Vec<String>> {
    if clear {
        Some(Vec::new())
    } else if items.is_empty() {
        None
    } else {
        Some(items.to_vec())
    }
}

/// A new sender, `Some(None)` to remove it, or `None` to keep it.
fn sender_change(from: Option<&str>, clear: bool) -> Option<Option<String>> {
    if clear {
        Some(None)
    } else {
        from.map(|sender| Some(sender.to_string()))
    }
}

/// The `threshold` the API takes, as the text the web dialog sends: a rate
/// (`0.05`, or `5%` turned into one) or US dollars (`5`, `$5`).
fn threshold_value(text: &str, kind: Option<AlertKind>) -> Result<String> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        if kind == Some(AlertKind::Spend) {
            bail!("a spend threshold is in US dollars; drop the % (e.g. --threshold 25)");
        }
        let rate = positive_number(percent.trim(), text)? / PERCENT;
        if rate > MAX_FAILURE_RATE {
            bail!("a failure rate is at most 100%, got {text}");
        }
        return Ok(rate.to_string());
    }
    let amount = text.strip_prefix('$').unwrap_or(text).trim();
    let value = positive_number(amount, text)?;
    if kind == Some(AlertKind::RunFailures) && value > MAX_FAILURE_RATE {
        bail!("a run-failures threshold is a rate from 0 to 1; for {value}% write --threshold {value}%");
    }
    Ok(amount.to_string())
}

fn positive_number(number: &str, original: &str) -> Result<f64> {
    match number.parse::<f64>() {
        Ok(value) if value.is_finite() && value > 0.0 => Ok(value),
        _ => bail!("--threshold must be a number above 0, got '{original}'"),
    }
}

/// `AgentAlertRuleCreate` (lifecycle_schemas.py), as the web's AlertRuleDialog
/// sends it.
fn create_body(kind: AlertKind, limits: &AlertLimitArgs, email: &AlertEmailArgs) -> Result<Value> {
    let mut body = json!({
        "kind": kind.as_str(),
        "threshold": threshold_value(&limits.threshold, Some(kind))?,
        "windowMinutes": limits.window_minutes,
        "minRuns": limits.min_runs,
        "cooldownMinutes": limits.cooldown_minutes,
    });
    if !email.to.is_empty() {
        if email.from.is_none() {
            bail!("an emailed alert needs --email-from: a verified sender (see `gz agents alerts senders`)");
        }
        body["emailTo"] = json!(email.to);
        body["emailCc"] = json!(email.cc);
        body["emailFrom"] = json!(email.from);
    }
    Ok(body)
}

/// `AgentAlertRuleUpdate`: only the fields given; `emailTo: []` turns the
/// rule's email off and `emailFrom: null` removes the sender.
fn edit_body(
    limits: &AlertLimitEditArgs,
    enabled: Option<bool>,
    email: &AlertEmailEditArgs,
) -> Result<Value> {
    let mut body = Map::new();
    if let Some(threshold) = &limits.threshold {
        body.insert("threshold".into(), json!(threshold_value(threshold, None)?));
    }
    let numbers = [
        ("windowMinutes", limits.window_minutes),
        ("minRuns", limits.min_runs),
        ("cooldownMinutes", limits.cooldown_minutes),
    ];
    for (field, value) in numbers {
        if let Some(value) = value {
            body.insert(field.into(), json!(value));
        }
    }
    if let Some(enabled) = enabled {
        body.insert("enabled".into(), json!(enabled));
    }
    if let Some(to) = list_change(&email.to, email.no_email) {
        body.insert("emailTo".into(), json!(to));
    }
    if let Some(cc) = list_change(&email.cc, email.no_cc) {
        body.insert("emailCc".into(), json!(cc));
    }
    if let Some(from) = sender_change(email.from.as_deref(), email.clear_email_from) {
        body.insert("emailFrom".into(), json!(from));
    }
    if body.is_empty() {
        bail!("nothing to change: give at least one option (see `gz agents alerts edit --help`)");
    }
    Ok(Value::Object(body))
}

/// A governance email change; `None` keeps the stored value.
struct GovernanceChange {
    enabled: Option<bool>,
    cc: Option<Vec<String>>,
    from: Option<Option<String>>,
}

impl GovernanceChange {
    fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.cc.is_none() && self.from.is_none()
    }

    /// `GovernanceAlertEmailUpdate`, a whole replacement, built from the
    /// stored settings with this change applied (the web's dialog sends the
    /// same three fields).
    fn applied_to(&self, current: &Value) -> Value {
        let enabled = self
            .enabled
            .unwrap_or_else(|| current["enabled"].as_bool().unwrap_or(false));
        let cc = match &self.cc {
            Some(cc) => json!(cc),
            None => current.get("emailCc").cloned().unwrap_or_else(|| json!([])),
        };
        let from = match &self.from {
            Some(from) => json!(from),
            None => current.get("emailFrom").cloned().unwrap_or(Value::Null),
        };
        json!({"enabled": enabled, "emailCc": cc, "emailFrom": from})
    }
}

async fn list(rt: &Runtime, id: &str) -> Result<()> {
    let rules = get(rt, &agent_path(id, "/alerts")).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(rules).await;
    }
    let rows: Vec<Value> = rules["items"]
        .as_array()
        .map(|items| items.iter().map(rule_row).collect())
        .unwrap_or_default();
    if rows.is_empty() {
        output::info(&format!(
            "no alert rules · add one: gz agents alerts create {id} --kind run-failures --threshold 10%"
        ));
        return Ok(());
    }
    rt.show_columns(&Value::Array(rows), RULE_COLUMNS)
}

fn show_rule(rt: &Runtime, rule: Value, done_message: &str) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&rule, rt.format, rt.limit);
    }
    output::success(done_message);
    rt.show_columns(&Value::Array(vec![rule_row(&rule)]), RULE_COLUMNS)
}

/// A rule as one readable table row.
fn rule_row(rule: &Value) -> Value {
    let kind = rule["kind"].as_str().unwrap_or_default();
    json!({
        "id": rule["id"],
        "kind": kind,
        "threshold": rule["threshold"].as_f64().map(|value| threshold_text(kind, value)),
        "window": minutes_text(&rule["windowMinutes"]),
        "minRuns": rule["minRuns"],
        "cooldown": minutes_text(&rule["cooldownMinutes"]),
        "enabled": if rule["enabled"].as_bool() == Some(false) { "off" } else { "on" },
        "emailTo": joined(&rule["emailTo"]),
        "emailCc": joined(&rule["emailCc"]),
        "emailFrom": rule["emailFrom"],
        "lastFiredAt": rule["lastFiredAt"],
        "lastEmail": last_email_text(&rule["lastEmail"]),
    })
}

/// "≥ 5%" for a failure rate, "≥ $5.00" for spend: a rule fires once its
/// value reaches the threshold.
fn threshold_text(kind: &str, value: f64) -> String {
    if kind == AlertKind::Spend.as_str() {
        format!("≥ ${}", dollars(value))
    } else {
        let percent = (value * PERCENT * 1000.0).round() / 1000.0;
        format!("≥ {percent}%")
    }
}

/// Cents when the amount has no finer part, else as stored.
fn dollars(value: f64) -> String {
    let cents = value * PERCENT;
    if (cents - cents.round()).abs() < 1e-9 {
        format!("{value:.2}")
    } else {
        value.to_string()
    }
}

fn minutes_text(minutes: &Value) -> Option<String> {
    minutes.as_u64().map(|minutes| format!("{minutes} min"))
}

/// The newest mail of a rule (`{status, at, error}`), or `None` when it never
/// sent one.
fn last_email_text(last: &Value) -> Option<String> {
    let status = last["status"].as_str()?;
    let mut text = status.to_string();
    if let Some(at) = last["at"].as_str() {
        text.push_str(&format!(" {at}"));
    }
    if let Some(error) = last["error"].as_str().filter(|error| !error.is_empty()) {
        text.push_str(&format!(": {error}"));
    }
    Some(text)
}

fn done(rt: &Runtime, message: &str) -> Result<()> {
    if rt.format == OutputFormat::Table {
        output::success(message);
        return Ok(());
    }
    output::print_value(&json!({"ok": true}), rt.format, rt.limit)
}

/// The reply `{sentTo, recipients, messageId}` of a test email.
fn show_test_email(rt: &Runtime, sent: Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&sent, rt.format, rt.limit);
    }
    let to = sent["sentTo"].as_str().unwrap_or("your address");
    let recipients = sent["recipients"].as_u64().unwrap_or_default();
    output::success(&format!(
        "test email sent to you at {to}; the alert itself would reach {recipients} recipient{}",
        if recipients == 1 { "" } else { "s" }
    ));
    Ok(())
}

async fn senders(rt: &Runtime, id: &str) -> Result<()> {
    let listed = get(rt, &agent_path(id, "/mail-senders")).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    if listed["listAvailable"].as_bool() != Some(true) {
        output::warn("this site's verified senders can't be listed, so a sender can't be checked before an alert is sent");
        return Ok(());
    }
    let senders = listed["senders"].as_array().cloned().unwrap_or_default();
    let domains = joined(&listed["domains"]);
    if senders.is_empty() && domains == "—" {
        output::info("no verified senders on this site yet; ask an admin to verify one");
        return Ok(());
    }
    if !senders.is_empty() {
        rt.show_columns(&Value::Array(senders), &["email", "verified"])?;
    }
    if domains != "—" {
        println!("{} {domains}", output::dim("any address at:"));
    }
    Ok(())
}

/// `{enabled, emailCc, emailFrom, owner, lastEmail}` (services/mail.py
/// `_governance_email_view`).
fn show_governance(rt: &Runtime, settings: Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&settings, rt.format, rt.limit);
    }
    let enabled = settings["enabled"].as_bool() == Some(true);
    let row = json!({
        "enabled": if enabled { "on" } else { "off" },
        "owner": settings["owner"],
        "emailFrom": settings["emailFrom"],
        "emailCc": joined(&settings["emailCc"]),
        "lastEmail": last_email_text(&settings["lastEmail"]),
    });
    output::print_value(&row, rt.format, rt.limit)?;
    if enabled && settings["owner"].is_null() {
        output::warn("the agent has no accountable owner in its governance profile, so governance emails reach only the copies");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(threshold: &str) -> AlertLimitArgs {
        AlertLimitArgs {
            threshold: threshold.to_string(),
            window_minutes: 60,
            min_runs: 5,
            cooldown_minutes: 60,
        }
    }

    fn no_email() -> AlertEmailArgs {
        AlertEmailArgs {
            to: vec![],
            cc: vec![],
            from: None,
        }
    }

    fn edit_email() -> AlertEmailEditArgs {
        AlertEmailEditArgs {
            to: vec![],
            no_email: false,
            cc: vec![],
            no_cc: false,
            from: None,
            clear_email_from: false,
        }
    }

    fn no_limits() -> AlertLimitEditArgs {
        AlertLimitEditArgs {
            threshold: None,
            window_minutes: None,
            min_runs: None,
            cooldown_minutes: None,
        }
    }

    #[test]
    fn reads_rates_and_dollars() {
        let failures = Some(AlertKind::RunFailures);
        assert_eq!(threshold_value("5%", failures).unwrap(), "0.05");
        assert_eq!(threshold_value("0.25", failures).unwrap(), "0.25");
        assert!(threshold_value("5", failures)
            .unwrap_err()
            .to_string()
            .contains("5%"));
        assert!(threshold_value("120%", failures).is_err());
        let spend = Some(AlertKind::Spend);
        assert_eq!(threshold_value("$12.50", spend).unwrap(), "12.50");
        assert!(threshold_value("5%", spend).is_err());
        assert!(threshold_value("0", spend).is_err());
        assert!(threshold_value("abc", None).is_err());
    }

    #[test]
    fn a_rule_without_recipients_sends_no_email_fields() {
        let body = create_body(AlertKind::Spend, &limits("25"), &no_email()).unwrap();
        assert_eq!(
            body,
            json!({"kind": "spend", "threshold": "25", "windowMinutes": 60, "minRuns": 5, "cooldownMinutes": 60})
        );
    }

    #[test]
    fn an_emailed_rule_needs_a_sender() {
        let email = AlertEmailArgs {
            to: vec!["ops@acme.com".into()],
            cc: vec![],
            from: None,
        };
        let err = create_body(AlertKind::Spend, &limits("25"), &email).unwrap_err();
        assert!(err.to_string().contains("--email-from"));
    }

    #[test]
    fn edits_send_only_what_changes() {
        let mut email = edit_email();
        email.no_email = true;
        email.clear_email_from = true;
        let mut limits = no_limits();
        limits.min_runs = Some(10);
        let body = edit_body(&limits, Some(false), &email).unwrap();
        assert_eq!(
            body,
            json!({"minRuns": 10, "enabled": false, "emailTo": [], "emailFrom": null})
        );
        assert!(edit_body(&no_limits(), None, &edit_email()).is_err());
    }

    #[test]
    fn governance_changes_keep_what_is_not_given() {
        let current =
            json!({"enabled": true, "emailCc": ["a@x.io"], "emailFrom": "gz@x.io", "owner": "kim"});
        let change = GovernanceChange {
            enabled: Some(false),
            cc: None,
            from: None,
        };
        assert_eq!(
            change.applied_to(&current),
            json!({"enabled": false, "emailCc": ["a@x.io"], "emailFrom": "gz@x.io"})
        );
        let clear = GovernanceChange {
            enabled: None,
            cc: Some(vec![]),
            from: Some(None),
        };
        assert_eq!(
            clear.applied_to(&current),
            json!({"enabled": true, "emailCc": [], "emailFrom": null})
        );
    }

    #[test]
    fn rows_read_like_the_alerts_card() {
        let row = rule_row(&json!({
            "id": "r1", "kind": "run_failures", "threshold": 0.05, "windowMinutes": 60,
            "minRuns": 5, "cooldownMinutes": 120, "enabled": true,
            "emailTo": ["ops@acme.com", "kim"], "emailCc": [], "emailFrom": "gz@acme.com",
            "lastEmail": {"status": "failed", "at": "2026-12-01T10:00:00Z", "error": "bounced"}
        }));
        assert_eq!(row["threshold"], "≥ 5%");
        assert_eq!(row["window"], "60 min");
        assert_eq!(row["cooldown"], "120 min");
        assert_eq!(row["emailTo"], "ops@acme.com, kim");
        assert_eq!(row["lastEmail"], "failed 2026-12-01T10:00:00Z: bounced");
        assert_eq!(threshold_text("spend", 5.0), "≥ $5.00");
        assert_eq!(threshold_text("spend", 0.125), "≥ $0.125");
    }
}
