//! `gz flows run`, `gz flows runs` and `gz flows waits`: starting runs and
//! draft tests, following them step by step, rerunning, cancelling and
//! answering approvals (flowUtils.js `startFlowRun`, `getFlowRun`,
//! `rerunFlowRun`, `decideFlowApproval`, `remindFlowApprovers`).
//!
//! The provider has no event stream: like the web app's run page
//! (FlowRunPage.js `POLL_MS`, useDraftTest.js `TEST_POLL_MS`) gz reads the
//! run again every few seconds and redraws the steps that changed. [`board`]
//! is pure, so what a run looks like is unit-testable.

use std::collections::HashSet;
use std::io::IsTerminal;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use owo_colors::OwoColorize;
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::{FlowRunArgs, FlowRunStatus, FlowRunsAction, FlowTestInput, FlowWaitsAction};
use crate::cmd::flow_api::{self, flow_path, money, run_path};
use crate::cmd::{confirm, prompt_line, read_data_arg, Runtime};
use crate::output::{self, OutputFormat};
use crate::tui::format::epoch_ms;

/// How often the web app's run page reads a run (FlowRunPage.js `POLL_MS`).
const RUN_POLL: Duration = Duration::from_millis(3000);
/// How often its test dock reads a draft test (useDraftTest.js `TEST_POLL_MS`).
const TEST_POLL: Duration = Duration::from_millis(2000);
const FINISHED: &[&str] = &["succeeded", "failed", "cancelled"];
const RUN_COLUMNS: &[&str] = &[
    "runId",
    "status",
    "isTest",
    "triggerKind",
    "version",
    "startedBy",
    "createdAt",
    "finishedAt",
    "costUsd",
    "error",
];

/// Where a step stands in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPhase {
    Pending,
    Running,
    Waiting,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl StepPhase {
    fn of(status: &str) -> Self {
        match status {
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            "cancelled" => Self::Cancelled,
            _ => Self::Pending,
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::Running => "▶",
            Self::Waiting => "◷",
            Self::Succeeded => "✓",
            Self::Failed => "✗",
            Self::Skipped => "–",
            Self::Cancelled => "⊘",
        }
    }
}

/// One step of a run as gz shows it: its latest attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct StepState {
    pub key: String,
    pub title: String,
    pub kind: String,
    pub phase: StepPhase,
    pub attempt: u64,
    pub duration_ms: Option<u64>,
    pub cost_usd: Option<f64>,
    /// What a waiting step waits for, or how a test treated the step.
    pub note: Option<String>,
    pub error: Option<String>,
}

/// The run's steps in the definition's order, each at its latest attempt;
/// steps the run has that the definition lacks come last.
pub fn board(definition: &Value, run: &Value) -> Vec<StepState> {
    let mut steps: Vec<StepState> = definition["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| {
            let key = step["id"].as_str()?;
            Some(StepState {
                key: key.to_string(),
                title: step["title"].as_str().unwrap_or(key).to_string(),
                kind: step["kind"].as_str().unwrap_or_default().to_string(),
                phase: StepPhase::Pending,
                attempt: 0,
                duration_ms: None,
                cost_usd: None,
                note: None,
                error: None,
            })
        })
        .collect();
    let waits = run["waits"].as_array().cloned().unwrap_or_default();
    for attempt in run["steps"].as_array().into_iter().flatten() {
        let Some(key) = attempt["stepKey"].as_str() else {
            continue;
        };
        let number = attempt["attempt"].as_u64().unwrap_or(1);
        let index = match steps.iter().position(|s| s.key == key) {
            Some(index) => index,
            None => {
                steps.push(StepState {
                    key: key.to_string(),
                    title: key.to_string(),
                    kind: attempt["stepKind"].as_str().unwrap_or_default().to_string(),
                    phase: StepPhase::Pending,
                    attempt: 0,
                    duration_ms: None,
                    cost_usd: None,
                    note: None,
                    error: None,
                });
                steps.len() - 1
            }
        };
        let state = &mut steps[index];
        if number < state.attempt {
            continue;
        }
        let phase = StepPhase::of(attempt["status"].as_str().unwrap_or_default());
        state.phase = phase;
        state.attempt = number;
        state.duration_ms = span_ms(&attempt["startedAt"], &attempt["finishedAt"]);
        state.cost_usd = attempt["costUsd"].as_f64().filter(|cost| *cost > 0.0);
        state.error = attempt["error"].as_str().map(str::to_string);
        state.note = match phase {
            StepPhase::Waiting => waits
                .iter()
                .find(|wait| {
                    wait["stepRunId"] == attempt["stepRunId"]
                        && wait["status"].as_str() == Some("open")
                })
                .map(wait_note),
            _ => test_note(&attempt["test"]),
        };
    }
    steps
}

