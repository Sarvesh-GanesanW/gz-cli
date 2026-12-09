//! AI usage reports over a date range: the chat service's breakdowns by
//! model, feature, user and agent type (gz-chat-eks api/routes/budgets.py
//! `GET /chat/metrics`), and the agent builder's usage reads
//! (gz-agent-builder consumption_api.py and routers/reporting.py). Every
//! figure is shown as the server sent it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cmd::civil::{civil_from_days, days_from_civil, days_in_month};
use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};

const CHAT: &str = "chat";
const AGENTS: &str = "agents";
const SECONDS_PER_DAY: i64 = 86_400;
/// The window a report covers when no `--from` is given: the chat
/// service's own default (budget/policy.py `BUDGET_WINDOW_DAYS`).
const DEFAULT_WINDOW_DAYS: i64 = 30;
/// The agent builder's page size bounds (routers/common.py `Limit`).
const MAX_PAGE: usize = 100;

/// A date range in the forms the services take (pydantic datetimes that
/// must carry a time zone; budgets.py `_metrics_period`, routers/common.py
/// `_validate_time_range`).
#[derive(Args, Debug, Clone, Default)]
pub struct RangeArgs {
    #[arg(
        long,
        value_name = "DATE",
        help = "Start, inclusive: a date (2026-11-01, midnight UTC), a time with its zone (2026-11-01T09:30:00Z or +05:30), or Unix seconds"
    )]
    pub from: Option<String>,
    #[arg(
        long,
        value_name = "DATE",
        help = "End: a date includes that whole day (UTC); a time with its zone or Unix seconds is exclusive"
    )]
    pub to: Option<String>,
}

/// Which side of a range a date stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Start,
    End,
}

impl RangeArgs {
    /// `from`/`to` query pairs, in the server's forms; none for an open side.
    pub fn query(&self) -> Result<Vec<(String, String)>> {
        let mut query = Vec::new();
        if let Some(from) = &self.from {
            query.push((
                "from".to_string(),
                server_time(from, Edge::Start, "--from")?,
            ));
        }
        if let Some(to) = &self.to {
            query.push(("to".to_string(), server_time(to, Edge::End, "--to")?));
        }
        Ok(query)
    }

    /// Like [`Self::query`] for a route that needs both ends: a missing
    /// end is now, a missing start [`DEFAULT_WINDOW_DAYS`] before the end.
    fn closed_query(&self, now_seconds: i64) -> Result<Vec<(String, String)>> {
        let to = match &self.to {
            Some(to) => server_time(to, Edge::End, "--to")?,
            None => iso_utc(now_seconds),
        };
        let from = match &self.from {
            Some(from) => server_time(from, Edge::Start, "--from")?,
            None => {
                let end = seconds_of(&to).with_context(|| {
                    format!("give --from too: the start can't be counted back from --to {to}")
                })?;
                iso_utc(end - DEFAULT_WINDOW_DAYS * SECONDS_PER_DAY)
            }
        };
        Ok(vec![("from".to_string(), from), ("to".to_string(), to)])
    }
}

/// One `--from`/`--to` value in a form the server takes. A bare date is
/// midnight UTC that day (`Start`) or the next day (`End`, so the day is
/// included); a time with its zone and Unix seconds go as given.
fn server_time(text: &str, edge: Edge, flag: &str) -> Result<String> {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(text.to_string());
    }
    let Some((year, month, day)) = text.get(..10).and_then(parse_date) else {
        anyhow::bail!(
            "{flag} `{text}` is not a date; use 2026-11-01, 2026-11-01T09:30:00Z or Unix seconds"
        );
    };
    if text.len() == 10 {
        let days = days_from_civil(year, month, day) + i64::from(edge == Edge::End);
        return Ok(iso_utc(days * SECONDS_PER_DAY));
    }
    if !matches!(text.as_bytes()[10], b'T' | b't' | b' ') {
        anyhow::bail!(
            "{flag} `{text}`: put a T between the date and the time, e.g. 2026-11-01T09:30:00Z"
        );
    }
    if !has_zone(&text[11..]) {
        anyhow::bail!(
            "{flag} `{text}` has no time zone, which the server requires; add one, e.g. {text}Z for UTC"
        );
    }
    Ok(text.to_string())
}

