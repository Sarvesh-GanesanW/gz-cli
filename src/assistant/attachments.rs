//! Files the user attaches to a turn: `@path` mentions and pasted images.
//!
//! Every file type the chat takes as an attachment (pdf, spreadsheets,
//! csv, images, legacy ETL exports, …) is uploaded through chat's own
//! document flow and referenced by id, exactly as the web app attaches
//! them: the server's tools read attachments by document id (the ETL
//! converter reads nothing else). Other text files and folders are read
//! locally (an explicit mention is the user's consent) and sent inline
//! with the prompt.

use anyhow::{bail, Context, Result};
use ignore::WalkBuilder;
use reqwest::Method;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::assistant::sandbox::Sandbox;
use crate::assistant::turn_marks::CommandMark;
use crate::http::ApiClient;

const CHAT: &str = "chat";
/// Lines kept from one mentioned file.
const MAX_FILE_LINES: usize = 2_000;
/// Bytes of inline file and folder context per turn.
const MAX_CONTEXT_BYTES: usize = 200_000;
/// Entries shown for a mentioned folder.
const MAX_LISTING: usize = 200;
/// The chat's own upload cap (gz-chat-eks `CHAT_MAX_UPLOAD_BYTES`).
pub const MAX_UPLOAD_BYTES: u64 = 50 * 1024 * 1024;
/// Bytes sniffed to tell text from binary.
const SNIFF_BYTES: usize = 8_192;

/// Image types the chat accepts as attachments (gz-chat-eks constants.py).
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];
/// Every type the chat takes as an attachment, for a server that doesn't
/// list them in its capabilities: gz-chat-eks config/constants.py
/// `CHAT_ATTACHMENT_CONTENT_TYPES`, in its order.
const BUILT_IN_UPLOAD_EXTENSIONS: &[&str] = &[
    "pdf", "csv", "xlsx", "xls", "txt", "md", "jpg", "jpeg", "png", "webp", "gif", "xml", "item",
    "dtsx",
];

/// Text types the chat indexes as documents that gz still sends inline
/// (see [`UploadTypes::takes`]).
const READ_INLINE_EXTENSIONS: &[&str] = &["txt", "md"];

/// The file types to upload rather than inline, by lowercase extension:
/// the chat server's `attachments.extensions` capability, or
/// [`BUILT_IN_UPLOAD_EXTENSIONS`] when it doesn't list them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadTypes(Vec<String>);

impl Default for UploadTypes {
    fn default() -> Self {
        Self(
            BUILT_IN_UPLOAD_EXTENSIONS
                .iter()
                .map(|ext| ext.to_string())
                .collect(),
        )
    }
}

impl UploadTypes {
    /// From a `/chat/capabilities` reply (gz-chat-eks
    /// api/routes/chat/capabilities.py `attachments.extensions`).
    pub fn from_capabilities(capabilities: &Value) -> Self {
        let listed: Vec<String> = capabilities["attachments"]["extensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
            .filter(|ext| !ext.is_empty())
            .collect();
        if listed.is_empty() {
            return Self::default();
        }
        Self(listed)
    }

    /// Whether a mention of this type is uploaded. Plain text and markdown
    /// stay inline even though the chat takes them: inline, the model reads
    /// the whole file at once and it counts as read for edits, where an
    /// upload is only indexed and searched (gz-chat-eks documents.py).
    fn takes(&self, extension: &str) -> bool {
        !READ_INLINE_EXTENSIONS.contains(&extension) && self.0.iter().any(|ext| ext == extension)
    }

    /// The uploaded types, for messages: `pdf, csv, …`.
    fn listed(&self) -> String {
        let uploaded: Vec<&str> = self
            .0
            .iter()
            .map(String::as_str)
            .filter(|ext| self.takes(ext))
            .collect();
        uploaded.join(", ")
    }

    /// Whether the chat takes a file of this lowercase extension as an
    /// attachment at all: what an explicit `--attach` may upload.
    pub fn accepts(&self, extension: &str) -> bool {
        self.0.iter().any(|ext| ext == extension)
    }

    /// Every type the chat takes, for messages: `pdf, txt, csv, …`.
    pub fn accepted(&self) -> String {
        self.0.join(", ")
    }
}

/// What a mentioned path is, deciding how it travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Directory,
    Text,
    Image,
    /// A type the chat takes as an attachment: uploaded, never inlined.
    Document,
    /// Binary the chat can't take (zip, docx, executables).
    Unsupported,
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_image(path: &Path) -> bool {
    IMAGE_EXTENSIONS.contains(&extension(path).as_str())
}

/// Classifies an existing path: folders, then the types the chat takes
/// as uploads by extension, then text vs binary by sniffing for NUL bytes.
pub fn classify(path: &Path, uploads: &UploadTypes) -> Result<Kind> {
    if path.is_dir() {
        return Ok(Kind::Directory);
    }
    let ext = extension(path);
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return Ok(Kind::Image);
    }
    if uploads.takes(&ext) {
        return Ok(Kind::Document);
    }
    let mut head = vec![0u8; SNIFF_BYTES];
    let read = {
        use std::io::Read;
        let mut file =
            std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        file.read(&mut head)
            .with_context(|| format!("cannot read {}", path.display()))?
    };
    Ok(if head[..read].contains(&0) {
        Kind::Unsupported
    } else {
        Kind::Text
    })
}

