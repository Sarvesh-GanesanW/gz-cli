//! Full-screen views stacked over the browser: a row's detail, and later a
//! dashboard, run viewer, lineage graph, search, usage charts…
//!
//! A view is one type implementing [`View`] in its own file. It gets keys,
//! fetch answers and clock ticks, and talks back to the app only through a
//! [`Ctx`]: fetching, pushing or popping views, toasts, notifications,
//! copying and running row actions. The app owns the [`ViewStack`]; Esc
//! pops the top view unless the view handles it.

pub mod asset_history;
pub mod cron;
pub mod detail;
pub mod form_host;
pub mod home;
pub mod lineage_graph;
pub mod notebook_run;
pub mod playground;
mod poll;
pub mod run_job;
pub mod run_log;
pub mod schedule_form;
pub mod schedule_run;
pub mod schema_browser;
pub mod search;
pub mod sql;
pub mod stream_frames;
pub mod table_preview;
pub mod text_table;
pub mod transcript;
pub mod usage;

pub use poll::Poller;

use crossterm::event::KeyEvent;
use ratatui::{layout::Rect, Frame};
use reqwest::Method;
use serde_json::Value;

use crate::http::ApiClient;
use crate::tui::app::{Place, Tone};
use crate::tui::clock::Now;
use crate::tui::fetch::{FetchReq, FetchTarget, Request, StreamItem, StreamReq, Task};
use crate::tui::help::HelpSection;
use crate::tui::nav::{ResourceId, Source};
use crate::tui::notify::Notification;
use crate::tui::palette::Action;
use crate::tui::screen::{ActionSpec, Goto, ScreenSpec};
use crate::tui::template::{Scope, TemplateError};

/// Stable id of a view on the stack; fetch answers are routed by it.
pub type ViewId = u64;

/// Whether a view used a key; unused keys fall through to the app's
/// defaults (Esc/q pop, `r` refresh, `?` help).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    Yes,
    No,
}

/// What the renderer passes a view each frame.
#[derive(Debug, Clone, Copy)]
pub struct RenderCtx {
    pub tick: u64,
    pub now_ms: i64,
}

pub trait View {
    /// Breadcrumb text ("GZS3", "Run 42").
    fn title(&self) -> String;
    /// Called once, right after the view is pushed: start fetches here.
    fn on_open(&mut self, _ctx: &mut Ctx) {}
    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Handled;
    /// The answer to a request this view sent with [`Ctx::fetch`].
    fn on_fetched(&mut self, _id: u64, _result: Result<Value, String>, _ctx: &mut Ctx) {}
    /// An event (or the end) of a stream this view follows with
    /// [`Ctx::stream`].
    fn on_stream(&mut self, _id: u64, _item: StreamItem, _ctx: &mut Ctx) {}
    /// About ten times a second; poll with a [`Poller`] here.
    fn on_tick(&mut self, _ctx: &mut Ctx) {}
    /// `r`, and after a row action changed something.
    fn refresh(&mut self, _ctx: &mut Ctx) {}
    fn on_scroll(&mut self, _delta: isize) {}
    fn render(&mut self, frame: &mut Frame, area: Rect, ui: RenderCtx);
    /// Keys for the `?` overlay, beyond the global ones.
    fn help(&self) -> Vec<HelpSection> {
        Vec::new()
    }
    /// Footer hints: `(key, what)`.
    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        vec![("esc", "back"), ("?", "help")]
    }
    fn is_busy(&self) -> bool {
        false
    }
    /// True for a view that is a place of its own (the dashboard) rather
    /// than something opened from the screen under it; the breadcrumb then
    /// starts at this view.
    fn stands_alone(&self) -> bool {
        false
    }
    /// True while the user types into the view, so `q` and `?` are text.
    fn is_typing(&self) -> bool {
        false
    }
}

/// The row an action or link acts on, and where it was started.
#[derive(Debug, Clone)]
pub struct RowContext {
    /// The row, merged with its loaded details in a detail view.
    pub row: Value,
    /// The row's title, typed to confirm destructive actions.
    pub title: Option<String>,
    /// Singular noun for messages ("connection").
    pub noun: &'static str,
    /// Its screen, for the action menu.
    pub spec: Option<&'static ScreenSpec>,
    /// Rows drilled through to reach it, nearest first.
    pub parents: Vec<Value>,
    /// Positional ids (`{0}`, `{1}`): the drill trail, then this row's id.
    pub ids: Vec<String>,
    /// The screen to refresh after the action.
    pub resource: Option<ResourceId>,
    /// The view it came from, refreshed (or closed) after the action.
    pub view: Option<ViewId>,
}

