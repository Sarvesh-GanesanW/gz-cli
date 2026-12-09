//! Calls to the Flow Builder backend, the `flowprovider` service
//! (gz-flow-provider `api.py` under `/v1`, `feeds/api.py` under
//! `/v1/file-feeds`), as the web app's client makes them
//! (ground-zero src/pages/Utils/flowUtils.js).
//!
//! The provider answers a refusal as `{"error", "message", "details"?}`;
//! [`call`] turns each into an error that keeps the provider's message, lists
//! the details it carries (a draft's problems, who could not be reminded) and
//! says which gz command to run next.

use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::Value;

use crate::cmd::{seg, Runtime};
use crate::http::CodedRefusal;
use crate::output::{self, OutputFormat};

/// gz's key for the service; its base URL ends in `/v1` (`config::base_for`).
pub const SVC: &str = "flowprovider";

/// Statuses the provider answers with a coded body worth explaining.
const CODED_STATUSES: &[u16] = &[400, 403, 404, 409, 413, 422, 429, 502, 503];

pub fn flow_path(flow: i64, rest: &str) -> String {
    format!("/flows/{flow}{rest}")
}

pub fn run_path(flow: i64, run: &str, rest: &str) -> String {
    flow_path(flow, &format!("/runs/{}{rest}", seg(run)))
}

pub fn feed_path(feed: i64, rest: &str) -> String {
    format!("/file-feeds/{feed}{rest}")
}

/// GET `path` with `query`.
pub async fn get(rt: &Runtime, path: &str, query: &[(String, String)]) -> Result<Value> {
    call(rt, Method::GET, path, query, None).await
}

/// A request with an optional JSON body and no query.
pub async fn send(rt: &Runtime, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
    call(rt, method, path, &[], body).await
}

/// Any provider call; a coded refusal becomes an error that says what to do.
pub async fn call(
    rt: &Runtime,
    method: Method,
    path: &str,
    query: &[(String, String)],
    body: Option<Value>,
) -> Result<Value> {
    rt.http
        .request_json_coded(SVC, method, path, query, body, CODED_STATUSES)
        .await?
        .map_err(|refusal| refusal_error(&refusal, path))
}

/// The error for a refusal: the provider's message, its details one per
/// line, and the next command when gz knows one.
pub fn refusal_error(refusal: &CodedRefusal, path: &str) -> anyhow::Error {
    let mut text = refusal.message.clone();
    for line in detail_lines(refusal) {
        text.push_str("\n  · ");
        text.push_str(&line);
    }
    if let Some(next) = next_step(&refusal.code, flow_id_in(path)) {
        text.push_str("\nnext: ");
        text.push_str(&next);
    }
    anyhow::anyhow!(text)
}

