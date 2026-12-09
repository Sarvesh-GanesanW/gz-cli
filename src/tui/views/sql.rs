//! Running a query on a lakehouse warehouse from the TUI, through the same
//! client `gz sql` uses (`crate::sql::session::Lakehouse`). Starting a
//! session launches a Spark pod (a minute or more, and it uses compute), so
//! it is an explicit step: pick a compute, press Enter, watch it start. A
//! running session the profile remembers for the warehouse is reused, and a
//! new one is remembered, so `gz sql` and the TUI share it.
//!
//! Like the web editor, a run shows the session's progressive estimate
//! while it runs, says when an answer was reused, reports the session's
//! last restart when the view first shows it (or watched it come back),
//! and lists your recent statements (`h`).

use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    layout::{Alignment, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph, Wrap},
    Frame,
};
use serde_json::{json, Value};

use super::{Ctx, Handled, RenderCtx, View};
use crate::http::ApiClient;
use crate::sql::progressive::{self, EstimateSink, EstimateUpdate, EstimateView, Settled};
use crate::sql::query_history::{self, HistoryRequest, HistoryRow};
use crate::sql::restart_news::{self, News, SeenStore};
use crate::sql::results::{self, Page, Reply};
use crate::sql::reuse::{self, Reuse};
use crate::sql::session::{self, pick_warehouse, Compute, Lakehouse, RunningQuery};
use crate::sql::workers::Workers;
use crate::tui::app::Tone;
use crate::tui::help::HelpSection;
use crate::tui::theme;
use crate::tui::ui::widgets::render_scrollbar;

/// Estimate rows shown while a query runs.
const ESTIMATE_ROWS: usize = 20;
/// Statements per history page, as the web's history dialog reads them.
const HISTORY_PAGE: u32 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Looking up the warehouse, a session to reuse and the compute sizes.
    Preparing(u64),
    /// No session yet: pick a compute and press Enter to start one.
    Choose,
    Starting(u64),
    /// A session is ready and nothing is running.
    Ready,
    Running(u64),
    Failed(String),
}

/// What the last statement produced.
#[derive(Debug, Clone, PartialEq)]
enum Output {
    Rows {
        page: Page,
        seconds: f64,
        reuse: Option<Reuse>,
        /// Estimates were on show while it ran; these rows replace them.
        is_exact: bool,
    },
    Message(String),
    /// Stopped while estimates were on show: the last one, marked.
    Stopped(EstimateView),
}

/// The running query's estimate, written by its task and read on draw.
#[derive(Debug, Default)]
struct LiveEstimate {
    view: Option<EstimateView>,
    is_unreadable: bool,
}

impl LiveEstimate {
    fn apply(&mut self, update: EstimateUpdate) {
        match update {
            EstimateUpdate::View(view) => self.view = view,
            EstimateUpdate::Unreadable => {
                self.view = None;
                self.is_unreadable = true;
            }
        }
    }
}

/// Your recent statements on the warehouse (`h`).
#[derive(Debug, Default)]
struct HistoryPanel {
    rows: Vec<HistoryRow>,
    heading: String,
    empty: String,
    next_cursor: Option<String>,
    selected: usize,
    /// The page being read.
    loading: Option<u64>,
    error: Option<String>,
}

pub struct SqlView {
    warehouse: String,
    query: String,
    editing: bool,
    step: Step,
    computes: Vec<Compute>,
    compute: usize,
    warehouse_id: Option<i64>,
    session: Option<String>,
    /// The reused session's driver is coming back by itself; a run waits
    /// for it.
    is_restarting: bool,
    output: Option<Output>,
    /// When the current step started (epoch ms), for the elapsed time.
    since_ms: i64,
    running: RunningQuery,
    live: Arc<Mutex<LiveEstimate>>,
    /// What the session's last restart put back, and did not.
    restart_lines: Vec<String>,
    /// The restart whose list `d` dismisses.
    pending_dismissal: Option<u64>,
    history: Option<HistoryPanel>,
    scroll: usize,
    viewport: usize,
    line_count: usize,
}

fn failure(err: anyhow::Error) -> String {
    format!("{err:#}")
}