/// `YYYY-MM-DD` with a real month and day.
fn parse_date(text: &str) -> Option<(i64, u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = text[..4].parse().ok()?;
    let month: u32 = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    ((1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day))
        .then_some((year, month, day))
}

/// Whether a time ends with `Z` or a `±HH[:MM]` offset.
fn has_zone(time: &str) -> bool {
    if time.ends_with(['Z', 'z']) {
        return true;
    }
    time.rfind(['+', '-']).is_some_and(|at| {
        at > 0
            && time[at + 1..]
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b':')
    })
}

/// `2026-11-01T00:00:00Z`.
fn iso_utc(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(SECONDS_PER_DAY));
    let of_day = seconds.rem_euclid(SECONDS_PER_DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// Seconds since the epoch of a UTC value this module wrote, or of Unix
/// seconds; `None` for a time in another zone.
fn seconds_of(value: &str) -> Option<i64> {
    if value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse().ok();
    }
    let (year, month, day) = parse_date(value.get(..10)?)?;
    let time = value.get(11..19)?;
    if value.len() != 20 || !value.ends_with('Z') {
        return None;
    }
    let part = |range: std::ops::Range<usize>| time.get(range)?.parse::<i64>().ok();
    Some(
        days_from_civil(year, month, day) * SECONDS_PER_DAY
            + part(0..2)? * 3600
            + part(3..5)? * 60
            + part(6..8)?,
    )
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// The chat service's breakdowns of `/chat/metrics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ChatBreakdown {
    /// Per model the chat called
    Model,
    /// Per product feature, page, channel and model billing
    Feature,
    /// Per user
    User,
    /// Per chat agent type (main chat, subagents, embeddings, …)
    Agent,
}

impl ChatBreakdown {
    /// The reply's list for this breakdown.
    fn key(self) -> &'static str {
        match self {
            ChatBreakdown::Model => "modelMetrics",
            ChatBreakdown::Feature => "featureMetrics",
            ChatBreakdown::User => "userMetrics",
            ChatBreakdown::Agent => "agentMetrics",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            ChatBreakdown::Model => "model",
            ChatBreakdown::Feature => "feature",
            ChatBreakdown::User => "user",
            ChatBreakdown::Agent => "agent",
        }
    }

    /// Table columns, from gz-chat's fn_r_chat_metrics and
    /// fn_r_chat_feature_metrics (site migration 0027).
    fn columns(self) -> &'static [&'static str] {
        match self {
            ChatBreakdown::Model => &[
                "modelId",
                "requestCount",
                "invocationCount",
                "inputTokens",
                "outputTokens",
                "totalTokens",
                "totalCostUsd",
                "avgOutputTokensPerSecond",
                "medianTimeToFirstTokenMs",
            ],
            ChatBreakdown::Feature => &[
                "feature",
                "surface",
                "channel",
                "modelBilling",
                "requestCount",
                "invocationCount",
                "inputTokens",
                "outputTokens",
                "totalCostUsd",
                "estimatedCostUsd",
            ],
            ChatBreakdown::User => &[
                "username",
                "requestCount",
                "invocationCount",
                "inputTokens",
                "outputTokens",
                "totalTokens",
                "totalCostUsd",
            ],
            ChatBreakdown::Agent => &[
                "agentType",
                "requestCount",
                "invocationCount",
                "inputTokens",
                "outputTokens",
                "totalTokens",
                "totalCostUsd",
            ],
        }
    }
}

/// `gz usage` options: a breakdown and a date range.
#[derive(Args, Debug, Clone, Default)]
pub struct ReportArgs {
    #[arg(
        long,
        value_enum,
        help = "Break the site's AI chat usage down by model, feature, user or agent type"
    )]
    pub by: Option<ChatBreakdown>,
    #[command(flatten)]
    pub range: RangeArgs,
}

/// `GET /chat/metrics` for the range.
pub async fn chat_metrics(rt: &Runtime, range: &RangeArgs) -> Result<Value> {
    rt.http
        .request_json(CHAT, Method::GET, "/chat/metrics", &range.query()?, None)
        .await
}

