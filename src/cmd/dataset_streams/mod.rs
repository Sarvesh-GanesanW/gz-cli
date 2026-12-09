//! `gz datasets streams`: a streaming dataset's live streams, their runs,
//! the always-on stream with its table and alerts, and watching frames.
//!
//! Every route is `POST etl /etl/dataset-stream/…` with a JSON body and a
//! `{success, …}` answer; refusals carry the provider's own sentence
//! (etl-provider app.py:5544-5941, utils/dataset_streams/*; web utils/
//! datasetStreams.js, datasetStreamJobs.js; shapes in the web fixture
//! utils/__tests__/fixtures/datasetStreamRoutesContract.json). Frames come
//! from the data provider (see [`watch`]).

mod alerts;
pub mod args;
mod job;
mod start;
pub mod watch;

use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

pub use args::StreamsAction;
use args::{AlertsAction, AlertsTarget, JobAction, StartArgs, WatchArgs};

use crate::cmd::{confirm, read_text_arg, seg, Runtime};
use crate::output::{self, OutputFormat};

const ETL: &str = "etl";
const ROUTES: &str = "/etl/dataset-stream";
const DEFAULT_RUNS_PAGE: usize = 50;
const MAX_RUNS_PAGE: usize = 200;
const LIST_COLUMNS: [&str; 9] = [
    "dataset",
    "streamKey",
    "kind",
    "status",
    "startedBy",
    "startedAt",
    "recordsPerSecond",
    "totalRecords",
    "alwaysOn",
];
const RUN_COLUMNS: [&str; 7] = [
    "jobIdentifier",
    "status",
    "startedBy",
    "startedAt",
    "endedAt",
    "totalRecords",
    "endReason",
];

pub async fn run(rt: &Runtime, action: &StreamsAction) -> Result<()> {
    match action {
        StreamsAction::List { dataset } => list(rt, *dataset).await,
        StreamsAction::Start(args) => start(rt, args).await,
        StreamsAction::Stop {
            dataset,
            stream,
            yes,
        } => stop(rt, *dataset, stream.as_deref(), *yes).await,
        StreamsAction::Watch(args) => watch_stream(rt, args).await,
        StreamsAction::Runs {
            dataset,
            stream,
            always_on: _,
            before,
        } => runs(rt, *dataset, stream.as_deref(), before.as_deref()).await,
        StreamsAction::Run {
            dataset,
            run,
            stream,
        } => {
            let mut body = json!({"datasetId": dataset, "jobIdentifier": run});
            if let Some(key) = stream {
                body["streamKey"] = json!(key);
            }
            let answer = post(rt, "run", body).await?;
            output::print_value(&answer, rt.format, None)
        }
        StreamsAction::Job { action } => job_action(rt, action).await,
        StreamsAction::SinkCheck { dataset, target } => {
            let body = json!({"datasetId": dataset, "connection": target.connection,
                              "database": target.database, "table": target.table,
                              "mode": target.mode.key(), "addColumns": target.add_columns.is_on()});
            let check = post(rt, "sink/check", body).await?;
            show_check(rt, &check)
        }
        StreamsAction::Alerts { action } => alerts_action(rt, action).await,
    }
}

async fn post(rt: &Runtime, route: &str, body: Value) -> Result<Value> {
    rt.http
        .request_json(
            ETL,
            Method::POST,
            &format!("{ROUTES}/{route}"),
            &[],
            Some(body),
        )
        .await
}

// ---------- streams ----------