fn span_ms(started: &Value, finished: &Value) -> Option<u64> {
    let span = epoch_ms(finished)? - epoch_ms(started)?;
    u64::try_from(span).ok()
}

/// What an open wait waits for (records.py `WaitKind`).
fn wait_note(wait: &Value) -> String {
    match wait["kind"].as_str().unwrap_or_default() {
        "approval" => {
            let approvers: Vec<&str> = wait["approvers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            format!(
                "waiting for approval by {} (wait {})",
                approvers.join(", "),
                wait["waitId"]
            )
        }
        "timer" => match wait["dueAt"].as_str() {
            Some(due) => format!("waiting until {due}"),
            None => "waiting".to_string(),
        },
        "job" => "waiting for its ETL job".to_string(),
        "flow" => "waiting for the runs it started".to_string(),
        "files" => "waiting for the feed's next batch".to_string(),
        "agent" => "waiting for the agent's answer".to_string(),
        other => format!("waiting ({other})"),
    }
}

/// How a draft test treated a step (flows/test_mode.py `TestStatus`).
fn test_note(test: &Value) -> Option<String> {
    let note = match test["status"].as_str()? {
        "ran" => return None,
        "pinned" => "pinned output used".to_string(),
        "notRunInTest" => "not run in a test".to_string(),
        "notSent" => "not sent in a test".to_string(),
        "redirected" => match test["target"].as_str() {
            Some(target) => format!("sent to {target} instead"),
            None => "redirected in a test".to_string(),
        },
        other => other.to_string(),
    };
    Some(note)
}

/// `✓ Load orders  12.3s · $0.0210`, `◷ Sign-off · waiting for approval by ada (wait 4)`.
pub fn step_line(step: &StepState) -> String {
    let mut line = format!("{} {}", step.phase.symbol(), step.title);
    let mut facts = Vec::new();
    if step.attempt > 1 {
        facts.push(format!("attempt {}", step.attempt));
    }
    if let Some(ms) = step.duration_ms {
        facts.push(format_duration(ms));
    }
    if let Some(cost) = step.cost_usd {
        facts.push(money(&json!(cost)).unwrap_or_default());
    }
    if !facts.is_empty() {
        line.push_str("  ");
        line.push_str(&facts.join(" · "));
    }
    if let Some(note) = &step.note {
        line.push_str(&format!(" · {note}"));
    }
    if let (StepPhase::Failed, Some(error)) = (step.phase, &step.error) {
        line.push_str(&format!(" · {error}"));
    }
    line
}

pub fn format_duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        format!("{}m {}s", ms / 60_000, ms % 60_000 / 1_000)
    }
}

/// `--param key=value` (values parse as JSON when they can: numbers,
/// booleans, lists) merged over `--params JSON|@file.json`.
pub fn run_parameters(params: &[String], file: Option<&str>) -> Result<Map<String, Value>> {
    let mut parameters = match read_data_arg(file)? {
        Some(Value::Object(map)) => map,
        Some(_) => bail!("--params must be a JSON object of parameter values"),
        None => Map::new(),
    };
    for item in params {
        let (key, raw) = item
            .split_once('=')
            .with_context(|| format!("--param must be name=value, got '{item}'"))?;
        let value = serde_json::from_str(raw).unwrap_or_else(|_| json!(raw));
        parameters.insert(key.trim().to_string(), value);
    }
    Ok(parameters)
}

/// The start body, as flowUtils.js `startFlowRun` builds it.
pub fn start_body(args: &FlowRunArgs, parameters: Map<String, Value>) -> Value {
    let mut body = json!({"draft": args.test});
    if !parameters.is_empty() {
        body["parameters"] = Value::Object(parameters);
    }
    if let Some(step) = &args.stop_after {
        body["stopAfter"] = json!(step);
    }
    if let Some(run) = &args.continue_from {
        body["continueFrom"] = json!(run);
    }
    if let Some(input) = args.input_from {
        body["inputFrom"] = json!(match input {
            FlowTestInput::LastRun => "lastRun",
            FlowTestInput::Given => "given",
        });
    }
    if !args.allow_real_run.is_empty() {
        body["allowRealRun"] = json!(args.allow_real_run);
    }
    body
}

