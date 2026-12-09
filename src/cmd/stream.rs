//! Chat and agent run streams. Both services send `llm_chunk` events
//! carrying answer text, tool events while they work, a terminal status,
//! and `[DONE]`. Long runs ask the client to reconnect, which resumes after
//! the last event id.
//!
//! [`RunEvent::parse`] gives every consumer one typed view of an event;
//! [`read_run`] handles the transport; [`follow`] prints a run for the CLI.

use anyhow::Result;
use owo_colors::OwoColorize;
use reqwest::Method;
use serde_json::Value;
use std::io::Write;
use std::time::Duration;

use crate::cmd::{new_uuid, Runtime};
use crate::http::ApiClient;
use crate::output::OutputFormat;
use crate::sse::{self, Event, Flow};
use crate::subagents::{self, SubagentEvent, SubagentRequest, SubagentUsage};

const TERMINAL: &[&str] = &[
    "completed",
    "error",
    "failed",
    "cancelled",
    "interrupted",
    "timed_out",
];

/// Token counts a run reports for one answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenCounts {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl TokenCounts {
    /// Everything the model read: fresh input plus cached prompt tokens.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    pub fn add(&mut self, other: &TokenCounts) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
}

/// The counts in an `llm_metrics` event's `metrics` (gz-chat-eks
/// agent/agent_factory.py `_metricsEvent`); `None` when the provider
/// reported none.
fn step_tokens(metrics: &Value) -> Option<TokenCounts> {
    if metrics["usage_available"].as_bool() == Some(false) {
        return None;
    }
    let count = |key: &str| metrics[key].as_u64();
    let fields = [
        count("input_tokens"),
        count("output_tokens"),
        count("cache_read_input_tokens"),
        count("cache_write_input_tokens"),
    ];
    fields.iter().any(Option::is_some).then(|| TokenCounts {
        input: fields[0].unwrap_or(0),
        output: fields[1].unwrap_or(0),
        cache_read: fields[2].unwrap_or(0),
        cache_write: fields[3].unwrap_or(0),
    })
}

/// The `response_metrics` event a chat run emits once an answer is done
/// (gz-chat-eks agent/generate.py, forwarded by run_execution.py).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    /// `None` when the provider didn't report tokens
    /// (`tokenUsageStatus: "unavailable"`).
    pub tokens: Option<TokenCounts>,
    /// Finalized spend in USD, when the site has a budget.
    pub cost_usd: Option<f64>,
    pub latency_ms: Option<u64>,
    /// Server-measured generation speed (gz-chat-eks utils/generation_speed.py).
    pub time_to_first_token_ms: Option<u64>,
    pub output_tokens_per_second: Option<f64>,
    pub reasoning_tokens: Option<u64>,
    /// The run's subagents' shares of the totals above.
    pub subagents: Vec<(String, SubagentUsage)>,
}

impl Usage {
    pub fn from_event(data: &Value) -> Self {
        let count = |key: &str| data[key].as_u64();
        let reported = data["tokenUsageStatus"].as_str() != Some("unavailable");
        let fields = [
            count("inputTokens"),
            count("outputTokens"),
            count("cacheReadInputTokens"),
            count("cacheWriteInputTokens"),
        ];
        let tokens = (reported && fields.iter().any(Option::is_some)).then(|| TokenCounts {
            input: fields[0].unwrap_or(0),
            output: fields[1].unwrap_or(0),
            cache_read: fields[2].unwrap_or(0),
            cache_write: fields[3].unwrap_or(0),
        });
        // The server sends money as a decimal string ("0.0123").
        let cost_usd = match &data["costUsd"] {
            Value::String(text) => text.parse().ok(),
            Value::Number(n) => n.as_f64(),
            _ => None,
        };
        Self {
            tokens,
            cost_usd,
            latency_ms: count("latencyMs"),
            time_to_first_token_ms: count("timeToFirstTokenMs"),
            output_tokens_per_second: data["outputTokensPerSecond"].as_f64(),
            reasoning_tokens: count("reasoningTokens"),
            subagents: subagents::usage_by_subagent(data),
        }
    }
}

/// The `context_usage` event a chat run emits as it ends (gz-chat-eks
/// agent/context_usage.py): how full the model's context window was, where
/// the run auto-compacts (summarizes older messages), and how much history
/// it replayed.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsage {
    /// Tokens the conversation held after the run's last model call;
    /// `None` when the provider reported no usage.
    pub tokens: Option<u64>,
    pub window: u64,
    /// Conversation size, in tokens, at which the run summarizes older
    /// messages: the run's `autoCompactTokens` or the server default.
    pub auto_compact_at: u64,
    pub history: Option<HistoryReplay>,
}

/// How much of the conversation's history the run sent the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryReplay {
    /// Earlier messages resent in full.
    pub replayed: u64,
    /// Older messages only sent as a summary.
    pub summarized: u64,
    /// Most earlier messages ever resent in full.
    pub limit: u64,
}

impl ContextUsage {
    /// `None` when the event lacks the window or threshold, so nothing
    /// half-known is shown. Servers before `autoCompactTokens` report the
    /// threshold only as a share of the window.
    pub fn from_event(data: &Value) -> Option<Self> {
        let window = data["contextWindowTokens"].as_u64().filter(|w| *w > 0)?;
        let auto_compact_at = match data["autoCompactTokens"].as_u64() {
            Some(tokens) => tokens,
            None => (data["summarizeAtUtilization"].as_f64()? * window as f64).round() as u64,
        };
        let count = |key: &str| data[key].as_u64();
        let history = match (
            count("replayedMessages"),
            count("summarizedMessages"),
            count("replayMessageLimit"),
        ) {
            (Some(replayed), Some(summarized), Some(limit)) => Some(HistoryReplay {
                replayed,
                summarized,
                limit,
            }),
            _ => None,
        };
        Some(Self {
            tokens: count("contextTokens"),
            window,
            auto_compact_at,
            history,
        })
    }

    /// How full the window is (0 to 1, more on overflow), when known.
    pub fn used(&self) -> Option<f64> {
        self.tokens.map(|t| t as f64 / self.window as f64)
    }

    /// Tokens left before the run auto-compacts, when known.
    pub fn left_before_compact(&self) -> Option<u64> {
        self.tokens
            .map(|tokens| self.auto_compact_at.saturating_sub(tokens))
    }
}

/// A `tool_use` event (gz-chat-eks agent/agent_factory.py `_handleToolUse`):
/// which tool the server started and its input, secrets already redacted.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerToolUse {
    pub name: String,
    pub id: Option<String>,
    /// The call's input: an object, or (while the model was still writing
    /// it) a partial JSON string.
    pub input: Value,
}

