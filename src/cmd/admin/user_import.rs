//! `gz admin users import` and `import-status`: bulk user import through a
//! Cognito user import job, as the web's Import users dialog does
//! (pages/usersAndGroups/Users.js `useUserImport`, UserDialogs.js
//! `importFileError`; user/User Console/Users & Roles/userActions.js
//! `uploadCsvFile`, `bulkUploadJobStatus`). The Identity API's routes are in
//! identity-management routes/import.routes.mjs and
//! services/user-import-actions.mjs.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use super::access::explain_forbidden;
use crate::cmd::Runtime;
use crate::http::ADMIN_QUERIES;
use crate::output::{self, OutputFormat};

const UPLOAD_PATH: &str = "/upload-users";
const STATUS_PATH: &str = "/bulk-upload-job-status";
/// The web's limit for an import file (UserDialogs.js `MAX_IMPORT_MB`).
const MAX_IMPORT_BYTES: u64 = 100 * 1024 * 1024;
/// How often the web checks a running import (Users.js `IMPORT_POLL_MS`).
const POLL_EVERY: Duration = Duration::from_secs(10);
/// The column Cognito's import CSV must have.
const USERNAME_COLUMN: &str = "cognito:username";
/// Cognito user import job states that do not change any more.
const FINAL_STATES: [&str; 4] = ["Succeeded", "Failed", "Stopped", "Expired"];
const SUCCEEDED: &str = "Succeeded";
const WHAT: &str = "Importing users";
const COLUMNS: [&str; 8] = [
    "jobName",
    "status",
    "importedUsers",
    "skippedUsers",
    "failedUsers",
    "startDate",
    "completionDate",
    "completionMessage",
];

pub(super) async fn import(rt: &Runtime, file: &str, wait: bool) -> Result<()> {
    let path = Path::new(file);
    check_import_file(path)?;
    let reply = rt
        .http
        .upload_file(ADMIN_QUERIES, UPLOAD_PATH, &json!({}), path, "file", None)
        .await
        .map_err(|err| explain_forbidden(err, WHAT))?;
    let job_id = started_job(&reply)?;
    if wait {
        output::info(&format!("import job {job_id} started; waiting for it"));
        return follow(rt, &job_id).await;
    }
    if rt.format != OutputFormat::Table {
        return rt.show(json!({"jobId": job_id, "started": true})).await;
    }
    output::success(&format!("import job {job_id} started"));
    output::info(&format!(
        "follow it with `gz admin users import-status {job_id} --wait`"
    ));
    Ok(())
}

pub(super) async fn status(rt: &Runtime, job_id: &str, wait: bool) -> Result<()> {
    if wait {
        return follow(rt, job_id).await;
    }
    let job = fetch_status(rt, job_id).await?;
    show_job(rt, &job)
}

/// The checks the web makes before uploading, plus the one column Cognito
/// cannot import without, so a wrong file fails here and not in the job.
fn check_import_file(path: &Path) -> Result<()> {
    let is_csv = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"));
    if !is_csv {
        anyhow::bail!(
            "{} is not a .csv file; the import takes Cognito's user import CSV",
            path.display()
        );
    }
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    if size > MAX_IMPORT_BYTES {
        anyhow::bail!(
            "{} is larger than 100 MB, the most one import takes; split it into several files",
            path.display()
        );
    }
    let header = first_line(path)?;
    header_problem(&header).map_or(Ok(()), |problem| {
        anyhow::bail!("{}: {problem}", path.display())
    })
}

fn first_line(path: &Path) -> Result<String> {
    use std::io::BufRead;
    let file =
        std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut line = String::new();
    std::io::BufReader::new(file)
        .read_line(&mut line)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(line)
}

fn header_problem(header: &str) -> Option<String> {
    let columns: Vec<&str> = header
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n'])
        .split(',')
        .map(|column| column.trim().trim_matches('"'))
        .collect();
    if columns.contains(&USERNAME_COLUMN) {
        return None;
    }
    Some(format!(
        "the first line must be the user pool's CSV header, with a {USERNAME_COLUMN} column (get the header from the Cognito console's Import users page)"
    ))
}

