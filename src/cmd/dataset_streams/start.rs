//! The `/etl/dataset-stream/start` body, built from the saved dataset the
//! way the web's Designer and dashboards build it (web pages/designer/
//! utils.js:79-95 `etlGetdataEndpoint`, utils/datasetStreams.js:58-141;
//! etl-provider utils/dataset_run_setup.py:102-139, dataset_streams/
//! plan.py:152-168, shared_code.py, checkpoint.py:63-85).

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::{json, Map, Value};

use super::args::StartArgs;

/// As dashboards write them: `{{<filter name>.<property>}}` (shared_code.py).
const PLACEHOLDER: &str = r"\{\{\s*([^{}.]+?)\s*\.\s*([^{}]+?)\s*\}\}";
const MAX_FILTER_VALUE_CHARS: usize = 4096;
/// What would let a value end the string it is rendered into.
const UNSAFE_VALUE_CHARS: &[char] = &['"', '\\', '\r', '\n', '{', '}', '`'];
const DEFAULT_MINIMUM_WORKERS: u64 = 2;

/// The runtime a stream runs on, or `None` when the runtime cannot stream;
/// a name that mentions pandas never streams.
pub fn stream_runtime(rte_name: &str) -> Option<&'static str> {
    let name = rte_name.to_lowercase();
    if name.contains("pandas") {
        None
    } else if name.contains("spark") {
        Some("spark")
    } else if name.contains("duckdb") {
        Some("duckdb")
    } else {
        None
    }
}

/// A dataset's `Config`, which the gateway may hand back as JSON text.
pub fn config_of(dataset: &Value) -> Map<String, Value> {
    match &dataset["Config"] {
        Value::Object(map) => map.clone(),
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        _ => Map::new(),
    }
}

/// The code the dataset runs as saved: its transformation, else its source
/// query (etl-provider OdataDatasetProvider.py:124).
pub fn saved_code(dataset: &Value) -> Option<&str> {
    ["TransformationQuery", "DataSourceQuery"]
        .iter()
        .filter_map(|key| dataset[*key].as_str())
        .find(|code| !code.is_empty())
}

/// `--filter NAME.PROP=VALUE` pairs, keyed `NAME.PROP`.
pub fn filter_values(pairs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for pair in pairs {
        let (name, value) = pair
            .split_once('=')
            .with_context(|| format!("--filter takes NAME.PROP=VALUE, got '{pair}'"))?;
        let Some((filter, property)) = name.split_once('.') else {
            bail!("--filter {name}: name the placeholder as FILTER.PROPERTY, e.g. Region.value");
        };
        if value.chars().count() > MAX_FILTER_VALUE_CHARS || value.contains(UNSAFE_VALUE_CHARS) {
            bail!(
                "--filter {name}: a filter value may not hold quotes, backslashes, braces, backticks or line breaks, nor pass {MAX_FILTER_VALUE_CHARS} characters"
            );
        }
        values.insert(
            format!("{}.{}", filter.trim(), property.trim()),
            value.to_string(),
        );
    }
    Ok(values)
}