impl ServerToolUse {
    fn from_event(data: &Value) -> Self {
        let text = |keys: &[&str]| {
            keys.iter()
                .find_map(|k| data[*k].as_str())
                .map(str::to_string)
        };
        Self {
            name: text(&["tool_name", "toolName", "name"]).unwrap_or_else(|| "tool".to_string()),
            id: text(&["tool_use_id", "toolUseId"]),
            input: data["input"].clone(),
        }
    }
}

/// A `tool_result` event (gz-chat-eks agent/agent_factory.py
/// `_toolResultEvent`): the redacted result of a call by its tool use id.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerToolResult {
    pub id: String,
    /// `success` or `error` when the tool reported one.
    pub status: Option<String>,
    pub content: Value,
}

impl ServerToolResult {
    fn from_event(data: &Value) -> Option<Self> {
        let id = data["tool_use_id"]
            .as_str()
            .or(data["toolUseId"].as_str())?
            .to_string();
        Some(Self {
            id,
            status: data["status"].as_str().map(str::to_string),
            content: data["content"].clone(),
        })
    }
}

/// A `redirect` event (gz-chat-eks agent/agent_factory.py, forwarded by
/// agent/generate.py): a link to something the run created (a dataset,
/// job, notebook, dashboard, …) or to a file it generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    /// `entity_type` in words, e.g. `dashboard` or `generated file`.
    pub kind: String,
    /// `entity_name`, else `entity_id`, when the server sent either.
    pub name: Option<String>,
    /// An absolute URL, or a web-app path when the server could not tell
    /// its own web address.
    pub url: String,
}

impl Redirect {
    fn from_event(data: &Value) -> Option<Self> {
        let url = data["url"]
            .as_str()
            .map(str::trim)
            .filter(|u| !u.is_empty())?;
        let name = match (&data["entity_name"], &data["entity_id"]) {
            (Value::String(name), _) if !name.is_empty() => Some(name.clone()),
            (_, Value::String(id)) if !id.is_empty() => Some(id.clone()),
            (_, Value::Number(id)) => Some(id.to_string()),
            _ => None,
        };
        Some(Self {
            kind: data["entity_type"]
                .as_str()
                .unwrap_or("page")
                .replace('_', " "),
            name,
            url: url.to_string(),
        })
    }

    /// The link to open: a web-app path is joined to `web_origin` (the
    /// site's web address, [`crate::config::Resolved::web_url`]) when known.
    pub fn link(&self, web_origin: Option<&str>) -> String {
        match web_origin {
            Some(origin) if self.url.starts_with('/') && !self.url.starts_with("//") => {
                format!("{}{}", origin.trim_end_matches('/'), self.url)
            }
            _ => self.url.clone(),
        }
    }

    /// One line for the user: `↗ dashboard Sales: https://…`.
    pub fn line(&self, web_origin: Option<&str>) -> String {
        let what = match &self.name {
            Some(name) => format!("{} {name}", self.kind),
            None => self.kind.clone(),
        };
        format!("↗ {what}: {}", self.link(web_origin))
    }
}

/// Why the server stopped writing an answer before it was finished, from
/// a `generation_limit` event (gz-chat-eks agent/agent_factory.py: the step
/// limit, the total time limit, or a model that stopped responding).
fn generation_limit(data: &Value) -> String {
    match data["detail"].as_str().filter(|detail| !detail.is_empty()) {
        Some(detail) => detail.to_string(),
        None => format!(
            "Response generation stopped: {}.",
            data["reason"]
                .as_str()
                .unwrap_or("a server limit was reached")
        ),
    }
}

/// What to tell the user when the server cut an answer short.
pub fn cut_short_message(why: &str) -> String {
    format!("the answer is incomplete. {why}")
}

/// One run event, decoded.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// A piece of the answer.
    Text(String),
    /// A tool the server runs itself started.
    ServerTool(ServerToolUse),
    /// A tool the server ran finished.
    ServerToolResult(ServerToolResult),
    /// A piece of the model's reasoning summary, for display only.
    Reasoning(String),
    ToolError(String),
    Warning(String),
    /// The run asks the user to approve or deny a server-side action.
    Approval(Value),
    /// A governed action ran without asking, or a user's answer to an
    /// approval was applied.
    ApprovalDecision(ApprovalDecision),
    /// The run asks the client to execute one of its declared tools.
    ClientToolRequest(Value),
    Error(String),
    /// The run reached `status` (`completed`, `interrupted`, …).
    Status(String),
    /// Token and cost figures for the answer just finished.
    Usage(Usage),
    /// Tokens one step of the turn used (`llm_metrics`, sent as each run
    /// leg's model work ends, before any client-tool pause); no cost.
    StepUsage(TokenCounts),
    /// How full the model's context window was when the run ended.
    Context(ContextUsage),
    /// A subagent (or workflow node) started, worked, or finished.
    Subagent(SubagentEvent),
    /// The chat asks gz to run a subagent in the background.
    SubagentRequested(SubagentRequest),
    /// The model's task list changed (`todo_write`).
    Todos(Vec<crate::assistant::todos::Todo>),
    /// The model read a note the user sent while it worked (its steer id
    /// and text).
    SteerApplied(crate::assistant::steering::SentNote),
    /// The run ended before reading these notes; they go out as messages.
    SteerUnapplied(Vec<String>),
    /// The server cut the answer short (the text says why). The run still
    /// ends `completed`, so callers must not report it as finished.
    GenerationLimit(String),
    /// A link to something the run created or to a file it generated.
    Redirect(Redirect),
    Cancelled,
    Reconnect,
    Done,
    Other,
    /// Not from the server: the stream dropped and gz is reconnecting
    /// (the text says why and when, for the user).
    Reconnecting(String),
}

