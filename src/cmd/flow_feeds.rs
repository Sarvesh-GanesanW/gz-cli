//! `gz flows feeds`: file feeds, which watch a storage folder and load new
//! files into a lakehouse table in batches. The web app keeps them in the
//! Flows home's Feeds view (feeds/feedModel.js `FEEDS_HOME_PATH`), so gz
//! keeps them under `gz flows`. Routes: feeds/api.py under `/v1/file-feeds`;
//! calls as flowUtils.js `listFileFeeds` … `getFeedHealth` make them.

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::{FeedFileState, FileFeedsAction};
use crate::cmd::flow_api::{self, feed_path, money};
use crate::cmd::flow_draft::write_new_file;
use crate::cmd::flow_triggers::require_offset;
use crate::cmd::flows::project_query;
use crate::cmd::{confirm, Runtime};
use crate::output::{self, OutputFormat};

/// A starting feed for `gz flows feeds init` (README "File feeds", the
/// create body; feeds/model.py `FeedCreate`).
pub const FEED_EXAMPLE: &str = r#"# A Groundzero file feed: watches a folder and loads new files into a lakehouse table.
# Try the folder first:  gz flows feeds preview --connection retail --folder landing/orders/ --pattern "orders_*.csv"
# Create it:             gz flows feeds create -f feed.yaml
projectId: 1                     # the DE/ML project its loader ETL job goes in
name: orders-landing
connectionName: retail           # an S3, Azure Blob or GCS connection
folder: landing/orders/
includeSubfolders: false
filePattern: "orders_*.csv"      # file names, not folders
format: csv                      # csv, json or parquet (Azure Blob: csv only)
formatOptions: {header: true}
target:                          # the GZ Lakehouse connection, database and table
  connection: Lakehouse
  namespace: sales
  table: orders
schemaMode: fixed                # fixed fails a file with new columns; evolving adds them
checks:
  notEmpty: true
  sameColumns: true
  skipRepeats: true
  rules:                         # up to 20; op: >=, >, <=, <, =, !=, notNull
    - {column: order_total, op: ">=", value: 0}
onBadFile: skip                  # skip sets a bad file aside; stop stops the feed
loadEverySeconds: 300            # 60 to 86400; price the choice: gz flows feeds cost
batchMaxFiles: 100
batchMaxBytes: 1073741824
batchMaxWaitSeconds: 0
compute: {computeId: 3, rteName: gz-spark-3.5, minimumWorkers: 1, maximumWorkers: 2}
runAs: Nightly runner            # a Groundzero Flows connection; its account loads the files
isEnabled: true
"#;

/// Page sizes unless --limit says otherwise, and the provider's maximums.
const BATCHES_PAGE: usize = 50;
const BATCHES_PAGE_MAX: usize = 500;
const FILES_PAGE: usize = 100;
const FILES_PAGE_MAX: usize = 1000;

const BATCH_COLUMNS: &[&str] = &[
    "batchId",
    "status",
    "fileCount",
    "totalBytes",
    "rowsLoaded",
    "rowsRejected",
    "costUsd",
    "startedAt",
    "loadedAt",
    "finishedAt",
    "error",
];
const FILE_COLUMNS: &[&str] = &[
    "fileId",
    "name",
    "state",
    "sizeBytes",
    "arrivedAt",
    "batchId",
    "rowsLoaded",
    "rowsRejected",
    "loadedAt",
    "error",
];

