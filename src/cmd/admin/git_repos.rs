//! `gz admin git-repos`: the approved git repository registry, as the admin
//! console's Git Repositories page keeps it (web
//! pages/accessManager/GitRepositoriesAdmin.js with Utils/adminUtils.js
//! `getGitRepositoryRegistry`, `registerGitRepository`,
//! `disableGitRepository`). Site Manager serves it from the environment's
//! central database to the Admin group only (amplify/functions/site-manager
//! controllers/routes.py, admin_controller.py; the table and functions are in
//! app-initialize migrations/env/0002_git_repository_registry.sql).

use anyhow::Result;
use reqwest::Method;
use serde_json::{json, Value};

use super::access::explain_forbidden;
use crate::cli::{AdminGitReposAction, GitProvider};
use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const ADMIN: &str = "admin";
const REGISTRY_PATH: &str = "/admin/git-repositories/registry";
const REPOSITORIES_PATH: &str = "/admin/git-repositories";
const WHAT: &str = "The git repository registry";
const COLUMNS: [&str; 11] = [
    "id",
    "siteName",
    "provider",
    "repositoryName",
    "repositoryId",
    "workspace",
    "organization",
    "region",
    "enabled",
    "modifiedBy",
    "modifiedOn",
];

pub(super) async fn run(rt: &Runtime, action: &AdminGitReposAction) -> Result<()> {
    let result = match action {
        AdminGitReposAction::List {
            site,
            provider,
            active,
        } => {
            let filter = RegistryFilter {
                site: site.as_deref(),
                provider: *provider,
                active_only: *active,
            };
            list(rt, &filter).await
        }
        AdminGitReposAction::Add {
            site,
            provider,
            repository_id,
            name,
            workspace,
            organization,
            region,
        } => {
            let registration = Registration {
                site,
                provider: *provider,
                repository_id,
                name,
                workspace,
                organization,
                region,
            };
            add(rt, &registration).await
        }
        AdminGitReposAction::Remove {
            registry_id: id,
            confirm,
        } => {
            crate::cmd::confirm(
                confirm.yes,
                &format!("Remove approval {id}? Dataset editors stop offering that repository"),
            )?;
            remove(rt, *id).await
        }
    };
    result.map_err(|err| explain_forbidden(err, WHAT))
}

struct RegistryFilter<'a> {
    site: Option<&'a str>,
    provider: Option<GitProvider>,
    active_only: bool,
}

impl RegistryFilter<'_> {
    fn keeps(&self, row: &Value) -> bool {
        let site_matches = self.site.is_none_or(|site| row["siteName"] == site);
        let provider_matches = self
            .provider
            .is_none_or(|provider| row["provider"] == provider.as_str());
        let state_matches = !self.active_only || row["enabled"] == true;
        site_matches && provider_matches && state_matches
    }
}

async fn list(rt: &Runtime, filter: &RegistryFilter<'_>) -> Result<()> {
    let reply = rt
        .http
        .request_json(ADMIN, Method::GET, REGISTRY_PATH, &[], None)
        .await?;
    let Value::Array(rows) = reply else {
        anyhow::bail!("unexpected registry from Site Manager: {reply}");
    };
    let kept: Vec<Value> = rows.into_iter().filter(|row| filter.keeps(row)).collect();
    if rt.format != OutputFormat::Table {
        return rt.show(Value::Array(kept)).await;
    }
    let columns = used_columns(&kept);
    rt.show_columns(&Value::Array(kept), &columns)
}

/// The table's columns that some row has a value in: the registry stores
/// an unused workspace, organization or region as "".
fn used_columns(rows: &[Value]) -> Vec<&'static str> {
    let is_used = |column: &str| {
        rows.iter()
            .any(|row| !row[column].is_null() && row[column] != "")
    };
    COLUMNS
        .into_iter()
        .filter(|column| is_used(column))
        .collect()
}

/// One approval, as `registrationOf` in gitAdminModel.js builds it.
struct Registration<'a> {
    site: &'a str,
    provider: GitProvider,
    repository_id: &'a str,
    name: &'a str,
    workspace: &'a str,
    organization: &'a str,
    region: &'a str,
}

/// A field with Site Manager's limits (GIT_REPOSITORY_SCHEMA): trimmed,
/// within `min..=max` characters.
struct Field<'a> {
    flag: &'static str,
    value: &'a str,
    min: usize,
    max: usize,
}