impl RunEvent {
    pub fn parse(event: &Event) -> Self {
        if event.is_done() {
            return Self::Done;
        }
        let data = event.json().unwrap_or(Value::Null);
        let kind = event_type(event, &data);
        if let Some(subagent) = SubagentEvent::parse(&kind, &data) {
            return Self::Subagent(subagent);
        }
        match kind.as_str() {
            "llm_chunk" => Self::Text(data["text"].as_str().unwrap_or_default().to_string()),
            "tool_use" | "tool" => Self::ServerTool(ServerToolUse::from_event(&data)),
            "tool_result" => {
                ServerToolResult::from_event(&data).map_or(Self::Other, Self::ServerToolResult)
            }
            "reasoning_delta" => {
                Self::Reasoning(data["text"].as_str().unwrap_or_default().to_string())
            }
            "tool_error" => Self::ToolError(message(&data)),
            "warning" | "system_warning" => {
                Self::Warning(super::model_access::notice(&data).unwrap_or_else(|| message(&data)))
            }
            "interrupt" => Self::Approval(data),
            "approval_decision" => Self::ApprovalDecision(ApprovalDecision::from_event(&data)),
            "client_tool_request" => Self::ClientToolRequest(data),
            "error" | "failed" => Self::Error(message(&data)),
            "cancelled" | "stopped" => Self::Cancelled,
            // Agent runs end with `{"type":"interrupted"}`, not `run_status`.
            "interrupted" => Self::Status("interrupted".to_string()),
            "subagent_requested" => {
                SubagentRequest::parse(&data).map_or(Self::Other, Self::SubagentRequested)
            }
            // A subagent's own list (it carries subagentId) isn't the main one.
            "todo_update" if data["subagentId"].is_null() => {
                Self::Todos(crate::assistant::todos::parse(&data))
            }
            "steer_applied" => Self::SteerApplied(crate::assistant::steering::SentNote {
                steer_id: data["steerId"].as_str().unwrap_or_default().to_string(),
                text: data["message"].as_str().unwrap_or_default().to_string(),
            }),
            "steer_unapplied" => Self::SteerUnapplied(
                data["steers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|note| note["message"].as_str().map(str::to_string))
                    .collect(),
            ),
            "reconnect" => Self::Reconnect,
            "generation_limit" => Self::GenerationLimit(generation_limit(&data)),
            "redirect" => Redirect::from_event(&data).map_or(Self::Other, Self::Redirect),
            "response_metrics" => Self::Usage(Usage::from_event(&data)),
            "llm_metrics" => step_tokens(&data["metrics"]).map_or(Self::Other, Self::StepUsage),
            "context_usage" => ContextUsage::from_event(&data).map_or(Self::Other, Self::Context),
            "run_status" | "run_terminal" | "completed" | "end" => match data["status"].as_str() {
                Some(status) => match failure_reason(status, data["error"].as_str()) {
                    Some(reason) => Self::Error(reason),
                    None => Self::Status(status.to_string()),
                },
                None => Self::Other,
            },
            _ => Self::Other,
        }
    }

    /// Whether no more events follow this one.
    fn ends_the_run(&self) -> bool {
        match self {
            Self::Status(status) => Self::is_terminal_status(status),
            Self::Error(_) | Self::Cancelled => true,
            _ => false,
        }
    }

    /// True for statuses after which no more events will come.
    pub fn is_terminal_status(status: &str) -> bool {
        TERMINAL.contains(&status)
    }
}

/// Streams `events_path` until the run finishes or `on_event` stops it.
/// It reconnects, resuming after the last event id (`?after=`), when the
/// server asks and when the connection drops, closes early or goes silent
/// past [`STALL`]; each reconnect after a drop is announced to `on_event` as
/// [`RunEvent::Reconnecting`] and waits a little longer, up to
/// [`MAX_RECONNECTS`] in a row. `last_id` is updated in place so a later
/// call (after a resume) continues where this one stopped.
pub async fn read_run(
    http: &ApiClient,
    service: &str,
    events_path: &str,
    last_id: &mut Option<String>,
    mut on_event: impl FnMut(&Event, RunEvent) -> Result<Flow>,
) -> Result<()> {
    let mut drops = 0u32;
    let mut first = true;
    loop {
        let query: Vec<(String, String)> = last_id
            .iter()
            .map(|id| ("after".to_string(), id.clone()))
            .collect();
        let opened = http
            .stream(service, Method::GET, events_path, &query, None)
            .await;
        let broken = match opened {
            Ok(response) => {
                let (before, connected) = (last_id.clone(), std::time::Instant::now());
                let read = read_connection(response, last_id, &mut on_event).await?;
                // New events, or a connection that held a while, end the
                // run of drops.
                if *last_id != before || connected.elapsed() >= STALL {
                    drops = 0;
                }
                match read {
                    Connection::Finished => return Ok(()),
                    Connection::ServerAskedToReconnect => {
                        first = false;
                        continue;
                    }
                    Connection::Broken(why) => why,
                }
            }
            // The first connection's failure is the caller's; the HTTP layer
            // already retried it.
            Err(err) if first => return Err(err),
            Err(err) => format!("{err:#}"),
        };
        first = false;
        drops += 1;
        if drops > MAX_RECONNECTS {
            anyhow::bail!(
                "lost the connection to the run's event stream ({broken}) and could not \
                 reconnect after {MAX_RECONNECTS} tries; the run may still be going on the \
                 server. Check your network and try again."
            );
        }
        let wait = reconnect_wait(drops);
        let note = format!(
            "connection lost ({broken}); reconnecting in {}s (try {drops} of {MAX_RECONNECTS})…",
            wait.as_secs_f32()
        );
        on_event(&Event::default(), RunEvent::Reconnecting(note))?;
        tokio::time::sleep(wait).await;
    }
}

/// How one connection to a run's event stream ended.
enum Connection {
    /// The run ended or the consumer stopped reading.
    Finished,
    ServerAskedToReconnect,
    /// It dropped, closed early or went silent, for this reason.
    Broken(String),
}

/// Reads one connection's events into `on_event`; errors are the
/// consumer's own.
async fn read_connection(
    response: reqwest::Response,
    last_id: &mut Option<String>,
    on_event: &mut impl FnMut(&Event, RunEvent) -> Result<Flow>,
) -> Result<Connection> {
    let mut asked_to_reconnect = false;
    let mut ended = false;
    let read = sse::read_watched(
        response,
        last_id,
        Some(STALL),
        |event| match RunEvent::parse(event) {
            RunEvent::Reconnect => {
                asked_to_reconnect = true;
                Ok(Flow::Stop)
            }
            RunEvent::Done => {
                ended = true;
                Ok(Flow::Stop)
            }
            parsed => {
                ended |= parsed.ends_the_run();
                on_event(event, parsed)
            }
        },
    )
    .await;
    Ok(match read {
        Ok(_) if asked_to_reconnect => Connection::ServerAskedToReconnect,
        Ok(sse::Ended::Stopped) => Connection::Finished,
        Ok(sse::Ended::Closed) if ended => Connection::Finished,
        Ok(sse::Ended::Closed) => {
            Connection::Broken("the stream closed before the run ended".to_string())
        }
        Err(err) => Connection::Broken(err.downcast::<sse::Broken>()?.0),
    })
}

/// A stream that sends nothing for this long is taken as dropped; the
/// chat server sends a heartbeat every 10 s while a run is quiet
/// (gz-chat api/routes/chat/run_routes.py:33,123-125).
pub const STALL: Duration = Duration::from_secs(45);
/// Reconnects in a row without a new event before giving up.
pub const MAX_RECONNECTS: u32 = 6;

/// 0.5 s, 1 s, 2 s, 4 s, then 8 s.
fn reconnect_wait(drops: u32) -> Duration {
    Duration::from_millis(500)
        .saturating_mul(1 << drops.saturating_sub(1).min(4))
        .min(Duration::from_secs(8))
}

/// The parts of a chat approval interrupt a client shows and answers.
/// The server sends snake_case (`interrupt_id`, `action_preview.*`); the
/// camelCase fallbacks keep older payloads working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub interrupt_id: String,
    pub tool: String,
    pub summary: Option<String>,
    pub preview: Option<String>,
    /// The server can never remember this action "always"
    /// (`action_preview.destructive`).
    pub destructive: bool,
    /// Why the Auto level's review would not run this action by itself
    /// (`action_preview.reviewNote`, gz-chat-eks agent/approvals.py).
    pub review_note: Option<String>,
}