impl SqlView {
    pub fn new(warehouse: impl Into<String>, query: impl Into<String>) -> Self {
        Self {
            warehouse: warehouse.into(),
            query: query.into(),
            editing: false,
            step: Step::Ready,
            computes: Vec::new(),
            compute: 0,
            warehouse_id: None,
            session: None,
            is_restarting: false,
            output: None,
            since_ms: 0,
            running: Arc::new(Mutex::new(None)),
            live: Arc::new(Mutex::new(LiveEstimate::default())),
            restart_lines: Vec::new(),
            pending_dismissal: None,
            history: None,
            scroll: 0,
            viewport: 1,
            line_count: 0,
        }
    }

    /// Finds the warehouse id, a running session to reuse, and the computes.
    fn prepare(&mut self, ctx: &mut Ctx) {
        let warehouse = self.warehouse.clone();
        let id = ctx.run_task("prepare a lakehouse session", move |client: ApiClient| {
            let warehouse = warehouse.clone();
            async move {
                prepare(client, &warehouse, &SeenStore::beside_config())
                    .await
                    .map_err(failure)
            }
        });
        self.step = Step::Preparing(id);
    }

    fn start_session(&mut self, ctx: &mut Ctx) {
        let (Some(warehouse_id), Some(compute)) =
            (self.warehouse_id, self.computes.get(self.compute).cloned())
        else {
            return ctx.toast(Tone::Error, "Pick a compute first");
        };
        let warehouse = self.warehouse.clone();
        let id = ctx.run_task("start a lakehouse session", move |client: ApiClient| {
            let (warehouse, compute) = (warehouse.clone(), compute.clone());
            async move {
                start(client, warehouse_id, &warehouse, &compute)
                    .await
                    .map_err(failure)
            }
        });
        self.since_ms = ctx.now.epoch_ms;
        self.step = Step::Starting(id);
    }

    fn run(&mut self, ctx: &mut Ctx) {
        let Some(session) = self.session.clone() else {
            return self.prepare(ctx);
        };
        let statement = self.query.trim().to_string();
        if statement.is_empty() {
            return ctx.toast(Tone::Info, "Type a query first (e to edit)");
        }
        if let Ok(mut live) = self.live.lock() {
            *live = LiveEstimate::default();
        }
        let run = RunTask {
            session,
            warehouse: self.warehouse.clone(),
            statement,
            running: self.running.clone(),
            live: self.live.clone(),
            came_back: self.is_restarting,
        };
        let id = ctx.run_task("run a lakehouse query", move |client: ApiClient| {
            let run = run.clone();
            async move { run.go(client).await }
        });
        self.editing = false;
        self.history = None;
        self.since_ms = ctx.now.epoch_ms;
        self.scroll = 0;
        self.step = Step::Running(id);
    }

    /// Asks the session to cancel the query that is running.
    fn cancel(&mut self, ctx: &mut Ctx) {
        let query = self.running.lock().ok().and_then(|slot| slot.clone());
        let (Some(session), Some(query)) = (self.session.clone(), query) else {
            return ctx.toast(Tone::Info, "The query hasn't reached the session yet");
        };
        ctx.run_task("cancel a lakehouse query", move |client: ApiClient| {
            let (session, query) = (session.clone(), query.clone());
            async move {
                Lakehouse::new(client)
                    .cancel(&session, &query)
                    .await
                    .map_err(failure)?;
                Ok(json!({"message": "Cancel requested"}))
            }
        });
        ctx.toast(Tone::Info, "Cancelling…");
    }

    /// Reads a page of your statements on the warehouse; `cursor` reads
    /// the page after the one on show.
    fn read_history(&mut self, ctx: &mut Ctx, cursor: Option<String>) {
        let warehouse = self.warehouse.clone();
        let request = HistoryRequest {
            limit: Some(HISTORY_PAGE),
            cursor: cursor.clone(),
            ..HistoryRequest::default()
        };
        let id = ctx.run_task("read query history", move |client: ApiClient| {
            let (warehouse, request) = (warehouse.clone(), request.clone());
            async move {
                query_history::fetch(&client, &warehouse, &request)
                    .await
                    .map_err(failure)
            }
        });
        let panel = match (self.history.take(), cursor) {
            (Some(panel), Some(_)) => panel,
            _ => HistoryPanel::default(),
        };
        self.history = Some(HistoryPanel {
            loading: Some(id),
            error: None,
            ..panel
        });
    }

