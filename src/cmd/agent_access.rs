//! `gz agents external-access` and `gz agents client-tokens`: who outside
//! Groundzero may call an agent, with which token.
//!
//! Routes: agent builder routers/external_access.py; bodies from schemas.py
//! (`AgentExternalAccessCreate`, `AgentAccessTokenCreate`,
//! `AgentAccessTokenUpdate`); called as the web app's agentUtils.js does
//! (`getAgentExternalAccess` … `revokeAgentExternalAccessToken`).
//!
//! A token's secret comes back once, from create, rotate and enable. gz
//! prints it once (or writes it to `--out`) and never puts it in an error,
//! a log or a list.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{ClientTokensAction, ExternalAccessAction};
use crate::cmd::agent_api::{agent_path, next_step, AGENTS};
use crate::cmd::{confirm, seg, Runtime};
use crate::config::redact_token;
use crate::output::{self, OutputFormat};

/// The reply field that carries a secret shown once.
const SECRET_FIELD: &str = "token";
const TOKEN_COLUMNS: &[&str] = &[
    "tokenId",
    "name",
    "customerRef",
    "status",
    "expiresAt",
    "rateLimitPerMinute",
    "lastUsedAt",
    "runCount",
    "totalTokens",
    "estimatedModelCostUsd",
];
const ACCESS_COLUMNS: &[&str] = &[
    "enabled",
    "connectionName",
    "createdBy",
    "createdAt",
    "lastUsedAt",
];

pub async fn external_access(rt: &Runtime, action: &ExternalAccessAction) -> Result<()> {
    match action {
        ExternalAccessAction::Status { id } => {
            let access = get(rt, &access_path(id)).await?;
            if rt.format == OutputFormat::Table && access["enabled"].as_bool() != Some(true) {
                output::info(&format!(
                    "external access is off · turn it on: gz agents external-access enable {id} --connection <GZAGENT connection>"
                ));
                return Ok(());
            }
            rt.show_columns(&access, ACCESS_COLUMNS)
        }
        ExternalAccessAction::Enable {
            id,
            connection,
            secret,
            yes,
        } => {
            let current = get(rt, &access_path(id)).await?;
            if current["enabled"].as_bool() == Some(true) {
                confirm(
                    *yes,
                    "External access is already on. Replace its token? The old one stops working",
                )?;
            }
            let reveal = Reveal {
                what: "external access token",
                out: secret.out.as_deref(),
            };
            let body = json!({"connectionName": connection});
            let created = reveal
                .request(rt, Method::POST, &access_path(id), Some(body))
                .await
                .map_err(|err| next_step(err, 404, &connection_hint()))?;
            reveal.show(rt, created, "external access is on")
        }
        ExternalAccessAction::Disable { id, yes } => {
            confirm(
                *yes,
                &format!("Turn external access off for {id}? Its token stops working"),
            )?;
            rt.http
                .request_json(AGENTS, Method::DELETE, &access_path(id), &[], None)
                .await?;
            done(rt, "external access is off")
        }
    }
}

pub async fn client_tokens(rt: &Runtime, action: &ClientTokensAction) -> Result<()> {
    match action {
        ClientTokensAction::List { id, from, to } => {
            list(rt, id, from.as_deref(), to.as_deref()).await
        }
        ClientTokensAction::Create {
            id,
            connection,
            name,
            customer,
            expires_at,
            rate_limit,
            secret,
        } => {
            let mut body =
                json!({"connectionName": connection, "name": name, "customerRef": customer});
            if let Some(expires_at) = expires_at {
                require_offset("--expires-at", expires_at)?;
                body["expiresAt"] = json!(expires_at);
            }
            if let Some(limit) = rate_limit {
                body["rateLimitPerMinute"] = json!(limit);
            }
            let reveal = Reveal {
                what: "client token",
                out: secret.out.as_deref(),
            };
            let created = reveal
                .request(rt, Method::POST, &tokens_path(id), Some(body))
                .await
                .map_err(|err| next_step(err, 404, &connection_hint()))?;
            reveal.show(rt, created, &format!("client token {name} created"))
        }
        ClientTokensAction::Edit {
            id,
            token_id: token,
            rate_limit,
            default_rate_limit: _,
        } => {
            // `rateLimitPerMinute` is required; null means the service default.
            let body = json!({"rateLimitPerMinute": rate_limit});
            let changed = rt
                .http
                .request_json(
                    AGENTS,
                    Method::PATCH,
                    &token_path(id, token, ""),
                    &[],
                    Some(body),
                )
                .await
                .map_err(|err| next_step(err, 404, &list_hint(id)))?;
            if rt.format != OutputFormat::Table {
                return rt.show(without_secret(changed)).await;
            }
            let limit = match rate_limit {
                Some(limit) => format!("{limit} requests a minute"),
                None => "the service default".to_string(),
            };
            output::success(&format!("client token {token} now allows {limit}"));
            Ok(())
        }
        ClientTokensAction::Rotate {
            id,
            token_id: token,
            secret,
            yes,
        } => {
            confirm(
                *yes,
                &format!("Replace the secret of client token {token}? The old one stops working"),
            )?;
            let reveal = Reveal {
                what: "client token",
                out: secret.out.as_deref(),
            };
            let rotated = reveal
                .request(rt, Method::POST, &token_path(id, token, "/rotate"), None)
                .await
                .map_err(|err| next_step(err, 404, &list_hint(id)))?;
            reveal.show(rt, rotated, &format!("client token {token} rotated"))
        }
        ClientTokensAction::Revoke {
            id,
            token_id: token,
            yes,
        } => {
            confirm(
                *yes,
                &format!("Revoke client token {token}? Clients using it are refused from now on"),
            )?;
            rt.http
                .request_json(
                    AGENTS,
                    Method::DELETE,
                    &token_path(id, token, ""),
                    &[],
                    None,
                )
                .await
                .map_err(|err| next_step(err, 404, &list_hint(id)))?;
            done(
                rt,
                &format!("client token {token} revoked; its usage history is kept"),
            )
        }
    }
}

