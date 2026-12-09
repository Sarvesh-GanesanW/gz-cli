//! `gz notebooks run`, `run-status` and `run-stop`: run a saved notebook to
//! the end with nobody at a browser, read how it went, and stop it.
//!
//! Contract (mlops-provider app.py:816-900, notebook_runs.py:35-230,
//! README.md "Notebook runs"; the flow provider calls the same routes, the
//! web app does not):
//! - `POST mlops /jupyter/runs {projectId, notebookId, computeId, rteName,
//!   gpuSize?, connectionNames?, parameters?, timeoutSeconds? (60-86400,
//!   default 3600), runName?, idempotencyKey?}` → 201 (new) or 200 (same
//!   idempotency key) `{success, runId, kind, projectId, notebookId, isNew}`;
//!   400 bad input, 401 without All or Edit on the notebook, 404 not in
//!   the project.
//! - `GET mlops /jupyter/runs/{project}/{notebook}/{runId}` → `{success, run:
//!   {runId, status, isFinished, startedBy, createdAt, startedAt,
//!   finishedAt, durationSeconds, error, outputs, outputsNote?, cellCount,
//!   executedCellCount, executedNotebookKey}}`; status is Pending, Running,
//!   Succeeded, Failed, TimedOut, Stopping or Stopped.
//! - `POST …/{runId}/stop` → the run as GET answers it (Stopping until the
//!   pod is gone); a finished run is left as it is.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Args;
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cmd::code_report::ReportedExit;
use crate::cmd::run_wait::exit;
use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};

const SVC: &str = "mlops";
const RUNS: &str = "/jupyter/runs";
const POLL_EVERY: Duration = Duration::from_secs(5);
pub const MIN_TIMEOUT_SECS: u64 = 60;
pub const MAX_TIMEOUT_SECS: u64 = 86_400;
const MAX_TEXT_CHARS: usize = 200;

pub const RUN_EXIT_HELP: &str = "\
Exit codes with --wait:
  0    the notebook ran to the end
  1    gz could not start or check the run (bad input, network, auth)
  2    a cell failed, or the run timed out
  3    the run was stopped
  130  you pressed Ctrl-C; the run keeps going

Examples:
  gz notebooks run 4 17 --compute small --rte gz-rte-duckdb-sklearn:1.0.0 --param region=north --wait
  gz notebooks run 4 17 --compute 1006 --rte gz-rte-duckdb-sklearn:1.0.0 --params @params.json --run-timeout 7200";

#[derive(Args, Debug)]
pub struct NotebookRunArgs {
    #[arg(help = "Project id or name")]
    pub project_id: i64,
    #[arg(help = "Notebook id or name")]
    pub notebook_id: i64,
    #[arg(long, help = "Compute size id or name (see `gz rte compute`)")]
    pub compute: i64,
    #[arg(
        long,
        help = "Runtime image, e.g. gz-rte-duckdb-sklearn:1.0.0 (see `gz rte list`)"
    )]
    pub rte: String,
    #[arg(long, default_value_t = 0, help = "GPUs to give the run")]
    pub gpu: u32,
    #[arg(
        long = "connection",
        value_name = "NAME",
        help = "A connection the notebook reads (repeatable)"
    )]
    pub connections: Vec<String>,
    #[arg(
        long = "param",
        value_name = "NAME=VALUE",
        help = "Set a parameter (repeatable); VALUE is read as JSON when it is JSON (42, true, [1,2]), else as text"
    )]
    pub params: Vec<String>,
    #[arg(
        long = "params",
        value_name = "JSON|@FILE",
        help = "All parameters as a JSON object; --param entries override it"
    )]
    pub params_json: Option<String>,
    #[arg(
        long,
        value_name = "SECS",
        default_value_t = 3600,
        value_parser = clap::value_parser!(u64).range(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS),
        help = "Seconds the cells may take, 60 to 86400; then the run ends as TimedOut"
    )]
    pub run_timeout: u64,
    #[arg(long, value_name = "TEXT", help = "A name for the run")]
    pub name: Option<String>,
    #[arg(
        long,
        value_name = "KEY",
        help = "Starting again with the same key returns the run started before instead of a new one"
    )]
    pub idempotency_key: Option<String>,
    #[arg(
        long,
        help = "Wait for the run to end; the exit code says how it ended"
    )]
    pub wait: bool,
}

/// The `POST /jupyter/runs` body.
pub fn start_body(args: &NotebookRunArgs) -> Result<Value> {
    let mut body = json!({
        "projectId": args.project_id,
        "notebookId": args.notebook_id,
        "computeId": args.compute,
        "rteName": args.rte.trim(),
        "gpuSize": args.gpu,
        "timeoutSeconds": args.run_timeout,
    });
    if !args.connections.is_empty() {
        body["connectionNames"] = json!(args.connections);
    }
    let parameters = parameters(args.params_json.as_deref(), &args.params)?;
    if !parameters.is_empty() {
        body["parameters"] = Value::Object(parameters);
    }
    for (key, value) in [
        ("runName", &args.name),
        ("idempotencyKey", &args.idempotency_key),
    ] {
        if let Some(text) = value.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            if text.chars().count() > MAX_TEXT_CHARS {
                bail!(
                    "--{} takes at most {MAX_TEXT_CHARS} characters",
                    flag_of(key)
                );
            }
            body[key] = json!(text);
        }
    }
    Ok(body)
}