/// One table row per listed stream.
pub fn list_rows(answer: &Value, dataset: Option<i64>) -> Vec<Value> {
    answer["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| dataset.is_none_or(|id| s["datasetId"] == json!(id)))
        .map(|s| {
            let status = if s["health"].is_string() { &s["health"] } else { &s["status"] };
            json!({
                "dataset": format!("{} ({})", output::scalar_text(&s["datasetName"]), output::scalar_text(&s["datasetId"])),
                "streamKey": s["streamKey"],
                "kind": s["kind"],
                "status": status,
                "startedBy": s["startedBy"],
                "startedAt": s["startedAt"],
                "recordsPerSecond": s["stats"]["recordsPerSecond"],
                "totalRecords": s["stats"]["totalRecords"],
                "alwaysOn": s["alwaysOn"],
            })
        })
        .collect()
}

async fn list(rt: &Runtime, dataset: Option<i64>) -> Result<()> {
    let answer = post(rt, "list", json!({})).await?;
    if rt.format != OutputFormat::Table {
        let streams: Vec<Value> = answer["streams"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| dataset.is_none_or(|id| s["datasetId"] == json!(id)))
            .cloned()
            .collect();
        return output::print_value(&Value::Array(streams), rt.format, None);
    }
    let rows = list_rows(&answer, dataset);
    if rows.is_empty() {
        output::info("No streams are running. Start one: gz datasets streams start <DATASET>");
        return Ok(());
    }
    rt.show_columns(&Value::Array(rows), &LIST_COLUMNS)
}

async fn read_dataset(rt: &Runtime, dataset: i64) -> Result<Value> {
    rt.http
        .request_json(
            "datasets",
            Method::GET,
            &format!("/dataset/{}", seg(&dataset.to_string())),
            &[],
            None,
        )
        .await
        .with_context(|| format!("reading dataset {dataset}"))
}

async fn start(rt: &Runtime, args: &StartArgs) -> Result<()> {
    let dataset = read_dataset(rt, args.dataset).await?;
    let code = args.code.as_deref().map(read_text_arg).transpose()?;
    let body = start::start_body(args.dataset, &dataset, args, code)?;
    let answer = post(rt, "start", body).await?;
    let stream_key = answer["streamKey"].as_str().unwrap_or_default().to_string();
    if answer["streaming"] != json!(true) {
        bail!("no stream of this request is running; start one by leaving out --join-only");
    }
    if rt.format != OutputFormat::Table {
        output::print_value(&answer, rt.format, None)?;
    } else {
        let how = if answer["joined"] == json!(true) {
            "joined"
        } else {
            "started"
        };
        output::success(&format!(
            "{how} {} stream {stream_key}",
            output::scalar_text(&answer["kind"])
        ));
        if !args.watch {
            output::info(&format!(
                "Watch it (watching keeps it on): gz datasets streams watch {} --stream {stream_key}",
                args.dataset
            ));
        }
    }
    if args.watch {
        return watch::watch(rt, &stream_key, false, Duration::from_secs(2)).await;
    }
    Ok(())
}

async fn stop(rt: &Runtime, dataset: i64, stream: Option<&str>, yes: bool) -> Result<()> {
    let question = match stream {
        Some(key) => format!("Stop stream {key}? It stops for everyone watching it"),
        None => format!(
            "Stop every stream of dataset {dataset}, shared and previews, for everyone watching? An always-on stream is only detached"
        ),
    };
    confirm(yes, &question)?;
    let mut body = json!({"datasetId": dataset});
    if let Some(key) = stream {
        body["streamKey"] = json!(key);
    }
    let answer = post(rt, "stop", body).await?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&answer, rt.format, None);
    }
    let stopped = answer["stopped"].as_array().map_or(0, Vec::len);
    output::success(&match stopped {
        0 => "nothing was running".to_string(),
        1 => "stopped 1 stream".to_string(),
        n => format!("stopped {n} streams"),
    });
    Ok(())
}