/// `gz flows run`: starts a run or a draft test and follows it.
pub async fn start(rt: &Runtime, args: &FlowRunArgs) -> Result<()> {
    let flow = args.flow;
    let parameters = run_parameters(&args.params, args.params_file.as_deref())?;
    if !args.test {
        confirm(
            args.yes,
            &format!(
                "Run flow {flow}'s live version now? Its steps act for real (jobs, emails, writes)"
            ),
        )?;
    } else if !args.allow_real_run.is_empty() {
        confirm(
            args.yes,
            &format!(
                "Test flow {flow}'s draft and run {} for real?",
                args.allow_real_run.join(", ")
            ),
        )?;
    }
    let body = start_body(args, parameters);
    let started = flow_api::send(rt, Method::POST, &flow_path(flow, "/runs"), Some(body)).await?;
    let run_id = started["runId"]
        .as_str()
        .context("the flow service returned no runId")?
        .to_string();
    if args.detach {
        return print_detached(rt, flow, &run_id, started);
    }
    if rt.format == OutputFormat::Table && !rt.quiet {
        let what = if args.test {
            "test of the draft"
        } else {
            "run"
        };
        eprintln!("{}", format!("● flow {flow} · {what} {run_id}").bold());
    }
    follow(rt, flow, &run_id).await
}

fn print_detached(rt: &Runtime, flow: i64, run_id: &str, started: Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&started, rt.format, rt.limit);
    }
    println!("{run_id}");
    output::info(&format!(
        "follow it: gz flows runs show {flow} {run_id} --watch · cancel: gz flows runs cancel {flow} {run_id}"
    ));
    Ok(())
}

/// The definition a run follows: its version's, or the draft for a test.
async fn definition_of(rt: &Runtime, flow: i64, run: &Value) -> Result<Value> {
    match run["version"].as_i64() {
        Some(version) => {
            let found =
                flow_api::get(rt, &flow_path(flow, &format!("/versions/{version}")), &[]).await?;
            Ok(found["definition"].clone())
        }
        None => {
            let found = flow_api::get(rt, &flow_path(flow, ""), &[]).await?;
            Ok(found["draft"].clone())
        }
    }
}

async fn read_run(rt: &Runtime, flow: i64, run_id: &str) -> Result<Value> {
    flow_api::get(rt, &run_path(flow, run_id, ""), &[]).await
}

/// Follows a run until it ends, redrawing its steps; asks for approvals the
/// user can give when someone is at the terminal.
async fn follow(rt: &Runtime, flow: i64, run_id: &str) -> Result<()> {
    let mut run = read_run(rt, flow, run_id).await?;
    let definition = definition_of(rt, flow, &run).await?;
    let interval = if run["isTest"].as_bool() == Some(true) {
        TEST_POLL
    } else {
        RUN_POLL
    };
    let mut display = Display::new(rt, &board(&definition, &run));
    let mut asked: HashSet<i64> = HashSet::new();
    loop {
        let steps = board(&definition, &run);
        display.update(&steps);
        if is_finished(&run) {
            display.finish(&steps);
            return report_end(rt, flow, &run, &steps);
        }
        for wait in open_approvals(&run) {
            let wait_id = wait["waitId"].as_i64().unwrap_or_default();
            if !asked.insert(wait_id) {
                continue;
            }
            match approval_turn(rt, &wait) {
                Turn::Ask => {
                    let answer = display.suspend(|| ask_approval(&wait))?;
                    if let Some((decision, comment)) = answer {
                        decide(rt, flow, run_id, wait_id, decision, comment.as_deref()).await?;
                    }
                }
                Turn::Explain => {
                    display.finish(&steps);
                    bail!("{}", waiting_text(flow, run_id, &wait));
                }
                Turn::Watch => display.note(&format!(
                    "waiting for approval by {} · answer: gz flows waits decide {flow} {run_id} {wait_id} --approve",
                    approvers(&wait).join(", ")
                )),
            }
        }
        tokio::time::sleep(interval).await;
        run = read_run(rt, flow, run_id).await?;
    }
}

fn is_finished(run: &Value) -> bool {
    run["status"]
        .as_str()
        .is_some_and(|status| FINISHED.contains(&status))
}

fn open_approvals(run: &Value) -> Vec<Value> {
    run["waits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|wait| {
            wait["kind"].as_str() == Some("approval") && wait["status"].as_str() == Some("open")
        })
        .cloned()
        .collect()
}

