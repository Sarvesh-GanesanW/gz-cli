//! Run a notebook to the end: pick a runtime and compute, give parameters,
//! then follow the run until it finishes, with `s` to stop it. The body is
//! `gz notebooks run`'s own (`cmd::notebook_runs::start_body`), so a TUI
//! run matches the CLI; the contract is documented there.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph},
    Frame,
};
use reqwest::Method;
use serde_json::{json, Value};

use super::form_host::HostedForm;
use super::{Ctx, Handled, Poller, RenderCtx, RowContext, View};
use crate::cmd::notebook_runs::{
    run_fields, start_body, NotebookRunArgs, MAX_TIMEOUT_SECS, MIN_TIMEOUT_SECS,
};
use crate::tui::app::Tone;
use crate::tui::errors::{self, Subject};
use crate::tui::fields;
use crate::tui::format::text_of;
use crate::tui::help::HelpSection;
use crate::tui::nav::Source;
use crate::tui::overlay::form::Outcome;
use crate::tui::screen::{Choices, FieldKind, FormField, FormSpec};
use crate::tui::theme::{self, BadgeTone};

static RUN_FORM: FormSpec = FormSpec {
    title: "Run notebook",
    submit: "Run",
    fields: &[
        FormField::new(
            "rte",
            "Runtime",
            FieldKind::Select(Choices::Endpoint {
                source: Source::get("rtes", "/rte/image"),
                value: &["Name"],
                label: &["Name"],
            }),
        )
        .required(),
        FormField::new(
            "compute",
            "Compute",
            FieldKind::Select(Choices::Endpoint {
                source: Source::get("rtes", "/rte/compute"),
                value: &["Id"],
                label: &["Description", "Name"],
            }),
        )
        .required(),
        FormField::new(
            "timeout",
            "Time limit (seconds)",
            FieldKind::Number {
                min: Some(MIN_TIMEOUT_SECS as f64),
                max: Some(MAX_TIMEOUT_SECS as f64),
            },
        )
        .default("3600")
        .hint("60 to 86400; then the run ends as TimedOut"),
        FormField::new("params", "Parameters", FieldKind::Multiline)
            .hint(r#"A JSON object, e.g. {"region": "north"}; empty runs the saved values"#),
        FormField::new("name", "Run name", FieldKind::Text).hint("Optional"),
    ],
};

/// The run view's poll; a notebook run is minutes, not seconds.
const POLL_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Choosing,
    Starting(u64),
    Following,
    /// `s` was pressed; `y` stops the run.
    ConfirmingStop,
}

pub struct NotebookRun {
    row: RowContext,
    form: Option<HostedForm>,
    step: Step,
    run_id: Option<String>,
    run: Value,
    pending: Option<u64>,
    poller: Poller,
    error: Option<String>,
}

impl NotebookRun {
    /// `row` is a notebook; its first parent is the project.
    pub fn new(row: &RowContext) -> Self {
        Self {
            row: row.clone(),
            form: None,
            step: Step::Choosing,
            run_id: None,
            run: Value::Null,
            pending: None,
            poller: Poller::every(POLL_EVERY),
            error: None,
        }
    }

    fn ids(&self) -> Option<(i64, i64)> {
        let id = |v: &Value| {
            fields::lookup_any(v, &["Id", "id"])
                .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        };
        Some((id(self.row.parents.first()?)?, id(&self.row.row)?))
    }

    fn name(&self) -> String {
        fields::lookup_any(&self.row.row, &["name", "Name"]).map_or_else(String::new, text_of)
    }

    fn run_path(&self) -> Option<String> {
        let (project, notebook) = self.ids()?;
        Some(format!(
            "/jupyter/runs/{project}/{notebook}/{}",
            self.run_id.as_deref()?
        ))
    }