pub async fn feeds(rt: &Runtime, action: &FileFeedsAction) -> Result<()> {
    match action {
        FileFeedsAction::List { project } => list(rt, project).await,
        FileFeedsAction::Get { feed } => get(rt, *feed).await,
        FileFeedsAction::Init { path, force } => {
            write_new_file(path, FEED_EXAMPLE, *force)?;
            output::success(&format!(
                "wrote {path} · fill it in, then: gz flows feeds create -f {path}"
            ));
            Ok(())
        }
        FileFeedsAction::Create { file } => {
            let feed = load_object(file)?;
            let created = flow_api::send(rt, Method::POST, "/file-feeds", Some(feed)).await?;
            let message = format!(
                "created feed {} with its loader job · watch it: gz flows feeds health {}",
                created["feedId"], created["feedId"]
            );
            flow_api::done(rt, &message, created)
        }
        FileFeedsAction::Update {
            feed,
            file,
            name,
            owner,
            file_pattern,
            load_every,
        } => {
            let flags = UpdateFlags {
                name: name.as_deref(),
                owner: owner.as_deref(),
                file_pattern: file_pattern.as_deref(),
                load_every: *load_every,
            };
            let changes = update_body(file.as_deref().map(load_object).transpose()?, &flags)?;
            let changed =
                flow_api::send(rt, Method::PATCH, &feed_path(*feed, ""), Some(changes)).await?;
            flow_api::done(rt, &format!("feed {feed} updated"), changed)
        }
        FileFeedsAction::Delete {
            feed,
            keep_loader_job,
            yes,
        } => {
            let what = if *keep_loader_job {
                "and its file ledger, keeping its loader job"
            } else {
                "with its file ledger and loader job"
            };
            confirm(*yes, &format!("Delete feed {feed} {what}?"))?;
            let query = if *keep_loader_job {
                vec![("keepLoaderJob".to_string(), "true".to_string())]
            } else {
                Vec::new()
            };
            flow_api::call(rt, Method::DELETE, &feed_path(*feed, ""), &query, None).await?;
            flow_api::done(
                rt,
                &format!("feed {feed} deleted"),
                json!({"deleted": feed}),
            )
        }
        FileFeedsAction::Pause { feed } => {
            let paused =
                flow_api::send(rt, Method::POST, &feed_path(*feed, "/pause"), None).await?;
            flow_api::done(
                rt,
                &format!("feed {feed} paused; a loading batch still finishes"),
                paused,
            )
        }
        FileFeedsAction::Resume { feed } => {
            let resumed =
                flow_api::send(rt, Method::POST, &feed_path(*feed, "/resume"), None).await?;
            flow_api::done(
                rt,
                &format!("feed {feed} is live and looks for files now"),
                resumed,
            )
        }
        FileFeedsAction::Batches {
            feed,
            before,
            from,
            to,
        } => {
            let limit = flow_api::page_size(rt, BATCHES_PAGE, BATCHES_PAGE_MAX)?;
            let mut query = vec![("limit".to_string(), limit.to_string())];
            push_some(&mut query, "beforeBatchId", before.map(|id| id.to_string()));
            push_window(&mut query, from.as_deref(), to.as_deref())?;
            let listed = flow_api::get(rt, &feed_path(*feed, "/batches"), &query).await?;
            show_page(rt, &listed, BATCH_COLUMNS, limit, |last| {
                format!(
                    "more: gz flows feeds batches {feed} --before {}",
                    last["batchId"]
                )
            })
        }
        FileFeedsAction::Files {
            feed,
            state,
            batch,
            search,
            from,
            to,
            after,
        } => {
            let limit = flow_api::page_size(rt, FILES_PAGE, FILES_PAGE_MAX)?;
            let mut query = Vec::new();
            push_some(
                &mut query,
                "state",
                state.map(|s| state_word(s).to_string()),
            );
            push_some(&mut query, "batchId", batch.map(|id| id.to_string()));
            push_some(&mut query, "search", search.clone());
            push_window(&mut query, from.as_deref(), to.as_deref())?;
            query.push(("limit".to_string(), limit.to_string()));
            push_some(&mut query, "afterFileId", after.map(|id| id.to_string()));
            let listed = flow_api::get(rt, &feed_path(*feed, "/files"), &query).await?;
            show_page(rt, &listed, FILE_COLUMNS, limit, |last| {
                format!(
                    "more: gz flows feeds files {feed} --after {}",
                    last["fileId"]
                )
            })?;
            if rt.format == OutputFormat::Table {
                if let Some(counts) = counts_line(&listed["counts"]) {
                    output::info(&counts);
                }
            }
            Ok(())
        }
        FileFeedsAction::Replay {
            feed,
            file_ids,
            batch,
            yes,
        } => {
            let (body, what) = match batch {
                Some(batch) => (
                    json!({"batchId": batch}),
                    format!("the failed and skipped files of batch {batch}"),
                ),
                None => (
                    json!({"fileIds": file_ids}),
                    format!("{} file(s)", file_ids.len()),
                ),
            };
            confirm(
                *yes,
                &format!("Load {what} of feed {feed} again in its next batch?"),
            )?;
            let replayed =
                flow_api::send(rt, Method::POST, &feed_path(*feed, "/replay"), Some(body)).await?;
            let message = format!(
                "{} file(s) load again in feed {feed}'s next batch",
                replayed["replayed"]
            );
            flow_api::done(rt, &message, replayed)
        }
        FileFeedsAction::Health { feed, hours } => health(rt, *feed, *hours).await,
        FileFeedsAction::Preview {
            connection,
            folder,
            pattern,
            subfolders,
            feed,
        } => {
            let mut body = json!({
                "connectionName": connection,
                "folder": folder,
                "filePattern": pattern,
                "includeSubfolders": subfolders,
            });
            if let Some(feed) = feed {
                body["feedId"] = json!(feed);
            }
            let listed =
                flow_api::send(rt, Method::POST, "/file-feeds/preview", Some(body)).await?;
            if rt.format != OutputFormat::Table {
                return rt.show(listed).await;
            }
            rt.show_columns(
                &listed,
                &["name", "matches", "sizeBytes", "lastModified", "objectKey"],
            )?;
            let truncated = if listed["truncated"].as_bool() == Some(true) {
                " (the listing stopped early: the folder is too large to list whole)"
            } else {
                ""
            };
            output::info(&format!(
                "{} of {} files match{truncated}",
                listed["matched"], listed["listed"]
            ));
            Ok(())
        }
        FileFeedsAction::Cost {
            window,
            files_per_day,
            feed,
        } => cost(rt, *window, *files_per_day, *feed).await,
    }
}

