//! `gz fs get` and `gz fs put` for one file or many, as the web's My Files
//! page does (pages/workSpaces/MyFoldersAndFiles: MyFiles.js `downloadMany`,
//! Container/uploadSelection.js; Utils/myFilesUtils.js). The file manager's
//! routes are in groundzero-file-manager-api blueprints/storage.py.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use super::human_bytes;
use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const FILES: &str = "files";
const GET_FILE_PATH: &str = "/api/storage/getFile";
const GET_FILES_PATH: &str = "/api/storage/getFiles";
const UPLOAD_FILE_PATH: &str = "/api/storage/uploadFile";

/// Downloads one file as itself, or several as the zip `getFiles` builds.
pub async fn download(
    rt: &Runtime,
    connection: &str,
    keys: &[String],
    out: Option<&str>,
) -> Result<()> {
    let (path, body, dest) = match keys {
        [key] => (
            GET_FILE_PATH,
            json!({"ConnectionName": connection, "fileNameWithPrefix": key}),
            single_destination(key, out)?,
        ),
        _ => {
            refuse_shared_names(keys)?;
            let dest =
                PathBuf::from(out.map_or_else(|| format!("{connection}.zip"), str::to_string));
            (
                GET_FILES_PATH,
                json!({"ConnectionName": connection, "fileNames": keys}),
                dest,
            )
        }
    };
    let bytes = rt
        .http
        .download(FILES, path, Some(body), &dest)
        .await
        .map_err(super::explain_storage_forbidden)?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"path": dest.display().to_string(), "bytes": bytes, "files": keys.len()}))
            .await;
    }
    let what = if keys.len() == 1 {
        String::new()
    } else {
        format!("{} files, ", keys.len())
    };
    output::success(&format!(
        "saved {} ({what}{})",
        dest.display(),
        human_bytes(bytes)
    ));
    Ok(())
}

fn single_destination(key: &str, out: Option<&str>) -> Result<PathBuf> {
    match out {
        Some(explicit) => Ok(PathBuf::from(explicit)),
        None => Path::new(key)
            .file_name()
            .map(PathBuf::from)
            .context("--path has no file name; pass --out"),
    }
}

/// The zip names each entry by its file name alone (the connectors'
/// `getFiles`), so two keys with one name would leave one file in it.
fn refuse_shared_names(keys: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for key in keys {
        let name = key.rsplit('/').next().unwrap_or(key);
        if !seen.insert(name) {
            anyhow::bail!(
                "more than one file is named {name}; the zip keeps files by name only, so download those with separate `gz fs get` runs"
            );
        }
    }
    Ok(())
}

/// Uploads each file with its own `uploadFile` call, so every file gets its
/// own outcome; the web's one-request `uploadFiles` stops at the first
/// refused file without saying which files were stored.
pub async fn upload(rt: &Runtime, connection: &str, dir: &str, files: &[String]) -> Result<()> {
    let paths = checked_uploads(files)?;
    let folder = dir.trim_matches('/');
    let meta = json!({"ConnectionName": connection, "filePath": folder});
    let mut rows = Vec::with_capacity(paths.len());
    let mut failures = 0;
    let mut was_forbidden = false;
    for path in &paths {
        let key = upload_key(folder, path);
        let size = std::fs::metadata(path).map(|m| m.len()).ok();
        let outcome = rt
            .http
            .upload_file(FILES, UPLOAD_FILE_PATH, &meta, path, "file", Some("data"))
            .await;
        let (result, detail) = match outcome {
            Ok(_) => (
                "uploaded",
                size.map_or(Value::Null, |n| json!(human_bytes(n))),
            ),
            Err(err) => {
                failures += 1;
                let said = crate::http::readable_error(&format!("{err:#}"));
                was_forbidden |= super::is_forbidden(&said);
                ("failed", json!(said))
            }
        };
        rows.push(json!({
            "file": path.display().to_string(),
            "key": key,
            "result": result,
            "detail": detail,
        }));
    }
    rt.show_columns(&Value::Array(rows), &["file", "key", "result", "detail"])?;
    if failures == 0 {
        return Ok(());
    }
    let hint = if was_forbidden {
        format!("; {}", super::STORAGE_FORBIDDEN_HINT)
    } else {
        String::new()
    };
    anyhow::bail!(
        "{failures} of {} files were not uploaded{hint}",
        paths.len()
    )
}

/// Every file exists and no two share a name (they would land on one key),
/// checked before the first upload.
fn checked_uploads(files: &[String]) -> Result<Vec<PathBuf>> {
    let mut names = HashSet::new();
    files
        .iter()
        .map(|file| {
            let path = PathBuf::from(file);
            if !path.is_file() {
                anyhow::bail!("{file} is not a file");
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .with_context(|| format!("{file} has no file name"))?;
            if !names.insert(name.clone()) {
                anyhow::bail!(
                    "two files are named {name}; they would land on the same key, so upload them to different folders"
                );
            }
            Ok(path)
        })
        .collect()
}

/// Where the file manager stores an upload: `<folder>/<file name>`.
fn upload_key(folder: &str, path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if folder.is_empty() {
        name
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zip_cannot_hold_two_files_of_one_name() {
        let keys = ["raw/a.csv".to_string(), "old/a.csv".to_string()];
        let err = refuse_shared_names(&keys).unwrap_err().to_string();
        assert!(err.contains("more than one file is named a.csv"), "{err}");
        let distinct = ["raw/a.csv".to_string(), "raw/b.csv".to_string()];
        assert!(refuse_shared_names(&distinct).is_ok());
    }

    #[test]
    fn upload_keys_join_the_folder_and_name() {
        assert_eq!(
            upload_key("raw/2024", Path::new("/tmp/x/a.csv")),
            "raw/2024/a.csv"
        );
        assert_eq!(upload_key("", Path::new("a.csv")), "a.csv");
    }

    #[test]
    fn uploads_are_checked_before_any_is_sent() {
        let dir = std::env::temp_dir().join(format!("gz-fs-put-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("x")).unwrap();
        std::fs::create_dir_all(dir.join("y")).unwrap();
        std::fs::write(dir.join("x/a.csv"), "1").unwrap();
        std::fs::write(dir.join("y/a.csv"), "2").unwrap();
        let one = dir.join("x/a.csv").display().to_string();
        let two = dir.join("y/a.csv").display().to_string();
        let err = checked_uploads(&[one.clone(), two])
            .unwrap_err()
            .to_string();
        assert!(err.contains("two files are named a.csv"), "{err}");
        let missing = dir.join("none.csv").display().to_string();
        assert!(checked_uploads(&[missing]).is_err());
        assert_eq!(checked_uploads(&[one]).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