    fn history_read(&mut self, result: Result<Value, String>) {
        let Some(panel) = self.history.as_mut() else {
            return;
        };
        panel.loading = None;
        match result {
            Ok(page) => {
                panel.rows.extend(query_history::rows(&page));
                panel.next_cursor = page["nextCursor"]
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .map(str::to_string);
                panel.heading = history_heading(&self.warehouse, &page);
                panel.empty = query_history::empty_message(&page);
            }
            Err(err) => panel.error = Some(err),
        }
    }

    /// Stops showing the not-restored list of the session's last restart.
    fn dismiss_restart(&mut self, ctx: &mut Ctx) {
        let (Some(start_count), Some(session)) = (self.pending_dismissal, self.session.clone())
        else {
            return ctx.toast(Tone::Info, "Nothing to dismiss");
        };
        ctx.run_task("dismiss a restart report", move |_client: ApiClient| {
            let session = session.clone();
            async move {
                let now = crate::cmd::job_fix::now_ms();
                SeenStore::beside_config()
                    .acknowledge(&session, start_count, now)
                    .map_err(failure)?;
                Ok(json!({"message": "Dismissed"}))
            }
        });
        self.pending_dismissal = None;
        self.restart_lines.clear();
    }

    fn prepared(&mut self, answer: &Value) {
        self.warehouse_id = answer["warehouseId"].as_i64();
        self.computes = answer["computes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                Some(Compute {
                    id: c["id"].as_i64()?,
                    name: c["name"].as_str()?.to_string(),
                    description: c["description"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect();
        self.session = answer["session"].as_str().map(str::to_string);
        self.is_restarting = answer["sessionStatus"].as_str() == Some(session::RESTARTING);
        self.restart_news(&answer["restartNews"]);
        self.step = if self.session.is_some() {
            Step::Ready
        } else {
            Step::Choose
        };
    }

    fn restart_news(&mut self, news: &Value) {
        let Some(lines) = news["lines"].as_array() else {
            return;
        };
        self.restart_lines = lines
            .iter()
            .filter_map(|line| line.as_str().map(str::to_string))
            .collect();
        self.pending_dismissal = news["pendingDismissal"].as_u64();
    }

    /// The run's answer, with the estimate it showed settled.
    fn ran(&mut self, answer: &Value) {
        let estimate = self.take_estimate();
        let is_exact = estimate
            .and_then(|view| view.settled(Settled::Succeeded))
            .is_some();
        self.output = Some(output_of(answer, is_exact));
        self.restart_news(&answer["restartNews"]);
        self.is_restarting = false;
        self.step = Step::Ready;
    }

    /// A failed run; a stop keeps the estimate it showed, marked.
    fn run_failed(&mut self, err: String) {
        let estimate = self.take_estimate();
        if err.contains(session::CANCELLED) {
            if let Some(stopped) = estimate.and_then(|view| view.settled(Settled::Cancelled)) {
                self.output = Some(Output::Stopped(stopped));
                self.step = Step::Ready;
                return;
            }
        }
        self.step = Step::Failed(err);
    }

    fn take_estimate(&self) -> Option<EstimateView> {
        self.live.lock().ok().and_then(|mut live| live.view.take())
    }

    fn lines(&self, ui: RenderCtx, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![self.query_line(), Line::from("")];
        let elapsed = (ui.now_ms - self.since_ms).max(0) / 1000;
        let spinner = theme::SPINNER[(ui.tick as usize) % theme::SPINNER.len()];
        match &self.step {
            Step::Preparing(_) => lines.push(muted(format!(
                "{spinner} Looking for a running session on {}…",
                self.warehouse
            ))),
            Step::Choose => lines.extend(self.compute_lines()),
            Step::Starting(_) => {
                lines.push(Line::from(Span::styled(
                    format!("{spinner} Starting a lakehouse session… {elapsed}s"),
                    theme::badge(theme::BadgeTone::Info),
                )));
                lines.push(muted(format!(
                    "Spark pods usually take a minute or two. The session ({}) is kept for gz sql and later previews.",
                    Workers::default().label()
                )));
            }
            Step::Running(_) if self.is_restarting => lines.push(Line::from(Span::styled(
                format!(
                    "{spinner} The session is restarting by itself; the query runs when it is back… {elapsed}s"
                ),
                theme::badge(theme::BadgeTone::Warn),
            ))),
            Step::Running(_) => {
                lines.push(Line::from(Span::styled(
                    format!("{spinner} Running… {elapsed}s · x to cancel"),
                    theme::badge(theme::BadgeTone::Info),
                )));
                lines.extend(self.live_estimate_lines(width));
            }
            Step::Failed(err) => {
                lines.push(Line::from(Span::styled(
                    err.clone(),
                    theme::badge(theme::BadgeTone::Bad),
                )));
                lines.push(muted(
                    "⏎ try again · n start a new session · e edit the query",
                ));
            }
            Step::Ready => {
                let session = self.session.as_deref().unwrap_or("?");
                lines.push(muted(format!(
                    "Session {session} is running · ⏎ run · e edit · h history"
                )));
            }
        }
        lines.extend(self.restart_report_lines());
        match &self.history {
            Some(panel) => lines.extend(history_lines(panel, spinner)),
            None => lines.extend(self.output_lines(width)),
        }
        lines
    }

    fn live_estimate_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Ok(live) = self.live.lock() else {
            return Vec::new();
        };
        if live.is_unreadable {
            return vec![muted(progressive::UNREADABLE_MESSAGE)];
        }
        let Some(view) = &live.view else {
            return Vec::new();
        };
        let mut lines = vec![Line::from("")];
        lines.extend(view.lines(width, ESTIMATE_ROWS));
        lines
    }

    fn restart_report_lines(&self) -> Vec<Line<'static>> {
        if self.restart_lines.is_empty() {
            return Vec::new();
        }
        let mut lines = vec![Line::from("")];
        lines.extend(self.restart_lines.iter().map(|line| {
            Line::from(Span::styled(
                line.clone(),
                theme::badge(theme::BadgeTone::Warn),
            ))
        }));
        if self.pending_dismissal.is_some() {
            lines.push(muted("d dismisses this list"));
        }
        lines
    }