async fn get(rt: &Runtime, path: &str) -> Result<Value> {
    rt.http
        .request_json(AGENTS, Method::GET, path, &[], None)
        .await
}

fn access_path(id: &str) -> String {
    agent_path(id, "/external-access")
}

fn tokens_path(id: &str) -> String {
    agent_path(id, "/external-access/tokens")
}

fn token_path(id: &str, token: &str, rest: &str) -> String {
    agent_path(id, &format!("/external-access/tokens/{}{rest}", seg(token)))
}

fn list_hint(id: &str) -> String {
    format!("See the agent's tokens: gz agents client-tokens list {id}")
}

fn connection_hint() -> String {
    "The connection must be a Groundzero Agent (GZAGENT) connection: gz connections list"
        .to_string()
}

async fn list(rt: &Runtime, id: &str, from: Option<&str>, to: Option<&str>) -> Result<()> {
    let mut query = Vec::new();
    for (flag, field, value) in [("--from", "from", from), ("--to", "to", to)] {
        if let Some(value) = value {
            require_offset(flag, value)?;
            query.push((field.to_string(), value.to_string()));
        }
    }
    let listed = rt
        .http
        .request_json(AGENTS, Method::GET, &tokens_path(id), &query, None)
        .await?;
    let listed = without_secret(listed);
    let empty = listed["items"].as_array().is_none_or(Vec::is_empty);
    if rt.format == OutputFormat::Table && empty {
        output::info(&format!(
            "no client tokens · create one: gz agents client-tokens create {id} --connection <GZAGENT connection> --name <name> --customer <ref>"
        ));
        return Ok(());
    }
    rt.show_columns(&listed, TOKEN_COLUMNS)
}

/// `value` with every secret field dropped, at any depth: a list never
/// shows one, even if a server ever sent it.
fn without_secret(mut value: Value) -> Value {
    strip_secret(&mut value);
    value
}

fn strip_secret(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove(SECRET_FIELD);
            map.values_mut().for_each(strip_secret);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_secret),
        _ => {}
    }
}

/// The API takes times with a UTC offset only (schemas.py
/// `require_expiration_offset`, routers/common.py `_validate_time_range`).
fn require_offset(flag: &str, value: &str) -> Result<()> {
    let time = value.split_once('T').map(|(_, time)| time);
    let has_offset = time.is_some_and(|time| {
        time.ends_with(['Z', 'z']) || time.rfind(['+', '-']).is_some_and(|at| at >= 5)
    });
    if !has_offset {
        bail!("{flag} needs a date, time and UTC offset, e.g. 2027-01-01T00:00:00Z, got '{value}'");
    }
    Ok(())
}

/// A request whose reply carries a secret shown once (in its `token`
/// field), and how it is shown. `gz flows triggers` shows webhook tokens
/// the same way.
pub(crate) struct Reveal<'a> {
    pub(crate) what: &'a str,
    pub(crate) out: Option<&'a Path>,
}