fn approvers(wait: &Value) -> Vec<String> {
    wait["approvers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// What `follow` does about an open approval.
enum Turn {
    /// The user may be an approver and is at the terminal: ask.
    Ask,
    /// Nobody can answer here: stop and say how to answer.
    Explain,
    /// Someone else answers it: keep watching.
    Watch,
}

fn approval_turn(rt: &Runtime, wait: &Value) -> Turn {
    let at_terminal =
        rt.format == OutputFormat::Table && !rt.no_input && std::io::stdin().is_terminal();
    if !at_terminal {
        return Turn::Explain;
    }
    let user = rt
        .http
        .resolved()
        .profile
        .username
        .clone()
        .unwrap_or_default();
    let may_answer = approvers(wait)
        .iter()
        .any(|approver| approver.eq_ignore_ascii_case(&user) || approver.starts_with("group:"));
    if may_answer {
        Turn::Ask
    } else {
        Turn::Watch
    }
}

fn waiting_text(flow: i64, run_id: &str, wait: &Value) -> String {
    let wait_id = &wait["waitId"];
    format!(
        "run {run_id} is waiting for approval by {} ({})\n  \
         answer: gz flows waits decide {flow} {run_id} {wait_id} --approve (or --reject --comment …)\n  \
         remind: gz flows waits remind {flow} {run_id} {wait_id}\n  \
         follow: gz flows runs show {flow} {run_id} --watch",
        approvers(wait).join(", "),
        wait["message"].as_str().unwrap_or("approval")
    )
}

/// Asks once; `None` leaves the approval open.
fn ask_approval(wait: &Value) -> Result<Option<(&'static str, Option<String>)>> {
    eprintln!();
    eprintln!(
        "{} {}",
        "?".yellow().bold(),
        wait["message"]
            .as_str()
            .unwrap_or("Approve this step?")
            .bold()
    );
    let answer =
        prompt_line("  approve [y] · reject [n] · reject with a note [c] · leave it open [s] › ")?;
    Ok(match answer.to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(("approved", None)),
        "n" | "no" => Some(("rejected", None)),
        "c" => Some(("rejected", Some(prompt_line("  note › ")?))),
        _ => None,
    })
}

async fn decide(
    rt: &Runtime,
    flow: i64,
    run_id: &str,
    wait: i64,
    decision: &str,
    comment: Option<&str>,
) -> Result<Value> {
    let mut body = json!({"decision": decision});
    if let Some(comment) = comment.filter(|c| !c.trim().is_empty()) {
        body["comment"] = json!(comment);
    }
    let path = run_path(flow, run_id, &format!("/waits/{wait}/decision"));
    flow_api::send(rt, Method::POST, &path, Some(body)).await
}

fn report_end(rt: &Runtime, flow: i64, run: &Value, steps: &[StepState]) -> Result<()> {
    if rt.format != OutputFormat::Table {
        output::print_value(run, rt.format, rt.limit)?;
    }
    let run_id = run["runId"].as_str().unwrap_or_default();
    match run["status"].as_str().unwrap_or_default() {
        "succeeded" => {
            if rt.format == OutputFormat::Table {
                let mut summary = format!("✓ run {run_id} succeeded");
                if let Some(cost) = run["costUsd"].as_f64().filter(|c| *c > 0.0) {
                    summary.push_str(&format!(" · {}", money(&json!(cost)).unwrap_or_default()));
                }
                eprintln!("{}", summary.green());
            }
            Ok(())
        }
        "cancelled" => bail!("run {run_id} was cancelled"),
        _ => {
            let reason = run["error"].as_str().unwrap_or("see gz flows runs show");
            let failed = steps.iter().find(|step| step.phase == StepPhase::Failed);
            let next = match failed {
                Some(step) => format!(
                    "\nnext: fix it, then rerun from that step: gz flows runs rerun {flow} {run_id} --from-step {}",
                    step.key
                ),
                None => String::new(),
            };
            bail!("run {run_id} failed: {reason}{next}")
        }
    }
}

/// The run's steps on screen: redrawn lines on a terminal, else one printed
/// line per change; nothing in `-o json`.
struct Display {
    live: Option<LiveBoard>,
    printed: Vec<String>,
    quiet: bool,
}

impl Display {
    fn new(rt: &Runtime, steps: &[StepState]) -> Self {
        let table = rt.format == OutputFormat::Table;
        let interactive = table && !rt.quiet && std::io::stderr().is_terminal();
        Self {
            live: interactive.then(|| LiveBoard::new(steps)),
            printed: Vec::new(),
            quiet: !table || rt.quiet,
        }
    }

    fn update(&mut self, steps: &[StepState]) {
        if let Some(live) = &mut self.live {
            live.update(steps);
            return;
        }
        if self.quiet {
            return;
        }
        for step in steps.iter().filter(|s| s.phase != StepPhase::Pending) {
            let line = step_line(step);
            if !self.printed.contains(&line) {
                eprintln!("{}", line.dimmed());
                self.printed.push(line);
            }
        }
    }

    fn note(&mut self, line: &str) {
        if self.quiet || self.printed.iter().any(|seen| seen == line) {
            return;
        }
        match &self.live {
            Some(live) => live
                .progress
                .println(line.dimmed().to_string())
                .unwrap_or_default(),
            None => eprintln!("{}", line.dimmed()),
        }
        self.printed.push(line.to_string());
    }

    fn suspend<T>(&self, work: impl FnOnce() -> T) -> T {
        match &self.live {
            Some(live) => live.progress.suspend(work),
            None => work(),
        }
    }

    fn finish(&mut self, steps: &[StepState]) {
        if let Some(live) = self.live.take() {
            live.finish(steps);
        }
    }
}

/// One redrawn line per step.
struct LiveBoard {
    progress: MultiProgress,
    bars: Vec<(String, ProgressBar)>,
}

impl LiveBoard {
    fn new(steps: &[StepState]) -> Self {
        let mut live = Self {
            progress: MultiProgress::new(),
            bars: Vec::new(),
        };
        for step in steps {
            live.add(step);
        }
        live
    }

    fn add(&mut self, step: &StepState) {
        let bar = self.progress.add(ProgressBar::new_spinner());
        style_for(&bar, step);
        self.bars.push((step.key.clone(), bar));
    }

    fn update(&mut self, steps: &[StepState]) {
        for step in steps {
            match self.bars.iter().find(|(key, _)| *key == step.key) {
                Some((_, bar)) => style_for(bar, step),
                None => self.add(step),
            }
        }
    }

    fn finish(self, steps: &[StepState]) {
        for (key, bar) in &self.bars {
            if let Some(step) = steps.iter().find(|s| s.key == *key) {
                bar.set_style(still_style());
                bar.finish_with_message(step_line(step));
            }
        }
    }
}

/// Running steps spin; everything else is a still line.
fn style_for(bar: &ProgressBar, step: &StepState) {
    if step.phase == StepPhase::Running {
        bar.set_style(running_style());
        let line = step_line(step);
        bar.set_message(
            line.trim_start_matches(StepPhase::Running.symbol())
                .trim_start()
                .to_string(),
        );
        bar.enable_steady_tick(Duration::from_millis(80));
    } else {
        bar.disable_steady_tick();
        bar.set_style(still_style());
        bar.set_message(step_line(step));
        bar.tick();
    }
}

fn still_style() -> ProgressStyle {
    ProgressStyle::with_template("  {msg}").unwrap_or_else(|_| ProgressStyle::default_spinner())
}

fn running_style() -> ProgressStyle {
    ProgressStyle::with_template("  {spinner:.cyan} {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner())
        .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ")
}

pub async fn runs(rt: &Runtime, action: &FlowRunsAction) -> Result<()> {
    match action {
        FlowRunsAction::List {
            flow,
            status,
            after,
        } => list(rt, *flow, *status, after.as_deref()).await,
        FlowRunsAction::Show { flow, run, watch } => {
            if *watch {
                follow(rt, *flow, run).await
            } else {
                show(rt, *flow, run).await
            }
        }
        FlowRunsAction::Cancel { flow, run, yes } => {
            confirm(*yes, &format!("Cancel run {run} of flow {flow}?"))?;
            let cancelled =
                flow_api::send(rt, Method::POST, &run_path(*flow, run, "/cancel"), None).await?;
            let message = match cancelled["status"].as_str() {
                Some("cancelled") => format!("run {run} cancelled"),
                _ => format!("run {run} is stopping; its running step ends at the next check"),
            };
            flow_api::done(rt, &message, cancelled)
        }
        FlowRunsAction::Rerun {
            flow,
            run,
            from_step,
            detach,
            yes,
        } => rerun(rt, *flow, run, from_step.as_deref(), *detach, *yes).await,
    }
}

fn status_word(status: FlowRunStatus) -> &'static str {
    match status {
        FlowRunStatus::Queued => "queued",
        FlowRunStatus::Running => "running",
        FlowRunStatus::Waiting => "waiting",
        FlowRunStatus::Succeeded => "succeeded",
        FlowRunStatus::Failed => "failed",
        FlowRunStatus::Cancelled => "cancelled",
        FlowRunStatus::Retried => "retried",
    }
}

/// Runs per page unless --limit says otherwise; the provider takes 1-500.
const RUNS_PAGE: usize = 50;
const RUNS_PAGE_MAX: usize = 500;

async fn list(
    rt: &Runtime,
    flow: i64,
    status: Option<FlowRunStatus>,
    after: Option<&str>,
) -> Result<()> {
    let limit = flow_api::page_size(rt, RUNS_PAGE, RUNS_PAGE_MAX)?;
    let mut query = vec![("limit".to_string(), limit.to_string())];
    if let Some(status) = status {
        query.push(("status".to_string(), status_word(status).to_string()));
    }
    if let Some(after) = after {
        let last = read_run(rt, flow, after).await?;
        let created = last["createdAt"]
            .as_str()
            .context("the flow service returned no createdAt for that run")?;
        query.push(("beforeCreatedAt".to_string(), created.to_string()));
        query.push(("beforeRunId".to_string(), after.to_string()));
    }
    let listed = flow_api::get(rt, &flow_path(flow, "/runs"), &query).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let items = listed["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        output::info(&format!(
            "no runs · start one: gz flows run {flow} (or --test for the draft)"
        ));
    } else {
        rt.show_columns(&listed, RUN_COLUMNS)?;
    }
    if let Some(counts) = counts_line(&listed["counts"]) {
        output::info(&counts);
    }
    if items.len() == limit {
        if let Some(last) = items.last().and_then(|run| run["runId"].as_str()) {
            output::info(&format!("more: gz flows runs list {flow} --after {last}"));
        }
    }
    Ok(())
}

