//! The always-on stream's save body: the flags over the saved job, or over
//! the dataset's run settings for a new one (etl-provider utils/
//! dataset_streams/job_routes.py:244-265, sink.py:95-161; web utils/
//! datasetStreamJobs.js:68-90; fixture dataset_stream_routes_contract.json
//! `/etl/dataset-stream/job/save`).

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use super::args::{JobSetArgs, SinkMode};
use super::start::{config_of, stream_runtime};

const SINK_FIELDS: [&str; 7] = [
    "connection",
    "database",
    "table",
    "mode",
    "commitSeconds",
    "addColumns",
    "partitionHint",
];
const DEFAULT_COMMIT_SECONDS: u64 = 60;

/// The `job/save` body. `job` is the saved job (null when there is none)
/// and `dataset` the saved dataset, read only for a new job's defaults.
pub fn save_body(
    dataset_id: i64,
    job: &Value,
    dataset: &Value,
    args: &JobSetArgs,
) -> Result<Value> {
    let config = config_of(dataset);
    let has_job = job.is_object();
    let enabled = if args.on {
        true
    } else if args.off {
        false
    } else if has_job {
        job["enabled"] == json!(true)
    } else {
        true
    };
    let restart_enabled = match args.auto_restart {
        Some(choice) => choice.is_on(),
        None => job["restartEnabled"] != json!(false),
    };
    let compute_id = args
        .compute
        .and_then(|id| u64::try_from(id).ok())
        .or_else(|| job["computeId"].as_u64())
        .or_else(|| config.get("computeId").and_then(as_u64))
        .context("no compute is saved for this stream; pass --compute (see `gz rte compute`)")?;
    let rte_name = args
        .rte
        .clone()
        .or_else(|| job["rteName"].as_str().map(str::to_string))
        .or_else(|| {
            config
                .get("rteName")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .context("no runtime is saved for this stream; pass --rte (see `gz rte list`)")?;
    if stream_runtime(&rte_name).is_none() {
        bail!("{rte_name} cannot stream: streams run on a Spark or DuckDB runtime");
    }
    let mut body = json!({
        "datasetId": dataset_id,
        "enabled": enabled,
        "restartEnabled": restart_enabled,
        "computeId": compute_id,
        "rteName": rte_name,
    });
    if let Some(sink) = sink(&job["sink"], args)? {
        body["sink"] = sink;
    }
    body["restart"] = json!(args.restart_now);
    Ok(body)
}

fn as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn sink_flags_given(args: &JobSetArgs) -> bool {
    args.sink_connection.is_some()
        || args.sink_database.is_some()
        || args.sink_table.is_some()
        || args.sink_mode.is_some()
        || args.commit_seconds.is_some()
        || args.add_columns.is_some()
        || args.partition_hint.is_some()
}

/// The sink to save: none with `--no-sink`, the saved one changed by the
/// flags, or a new one from them.
fn sink(saved: &Value, args: &JobSetArgs) -> Result<Option<Value>> {
    if args.no_sink {
        return Ok(None);
    }
    let mut sink: Map<String, Value> = saved
        .as_object()
        .map(|map| {
            map.iter()
                .filter(|(key, value)| SINK_FIELDS.contains(&key.as_str()) && !value.is_null())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
        .unwrap_or_default();
    if sink.is_empty() && !sink_flags_given(args) {
        return Ok(None);
    }
    for (key, given) in [
        ("connection", &args.sink_connection),
        ("database", &args.sink_database),
        ("table", &args.sink_table),
    ] {
        if let Some(value) = given {
            sink.insert(key.into(), json!(value.trim()));
        }
    }
    let missing: Vec<&str> = ["connection", "database", "table"]
        .into_iter()
        .filter(|key| {
            sink.get(*key)
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
        })
        .collect();
    if !missing.is_empty() {
        bail!(
            "a table needs {}",
            missing
                .iter()
                .map(|k| format!("--sink-{k}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if let Some(mode) = args.sink_mode {
        sink.insert("mode".into(), json!(mode.key()));
    }
    sink.entry("mode")
        .or_insert_with(|| json!(SinkMode::Append.key()));
    if let Some(seconds) = args.commit_seconds {
        sink.insert("commitSeconds".into(), json!(seconds));
    }
    sink.entry("commitSeconds")
        .or_insert_with(|| json!(DEFAULT_COMMIT_SECONDS));
    if let Some(choice) = args.add_columns {
        sink.insert("addColumns".into(), json!(choice.is_on()));
    }
    sink.entry("addColumns").or_insert(json!(true));
    let upsert = sink["mode"] == json!(SinkMode::Upsert.key());
    match &args.partition_hint {
        Some(_) if !upsert => bail!("--partition-hint is for --sink-mode upsert only"),
        Some(hint) => {
            sink.insert("partitionHint".into(), json!(hint.trim()));
        }
        // A hint saved for upsert does not carry into another mode.
        None if !upsert => {
            sink.remove("partitionHint");
        }
        None => {}
    }
    Ok(Some(Value::Object(sink)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::dataset_streams::args::JobSetArgs;
    use clap::Parser;

    #[derive(Parser)]
    struct Probe {
        #[command(flatten)]
        args: JobSetArgs,
    }

    fn args(line: &[&str]) -> JobSetArgs {
        Probe::try_parse_from([&["probe", "41"], line].concat())
            .unwrap()
            .args
    }

    fn saved_job() -> Value {
        json!({"enabled": true, "restartEnabled": false, "computeId": 3,
               "rteName": "gz-rte-duckdb:1.0.0",
               "sink": {"connection": "lake", "database": "sales", "table": "orders_live",
                        "mode": "upsert", "commitSeconds": 60, "addColumns": true,
                        "partitionHint": "event_date >= '2026-11-20'"}})
    }

    #[test]
    fn a_new_job_starts_from_the_datasets_run_settings() {
        let dataset = json!({"Config": {"computeId": 1006, "rteName": "gz-rte-duckdb:1.0.0"}});
        let body = save_body(41, &Value::Null, &dataset, &args(&[])).unwrap();
        assert_eq!(
            body,
            json!({"datasetId": 41, "enabled": true, "restartEnabled": true,
                                "computeId": 1006, "rteName": "gz-rte-duckdb:1.0.0",
                                "restart": false})
        );
    }

    #[test]
    fn changes_keep_the_saved_job_and_its_table() {
        let body = save_body(
            41,
            &saved_job(),
            &Value::Null,
            &args(&["--commit-seconds", "120", "--restart-now"]),
        )
        .unwrap();
        assert_eq!(body["restartEnabled"], false);
        assert_eq!(body["sink"]["commitSeconds"], 120);
        assert_eq!(body["sink"]["partitionHint"], "event_date >= '2026-11-20'");
        assert_eq!(body["restart"], true);
        let append = save_body(
            41,
            &saved_job(),
            &Value::Null,
            &args(&["--sink-mode", "append"]),
        )
        .unwrap();
        assert!(append["sink"].get("partitionHint").is_none());
        let none = save_body(
            41,
            &saved_job(),
            &Value::Null,
            &args(&["--no-sink", "--off"]),
        )
        .unwrap();
        assert!(none.get("sink").is_none());
        assert_eq!(none["enabled"], false);
    }

    #[test]
    fn a_new_table_needs_its_name_in_full() {
        let dataset = json!({"Config": {"computeId": 1, "rteName": "duckdb"}});
        let err = save_body(
            41,
            &Value::Null,
            &dataset,
            &args(&["--sink-connection", "lake"]),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("--sink-database, --sink-table"),
            "{err}"
        );
        let body = save_body(
            41,
            &Value::Null,
            &dataset,
            &args(&[
                "--sink-connection",
                "lake",
                "--sink-database",
                "s",
                "--sink-table",
                "t",
            ]),
        )
        .unwrap();
        assert_eq!(
            body["sink"],
            json!({"connection": "lake", "database": "s", "table": "t",
                                        "mode": "append", "commitSeconds": 60, "addColumns": true})
        );
        assert!(save_body(
            41,
            &Value::Null,
            &dataset,
            &args(&[
                "--sink-connection",
                "l",
                "--sink-database",
                "s",
                "--sink-table",
                "t",
                "--partition-hint",
                "x"
            ])
        )
        .is_err());
    }
}