/// `gz usage --by …`: one breakdown's rows, with the period they cover.
pub async fn chat_breakdown(rt: &Runtime, by: ChatBreakdown, range: &RangeArgs) -> Result<()> {
    let metrics = chat_metrics(rt, range).await?;
    let report = breakdown(&metrics, by);
    if rt.format == OutputFormat::Table {
        println!(
            "{}",
            heading(
                &format!("AI chat usage by {}", by.noun()),
                &metrics["period"]
            )
        );
    }
    rt.show_columns(&report, by.columns())
}

/// The rows of one breakdown, as the server sent them.
fn breakdown(metrics: &Value, by: ChatBreakdown) -> Value {
    json!({
        "site": metrics["site"],
        "scope": metrics["scope"],
        "period": metrics["period"],
        "by": by.noun(),
        "items": metrics[by.key()].as_array().cloned().unwrap_or_default(),
    })
}

/// `AI chat usage by model · 2026-11-01T00:00:00+00:00 → 2026-12-01T00:00:00+00:00`.
fn heading(title: &str, period: &Value) -> String {
    match (period["from"].as_str(), period["to"].as_str()) {
        (Some(from), Some(to)) => format!("{title} · {from} → {to}"),
        _ => title.to_string(),
    }
}

/// Tells an admin-only report's 403 apart from other failures.
fn admin_only(err: anyhow::Error, what: &str) -> anyhow::Error {
    if !format!("{err:#}").contains("HTTP 403") {
        return err;
    }
    anyhow::anyhow!(
        "{what} is for site administrators (the Admin group); ask an admin to run it, or see your own agent usage with `gz usage my-agents`.\nThe server said: {}",
        crate::http::readable_error(&format!("{err:#}"))
    )
}

/// The agent builder's page size: the global `--limit`, checked against
/// its bounds (1 to 100, default 50).
fn page_query(rt: &Runtime, offset: Option<usize>) -> Result<Vec<(String, String)>> {
    let mut query = Vec::new();
    if let Some(limit) = rt.limit {
        if !(1..=MAX_PAGE).contains(&limit) {
            anyhow::bail!("--limit must be between 1 and {MAX_PAGE} for this report");
        }
        query.push(("limit".to_string(), limit.to_string()));
    }
    if let Some(offset) = offset {
        query.push(("offset".to_string(), offset.to_string()));
    }
    Ok(query)
}

/// Says how to read the next page when this one came back full.
fn next_page_hint(rt: &Runtime, reply: &Value, rows: usize, command: &str) {
    let (Some(limit), Some(offset)) = (reply["limit"].as_u64(), reply["offset"].as_u64()) else {
        return;
    };
    if rt.format != OutputFormat::Table || rt.quiet || (rows as u64) < limit {
        return;
    }
    output::info(&format!("more: {command} --offset {}", offset + limit));
}

/// `gz usage agent-models`: every saved agent's runs, tokens and cost per
/// model (`GET /v1/agents/metrics/models`, which needs both ends).
pub async fn agent_models(rt: &Runtime, range: &RangeArgs) -> Result<()> {
    let query = range.closed_query(now_seconds())?;
    let reply = rt
        .http
        .request_json(
            AGENTS,
            Method::GET,
            "/v1/agents/metrics/models",
            &query,
            None,
        )
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    println!("{}", heading("Agent runs by model", &reply["period"]));
    rt.show_columns(
        &json!({"items": agent_model_rows(&reply)}),
        &[
            "agentName",
            "agentId",
            "modelId",
            "runCount",
            "totalTokens",
            "estimatedModelCostUsd",
        ],
    )
}

/// One row per agent and model; an agent with no runs in the range keeps
/// one row with no model.
fn agent_model_rows(reply: &Value) -> Vec<Value> {
    let mut rows = Vec::new();
    for agent in reply["items"].as_array().into_iter().flatten() {
        let identity = json!({"agentName": agent["agentName"], "agentId": agent["agentId"]});
        let models = agent["modelMetrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if models.is_empty() {
            rows.push(identity.clone());
        }
        for model in models {
            let mut row = identity.clone();
            if let (Value::Object(row), Value::Object(model)) = (&mut row, model) {
                row.extend(model);
            }
            rows.push(row);
        }
    }
    rows
}

