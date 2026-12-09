//! Withdrawing and downloading published agents.
//!
//! Contract (agent builder `origin/main`, routers/approvals.py):
//! - `DELETE /v1/admin/publications/{publication_id}` (UUID) → 204: hides a
//!   catalog entry; imports and the artifact stay. Catalog administrators
//!   only; withdrawing twice is fine, a publication in another state is 409
//!   `PublicationStateConflict` (services/publications.py
//!   `withdraw_catalog_publication`). The web calls it from
//!   agentUtils.js `withdrawAgentPublication`.
//! - `GET /v1/publications/{approval_id}/download` (a site publication, an
//!   integer id from `GET /v1/publications`) and
//!   `GET /v1/admin/publications/{publication_id}/download` (a catalog
//!   entry, a UUID) → the artifact JSON with
//!   `Content-Disposition: attachment; filename="…"` and
//!   `X-Agent-Artifact-SHA256`, the SHA-256 of exactly these bytes
//!   (publication_store.py `canonical_artifact_bytes`).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::cmd::{confirm, seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::resolve::looks_like_uuid;

const AGENTS: &str = "agents";
const CHECKSUM_HEADER: &str = "x-agent-artifact-sha256";

/// `gz agents withdraw-publication`.
pub async fn withdraw(rt: &Runtime, publication: &str, yes: bool) -> Result<()> {
    if !looks_like_uuid(publication) {
        bail!(
            "{publication} is not a catalog publication id; catalog ids are UUIDs, listed by: gz agents catalog"
        );
    }
    confirm(
        yes,
        &format!(
            "Withdraw publication {publication} from the company catalog? Installed copies keep working"
        ),
    )?;
    let path = format!("/v1/admin/publications/{}", seg(publication));
    rt.http
        .request_json(AGENTS, Method::DELETE, &path, &[], None)
        .await
        .map_err(|err| anyhow::anyhow!("{}", admin_failure(&format!("{err:#}"), "withdraw")))?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"publicationId": publication, "status": "withdrawn"}))
            .await;
    }
    output::success(&format!(
        "withdrew publication {publication}; agents already installed from it keep working"
    ));
    Ok(())
}

/// `gz agents download-publication`.
pub async fn download(rt: &Runtime, publication: &str, out: &Path, force: bool) -> Result<()> {
    let source = Source::of(publication)?;
    if !out.is_dir() {
        refuse_overwrite(out, force)?;
    }
    let (bytes, headers) = rt
        .http
        .get_bytes(AGENTS, &source.path(publication))
        .await
        .map_err(|err| match source {
            Source::Catalog => {
                anyhow::anyhow!("{}", admin_failure(&format!("{err:#}"), "download"))
            }
            Source::Site => err,
        })?;
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let filename = header("content-disposition")
        .as_deref()
        .and_then(attachment_name)
        .unwrap_or_else(|| format!("agent-publication-{publication}.json"));
    let target = target_path(out, &filename);
    refuse_overwrite(&target, force)?;
    std::fs::write(&target, &bytes)
        .with_context(|| format!("cannot write {}", target.display()))?;
    let actual = hex_sha256(&bytes);
    let expected = header(CHECKSUM_HEADER);
    let verified = expected.as_deref().map(|e| e.eq_ignore_ascii_case(&actual));
    if rt.format != OutputFormat::Table {
        rt.show(json!({
            "path": target.display().to_string(),
            "bytes": bytes.len(),
            "sha256": actual,
            "checksumVerified": verified,
        }))
        .await?;
    }
    match verified {
        Some(false) => bail!(
            "saved {}, but its SHA-256 {actual} differs from the server's {}; the download may \
             be damaged: download it again",
            target.display(),
            expected.unwrap_or_default()
        ),
        _ if rt.format != OutputFormat::Table => {}
        Some(true) => output::success(&format!(
            "saved {} ({} bytes, SHA-256 checked)",
            target.display(),
            bytes.len()
        )),
        None => output::success(&format!(
            "saved {} ({} bytes; the server sent no checksum to check)",
            target.display(),
            bytes.len()
        )),
    }
    Ok(())
}

/// Which download route an id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A publication of this site (`gz agents publications`).
    Site,
    /// A company catalog entry (`gz agents catalog`).
    Catalog,
}

impl Source {
    fn of(publication: &str) -> Result<Self> {
        if looks_like_uuid(publication) {
            return Ok(Self::Catalog);
        }
        let is_site_id = publication.parse::<u64>().is_ok_and(|n| n >= 1);
        if is_site_id {
            return Ok(Self::Site);
        }
        bail!(
            "{publication} is neither a site publication id (a number, from `gz agents publications`) \
             nor a catalog publication id (a UUID, from `gz agents catalog`)"
        )
    }

    fn path(self, publication: &str) -> String {
        match self {
            Self::Site => format!("/v1/publications/{}/download", seg(publication)),
            Self::Catalog => format!("/v1/admin/publications/{}/download", seg(publication)),
        }
    }
}

/// The file name in `attachment; filename="…"`, without any folder part
/// (as the web's `attachment` helper reads it).
fn attachment_name(disposition: &str) -> Option<String> {
    let (_, rest) = disposition.split_once("filename=\"")?;
    let (name, _) = rest.split_once('"')?;
    let base = name.rsplit(['/', '\\']).next()?.trim();
    (!base.is_empty() && base != "." && base != "..").then(|| base.to_string())
}

fn refuse_overwrite(target: &Path, force: bool) -> Result<()> {
    if target.exists() && !force {
        bail!(
            "{} already exists; pass --force to replace it, or choose another --out",
            target.display()
        );
    }
    Ok(())
}

/// `out` itself, or the server's file name inside `out` when it is a folder.
fn target_path(out: &Path, filename: &str) -> PathBuf {
    if out.is_dir() {
        out.join(filename)
    } else {
        out.to_path_buf()
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Catalog routes are for catalog administrators.
fn admin_failure(error: &str, what: &str) -> String {
    let message = crate::http::readable_error(error);
    if message.starts_with("HTTP 403") || message.starts_with("HTTP 401") {
        return format!(
            "{message}\nOnly catalog administrators can {what} catalog publications; ask one to do it."
        );
    }
    if message.starts_with("HTTP 404") {
        return format!("{message}\nList the catalog with: gz agents catalog");
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_site_publications_and_uuids_catalog_entries() {
        assert_eq!(Source::of("42").unwrap(), Source::Site);
        assert_eq!(
            Source::of("0a5e1c2d-0000-4000-8000-00000000a001").unwrap(),
            Source::Catalog
        );
        assert!(Source::of("0").is_err());
        assert!(Source::of("sales").is_err());
        assert_eq!(Source::Site.path("42"), "/v1/publications/42/download");
    }

    #[test]
    fn the_file_name_comes_from_the_attachment_without_folders() {
        assert_eq!(
            attachment_name(r#"attachment; filename="sales-v3.json""#).as_deref(),
            Some("sales-v3.json")
        );
        assert_eq!(
            attachment_name(r#"attachment; filename="../../etc/passwd""#).as_deref(),
            Some("passwd")
        );
        assert_eq!(attachment_name(r#"attachment; filename="..""#), None);
        assert_eq!(attachment_name("inline"), None);
    }

    #[test]
    fn checksums_are_lowercase_hex() {
        assert_eq!(
            hex_sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