/// `@path` and `@"path with spaces"` mentions, in order, without repeats.
/// An `@` only starts a mention at the beginning or after whitespace, so
/// emails and decorators (`me@site.com`, `x@y`) are left alone.
pub fn parse_mentions(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i] == '@' && (i == 0 || chars[i - 1].is_whitespace());
        if !starts {
            i += 1;
            continue;
        }
        let (path, end) = if chars.get(i + 1) == Some(&'"') {
            let close = chars[i + 2..]
                .iter()
                .position(|c| *c == '"')
                .map(|p| i + 2 + p);
            match close {
                Some(close) => (chars[i + 2..close].iter().collect::<String>(), close + 1),
                None => (String::new(), chars.len()),
            }
        } else {
            let end = chars[i + 1..]
                .iter()
                .position(|c| c.is_whitespace())
                .map_or(chars.len(), |p| i + 1 + p);
            let raw: String = chars[i + 1..end].iter().collect();
            (
                raw.trim_end_matches([',', ';', ':', '!', '?', ')'])
                    .to_string(),
                end,
            )
        };
        if !path.is_empty() && !found.contains(&path) {
            found.push(path);
        }
        i = end;
    }
    found
}

/// The chip text for the `n`-th pasted image (1-based), as shown in the input.
pub fn image_chip(n: usize) -> String {
    format!("[Image #{n}]")
}

/// A turn ready to send: the prompt the model gets, what to show under
/// the user's message, what was read (for the audit log), and what to upload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedTurn {
    /// What the user typed, shown in the transcript.
    pub display: String,
    /// `display` plus inline `<file>`/`<directory>` blocks.
    pub prompt: String,
    /// What the user asked for, as auto mode judges it: a slash command's
    /// whole expansion even where `display` shows only its command line.
    pub asked: String,
    /// Context lines like `Read src/math.rs (7 lines)`.
    pub notes: Vec<String>,
    /// Workspace-relative paths read for the prompt.
    pub reads: Vec<String>,
    /// Images and documents to attach by upload.
    pub uploads: Vec<PathBuf>,
}

impl PreparedTurn {
    pub fn plain(text: &str) -> Self {
        Self {
            display: text.to_string(),
            prompt: text.to_string(),
            asked: text.to_string(),
            ..Self::default()
        }
    }
}