impl Approval {
    pub fn from_event(data: &Value) -> Self {
        let action = &data["action_preview"];
        let text = |v: &Value| v.as_str().map(str::to_string);
        let preview = match &action["input_preview"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            other => serde_json::to_string_pretty(other).ok(),
        };
        Self {
            interrupt_id: text(&data["interrupt_id"])
                .or_else(|| text(&data["interruptId"]))
                .or_else(|| text(&data["id"]))
                .unwrap_or_default(),
            tool: text(&action["tool_name"])
                .or_else(|| text(&data["toolName"]))
                .unwrap_or_else(|| "an action".to_string()),
            summary: text(&action["summary"]).or_else(|| text(&data["message"])),
            preview,
            destructive: action["destructive"].as_bool().unwrap_or(false),
            review_note: text(&action["reviewNote"]).filter(|note| !note.trim().is_empty()),
        }
    }
}

/// An `approval_decision` event (gz-chat-eks agent/approvals.py
/// `auto_decision_event`, agent/approval_flow.py `approval_decision_event`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// A governed call ran without asking. `grant` says what let it run: a
    /// standing grant (`conversation`, `always`, `etl`), the Allow level
    /// (`policy`) or the Auto level's review (`review`, with its `reason`).
    Automatic {
        tool: String,
        grant: String,
        reason: Option<String>,
    },
    /// The user's answer to an approval, applied as the run resumed.
    Answered {
        approved: bool,
        decided_by: Option<String>,
        /// `once`, `conversation` or `always`.
        remember: Option<String>,
    },
}

/// Prefix of a standing grant's tool name for an external MCP tool:
/// `mcp:<connection>:<tool>`.
const MCP_GRANT_PREFIX: &str = "mcp:";

impl ApprovalDecision {
    pub fn from_event(data: &Value) -> Self {
        let text = |key: &str| {
            data[key]
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        if data["auto"].as_bool() == Some(true) {
            return Self::Automatic {
                tool: text("toolName").unwrap_or_else(|| "an action".to_string()),
                grant: text("grant").unwrap_or_default(),
                reason: text("reason"),
            };
        }
        Self::Answered {
            approved: data["approved"].as_bool() == Some(true),
            decided_by: text("decidedBy"),
            remember: text("remember"),
        }
    }

    /// One line in the web app's words (ground-zero utils/approvalGrants.js
    /// `autoApprovalRowOf`, components/ApprovalDecision.js):
    /// `✓ Ran without asking: Create filter, allowed by Auto review: routine`.
    pub fn line(&self) -> String {
        match self {
            Self::Automatic {
                tool,
                grant,
                reason,
            } => {
                let mut line = format!("✓ Ran without asking: {}", grant_tool_title(tool));
                if let Some(allowed_by) = grant_label(grant) {
                    line.push_str(&format!(", {allowed_by}"));
                }
                if let (Some(reason), "review") = (reason, grant.as_str()) {
                    line.push_str(&format!(": {reason}"));
                }
                line
            }
            Self::Answered {
                approved,
                decided_by,
                remember,
            } => {
                let mut line = if *approved {
                    "✓ Approved"
                } else {
                    "✗ Denied"
                }
                .to_string();
                if let Some(who) = decided_by {
                    line.push_str(&format!(" by {who}"));
                }
                if let Some(label) = remember
                    .as_deref()
                    .filter(|_| *approved)
                    .and_then(grant_label)
                {
                    line.push_str(&format!(", {label}"));
                }
                line
            }
        }
    }
}

/// What let a call run without asking, in the web app's words
/// (approvalGrants.js `GRANT_LABELS`); `None` for `once` and unknown grants.
fn grant_label(grant: &str) -> Option<&'static str> {
    Some(match grant {
        "conversation" => "allowed for this chat",
        "always" => "allowed always",
        "etl" => "approved for ETL jobs",
        "policy" => "allowed by Allow actions",
        "review" => "allowed by Auto review",
        _ => return None,
    })
}