fn state_word(state: FeedFileState) -> &'static str {
    match state {
        FeedFileState::Pending => "pending",
        FeedFileState::Loading => "loading",
        FeedFileState::Loaded => "loaded",
        FeedFileState::Skipped => "skipped",
        FeedFileState::Failed => "failed",
    }
}

fn push_some(query: &mut Vec<(String, String)>, key: &str, value: Option<String>) {
    if let Some(value) = value {
        query.push((key.to_string(), value));
    }
}

/// An arrival window: `from` (included) and `to` (left out), each with its
/// UTC offset, as the provider requires (422 `WindowInvalid` otherwise).
fn push_window(
    query: &mut Vec<(String, String)>,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<()> {
    for (flag, key, value) in [("--from", "from", from), ("--to", "to", to)] {
        if let Some(value) = value {
            require_offset(flag, value)?;
            query.push((key.to_string(), value.to_string()));
        }
    }
    Ok(())
}

/// A page of a list, with the command for the next page when it is full.
fn show_page(
    rt: &Runtime,
    listed: &Value,
    columns: &[&str],
    limit: usize,
    next: impl Fn(&Value) -> String,
) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(listed, rt.format, rt.limit);
    }
    let items = listed["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        output::info("nothing here yet");
        return Ok(());
    }
    rt.show_columns(listed, columns)?;
    if items.len() == limit {
        if let Some(last) = items.last() {
            output::info(&next(last));
        }
    }
    Ok(())
}