/// The flow id in a `/flows/{id}...` path.
fn flow_id_in(path: &str) -> Option<i64> {
    path.strip_prefix("/flows/")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

fn detail_lines(refusal: &CodedRefusal) -> Vec<String> {
    match &refusal.details {
        Value::Array(items) => items.iter().map(detail_line).collect(),
        Value::Object(map) => {
            if let Some(reasons) = map.get("notReminded").and_then(Value::as_array) {
                return reasons.iter().map(detail_line).collect();
            }
            if let Some(next) = map.get("nextReminderAt").and_then(Value::as_str) {
                return vec![format!("the next reminder can go at {next}")];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// One detail: a problem (`{path, message, step?}`) or a reason
/// (`{approver, reason}`), else its JSON.
fn detail_line(detail: &Value) -> String {
    if let Some(message) = detail["message"].as_str() {
        return problem_line(detail, message);
    }
    if let (Some(who), Some(reason)) = (detail["approver"].as_str(), detail["reason"].as_str()) {
        return format!("{who}: {reason}");
    }
    detail.to_string()
}

fn problem_line(problem: &Value, message: &str) -> String {
    let path = problem["path"].as_str().unwrap_or_default();
    if problem["step"].is_string() || path.is_empty() {
        message.to_string()
    } else {
        format!("{message} ({path})")
    }
}

/// A draft's `problems` (`[{path, message, step?}]`), one line each.
pub fn problem_lines(problems: &Value) -> Vec<String> {
    problems
        .as_array()
        .into_iter()
        .flatten()
        .map(|problem| problem_line(problem, problem["message"].as_str().unwrap_or("invalid")))
        .collect()
}

/// The gz command that gets past a refusal, by the provider's code.
fn next_step(code: &str, flow: Option<i64>) -> Option<String> {
    let flow = flow.map_or_else(|| "<flow>".to_string(), |id| id.to_string());
    let text = match code {
        "DraftChanged" => format!(
            "pull the draft again (gz flows draft pull {flow}), make your change there and push it; \
             or push --force to save over the other change"
        ),
        "FlowInvalid" => format!(
            "fix these in the draft (gz flows draft edit {flow}) and publish again"
        ),
        "ConnectionRequired" => format!(
            "set runAs: {{connection: <Groundzero Flows connection>}} in the draft \
             (gz flows draft edit {flow}), publish it (gz flows versions publish {flow}) and try again"
        ),
        "NotPublished" => format!("publish the draft first: gz flows versions publish {flow}"),
        "NoRealRun" => format!(
            "run the flow for real once (gz flows run {flow}), or test with --input-from given"
        ),
        "TestOptionsNeedDraft" => "add --test: these options are for tests of the draft".to_string(),
        "RunNotFinished" => format!("wait for it to end: gz flows runs show {flow} <run> --watch"),
        "SenderMissing" => format!(
            "set the approval step's `from` to a verified sender (gz flows mail-senders {flow}), \
             publish, and remind the approvers of its next runs"
        ),
        "LoaderJobNotDeleted" => {
            "delete the feed and keep its job with --keep-loader-job".to_string()
        }
        _ => return None,
    };
    Some(text)
}

/// Reports a finished change: a line in the table view, the answer as data
/// in `-o json`/`yaml`.
pub fn done(rt: &Runtime, message: &str, answer: Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&answer, rt.format, rt.limit);
    }
    output::success(message);
    Ok(())
}

/// One page's size: the global `--limit`, else `default`; the provider
/// refuses more than `max` (422), so gz says so first.
pub fn page_size(rt: &Runtime, default: usize, max: usize) -> Result<usize> {
    let size = rt.limit.unwrap_or(default);
    if !(1..=max).contains(&size) {
        bail!("--limit must be from 1 to {max} here; page on with the hint under the list");
    }
    Ok(size)
}

/// One record's fields in this order, one `name  value` line each; empty
/// ones are left out. Only for the table view: other formats print the
/// provider's whole answer instead.
pub fn record(fields: &[(&str, &Value)]) {
    let width = fields.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    for (name, value) in fields {
        let text = match value {
            Value::Null => continue,
            Value::String(text) if text.is_empty() => continue,
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        println!("  {name:<width$}  {text}");
    }
}

/// Rows gz built itself, as a table with `columns` in this order.
pub fn table(rt: &Runtime, rows: Vec<Value>, columns: &[&str]) -> Result<()> {
    output::print_with_columns(&Value::Array(rows), rt.format, rt.limit, columns)
}

/// Dollars as the web app shows them: cents above a dollar, else four places.
pub fn money(value: &Value) -> Option<String> {
    let amount = value.as_f64()?;
    Some(if amount >= 1.0 || amount == 0.0 {
        format!("${amount:.2}")
    } else {
        format!("${amount:.4}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal(code: &str, details: Value) -> CodedRefusal {
        CodedRefusal {
            status: 409,
            code: code.to_string(),
            message: "the provider's reason".to_string(),
            details,
        }
    }

    #[test]
    fn a_stale_draft_says_to_pull_again() {
        let text =
            refusal_error(&refusal("DraftChanged", Value::Null), "/flows/12/draft").to_string();
        assert!(text.starts_with("the provider's reason"), "{text}");
        assert!(text.contains("gz flows draft pull 12"), "{text}");
    }

    #[test]
    fn an_invalid_flow_lists_every_problem() {
        let problems = json!([
            {"path": "steps[0].config", "message": "Step “R”: maxRounds must be 1 to 20", "step": "r"},
            {"path": "wires[1]", "message": "No such step"},
        ]);
        let text =
            refusal_error(&refusal("FlowInvalid", problems), "/flows/3/versions").to_string();
        assert!(
            text.contains("· Step “R”: maxRounds must be 1 to 20\n"),
            "{text}"
        );
        assert!(text.contains("· No such step (wires[1])"), "{text}");
        assert!(text.contains("gz flows draft edit 3"), "{text}");
    }

    #[test]
    fn reminder_refusals_name_who_and_when() {
        let nobody =
            json!({"notReminded": [{"approver": "group:Finance", "reason": "no members"}]});
        let text = refusal_error(
            &refusal("NobodyToRemind", nobody),
            "/flows/1/runs/r/waits/2/remind",
        )
        .to_string();
        assert!(text.contains("· group:Finance: no members"), "{text}");
        let recent = json!({"remindedAt": "a", "nextReminderAt": "2026-12-09T10:15:00Z"});
        let text = refusal_error(&refusal("RemindedRecently", recent), "/flows/1").to_string();
        assert!(
            text.contains("next reminder can go at 2026-12-09T10:15:00Z"),
            "{text}"
        );
    }

    #[test]
    fn unknown_codes_keep_the_message_alone() {
        let text = refusal_error(&refusal("Whatever", Value::Null), "/file-feeds/2").to_string();
        assert_eq!(text, "the provider's reason");
    }

    #[test]
    fn money_shows_cents_or_four_places() {
        assert_eq!(money(&json!(12.5)).unwrap(), "$12.50");
        assert_eq!(money(&json!(0.0021)).unwrap(), "$0.0021");
        assert_eq!(money(&json!(0.0)).unwrap(), "$0.00");
        assert!(money(&Value::Null).is_none());
    }
}