fn flag_of(key: &str) -> &'static str {
    if key == "runName" {
        "name"
    } else {
        "idempotency-key"
    }
}

/// `--params` then each `--param`, checked as Python names like the
/// provider checks them.
pub fn parameters(json_arg: Option<&str>, pairs: &[String]) -> Result<Map<String, Value>> {
    let mut parameters = match json_arg {
        None => Map::new(),
        Some(raw) => match serde_json::from_str::<Value>(&crate::cmd::read_text_arg(raw)?)
            .context("--params must be a JSON object, or @file.json holding one")?
        {
            Value::Object(map) => map,
            _ => bail!("--params must be a JSON object of name to value"),
        },
    };
    for pair in pairs {
        let (name, raw) = pair
            .split_once('=')
            .with_context(|| format!("--param takes NAME=VALUE, got '{pair}'"))?;
        let value = serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()));
        parameters.insert(name.trim().to_string(), value);
    }
    let bad: Vec<&str> = parameters
        .keys()
        .map(String::as_str)
        .filter(|name| !is_python_name(name))
        .collect();
    if !bad.is_empty() {
        bail!(
            "parameter names must be Python variable names (letters, digits, _; not starting with a digit); fix: {}",
            bad.join(", ")
        );
    }
    Ok(parameters)
}

fn is_python_name(name: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield",
    ];
    let mut chars = name.chars();
    let starts_well = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    starts_well
        && name.len() <= 100
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

fn run_path(project: i64, notebook: i64, run: &str) -> String {
    format!("{RUNS}/{project}/{notebook}/{}", seg(run))
}

/// `gz notebooks run`.
pub async fn start(rt: &Runtime, args: &NotebookRunArgs) -> Result<()> {
    let body = start_body(args)?;
    let started = rt
        .http
        .request_json(SVC, Method::POST, RUNS, &[], Some(body))
        .await?;
    let run_id = started["runId"]
        .as_str()
        .context("the provider started the run but sent no runId")?
        .to_string();
    if !args.wait {
        if rt.format != OutputFormat::Table {
            return rt.show(started).await;
        }
        let what = if started["isNew"] == json!(false) {
            "already started with this key"
        } else {
            "started"
        };
        output::success(&format!("notebook run {run_id} {what}"));
        output::info(&format!(
            "status: gz notebooks run-status {} {} {run_id} [--wait]",
            args.project_id, args.notebook_id
        ));
        return Ok(());
    }
    if rt.format == OutputFormat::Table && !rt.quiet {
        output::info(&format!(
            "notebook run {run_id} started; waiting for it to end…"
        ));
    }
    wait_and_report(rt, args.project_id, args.notebook_id, &run_id).await
}

/// `gz notebooks run-status`.
pub async fn status(
    rt: &Runtime,
    project: i64,
    notebook: i64,
    run: &str,
    wait: bool,
) -> Result<()> {
    check_run_id(run)?;
    if wait {
        return wait_and_report(rt, project, notebook, run).await;
    }
    let answer = read(rt, project, notebook, run).await?;
    show_run(rt, &answer["run"])
}

/// `gz notebooks run-stop`.
pub async fn stop(rt: &Runtime, project: i64, notebook: i64, run: &str, yes: bool) -> Result<()> {
    check_run_id(run)?;
    crate::cmd::confirm(
        yes,
        &format!("Stop notebook run {run}? Its cells stop; what ran so far is still saved"),
    )?;
    let answer = rt
        .http
        .request_json(
            SVC,
            Method::POST,
            &format!("{}/stop", run_path(project, notebook, run)),
            &[],
            None,
        )
        .await?;
    show_run(rt, &answer["run"])
}

fn check_run_id(run: &str) -> Result<()> {
    let is_hex = run.len() == 32
        && run
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !is_hex {
        bail!("'{run}' is not a run id: it is the 32-character runId `gz notebooks run` printed");
    }
    Ok(())
}

async fn read(rt: &Runtime, project: i64, notebook: i64, run: &str) -> Result<Value> {
    rt.http
        .request_json(
            SVC,
            Method::GET,
            &run_path(project, notebook, run),
            &[],
            None,
        )
        .await
}

async fn wait_and_report(rt: &Runtime, project: i64, notebook: i64, run: &str) -> Result<()> {
    let mut last_status = String::new();
    loop {
        let answer = read(rt, project, notebook, run).await?;
        let record = &answer["run"];
        let status = record["status"].as_str().unwrap_or_default().to_string();
        if status != last_status && rt.format == OutputFormat::Table && !rt.quiet {
            output::info(&progress_line(record));
            last_status = status.clone();
        }
        if record["isFinished"] == json!(true) {
            show_run(rt, record)?;
            let code = exit_code(&status);
            return if code == exit::SUCCEEDED {
                Ok(())
            } else {
                Err(ReportedExit(code).into())
            };
        }
        tokio::select! {
            _ = tokio::time::sleep(POLL_EVERY) => {}
            _ = tokio::signal::ctrl_c() => {
                output::warn(&format!(
                    "stopped waiting; run {run} keeps going. Check it: gz notebooks run-status {project} {notebook} {run}"
                ));
                return Err(ReportedExit(exit::INTERRUPTED).into());
            }
        }
    }
}

