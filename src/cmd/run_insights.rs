//! `gz jobs run-insight` and `gz jobs insights --generate`: the AI resource
//! insight over one run's telemetry, or over a job's runs in a period, as
//! the web's Workloads page generates and reads them.
//!
//! Contracts (etl-provider app.py:1716-1735, 1761-1803, 1806-1824,
//! 1855-1955; gz-chat-eks api/routes/chat/execution_resource_models.py:287-372
//! and job_resource_models.py:161-190; web pages/Utils/etlUtlis.js:2478-2516,
//! apiCatalog/workloads/useRunActions.js and useJobInsight.js):
//! - `POST /etl/observability/executions/{id}/insights` → 200 `{executionId,
//!   sessionId, inputHash, cached, insight: {summary, findings, warnings,
//!   stale}, generatedAt}`, or 202 `{inputHash, status: "pending"}`; 409
//!   when the telemetry is not ready, 503 when gz-chat is not set up.
//! - The run's insight is read back from `GET /etl/consumption-metrics/{id}`
//!   → `{…, insight: {model, generatedAt, stale, inputHash?, content:
//!   {summary, findings, warnings}}}`.
//! - `GET /etl/consumption-metrics/jobs/{job}/insights?from&to&provider` →
//!   `{inputHash, analysis, insight: {inputHash, generatedAt, content}, stale}`
//!   and `POST /etl/observability/jobs/{job}/insights?…` (same period) →
//!   200 `{inputHash, cached, insight: {summary, findings, warnings},
//!   generatedAt}`, 202 pending, 409 without runs, 429 rate limited.
//!   Without `from`/`to` the provider takes the last 30 days up to this
//!   minute, so gz sends the period itself: the generate and the reads that
//!   follow must name the same one.

use std::time::Duration;

use anyhow::{bail, Result};
use clap::ValueEnum;
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::{seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::tui::format;

const SVC: &str = "etl";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const DEFAULT_PERIOD_DAYS: i64 = 30;
const POLL_EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum InsightProvider {
    Spark,
    Duckdb,
}

/// A job's insight period, as UTC instants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub from: String,
    pub to: String,
    pub provider: Option<InsightProvider>,
}

impl Period {
    /// `--from`/`--to` as given, else the provider's own default (the 30
    /// days up to this minute), pinned so every call names the same period.
    pub fn resolve(
        from: Option<&str>,
        to: Option<&str>,
        provider: Option<InsightProvider>,
        now_ms: i64,
    ) -> Result<Self> {
        let minute = now_ms - now_ms.rem_euclid(60_000);
        let to_ms = match to {
            Some(text) => instant(text, "--to")?,
            None => minute,
        };
        let from_ms = match from {
            Some(text) => instant(text, "--from")?,
            None => to_ms - DEFAULT_PERIOD_DAYS * DAY_MS,
        };
        if from_ms >= to_ms {
            bail!("--from must be earlier than --to");
        }
        Ok(Self {
            from: format::iso8601_utc(from_ms),
            to: format::iso8601_utc(to_ms),
            provider,
        })
    }

    pub fn query(&self) -> Vec<(String, String)> {
        let mut query = vec![
            ("from".to_string(), self.from.clone()),
            ("to".to_string(), self.to.clone()),
        ];
        if let Some(provider) = self.provider {
            let name = match provider {
                InsightProvider::Spark => "spark",
                InsightProvider::Duckdb => "duckdb",
            };
            query.push(("provider".to_string(), name.to_string()));
        }
        query
    }
}

fn instant(text: &str, flag: &str) -> Result<i64> {
    format::epoch_ms(&Value::String(text.trim().to_string())).ok_or_else(|| {
        anyhow::anyhow!("{flag} takes a UTC date or time like 2026-11-01 or 2026-11-01T08:00")
    })
}