/// `12 succeeded · 1 failed · 2 retried`: the flow's real runs per status.
fn counts_line(counts: &Value) -> Option<String> {
    const ORDER: [&str; 7] = [
        "queued",
        "running",
        "waiting",
        "succeeded",
        "failed",
        "cancelled",
        "retried",
    ];
    let counts = counts.as_object()?;
    let parts: Vec<String> = ORDER
        .iter()
        .filter_map(|status| {
            let count = counts.get(*status)?.as_u64().filter(|n| *n > 0)?;
            Some(format!("{count} {status}"))
        })
        .collect();
    (!parts.is_empty()).then(|| format!("real runs: {}", parts.join(" · ")))
}

async fn show(rt: &Runtime, flow: i64, run_id: &str) -> Result<()> {
    let run = read_run(rt, flow, run_id).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(run).await;
    }
    let definition = definition_of(rt, flow, &run).await?;
    let mut heading = format!(
        "run {run_id} · {}",
        run["status"].as_str().unwrap_or("unknown")
    );
    if run["isTest"].as_bool() == Some(true) {
        heading.push_str(" · test of the draft");
    } else if let Some(version) = run["version"].as_i64() {
        heading.push_str(&format!(" · version {version}"));
    }
    if let Some(spent) = spend_text(&run) {
        heading.push_str(&format!(" · {spent}"));
    }
    println!("{}", heading.bold());
    if let Some(error) = run["error"].as_str() {
        output::warn(error);
    }
    let rows: Vec<Value> = board(&definition, &run).iter().map(step_row).collect();
    flow_api::table(rt, rows, STEP_COLUMNS)?;
    let stale = stale_steps(&run);
    if !stale.is_empty() {
        output::warn(&format!(
            "changed in the draft since this test: {} · test the rest: gz flows run {flow} --test --continue-from {run_id}",
            stale.join(", ")
        ));
    }
    for wait in open_approvals(&run) {
        output::info(&waiting_text(flow, run_id, &wait));
    }
    Ok(())
}