    /// The start body from the form's values.
    fn body(&self, values: &Value) -> Result<Value, String> {
        let (project_id, notebook_id) = self.ids().ok_or("This notebook has no project or id")?;
        let compute = values["compute"]
            .as_str()
            .and_then(|c| c.parse().ok())
            .ok_or("Pick a compute size")?;
        let params = values["params"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let args = NotebookRunArgs {
            project_id,
            notebook_id,
            compute,
            rte: values["rte"].as_str().unwrap_or_default().to_string(),
            gpu: 0,
            connections: Vec::new(),
            params: Vec::new(),
            params_json: params.map(str::to_string),
            run_timeout: values["timeout"].as_u64().unwrap_or(3600),
            name: values["name"].as_str().map(str::to_string),
            idempotency_key: None,
            wait: false,
        };
        start_body(&args).map_err(|err| err.to_string())
    }

    fn poll(&mut self, ctx: &mut Ctx) {
        if self.pending.is_some() {
            return;
        }
        if let Some(path) = self.run_path() {
            self.pending = Some(ctx.fetch_raw("mlops", Method::GET, path, None));
        }
    }

    fn is_finished(&self) -> bool {
        self.run["isFinished"] == json!(true)
    }

    fn run_lines(&self) -> Vec<Line<'static>> {
        let fields = run_fields(&self.run);
        let width = fields
            .iter()
            .map(|(label, _)| label.len())
            .max()
            .unwrap_or(0);
        let mut lines: Vec<Line<'static>> = fields
            .into_iter()
            .filter(|(_, value)| !value.is_empty() && value != crate::tui::format::MISSING)
            .map(|(label, value)| {
                Line::from(vec![
                    Span::styled(format!("{label:<width$}  "), theme::muted()),
                    Span::raw(value),
                ])
            })
            .collect();
        lines.push(Line::from(""));
        let hint = match (&self.step, self.is_finished()) {
            (Step::ConfirmingStop, _) => Span::styled(
                "Stop this run? Its cells stop; what ran so far is kept. y stop · n keep running",
                theme::badge(BadgeTone::Warn),
            ),
            (_, true) => Span::styled("The run has finished. esc closes", theme::muted()),
            _ => Span::styled(
                "Checking every 5 s · s stop the run · esc close (the run keeps going)",
                theme::muted(),
            ),
        };
        lines.push(Line::from(hint));
        lines
    }
}

impl View for NotebookRun {
    fn title(&self) -> String {
        format!("Run {}", self.name())
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        let site = ctx.site.clone();
        let scope = self.row.scope(None, site.as_deref());
        self.form = Some(HostedForm::open(&RUN_FORM, &scope, ctx));
    }

    fn on_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Handled {
        match self.step.clone() {
            Step::Starting(_) => {}
            Step::Choosing => {
                let Some(form) = self.form.as_mut() else {
                    return Handled::No;
                };
                match form.on_key(key) {
                    Outcome::Editing => {}
                    Outcome::Cancelled => ctx.pop(),
                    Outcome::Submitted(values) => match self.body(&values) {
                        Ok(body) => {
                            self.error = None;
                            let id = ctx.fetch_raw(
                                "mlops",
                                Method::POST,
                                "/jupyter/runs".into(),
                                Some(body),
                            );
                            self.step = Step::Starting(id);
                        }
                        Err(err) => self.error = Some(err),
                    },
                }
            }
            Step::Following => match key.code {
                KeyCode::Char('s') if !self.is_finished() => self.step = Step::ConfirmingStop,
                _ => return Handled::No,
            },
            Step::ConfirmingStop => match key.code {
                KeyCode::Char('y') => {
                    if let Some(path) = self.run_path() {
                        self.pending = Some(ctx.fetch_raw(
                            "mlops",
                            Method::POST,
                            format!("{path}/stop"),
                            None,
                        ));
                    }
                    self.step = Step::Following;
                }
                KeyCode::Char('n') | KeyCode::Esc => self.step = Step::Following,
                _ => {}
            },
        }
        Handled::Yes
    }

    fn on_fetched(&mut self, id: u64, result: Result<Value, String>, ctx: &mut Ctx) {
        if self.step == Step::Starting(id) {
            match result.map(|answer| answer["runId"].as_str().map(str::to_string)) {
                Ok(Some(run_id)) => {
                    ctx.toast(Tone::Ok, format!("Run of {} started", self.name()));
                    self.run_id = Some(run_id.clone());
                    self.run = json!({"runId": run_id, "status": "Pending"});
                    self.step = Step::Following;
                    self.poller.restart(ctx.now.instant);
                    self.poll(ctx);
                }
                Ok(None) => {
                    self.step = Step::Choosing;
                    self.error = Some("The run started but returned no run id to follow".into());
                }
                Err(err) => {
                    self.step = Step::Choosing;
                    let reason = errors::explain(
                        &err,
                        Subject {
                            what: "this notebook",
                            service: "mlops",
                        },
                    );
                    self.error = Some(format!("Run failed to start: {reason}"));
                }
            }
            return;
        }
        if self.pending == Some(id) {
            self.pending = None;
            match result {
                Ok(answer) if answer["run"].is_object() => {
                    self.run = answer["run"].clone();
                    self.error = None;
                }
                Ok(_) => {}
                Err(err) => {
                    self.error = Some(errors::explain(
                        &err,
                        Subject {
                            what: "this run",
                            service: "mlops",
                        },
                    ))
                }
            }
            return;
        }
        if let Some(form) = self.form.as_mut() {
            form.on_fetched(id, result);
        }
    }