/// The agent builder's usage-ledger breakdowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentBreakdown {
    /// Per model and service tier
    Model,
    /// Per source: live runs, saved tests, unsaved tests, evaluations
    Source,
    /// Per user (site-wide report only; the top 100)
    User,
}

impl AgentBreakdown {
    fn key(self) -> &'static str {
        match self {
            AgentBreakdown::Model => "modelMetrics",
            AgentBreakdown::Source => "sourceMetrics",
            AgentBreakdown::User => "userMetrics",
        }
    }

    /// Columns from the site DB's fn_r_agent_usage_ledger_model_metrics,
    /// fn_r_agent_usage_source_metrics and fn_r_agent_usage_user_metrics.
    fn columns(self) -> &'static [&'static str] {
        match self {
            AgentBreakdown::Model => &[
                "modelId",
                "serviceTier",
                "usageCount",
                "completedCount",
                "failedCount",
                "totalTokens",
                "estimatedModelCostUsd",
                "unpricedUsageCount",
                "p95ModelLatencyMs",
            ],
            AgentBreakdown::Source => &[
                "usageType",
                "usageCount",
                "completedCount",
                "failedCount",
                "uniqueUsers",
                "totalTokens",
                "estimatedModelCostUsd",
            ],
            AgentBreakdown::User => &[
                "createdBy",
                "usageCount",
                "liveRunCount",
                "savedTestCount",
                "unsavedTestCount",
                "evaluationCount",
                "totalTokens",
                "estimatedModelCostUsd",
                "lastUsedAt",
            ],
        }
    }
}

/// Lists a usage reply carries next to its totals.
const NESTED_LISTS: [&str; 4] = ["modelMetrics", "sourceMetrics", "userMetrics", "records"];

/// The totals of a usage reply, without its lists and paging.
fn totals(reply: &Value) -> Value {
    let mut map: Map<String, Value> = reply.as_object().cloned().unwrap_or_default();
    for key in NESTED_LISTS.iter().chain(&["limit", "offset"]) {
        map.remove(*key);
    }
    Value::Object(map)
}

/// The kinds of agent usage (routers/common.py `UsageType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum UsageType {
    /// Runs of saved agents
    #[value(name = "liveRun")]
    LiveRun,
    /// Tests of saved agents
    #[value(name = "savedTest")]
    SavedTest,
    /// Tests of drafts never saved
    #[value(name = "unsavedTest")]
    UnsavedTest,
    /// Evaluation runs
    #[value(name = "evaluation")]
    Evaluation,
}

impl UsageType {
    fn wire(self) -> &'static str {
        match self {
            UsageType::LiveRun => "liveRun",
            UsageType::SavedTest => "savedTest",
            UsageType::UnsavedTest => "unsavedTest",
            UsageType::Evaluation => "evaluation",
        }
    }
}

/// `gz usage agents`: agent usage across the site, for administrators.
#[derive(Args, Debug, Clone, Default)]
pub struct SiteAgentsArgs {
    #[arg(
        long,
        value_enum,
        help = "Break it down by model, source or user instead of totals"
    )]
    pub by: Option<AgentBreakdown>,
    #[command(flatten)]
    pub range: RangeArgs,
}

/// `GET /v1/admin/usage/metrics`.
pub async fn site_agents(rt: &Runtime, args: &SiteAgentsArgs) -> Result<()> {
    let reply = rt
        .http
        .request_json(
            AGENTS,
            Method::GET,
            "/v1/admin/usage/metrics",
            &args.range.query()?,
            None,
        )
        .await
        .map_err(|err| admin_only(err, "Site-wide agent usage"))?;
    show_ledger(rt, &reply, args.by, "Agent usage across the site")
}