/// Resolves every mention and pasted image in `text`. Fails (nothing is
/// sent) on a path that doesn't exist, is outside the folder, is a secret,
/// or is a binary the chat can't take. A mention of one of `skills` (and
/// not of a file by that name) asks the model to load that skill; a file
/// of one of `uploads`' types is uploaded instead of inlined.
pub fn prepare(
    sandbox: &Sandbox,
    text: &str,
    images: &[PathBuf],
    skills: &[String],
    uploads: &UploadTypes,
) -> Result<PreparedTurn> {
    // `/skill args` arrives with its request already added: show the
    // arguments and a note, as for an @mention, and ask once at the end.
    let (text, mut wanted_skills) = split_skill_request(text);
    let mut turn = PreparedTurn::plain(text);
    turn.notes.extend(
        wanted_skills
            .iter()
            .map(|name| format!("Using skill {name}")),
    );
    let mut blocks = String::new();
    // A slash command's line repeats its arguments; only the expansion's
    // mentions count.
    let expansion = CommandMark::split(text).map_or(text, |(_, expansion)| expansion);
    for mention in parse_mentions(expansion) {
        if skills.contains(&mention) && !sandbox.cwd().join(&mention).exists() {
            if !wanted_skills.contains(&mention) {
                turn.notes.push(format!("Using skill {mention}"));
                wanted_skills.push(mention);
            }
            continue;
        }
        let path = sandbox
            .resolve(&mention)
            .with_context(|| format!("can't attach @{mention}"))?;
        if !path.exists() {
            bail!("@{mention} doesn't exist in this folder");
        }
        let shown = sandbox.display(&path);
        match classify(&path, uploads)? {
            Kind::Directory => {
                let (block, count) = listing(sandbox, &path)?;
                if blocks.len() + block.len() > MAX_CONTEXT_BYTES {
                    turn.notes.push(format!(
                        "Skipped {shown}/: the turn's context limit was reached"
                    ));
                } else {
                    blocks.push_str(&block);
                    turn.notes
                        .push(format!("Listed {shown}/ ({count} entries)"));
                    turn.reads.push(shown);
                }
            }
            Kind::Text => {
                let remaining = MAX_CONTEXT_BYTES.saturating_sub(blocks.len());
                let (block, note) = file_block(&path, &shown, remaining)?;
                blocks.push_str(&block);
                turn.notes.push(note);
                turn.reads.push(shown);
            }
            Kind::Image | Kind::Document => {
                check_upload_size(&path)?;
                turn.notes.push(format!("Attached {shown}"));
                turn.uploads.push(path);
            }
            Kind::Unsupported => bail!(
                "@{mention} is a binary file the chat can't read (it takes text and {})",
                uploads.listed()
            ),
        }
    }
    for (index, image) in images.iter().enumerate() {
        let chip = image_chip(index + 1);
        if !text.contains(&chip) {
            continue;
        }
        check_upload_size(image)?;
        let name = image
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        turn.notes.push(format!("Attached {chip} ({name})"));
        turn.uploads.push(image.clone());
    }
    if !blocks.is_empty() {
        turn.prompt = format!("{text}\n\n{}", blocks.trim_end());
    }
    if !wanted_skills.is_empty() {
        turn.prompt.push_str(&skill_request(&wanted_skills));
    }
    Ok(turn)
}

/// `text` without a [`skill_request`] at its end, and the skills it named.
fn split_skill_request(text: &str) -> (&str, Vec<String>) {
    let Some((typed, request)) = text.rsplit_once(SKILL_REQUEST_OPEN) else {
        return (text, Vec::new());
    };
    let Some((listed, _)) = request.split_once(": call load_skill") else {
        return (text, Vec::new());
    };
    let names = listed
        .split(", ")
        .map(|name| name.trim_matches('`').to_string())
        .collect();
    (typed, names)
}

const SKILL_REQUEST_OPEN: &str = "\n\n(The user asked you to use the local skill ";

/// The line that tells the model to use the skills the user @-mentioned.
pub(crate) fn skill_request(names: &[String]) -> String {
    let listed = names
        .iter()
        .map(|n| format!("`{n}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{SKILL_REQUEST_OPEN}{listed}: call load_skill with its name before you answer, and follow it.)"
    )
}

fn check_upload_size(path: &Path) -> Result<()> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    if size > MAX_UPLOAD_BYTES {
        bail!(
            "{} is {} MB; the chat accepts files up to {} MB",
            path.display(),
            size / (1024 * 1024),
            MAX_UPLOAD_BYTES / (1024 * 1024)
        );
    }
    Ok(())
}