/// The stream to watch: the given key, else the dataset's only running one.
pub fn only_running_stream(answer: &Value, dataset: i64) -> Result<String> {
    let keys: Vec<String> = answer["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["datasetId"] == json!(dataset) && s["status"] == json!("running"))
        .filter_map(|s| s["streamKey"].as_str().map(str::to_string))
        .collect();
    match keys.as_slice() {
        [] => bail!("dataset {dataset} has no running stream; start one: gz datasets streams start {dataset} --watch"),
        [key] => Ok(key.clone()),
        _ => bail!(
            "dataset {dataset} has {} running streams; pick one with --stream:\n  {}",
            keys.len(),
            keys.join("\n  ")
        ),
    }
}

async fn watch_stream(rt: &Runtime, args: &WatchArgs) -> Result<()> {
    let key = match &args.stream {
        Some(key) => key.clone(),
        None => only_running_stream(&post(rt, "list", json!({})).await?, args.dataset)?,
    };
    watch::watch(rt, &key, args.once, Duration::from_secs(args.every)).await
}

/// `STARTED_AT/RUN` as the `before` cursor.
pub fn before_cursor(text: &str) -> Result<Value> {
    let (started_at, run) = text
        .rsplit_once('/')
        .filter(|(at, run)| !at.is_empty() && !run.is_empty())
        .context("--before takes STARTED_AT/RUN, as the `next page` hint prints it")?;
    Ok(json!({"startedAt": started_at, "jobIdentifier": run}))
}

async fn runs(
    rt: &Runtime,
    dataset: i64,
    stream: Option<&str>,
    before: Option<&str>,
) -> Result<()> {
    let limit = match rt.limit {
        None => DEFAULT_RUNS_PAGE,
        Some(n) if (1..=MAX_RUNS_PAGE).contains(&n) => n,
        Some(_) => bail!("--limit is a page of 1 to {MAX_RUNS_PAGE} runs"),
    };
    let mut body = json!({"datasetId": dataset});
    match stream {
        Some(key) => body["streamKey"] = json!(key),
        None => {
            let answer = post(rt, "job/get", json!({"datasetId": dataset})).await?;
            let id = answer["job"]["streamJobId"].as_u64().with_context(|| {
                format!("dataset {dataset} has no always-on stream; pass --stream KEY for a live stream")
            })?;
            body["streamJobId"] = json!(id);
        }
    }
    body["limit"] = json!(limit);
    if let Some(cursor) = before {
        body["before"] = before_cursor(cursor)?;
    }
    let answer = post(rt, "runs", body).await?;
    if rt.format != OutputFormat::Table {
        return output::print_value(&answer, rt.format, None);
    }
    let rows: Vec<Value> = answer["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let mut row = r.clone();
            row["totalRecords"] = r["stats"]["totalRecords"].clone();
            row
        })
        .collect();
    if rows.is_empty() {
        output::info("This stream has no runs.");
        return Ok(());
    }
    output::print_with_columns(&Value::Array(rows), rt.format, None, &RUN_COLUMNS)?;
    // The cursor goes back as sent: a reformatted time would not match.
    if let Some(next) = answer["next"].as_object() {
        let raw = |key: &str| next.get(key).and_then(Value::as_str).unwrap_or_default();
        output::info(&format!(
            "next page: --before {}/{}",
            raw("startedAt"),
            raw("jobIdentifier")
        ));
    }
    Ok(())
}

// ---------- always-on ----------