impl RowContext {
    /// A row that isn't on any table (a dashboard tile's item), so links
    /// can be followed from it.
    pub fn detached(row: Value) -> Self {
        Self {
            row,
            title: None,
            noun: "item",
            spec: None,
            parents: Vec::new(),
            ids: Vec::new(),
            resource: None,
            view: None,
        }
    }

    /// Template scope: `extra` (form values) first, then the row, then its
    /// parents; `$site` is the signed-in site.
    pub fn scope<'a>(&'a self, extra: Option<&'a Value>, site: Option<&str>) -> Scope<'a> {
        let mut scope = Scope::with_ids(&self.ids);
        for parent in self.parents.iter().rev() {
            scope = scope.nearest(parent);
        }
        scope = scope.nearest(&self.row);
        if let Some(extra) = extra {
            scope = scope.nearest(extra);
        }
        match site {
            Some(site) => scope.var("site", site),
            None => scope,
        }
    }
}

/// What a view asks the app to do; applied after the view returns.
#[allow(
    dead_code,
    reason = "spec vocabulary for the screens being converted next"
)]
pub enum Effect {
    Push(Box<dyn View>),
    Pop,
    Toast(Tone, String),
    Notify(Notification),
    Copy {
        text: String,
        what: String,
    },
    RunAction(&'static ActionSpec, RowContext),
    /// Lists the row's actions and links (from `RowContext::spec`).
    ActionMenu(RowContext),
    Follow(Goto, RowContext),
    Open(ResourceId),
    /// Opens a place (Back returns) and lists it in Recent under the label.
    Go(Place, String),
    /// Runs a palette command (open a conversation, start a chat…).
    Command(Action),
    /// Hands the terminal to work that needs all of it.
    HandOff(HandOff),
}

/// Work that needs the whole terminal: the TUI steps aside while it runs
/// and comes back when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOff {
    /// `gz jobs fix` in the current folder: this run, or the job's newest
    /// failure when `run` is `None`.
    FixRun {
        project: Option<i64>,
        job: i64,
        run: Option<String>,
    },
}

/// A view's handle on the app for one call.
pub struct Ctx<'a> {
    pub now: Now,
    /// The signed-in site, for `{$site}` in templates.
    pub site: Option<String>,
    /// gz code's local spend ledger for this profile, when there is one.
    pub ledger: Option<crate::spend::ledger::Ledger>,
    view: Option<ViewId>,
    /// Where a row action outside any view came from, for task answers.
    origin: (Option<ResourceId>, Option<ViewId>),
    next_id: &'a mut u64,
    outbox: &'a mut Vec<Request>,
    effects: Vec<Effect>,
}

impl<'a> Ctx<'a> {
    /// gz code's spend from the local ledger, for today in the user's
    /// zone; `None` without a ledger or when it can't be read.
    pub fn local_spend(&self) -> Option<crate::spend::ledger::Summary> {
        let today = crate::spend::day::on(self.now.epoch_ms / 1000);
        self.ledger.as_ref()?.summary(&today).ok()
    }

    pub fn new(
        now: Now,
        site: Option<String>,
        view: Option<ViewId>,
        next_id: &'a mut u64,
        outbox: &'a mut Vec<Request>,
    ) -> Self {
        Self {
            now,
            site,
            ledger: None,
            view,
            origin: (None, None),
            next_id,
            outbox,
            effects: Vec::new(),
        }
    }

    /// Tasks started outside a view report to this screen and view: their
    /// message is shown and both are refreshed.
    pub fn with_origin(self, resource: Option<ResourceId>, view: Option<ViewId>) -> Self {
        Self {
            origin: (resource, view),
            ..self
        }
    }

    /// The view this context belongs to, if any.
    pub fn view_id(&self) -> Option<ViewId> {
        self.view
    }

    /// Sends a request; the answer comes back to this view's `on_fetched`
    /// with the returned id (or, outside a view, failures are toasted).
    pub fn fetch_raw(
        &mut self,
        service: &str,
        method: Method,
        path: String,
        body: Option<Value>,
    ) -> u64 {
        let id = *self.next_id;
        *self.next_id += 1;
        let target = match self.view {
            Some(view) => FetchTarget::View(view),
            None => FetchTarget::Background,
        };
        self.outbox.push(Request::Fetch(FetchReq {
            id,
            target,
            service: service.to_string(),
            method,
            path,
            body,
        }));
        id
    }