const STEP_COLUMNS: &[&str] = &[
    "step", "title", "kind", "status", "attempt", "duration", "cost", "note", "error",
];

fn step_row(step: &StepState) -> Value {
    let status = match step.phase {
        StepPhase::Pending => "pending",
        StepPhase::Running => "running",
        StepPhase::Waiting => "waiting",
        StepPhase::Succeeded => "succeeded",
        StepPhase::Failed => "failed",
        StepPhase::Skipped => "skipped",
        StepPhase::Cancelled => "cancelled",
    };
    json!({
        "step": step.key,
        "title": step.title,
        "kind": step.kind,
        "status": status,
        "attempt": (step.attempt > 0).then_some(step.attempt),
        "duration": step.duration_ms.map(format_duration),
        "cost": step.cost_usd.and_then(|cost| money(&json!(cost))),
        "note": step.note,
        "error": step.error,
    })
}

/// `spent $1.20 of a $25.00 cap`, from the run's own cap and its tree's spend.
fn spend_text(run: &Value) -> Option<String> {
    let spent = money(&run["spentUsd"]);
    match (money(&run["spendCapUsd"]), spent) {
        (Some(cap), Some(spent)) => Some(format!("spent {spent} of a {cap} cap")),
        (None, Some(spent)) if run["spentUsd"].as_f64().unwrap_or(0.0) > 0.0 => {
            Some(format!("spent {spent}"))
        }
        _ => None,
    }
}