async fn job_action(rt: &Runtime, action: &JobAction) -> Result<()> {
    let (route, target, question) = match action {
        JobAction::Get { dataset } => {
            let answer = post(rt, "job/get", json!({"datasetId": dataset})).await?;
            if rt.format == OutputFormat::Table && answer["job"].is_null() {
                output::info(&format!(
                    "Dataset {dataset} has no always-on stream. Turn it on: gz datasets streams job set {dataset} --on"
                ));
                return Ok(());
            }
            return show_job(rt, &answer);
        }
        JobAction::Set(args) => {
            let current = post(rt, "job/get", json!({"datasetId": args.dataset})).await?;
            let dataset = if current["job"].is_object() {
                Value::Null
            } else {
                read_dataset(rt, args.dataset).await?
            };
            let body = job::save_body(args.dataset, &current["job"], &dataset, args)?;
            let answer = post(rt, "job/save", body).await?;
            show_job(rt, &answer)?;
            if rt.format == OutputFormat::Table {
                if let Some(refusal) = answer["check"]["refusal"].as_str() {
                    output::warn(refusal);
                }
            }
            return Ok(());
        }
        JobAction::Restart(target) => ("job/restart", target, "Restart the always-on stream of dataset {}? Watchers see a short gap"),
        JobAction::TurnOff(target) => ("job/turn-off", target, "Turn off the always-on stream of dataset {}? It stops and stays off until turned on"),
        JobAction::TakeOver(target) => ("job/take-over", target, "Take over the always-on stream of dataset {}? It restarts and then runs with your access"),
        JobAction::ResetCheckpoint(target) => ("job/reset-checkpoint", target, "Reset the checkpoint of dataset {}'s always-on stream? It reads its source again from the start, and a table may get rows twice"),
    };
    confirm(
        target.yes,
        &question.replace("{}", &target.dataset.to_string()),
    )?;
    let answer = post(rt, route, json!({"datasetId": target.dataset})).await?;
    show_job(rt, &answer)
}

fn show_job(rt: &Runtime, answer: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(answer, rt.format, None);
    }
    output::print_value(&job_summary(&answer["job"]), rt.format, None)
}

/// The job fields people act on, in reading order.
pub fn job_summary(job: &Value) -> Value {
    let sink = &job["sink"];
    let table = match (sink["database"].as_str(), sink["table"].as_str()) {
        (Some(database), Some(table)) => json!(format!(
            "{database}.{table} via {} ({}, every {}s)",
            output::scalar_text(&sink["connection"]),
            output::scalar_text(&sink["mode"]),
            output::scalar_text(&sink["commitSeconds"])
        )),
        _ => Value::Null,
    };
    json!({
        "dataset": job["datasetName"],
        "enabled": job["enabled"],
        "state": job["state"],
        "health": job["health"],
        "owner": job["owner"],
        "runtime": job["rteName"],
        "computeId": job["computeId"],
        "autoRestart": job["restartEnabled"],
        "table": table,
        "currentRun": job["currentJobIdentifier"],
        "restarts24h": job["restarts24h"],
        "openAlerts": job["openAlerts"],
        "codeCurrent": job["codeCurrent"],
        "lastError": job["lastError"],
    })
}

fn show_check(rt: &Runtime, check: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(check, rt.format, None);
    }
    output::print_value(check, rt.format, None)?;
    match check["refusal"].as_str() {
        Some(refusal) => output::warn(refusal),
        None => output::success("the stream may write this table in this mode"),
    }
    Ok(())
}

// ---------- alerts ----------

fn alerts_body(target: &AlertsTarget) -> Value {
    let mut body = json!({"datasetId": target.dataset});
    if let Some(key) = &target.stream {
        body["streamKey"] = json!(key);
    }
    body
}

