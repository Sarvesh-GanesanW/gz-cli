//! `gz fs cp` and `gz fs mv`: copy or move files within a storage connection
//! or between two, with the file manager's `POST /api/storage/copyFiles` and
//! `moveFiles` (groundzero-file-manager-api blueprints/storage.py,
//! storageEngine/fileTransfers.py). A call takes at most 1000 files and
//! stops starting new ones after about 45 seconds; the files it did not get
//! to come back as `unfinished` and are sent again here until none are left.

use anyhow::Result;
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{FsOverwrite, FsTransferArgs};
use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const FILES: &str = "files";
const COPY_PATH: &str = "/api/storage/copyFiles";
const MOVE_PATH: &str = "/api/storage/moveFiles";
/// fileTransfers.py `MAX_FILES_PER_CALL`.
const MAX_FILES_PER_CALL: usize = 1000;
/// fileTransfers.py `MAX_KEY_CHARACTERS`.
const MAX_KEY_CHARACTERS: usize = 1024;
const SEPARATOR: char = '/';

/// The long help of `gz fs cp` and `gz fs mv`.
pub const TRANSFER_HELP: &str = "Copy or move files within a storage connection, or to another S3, Azure Blob or GCS connection.\n\nName the files by key. --to gives a single file its new key; --to-dir puts each file in that folder under its own name. A move deletes each source only after its copy succeeded.\n\nA file already at the target fails by default; --overwrite skip leaves it and reports it skipped, --overwrite replace replaces it (gz asks first; --yes to skip asking).\n\nEach file is reported as done, skipped or failed with the reason. Any number of files can be named: gz sends them 1000 at a time and sends again whatever a call did not get to. The command fails if any file failed or was left unfinished.";

/// Copy or move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Copy,
    Move,
}

impl Kind {
    fn path(self) -> &'static str {
        match self {
            Kind::Copy => COPY_PATH,
            Kind::Move => MOVE_PATH,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Kind::Copy => "copied",
            Kind::Move => "moved",
        }
    }
}

/// One file's source and target key, as the route takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pair {
    from: String,
    to: String,
}

impl Pair {
    fn as_json(&self) -> Value {
        json!({"from": self.from, "to": self.to})
    }
}

/// Everything the calls reported, in the route's own lists.
#[derive(Debug, Default)]
struct Report {
    done: Vec<Value>,
    skipped: Vec<Value>,
    failed: Vec<Value>,
    unfinished: Vec<Value>,
}

impl Report {
    fn absorb(&mut self, reply: &Value) -> Vec<Value> {
        let list = |key: &str| reply[key].as_array().cloned().unwrap_or_default();
        self.done.extend(list("done"));
        self.skipped.extend(list("skipped"));
        self.failed.extend(list("failed"));
        list("unfinished")
    }

    fn as_json(&self) -> Value {
        json!({
            "done": self.done,
            "skipped": self.skipped,
            "failed": self.failed,
            "unfinished": self.unfinished,
        })
    }

    /// One table row per file: its keys, outcome and the size or reason.
    fn rows(&self) -> Vec<Value> {
        let row = |item: &Value, result: &str, detail: Value| json!({"from": item["from"], "to": item["to"], "result": result, "detail": detail});
        let done = self
            .done
            .iter()
            .map(|item| row(item, "done", bytes_text(&item["bytes"])));
        let skipped = self
            .skipped
            .iter()
            .map(|item| row(item, "skipped", skip_reason(&item["reason"])));
        let failed = self
            .failed
            .iter()
            .map(|item| row(item, "failed", item["message"].clone()));
        let unfinished = self.unfinished.iter().map(|item| {
            row(
                item,
                "unfinished",
                json!("not reached; run the command again for it"),
            )
        });
        done.chain(skipped)
            .chain(failed)
            .chain(unfinished)
            .collect()
    }

    fn is_complete(&self) -> bool {
        self.failed.is_empty() && self.unfinished.is_empty()
    }
}

fn bytes_text(bytes: &Value) -> Value {
    bytes
        .as_u64()
        .map_or(Value::Null, |n| json!(super::human_bytes(n)))
}

fn skip_reason(reason: &Value) -> Value {
    match reason.as_str() {
        Some("exists") => json!("a file is already at the target"),
        _ => reason.clone(),
    }
}