fn stale_steps(run: &Value) -> Vec<String> {
    run["staleSteps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

async fn rerun(
    rt: &Runtime,
    flow: i64,
    run_id: &str,
    from_step: Option<&str>,
    detach: bool,
    yes: bool,
) -> Result<()> {
    let original = read_run(rt, flow, run_id).await?;
    if original["isTest"].as_bool() != Some(true) {
        let from = from_step.map_or_else(String::new, |step| format!(" from step {step}"));
        confirm(
            yes,
            &format!("Rerun run {run_id} of flow {flow}{from}? Its steps act for real again"),
        )?;
    }
    let body = match from_step {
        Some(step) => json!({"fromStep": step}),
        None => json!({}),
    };
    let started = flow_api::send(
        rt,
        Method::POST,
        &run_path(flow, run_id, "/rerun"),
        Some(body),
    )
    .await?;
    let new_run = started["runId"]
        .as_str()
        .context("the flow service returned no runId")?
        .to_string();
    if detach {
        return print_detached(rt, flow, &new_run, started);
    }
    if rt.format == OutputFormat::Table && !rt.quiet {
        eprintln!(
            "{}",
            format!("● flow {flow} · rerun {new_run} of {run_id}").bold()
        );
    }
    follow(rt, flow, &new_run).await
}

pub async fn waits(rt: &Runtime, action: &FlowWaitsAction) -> Result<()> {
    match action {
        FlowWaitsAction::List { flow, run } => list_waits(rt, *flow, run).await,
        FlowWaitsAction::Decide {
            flow,
            run,
            wait,
            approve,
            reject: _,
            comment,
        } => {
            let (decision, next) = if *approve {
                ("approved", "the run goes on")
            } else {
                ("rejected", "the step leaves through its fail port")
            };
            let decided = decide(rt, *flow, run, *wait, decision, comment.as_deref()).await?;
            flow_api::done(
                rt,
                &format!(
                    "wait {wait} {decision}; {next} · gz flows runs show {flow} {run} --watch"
                ),
                decided,
            )
        }
        FlowWaitsAction::Remind { flow, run, wait } => remind(rt, *flow, run, *wait).await,
    }
}

async fn list_waits(rt: &Runtime, flow: i64, run_id: &str) -> Result<()> {
    let run = read_run(rt, flow, run_id).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(json!({"items": run["waits"]})).await;
    }
    let step_of = |wait: &Value| {
        run["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|step| step["stepRunId"] == wait["stepRunId"])
            .and_then(|step| step["stepKey"].as_str())
            .map(str::to_string)
    };
    let rows: Vec<Value> = run["waits"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|wait| {
            json!({
                "waitId": wait["waitId"],
                "step": step_of(wait),
                "kind": wait["kind"],
                "status": wait["status"],
                "approvers": approvers(wait).join(", "),
                "dueAt": wait["dueAt"],
                "decidedBy": wait["decidedBy"],
                "comment": wait["comment"],
                "remindedAt": wait["remindedAt"],
            })
        })
        .collect();
    if rows.is_empty() {
        output::info(&format!("run {run_id} has no waits"));
        return Ok(());
    }
    flow_api::table(
        rt,
        rows,
        &[
            "waitId",
            "step",
            "kind",
            "status",
            "approvers",
            "dueAt",
            "decidedBy",
            "comment",
            "remindedAt",
        ],
    )
}

async fn remind(rt: &Runtime, flow: i64, run_id: &str, wait: i64) -> Result<()> {
    let path = run_path(flow, run_id, &format!("/waits/{wait}/remind"));
    let answer = flow_api::send(rt, Method::POST, &path, None).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(answer).await;
    }
    let reminded: Vec<&str> = answer["reminded"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    output::success(&format!("reminded {}", reminded.join(", ")));
    for missed in answer["notReminded"].as_array().into_iter().flatten() {
        output::warn(&format!(
            "not reminded: {}: {}",
            missed["approver"].as_str().unwrap_or("?"),
            missed["reason"].as_str().unwrap_or_default()
        ));
    }
    if let Some(next) = answer["nextReminderAt"].as_str() {
        output::info(&format!("the next reminder can go at {next}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition() -> Value {
        json!({"steps": [
            {"id": "start", "kind": "manual_trigger", "title": "Start"},
            {"id": "ok", "kind": "approval", "title": "Sign-off"},
            {"id": "load", "kind": "etl_job", "title": "Load"},
        ]})
    }

    #[test]
    fn the_board_follows_the_definition_with_each_steps_latest_attempt() {
        let run = json!({
            "steps": [
                {"stepRunId": 1, "stepKey": "start", "stepKind": "manual_trigger", "attempt": 1, "status": "succeeded",
                 "startedAt": "2026-12-09T10:00:00Z", "finishedAt": "2026-12-09T10:00:01.500Z", "test": {"status": "ran"}},
                {"stepRunId": 2, "stepKey": "load", "attempt": 1, "status": "failed", "error": "boom"},
                {"stepRunId": 3, "stepKey": "load", "attempt": 2, "status": "succeeded", "costUsd": 0.021},
                {"stepRunId": 4, "stepKey": "ok", "attempt": 1, "status": "waiting"},
            ],
            "waits": [{"waitId": 9, "stepRunId": 4, "kind": "approval", "status": "open", "approvers": ["ada", "group:Finance"]}],
        });
        let steps = board(&definition(), &run);
        assert_eq!(step_line(&steps[0]), "✓ Start  1.5s");
        assert_eq!(
            step_line(&steps[1]),
            "◷ Sign-off · waiting for approval by ada, group:Finance (wait 9)"
        );
        assert_eq!(step_line(&steps[2]), "✓ Load  attempt 2 · $0.0210");
        assert!(
            steps[2].error.is_none(),
            "the passed attempt carries no error"
        );
    }

    #[test]
    fn pending_and_test_steps_say_so() {
        let run = json!({"steps": [
            {"stepRunId": 1, "stepKey": "start", "attempt": 1, "status": "succeeded", "test": {"status": "pinned"}},
            {"stepRunId": 2, "stepKey": "extra", "stepKind": "wait", "attempt": 1, "status": "skipped",
             "test": {"status": "notRunInTest"}},
        ]});
        let steps = board(&definition(), &run);
        assert_eq!(step_line(&steps[0]), "✓ Start · pinned output used");
        assert_eq!(step_line(&steps[1]), "○ Sign-off");
        assert_eq!(
            steps[3].key, "extra",
            "steps outside the definition come last"
        );
        assert_eq!(step_line(&steps[3]), "– extra · not run in a test");
    }

    #[test]
    fn a_failed_step_shows_its_error() {
        let run = json!({"steps": [{"stepRunId": 1, "stepKey": "load", "attempt": 1, "status": "failed", "error": "no compute"}]});
        assert_eq!(
            step_line(&board(&definition(), &run)[2]),
            "✗ Load · no compute"
        );
    }

    #[test]
    fn timer_and_work_waits_read_plainly() {
        assert_eq!(
            wait_note(&json!({"kind": "timer", "dueAt": "2026-12-09T10:00:00Z"})),
            "waiting until 2026-12-09T10:00:00Z"
        );
        assert_eq!(
            wait_note(&json!({"kind": "files"})),
            "waiting for the feed's next batch"
        );
    }

    #[test]
    fn parameters_parse_json_values_over_a_file() {
        let path = std::env::temp_dir().join(format!("gz-flow-params-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"region": "EU", "limit": 5}"#).unwrap();
        let params = run_parameters(
            &["region=APAC".into(), "dry=true".into(), "tags=[1,2]".into()],
            Some(&format!("@{}", path.display())),
        )
        .unwrap();
        assert_eq!(
            Value::Object(params),
            json!({"region": "APAC", "limit": 5, "dry": true, "tags": [1, 2]})
        );
        assert!(run_parameters(&["oops".into()], None).is_err());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn counts_and_spend_read_as_sentences() {
        assert_eq!(
            counts_line(&json!({"queued": 0, "succeeded": 12, "failed": 1, "retried": 2})).unwrap(),
            "real runs: 12 succeeded · 1 failed · 2 retried"
        );
        assert!(counts_line(&json!({"queued": 0})).is_none());
        assert_eq!(
            spend_text(&json!({"spendCapUsd": 25.0, "spentUsd": 1.2})).unwrap(),
            "spent $1.20 of a $25.00 cap"
        );
        assert!(spend_text(&json!({"spendCapUsd": null, "spentUsd": 0.0})).is_none());
    }

    #[test]
    fn durations_read_at_a_glance() {
        assert_eq!(format_duration(900), "900ms");
        assert_eq!(format_duration(12_300), "12.3s");
        assert_eq!(format_duration(125_000), "2m 5s");
    }
}