impl Registration<'_> {
    fn body(&self) -> Result<Value> {
        let fields = [
            Field {
                flag: "--site",
                value: self.site,
                min: 1,
                max: 200,
            },
            Field {
                flag: "--repository-id",
                value: self.repository_id,
                min: 1,
                max: 500,
            },
            Field {
                flag: "--name",
                value: self.name,
                min: 1,
                max: 500,
            },
            Field {
                flag: "--workspace",
                value: self.workspace,
                min: 0,
                max: 200,
            },
            Field {
                flag: "--organization",
                value: self.organization,
                min: 0,
                max: 200,
            },
            Field {
                flag: "--region",
                value: self.region,
                min: 0,
                max: 64,
            },
        ];
        let checked: Vec<String> = fields.iter().map(checked).collect::<Result<_>>()?;
        Ok(json!({
            "siteName": checked[0],
            "provider": self.provider.as_str(),
            "repositoryId": checked[1],
            "repositoryName": checked[2],
            "workspace": checked[3],
            "organization": checked[4],
            "region": checked[5],
        }))
    }
}

fn checked(field: &Field<'_>) -> Result<String> {
    let value = field.value.trim();
    let length = value.chars().count();
    if length < field.min {
        anyhow::bail!("{} cannot be empty", field.flag);
    }
    if length > field.max {
        anyhow::bail!(
            "{} takes at most {} characters (got {length})",
            field.flag,
            field.max
        );
    }
    Ok(value.to_string())
}

async fn add(rt: &Runtime, registration: &Registration<'_>) -> Result<()> {
    let body = registration.body()?;
    let row = rt
        .http
        .request_json(ADMIN, Method::POST, REPOSITORIES_PATH, &[], Some(body))
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(row).await;
    }
    output::success(&format!(
        "approved {} for site {} (registry ID {})",
        registration.name.trim(),
        registration.site.trim(),
        row["id"]
    ));
    Ok(())
}

async fn remove(rt: &Runtime, id: u64) -> Result<()> {
    let path = format!("{REPOSITORIES_PATH}/{id}");
    rt.http
        .request_json(ADMIN, Method::DELETE, &path, &[], None)
        .await
        .map_err(|err| {
            if format!("{err:#}").contains("HTTP 404") {
                return err.context(format!(
                    "there is no active approval with ID {id}; see `gz admin git-repos list --active`"
                ));
            }
            err
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(json!({"id": id, "removed": true})).await;
    }
    output::success(&format!("removed approval {id}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration<'a>(site: &'a str, name: &'a str, region: &'a str) -> Registration<'a> {
        Registration {
            site,
            provider: GitProvider::AzureDevops,
            repository_id: " 42 ",
            name,
            workspace: "",
            organization: "contoso",
            region,
        }
    }

    #[test]
    fn the_body_carries_every_scope_field_trimmed() {
        let body = registration("acme", "etl-jobs", "").body().unwrap();
        assert_eq!(
            body,
            json!({"siteName": "acme", "provider": "azure-devops", "repositoryId": "42",
                "repositoryName": "etl-jobs", "workspace": "", "organization": "contoso",
                "region": ""})
        );
    }

    #[test]
    fn refuses_what_site_manager_would_refuse() {
        let empty = registration(" ", "x", "").body().unwrap_err().to_string();
        assert!(empty.contains("--site cannot be empty"), "{empty}");
        let long_region = "r".repeat(65);
        let long = registration("acme", "x", &long_region)
            .body()
            .unwrap_err()
            .to_string();
        assert!(long.contains("--region takes at most 64"), "{long}");
    }

    #[test]
    fn filters_by_site_provider_and_state() {
        let row = json!({"siteName": "acme", "provider": "github", "enabled": false});
        let all = RegistryFilter {
            site: None,
            provider: None,
            active_only: false,
        };
        assert!(all.keeps(&row));
        let other_site = RegistryFilter {
            site: Some("beta"),
            provider: None,
            active_only: false,
        };
        assert!(!other_site.keeps(&row));
        let gitlab = RegistryFilter {
            site: Some("acme"),
            provider: Some(GitProvider::Gitlab),
            active_only: false,
        };
        assert!(!gitlab.keeps(&row));
        let active = RegistryFilter {
            site: None,
            provider: None,
            active_only: true,
        };
        assert!(!active.keeps(&row));
    }
}