pub async fn run(rt: &Runtime, kind: Kind, args: &FsTransferArgs) -> Result<()> {
    let pairs = pairs(args)?;
    if args.overwrite == FsOverwrite::Replace {
        crate::cmd::confirm(
            args.confirm.yes,
            "Replace files that already exist at the target?",
        )?;
    }
    let mut report = Report::default();
    for batch in pairs.chunks(MAX_FILES_PER_CALL) {
        if let Err(err) = send_until_settled(rt, kind, args, batch, &mut report).await {
            // Earlier calls' files are already copied or moved; say which.
            if !report.rows().is_empty() {
                show(rt, kind, &report)?;
            }
            return Err(err);
        }
    }
    show(rt, kind, &report)?;
    if report.is_complete() {
        return Ok(());
    }
    anyhow::bail!(
        "{} of {} files were not {}",
        report.failed.len() + report.unfinished.len(),
        pairs.len(),
        kind.verb()
    )
}

/// Sends one batch, then whatever it left unfinished, until nothing is left
/// or a call makes no progress (then those files are reported unfinished).
async fn send_until_settled(
    rt: &Runtime,
    kind: Kind,
    args: &FsTransferArgs,
    batch: &[Pair],
    report: &mut Report,
) -> Result<()> {
    let mut files: Vec<Value> = batch.iter().map(Pair::as_json).collect();
    while !files.is_empty() {
        let body = request_body(args, &files);
        let reply = rt
            .http
            .request_json(FILES, Method::POST, kind.path(), &[], Some(body))
            .await
            .map_err(super::explain_storage_forbidden)?;
        let unfinished = report.absorb(&reply);
        if unfinished.len() >= files.len() {
            report.unfinished.extend(unfinished);
            return Ok(());
        }
        files = unfinished;
    }
    Ok(())
}

fn request_body(args: &FsTransferArgs, files: &[Value]) -> Value {
    let mut body = json!({
        "ConnectionName": args.connection,
        "files": files,
        "overwrite": args.overwrite.as_str(),
    });
    if let Some(target) = &args.to_connection {
        body["TargetConnectionName"] = json!(target);
    }
    body
}

fn show(rt: &Runtime, kind: Kind, report: &Report) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&report.as_json(), rt.format, rt.limit);
    }
    rt.show_columns(
        &Value::Array(report.rows()),
        &["from", "to", "result", "detail"],
    )?;
    let mut parts = vec![format!("{} {}", kind.verb(), report.done.len())];
    for (count, what) in [
        (report.skipped.len(), "skipped"),
        (report.failed.len(), "failed"),
        (report.unfinished.len(), "unfinished"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {what}"));
        }
    }
    output::info(&parts.join(", "));
    Ok(())
}

/// The source and target of each named file, checked as the route checks
/// them so a mistake fails before anything is copied.
fn pairs(args: &FsTransferArgs) -> Result<Vec<Pair>> {
    for key in &args.keys {
        check_key(key)?;
    }
    let pairs: Vec<Pair> = match (&args.to, &args.to_dir) {
        (Some(to), _) => {
            let [from] = args.keys.as_slice() else {
                anyhow::bail!(
                    "--to names one file's new key; for {} files use --to-dir",
                    args.keys.len()
                );
            };
            vec![Pair {
                from: from.clone(),
                to: to.clone(),
            }]
        }
        (None, Some(dir)) => args
            .keys
            .iter()
            .map(|from| Pair {
                from: from.clone(),
                to: key_in_folder(dir, file_name(from)),
            })
            .collect(),
        (None, None) => anyhow::bail!("name the target with --to or --to-dir"),
    };
    for pair in &pairs {
        check_key(&pair.to)?;
    }
    refuse_shared_targets(&pairs)?;
    Ok(pairs)
}

fn file_name(key: &str) -> &str {
    key.rsplit(SEPARATOR).next().unwrap_or(key)
}

fn key_in_folder(dir: &str, name: &str) -> String {
    let dir = dir.trim_matches(SEPARATOR);
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}{SEPARATOR}{name}")
    }
}