    /// Runs async work with the API client (downloads, uploads, a lakehouse
    /// session); its answer comes back like [`Ctx::fetch_raw`]'s.
    pub fn run_task<F, Fut>(&mut self, label: impl Into<String>, run: F) -> u64
    where
        F: Fn(ApiClient) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
    {
        let id = *self.next_id;
        *self.next_id += 1;
        let target = match self.view {
            Some(view) => FetchTarget::View(view),
            None => FetchTarget::TaskDone {
                resource: self.origin.0,
                view: self.origin.1,
            },
        };
        self.outbox
            .push(Request::Task(Task::new(id, target, label, run)));
        id
    }

    /// Fills `source` from `scope` and sends it.
    pub fn fetch(&mut self, source: &Source, scope: &Scope) -> Result<u64, TemplateError> {
        let (path, body) = source.resolve(scope)?;
        Ok(self.fetch_raw(source.service, source.verb.method(), path, body))
    }

    /// Follows a run's event stream (`GET path` on `service`); its events
    /// come back to this view's `on_stream` with the returned id. Outside a
    /// view there is nobody to deliver to, so nothing is sent.
    pub fn stream(&mut self, service: &str, path: String) -> u64 {
        let id = *self.next_id;
        *self.next_id += 1;
        if let Some(view) = self.view {
            self.outbox.push(Request::Stream(StreamReq {
                id,
                view,
                service: service.to_string(),
                path,
            }));
        }
        id
    }

    /// Stops following stream `id`.
    pub fn stop_stream(&mut self, id: u64) {
        self.outbox.push(Request::StopStream { id });
    }

    pub fn push(&mut self, view: Box<dyn View>) {
        self.effects.push(Effect::Push(view));
    }

    #[allow(
        dead_code,
        reason = "spec vocabulary for the screens being converted next"
    )]
    pub fn pop(&mut self) {
        self.effects.push(Effect::Pop);
    }

    pub fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        self.effects.push(Effect::Toast(tone, text.into()));
    }

    #[allow(
        dead_code,
        reason = "spec vocabulary for the screens being converted next"
    )]
    pub fn notify(&mut self, notification: Notification) {
        self.effects.push(Effect::Notify(notification));
    }

    /// Copies `text` to the clipboard (OSC 52); `what` names it in the toast.
    pub fn copy(&mut self, text: impl Into<String>, what: impl Into<String>) {
        self.effects.push(Effect::Copy {
            text: text.into(),
            what: what.into(),
        });
    }

    pub fn effect(&mut self, effect: Effect) {
        self.effects.push(effect);
    }

    pub fn into_effects(self) -> Vec<Effect> {
        self.effects
    }
}

/// Views on top of the browser, last = on screen.
#[derive(Default)]
pub struct ViewStack {
    views: Vec<(ViewId, Box<dyn View>)>,
    next_id: ViewId,
}

impl ViewStack {
    pub fn push(&mut self, view: Box<dyn View>) -> ViewId {
        self.next_id += 1;
        self.views.push((self.next_id, view));
        self.next_id
    }

    pub fn pop(&mut self) -> Option<Box<dyn View>> {
        self.views.pop().map(|(_, view)| view)
    }

    pub fn clear(&mut self) {
        self.views.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.views.len()
    }

    pub fn top(&self) -> Option<(ViewId, &dyn View)> {
        self.views.last().map(|(id, view)| (*id, view.as_ref()))
    }

    pub fn top_mut(&mut self) -> Option<(ViewId, &mut Box<dyn View>)> {
        self.views.last_mut().map(|(id, view)| (*id, view))
    }

    pub fn get_mut(&mut self, id: ViewId) -> Option<&mut Box<dyn View>> {
        self.views
            .iter_mut()
            .find(|(view_id, _)| *view_id == id)
            .map(|(_, view)| view)
    }

    pub fn ids(&self) -> Vec<ViewId> {
        self.views.iter().map(|(id, _)| *id).collect()
    }

    pub fn titles(&self) -> Vec<String> {
        self.views.iter().map(|(_, view)| view.title()).collect()
    }

    /// The titles from the topmost view that stands alone, when there is one.
    pub fn standalone_titles(&self) -> Option<Vec<String>> {
        let from = self.views.iter().rposition(|(_, v)| v.stands_alone())?;
        Some(self.views[from..].iter().map(|(_, v)| v.title()).collect())
    }

    pub fn any_busy(&self) -> bool {
        self.views.iter().any(|(_, view)| view.is_busy())
    }
}
