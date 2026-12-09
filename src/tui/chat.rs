//! Chat view: conversation list, transcript, composer, and a streaming run.
//!
//! Network work happens in `fetch.rs`; it reports progress as [`ChatUpdate`]s,
//! which [`ChatView::apply`] folds into the transcript. That enum is the seam
//! for local tools: a client-tool request arrives as `ChatUpdate::Paused`
//! (rendered as a notice today) and is where an approval prompt plugs in;
//! tool activity already renders as `Role::Tool` lines.

use serde_json::{json, Value};
use tui_textarea::TextArea;
use unicode_width::UnicodeWidthStr;

use crate::sse::Event;
use crate::subagents::{self, render as subagent_render, Board, SubagentEvent};
use crate::tui::chat_options::{ComposerChoice, ComposerOptions};

const TITLE_CHARS: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
    Notice,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: Role,
    pub text: String,
    /// The subagent a `Role::Tool` line describes, so its finish updates
    /// the same line.
    subagent: Option<String>,
}

impl ChatMessage {
    fn new(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
            subagent: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatFocus {
    List,
    Composer,
}

/// Progress of one chat run, as reported by the stream task.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatUpdate {
    Started {
        run_id: String,
    },
    Text(String),
    Tool(String),
    /// A subagent the run started moved on (boxed: it's much larger than
    /// the other updates).
    Subagent(Box<SubagentEvent>),
    Notice(String),
    /// A governed action ran without asking, or an approval was answered
    /// (the line to show).
    Decision(String),
    /// The run stopped for a human decision (tool approval, client tool).
    Paused(Value),
    Failed(String),
    Finished {
        status: Option<String>,
    },
}

/// What the stream task should do with one server event.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    Update(ChatUpdate),
    Reconnect,
    Done,
    Ignore,
}

/// A run being streamed into the open conversation.
#[derive(Debug, Clone)]
pub struct ActiveRun {
    /// Request tag; answers from older runs are dropped.
    pub tag: u64,
    pub run_id: Option<String>,
}

/// Everything the stream task needs to start a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub tag: u64,
    pub conversation_id: String,
    pub prompt: String,
    /// Set for a new conversation only.
    pub title: Option<String>,
    /// The composer's model, effort and permission level.
    pub composer: ComposerChoice,
}

impl RunRequest {
    /// `POST /chat/runs` body, matching `gz chat ask` and the web app. A
    /// picked model is added after the chat's own fields
    /// ([`Self::apply_choice`]).
    pub fn body(&self) -> Value {
        let mut body = json!({
            "userInput": self.prompt,
            "conversationId": self.conversation_id,
            "assistantMode": "chat",
            "useRag": false,
            "supportsActionConfirmations": true,
        });
        if let Some(title) = &self.title {
            body["conversationName"] = json!(title);
        }
        crate::cmd::chat_continue::apply(&mut body, self.composer.base_fields());
        body
    }

    /// Puts a picked model over the chat's own.
    pub fn apply_choice(&self, body: &mut Value) {
        if let Some(selection) = &self.composer.selection {
            crate::cmd::chat_compose::apply_selection(body, selection);
        }
    }
}

pub struct ChatView {
    pub conversations: Vec<Conversation>,
    pub selected: usize,
    pub open: Option<Conversation>,
    pub messages: Vec<ChatMessage>,
    pub composer: TextArea<'static>,
    pub focus: ChatFocus,
    /// Transcript lines scrolled up from the bottom.
    pub scroll: usize,
    pub run: Option<ActiveRun>,
    pub list_loaded: bool,
    pub error: Option<String>,
    /// The composer's model, effort and permission level.
    pub options: ComposerOptions,
    /// The current run's subagents.
    subagents: Board,
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            conversations: Vec::new(),
            selected: 0,
            open: None,
            messages: Vec::new(),
            composer: new_composer(),
            focus: ChatFocus::List,
            scroll: 0,
            run: None,
            list_loaded: false,
            error: None,
            options: ComposerOptions::default(),
            subagents: Board::default(),
        }
    }
}

