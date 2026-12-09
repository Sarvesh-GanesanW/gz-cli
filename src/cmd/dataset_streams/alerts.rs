//! Stream alert rules as `--rule` flags, merged over what is saved, and held
//! to the provider's rules (etl-provider utils/dataset_streams/
//! alert_settings.py:60-160, alert_routes.py:160-215; web utils/
//! datasetStreamJobs.js:153-198).

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

pub const KINDS: [&str; 5] = [
    "failed",
    "needs_attention",
    "stale_stats",
    "lag",
    "no_records",
];
const MAX_FOR_MINUTES: u64 = 1440;
const MAX_RECIPIENTS: usize = 50;

/// One `--rule KIND=on|off[,seconds=N][,records=N][,minutes=N]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuleChange {
    pub kind: String,
    pub enabled: bool,
    pub seconds: Option<u64>,
    pub records: Option<u64>,
    pub minutes: Option<u64>,
}

pub fn parse_rule(text: &str) -> Result<RuleChange> {
    let mut parts = text.split(',');
    let head = parts.next().unwrap_or_default();
    let (kind, state) = head
        .split_once('=')
        .with_context(|| format!("--rule {text}: start with KIND=on or KIND=off"))?;
    let kind = kind.trim().to_lowercase().replace('-', "_");
    if !KINDS.contains(&kind.as_str()) {
        bail!("--rule {text}: the kind is one of {}", KINDS.join(", "));
    }
    let enabled = match state.trim() {
        "on" => true,
        "off" => false,
        other => bail!("--rule {text}: '{other}' is not on or off"),
    };
    let mut change = RuleChange {
        kind,
        enabled,
        ..RuleChange::default()
    };
    for option in parts {
        let (name, value) = option.split_once('=').with_context(|| {
            format!("--rule {text}: options are seconds=N, records=N, minutes=N")
        })?;
        let value: u64 = value
            .trim()
            .parse()
            .ok()
            .filter(|n| *n >= 1)
            .with_context(|| format!("--rule {text}: {name} takes a whole number from 1"))?;
        match name.trim() {
            "seconds" => change.seconds = Some(value),
            "records" => change.records = Some(value),
            "minutes" => change.minutes = Some(value),
            other => bail!("--rule {text}: unknown option '{other}' (seconds, records, minutes)"),
        }
    }
    Ok(change)
}

/// The saved rule of `kind`, else the site's default for it.
fn current_rule<'a>(settings: &'a Value, kind: &str) -> Option<&'a Value> {
    let of_kind = |rules: &'a Value| {
        rules
            .as_array()
            .into_iter()
            .flatten()
            .find(|rule| rule["kind"] == json!(kind))
    };
    of_kind(&settings["rules"]).or_else(|| of_kind(&settings["defaults"]["rules"]))
}

/// The rule a save sends: the change over the saved or default rule, with
/// only the fields the provider takes for its kind.
pub fn merged_rule(settings: &Value, change: &RuleChange) -> Result<Value> {
    let current = current_rule(settings, &change.kind)
        .cloned()
        .unwrap_or(Value::Null);
    let pick = |given: Option<u64>, key: &str| given.or_else(|| current[key].as_u64());
    let mut rule = Map::new();
    rule.insert("kind".into(), json!(change.kind));
    rule.insert("enabled".into(), json!(change.enabled));
    let kind = change.kind.as_str();
    if kind == "lag" {
        let seconds = pick(change.seconds, "thresholdSeconds");
        let records = pick(change.records, "thresholdRecords");
        if seconds.is_none() && records.is_none() {
            bail!("the lag rule needs seconds=N or records=N");
        }
        if let Some(seconds) = seconds {
            rule.insert("thresholdSeconds".into(), json!(seconds));
        }
        if let Some(records) = records {
            rule.insert("thresholdRecords".into(), json!(records));
        }
    } else if change.seconds.is_some() || change.records.is_some() {
        bail!("the {kind} rule takes no seconds= or records=");
    }
    if kind == "lag" || kind == "no_records" {
        let minutes = pick(change.minutes, "forMinutes")
            .with_context(|| format!("the {kind} rule needs minutes=N"))?;
        if minutes > MAX_FOR_MINUTES {
            bail!("the {kind} rule's minutes is 1 to {MAX_FOR_MINUTES}");
        }
        rule.insert("forMinutes".into(), json!(minutes));
    } else if change.minutes.is_some() {
        bail!("the {kind} rule takes no minutes=");
    }
    Ok(Value::Object(rule))
}