/// Totals as a two-column table, or one breakdown's rows.
fn show_ledger(rt: &Runtime, reply: &Value, by: Option<AgentBreakdown>, title: &str) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(reply, rt.format, rt.limit);
    }
    match by {
        None => {
            println!("{title}");
            rt.show_columns(&totals(reply), &[])
        }
        Some(by) => {
            let rows = reply[by.key()].as_array().cloned().unwrap_or_default();
            rt.show_columns(&json!({"items": rows}), by.columns())
        }
    }
}

/// What `gz usage my-agents` shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MineView {
    /// Per model and service tier
    Model,
    /// Per source: live runs, saved tests, unsaved tests, evaluations
    Source,
    /// Each run and test, newest first (paged with --limit and --offset)
    Records,
}

/// `gz usage my-agents`: your own agent usage.
#[derive(Args, Debug, Clone, Default)]
pub struct MyAgentsArgs {
    #[arg(
        long,
        value_enum,
        help = "Show a breakdown or your records instead of totals"
    )]
    pub by: Option<MineView>,
    #[arg(
        long,
        value_enum,
        help = "Only records of this kind (applies to --by records)"
    )]
    pub usage_type: Option<UsageType>,
    #[arg(
        long,
        help = "Skip this many records (with --by records); page size: --limit, 1 to 100"
    )]
    pub offset: Option<usize>,
    #[command(flatten)]
    pub range: RangeArgs,
}

/// `GET /v1/metrics`.
pub async fn my_agents(rt: &Runtime, args: &MyAgentsArgs) -> Result<()> {
    let mut query = args.range.query()?;
    if let Some(kind) = args.usage_type {
        query.push(("usageType".to_string(), kind.wire().to_string()));
    }
    query.extend(page_query(rt, args.offset)?);
    let reply = rt
        .http
        .request_json(AGENTS, Method::GET, "/v1/metrics", &query, None)
        .await?;
    match args.by {
        Some(MineView::Records) if rt.format == OutputFormat::Table => {
            let rows = reply["records"].as_array().cloned().unwrap_or_default();
            rt.show_columns(&json!({"items": rows}), RECORD_COLUMNS)?;
            next_page_hint(rt, &reply, rows.len(), "gz usage my-agents --by records");
            Ok(())
        }
        Some(MineView::Model) => show_ledger(rt, &reply, Some(AgentBreakdown::Model), ""),
        Some(MineView::Source) => show_ledger(rt, &reply, Some(AgentBreakdown::Source), ""),
        _ => show_ledger(rt, &reply, None, "Your agent usage"),
    }
}

/// Columns of a usage record (fn_r_agent_usage_records).
const RECORD_COLUMNS: &[&str] = &[
    "usageId",
    "usageType",
    "agentName",
    "agentVersion",
    "status",
    "modelId",
    "totalTokens",
    "estimatedModelCostUsd",
    "createdBy",
    "startedAt",
];

/// `gz usage agent-records`: every run and test on the site, for admins.
#[derive(Args, Debug, Clone, Default)]
pub struct AgentRecordsArgs {
    #[arg(long, value_enum, help = "Only records of this kind")]
    pub usage_type: Option<UsageType>,
    #[arg(long, value_name = "USER", help = "Only records this user created")]
    pub created_by: Option<String>,
    #[arg(
        long,
        help = "Skip this many records; page size: --limit, 1 to 100 (default 50)"
    )]
    pub offset: Option<usize>,
    #[command(flatten)]
    pub range: RangeArgs,
}

/// `GET /v1/admin/usage/records`.
pub async fn agent_records(rt: &Runtime, args: &AgentRecordsArgs) -> Result<()> {
    let mut query = args.range.query()?;
    if let Some(kind) = args.usage_type {
        query.push(("usageType".to_string(), kind.wire().to_string()));
    }
    if let Some(user) = &args.created_by {
        query.push(("createdBy".to_string(), user.clone()));
    }
    query.extend(page_query(rt, args.offset)?);
    let reply = rt
        .http
        .request_json(AGENTS, Method::GET, "/v1/admin/usage/records", &query, None)
        .await
        .map_err(|err| admin_only(err, "Agent usage records"))?;
    rt.show_columns(&reply, RECORD_COLUMNS)?;
    let rows = reply["items"].as_array().map_or(0, Vec::len);
    next_page_hint(rt, &reply, rows, "gz usage agent-records");
    Ok(())
}