/// One file as `<file path="…">…</file>`, capped by lines and by the bytes
/// left in this turn's budget; the note says what was kept.
fn file_block(path: &Path, shown: &str, budget: usize) -> Result<(String, String)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let total = text.lines().count();
    let mut kept = String::new();
    let mut lines = 0;
    for line in text.lines().take(MAX_FILE_LINES) {
        if kept.len() + line.len() + 1 > budget.saturating_sub(64) {
            break;
        }
        kept.push_str(line);
        kept.push('\n');
        lines += 1;
    }
    let note = if lines == total {
        format!("Read {shown} ({total} lines)")
    } else {
        format!("Read {shown} (first {lines} of {total} lines)")
    };
    let truncated = if lines < total {
        format!("[… {} more lines not included]\n", total - lines)
    } else {
        String::new()
    };
    Ok((
        format!("<file path=\"{shown}\">\n{kept}{truncated}</file>\n"),
        note,
    ))
}

/// A folder's direct entries (gitignore-aware, secrets hidden).
fn listing(sandbox: &Sandbox, dir: &Path) -> Result<(String, usize)> {
    let mut entries: Vec<String> = WalkBuilder::new(dir)
        .hidden(false)
        .require_git(false)
        .max_depth(Some(1))
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .filter_map(|e| e.ok())
        .filter(|e| e.depth() == 1 && !sandbox.is_secret(e.path()))
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if e.file_type().is_some_and(|t| t.is_dir()) {
                format!("{name}/")
            } else {
                name
            }
        })
        .collect();
    entries.sort();
    let count = entries.len();
    entries.truncate(MAX_LISTING);
    let shown = sandbox.display(dir);
    let more = count.saturating_sub(MAX_LISTING);
    let tail = if more > 0 {
        format!("[… {more} more]\n")
    } else {
        String::new()
    };
    Ok((
        format!(
            "<directory path=\"{shown}/\">\n{}\n{tail}</directory>\n",
            entries.join("\n")
        ),
        count,
    ))
}

/// Uploads one file through chat's document flow (presigned S3 PUT with the
/// content type the URL was signed for, then registration) and returns the
/// registration reply, which carries `documentId`.
pub async fn upload(http: &ApiClient, path: &Path) -> Result<Value> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .context("the upload needs a file name")?;
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let query = [("filename".to_string(), name)];
    let ticket = http
        .request_json(
            CHAT,
            Method::POST,
            "/chat/upload/presigned-url",
            &query,
            None,
        )
        .await?;
    let upload_url = ticket["uploadUrl"]
        .as_str()
        .context("the server did not return an upload URL")?;
    let content_type = ticket["contentType"]
        .as_str()
        .context("the server did not say which content type it signed")?;
    http.put_bytes(upload_url, content_type, bytes).await?;
    let done = json!({"s3Key": ticket["s3Key"], "bucket": ticket["bucket"]});
    http.request_json(CHAT, Method::POST, "/chat/upload", &[], Some(done))
        .await
}