    fn output_lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(output) = &self.output else {
            return Vec::new();
        };
        let mut lines = vec![Line::from("")];
        match output {
            Output::Rows {
                page,
                seconds,
                reuse,
                is_exact,
            } => {
                if *is_exact {
                    lines.push(Line::from(Span::styled(
                        "Exact: these rows replace the estimates shown while it ran",
                        theme::badge(theme::BadgeTone::Good),
                    )));
                }
                lines.push(results::summary(
                    page,
                    Some(std::time::Duration::from_secs_f64(*seconds)),
                ));
                if let Some(chip) = reuse.as_ref().and_then(Reuse::chip) {
                    lines.push(Line::from(vec![
                        Span::styled(chip.label, theme::badge(theme::BadgeTone::Good)),
                        Span::styled(format!("  {}", chip.meaning), theme::muted()),
                    ]));
                }
                lines.extend(results::render(page, width, false));
            }
            Output::Message(text) => lines.push(Line::from(text.clone())),
            Output::Stopped(view) => {
                lines.extend(view.lines(width, usize::MAX));
                if let Some(message) = view.stopped_message() {
                    lines.push(muted(message));
                }
            }
        }
        lines
    }

    fn query_line(&self) -> Line<'static> {
        let cursor = if self.editing { "▏" } else { "" };
        let label = if self.editing {
            "SQL (editing) "
        } else {
            "SQL "
        };
        Line::from(vec![
            Span::styled(label, theme::brand()),
            Span::raw(format!("{}{cursor}", self.query)),
        ])
    }

    fn compute_lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![
            Line::from(Span::styled(
                format!("No running session on {}.", self.warehouse),
                theme::title(),
            )),
            muted("Starting one launches a Spark pod: it takes a minute or more and uses compute."),
            muted("Pick a compute and press ⏎ to start it."),
            Line::from(""),
        ];
        if self.computes.is_empty() {
            lines.push(Line::from(Span::styled(
                "No compute sizes are available to you.",
                theme::badge(theme::BadgeTone::Warn),
            )));
        }
        for (index, compute) in self.computes.iter().enumerate() {
            let marker = if index == self.compute { "▶ " } else { "  " };
            let line = Line::from(vec![
                Span::styled(format!("{marker}{}", compute.name), theme::title()),
                Span::styled(format!("  {}", compute.description), theme::muted()),
            ]);
            lines.push(if index == self.compute {
                line.patch_style(theme::selected_row())
            } else {
                line
            });
        }
        lines
    }

    fn on_edit_key(&mut self, key: KeyEvent, ctx: &mut Ctx) {
        match key.code {
            KeyCode::Esc => self.editing = false,
            KeyCode::Enter => self.run(ctx),
            KeyCode::Backspace => {
                self.query.pop();
            }
            KeyCode::Char(c) => self.query.push(c),
            _ => {}
        }
    }

    /// Keys while the history list is open.
    fn on_history_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Handled {
        let Some(panel) = self.history.as_mut() else {
            return Handled::No;
        };
        let last = panel.rows.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => panel.selected = panel.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => panel.selected = (panel.selected + 1).min(last),
            KeyCode::Enter => {
                let Some(row) = panel.rows.get(panel.selected) else {
                    return Handled::Yes;
                };
                self.query = row
                    .statement
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.history = None;
                ctx.toast(Tone::Info, "The statement is in the query · ⏎ runs it");
            }
            KeyCode::Char('m') if panel.loading.is_none() => match panel.next_cursor.clone() {
                Some(cursor) => self.read_history(ctx, Some(cursor)),
                None => ctx.toast(Tone::Info, "No older statements"),
            },
            KeyCode::Char('y') => {
                if let Some(row) = panel.rows.get(panel.selected) {
                    ctx.copy(row.statement.clone(), "statement");
                }
            }
            KeyCode::Esc | KeyCode::Char('h') => self.history = None,
            _ => return Handled::No,
        }
        Handled::Yes
    }

    fn scroll_by(&mut self, delta: isize) {
        let max = self.line_count.saturating_sub(self.viewport) as isize;
        self.scroll = (self.scroll as isize + delta).clamp(0, max.max(0)) as usize;
    }

    /// Keeps the selected history row on screen.
    fn follow_selection(&mut self, lines_before: usize) {
        let Some(panel) = &self.history else { return };
        let at = lines_before + HISTORY_HEAD_LINES + panel.selected;
        if at < self.scroll {
            self.scroll = at;
        } else if at >= self.scroll + self.viewport {
            self.scroll = at + 1 - self.viewport;
        }
    }

    /// Lines drawn above the history list.
    fn lines_before_history(&self, ui: RenderCtx, width: usize) -> usize {
        let mut without = self.lines(ui, width).len();
        if let Some(panel) = &self.history {
            without -= history_lines(panel, "").len();
        }
        without
    }
}