/// The exit code for a finished run's status.
pub fn exit_code(status: &str) -> i32 {
    match status {
        "Succeeded" => exit::SUCCEEDED,
        "Stopped" => exit::ABORTED,
        _ => exit::FAILED,
    }
}

/// "Running · 3 of 9 cells".
pub fn progress_line(run: &Value) -> String {
    let status = output::scalar_text(&run["status"]);
    match (run["executedCellCount"].as_u64(), run["cellCount"].as_u64()) {
        (Some(done), Some(all)) => format!("{status} · {done} of {all} cells"),
        _ => status,
    }
}

/// The run as label/value pairs, in reading order.
pub fn run_fields(run: &Value) -> Vec<(&'static str, String)> {
    let text = |key: &str| output::scalar_text(&run[key]);
    let mut fields = vec![
        ("Run", text("runId")),
        ("Status", progress_line(run)),
        ("Started by", text("startedBy")),
        ("Created", text("createdAt")),
        ("Started", text("startedAt")),
        ("Finished", text("finishedAt")),
    ];
    if let Some(seconds) = run["durationSeconds"].as_f64() {
        fields.push(("Took", crate::cmd::window::span((seconds * 1000.0) as i64)));
    }
    if let Some(error) = run["error"].as_str() {
        fields.push(("Error", error.to_string()));
    }
    if run["outputs"].is_object() {
        fields.push(("Outputs", run["outputs"].to_string()));
    }
    if let Some(note) = run["outputsNote"].as_str() {
        fields.push(("Outputs note", note.to_string()));
    }
    if let Some(key) = run["executedNotebookKey"].as_str() {
        fields.push(("Executed notebook", key.to_string()));
    }
    fields
}

fn show_run(rt: &Runtime, run: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(run, rt.format, None);
    }
    let width = run_fields(run)
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    for (label, value) in run_fields(run) {
        if value.is_empty() || value == "—" {
            continue;
        }
        println!("{label:<width$}  {value}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Probe {
        #[command(flatten)]
        args: NotebookRunArgs,
    }

    fn parse(line: &[&str]) -> NotebookRunArgs {
        Probe::try_parse_from(
            [
                &["probe", "4", "17", "--compute", "1006", "--rte", "gz-rte:1"],
                line,
            ]
            .concat(),
        )
        .unwrap()
        .args
    }

    #[test]
    fn the_body_carries_every_option_the_provider_takes() {
        let args = parse(&[
            "--gpu",
            "1",
            "--connection",
            "pg",
            "--param",
            "region=north",
            "--param",
            "limit=100",
            "--params",
            r#"{"limit": 5, "flags": [1]}"#,
            "--run-timeout",
            "7200",
            "--name",
            " nightly ",
            "--idempotency-key",
            "flow-42",
        ]);
        assert_eq!(
            start_body(&args).unwrap(),
            json!({"projectId": 4, "notebookId": 17, "computeId": 1006, "rteName": "gz-rte:1",
                   "gpuSize": 1, "timeoutSeconds": 7200, "connectionNames": ["pg"],
                   "parameters": {"region": "north", "limit": 100, "flags": [1]},
                   "runName": "nightly", "idempotencyKey": "flow-42"})
        );
        assert_eq!(start_body(&parse(&[])).unwrap()["timeoutSeconds"], 3600);
    }

    #[test]
    fn parameter_names_must_be_python_names() {
        let err =
            parameters(None, &["class=1".into(), "2x=1".into(), "ok_1=1".into()]).unwrap_err();
        assert!(err.to_string().ends_with("fix: 2x, class"), "{err}");
        assert!(parameters(None, &["novalue".into()]).is_err());
    }

    #[test]
    fn the_timeout_is_held_to_the_providers_range() {
        let parse = |t: &str| {
            Probe::try_parse_from([
                "probe",
                "4",
                "17",
                "--compute",
                "1",
                "--rte",
                "x",
                "--run-timeout",
                t,
            ])
        };
        assert!(parse("59").is_err());
        assert!(parse("86401").is_err());
        assert!(parse("60").is_ok());
    }

    #[test]
    fn finished_runs_map_to_exit_codes() {
        assert_eq!(exit_code("Succeeded"), 0);
        assert_eq!(exit_code("Failed"), 2);
        assert_eq!(exit_code("TimedOut"), 2);
        assert_eq!(exit_code("Stopped"), 3);
        assert_eq!(
            progress_line(&json!({"status": "Running", "executedCellCount": 3, "cellCount": 9})),
            "Running · 3 of 9 cells"
        );
    }
}