fn counts_line(counts: &Value) -> Option<String> {
    let map = counts.as_object()?;
    let parts: Vec<String> = ["pending", "loading", "loaded", "skipped", "failed"]
        .iter()
        .filter_map(|state| {
            let count = map.get(*state)?.as_u64().filter(|n| *n > 0)?;
            Some(format!("{count} {state}"))
        })
        .collect();
    let all = map.get("all").and_then(Value::as_u64).unwrap_or(0);
    Some(format!("{all} files: {}", parts.join(" · ")))
}

/// Reads a YAML or JSON object (a feed, or the fields to change).
fn load_object(path: &str) -> Result<Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
    let value: Value = if path.to_ascii_lowercase().ends_with(".json") {
        serde_json::from_str(&text).with_context(|| format!("{path} is not valid JSON"))?
    } else {
        serde_yaml::from_str(&text).with_context(|| format!("{path} is not valid YAML or JSON"))?
    };
    if !value.is_object() {
        bail!("{path} must hold an object of feed settings (see gz flows feeds init)");
    }
    Ok(value)
}

pub struct UpdateFlags<'a> {
    pub name: Option<&'a str>,
    pub owner: Option<&'a str>,
    pub file_pattern: Option<&'a str>,
    pub load_every: Option<u32>,
}

/// The PATCH: the file's fields with the flags over them. `projectId` and
/// `isEnabled` can't change this way (feeds/model.py `FeedUpdate`).
pub fn update_body(file: Option<Value>, flags: &UpdateFlags) -> Result<Value> {
    let mut changes = match file {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if changes.contains_key("projectId") {
        bail!("take projectId out of the file: a feed's project can't change (make a new feed in the other project)");
    }
    if changes.contains_key("isEnabled") {
        bail!("take isEnabled out of the file: switch a feed off and on with gz flows feeds pause|resume");
    }
    let mut set = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            changes.insert(key.to_string(), value);
        }
    };
    set("name", flags.name.map(Value::from));
    set("owner", flags.owner.map(Value::from));
    set("filePattern", flags.file_pattern.map(Value::from));
    set("loadEverySeconds", flags.load_every.map(Value::from));
    if changes.is_empty() {
        bail!("nothing to change: pass --file with the fields to change, or --name, --owner, --file-pattern, --load-every");
    }
    Ok(Value::Object(changes))
}

fn target_text(target: &Value) -> Option<String> {
    let part = |key: &str| target[key].as_str();
    Some(format!(
        "{}.{}.{}",
        part("connection")?,
        part("namespace")?,
        part("table")?
    ))
}

async fn list(rt: &Runtime, projects: &[i64]) -> Result<()> {
    let listed = flow_api::get(rt, "/file-feeds", &project_query(projects)).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let rows: Vec<Value> = listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|feed| {
            json!({
                "feedId": feed["feedId"],
                "name": feed["name"],
                "status": feed["status"],
                "projectId": feed["projectId"],
                "source": format!("{}:{}{}", feed["connectionName"].as_str().unwrap_or("?"),
                    feed["folder"].as_str().unwrap_or_default(),
                    feed["filePattern"].as_str().unwrap_or("*")),
                "target": target_text(&feed["target"]),
                "pendingFiles": feed["pendingFiles"],
                "lastBatch": feed["lastBatchStatus"],
                "lastBatchAt": feed["lastBatchAt"],
                "arrival": feed["arrivalStatus"],
                "lastError": feed["lastError"],
            })
        })
        .collect();
    if rows.is_empty() {
        output::info("no file feeds you may see · start one: gz flows feeds init");
        return Ok(());
    }
    flow_api::table(
        rt,
        rows,
        &[
            "feedId",
            "name",
            "status",
            "projectId",
            "source",
            "target",
            "pendingFiles",
            "lastBatch",
            "lastBatchAt",
            "arrival",
            "lastError",
        ],
    )
}