/// Lines of the history panel before its first row: blank, heading.
const HISTORY_HEAD_LINES: usize = 2;

fn history_lines(panel: &HistoryPanel, spinner: &str) -> Vec<Line<'static>> {
    let heading = if panel.heading.is_empty() {
        "Your statements, newest first".to_string()
    } else {
        panel.heading.clone()
    };
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(heading, theme::title())),
    ];
    if let Some(error) = &panel.error {
        lines.push(Line::from(Span::styled(
            format!("History could not load: {error}"),
            theme::badge(theme::BadgeTone::Bad),
        )));
    }
    if panel.rows.is_empty() {
        let text = if panel.loading.is_some() {
            format!("{spinner} Reading your query history…")
        } else if panel.error.is_some() {
            "h tries again · esc closes".to_string()
        } else {
            panel.empty.clone()
        };
        lines.push(muted(text));
        return lines;
    }
    for (index, row) in panel.rows.iter().enumerate() {
        lines.push(history_row_line(row, index == panel.selected));
    }
    let footer = match (&panel.loading, &panel.next_cursor) {
        (Some(_), _) => format!("{spinner} Reading older statements…"),
        (None, Some(_)) => {
            "⏎ puts the statement in the query · m older statements · esc closes".to_string()
        }
        (None, None) => "⏎ puts the statement in the query · esc closes".to_string(),
    };
    lines.push(muted(footer));
    lines
}