/// The document id from an upload reply.
pub fn document_id(reply: &Value) -> Result<String> {
    reply["documentId"]
        .as_str()
        .map(str::to_string)
        .with_context(|| {
            let message = reply["message"]
                .as_str()
                .unwrap_or("no document id returned");
            format!("the upload wasn't accepted: {message}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(name: &str) -> (PathBuf, Sandbox) {
        let dir = std::env::temp_dir().join(format!(
            "gz-attach-{name}-{}-{}",
            std::process::id(),
            crate::cmd::new_uuid()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/math.rs"), "pub fn add() {}\n// two\n").unwrap();
        std::fs::write(dir.join("notes with space.md"), "hello\n").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(dir.join("chart.png"), [0x89, b'P', b'N', b'G', 0]).unwrap();
        std::fs::write(dir.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        let sandbox = Sandbox::new(&dir).unwrap();
        (dir, sandbox)
    }

    #[test]
    fn parses_mentions_quotes_and_skips_emails() {
        let text =
            "look at @src/math.rs, and @\"notes with space.md\" (mail me@x.com) @src/math.rs";
        assert_eq!(
            parse_mentions(text),
            vec!["src/math.rs", "notes with space.md"]
        );
        assert!(parse_mentions("no mentions @ here").is_empty());
    }

    #[test]
    fn inlines_text_and_lists_folders() {
        let (_dir, sandbox) = workspace("inline");
        let turn = prepare(
            &sandbox,
            "explain @src/math.rs and @src",
            &[],
            &[],
            &UploadTypes::default(),
        )
        .unwrap();
        assert!(turn.prompt.starts_with("explain @src/math.rs and @src\n\n"));
        assert!(turn
            .prompt
            .contains("<file path=\"src/math.rs\">\npub fn add() {}\n// two\n</file>"));
        assert!(turn
            .prompt
            .contains("<directory path=\"src/\">\nmath.rs\n</directory>"));
        assert_eq!(
            turn.notes,
            vec!["Read src/math.rs (2 lines)", "Listed src/ (1 entries)"]
        );
        assert_eq!(turn.display, "explain @src/math.rs and @src");
        assert!(turn.uploads.is_empty());
    }

    #[test]
    fn caps_long_files_and_notes_it() {
        let (dir, sandbox) = workspace("caps");
        let long: String = (0..2500).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("big.log"), long).unwrap();
        let turn = prepare(&sandbox, "@big.log", &[], &[], &UploadTypes::default()).unwrap();
        assert_eq!(turn.notes, vec!["Read big.log (first 2000 of 2500 lines)"]);
        assert!(turn.prompt.contains("[… 500 more lines not included]"));
    }

    #[test]
    fn refuses_secrets_missing_paths_and_unknown_binaries() {
        let (_dir, sandbox) = workspace("refuse");
        let secret = prepare(&sandbox, "@.env", &[], &[], &UploadTypes::default()).unwrap_err();
        assert!(format!("{secret:#}").contains("blocked"), "{secret:#}");
        let missing = prepare(&sandbox, "@nope.rs", &[], &[], &UploadTypes::default()).unwrap_err();
        assert!(missing.to_string().contains("doesn't exist"));
        let binary = prepare(&sandbox, "@blob.bin", &[], &[], &UploadTypes::default()).unwrap_err();
        assert!(binary.to_string().contains("binary"));
        let outside = prepare(
            &sandbox,
            "@../../etc/hosts",
            &[],
            &[],
            &UploadTypes::default(),
        )
        .unwrap_err();
        assert!(format!("{outside:#}").contains("outside"), "{outside:#}");
    }

    #[test]
    fn images_go_to_uploads_by_mention_or_chip() {
        let (dir, sandbox) = workspace("images");
        let pasted = dir.join("chart.png");
        let turn = prepare(
            &sandbox,
            "what is in @chart.png and [Image #1]",
            &[pasted.clone()],
            &[],
            &UploadTypes::default(),
        )
        .unwrap();
        assert_eq!(turn.uploads.len(), 2);
        assert_eq!(turn.notes[0], "Attached chart.png");
        assert_eq!(turn.notes[1], "Attached [Image #1] (chart.png)");
        assert_eq!(turn.prompt, turn.display, "images are not inlined");
        let unused = prepare(
            &sandbox,
            "no chip here",
            &[pasted],
            &[],
            &UploadTypes::default(),
        )
        .unwrap();
        assert!(unused.uploads.is_empty(), "a removed chip isn't uploaded");
    }

    #[test]
    fn a_skill_mention_asks_the_model_to_load_it_unless_a_file_has_that_name() {
        let (dir, sandbox) = workspace("skills");
        std::fs::write(dir.join("notes"), "my notes\n").unwrap();
        let skills = ["pdf-tools".to_string(), "notes".to_string()];
        let turn = prepare(
            &sandbox,
            "fill this form with @pdf-tools",
            &[],
            &skills,
            &UploadTypes::default(),
        )
        .unwrap();
        assert_eq!(turn.notes, vec!["Using skill pdf-tools"]);
        assert!(turn
            .prompt
            .starts_with("fill this form with @pdf-tools\n\n"));
        assert!(turn.prompt.contains("call load_skill") && turn.prompt.contains("`pdf-tools`"));
        assert!(turn.reads.is_empty() && turn.uploads.is_empty());
        let file = prepare(
            &sandbox,
            "read @notes",
            &[],
            &skills,
            &UploadTypes::default(),
        )
        .unwrap();
        assert!(
            file.prompt.contains("my notes"),
            "the file wins: {}",
            file.prompt
        );
        assert!(
            prepare(
                &sandbox,
                "use @pdf-tools",
                &[],
                &[],
                &UploadTypes::default()
            )
            .is_err(),
            "not offered"
        );
    }

    #[test]
    fn a_slash_skill_message_shows_what_was_typed_and_asks_once() {
        let (_dir, sandbox) = workspace("slash-skill");
        let skills = ["foo".to_string()];
        let sent = format!("do it with @foo{}", skill_request(&skills));
        let turn = prepare(&sandbox, &sent, &[], &skills, &UploadTypes::default()).unwrap();
        assert_eq!(turn.display, "do it with @foo");
        assert_eq!(turn.notes, vec!["Using skill foo"]);
        assert_eq!(turn.prompt, sent, "one request, at the end");
        assert_eq!(
            crate::code_ui::replay::typed_text(&turn.prompt),
            turn.display,
            "a conversation rewind finds the saved message"
        );
    }

    #[test]
    fn classifies_by_extension_then_content() {
        let (dir, _sandbox) = workspace("classify");
        let kind = |name: &str| classify(&dir.join(name), &UploadTypes::default()).unwrap();
        assert_eq!(kind("src"), Kind::Directory);
        assert_eq!(kind("chart.png"), Kind::Image);
        assert_eq!(kind("src/math.rs"), Kind::Text);
        assert_eq!(kind("blob.bin"), Kind::Unsupported);
        std::fs::write(dir.join("r.pdf"), b"%PDF").unwrap();
        assert_eq!(kind("r.pdf"), Kind::Document);
    }

    #[test]
    fn legacy_etl_exports_and_csvs_are_uploaded_not_pasted() {
        let (dir, sandbox) = workspace("etl");
        for name in ["wf_orders.XML", "job.item", "load.dtsx", "rows.csv"] {
            std::fs::write(dir.join(name), "<POWERMART/>\n").unwrap();
        }
        let turn = prepare(
            &sandbox,
            "convert @wf_orders.XML @job.item @load.dtsx using @rows.csv",
            &[],
            &[],
            &UploadTypes::default(),
        )
        .unwrap();
        assert_eq!(turn.uploads.len(), 4, "{:?}", turn.notes);
        assert_eq!(turn.prompt, turn.display, "nothing is pasted");
        assert!(turn.reads.is_empty());
        let notes = prepare(
            &sandbox,
            "follow @\"notes with space.md\"",
            &[],
            &[],
            &UploadTypes::default(),
        )
        .unwrap();
        assert!(notes.uploads.is_empty(), "markdown stays inline");
        assert!(notes.prompt.contains("hello"), "{}", notes.prompt);
    }

    #[test]
    fn the_servers_list_of_upload_types_wins_over_the_built_in_one() {
        let (dir, sandbox) = workspace("advertised");
        std::fs::write(dir.join("flow.json"), "{}\n").unwrap();
        std::fs::write(dir.join("rows.csv"), "a,b\n").unwrap();
        let advertised = UploadTypes::from_capabilities(&json!({
            "attachments": {"extensions": ["pdf", "JSON"], "maxFileBytes": 52428800}
        }));
        let turn = prepare(&sandbox, "@flow.json @rows.csv", &[], &[], &advertised).unwrap();
        let uploaded: Vec<_> = turn.uploads.iter().filter_map(|p| p.file_name()).collect();
        assert_eq!(uploaded, ["flow.json"]);
        assert!(
            turn.prompt.contains("<file path=\"rows.csv\">"),
            "{}",
            turn.prompt
        );
        assert_eq!(
            UploadTypes::from_capabilities(&json!({"features": {}})),
            UploadTypes::default(),
            "an older server gets the built-in list"
        );
    }

    #[test]
    fn reads_document_ids_from_upload_replies() {
        assert_eq!(
            document_id(&json!({"documentId": "d1", "status": "success"})).unwrap(),
            "d1"
        );
        let err = document_id(&json!({"error": "x", "message": "too big"})).unwrap_err();
        assert!(err.to_string().contains("too big"));
    }
}