/// `gz usage agent-export`: one agent's metrics snapshot, saved as JSON.
#[derive(Args, Debug, Clone)]
pub struct AgentExportArgs {
    #[arg(help = "Agent name or id (`gz agents list`)")]
    pub agent: String,
    #[arg(
        long,
        value_name = "FILE",
        help = "Where to save it; default: the server's file name in this folder"
    )]
    pub out: Option<PathBuf>,
    #[arg(long, help = "Replace the file if it exists")]
    pub force: bool,
    #[command(flatten)]
    pub range: RangeArgs,
}

/// `GET /v1/agents/{id}/metrics/export`, written to a file byte for byte.
pub async fn agent_export(rt: &Runtime, args: &AgentExportArgs) -> Result<()> {
    // A named file is checked before the download; the server's name only
    // once it arrives.
    if let Some(out) = &args.out {
        refuse_overwrite(out, args.force)?;
    }
    let path = format!("/v1/agents/{}/metrics/export", seg(&args.agent));
    // The route answers with a file download (Content-Disposition), so the
    // reply is read raw rather than parsed.
    let response = rt
        .http
        .stream(AGENTS, Method::GET, &path, &args.range.query()?, None)
        .await?;
    let offered = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .and_then(attachment_name);
    let bytes = response
        .bytes()
        .await
        .context("the metrics download broke off; try again")?;
    let dest = args.out.clone().unwrap_or_else(|| {
        PathBuf::from(offered.unwrap_or_else(|| format!("agent-{}-metrics.json", args.agent)))
    });
    write_new(&dest, &bytes, args.force)?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"file": dest.display().to_string(), "bytes": bytes.len()}))
            .await;
    }
    output::success(&format!("saved {} ({} bytes)", dest.display(), bytes.len()));
    Ok(())
}

/// The file name in `attachment; filename="x.json"`, without any folders
/// (as the web's agentUtils.js `attachment` does).
fn attachment_name(disposition: &str) -> Option<String> {
    let (_, rest) = disposition.split_once("filename=\"")?;
    let name = rest.split('"').next()?;
    let name = name.rsplit(['/', '\\']).next()?.trim();
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_string())
}

fn refuse_overwrite(dest: &Path, force: bool) -> Result<()> {
    if dest.exists() && !force {
        anyhow::bail!(
            "{} already exists; pass --force to replace it or --out to save elsewhere",
            dest.display()
        );
    }
    Ok(())
}