fn new_composer() -> TextArea<'static> {
    let mut composer = TextArea::default();
    composer.set_placeholder_text("Ask Groundzero AI…");
    composer.set_cursor_line_style(ratatui::style::Style::default());
    composer
}

impl ChatView {
    pub fn is_streaming(&self) -> bool {
        self.run.is_some()
    }

    pub fn selected_conversation(&self) -> Option<&Conversation> {
        self.conversations.get(self.selected)
    }

    pub fn move_sel(&mut self, delta: isize) {
        if self.conversations.is_empty() {
            return;
        }
        let last = self.conversations.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last) as usize;
    }

    pub fn set_conversations(&mut self, value: &Value) {
        self.conversations = parse_conversations(value);
        self.list_loaded = true;
        if let Some(open) = &self.open {
            if let Some(i) = self.conversations.iter().position(|c| c.id == open.id) {
                self.selected = i;
            }
        }
        self.selected = self
            .selected
            .min(self.conversations.len().saturating_sub(1));
    }

    pub fn open_conversation(&mut self, conversation: Conversation) {
        self.open = Some(conversation);
        self.messages.clear();
        self.scroll = 0;
        self.error = None;
        self.options.reset();
    }

    pub fn new_chat(&mut self) {
        self.open = None;
        self.messages.clear();
        self.scroll = 0;
        self.error = None;
        self.focus = ChatFocus::Composer;
        self.options.reset();
    }

    /// Shows a conversation's messages and takes its model as the
    /// composer's starting point.
    pub fn set_transcript(&mut self, value: &Value) {
        self.messages = parse_transcript(value);
        self.scroll = 0;
        self.options.set_carried(value);
    }

    pub fn composer_text(&self) -> String {
        self.composer.lines().join("\n")
    }

    /// Takes the composer text and shows it as the user's message. Returns
    /// `(conversation id, prompt, title for a new chat)` for the run request.
    pub fn take_prompt(
        &mut self,
        new_id: impl FnOnce() -> String,
    ) -> Option<(String, String, Option<String>)> {
        let prompt = self.composer_text();
        if prompt.trim().is_empty() || self.is_streaming() {
            return None;
        }
        self.composer = new_composer();
        let (id, title) = match &self.open {
            Some(open) => (open.id.clone(), None),
            None => {
                let title = default_title(&prompt);
                let conversation = Conversation {
                    id: new_id(),
                    title: title.clone(),
                };
                let id = conversation.id.clone();
                self.open = Some(conversation);
                (id, Some(title))
            }
        };
        self.messages
            .push(ChatMessage::new(Role::User, prompt.trim()));
        self.messages.push(ChatMessage::new(Role::Assistant, ""));
        self.scroll = 0;
        Some((id, prompt, title))
    }

    pub fn apply(&mut self, update: ChatUpdate) {
        match update {
            ChatUpdate::Started { run_id } => {
                if let Some(run) = self.run.as_mut() {
                    run.run_id = Some(run_id);
                }
                self.subagents = Board::default();
            }
            ChatUpdate::Subagent(event) => self.subagent(&event),
            ChatUpdate::Text(text) => self.append_reply(&text),
            ChatUpdate::Tool(name) => self.push_aside(Role::Tool, format!("⚙ {name}")),
            ChatUpdate::Notice(text) => self.push_aside(Role::Notice, text),
            ChatUpdate::Decision(line) => self.push_aside(Role::Tool, line),
            ChatUpdate::Paused(details) => {
                let approval = crate::cmd::stream::Approval::from_event(&details);
                let mut what = approval.summary.unwrap_or(approval.tool);
                if let Some(id) = subagents::asked_by(&details) {
                    what.push_str(&format!(
                        " (asked by subagent {})",
                        self.subagents.name_of(&id)
                    ));
                }
                let review = approval
                    .review_note
                    .map(|note| format!(" Auto review: {note}"))
                    .unwrap_or_default();
                self.push_aside(
                    Role::Notice,
                    format!("Paused: approval needed for {what}.{review} Approve it in the web app or with `gz chat approve`."),
                );
                self.run = None;
            }
            ChatUpdate::Failed(message) => {
                self.push_aside(Role::Error, message);
                self.run = None;
            }
            ChatUpdate::Finished { status } => {
                if status.as_deref() == Some("cancelled") {
                    self.push_aside(Role::Notice, "Cancelled.");
                }
                self.drop_empty_reply();
                self.run = None;
            }
        }
    }

    /// One `Role::Tool` line per subagent: written when it starts and
    /// rewritten in place when it finishes.
    fn subagent(&mut self, event: &SubagentEvent) {
        let now = std::time::Instant::now();
        let finished = self.subagents.apply(event, now);
        let (id, line) = match (event, finished) {
            (_, Some(done)) => (done.id.clone(), subagent_render::compact_line(&done, now)),
            (SubagentEvent::Started { id, .. }, None) => match self.subagents.get(id) {
                Some(agent) => (id.clone(), subagent_render::compact_line(agent, now)),
                None => return,
            },
            _ => return,
        };
        match self
            .messages
            .iter_mut()
            .find(|m| m.subagent.as_deref() == Some(id.as_str()))
        {
            Some(existing) => existing.text = line,
            None => {
                self.push_aside(Role::Tool, line);
                if let Some(added) = self
                    .messages
                    .iter_mut()
                    .rev()
                    .find(|m| m.role == Role::Tool)
                {
                    added.subagent = Some(id);
                }
            }
        }
    }

    fn append_reply(&mut self, text: &str) {
        match self.messages.last_mut() {
            Some(last) if last.role == Role::Assistant => last.text.push_str(text),
            _ => self.messages.push(ChatMessage::new(Role::Assistant, text)),
        }
    }

    /// Tool and notice lines go before the reply still being written, so
    /// the text keeps flowing at the bottom.
    fn push_aside(&mut self, role: Role, text: impl Into<String>) {
        let line = ChatMessage::new(role, text);
        match self.messages.last() {
            Some(last) if last.role == Role::Assistant && last.text.is_empty() => {
                let at = self.messages.len() - 1;
                self.messages.insert(at, line);
            }
            _ => self.messages.push(line),
        }
    }

    fn drop_empty_reply(&mut self) {
        if self
            .messages
            .last()
            .is_some_and(|m| m.role == Role::Assistant && m.text.is_empty())
        {
            self.messages.pop();
        }
    }
}