/// The recipients a save or test sends: the given ones, else the saved
/// ones, else the site's defaults.
pub fn recipients(settings: &Value, given: &[String]) -> Result<Vec<String>> {
    let chosen: Vec<String> = if !given.is_empty() {
        given.iter().map(|r| r.trim().to_string()).collect()
    } else {
        [&settings["recipients"], &settings["defaults"]["recipients"]]
            .iter()
            .map(|list| strings(list))
            .find(|list| !list.is_empty())
            .unwrap_or_default()
    };
    if chosen.is_empty() {
        bail!("give at least one --recipient");
    }
    if chosen.len() > MAX_RECIPIENTS {
        bail!("give at most {MAX_RECIPIENTS} recipients");
    }
    let invalid: Vec<&String> = chosen.iter().filter(|r| !looks_like_email(r)).collect();
    if !invalid.is_empty() {
        bail!(
            "these recipients are not email addresses: {}",
            invalid
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(chosen)
}

/// The sender: the given one, else the saved one.
pub fn sender(settings: &Value, given: Option<&str>, dataset: i64) -> Result<String> {
    let chosen = given
        .map(str::trim)
        .or_else(|| settings["sender"].as_str())
        .filter(|s| !s.is_empty())
        .with_context(|| {
            format!("no sender is saved; pass --sender (see `gz datasets streams alerts senders {dataset}`)")
        })?;
    if !looks_like_email(chosen) {
        bail!("--sender {chosen} is not an email address");
    }
    Ok(chosen.to_string())
}

fn strings(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

fn looks_like_email(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && !text.contains(char::is_whitespace)
}

/// One row per rule kind: saved, else the default, and its open alert.
pub fn rule_rows(settings: &Value) -> Vec<Value> {
    KINDS
        .iter()
        .filter_map(|kind| {
            let saved = settings["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|rule| rule["kind"] == json!(kind));
            let rule = saved.or_else(|| current_rule(settings, kind))?;
            Some(json!({
                "kind": kind,
                "enabled": rule["enabled"],
                "seconds": rule["thresholdSeconds"],
                "records": rule["thresholdRecords"],
                "minutes": rule["forMinutes"],
                "saved": saved.is_some(),
                "openAlert": rule["openIncidentState"],
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Value {
        json!({"rules": [{"kind": "lag", "enabled": true, "thresholdSeconds": 30,
                          "thresholdRecords": null, "forMinutes": 2}],
               "recipients": [], "sender": null,
               "defaults": {"rules": [
                    {"kind": "no_records", "enabled": false, "forMinutes": 10},
                    {"kind": "failed", "enabled": true}],
                   "recipients": ["alice@tenant.example"]}})
    }

    #[test]
    fn a_rule_change_keeps_what_it_leaves_out() {
        let lag = merged_rule(&settings(), &parse_rule("lag=on,records=500").unwrap()).unwrap();
        assert_eq!(
            lag,
            json!({"kind": "lag", "enabled": true, "thresholdSeconds": 30,
                               "thresholdRecords": 500, "forMinutes": 2})
        );
        let quiet = merged_rule(&settings(), &parse_rule("no-records=on").unwrap()).unwrap();
        assert_eq!(
            quiet,
            json!({"kind": "no_records", "enabled": true, "forMinutes": 10})
        );
        let failed = merged_rule(&settings(), &parse_rule("failed=off").unwrap()).unwrap();
        assert_eq!(failed, json!({"kind": "failed", "enabled": false}));
    }

    #[test]
    fn rules_are_held_to_the_providers_limits() {
        assert!(merged_rule(&settings(), &parse_rule("failed=on,minutes=3").unwrap()).is_err());
        assert!(merged_rule(&settings(), &parse_rule("lag=on,minutes=1441").unwrap()).is_err());
        assert!(parse_rule("lag=maybe").is_err());
        assert!(parse_rule("slow=on").is_err());
        assert!(parse_rule("lag=on,seconds=0").is_err());
    }

    #[test]
    fn recipients_and_sender_fall_back_to_what_is_saved() {
        assert_eq!(
            recipients(&settings(), &[]).unwrap(),
            ["alice@tenant.example"]
        );
        assert!(recipients(&settings(), &["not-mail".into()]).is_err());
        let err = sender(&settings(), None, 41).unwrap_err();
        assert!(err.to_string().contains("alerts senders 41"), "{err}");
    }
}
