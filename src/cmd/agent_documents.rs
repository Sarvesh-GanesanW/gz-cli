//! Files attached to an agent run (`gz agents invoke --file`).
//!
//! Contract (agent builder `origin/main`):
//! - `PUT /v1/agents/{id}/documents?fileName=` with the file as the raw body
//!   (routers/invocations.py `upload_agent_document`) → 201
//!   `{objectKey, name, sizeBytes, kind}`. It needs Invoke and Modify on the
//!   agent (services/documents.py) and a document connection (400
//!   `DocumentConnectionRequired`).
//! - Limits (document_uploads.py): `.xml`, `.item`, `.dtsx` up to 32 MiB;
//!   `.pdf`, `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp` up to 20 MiB; never
//!   empty; a plain name of 1-255 characters; the content must match the
//!   extension (413 `DocumentTooLarge`, 415 `UnsupportedDocumentType`).
//! - Invoke and preview take `documents: [{objectKey, name}]`, at most 10,
//!   no objectKey twice (schemas.py `AgentInvocation`). The draft test route
//!   (`/v1/agents/test`) takes none: files need a saved agent.
//!
//! The web checks the same limits before sending any bytes
//! (create/testRun/agentDocuments.js) and uploads each file with the type
//! the browser gives it (agentUtils.js `uploadAgentDocument`); gz sends the
//! type the server stores for the extension.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};

const AGENTS: &str = "agents";
const MIB: u64 = 1024 * 1024;
/// The most documents one run takes (`MAX_INVOCATION_DOCUMENTS`).
pub const MAX_DOCUMENTS: usize = 10;
const MAX_NAME_CHARS: usize = 255;
const ALLOWED: &str = ".xml, .item, .dtsx, .pdf, .png, .jpg, .jpeg, .gif, .webp";

/// What the server makes of a file, by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kind {
    content_type: &'static str,
    max_bytes: u64,
    content: Content,
    what: &'static str,
}

/// How the server checks the first bytes (document_uploads.py
/// `require_matching_content`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    /// Parsed as XML there; gz leaves that to the server.
    Xml,
    /// `%PDF-` within the first KiB.
    Pdf,
    /// Starts with one of these.
    Starts(&'static [&'static [u8]]),
    /// `RIFF`, then `WEBP` at byte 8.
    Webp,
}

const ETL_SOURCE: Kind = Kind {
    content_type: "application/xml",
    max_bytes: 32 * MIB,
    content: Content::Xml,
    what: "ETL XML",
};
const PDF: Kind = Kind {
    content_type: "application/pdf",
    max_bytes: 20 * MIB,
    content: Content::Pdf,
    what: "PDF",
};
const PNG: Kind = image("image/png", Content::Starts(&[b"\x89PNG\r\n\x1a\n"]), "PNG");
const JPEG: Kind = image("image/jpeg", Content::Starts(&[b"\xff\xd8\xff"]), "JPEG");
const GIF: Kind = image("image/gif", Content::Starts(&[b"GIF87a", b"GIF89a"]), "GIF");
const WEBP: Kind = image("image/webp", Content::Webp, "WebP");

const fn image(content_type: &'static str, content: Content, what: &'static str) -> Kind {
    Kind {
        content_type,
        max_bytes: 20 * MIB,
        content,
        what,
    }
}

/// The server looks for `%PDF-` within this many leading bytes.
const PDF_MARKER_WINDOW: usize = 1024;

fn kind_of(extension: &str) -> Option<Kind> {
    Some(match extension {
        "xml" | "item" | "dtsx" => ETL_SOURCE,
        "pdf" => PDF,
        "png" => PNG,
        "jpg" | "jpeg" => JPEG,
        "gif" => GIF,
        "webp" => WEBP,
        _ => return None,
    })
}

/// A file checked against the server's rules, ready to upload.
struct Attachment {
    name: String,
    kind: Kind,
    bytes: Vec<u8>,
}

/// Uploads `files` to the agent's document connection and returns the
/// `documents` entries for the run. Every file is checked before any is
/// sent, so a refused file costs no upload.
pub async fn attach(rt: &Runtime, agent: &str, files: &[PathBuf]) -> Result<Vec<Value>> {
    if files.len() > MAX_DOCUMENTS {
        bail!(
            "attach at most {MAX_DOCUMENTS} files to one run ({} given)",
            files.len()
        );
    }
    let attachments = files
        .iter()
        .map(|path| read_attachment(path))
        .collect::<Result<Vec<_>>>()?;
    let mut documents = Vec::with_capacity(attachments.len());
    for attachment in attachments {
        documents.push(upload(rt, agent, attachment).await?);
    }
    Ok(documents)
}

async fn upload(rt: &Runtime, agent: &str, attachment: Attachment) -> Result<Value> {
    let path = format!("/v1/agents/{}/documents", seg(agent));
    let query = vec![("fileName".to_string(), attachment.name.clone())];
    let size = attachment.bytes.len();
    let stored = rt
        .http
        .put_raw(
            AGENTS,
            &path,
            &query,
            attachment.kind.content_type,
            attachment.bytes,
        )
        .await
        .map_err(|err| {
            anyhow::anyhow!(
                "{}",
                upload_failure(&attachment.name, agent, &format!("{err:#}"))
            )
        })?;
    let object_key = stored["objectKey"]
        .as_str()
        .with_context(|| format!("the upload of {} returned no objectKey", attachment.name))?;
    let name = stored["name"].as_str().unwrap_or(&attachment.name);
    if rt.format == OutputFormat::Table && !rt.quiet {
        output::info(&format!("attached {name} ({})", human_size(size as u64)));
    }
    Ok(json!({"objectKey": object_key, "name": name}))
}

