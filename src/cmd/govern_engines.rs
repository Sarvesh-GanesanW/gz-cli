//! `gz govern engines`: the site's engine registry, a deny list of the
//! clients that may read the lakehouse through its Iceberg REST catalog.
//!
//! Verified contracts (iceberg-provider app_routes/governance_admin.py:104-140,
//! utils/governance_admin.py:66-120; web lakehouseGovernanceUtils.js:6-25):
//! - `GET /lakehouse/governance/engines` → `{status, response: {engines: [{engineName,
//!   enabled, reason, updatedBy, updatedAt}]}}`
//! - `PUT /lakehouse/governance/engines/<engineName>` with `{enabled: bool, reason: str|null}`
//!   (reason at most 1000 characters) → the saved engine
//! - `DELETE /lakehouse/governance/engines/<engineName>` → `{engineName, deleted}`;
//!   404 when the engine has no rule
//!
//! Every route needs the site's Admin group (403 otherwise). The catalog
//! compares the rule's name, case included, with the client's User-Agent
//! before the first slash (rest_catalog/operations.py:45-48, auth.py:144-151).

use anyhow::Result;
use clap::{Args, Subcommand};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::Confirm;
use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};

const SVC: &str = "lakehouse";
const ENGINES: &str = "/lakehouse/governance/engines";
/// The provider's limit on `reason` (governance_admin.py `_MAX_TEXT`).
const MAX_REASON_CHARS: usize = 1000;
const LIST_HINT: &str = "List the rules with: gz govern engines list";

#[derive(Args, Debug)]
#[command(
    about = "Block or allow query engines on the lakehouse catalog (site admins)",
    long_about = "Engines are the clients that read the lakehouse through its Iceberg REST \
catalog, such as Spark through its Iceberg client. The registry is a deny list: an engine with no rule \
is allowed, a rule either blocks it or allows it explicitly, and one rule covers every \
warehouse of this site.\n\n\
An engine's name is the first part of the client's User-Agent, before the slash \
(Spark's Iceberg client sends `ApacheIceberg/<version>`). The catalog compares it exactly, \
case included.\n\n\
Every command here needs the site's Admin group."
)]
pub struct EnginesArgs {
    #[command(subcommand)]
    pub action: EnginesAction,
}

#[derive(Subcommand, Debug)]
pub enum EnginesAction {
    #[command(
        about = "Engines with a rule (an engine not listed is allowed)",
        visible_alias = "ls"
    )]
    List,
    #[command(
        about = "Block an engine: the catalog refuses its requests on every warehouse",
        long_about = "Blocks an engine on every warehouse of this site. The catalog then \
answers its requests with 403 \"Engine '<name>' is disabled in the registry\". Saving \
replaces any earlier rule for the engine, reason included."
    )]
    Block {
        #[command(flatten)]
        rule: RuleArgs,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(
        about = "Allow an engine with an explicit rule (it replaces a block)",
        long_about = "Saves a rule that allows the engine, replacing a block and its reason. \
An engine with no rule is allowed too; use `remove` to drop the rule instead."
    )]
    Allow {
        #[command(flatten)]
        rule: RuleArgs,
    },
    #[command(
        about = "Remove an engine's rule, which allows the engine again",
        visible_alias = "rm"
    )]
    Remove {
        #[arg(help = "The engine name exactly as its rule has it (see `gz govern engines list`)")]
        engine: String,
        #[command(flatten)]
        confirm: Confirm,
    },
}

#[derive(Args, Debug)]
pub struct RuleArgs {
    #[arg(help = "Engine name: the client's User-Agent before the slash, case included")]
    pub engine: String,
    #[arg(long, help = "Why (at most 1000 characters); shown in the rule list")]
    pub reason: Option<String>,
}