/// `create_filter` → `Create filter`; `mcp:jira:search_issues` →
/// `search_issues on jira` (approvalGrants.js `grantToolOf`).
fn grant_tool_title(tool: &str) -> String {
    if let Some(rest) = tool.strip_prefix(MCP_GRANT_PREFIX) {
        if let Some((connection, remote)) = rest.split_once(':') {
            return format!("{remote} on {connection}");
        }
    }
    let words = tool.replace(['_', '-'], " ");
    let words = words.trim();
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Statuses that mean the run failed, and a readable reason.
pub fn failure_reason(status: &str, error: Option<&str>) -> Option<String> {
    if !matches!(status, "failed" | "timed_out" | "error") {
        return None;
    }
    Some(match error {
        Some("client_tool_timeout") => {
            "the run waited too long for local tool results (15 min); ask again".to_string()
        }
        Some(detail) if !detail.is_empty() => detail.to_string(),
        _ => format!("the run ended with status {status}"),
    })
}

/// Headers the web app sends with every chat run start/resume: an
/// idempotency key and the refresh token for tools that outlive the ID token.
pub async fn run_headers(http: &ApiClient) -> Vec<(&'static str, String)> {
    let mut headers = vec![("X-Request-ID", new_uuid())];
    if let Some(refresh) = http.refresh_token().await {
        headers.push(("X-Refresh-Token", refresh));
    }
    headers
}

/// How a printed run ended.
#[derive(Debug, Default)]
pub struct Outcome {
    pub status: Option<String>,
    pub error: Option<String>,
    /// Set when the run paused for a human decision.
    pub interrupt: Option<Value>,
    /// The subagent that raised `interrupt`, by name, when one did.
    pub asked_by: Option<String>,
    /// Why the server cut the answer short, when it did.
    pub cut_short: Option<String>,
}

/// Prints a run as it streams (text to stdout, tool notes to stderr; NDJSON
/// in `-o json`).
pub async fn follow(rt: &Runtime, service: &str, events_path: &str) -> Result<Outcome> {
    let mut printer = Printer::new(rt.format).with_web_origin(rt.http.resolved().web_url());
    let mut last_id = None;
    read_run(
        &rt.http,
        service,
        events_path,
        &mut last_id,
        |event, parsed| printer.handle(event, parsed),
    )
    .await?;
    printer.finish();
    Ok(printer.outcome)
}

/// Like [`follow`], for routes whose reply to a POST is itself the event
/// stream (`/chat/analyse-logs`): there is no run id, so nothing to
/// reconnect to. Besides the run events, such a stream ends with
/// `{"type":"completed"}` or `{"type":"stopped"}` when no answer was
/// finished (gz-chat-eks api/routes/log_analysis.py).
pub async fn follow_reply(rt: &Runtime, service: &str, path: &str, body: Value) -> Result<Outcome> {
    let mut printer = Printer::new(rt.format).with_web_origin(rt.http.resolved().web_url());
    let response = rt
        .http
        .stream(service, Method::POST, path, &[], Some(body))
        .await?;
    let mut last_id = None;
    let read = sse::read_watched(response, &mut last_id, Some(STALL), |event| {
        let parsed = match RunEvent::parse(event) {
            RunEvent::Done => return Ok(Flow::Stop),
            RunEvent::Cancelled => RunEvent::Status(STOPPED_REPLY.to_string()),
            RunEvent::Other
                if event_type(event, &event.json().unwrap_or_default()) == "completed" =>
            {
                RunEvent::Status("completed".to_string())
            }
            parsed => parsed,
        };
        printer.handle(event, parsed)
    })
    .await;
    printer.finish();
    match read {
        Ok(_) => Ok(printer.outcome),
        Err(err) => match err.downcast::<sse::Broken>() {
            Ok(broken) => anyhow::bail!("the reply stream broke before it ended: {broken}"),
            Err(err) => Err(err),
        },
    }
}

/// The status [`follow_reply`] records for a reply the server stopped
/// before an answer was finished.
pub const STOPPED_REPLY: &str = "stopped";

fn event_type(event: &Event, data: &Value) -> String {
    data["type"]
        .as_str()
        .or(event.event.as_deref())
        .unwrap_or("message")
        .to_string()
}

pub fn message(data: &Value) -> String {
    ["message", "detail", "error", "text"]
        .iter()
        .find_map(|k| data[k].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| data.to_string())
}

struct Printer {
    format: OutputFormat,
    mid_line: bool,
    outcome: Outcome,
    subagents: subagents::Board,
    /// The site's web address, for links the server sent as paths.
    web_origin: Option<String>,
}

impl Printer {
    fn new(format: OutputFormat) -> Self {
        Self {
            format,
            mid_line: false,
            outcome: Outcome::default(),
            subagents: subagents::Board::default(),
            web_origin: None,
        }
    }

    fn with_web_origin(mut self, web_origin: Option<String>) -> Self {
        self.web_origin = web_origin;
        self
    }

    fn handle(&mut self, event: &Event, parsed: RunEvent) -> Result<Flow> {
        if let RunEvent::Reconnecting(note) = &parsed {
            self.reconnecting(note);
            return Ok(Flow::Continue);
        }
        if self.format != OutputFormat::Table {
            let data = event.json().unwrap_or(Value::Null);
            let mut line = data.clone();
            if line.is_object() && line.get("type").is_none() {
                line["type"] = Value::String(event_type(event, &data));
            }
            println!("{}", serde_json::to_string(&line)?);
        }
        match parsed {
            RunEvent::Text(text) => self.text(&text),
            RunEvent::ServerTool(call) => self.note(&format!("⚙ {}", call.name)),
            RunEvent::ToolError(why) => self.note(&format!("⚠ tool failed: {why}")),
            RunEvent::Warning(why) => self.note(&format!("⚠ {why}")),
            RunEvent::Approval(data) | RunEvent::ClientToolRequest(data) => {
                self.outcome.asked_by =
                    subagents::asked_by(&data).map(|id| self.subagents.name_of(&id));
                self.outcome.interrupt = Some(data)
            }
            RunEvent::ApprovalDecision(decision) => self.note(&decision.line()),
            RunEvent::Subagent(event) => self.subagent(&event),
            RunEvent::Redirect(redirect) => {
                let line = redirect.line(self.web_origin.as_deref());
                self.link(&line);
            }
            RunEvent::GenerationLimit(why) => {
                self.note(&format!("⚠ {why}"));
                self.outcome.cut_short = Some(why);
            }
            RunEvent::Error(why) => self.outcome.error = Some(why),
            RunEvent::Cancelled => self.outcome.status = Some("cancelled".to_string()),
            RunEvent::Status(status) => {
                let stop = RunEvent::is_terminal_status(&status) && status != "completed";
                self.outcome.status = Some(status);
                if stop {
                    return Ok(Flow::Stop);
                }
            }
            RunEvent::Usage(_)
            | RunEvent::StepUsage(_)
            | RunEvent::Context(_)
            | RunEvent::SubagentRequested(_)
            | RunEvent::Todos(_)
            | RunEvent::SteerApplied(_)
            | RunEvent::SteerUnapplied(_)
            // Reasoning is shown in gz code only; results add nothing to
            // the answer printed here.
            | RunEvent::Reasoning(_)
            | RunEvent::ServerToolResult(_)
            | RunEvent::Reconnect
            | RunEvent::Reconnecting(_)
            | RunEvent::Done
            | RunEvent::Other => {}
        }
        Ok(Flow::Continue)
    }

    /// One line when a subagent starts and one when it ends; their tool
    /// calls and progress stay out of the answer.
    fn subagent(&mut self, event: &SubagentEvent) {
        let now = std::time::Instant::now();
        let finished = self.subagents.apply(event, now);
        let line = match (event, finished) {
            (SubagentEvent::Handoff { from, to, reason }, _) => {
                subagents::render::handoff_line(from, to, reason.as_deref())
            }
            (_, Some(agent)) => subagents::render::compact_line(&agent, now),
            (SubagentEvent::Started { id, .. }, None) => match self.subagents.get(id) {
                Some(agent) => subagents::render::compact_line(agent, now),
                None => return,
            },
            _ => return,
        };
        self.note(&line);
    }

    fn text(&mut self, text: &str) {
        if self.format != OutputFormat::Table || text.is_empty() {
            return;
        }
        print!("{text}");
        std::io::stdout().flush().ok();
        self.mid_line = !text.ends_with('\n');
    }

    /// A reconnect is news in every format: JSON output keeps stdout for
    /// the server's events, so the note goes to stderr there.
    fn reconnecting(&mut self, note: &str) {
        if self.format == OutputFormat::Table {
            self.note(&format!("⚠ {note}"));
        } else {
            eprintln!("gz: {note}");
        }
    }

    fn note(&mut self, note: &str) {
        if self.format != OutputFormat::Table {
            return;
        }
        self.end_line();
        eprintln!("{}", note.dimmed());
    }

    /// A link the user may want to open, so not dimmed like other notes.
    fn link(&mut self, line: &str) {
        if self.format != OutputFormat::Table {
            return;
        }
        self.end_line();
        eprintln!("{line}");
    }

    fn end_line(&mut self) {
        if self.mid_line {
            println!();
            self.mid_line = false;
        }
    }

    fn finish(&mut self) {
        if self.format == OutputFormat::Table && self.mid_line {
            println!();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(data: &str) -> Event {
        Event {
            id: Some("1".into()),
            event: None,
            data: data.into(),
        }
    }

    fn handle(p: &mut Printer, data: &str) {
        let e = event(data);
        let parsed = RunEvent::parse(&e);
        p.handle(&e, parsed).unwrap();
    }

    #[test]
    fn parses_server_tool_use_result_and_reasoning() {
        // Shapes from gz-chat-eks agent/agent_factory.py and
        // agent/reasoning_stream.py.
        let used = RunEvent::parse(&event(
            r#"{"type":"tool_use","source":"agent","tool_name":"Query lakehouse","toolName":"Query lakehouse","name":"Query lakehouse","tool_use_id":"t1","toolUseId":"t1","turn_count":2,"input":{"sql":"select 1"}}"#,
        ));
        assert_eq!(
            used,
            RunEvent::ServerTool(ServerToolUse {
                name: "Query lakehouse".into(),
                id: Some("t1".into()),
                input: serde_json::json!({"sql": "select 1"}),
            })
        );
        let finished = RunEvent::parse(&event(
            r#"{"type":"tool_result","source":"agent","tool_use_id":"t1","toolUseId":"t1","content":[{"text":"3 rows"}],"redacted":true,"status":"success"}"#,
        ));
        assert_eq!(
            finished,
            RunEvent::ServerToolResult(ServerToolResult {
                id: "t1".into(),
                status: Some("success".into()),
                content: serde_json::json!([{"text": "3 rows"}]),
            })
        );
        let no_id = RunEvent::parse(&event(r#"{"type":"tool_result","content":[]}"#));
        assert_eq!(no_id, RunEvent::Other);
        let older = RunEvent::parse(&event(r#"{"type":"tool","name":"Search docs"}"#));
        assert!(
            matches!(older, RunEvent::ServerTool(ServerToolUse { ref name, id: None, .. }) if name == "Search docs")
        );
        let thinking = RunEvent::parse(&event(
            r#"{"type":"reasoning_delta","source":"agent","text":"Checking the schema"}"#,
        ));
        assert_eq!(thinking, RunEvent::Reasoning("Checking the schema".into()));
    }

    #[test]
    fn parses_context_usage() {
        let parsed = RunEvent::parse(&event(
            r#"{"type":"context_usage","contextTokens":82100,"contextWindowTokens":200000,"summarizeAtUtilization":0.85,"historyMessages":60,"replayedMessages":48,"summarizedMessages":12,"replayMessageLimit":48}"#,
        ));
        let RunEvent::Context(context) = parsed else {
            panic!("not context: {parsed:?}");
        };
        assert_eq!(context.tokens, Some(82_100));
        assert_eq!(
            context.history,
            Some(HistoryReplay {
                replayed: 48,
                summarized: 12,
                limit: 48
            })
        );
        assert!((context.used().unwrap() - 0.4105).abs() < 1e-9);
        assert_eq!(
            context.auto_compact_at, 170_000,
            "older servers send only the share"
        );
        assert_eq!(context.left_before_compact(), Some(87_900));
        let unreported = ContextUsage::from_event(&serde_json::json!({
            "contextTokens": null, "contextWindowTokens": 128000, "summarizeAtUtilization": 0.85
        }))
        .unwrap();
        assert_eq!((unreported.used(), unreported.history), (None, None));
        assert_eq!(unreported.left_before_compact(), None);
        let no_window = RunEvent::parse(&event(r#"{"type":"context_usage","contextTokens":5}"#));
        assert_eq!(no_window, RunEvent::Other);
    }

    #[test]
    fn the_token_threshold_wins_over_the_share() {
        let context = ContextUsage::from_event(&serde_json::json!({
            "contextTokens": 250000, "contextWindowTokens": 872000,
            "autoCompactTokens": 300000, "summarizeAtUtilization": 0.344
        }))
        .unwrap();
        assert_eq!(context.auto_compact_at, 300_000);
        assert_eq!(context.left_before_compact(), Some(50_000));
        let past = ContextUsage {
            tokens: Some(310_000),
            ..context
        };
        assert_eq!(past.left_before_compact(), Some(0));
    }

    #[test]
    fn parses_each_steps_token_counts() {
        let parsed = RunEvent::parse(&event(
            r#"{"type":"llm_metrics","source":"llm_direct","metrics":{"input_tokens":900,"output_tokens":40,"cache_read_input_tokens":12000,"cache_write_input_tokens":300,"usage_available":true,"stop_reason":"tool_use"}}"#,
        ));
        assert_eq!(
            parsed,
            RunEvent::StepUsage(TokenCounts {
                input: 900,
                output: 40,
                cache_read: 12_000,
                cache_write: 300,
            })
        );
        let unavailable = RunEvent::parse(&event(
            r#"{"type":"llm_metrics","metrics":{"input_tokens":0,"usage_available":false}}"#,
        ));
        assert_eq!(unavailable, RunEvent::Other);
    }

    #[test]
    fn parses_response_metrics() {
        let parsed = RunEvent::parse(&event(
            r#"{"type":"response_metrics","inputTokens":1200,"outputTokens":340,"cacheReadInputTokens":5000,"cacheWriteInputTokens":0,"totalTokens":6540,"tokenUsageStatus":"reported","latencyMs":4200,"costUsd":"0.012300"}"#,
        ));
        let RunEvent::Usage(usage) = parsed else {
            panic!("not usage: {parsed:?}");
        };
        let tokens = usage.tokens.unwrap();
        assert_eq!(
            (tokens.input, tokens.output, tokens.prompt()),
            (1200, 340, 6200)
        );
        assert_eq!(usage.cost_usd, Some(0.0123));
        assert_eq!(usage.latency_ms, Some(4200));
        let timed = Usage::from_event(&serde_json::json!({
            "outputTokens": 10, "timeToFirstTokenMs": 850, "outputTokensPerSecond": 62.5,
            "reasoningTokens": 120
        }));
        assert_eq!(timed.time_to_first_token_ms, Some(850));
        assert_eq!(timed.output_tokens_per_second, Some(62.5));
        assert_eq!(timed.reasoning_tokens, Some(120));
        let unavailable = Usage::from_event(&serde_json::json!({
            "inputTokens": null, "tokenUsageStatus": "unavailable", "latencyMs": 10
        }));
        assert!(unavailable.tokens.is_none());
    }

    #[test]
    fn reads_whether_an_approval_is_destructive() {
        let delete = serde_json::json!({"interrupt_id": "i", "action_preview": {"tool_name": "delete_dataset", "destructive": true}});
        assert!(Approval::from_event(&delete).destructive);
        let save = serde_json::json!({"interrupt_id": "i", "action_preview": {"tool_name": "save_dataset"}});
        assert!(!Approval::from_event(&save).destructive);
    }

    #[test]
    fn reads_snake_case_approvals() {
        let data = serde_json::json!({
            "type": "interrupt",
            "interrupt_id": "v1:approval:9",
            "message": "Run the job?",
            "action_preview": {"tool_name": "submit_job", "input_preview": {"jobId": 4}},
        });
        let approval = Approval::from_event(&data);
        assert_eq!(approval.interrupt_id, "v1:approval:9");
        assert_eq!(approval.tool, "submit_job");
        assert_eq!(approval.summary.as_deref(), Some("Run the job?"));
        assert!(approval.preview.unwrap().contains("\"jobId\": 4"));
        let legacy =
            Approval::from_event(&serde_json::json!({"interruptId": "i1", "toolName": "x"}));
        assert_eq!(
            (legacy.interrupt_id.as_str(), legacy.tool.as_str()),
            ("i1", "x")
        );
        assert_eq!(legacy.review_note, None);
    }

    #[test]
    fn reads_the_auto_reviews_note_on_an_approval() {
        // The Auto level asks with the review's note (approvals.py `_review`).
        let data = serde_json::json!({
            "type": "interrupt", "interrupt_id": "i2", "message": "GZ will create filter Region",
            "action_preview": {"tool_name": "create_filter", "summary": "GZ will create filter Region",
                               "destructive": false, "reviewNote": "The user did not ask for a filter."},
        });
        assert_eq!(
            Approval::from_event(&data).review_note.as_deref(),
            Some("The user did not ask for a filter.")
        );
    }

    #[test]
    fn approval_decisions_read_like_the_web_rows() {
        let parse = |data: serde_json::Value| match RunEvent::parse(&event(&data.to_string())) {
            RunEvent::ApprovalDecision(decision) => decision.line(),
            other => panic!("not a decision: {other:?}"),
        };
        assert_eq!(
            parse(
                serde_json::json!({"type": "approval_decision", "source": "agent", "approved": true,
                "auto": true, "grant": "review", "toolName": "create_filter", "toolUseId": "t1",
                "summary": "GZ will create filter Region", "decidedBy": "alice",
                "decidedAt": "2026-12-09T10:00:00+00:00", "reason": "The user asked for it."})
            ),
            "✓ Ran without asking: Create filter, allowed by Auto review: The user asked for it."
        );
        assert_eq!(
            parse(
                serde_json::json!({"type": "approval_decision", "approved": true, "auto": true,
                "grant": "policy", "toolName": "mcp:jira:search_issues", "reason": "ignored"})
            ),
            "✓ Ran without asking: search_issues on jira, allowed by Allow actions"
        );
        assert_eq!(
            parse(
                serde_json::json!({"type": "approval_decision", "interruptId": "i1",
                "approved": true, "remember": "conversation", "decidedBy": "alice"})
            ),
            "✓ Approved by alice, allowed for this chat"
        );
        assert_eq!(
            parse(
                serde_json::json!({"type": "approval_decision", "interruptId": "i1",
                "approved": false, "remember": "once", "decidedBy": "bob"})
            ),
            "✗ Denied by bob"
        );
    }

    #[test]
    fn explains_failed_statuses() {
        assert!(failure_reason("completed", None).is_none());
        assert!(failure_reason("error", Some("client_tool_timeout"))
            .unwrap()
            .contains("15 min"));
        assert_eq!(
            failure_reason("failed", None).unwrap(),
            "the run ended with status failed"
        );
    }

    #[test]
    fn a_generation_limit_is_recorded_as_cut_short() {
        // Shape from gz-chat-eks agent/agent_factory.py.
        let data = r#"{"type":"generation_limit","source":"llm_direct","reason":"max_turns_exceeded","detail":"Response generation stopped: the maximum number of steps (60) was reached."}"#;
        assert_eq!(
            RunEvent::parse(&event(data)),
            RunEvent::GenerationLimit(
                "Response generation stopped: the maximum number of steps (60) was reached.".into()
            )
        );
        let bare = RunEvent::parse(&event(
            r#"{"type":"generation_limit","reason":"total_timeout"}"#,
        ));
        assert_eq!(
            bare,
            RunEvent::GenerationLimit("Response generation stopped: total_timeout.".into())
        );
        let mut p = Printer::new(OutputFormat::Yaml);
        handle(&mut p, data);
        handle(&mut p, r#"{"type":"run_status","status":"completed"}"#);
        assert!(p
            .outcome
            .cut_short
            .unwrap()
            .contains("maximum number of steps"));
    }

    #[test]
    fn redirects_become_links() {
        // Shapes from gz-chat-eks agent/agent_factory.py and
        // tools/file_generation.py.
        let dashboard = RunEvent::parse(&event(
            r#"{"type":"redirect","source":"agent","url":"https://acme.dev.groundzero.cloud/dashboard/7","entity_type":"dashboard","entity_id":7,"entity_name":"Sales"}"#,
        ));
        let RunEvent::Redirect(dashboard) = dashboard else {
            panic!("not a redirect: {dashboard:?}");
        };
        assert_eq!(
            dashboard.line(Some("https://other")),
            "↗ dashboard Sales: https://acme.dev.groundzero.cloud/dashboard/7"
        );
        let RunEvent::Redirect(path) = RunEvent::parse(&event(
            r#"{"type":"redirect","url":"/notebooks/3","entity_type":"notebook","entity_id":3}"#,
        )) else {
            panic!("not a redirect");
        };
        assert_eq!(
            path.line(Some("https://acme.dev.groundzero.cloud/")),
            "↗ notebook 3: https://acme.dev.groundzero.cloud/notebooks/3"
        );
        assert_eq!(path.link(None), "/notebooks/3");
        let RunEvent::Redirect(file) = RunEvent::parse(&event(
            r#"{"type":"redirect","url":"https://s3/x.pdf?sig=1","entity_type":"generated_file","entity_id":"x.pdf","entity_name":"x.pdf","file":{"fileName":"x.pdf"}}"#,
        )) else {
            panic!("not a redirect");
        };
        assert_eq!(
            file.line(None),
            "↗ generated file x.pdf: https://s3/x.pdf?sig=1"
        );
        assert_eq!(
            RunEvent::parse(&event(r#"{"type":"redirect","entity_type":"dashboard"}"#)),
            RunEvent::Other,
            "no URL, nothing to show"
        );
    }

    #[test]
    fn an_agent_run_that_pauses_reports_interrupted() {
        let parsed = RunEvent::parse(&event(r#"{"type":"interrupted","runId":"r1"}"#));
        assert_eq!(parsed, RunEvent::Status("interrupted".to_string()));
    }

    #[test]
    fn records_errors_interrupts_and_status() {
        let mut p = Printer::new(OutputFormat::Yaml);
        handle(&mut p, r#"{"type":"error","message":"boom"}"#);
        assert_eq!(p.outcome.error.as_deref(), Some("boom"));
        handle(&mut p, r#"{"type":"interrupt","interruptId":"i1"}"#);
        handle(&mut p, r#"{"type":"run_status","status":"interrupted"}"#);
        assert_eq!(p.outcome.status.as_deref(), Some("interrupted"));
        assert_eq!(p.outcome.interrupt.as_ref().unwrap()["interruptId"], "i1");
    }

    #[test]
    fn subagent_events_parse_and_attribute_interrupts() {
        assert!(matches!(
            RunEvent::parse(&event(
                r#"{"type":"subagent_started","subagentId":"sa_1","name":"Logs","profile":"data_engineer"}"#
            )),
            RunEvent::Subagent(SubagentEvent::Started { .. })
        ));
        let mut p = Printer::new(OutputFormat::Yaml);
        handle(
            &mut p,
            r#"{"type":"subagent_started","subagentId":"sa_1","name":"Logs"}"#,
        );
        handle(
            &mut p,
            r#"{"type":"interrupt","interrupt_id":"i1","subagentId":"sa_1"}"#,
        );
        assert_eq!(p.outcome.asked_by.as_deref(), Some("Logs"));
        let RunEvent::Usage(usage) = RunEvent::parse(&event(
            r#"{"type":"response_metrics","outputTokens":5,"subagents":[{"subagentId":"sa_1","inputTokens":3,"outputTokens":2}]}"#,
        )) else {
            panic!("not usage");
        };
        assert_eq!(usage.subagents[0].1.output_tokens, 2);
    }

    #[test]
    fn parses_each_event_kind() {
        assert_eq!(
            RunEvent::parse(&event(r#"{"type":"llm_chunk","text":"hi"}"#)),
            RunEvent::Text("hi".into())
        );
        assert!(matches!(
            RunEvent::parse(&event(
                r#"{"type":"client_tool_request","interruptId":"ct_1","toolName":"read_file","input":{}}"#
            )),
            RunEvent::ClientToolRequest(_)
        ));
        assert_eq!(
            RunEvent::parse(&event(r#"{"type":"run_status","status":"completed"}"#)),
            RunEvent::Status("completed".into())
        );
        assert_eq!(RunEvent::parse(&event("[DONE]")), RunEvent::Done);
    }

    #[test]
    fn named_events_and_reconnects_are_recognised() {
        let named = Event {
            id: None,
            event: Some("reconnect".into()),
            data: "{}".into(),
        };
        assert_eq!(RunEvent::parse(&named), RunEvent::Reconnect);
        assert_eq!(
            RunEvent::parse(&event(r#"{"type":"reconnect"}"#)),
            RunEvent::Reconnect
        );
        let agent_chunk = Event {
            id: None,
            event: Some("llm_chunk".into()),
            data: r#"{"text":"hi"}"#.into(),
        };
        assert_eq!(RunEvent::parse(&agent_chunk), RunEvent::Text("hi".into()));
    }

    /// Serves the run's events in pieces: each request gets the next body
    /// in `bodies`, sent without a length, then the connection closes.
    fn piecewise_server(
        bodies: Vec<String>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = lines.clone();
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 4096];
                let read = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..read]).to_string();
                seen.lock()
                    .unwrap()
                    .push(head.lines().next().unwrap_or_default().to_string());
                let body = bodies.get(n).cloned().unwrap_or_default();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
                );
                stream.write_all(reply.as_bytes()).ok();
            }
        });
        (base, lines)
    }

    #[tokio::test]
    async fn a_dropped_stream_reconnects_after_the_last_event_and_says_so() {
        let chunk = |id: u32, text: &str| {
            format!("id: {id}\ndata: {{\"type\":\"llm_chunk\",\"text\":\"{text}\"}}\n\n")
        };
        let first = chunk(1, "Hel");
        let second = format!(
            "{}id: 3\ndata: {{\"type\":\"run_status\",\"status\":\"completed\"}}\n\ndata: [DONE]\n\n",
            chunk(2, "lo")
        );
        let (base, lines) = piecewise_server(vec![first, second]);
        let resolved = crate::config::resolve(
            &crate::config::Config::default(),
            Some("stream-test"),
            Some(base),
            Some("stub-token".to_string()),
        );
        let http = ApiClient::new(resolved, OutputFormat::Json, true, 0, 5).unwrap();
        let (mut text, mut notes) = (String::new(), Vec::new());
        let mut last_id = None;
        read_run(
            &http,
            "chat",
            "/chat/runs/r1/events",
            &mut last_id,
            |_, event| {
                match event {
                    RunEvent::Text(t) => text.push_str(&t),
                    RunEvent::Reconnecting(note) => notes.push(note),
                    _ => {}
                }
                Ok(Flow::Continue)
            },
        )
        .await
        .unwrap();
        assert_eq!(text, "Hello", "nothing lost or repeated");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("reconnecting"), "{}", notes[0]);
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("after=1"), "{}", lines[1]);
        assert_eq!(last_id.as_deref(), Some("3"));
    }

    #[test]
    fn reconnect_waits_grow_and_stay_bounded() {
        let waits: Vec<u64> = (1..=MAX_RECONNECTS)
            .map(|n| reconnect_wait(n).as_millis() as u64)
            .collect();
        assert_eq!(waits, vec![500, 1000, 2000, 4000, 8000, 8000]);
    }
}
