//! `gz admin sites`: list, add and disable sites, as the admin console's
//! Sites page does (web pages/accessManager/AdminSites.js with
//! Utils/adminUtils.js `getAdminSites`, `addSite`, `deleteSite`). Site
//! Manager serves them (amplify/functions/site-manager controllers/routes.py:
//! `GET /admin/site`, `POST /admin/site`, `POST /admin/site/:siteId`) and
//! reads the central database only for the admin console's Origin, so these
//! calls go out from the console (http.rs `is_admin_console_call`).

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use super::access::{explain_forbidden, require_console};
use crate::cli::{AdminSitesAction, Confirm};
use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};

const ADMIN: &str = "admin";
const SITES_PATH: &str = "/admin/site";
/// The admin console's own row (sitesModel.js `ADMIN_SITE`): never added,
/// opened or disabled.
const ADMIN_SITE: &str = "admin";
/// The name goes into the site's databases as `mlauthdb{name}{10 chars}`,
/// and Postgres names hold at most 63 characters.
const MAX_NAME_CHARACTERS: usize = 45;
const WHAT: &str = "Managing sites";

pub(super) async fn run(rt: &Runtime, action: Option<&AdminSitesAction>) -> Result<()> {
    require_console(rt)?;
    let result = match action {
        None | Some(AdminSitesAction::List) => list(rt).await,
        Some(AdminSitesAction::Add { name }) => add(rt, name).await,
        Some(AdminSitesAction::Disable { name, confirm }) => disable(rt, name, *confirm).await,
    };
    result.map_err(|err| explain_forbidden(err, WHAT))
}

async fn fetch_sites(rt: &Runtime) -> Result<Vec<Value>> {
    let reply = rt
        .http
        .request_json(ADMIN, Method::GET, SITES_PATH, &[], None)
        .await?;
    match reply {
        Value::Array(sites) => Ok(sites),
        other => anyhow::bail!("unexpected site list from Site Manager: {other}"),
    }
}

async fn list(rt: &Runtime) -> Result<()> {
    let sites = fetch_sites(rt).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(Value::Array(sites)).await;
    }
    let rows: Vec<Value> = sites.iter().map(site_row).collect();
    rt.show_columns(
        &Value::Array(rows),
        &["id", "name", "active", "createdOn", "url"],
    )
}

/// `fn_r_sitesForAdmin` names its flag `isActive` unquoted, so Postgres
/// answers `isactive`.
fn is_active(site: &Value) -> bool {
    site["isactive"]
        .as_bool()
        .or(site["isActive"].as_bool())
        .unwrap_or(true)
}

fn site_row(site: &Value) -> Value {
    json!({
        "id": site["id"],
        "name": site["name"],
        "active": is_active(site),
        "createdOn": site["createdOn"],
        "url": site["url"],
    })
}

fn find<'a>(sites: &'a [Value], name: &str) -> Option<&'a Value> {
    sites.iter().find(|site| site["name"] == name)
}

/// Why `name` cannot be a site name, or `None`. It becomes the site's
/// subdomain, Kubernetes namespace, Cognito group and part of its database
/// names (site-manager `add_site_to_db`), which only lower-case letters and
/// digits suit everywhere.
fn name_problem(name: &str) -> Option<String> {
    let starts_with_letter = name.chars().next().is_some_and(|c| c.is_ascii_lowercase());
    let plain = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if name == ADMIN_SITE {
        return Some("\"admin\" is the admin console's own site".to_string());
    }
    if !starts_with_letter || !plain {
        return Some(format!(
            "site names take lower-case letters and digits only, starting with a letter (got \"{name}\")"
        ));
    }
    if name.len() > MAX_NAME_CHARACTERS {
        return Some(format!(
            "site names are at most {MAX_NAME_CHARACTERS} characters (got {})",
            name.len()
        ));
    }
    None
}

/// The `Domain` Site Manager adds a site's address under: `{client}.{domain}`,
/// as the web sends it (adminUtils.js `addSite`, sitesModel.js `siteRootDomain`).
fn root_domain(rt: &Runtime) -> Result<String> {
    let resolved = rt.http.resolved();
    let client = resolved
        .client()
        .context("no client configured; set it with `gz configure --client <client>`")?;
    Ok(format!("{client}.{}", resolved.domain()))
}

async fn add(rt: &Runtime, name: &str) -> Result<()> {
    if let Some(problem) = name_problem(name) {
        anyhow::bail!("{problem}");
    }
    let sites = fetch_sites(rt).await?;
    if let Some(site) = find(&sites, name) {
        let state = if is_active(site) { "" } else { " (disabled)" };
        anyhow::bail!("a site named {name} already exists{state}; pick another name");
    }
    let domain = root_domain(rt)?;
    let body = json!({"Name": name, "Domain": domain});
    rt.http
        .request_json(ADMIN, Method::POST, SITES_PATH, &[], Some(body))
        .await
        .map_err(|err| {
            if format!("{err:#}").contains("HTTP 403") {
                return err;
            }
            err.context(format!(
                "adding site {name} failed; it may be half set up, so check `gz admin sites` before trying again"
            ))
        })?;
    let url = format!("https://{name}.{domain}");
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"name": name, "added": true, "url": url}))
            .await;
    }
    output::success(&format!("added site {name}; it opens at {url}"));
    Ok(())
}

async fn disable(rt: &Runtime, name: &str, confirm: Confirm) -> Result<()> {
    if name == ADMIN_SITE {
        anyhow::bail!("the admin console's own site cannot be disabled");
    }
    let sites = fetch_sites(rt).await?;
    let site = find(&sites, name)
        .with_context(|| format!("there is no site named {name}; see `gz admin sites`"))?;
    if !is_active(site) {
        anyhow::bail!("site {name} is already disabled");
    }
    let id = match &site["id"] {
        Value::Number(id) => id.to_string(),
        other => anyhow::bail!("site {name} has no usable id in the site list: {other}"),
    };
    crate::cmd::confirm(
        confirm.yes,
        &format!(
            "Disable site {name}? Its address and every schedule in it go, and it cannot be enabled again"
        ),
    )?;
    let body = json!({"Name": name, "Domain": root_domain(rt)?});
    let path = format!("{SITES_PATH}/{}", seg(&id));
    rt.http
        .request_json(ADMIN, Method::POST, &path, &[], Some(body))
        .await?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"name": name, "id": site["id"], "disabled": true}))
            .await;
    }
    output::success(&format!("disabled site {name}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_names_fit_every_place_the_server_puts_them() {
        assert_eq!(name_problem("finance2"), None);
        for bad in ["Finance", "2fin", "fin-ance", "fin.ance", "", "fin ance"] {
            assert!(name_problem(bad).is_some(), "{bad}");
        }
        assert!(name_problem("admin").unwrap().contains("admin console"));
        assert!(name_problem(&"a".repeat(MAX_NAME_CHARACTERS)).is_none());
        assert!(name_problem(&"a".repeat(MAX_NAME_CHARACTERS + 1))
            .unwrap()
            .contains("at most 45"));
    }

    #[test]
    fn reads_the_lower_cased_active_flag() {
        assert!(!is_active(&json!({"isactive": false})));
        assert!(is_active(&json!({"isactive": true})));
        assert!(!is_active(&json!({"isActive": false})));
    }

    #[test]
    fn rows_name_the_flag_active() {
        let row = site_row(&json!({"id": 3, "name": "acme", "createdOn": "2026-01-01",
            "isactive": false, "url": "https://acme.stage.example.test"}));
        assert_eq!(row["active"], false);
        assert_eq!(row["id"], 3);
    }
}