fn history_row_line(row: &HistoryRow, is_selected: bool) -> Line<'static> {
    let table = query_history::table_row(row);
    let cell = |key: &str| table[key].as_str().unwrap_or_default().to_string();
    let marker = if is_selected { "▶ " } else { "  " };
    let status_tone = match row.status.as_str() {
        "Succeeded" => theme::BadgeTone::Good,
        "Failed" => theme::BadgeTone::Bad,
        "Running" => theme::BadgeTone::Info,
        _ => theme::BadgeTone::Warn,
    };
    let line = Line::from(vec![
        Span::styled(format!("{marker}{:<19}  ", cell("ran")), theme::muted()),
        Span::styled(format!("{:<9}", cell("status")), theme::badge(status_tone)),
        Span::styled(
            format!("  {:>8}  {:>9} rows  ", cell("took"), cell("rows")),
            theme::muted(),
        ),
        Span::raw(cell("statement")),
    ]);
    if is_selected {
        line.patch_style(theme::selected_row().add_modifier(Modifier::BOLD))
    } else {
        line
    }
}

fn history_heading(warehouse: &str, page: &Value) -> String {
    let span = match page["lookbackDays"].as_u64() {
        Some(0) => "all time".to_string(),
        Some(1) => "last day".to_string(),
        Some(days) => format!("last {days} days"),
        None => format!("last {} days", query_history::DEFAULT_LOOKBACK_DAYS),
    };
    format!("Your statements on {warehouse}, newest first · {span}")
}

fn muted(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(text.into(), theme::muted()))
}

/// A run, as its task carries it.
#[derive(Clone)]
struct RunTask {
    session: String,
    warehouse: String,
    statement: String,
    running: RunningQuery,
    live: Arc<Mutex<LiveEstimate>>,
    /// The view watched the session restart; once the run is through, its
    /// report is read.
    came_back: bool,
}

impl RunTask {
    async fn go(self, client: ApiClient) -> Result<Value, String> {
        let lake = Lakehouse::new(client);
        let live = self.live.clone();
        let estimates: EstimateSink = Arc::new(move |update| {
            if let Ok(mut live) = live.lock() {
                live.apply(update);
            }
        });
        let outcome = lake
            .run_through_restart(
                &self.session,
                &self.warehouse,
                &self.statement,
                &self.running,
                Some(&estimates),
            )
            .await
            .map_err(failure)?;
        let mut answer = outcome_json(
            &outcome.reply,
            outcome.elapsed.as_secs_f64(),
            outcome.reuse.as_ref(),
        );
        if self.came_back {
            // A failed read leaves the report out; the rows still show.
            if let Ok(found) = lake.session_queries(&self.session).await {
                let store = SeenStore::beside_config();
                let now = crate::cmd::job_fix::now_ms();
                let news = restart_news::report(&store, &self.session, &found, true, now);
                answer["restartNews"] = news_json(news.as_ref());
            }
        }
        Ok(answer)
    }
}

fn news_json(news: Option<&News>) -> Value {
    match news {
        Some(news) => json!({"lines": news.lines, "pendingDismissal": news.pending_dismissal}),
        None => Value::Null,
    }
}

/// The answer of the prepare task: warehouse id, reusable session, computes,
/// and what is news of the session's last restart.
async fn prepare(client: ApiClient, warehouse: &str, seen: &SeenStore) -> anyhow::Result<Value> {
    let lake = Lakehouse::new(client.clone());
    let warehouses = lake.warehouses().await?;
    let found = pick_warehouse(&warehouses, warehouse).ok_or_else(|| {
        anyhow::anyhow!("You can't see warehouse {warehouse} (or it was deleted).")
    })?;
    let remembered = crate::sql::remembered_session(&client.resolved().profile, &found.name);
    let mut reusable = None;
    let mut status = None;
    if let Some(id) = remembered {
        if let Ok(state) = lake.session_state(&id).await {
            if session::is_reusable(&state) {
                reusable = Some(id);
                status = Some(state);
            }
        }
    }
    let mut news = Value::Null;
    if let (Some(id), Some(session::RUNNING)) = (&reusable, status.as_deref()) {
        // A failed read only means nothing is said about restarts.
        if let Ok(queries) = lake.session_queries(id).await {
            let now = crate::cmd::job_fix::now_ms();
            news = news_json(restart_news::report(seen, id, &queries, false, now).as_ref());
        }
    }
    let computes = if reusable.is_some() {
        Vec::new()
    } else {
        lake.computes().await?
    };
    Ok(json!({
        "warehouseId": found.id,
        "session": reusable,
        "sessionStatus": status,
        "restartNews": news,
        "computes": computes
            .iter()
            .map(|c| json!({"id": c.id, "name": c.name, "description": c.description}))
            .collect::<Vec<_>>(),
    }))
}