/// fileTransfers.py `key_problem`: a path inside the connection, not a
/// folder, with no empty, "." or ".." part.
fn check_key(key: &str) -> Result<()> {
    let problem = if key.is_empty() {
        Some("must be a file path".to_string())
    } else if key.chars().count() > MAX_KEY_CHARACTERS {
        Some(format!("must be at most {MAX_KEY_CHARACTERS} characters"))
    } else if key.contains('\\') || key.chars().any(char::is_control) {
        Some("may not hold a backslash or control character".to_string())
    } else if key
        .split(SEPARATOR)
        .any(|part| matches!(part, "" | "." | ".."))
    {
        Some("must be a path such as \"folder/file.csv\", without \"..\", \".\", \"//\", or a leading or trailing \"/\"".to_string())
    } else {
        None
    };
    match problem {
        Some(problem) => anyhow::bail!("\"{key}\" {problem}"),
        None => Ok(()),
    }
}

fn refuse_shared_targets(pairs: &[Pair]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for pair in pairs {
        if !seen.insert(pair.to.as_str()) {
            anyhow::bail!(
                "two files would go to {}; copy files with the same name in separate commands",
                pair.to
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Confirm;

    fn args(keys: &[&str], to: Option<&str>, to_dir: Option<&str>) -> FsTransferArgs {
        FsTransferArgs {
            connection: "landing".into(),
            to_connection: None,
            to: to.map(str::to_string),
            to_dir: to_dir.map(str::to_string),
            overwrite: FsOverwrite::Fail,
            keys: keys.iter().map(|k| k.to_string()).collect(),
            confirm: Confirm { yes: false },
        }
    }

    #[test]
    fn to_dir_keeps_each_file_name() {
        let pairs = pairs(&args(&["raw/a.csv", "b.csv"], None, Some("/archive/2024/"))).unwrap();
        assert_eq!(pairs[0].to, "archive/2024/a.csv");
        assert_eq!(pairs[1].to, "archive/2024/b.csv");
        let top = pairs_of(&["raw/a.csv"], None, Some(""));
        assert_eq!(top[0].to, "a.csv");
    }

    fn pairs_of(keys: &[&str], to: Option<&str>, to_dir: Option<&str>) -> Vec<Pair> {
        pairs(&args(keys, to, to_dir)).unwrap()
    }

    #[test]
    fn to_renames_exactly_one_file() {
        let renamed = pairs_of(&["raw/a.csv"], Some("raw/b.csv"), None);
        assert_eq!(
            renamed,
            [Pair {
                from: "raw/a.csv".into(),
                to: "raw/b.csv".into()
            }]
        );
        let err = pairs(&args(&["a.csv", "b.csv"], Some("c.csv"), None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("use --to-dir"), "{err}");
    }

    #[test]
    fn keys_are_checked_like_the_server_checks_them() {
        for bad in ["/a.csv", "raw/", "raw//a.csv", "../a.csv", "raw\\a.csv", ""] {
            assert!(check_key(bad).is_err(), "{bad}");
        }
        assert!(check_key("raw/2024/a.csv").is_ok());
    }

    #[test]
    fn two_files_with_one_target_are_refused() {
        let err = pairs(&args(&["x/a.csv", "y/a.csv"], None, Some("z")))
            .unwrap_err()
            .to_string();
        assert!(err.contains("two files would go to z/a.csv"), "{err}");
    }

    #[test]
    fn the_body_names_the_target_connection_only_when_given() {
        let mut same = args(&["a.csv"], None, Some("b"));
        let files = [json!({"from": "a.csv", "to": "b/a.csv"})];
        let body = request_body(&same, &files);
        assert!(body.get("TargetConnectionName").is_none());
        assert_eq!(body["overwrite"], "fail");
        same.to_connection = Some("archive".into());
        assert_eq!(
            request_body(&same, &files)["TargetConnectionName"],
            "archive"
        );
    }

    #[test]
    fn rows_read_as_outcomes() {
        let mut report = Report::default();
        let left = report.absorb(&json!({
            "done": [{"from": "a", "to": "b", "bytes": 2048}],
            "skipped": [{"from": "c", "to": "d", "reason": "exists"}],
            "failed": [{"from": "e", "to": "f", "message": "The file does not exist."}],
            "unfinished": [{"from": "g", "to": "h"}]
        }));
        assert_eq!(left, [json!({"from": "g", "to": "h"})]);
        let rows = report.rows();
        assert_eq!(rows[0]["detail"], "2.0 KB");
        assert_eq!(rows[1]["detail"], "a file is already at the target");
        assert_eq!(rows[2]["result"], "failed");
        assert!(!report.is_complete());
    }
}