async fn get(rt: &Runtime, feed: i64) -> Result<()> {
    let found = flow_api::get(rt, &feed_path(feed, ""), &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(found).await;
    }
    flow_api::record(&[
        ("feedId", &found["feedId"]),
        ("name", &found["name"]),
        ("status", &found["status"]),
        ("owner", &found["owner"]),
        ("projectId", &found["projectId"]),
        ("connection", &found["connectionName"]),
        ("connectionType", &found["connectionType"]),
        ("folder", &found["folder"]),
        ("includeSubfolders", &found["includeSubfolders"]),
        ("filePattern", &found["filePattern"]),
        ("format", &found["format"]),
        ("target", &json!(target_text(&found["target"]))),
        ("schemaMode", &found["schemaMode"]),
        ("onBadFile", &found["onBadFile"]),
        ("loadEverySeconds", &found["loadEverySeconds"]),
        ("runAs", &found["runAs"]),
        ("loaderJob", &found["loaderJob"]["jobName"]),
        ("nextPollAt", &found["nextPollAt"]),
        ("lastPolledAt", &found["lastPolledAt"]),
        ("lastError", &found["lastError"]),
        ("stopReason", &found["stopReason"]),
    ]);
    let used_by = found["usedBy"].as_array().cloned().unwrap_or_default();
    if !used_by.is_empty() {
        println!("flows it starts:");
        output::print_with_columns(
            &Value::Array(used_by),
            rt.format,
            rt.limit,
            &[
                "flowId",
                "flowName",
                "triggerId",
                "name",
                "isEnabled",
                "lastFiredAt",
                "lastRunId",
            ],
        )?;
    }
    Ok(())
}

async fn health(rt: &Runtime, feed: i64, hours: u32) -> Result<()> {
    let query = [("hours".to_string(), hours.to_string())];
    let found = flow_api::get(rt, &feed_path(feed, "/health"), &query).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(found).await;
    }
    flow_api::record(&[
        ("status", &found["status"]),
        ("arrival", &found["arrivalStatus"]),
        ("lastFileAt", &found["lastFileAt"]),
        ("expectedBy", &found["expectedBy"]),
        ("lastLoadedAt", &found["lastLoadedAt"]),
        ("pendingFiles", &found["pendingFiles"]),
        ("loadingFiles", &found["loadingFiles"]),
        ("rowsToday", &found["rowsToday"]),
        ("failedThisWeek", &found["failedThisWeek"]),
        ("batchesThisWeek", &found["batchesThisWeek"]),
        ("costThisWeek", &json!(money(&found["costThisWeekUsd"]))),
        ("nextPollAt", &found["nextPollAt"]),
        ("lastError", &found["lastError"]),
        ("stopReason", &found["stopReason"]),
    ]);
    let busy: Vec<Value> = found["hours"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|hour| {
            ["pending", "loading", "loaded", "skipped", "failed"]
                .iter()
                .any(|state| hour[*state].as_u64().unwrap_or(0) > 0)
        })
        .cloned()
        .collect();
    if busy.is_empty() {
        output::info(&format!("no files arrived in the last {hours} hours"));
        return Ok(());
    }
    output::print_with_columns(
        &Value::Array(busy),
        rt.format,
        rt.limit,
        &[
            "hour",
            "pending",
            "loading",
            "loaded",
            "skipped",
            "failed",
            "rowsLoaded",
        ],
    )?;
    output::info(&format!("hours with files, of the last {hours}"));
    Ok(())
}