/// Starts a session with the web editor's worker counts and remembers it
/// for `gz sql`, even if the view was closed meanwhile, so it is never left
/// running unknown.
async fn start(
    client: ApiClient,
    warehouse_id: i64,
    warehouse: &str,
    compute: &Compute,
) -> anyhow::Result<Value> {
    let profile = client.resolved().profile_name.clone();
    let session = Lakehouse::new(client)
        .start(compute.id, warehouse_id, Workers::default())
        .await?;
    // The session works even if the profile can't be saved; gz sql will
    // just not find it again.
    let _ = crate::sql::remember_in_profile(&profile, |p| {
        p.sql_warehouse = Some(warehouse.to_string());
        p.sql_compute = Some(compute.name.clone());
        p.sql_session = Some(session.clone());
        p.sql_session_warehouse = Some(warehouse.to_string());
    });
    Ok(json!({"session": session}))
}

fn outcome_json(reply: &Reply, seconds: f64, reuse: Option<&Reuse>) -> Value {
    let mut answer = match reply {
        Reply::Rows(page) => json!({
            "columns": page.columns,
            "rows": page.rows,
            "pageNumber": page.page_number,
            "hasMore": page.has_more,
            "totalRecords": page.total_records,
            "seconds": seconds,
        }),
        Reply::Done(message) => json!({"message": message, "seconds": seconds}),
        Reply::Stored | Reply::Running => json!({"message": "Finished.", "seconds": seconds}),
    };
    if let Some(reuse) = reuse {
        answer["reuse"] = reuse.to_json();
    }
    answer
}

fn output_of(answer: &Value, is_exact: bool) -> Output {
    let seconds = answer["seconds"].as_f64().unwrap_or_default();
    match answer["columns"].as_array() {
        Some(columns) => Output::Rows {
            page: Page {
                columns: columns
                    .iter()
                    .filter_map(|c| c.as_str().map(str::to_string))
                    .collect(),
                column_types: Vec::new(),
                rows: answer["rows"].as_array().cloned().unwrap_or_default(),
                page_number: answer["pageNumber"].as_u64().unwrap_or(1) as u32,
                has_more: answer["hasMore"].as_bool().unwrap_or(false),
                total_records: answer["totalRecords"].as_u64(),
            },
            seconds,
            reuse: reuse::parse(answer),
            is_exact,
        },
        None => Output::Message(
            answer["message"]
                .as_str()
                .unwrap_or("Statement executed.")
                .to_string(),
        ),
    }
}