/// Reads `path` and checks it the way the server will.
fn read_attachment(path: &Path) -> Result<Attachment> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().trim().to_string())
        .filter(|n| !n.is_empty())
        .with_context(|| format!("{} is not a file name", path.display()))?;
    let kind = check_name(&name)?;
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    check_size(&name, kind, size)?;
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    check_content(&name, kind, &bytes)?;
    Ok(Attachment { name, kind, bytes })
}

/// The file's kind, if the server takes its name and extension.
fn check_name(name: &str) -> Result<Kind> {
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        bail!("{name}: the file name must be 1-255 printable characters; rename the file");
    }
    // As Python's `PurePosixPath.suffix`: `.pdf` alone has no extension.
    let extension = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    kind_of(&extension).with_context(|| {
        format!("{name}: only {ALLOWED} files can be attached (ETL XML, PDF or images)")
    })
}

fn check_size(name: &str, kind: Kind, size: u64) -> Result<()> {
    if size == 0 {
        bail!("{name} is empty");
    }
    if size > kind.max_bytes {
        bail!(
            "{name} is {}; {} files can be at most {} MiB. Split the file and attach the parts",
            human_size(size),
            kind.what,
            kind.max_bytes / MIB
        );
    }
    Ok(())
}

/// The format check the server makes on the first bytes.
fn check_content(name: &str, kind: Kind, bytes: &[u8]) -> Result<()> {
    let matches = match kind.content {
        Content::Xml => true,
        Content::Pdf => {
            let window = &bytes[..bytes.len().min(PDF_MARKER_WINDOW)];
            window.windows(5).any(|w| w == b"%PDF-")
        }
        Content::Starts(signatures) => signatures.iter().any(|s| bytes.starts_with(s)),
        Content::Webp => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
    };
    if !matches {
        bail!(
            "{name} does not contain {} data; check the file or its extension",
            kind.what
        );
    }
    Ok(())
}

/// The server's refusal, with what to do about it.
fn upload_failure(name: &str, agent: &str, error: &str) -> String {
    let message = crate::http::readable_error(error);
    if message.starts_with("HTTP 403") {
        return format!(
            "{name}: {message}\nAttaching files uploads them into agent {agent}'s document \
             connection, which needs Modify (and Invoke) on the agent and Describe on that \
             connection. Ask the agent's owner or an admin for Modify, or run without --file."
        );
    }
    format!("{name}: {message}")
}

fn human_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    match bytes {
        b if b >= MIB => format!("{:.1} MiB", b as f64 / MIB as f64),
        b if b >= KIB => format!("{:.1} KiB", b as f64 / KIB as f64),
        b => format!("{b} B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_server_extension_list() {
        assert_eq!(check_name("job.DTSX").unwrap(), ETL_SOURCE);
        assert_eq!(check_name("scan.jpeg").unwrap(), JPEG);
        assert_eq!(check_name("a.pdf").unwrap().max_bytes, 20 * MIB);
        assert_eq!(check_name("m.item").unwrap().max_bytes, 32 * MIB);
        let error = check_name("notes.txt").unwrap_err().to_string();
        assert!(error.contains("only .xml, .item"), "{error}");
        assert!(check_name("noext").is_err());
        assert!(check_name(&format!("{}.pdf", "a".repeat(252))).is_err());
    }

    #[test]
    fn sizes_are_checked_per_kind() {
        assert!(check_size("a.pdf", PDF, 20 * MIB).is_ok());
        let error = check_size("a.pdf", PDF, 20 * MIB + 1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("PDF files can be at most 20 MiB"), "{error}");
        assert!(check_size("a.xml", ETL_SOURCE, 32 * MIB).is_ok());
        assert!(check_size("a.xml", ETL_SOURCE, 0)
            .unwrap_err()
            .to_string()
            .contains("empty"));
    }

    #[test]
    fn content_must_match_the_extension() {
        assert!(check_content("a.pdf", PDF, b"\n%PDF-1.7 ...").is_ok());
        assert!(check_content("a.pdf", PDF, b"hello").is_err());
        assert!(check_content("a.png", PNG, b"\x89PNG\r\n\x1a\nrest").is_ok());
        assert!(check_content("a.png", PNG, b"GIF89a").is_err());
        assert!(check_content("a.webp", WEBP, b"RIFF\0\0\0\0WEBPVP8").is_ok());
        assert!(check_content("a.webp", WEBP, b"RIFF\0\0\0\0WAVE").is_err());
        assert!(check_content("a.xml", ETL_SOURCE, b"<a/>").is_ok());
    }

    #[test]
    fn a_403_says_uploading_needs_modify() {
        let message = upload_failure(
            "a.pdf",
            "agent-1",
            "PUT https://x/v1/agents/agent-1/documents → HTTP 403 Forbidden: denied",
        );
        assert!(
            message.starts_with("a.pdf: HTTP 403 Forbidden: denied"),
            "{message}"
        );
        assert!(message.contains("needs Modify"), "{message}");
    }
}