pub fn default_title(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or(prompt).trim();
    if line.chars().count() <= TITLE_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

pub fn parse_conversations(value: &Value) -> Vec<Conversation> {
    value["conversations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(Conversation {
                id: c["conversationId"].as_str()?.to_string(),
                title: c["conversationName"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Untitled chat")
                    .to_string(),
            })
        })
        .collect()
}

/// Messages carry `speaker` ("Human" / "AI") and `message` text.
pub fn parse_transcript(value: &Value) -> Vec<ChatMessage> {
    value["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let text = m["message"].as_str()?.trim();
            if text.is_empty() {
                return None;
            }
            let speaker = m["speaker"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let role = if speaker == "human" || speaker == "user" {
                Role::User
            } else {
                Role::Assistant
            };
            Some(ChatMessage::new(role, text))
        })
        .collect()
}

/// Maps one SSE event from `/chat/runs/{id}/events` to what the TUI does;
/// `web_origin` (the site's web address) completes links sent as paths.
pub fn interpret(event: &Event, web_origin: Option<&str>) -> Signal {
    if event.is_done() {
        return Signal::Done;
    }
    let data = event.json().unwrap_or(Value::Null);
    let kind = data["type"]
        .as_str()
        .or(event.event.as_deref())
        .unwrap_or_default();
    let text_of = |d: &Value| {
        ["message", "detail", "error", "text"]
            .iter()
            .find_map(|k| d[k].as_str())
            .unwrap_or("something went wrong")
            .to_string()
    };
    if let Some(subagent) = SubagentEvent::parse(kind, &data) {
        return Signal::Update(ChatUpdate::Subagent(Box::new(subagent)));
    }
    let update = match kind {
        "reconnect" => return Signal::Reconnect,
        "llm_chunk" => ChatUpdate::Text(data["text"].as_str().unwrap_or_default().to_string()),
        "tool_use" | "tool" => ChatUpdate::Tool(
            data["toolName"]
                .as_str()
                .or(data["name"].as_str())
                .unwrap_or("tool")
                .to_string(),
        ),
        "tool_error" => ChatUpdate::Notice(format!("⚠ tool failed: {}", text_of(&data))),
        "warning" | "system_warning" => ChatUpdate::Notice(format!("⚠ {}", text_of(&data))),
        "interrupt" | "client_tool_request" => ChatUpdate::Paused(data),
        "approval_decision" => {
            ChatUpdate::Decision(crate::cmd::stream::ApprovalDecision::from_event(&data).line())
        }
        // The run still ends `completed`; the reply above it is incomplete.
        "generation_limit" | "redirect" => match crate::cmd::stream::RunEvent::parse(event) {
            crate::cmd::stream::RunEvent::GenerationLimit(why) => {
                ChatUpdate::Notice(format!("⚠ {}", crate::cmd::stream::cut_short_message(&why)))
            }
            crate::cmd::stream::RunEvent::Redirect(redirect) => {
                ChatUpdate::Notice(redirect.line(web_origin))
            }
            _ => return Signal::Ignore,
        },
        "error" | "failed" => ChatUpdate::Failed(text_of(&data)),
        "stopped" | "cancelled" => ChatUpdate::Finished {
            status: Some("cancelled".to_string()),
        },
        "run_status" | "run_terminal" => match data["status"].as_str() {
            Some("interrupted") => ChatUpdate::Paused(data),
            Some(status) => {
                match crate::cmd::stream::failure_reason(status, data["error"].as_str()) {
                    Some(reason) => ChatUpdate::Failed(reason),
                    None => return Signal::Ignore,
                }
            }
            _ => return Signal::Ignore,
        },
        _ => return Signal::Ignore,
    };
    Signal::Update(update)
}