/// `gz jobs insights <job>`: read the job's insight, or generate it first.
pub async fn job(
    rt: &Runtime,
    job: i64,
    period: &Period,
    generate: bool,
    wait: Duration,
) -> Result<()> {
    let read_path = format!("/etl/consumption-metrics/jobs/{job}/insights");
    let query = period.query();
    if !generate {
        let answer = rt
            .http
            .request_json(SVC, Method::GET, &read_path, &query, None)
            .await?;
        return show_job(rt, job, &answer);
    }
    let generate_path = format!("/etl/observability/jobs/{job}/insights");
    let started = rt
        .http
        .request_json(SVC, Method::POST, &generate_path, &query, None)
        .await?;
    if started["status"] != json!("pending") {
        return show_generated(rt, &started);
    }
    let hash = started["inputHash"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    note(rt, "Job analysis started; waiting for the report…");
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        let answer = rt
            .http
            .request_json(SVC, Method::GET, &read_path, &query, None)
            .await?;
        if job_report_ready(&answer, &hash) {
            return show_job(rt, job, &answer);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "the job analysis is still running after {}s; read it later with `gz jobs insights {job} --from {} --to {}`",
                wait.as_secs(),
                period.from,
                period.to
            );
        }
    }
}

/// Whether the job's stored report is the one a generate asked for.
pub fn job_report_ready(answer: &Value, hash: &str) -> bool {
    !hash.is_empty()
        && answer["inputHash"] == json!(hash)
        && answer["insight"]["inputHash"] == json!(hash)
        && answer["stale"] != json!(true)
}

/// `gz jobs run-insight <execution>`: read the run's insight, or generate
/// it first.
pub async fn run(rt: &Runtime, execution: &str, generate: bool, wait: Duration) -> Result<()> {
    let detail_path = format!("/etl/consumption-metrics/{}", seg(execution));
    if !generate {
        let detail = rt
            .http
            .request_json(SVC, Method::GET, &detail_path, &[], None)
            .await?;
        return show_run(rt, execution, &detail);
    }
    let path = format!("/etl/observability/executions/{}/insights", seg(execution));
    let started = rt
        .http
        .request_json(SVC, Method::POST, &path, &[], None)
        .await?;
    if started["status"] != json!("pending") {
        return show_generated(rt, &started);
    }
    let hash = started["inputHash"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    note(rt, "Insight generation started; waiting for it…");
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        let detail = rt
            .http
            .request_json(SVC, Method::GET, &detail_path, &[], None)
            .await?;
        if run_insight_ready(&detail["insight"], &hash) {
            return show_run(rt, execution, &detail);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "the insight is still being generated after {}s; read it later with `gz jobs run-insight {execution}`",
                wait.as_secs()
            );
        }
    }
}

/// Whether a run's stored insight is current (and, when the stored one
/// names its input, the one asked for).
pub fn run_insight_ready(insight: &Value, hash: &str) -> bool {
    let written = insight.is_object() && !content_of(insight)["summary"].is_null();
    let same_input = match insight["inputHash"].as_str() {
        Some(stored) => stored == hash,
        None => true,
    };
    written && same_input && insight["stale"] != json!(true)
}

fn note(rt: &Runtime, text: &str) {
    if !rt.quiet && rt.format == OutputFormat::Table {
        output::info(text);
    }
}

/// The `{summary, findings, warnings}` of any of the insight shapes.
pub fn content_of(insight: &Value) -> &Value {
    if insight["content"].is_object() {
        &insight["content"]
    } else {
        insight
    }
}

fn show_job(rt: &Runtime, job: i64, answer: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(answer, rt.format, None);
    }
    let period = &answer["period"];
    output::info(&format!(
        "Job {job} · {} to {}{}",
        output::scalar_text(&period["from"]),
        output::scalar_text(&period["to"]),
        answer["provider"]
            .as_str()
            .map(|p| format!(" · {p}"))
            .unwrap_or_default()
    ));
    let insight = &answer["insight"];
    if !insight.is_object() {
        output::info(&format!(
            "No analysis for this period yet. Generate one: gz jobs insights {job} --generate"
        ));
        return Ok(());
    }
    print_insight(insight);
    if answer["stale"] == json!(true) {
        output::warn(&format!(
            "Runs changed since this analysis; generate a new one with gz jobs insights {job} --generate"
        ));
    }
    Ok(())
}