async fn alerts_action(rt: &Runtime, action: &AlertsAction) -> Result<()> {
    match action {
        AlertsAction::Get(target) => {
            let settings = post(rt, "alerts/get", alerts_body(target)).await?;
            show_alerts(rt, &settings)
        }
        AlertsAction::Set(args) => {
            let settings = post(rt, "alerts/get", alerts_body(&args.target)).await?;
            let rules = args
                .rules
                .iter()
                .map(|text| alerts::merged_rule(&settings, &alerts::parse_rule(text)?))
                .collect::<Result<Vec<_>>>()?;
            let mut body = alerts_body(&args.target);
            body["rules"] = json!(rules);
            body["recipients"] = json!(alerts::recipients(&settings, &args.recipients)?);
            body["sender"] = json!(alerts::sender(
                &settings,
                args.sender.as_deref(),
                args.target.dataset
            )?);
            let saved = post(rt, "alerts/save", body).await?;
            show_alerts(rt, &saved)
        }
        AlertsAction::Test {
            target,
            recipients,
            sender,
        } => {
            let settings = post(rt, "alerts/get", alerts_body(target)).await?;
            let mut body = alerts_body(target);
            body["recipients"] = json!(alerts::recipients(&settings, recipients)?);
            body["sender"] = json!(alerts::sender(
                &settings,
                sender.as_deref(),
                target.dataset
            )?);
            let answer = post(rt, "alerts/test", body.clone()).await?;
            if rt.format != OutputFormat::Table {
                return output::print_value(&answer, rt.format, None);
            }
            output::success(&format!(
                "test alert queued to {}",
                body["recipients"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(output::scalar_text)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            Ok(())
        }
        AlertsAction::Senders { dataset } => {
            let answer = post(rt, "alerts/senders", json!({"datasetId": dataset})).await?;
            if rt.format != OutputFormat::Table {
                return output::print_value(&answer, rt.format, None);
            }
            if answer["listAvailable"] == json!(false) {
                output::info(
                    "This site's senders cannot be listed; pass a verified address with --sender.",
                );
                return Ok(());
            }
            output::print_with_columns(&answer["senders"], rt.format, None, &["email", "verified"])
        }
    }
}

fn show_alerts(rt: &Runtime, settings: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(settings, rt.format, None);
    }
    output::print_with_columns(
        &Value::Array(alerts::rule_rows(settings)),
        rt.format,
        None,
        &[
            "kind",
            "enabled",
            "seconds",
            "records",
            "minutes",
            "saved",
            "openAlert",
        ],
    )?;
    let recipients: Vec<String> = settings["recipients"]
        .as_array()
        .into_iter()
        .flatten()
        .map(output::scalar_text)
        .collect();
    let to = if recipients.is_empty() {
        "the stream's owner".to_string()
    } else {
        recipients.join(", ")
    };
    output::info(&format!(
        "to: {to} · from: {}",
        settings["sender"].as_str().unwrap_or("(no sender yet)")
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_shows_before_status_and_rows_filter_by_dataset() {
        let answer = json!({"streams": [
            {"datasetId": 41, "datasetName": "orders", "streamKey": "41:a", "status": "running",
             "health": "lagging", "stats": {"recordsPerSecond": 10.0, "totalRecords": 4200}},
            {"datasetId": 9, "datasetName": "events", "streamKey": "9", "status": "running", "health": null}]});
        let rows = list_rows(&answer, Some(41));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "lagging");
        assert_eq!(rows[0]["dataset"], "orders (41)");
        assert_eq!(rows[0]["totalRecords"], 4200);
    }

    #[test]
    fn watching_without_a_key_needs_exactly_one_running_stream() {
        let answer = json!({"streams": [
            {"datasetId": 41, "streamKey": "41:a", "status": "running"},
            {"datasetId": 41, "streamKey": "41:b", "status": "stopped"}]});
        assert_eq!(only_running_stream(&answer, 41).unwrap(), "41:a");
        assert!(only_running_stream(&answer, 9)
            .unwrap_err()
            .to_string()
            .contains("start 9"));
        let two = json!({"streams": [
            {"datasetId": 41, "streamKey": "41:a", "status": "running"},
            {"datasetId": 41, "streamKey": "41:b", "status": "running"}]});
        assert!(only_running_stream(&two, 41)
            .unwrap_err()
            .to_string()
            .contains("--stream"));
    }

    #[test]
    fn the_before_cursor_splits_at_the_last_slash() {
        assert_eq!(
            before_cursor("2026-11-18T09:59:58.123456Z/history-2").unwrap(),
            json!({"startedAt": "2026-11-18T09:59:58.123456Z", "jobIdentifier": "history-2"})
        );
        assert!(before_cursor("nothing").is_err());
    }
}