/// The job ID from the upload's answer. A refusal Cognito explains comes
/// back as HTTP 200 `{success: false, message}`.
fn started_job(reply: &Value) -> Result<String> {
    if reply["success"] != true {
        let message = reply["message"]
            .as_str()
            .or(reply["error"].as_str())
            .unwrap_or("the identity API did not start the import");
        anyhow::bail!("the import did not start: {message}");
    }
    reply["jobId"]
        .as_str()
        .map(str::to_string)
        .context("the import started, but the reply had no job ID")
}

async fn fetch_status(rt: &Runtime, job_id: &str) -> Result<Value> {
    rt.http
        .request_json(
            ADMIN_QUERIES,
            Method::POST,
            STATUS_PATH,
            &[],
            Some(json!({"jobId": job_id})),
        )
        .await
        .map_err(|err| {
            if format!("{err:#}").contains("HTTP 404") {
                return err.context(format!(
                    "there is no import job {job_id}; check the ID `gz admin users import` printed"
                ));
            }
            explain_forbidden(err, WHAT)
        })
}

fn is_final(job: &Value) -> bool {
    job["status"]
        .as_str()
        .is_some_and(|status| FINAL_STATES.contains(&status))
}

/// Checks the job every ten seconds until it stops changing, then shows it.
/// Fails (exit code 1) unless the import succeeded.
async fn follow(rt: &Runtime, job_id: &str) -> Result<()> {
    let job = loop {
        let job = fetch_status(rt, job_id).await?;
        if is_final(&job) {
            break job;
        }
        if rt.format == OutputFormat::Table && !rt.quiet {
            output::info(&format!(
                "{}: {} so far, checking again in 10 s",
                job["status"].as_str().unwrap_or("unknown"),
                job["importedUsers"]
            ));
        }
        tokio::time::sleep(POLL_EVERY).await;
    };
    show_job(rt, &job)?;
    match job["status"].as_str() {
        Some(SUCCEEDED) => Ok(()),
        status => anyhow::bail!(
            "import job {job_id} ended {}: {}",
            status.unwrap_or("without a status"),
            job["completionMessage"]
                .as_str()
                .unwrap_or("no reason given")
        ),
    }
}

fn show_job(rt: &Runtime, job: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(job, rt.format, rt.limit);
    }
    rt.show_columns(&Value::Array(vec![job.clone()]), &COLUMNS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_needs_the_username_column() {
        assert_eq!(
            header_problem("name,email,email_verified,cognito:mfa_enabled,cognito:username\r\n"),
            None
        );
        assert_eq!(header_problem("\u{feff}\"cognito:username\",email\n"), None);
        let problem = header_problem("username,email\n").unwrap();
        assert!(problem.contains("cognito:username column"), "{problem}");
    }

    #[test]
    fn refuses_files_the_web_refuses() {
        let dir = std::env::temp_dir().join(format!("gz-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("users.txt");
        std::fs::write(&text, "cognito:username\nana\n").unwrap();
        let err = check_import_file(&text).unwrap_err().to_string();
        assert!(err.contains("not a .csv file"), "{err}");
        let csv = dir.join("users.CSV");
        std::fs::write(&csv, "cognito:username,email\nana,ana@x.test\n").unwrap();
        assert!(check_import_file(&csv).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_refused_upload_says_why() {
        let err = started_job(&json!({"success": false,
            "message": "Precondition not met: An import job is already active or none are in a stopped/expired state."}))
        .unwrap_err()
        .to_string();
        assert!(err.contains("already active"), "{err}");
        assert_eq!(
            started_job(&json!({"success": true, "jobId": "import-1"})).unwrap(),
            "import-1"
        );
    }

    #[test]
    fn only_finished_states_end_the_wait() {
        assert!(is_final(&json!({"status": "Succeeded"})));
        assert!(is_final(&json!({"status": "Failed"})));
        assert!(!is_final(&json!({"status": "InProgress"})));
        assert!(!is_final(&json!({"status": "Pending"})));
    }
}