pub async fn run(rt: &Runtime, args: &EnginesArgs) -> Result<()> {
    match &args.action {
        EnginesAction::List => list(rt).await,
        EnginesAction::Block { rule, confirm } => {
            let rule = Rule::checked(rule, false)?;
            crate::cmd::confirm(
                confirm.yes,
                &format!(
                    "Block engine {} on every warehouse of this site? Its clients lose catalog access at once.",
                    rule.engine
                ),
            )?;
            save(rt, &rule).await
        }
        EnginesAction::Allow { rule } => save(rt, &Rule::checked(rule, true)?).await,
        EnginesAction::Remove { engine, confirm } => {
            let engine = checked_name(engine)?;
            crate::cmd::confirm(
                confirm.yes,
                &format!("Remove the rule for engine {engine}? The engine is allowed again."),
            )?;
            remove(rt, &engine).await
        }
    }
}

/// A rule ready to send: a usable name and a reason within the limit.
#[derive(Debug, PartialEq)]
struct Rule {
    engine: String,
    enabled: bool,
    reason: Option<String>,
}

impl Rule {
    fn checked(args: &RuleArgs, enabled: bool) -> Result<Self> {
        let reason = args
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if let Some(text) = reason {
            let chars = text.chars().count();
            if chars > MAX_REASON_CHARS {
                anyhow::bail!(
                    "--reason is {chars} characters; the lakehouse keeps at most {MAX_REASON_CHARS}"
                );
            }
        }
        Ok(Self {
            engine: checked_name(&args.engine)?,
            enabled,
            reason: reason.map(str::to_string),
        })
    }

    /// The PUT body, as the web's `setEngine` sends it.
    fn body(&self) -> Value {
        json!({"enabled": self.enabled, "reason": self.reason})
    }
}

/// The catalog matches the User-Agent before its first slash, so a name
/// with a slash (or no name) could never match a client.
fn checked_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() {
        anyhow::bail!("give the engine name, e.g. ApacheIceberg");
    }
    if name.contains('/') {
        anyhow::bail!(
            "'{name}' has a slash; an engine name is the part of the User-Agent before the slash (e.g. ApacheIceberg for ApacheIceberg/1.5.0)"
        );
    }
    Ok(name.to_string())
}

fn engine_path(engine: &str) -> String {
    format!("{ENGINES}/{}", seg(engine))
}

async fn list(rt: &Runtime) -> Result<()> {
    let reply = rt
        .http
        .request_json(SVC, Method::GET, ENGINES, &[], None)
        .await
        .map_err(|err| explain(err, None))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    let rows = list_rows(&reply);
    if rows.as_array().is_none_or(Vec::is_empty) {
        output::info("No engine has a rule, so every engine is allowed.");
        output::info("Block one with: gz govern engines block <engine> --reason \"…\"");
        return Ok(());
    }
    rt.show_columns(
        &rows,
        &["engine", "access", "reason", "changedBy", "changedAt"],
    )
}

async fn save(rt: &Runtime, rule: &Rule) -> Result<()> {
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::PUT,
            &engine_path(&rule.engine),
            &[],
            Some(rule.body()),
        )
        .await
        .map_err(|err| explain(err, Some(&rule.engine)))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    let verb = if rule.enabled { "allowed" } else { "blocked" };
    output::success(&format!(
        "Engine {} is {verb} on every warehouse of this site",
        rule.engine
    ));
    rt.show_columns(
        &Value::Array(vec![row(&reply["response"])]),
        &["engine", "access", "reason", "changedBy", "changedAt"],
    )
}

async fn remove(rt: &Runtime, engine: &str) -> Result<()> {
    let reply = rt
        .http
        .request_json(SVC, Method::DELETE, &engine_path(engine), &[], None)
        .await
        .map_err(|err| explain(err, Some(engine)))?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&reply, rt.format, rt.limit);
    }
    output::success(&format!(
        "Removed the rule for engine {engine}; it is allowed again"
    ));
    Ok(())
}

/// One display row per rule, named as the web's engine list heads them.
fn row(engine: &Value) -> Value {
    let access = if engine["enabled"].as_bool() == Some(true) {
        "allowed"
    } else {
        "blocked"
    };
    json!({
        "engine": engine["engineName"],
        "access": access,
        "reason": engine["reason"],
        "changedBy": engine["updatedBy"],
        "changedAt": engine["updatedAt"],
    })
}