    fn on_tick(&mut self, ctx: &mut Ctx) {
        let following = matches!(self.step, Step::Following | Step::ConfirmingStop);
        if following && !self.is_finished() && self.poller.due(ctx.now.instant) {
            self.poll(ctx);
        }
    }

    fn refresh(&mut self, ctx: &mut Ctx) {
        if self.run_id.is_some() {
            self.poll(ctx);
        }
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, _ui: RenderCtx) {
        let mut extra = Vec::new();
        if let Some(err) = &self.error {
            extra.push(Line::from(Span::styled(
                err.clone(),
                theme::badge(BadgeTone::Bad),
            )));
        }
        if matches!(self.step, Step::Choosing | Step::Starting(_)) {
            if let Step::Starting(_) = self.step {
                extra.push(Line::from(Span::styled(
                    "Starting the run…",
                    theme::muted(),
                )));
            }
            if let Some(form) = &self.form {
                form.render(frame, area, extra);
            }
            return;
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::border(true))
            .title(Span::styled(format!(" {} ", self.title()), theme::title()))
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let mut lines = self.run_lines();
        lines.extend(extra);
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn help(&self) -> Vec<HelpSection> {
        vec![HelpSection::new(
            "Notebook run",
            &[
                ("s", "stop the run (asks first)"),
                ("r", "check now"),
                ("esc", "close; the run keeps going"),
            ],
        )]
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        match self.step {
            Step::Choosing => vec![("tab", "next"), ("⏎", "run"), ("esc", "cancel")],
            _ => vec![("s", "stop"), ("esc", "close")],
        }
    }

    fn is_typing(&self) -> bool {
        self.step == Step::Choosing
    }

    fn is_busy(&self) -> bool {
        matches!(self.step, Step::Starting(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::test_support::*;
    use crate::tui::app::App;
    use crate::tui::fetch::{FetchReq, Request};

    fn notebook_row() -> RowContext {
        RowContext {
            row: json!({"id": 17, "name": "forecast"}),
            title: Some("forecast".into()),
            noun: "notebook",
            spec: None,
            parents: vec![json!({"Id": 4, "Name": "Sales"})],
            ids: vec!["4".into(), "17".into()],
            resource: None,
            view: None,
        }
    }

    fn request_to(app: &App, path: &str) -> FetchReq {
        app.outbox
            .iter()
            .rev()
            .find_map(|r| match r {
                Request::Fetch(f) if f.path == path => Some(f.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no request to {path}"))
    }

    fn reply(app: &mut App, path: &str, value: Value) {
        let req = request_to(app, path);
        app.fetched(req.id, req.target, Ok(value));
    }

    #[test]
    fn runs_with_the_chosen_runtime_then_follows_and_stops_after_asking() {
        let mut app = app();
        app.push_view(Box::new(NotebookRun::new(&notebook_row())));
        reply(
            &mut app,
            "/rte/image",
            json!([{"Name": "gz-rte-duckdb-sklearn:1.0.0"}]),
        );
        reply(
            &mut app,
            "/rte/compute",
            json!([{"Id": 1006, "Name": "small", "Description": "Small"}]),
        );
        press(&mut app, &[KeyCode::Enter]);
        let start = request_to(&app, "/jupyter/runs");
        assert_eq!(start.method, Method::POST);
        assert_eq!(
            start.body.unwrap(),
            json!({"projectId": 4, "notebookId": 17, "computeId": 1006,
                   "rteName": "gz-rte-duckdb-sklearn:1.0.0", "gpuSize": 0, "timeoutSeconds": 3600})
        );
        let run_id = "0123456789abcdef0123456789abcdef";
        reply(
            &mut app,
            "/jupyter/runs",
            json!({"success": true, "runId": run_id, "isNew": true}),
        );
        let path = format!("/jupyter/runs/4/17/{run_id}");
        reply(
            &mut app,
            &path,
            json!({"success": true, "run": {"runId": run_id, "status": "Running",
            "isFinished": false, "cellCount": 9, "executedCellCount": 3}}),
        );
        let screen = draw(&mut app, 100, 30);
        assert!(screen.contains("Running · 3 of 9 cells"), "{screen}");
        press(&mut app, &[KeyCode::Char('s')]);
        assert!(draw(&mut app, 100, 30).contains("Stop this run?"));
        press(&mut app, &[KeyCode::Char('y')]);
        let stop = request_to(&app, &format!("{path}/stop"));
        assert_eq!(stop.method, Method::POST);
    }
}