fn write_new(dest: &Path, bytes: &[u8], force: bool) -> Result<()> {
    refuse_overwrite(dest, force)?;
    std::fs::write(dest, bytes).with_context(|| format!("cannot write {}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_become_the_servers_forms() {
        let start = |t| server_time(t, Edge::Start, "--from");
        let end = |t| server_time(t, Edge::End, "--to");
        assert_eq!(start("2026-11-01").unwrap(), "2026-11-01T00:00:00Z");
        assert_eq!(end("2026-11-30").unwrap(), "2026-12-01T00:00:00Z");
        assert_eq!(end("2026-12-31").unwrap(), "2027-01-01T00:00:00Z");
        assert_eq!(
            start("2026-11-01T09:30:00+05:30").unwrap(),
            "2026-11-01T09:30:00+05:30"
        );
        assert_eq!(start("2026-11-01 09:30Z").unwrap(), "2026-11-01 09:30Z");
        assert_eq!(start("1793750400").unwrap(), "1793750400");
        let naive = start("2026-11-01T09:30:00").unwrap_err().to_string();
        assert!(naive.contains("has no time zone"), "{naive}");
        assert!(start("2026-02-30").is_err());
        assert!(start("last week")
            .unwrap_err()
            .to_string()
            .contains("is not a date"));
        assert!(start("2026-11-01X09").is_err());
    }

    #[test]
    fn a_closed_range_defaults_to_the_last_thirty_days() {
        let now = days_from_civil(2026, 12, 9) * SECONDS_PER_DAY + 3600;
        let open = RangeArgs::default();
        assert_eq!(
            open.closed_query(now).unwrap(),
            [
                ("from".to_string(), "2026-11-09T01:00:00Z".to_string()),
                ("to".to_string(), "2026-12-09T01:00:00Z".to_string())
            ]
        );
        let to_only = RangeArgs {
            from: None,
            to: Some("2026-11-30".into()),
        };
        assert_eq!(
            to_only.closed_query(now).unwrap()[0].1,
            "2026-11-01T00:00:00Z"
        );
        let zoned = RangeArgs {
            from: None,
            to: Some("2026-11-30T00:00:00+01:00".into()),
        };
        assert!(zoned
            .closed_query(now)
            .unwrap_err()
            .to_string()
            .contains("give --from too"));
    }

    #[test]
    fn a_breakdown_keeps_the_servers_rows_and_period() {
        let metrics = json!({"site": "acme", "scope": "tenant",
            "period": {"from": "a", "to": "b"},
            "modelMetrics": [{"modelId": "m", "totalCostUsd": "1.5000"}],
            "featureMetrics": []});
        assert_eq!(
            breakdown(&metrics, ChatBreakdown::Model),
            json!({"site": "acme", "scope": "tenant", "period": {"from": "a", "to": "b"},
                   "by": "model", "items": [{"modelId": "m", "totalCostUsd": "1.5000"}]})
        );
        assert_eq!(breakdown(&metrics, ChatBreakdown::User)["items"], json!([]));
    }

    #[test]
    fn agent_model_rows_flatten_without_new_figures() {
        let reply = json!({"items": [
            {"agentId": "a1", "agentName": "Triage", "modelMetrics": [
                {"modelId": "m1", "runCount": 3, "totalTokens": 900, "estimatedModelCostUsd": "0.12"},
                {"modelId": "m2", "runCount": 1, "totalTokens": 10, "estimatedModelCostUsd": "0.01"}]},
            {"agentId": "a2", "agentName": "Idle", "modelMetrics": []}]});
        assert_eq!(
            Value::Array(agent_model_rows(&reply)),
            json!([
                {"agentName": "Triage", "agentId": "a1", "modelId": "m1", "runCount": 3, "totalTokens": 900, "estimatedModelCostUsd": "0.12"},
                {"agentName": "Triage", "agentId": "a1", "modelId": "m2", "runCount": 1, "totalTokens": 10, "estimatedModelCostUsd": "0.01"},
                {"agentName": "Idle", "agentId": "a2"}
            ])
        );
    }

    #[test]
    fn totals_drop_lists_and_paging() {
        let reply =
            json!({"usageCount": 4, "modelMetrics": [], "records": [], "limit": 50, "offset": 0});
        assert_eq!(totals(&reply), json!({"usageCount": 4}));
    }

    #[test]
    fn attachment_names_lose_their_folders() {
        assert_eq!(
            attachment_name(r#"attachment; filename="Triage-metrics-20261209T100000Z.json""#)
                .as_deref(),
            Some("Triage-metrics-20261209T100000Z.json")
        );
        assert_eq!(
            attachment_name(r#"attachment; filename="../../etc/x.json""#).as_deref(),
            Some("x.json")
        );
        assert_eq!(attachment_name("attachment"), None);
        assert_eq!(attachment_name(r#"attachment; filename="..""#), None);
    }

    #[test]
    fn a_403_on_an_admin_report_says_who_may_read_it() {
        let err = anyhow::anyhow!("GET https://x/v1/admin/usage/metrics → HTTP 403 Forbidden: This operation requires the Admin Cognito group");
        let said = admin_only(err, "Site-wide agent usage").to_string();
        assert!(
            said.starts_with("Site-wide agent usage is for site administrators (the Admin group)"),
            "{said}"
        );
        assert!(
            said.contains("HTTP 403 Forbidden: This operation requires the Admin Cognito group"),
            "{said}"
        );
        let other = admin_only(anyhow::anyhow!("HTTP 500"), "x").to_string();
        assert_eq!(other, "HTTP 500");
    }
}