/// Wraps `text` to `width` columns on word boundaries, keeping blank lines.
/// [`wrap`], with each line's rows keeping that line's indent, so code,
/// commands and nested settings stay readable once wrapped.
pub fn wrap_indented(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|line| {
            let body = line.trim_start();
            let indent = &line[..line.len() - body.len()];
            wrap(body, width.saturating_sub(indent.len()))
                .into_iter()
                .map(move |row| format!("{indent}{row}"))
        })
        .collect()
}

/// Wraps on spaces by display width (wide characters count double);
/// only a word longer than a whole line is broken.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let fits = line.width() + 1 + word.width() <= width;
            if !line.is_empty() && !fits {
                lines.push(std::mem::take(&mut line));
            }
            let mut word = word.to_string();
            while word.width() > width {
                let (head, rest) = split_at_width(&word, width);
                lines.push(head.to_string());
                word = rest.to_string();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&word);
        }
        lines.push(line);
    }
    lines
}

/// The longest start of `word` at most `width` columns wide (at least one
/// character), and the rest.
fn split_at_width(word: &str, width: usize) -> (&str, &str) {
    let mut used = 0;
    for (at, ch) in word.char_indices() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > width && at > 0 {
            return word.split_at(at);
        }
        used += w;
    }
    (word, "")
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

    fn streaming_view() -> ChatView {
        let mut view = ChatView::default();
        view.composer.insert_str("hello there");
        let (id, prompt, title) = view.take_prompt(|| "c-new".to_string()).unwrap();
        assert_eq!((id.as_str(), prompt.as_str()), ("c-new", "hello there"));
        assert_eq!(title.as_deref(), Some("hello there"));
        view.run = Some(ActiveRun {
            tag: 1,
            run_id: None,
        });
        view
    }

    #[test]
    fn streams_text_into_one_reply() {
        let mut view = streaming_view();
        view.apply(ChatUpdate::Started {
            run_id: "r1".into(),
        });
        view.apply(ChatUpdate::Text("Hel".into()));
        view.apply(ChatUpdate::Tool("search".into()));
        view.apply(ChatUpdate::Text("lo".into()));
        view.apply(ChatUpdate::Finished { status: None });
        let roles: Vec<Role> = view.messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant]
        );
        assert_eq!(view.messages[1].text, "Hel");
        assert!(!view.is_streaming());
    }

    #[test]
    fn tool_lines_land_before_an_empty_reply() {
        let mut view = streaming_view();
        view.apply(ChatUpdate::Tool("sql".into()));
        view.apply(ChatUpdate::Text("done".into()));
        let roles: Vec<Role> = view.messages.iter().map(|m| m.role).collect();
        assert_eq!(roles, vec![Role::User, Role::Tool, Role::Assistant]);
    }

    #[test]
    fn failures_and_pauses_end_the_run() {
        let mut view = streaming_view();
        view.apply(ChatUpdate::Failed("boom".into()));
        assert!(!view.is_streaming());
        assert_eq!(view.messages.last().unwrap().role, Role::Assistant);
        let mut view = streaming_view();
        view.apply(ChatUpdate::Paused(json!({"toolName": "write_file"})));
        assert!(view.messages.iter().any(|m| m.text.contains("write_file")));
        assert!(!view.is_streaming());
    }

    #[test]
    fn empty_or_busy_composer_sends_nothing() {
        let mut view = ChatView::default();
        assert!(view.take_prompt(|| "x".into()).is_none());
        let mut busy = streaming_view();
        busy.composer.insert_str("again");
        assert!(busy.take_prompt(|| "x".into()).is_none());
    }

    #[test]
    fn continuing_a_chat_reuses_its_id() {
        let mut view = ChatView::default();
        view.open_conversation(Conversation {
            id: "c1".into(),
            title: "t".into(),
        });
        view.composer.insert_str("more");
        let (id, _, title) = view.take_prompt(|| "unused".into()).unwrap();
        assert_eq!(id, "c1");
        assert!(title.is_none());
    }

    #[test]
    fn subagents_get_one_line_each_updated_in_place() {
        let mut view = streaming_view();
        let started = event(
            r#"{"type":"subagent_started","subagentId":"sa_1","name":"Check logs","profile":"data_engineer"}"#,
        );
        let Signal::Update(update) = interpret(&started, None) else {
            panic!("not an update");
        };
        view.apply(update);
        view.apply(ChatUpdate::Text("Looking…".into()));
        let finished = event(
            r#"{"type":"subagent_finished","subagentId":"sa_1","status":"completed","summary":"ok","durationMs":12000}"#,
        );
        let Signal::Update(update) = interpret(&finished, None) else {
            panic!("not an update");
        };
        view.apply(update);
        let lines: Vec<&ChatMessage> = view
            .messages
            .iter()
            .filter(|m| m.role == Role::Tool)
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].text,
            "⚙ Task(Check logs · data_engineer) ✓ done (12s)"
        );
        view.apply(ChatUpdate::Paused(
            json!({"interrupt_id":"i","subagentId":"sa_1","message":"Run job"}),
        ));
        assert!(view
            .messages
            .last()
            .unwrap()
            .text
            .contains("asked by subagent Check logs"));
    }

    #[test]
    fn interprets_stream_events() {
        assert_eq!(interpret(&event("[DONE]"), None), Signal::Done);
        assert_eq!(
            interpret(&event(r#"{"type":"reconnect"}"#), None),
            Signal::Reconnect
        );
        assert_eq!(
            interpret(&event(r#"{"type":"llm_chunk","text":"hi"}"#), None),
            Signal::Update(ChatUpdate::Text("hi".into()))
        );
        assert!(matches!(
            interpret(
                &event(r#"{"type":"run_status","status":"interrupted"}"#),
                None
            ),
            Signal::Update(ChatUpdate::Paused(_))
        ));
        assert_eq!(
            interpret(
                &event(r#"{"type":"run_status","status":"completed"}"#),
                None
            ),
            Signal::Ignore
        );
        assert_eq!(
            interpret(&event(r#"{"type":"error","detail":"nope"}"#), None),
            Signal::Update(ChatUpdate::Failed("nope".into()))
        );
    }

    #[test]
    fn cut_short_answers_and_links_are_shown() {
        assert_eq!(
            interpret(
                &event(r#"{"type":"generation_limit","reason":"stream_timeout","detail":"Response generation stopped: the model stopped responding."}"#),
                None
            ),
            Signal::Update(ChatUpdate::Notice(
                "⚠ the answer is incomplete. Response generation stopped: the model stopped responding.".into()
            ))
        );
        assert_eq!(
            interpret(
                &event(
                    r#"{"type":"redirect","url":"/notebooks/3","entity_type":"notebook","entity_name":"Churn"}"#
                ),
                Some("https://acme.dev.groundzero.cloud")
            ),
            Signal::Update(ChatUpdate::Notice(
                "↗ notebook Churn: https://acme.dev.groundzero.cloud/notebooks/3".into()
            ))
        );
    }

    #[test]
    fn parses_list_and_transcript() {
        let list = json!({"conversations": [{"conversationId": "c1", "conversationName": ""}]});
        assert_eq!(parse_conversations(&list)[0].title, "Untitled chat");
        let transcript = json!({"messages": [
            {"speaker": "Human", "message": "q"},
            {"speaker": "AI", "message": "a"},
            {"speaker": "AI", "message": "  "}
        ]});
        let messages = parse_transcript(&transcript);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, Role::User);
        assert_eq!(messages[1].role, Role::Assistant);
    }

    #[test]
    fn run_body_matches_the_cli() {
        let req = RunRequest {
            tag: 1,
            conversation_id: "c1".into(),
            prompt: "hi".into(),
            title: Some("hi".into()),
            composer: ComposerChoice::default(),
        };
        let body = req.body();
        assert_eq!(body["conversationId"], "c1");
        assert_eq!(body["conversationName"], "hi");
        assert_eq!(body["assistantMode"], "chat");
        assert_eq!(body["approvalPolicy"], "ask");
        assert_eq!(body["planMode"], false);
        assert_eq!(body["useOntology"], true);
    }

    #[test]
    fn approval_decisions_and_auto_review_notes_are_shown() {
        assert_eq!(
            interpret(
                &event(
                    r#"{"type":"approval_decision","auto":true,"approved":true,"grant":"policy","toolName":"create_filter"}"#
                ),
                None
            ),
            Signal::Update(ChatUpdate::Decision(
                "✓ Ran without asking: Create filter, allowed by Allow actions".into()
            ))
        );
        let mut view = streaming_view();
        view.apply(ChatUpdate::Decision("✓ Approved by alice".into()));
        assert_eq!(view.messages[1].role, Role::Tool);
        view.apply(ChatUpdate::Paused(json!({"interrupt_id": "i", "message": "GZ will delete filter Region",
            "action_preview": {"tool_name": "delete_filter", "reviewNote": "Deleting needs your say."}})));
        assert!(
            view.messages.iter().any(|m| m
                .text
                .contains("GZ will delete filter Region. Auto review: Deleting needs your say.")),
            "{:?}",
            view.messages
        );
    }

    #[test]
    fn a_transcript_sets_the_composers_model_and_another_chat_resets_it() {
        let mut view = ChatView::default();
        view.options.set_catalog(&json!({"capabilities": {
            "defaultGroundzeroMode": "s", "defaultReasoningEffort": "low",
            "groundzeroModes": [{"value": "o", "label": "Opus", "reasoningEfforts": ["low", "high"]},
                                {"value": "s", "label": "Sonnet", "reasoningEfforts": ["low"]}]}}));
        view.set_transcript(
            &json!({"groundzeroMode": "o", "reasoningEffort": "high", "messages": []}),
        );
        assert_eq!(view.options.label(), "Opus · high · Ask");
        view.new_chat();
        assert_eq!(view.options.label(), "Sonnet · low · Ask");
    }

    #[test]
    fn wraps_words_and_long_tokens() {
        assert_eq!(wrap("one two three", 9), vec!["one two", "three"]);
        assert_eq!(wrap("a\n\nb", 10), vec!["a", "", "b"]);
        assert_eq!(wrap(&"x".repeat(20), 8).len(), 3);
    }

    #[test]
    fn wraps_by_display_width_and_keeps_words_whole() {
        assert_eq!(
            wrap("what it printed was fine", 10),
            vec!["what it", "printed", "was fine"]
        );
        assert_eq!(wrap("日本語 日本語", 8), vec!["日本語", "日本語"]);
        assert_eq!(wrap("日本語日本語", 8), vec!["日本語日", "本語"]);
    }
}