fn list_rows(reply: &Value) -> Value {
    let engines = reply["response"]["engines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    Value::Array(engines.iter().map(row).collect())
}

/// Adds what to do next to the failures an engine command can meet.
fn explain(err: anyhow::Error, engine: Option<&str>) -> anyhow::Error {
    let said = crate::http::readable_error(&format!("{err:#}"));
    if said.starts_with("HTTP 403") {
        return anyhow::anyhow!(
            "{said}\nEngine rules are for site admins (the site's Admin group); ask an admin to change them."
        );
    }
    match engine {
        Some(engine) if said.starts_with("HTTP 404") => anyhow::anyhow!(
            "{said}\nEngine {engine} has no rule, so it is already allowed. Names match exactly, case included. {LIST_HINT}"
        ),
        _ => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(engine: &str, reason: Option<&str>) -> RuleArgs {
        RuleArgs {
            engine: engine.to_string(),
            reason: reason.map(str::to_string),
        }
    }

    #[test]
    fn a_block_sends_enabled_false_with_the_reason() {
        let body = Rule::checked(&rule(" Trino ", Some(" audit ")), false)
            .unwrap()
            .body();
        assert_eq!(body, json!({"enabled": false, "reason": "audit"}));
    }

    #[test]
    fn no_reason_is_sent_as_null_like_the_web() {
        let saved = Rule::checked(&rule("Trino", Some("  ")), true).unwrap();
        assert_eq!(saved.body(), json!({"enabled": true, "reason": null}));
    }

    #[test]
    fn the_name_keeps_its_case_because_the_catalog_compares_it_exactly() {
        assert_eq!(checked_name("ApacheIceberg").unwrap(), "ApacheIceberg");
    }

    #[test]
    fn a_name_with_a_slash_could_never_match_and_is_refused() {
        let err = checked_name("ApacheIceberg/1.5.0").unwrap_err().to_string();
        assert!(err.contains("before the slash"), "{err}");
        assert!(checked_name("  ").is_err());
    }

    #[test]
    fn a_reason_over_the_provider_limit_is_refused_before_sending() {
        let long = "x".repeat(MAX_REASON_CHARS + 1);
        let err = Rule::checked(&rule("Trino", Some(&long)), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("at most 1000"), "{err}");
    }

    #[test]
    fn rows_say_blocked_or_allowed() {
        let reply = json!({"status": 200, "response": {"engines": [
            {"engineName": "Trino", "enabled": false, "reason": "audit",
             "updatedBy": "root", "updatedAt": "2026-12-01T00:00:00+00:00"},
            {"engineName": "ApacheIceberg", "enabled": true, "reason": null,
             "updatedBy": "root", "updatedAt": null}
        ]}});
        let rows = list_rows(&reply);
        assert_eq!(rows[0]["access"], "blocked");
        assert_eq!(rows[0]["changedBy"], "root");
        assert_eq!(rows[1]["access"], "allowed");
    }

    #[test]
    fn a_403_says_only_site_admins_manage_engines() {
        let err = anyhow::anyhow!(
            "GET https://x/lakehouse/governance/engines → HTTP 403 Forbidden: Only a site admin can manage this."
        );
        let said = explain(err, None).to_string();
        assert!(
            said.starts_with("HTTP 403 Forbidden: Only a site admin"),
            "{said}"
        );
        assert!(said.contains("Admin group"), "{said}");
    }

    #[test]
    fn a_404_on_remove_says_the_engine_has_no_rule() {
        let err = anyhow::anyhow!(
            "DELETE https://x/lakehouse/governance/engines/trino → HTTP 404 Not Found: Engine is not in the registry"
        );
        let said = explain(err, Some("trino")).to_string();
        assert!(said.contains("already allowed"), "{said}");
        assert!(said.contains("gz govern engines list"), "{said}");
    }
}