async fn cost(
    rt: &Runtime,
    window: Option<u32>,
    files_per_day: Option<f64>,
    feed: Option<i64>,
) -> Result<()> {
    let mut query = Vec::new();
    push_some(&mut query, "windowSeconds", window.map(|w| w.to_string()));
    push_some(
        &mut query,
        "filesPerDay",
        files_per_day.map(|n| n.to_string()),
    );
    push_some(&mut query, "feedId", feed.map(|id| id.to_string()));
    let estimate = flow_api::get(rt, "/file-feeds/cost-estimate", &query).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(estimate).await;
    }
    let mut windows: Vec<Value> = estimate["windows"].as_array().cloned().unwrap_or_default();
    if let Some(selected) = estimate["selected"].as_object() {
        let seconds = selected.get("windowSeconds");
        if !windows.iter().any(|w| w.get("windowSeconds") == seconds) {
            windows.push(Value::Object(selected.clone()));
        }
    }
    let rows: Vec<Value> = windows
        .iter()
        .map(|w| {
            json!({
                "loadEvery": w["windowSeconds"].as_u64().map(window_text),
                "expectedMonthly": money(&w["expectedMonthlyUsd"]),
                "batchesExpected": w["batchesPerMonthExpected"],
                "maxMonthly": money(&w["maxMonthlyUsd"]),
                "batchesMax": w["batchesPerMonthMax"],
            })
        })
        .collect();
    flow_api::table(
        rt,
        rows,
        &[
            "loadEvery",
            "expectedMonthly",
            "batchesExpected",
            "maxMonthly",
            "batchesMax",
        ],
    )?;
    let assumptions = &estimate["assumptions"];
    let files = match estimate["filesPerDay"].as_f64() {
        Some(files) => format!("{files} files a day, "),
        None => "no expected files a day (pass --files-per-day), ".to_string(),
    };
    output::info(&format!(
        "about: {files}a {}s load per batch at ${}/hour, ${} a month to watch the folder",
        assumptions["loadSecondsPerBatch"],
        assumptions["computeUsdPerHour"],
        assumptions["watchUsdPerMonth"]
    ));
    Ok(())
}

fn window_text(seconds: u64) -> String {
    match seconds {
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_is_a_whole_create_body() {
        let feed: Value = serde_yaml::from_str(FEED_EXAMPLE).unwrap();
        for key in [
            "projectId",
            "name",
            "connectionName",
            "format",
            "target",
            "compute",
            "runAs",
        ] {
            assert!(!feed[key].is_null(), "{key} is required on create");
        }
        assert_eq!(feed["checks"]["rules"][0]["op"], ">=");
        assert_eq!(
            target_text(&feed["target"]).unwrap(),
            "Lakehouse.sales.orders"
        );
    }

    #[test]
    fn an_update_puts_flags_over_the_file_and_refuses_fixed_fields() {
        let flags = UpdateFlags {
            name: Some("renamed"),
            owner: None,
            file_pattern: None,
            load_every: Some(900),
        };
        let body = update_body(
            Some(json!({"name": "old", "schemaMode": "evolving"})),
            &flags,
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"name": "renamed", "schemaMode": "evolving", "loadEverySeconds": 900})
        );
        let none = UpdateFlags {
            name: None,
            owner: None,
            file_pattern: None,
            load_every: None,
        };
        assert!(update_body(None, &none).is_err());
        assert!(update_body(Some(json!({"isEnabled": false})), &none).is_err());
        assert!(update_body(Some(json!({"projectId": 2})), &none).is_err());
    }

    #[test]
    fn windows_need_offsets() {
        let mut query = Vec::new();
        assert!(push_window(&mut query, Some("2026-11-19T10:00:00Z"), None).is_ok());
        assert_eq!(
            query,
            vec![("from".to_string(), "2026-11-19T10:00:00Z".to_string())]
        );
        assert!(push_window(&mut query, None, Some("2026-11-19")).is_err());
    }

    #[test]
    fn counts_and_windows_read_plainly() {
        assert_eq!(
            counts_line(&json!({"pending": 2, "loading": 0, "loaded": 7, "skipped": 0, "failed": 1, "all": 10})).unwrap(),
            "10 files: 2 pending · 7 loaded · 1 failed"
        );
        assert_eq!(window_text(300), "5m");
        assert_eq!(window_text(3600), "1h");
        assert_eq!(window_text(90), "90s");
    }
}