fn show_run(rt: &Runtime, execution: &str, detail: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(
            &json!({"executionId": execution, "insight": detail["insight"]}),
            rt.format,
            None,
        );
    }
    let insight = &detail["insight"];
    if !insight.is_object() {
        output::info(&format!(
            "Run {execution} has no insight yet. Generate one: gz jobs run-insight {execution} --generate"
        ));
        return Ok(());
    }
    if let Some(model) = insight["model"]["name"].as_str() {
        output::info(&format!(
            "By {model} · {}",
            output::scalar_text(&insight["generatedAt"])
        ));
    }
    print_insight(insight);
    if insight["stale"] == json!(true) {
        output::warn(&format!(
            "The run's telemetry changed since; generate a new one with gz jobs run-insight {execution} --generate"
        ));
    }
    Ok(())
}

fn show_generated(rt: &Runtime, answer: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(answer, rt.format, None);
    }
    let reused = if answer["cached"] == json!(true) {
        " (unchanged input; the saved one)"
    } else {
        ""
    };
    output::success(&format!("Insight ready{reused}"));
    print_insight(&answer["insight"]);
    Ok(())
}

/// The summary, then findings and warnings as tables.
pub fn print_insight(insight: &Value) {
    let content = content_of(insight);
    if let Some(summary) = content["summary"].as_str() {
        println!("{summary}\n");
    }
    let findings = finding_rows(content);
    if !findings.is_empty() {
        let _ = output::print_with_columns(
            &Value::Array(findings),
            OutputFormat::Table,
            None,
            &["severity", "kind", "title", "recommendation", "confidence"],
        );
    }
    for warning in content["warnings"].as_array().into_iter().flatten() {
        output::warn(&output::scalar_text(&warning["message"]));
    }
}

/// Findings, most severe first.
pub fn finding_rows(content: &Value) -> Vec<Value> {
    let rank = |severity: &str| match severity {
        "high" => 0,
        "medium" => 1,
        "low" => 2,
        _ => 3,
    };
    let mut findings: Vec<Value> = content["findings"].as_array().cloned().unwrap_or_default();
    findings.sort_by_key(|f| rank(f["severity"].as_str().unwrap_or_default()));
    findings
        .into_iter()
        .map(|f| {
            json!({"severity": f["severity"], "kind": f["kind"], "title": f["title"],
                   "message": f["message"], "recommendation": f["recommendation"],
                   "confidence": f["confidence"]})
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_762_603_234_567; // 2025-11-08T12:00:34.567Z

    #[test]
    fn the_default_period_is_pinned_to_this_minute() {
        let period = Period::resolve(None, None, Some(InsightProvider::Duckdb), NOW).unwrap();
        assert_eq!(period.to, "2025-11-08T12:00:00Z");
        assert_eq!(period.from, "2025-10-09T12:00:00Z");
        assert_eq!(period.query()[2], ("provider".into(), "duckdb".into()));
        assert!(Period::resolve(Some("2025-11-09"), Some("2025-11-01"), None, NOW).is_err());
    }

    #[test]
    fn a_job_report_is_ready_when_it_is_the_one_asked_for() {
        let answer = json!({"inputHash": "h1", "stale": false, "insight": {"inputHash": "h1"}});
        assert!(job_report_ready(&answer, "h1"));
        assert!(!job_report_ready(&answer, "h2"));
        assert!(!job_report_ready(
            &json!({"inputHash": "h1", "insight": null}),
            "h1"
        ));
    }

    #[test]
    fn a_run_insight_is_ready_once_written_and_current() {
        let written = json!({"stale": false, "content": {"summary": "CPU bound"}});
        assert!(run_insight_ready(&written, "h"));
        assert!(!run_insight_ready(
            &json!({"stale": true, "content": {"summary": "x"}}),
            "h"
        ));
        assert!(!run_insight_ready(&Value::Null, "h"));
        let other = json!({"inputHash": "old", "content": {"summary": "x"}});
        assert!(!run_insight_ready(&other, "new"));
    }

    #[test]
    fn findings_come_most_severe_first() {
        let content = json!({"findings": [
            {"severity": "low", "title": "a"}, {"severity": "high", "title": "b"}]});
        let rows = finding_rows(&content);
        assert_eq!(rows[0]["title"], "b");
    }
}