impl Reveal<'_> {
    async fn request(
        &self,
        rt: &Runtime,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Revealed> {
        self.request_with(rt.http.request_json(AGENTS, method, path, &[], body))
            .await
    }

    /// Opens `--out` before `reply` is sent, so a secret is never made with
    /// nowhere to keep it; the file is removed again if the request fails.
    pub(crate) async fn request_with(
        &self,
        reply: impl std::future::Future<Output = Result<Value>>,
    ) -> Result<Revealed> {
        let file = self.out.map(SecretFile::create).transpose()?;
        let reply = reply.await;
        match (reply, file) {
            (Ok(reply), file) => Ok(Revealed { reply, file }),
            (Err(err), Some(file)) => {
                file.discard();
                Err(err)
            }
            (Err(err), None) => Err(err),
        }
    }

    pub(crate) fn show(&self, rt: &Runtime, revealed: Revealed, done: &str) -> Result<()> {
        let Revealed { mut reply, file } = revealed;
        let Some(secret) = reply[SECRET_FIELD].as_str().map(str::to_string) else {
            if let Some(file) = file {
                file.discard();
            }
            bail!(
                "the service returned no {}; nothing was saved by gz",
                self.what
            );
        };
        if let Some(file) = file {
            let saved_to = file.write(&secret, self.what)?;
            reply[SECRET_FIELD] = json!(redact_token(&secret));
            reply["tokenSavedTo"] = json!(saved_to.display().to_string());
            if rt.format != OutputFormat::Table {
                return output::print_value(&reply, rt.format, None);
            }
            output::success(done);
            print_record(rt, reply)?;
            output::info(&format!(
                "{} written to {} (readable only by you)",
                self.what,
                saved_to.display()
            ));
            return Ok(());
        }
        if rt.format != OutputFormat::Table {
            return output::print_value(&reply, rt.format, None);
        }
        output::success(done);
        print_record(rt, without_secret(reply))?;
        println!("{}  {secret}", self.what);
        output::warn("copy it now: it is shown only once and gz can't show it again (--out FILE writes it to a file instead)");
        Ok(())
    }
}

fn print_record(rt: &Runtime, record: Value) -> Result<()> {
    output::print_value(&record, rt.format, rt.limit)
}

pub(crate) struct Revealed {
    reply: Value,
    file: Option<SecretFile>,
}

/// A new file for a secret, readable only by its owner.
struct SecretFile {
    path: PathBuf,
    file: File,
}

impl SecretFile {
    /// Refuses an existing file, so an older secret is never overwritten.
    fn create(path: &Path) -> Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => anyhow::anyhow!(
                "{} already exists; give --out a new file so no earlier secret is overwritten",
                path.display()
            ),
            _ => anyhow::Error::new(err).context(format!(
                "cannot create {}; check that its folder exists and you can write to it",
                path.display()
            )),
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
        })
    }

    fn write(mut self, secret: &str, what: &str) -> Result<PathBuf> {
        writeln!(self.file, "{secret}")
            .and_then(|()| self.file.sync_all())
            .with_context(|| {
                format!(
                    "the {what} was made but could not be written to {}; rotate it to get a new one",
                    self.path.display()
                )
            })?;
        Ok(self.path)
    }

    fn discard(self) {
        drop(self.file);
        std::fs::remove_file(&self.path).ok();
    }
}

fn done(rt: &Runtime, message: &str) -> Result<()> {
    if rt.format == OutputFormat::Table {
        output::success(message);
        return Ok(());
    }
    output::print_value(&json!({"ok": true}), rt.format, rt.limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_never_carry_a_secret() {
        let listed = json!({"items": [{"tokenId": "t", "token": "gzi_secret", "name": "a"}]});
        assert_eq!(
            without_secret(listed),
            json!({"items": [{"tokenId": "t", "name": "a"}]})
        );
    }

    #[test]
    fn times_need_an_offset() {
        for good in [
            "2027-01-01T00:00:00Z",
            "2027-01-01T00:00:00+05:30",
            "2027-01-01T00:00:00.5-08:00",
        ] {
            assert!(require_offset("--to", good).is_ok(), "{good}");
        }
        for bad in ["2027-01-01", "2027-01-01T00:00:00", "tomorrow"] {
            let err = require_offset("--to", bad).unwrap_err().to_string();
            assert!(err.contains("UTC offset"), "{err}");
        }
    }

    #[test]
    fn a_secret_file_is_new_and_private() {
        let dir = std::env::temp_dir().join(format!("gz-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token.txt");
        std::fs::remove_file(&path).ok();
        let saved = SecretFile::create(&path)
            .unwrap()
            .write("gzi_abc", "client token")
            .unwrap();
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "gzi_abc\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&saved).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let err = SecretFile::create(&path).err().unwrap().to_string();
        assert!(err.contains("already exists"), "{err}");
        assert!(!err.contains("gzi_abc"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