/// The saved code with each placeholder rendered; every placeholder needs
/// a value, and every value a placeholder.
pub fn render_placeholders(code: &str, values: &BTreeMap<String, String>) -> Result<String> {
    let pattern = Regex::new(PLACEHOLDER).expect("the placeholder pattern is valid");
    let mut missing = Vec::new();
    let mut used = Vec::new();
    let rendered = pattern.replace_all(code, |caps: &regex::Captures| {
        let name = format!("{}.{}", caps[1].trim(), caps[2].trim());
        match values.get(&name) {
            Some(value) => {
                used.push(name);
                value.clone()
            }
            None => {
                if !missing.contains(&name) {
                    missing.push(name);
                }
                caps[0].to_string()
            }
        }
    });
    if !missing.is_empty() {
        bail!(
            "the dataset's code has filter placeholders without a value; pass {}",
            missing
                .iter()
                .map(|name| format!("--filter {name}=VALUE"))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    let unknown: Vec<&String> = values.keys().filter(|name| !used.contains(name)).collect();
    if !unknown.is_empty() {
        bail!(
            "the dataset's code has no placeholder {}",
            unknown
                .iter()
                .map(|n| format!("{{{{{n}}}}}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(rendered.into_owned())
}

fn number(config: &Map<String, Value>, key: &str) -> Option<u64> {
    match config.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The start body for `args` over the saved `dataset`; `code` is the
/// preview's own code when one was given.
pub fn start_body(
    dataset_id: i64,
    dataset: &Value,
    args: &StartArgs,
    code: Option<String>,
) -> Result<Value> {
    let config = config_of(dataset);
    let rte_name = args
        .rte
        .clone()
        .or_else(|| {
            config
                .get("rteName")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|name| !name.trim().is_empty())
        .context("the dataset has no runtime saved; pass --rte (see `gz rte list`)")?;
    let Some(runtime) = stream_runtime(&rte_name) else {
        bail!("{rte_name} cannot stream: streams run on a Spark or DuckDB runtime (pass --rte)");
    };
    if config.get("streaming") != Some(&Value::Bool(true)) && !args.preview {
        bail!(
            "dataset {dataset_id} is not set to stream: turn Streaming on in its run settings in the Designer, or try the code with --preview"
        );
    }
    let compute_id = match args.compute {
        Some(id) => id as u64,
        None => number(&config, "computeId")
            .context("the dataset has no compute saved; pass --compute (see `gz rte compute`)")?,
    };
    let values = filter_values(&args.filters)?;
    let saved = saved_code(dataset).context("the dataset has no saved code to stream")?;
    let query = match code {
        Some(code) => code,
        None if args.preview && values.is_empty() => saved.to_string(),
        None => render_placeholders(saved, &values)?,
    };
    let mut body = json!({
        "ConnectionNames": dataset["ConnectionNames"].as_array().cloned().unwrap_or_default(),
        "computeId": compute_id,
        "rteName": rte_name,
        "datasetName": dataset["Name"].as_str().unwrap_or_default(),
        "datasetId": dataset_id,
        "query": query,
        "minimumWorkers": args.workers.map(u64::from)
            .or_else(|| number(&config, "minimumWorkers").filter(|n| *n > 0))
            .unwrap_or(DEFAULT_MINIMUM_WORKERS),
        "gpuSize": args.gpu.map(u64::from).or_else(|| number(&config, "gpuSize")).unwrap_or(0),
        "modelName": config.get("modelNames").cloned().unwrap_or_else(|| json!([])),
        "importModel": config.get("importModel").is_some_and(|v| v == &Value::Bool(true)),
    });
    if let Some(maximum) = args
        .max_workers
        .map(u64::from)
        .or_else(|| number(&config, "maximumWorkers"))
    {
        body["maximumWorkers"] = json!(maximum);
    }
    if runtime == "spark" {
        let connection = args
            .checkpoint_connection
            .clone()
            .or_else(|| {
                config
                    .get("checkpointConnection")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let location = args
            .checkpoint_location
            .clone()
            .or_else(|| {
                config
                    .get("checkpointLocation")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if connection.trim().is_empty() || location.trim().is_empty() {
            bail!(
                "a Spark stream needs a checkpoint: pass --checkpoint-connection (an S3 connection) and --checkpoint-location (a folder in it)"
            );
        }
        body["checkpointConnection"] = json!(connection);
        body["checkpointLocation"] = json!(location.trim());
    }
    body["mode"] = json!(if args.preview { "preview" } else { "shared" });
    body["joinOnly"] = json!(args.join_only);
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::dataset_streams::args::StartArgs;
    use clap::Parser;

    #[derive(Parser)]
    struct Probe {
        #[command(flatten)]
        args: StartArgs,
    }

    fn args(line: &[&str]) -> StartArgs {
        Probe::try_parse_from([&["probe", "12"], line].concat())
            .unwrap()
            .args
    }

    fn dataset() -> Value {
        json!({"Id": 12, "Name": "Live orders", "ConnectionNames": ["events"],
               "DataSourceQuery": "select * from t",
               "TransformationQuery": "select * from t where region in {{Region.value}}",
               "Config": {"rteName": "gz-rte-duckdb-sklearn:1.0.0", "computeId": 1000,
                          "minimumWorkers": 2, "maximumWorkers": 2, "streaming": true}})
    }

    #[test]
    fn the_shared_body_matches_the_webs_contract() {
        let body = start_body(
            12,
            &dataset(),
            &args(&["--filter", "Region.value=('EU')"]),
            None,
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"ConnectionNames": ["events"], "computeId": 1000,
                   "rteName": "gz-rte-duckdb-sklearn:1.0.0", "datasetName": "Live orders",
                   "datasetId": 12, "query": "select * from t where region in ('EU')",
                   "minimumWorkers": 2, "maximumWorkers": 2, "gpuSize": 0, "modelName": [],
                   "importModel": false, "mode": "shared", "joinOnly": false})
        );
    }

    #[test]
    fn placeholders_need_a_value_each_and_values_a_placeholder() {
        let err = start_body(12, &dataset(), &args(&[]), None).unwrap_err();
        assert!(
            err.to_string().contains("--filter Region.value=VALUE"),
            "{err}"
        );
        let err = start_body(
            12,
            &dataset(),
            &args(&["--filter", "Region.value=x", "--filter", "City.value=y"]),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("{{City.value}}"), "{err}");
        assert!(filter_values(&["Region.value=a\"b".into()]).is_err());
    }

    #[test]
    fn spark_needs_a_checkpoint_and_pandas_never_streams() {
        let err = start_body(
            12,
            &dataset(),
            &args(&["--rte", "gz-rte-spark:1", "--filter", "Region.value=x"]),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("checkpoint"), "{err}");
        let body = start_body(
            12,
            &dataset(),
            &args(&[
                "--rte",
                "gz-rte-spark:1",
                "--filter",
                "Region.value=x",
                "--checkpoint-connection",
                "s3",
                "--checkpoint-location",
                " streams/o ",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(body["checkpointLocation"], "streams/o");
        assert!(stream_runtime("gz-rte-spark-pandas").is_none());
    }

    #[test]
    fn a_preview_runs_the_given_code_even_when_streaming_is_off() {
        let mut saved = dataset();
        saved["Config"]["streaming"] = json!(false);
        assert!(start_body(12, &saved, &args(&["--filter", "Region.value=x"]), None).is_err());
        let body = start_body(
            12,
            &saved,
            &args(&["--preview", "--join-only"]),
            Some("select 1".into()),
        )
        .unwrap();
        assert_eq!(
            (
                body["mode"].clone(),
                body["query"].clone(),
                body["joinOnly"].clone()
            ),
            (json!("preview"), json!("select 1"), json!(true))
        );
    }
}