impl View for SqlView {
    fn title(&self) -> String {
        format!("SQL on {}", self.warehouse)
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.prepare(ctx);
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Handled {
        if self.editing {
            self.on_edit_key(key, ctx);
            return Handled::Yes;
        }
        if self.history.is_some() {
            return self.on_history_key(key, ctx);
        }
        let busy = self.is_busy();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') if self.step == Step::Choose => {
                self.compute = self.compute.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') if self.step == Step::Choose => {
                self.compute = (self.compute + 1).min(self.computes.len().saturating_sub(1))
            }
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::PageUp => self.scroll_by(-(self.viewport as isize)),
            KeyCode::PageDown => self.scroll_by(self.viewport as isize),
            KeyCode::Enter if self.step == Step::Choose => self.start_session(ctx),
            KeyCode::Enter if !busy => self.run(ctx),
            KeyCode::Char('e') if !busy => self.editing = true,
            KeyCode::Char('h') if !busy => {
                self.scroll = 0;
                self.read_history(ctx, None);
            }
            KeyCode::Char('d') if self.pending_dismissal.is_some() => self.dismiss_restart(ctx),
            KeyCode::Char('n') if !busy && self.warehouse_id.is_some() => {
                self.session = None;
                self.step = Step::Choose;
                if self.computes.is_empty() {
                    self.prepare(ctx);
                }
            }
            KeyCode::Char('x') if matches!(self.step, Step::Running(_)) => self.cancel(ctx),
            KeyCode::Char('y') => ctx.copy(self.query.clone(), "query"),
            // A refresh would restart a session; keep it explicit.
            KeyCode::Char('r') => {}
            _ => return Handled::No,
        }
        Handled::Yes
    }

    fn on_fetched(&mut self, id: u64, result: Result<Value, String>, ctx: &mut Ctx) {
        if self.history.as_ref().and_then(|p| p.loading) == Some(id) {
            return self.history_read(result);
        }
        let answer = match (&self.step, result) {
            (Step::Preparing(i) | Step::Starting(i) | Step::Running(i), Ok(answer)) if *i == id => {
                answer
            }
            (Step::Running(i), Err(err)) if *i == id => return self.run_failed(err),
            (Step::Preparing(i) | Step::Starting(i), Err(err)) if *i == id => {
                self.step = Step::Failed(err);
                return;
            }
            // A cancel's or dismissal's answer, or one for a step left behind.
            (_, Err(err)) => return ctx.toast(Tone::Error, err),
            _ => return,
        };
        match self.step {
            Step::Preparing(_) => {
                self.prepared(&answer);
                if self.session.is_some() {
                    self.run(ctx);
                }
            }
            Step::Starting(_) => {
                self.session = answer["session"].as_str().map(str::to_string);
                self.step = Step::Ready;
                self.run(ctx);
            }
            Step::Running(_) => self.ran(&answer),
            _ => {}
        }
    }

    fn on_scroll(&mut self, delta: isize) {
        self.scroll_by(delta);
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, ui: RenderCtx) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::border(true))
            .title(Span::styled(format!(" {} ", self.title()), theme::title()))
            .title(
                Line::from(Span::styled(" ⏎ run · e edit · h history ", theme::muted()))
                    .alignment(Alignment::Right),
            )
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let width = inner.width as usize;
        let lines = self.lines(ui, width);
        self.viewport = inner.height as usize;
        self.line_count = lines.len();
        if self.history.is_some() {
            let before = self.lines_before_history(ui, width);
            self.follow_selection(before);
        }
        self.scroll_by(0);
        let shown: Vec<Line> = lines
            .into_iter()
            .skip(self.scroll)
            .take(self.viewport)
            .collect();
        frame.render_widget(Paragraph::new(shown).wrap(Wrap { trim: false }), inner);
        if self.line_count > self.viewport {
            render_scrollbar(frame, area, self.line_count - self.viewport, self.scroll);
        }
    }

    fn help(&self) -> Vec<HelpSection> {
        vec![HelpSection::new(
            "SQL",
            &[
                ("⏎", "start the session (first) / run the query"),
                ("e", "edit the query (⏎ runs, esc stops editing)"),
                (
                    "x",
                    "cancel the running query (a shown estimate stays, marked)",
                ),
                (
                    "h",
                    "your recent statements on this warehouse (⏎ puts one in the query, m older)",
                ),
                (
                    "d",
                    "dismiss what the session's last restart could not put back",
                ),
                ("n", "start a new session"),
                ("y", "copy the query"),
                ("↑ ↓  PgUp PgDn", "pick a compute / scroll the results"),
                ("esc", "close (the session keeps running for gz sql)"),
            ],
        )]
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.history.is_some() {
            return vec![
                ("↑↓", "pick"),
                ("⏎", "use"),
                ("m", "older"),
                ("esc", "close history"),
            ];
        }
        match self.step {
            Step::Choose => vec![("↑↓", "compute"), ("⏎", "start session"), ("esc", "back")],
            Step::Running(_) => vec![("x", "cancel"), ("esc", "back")],
            _ if self.editing => vec![("⏎", "run"), ("esc", "stop editing")],
            _ => vec![
                ("⏎", "run"),
                ("e", "edit"),
                ("h", "history"),
                ("y", "copy"),
                ("esc", "back"),
            ],
        }
    }

    fn is_busy(&self) -> bool {
        matches!(
            self.step,
            Step::Preparing(_) | Step::Starting(_) | Step::Running(_)
        )
    }

    fn is_typing(&self) -> bool {
        self.editing
    }
}

#[cfg(test)]
mod tests;
