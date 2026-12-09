//! A live stream's latest frame, polled every two seconds as the web does.
//! Each poll renews the stream's lease, so the stream keeps running while
//! this view is open; closing it lets the stream stop a minute later
//! unless someone else watches. Contract: `cmd::dataset_streams::watch`.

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

use super::{text_table, Ctx, Handled, Poller, RenderCtx, View};
use crate::cmd::dataset_streams::watch::{frame_heading, poll_state, PollState};
use crate::tui::errors::{self, Subject};
use crate::tui::format::text_of;
use crate::tui::help::HelpSection;
use crate::tui::theme;
use crate::tui::ui::widgets::render_scrollbar;

/// The web's STREAM_POLL_MS.
const POLL_EVERY: Duration = Duration::from_secs(2);

pub struct StreamFrames {
    stream_key: String,
    title: String,
    poller: Poller,
    pending: Option<u64>,
    seq: u64,
    frame: Option<Value>,
    /// Why the latest poll had no frame to show, when it did not.
    note: Option<String>,
    scroll: usize,
    viewport: usize,
}

impl StreamFrames {
    pub fn new(stream_key: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            stream_key: stream_key.into(),
            title: title.into(),
            poller: Poller::every(POLL_EVERY),
            pending: None,
            seq: 0,
            frame: None,
            note: Some("Waiting for the first frame…".into()),
            scroll: 0,
            viewport: 1,
        }
    }

    fn poll(&mut self, ctx: &mut Ctx) {
        if self.pending.is_some() {
            return;
        }
        let body = json!({"streams": [{"streamKey": self.stream_key, "afterSeq": self.seq}]});
        self.pending = Some(ctx.fetch_raw(
            "data",
            Method::POST,
            "/getdata/streamFrames".into(),
            Some(body),
        ));
    }

    fn take(&mut self, answer: &Value) {
        self.note = match poll_state(answer, &self.stream_key) {
            Ok(PollState::Frame(frame)) => {
                self.seq = frame["seq"].as_u64().unwrap_or(self.seq + 1);
                self.frame = Some(frame);
                None
            }
            Ok(PollState::Unchanged | PollState::Deferred) => self.note.take().filter(|_| self.frame.is_none()),
            Ok(PollState::Absent) => Some(
                "This stream is not running. Start it from the Designer or with `gz datasets streams start`.".into(),
            ),
            Ok(PollState::Denied(message) | PollState::Unavailable(message)) => Some(message),
            Err(err) => Some(err.to_string()),
        };
    }

    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(note) = &self.note {
            lines.push(Line::from(Span::styled(note.clone(), theme::muted())));
        }
        let Some(frame) = &self.frame else {
            return lines;
        };
        lines.push(Line::from(Span::styled(
            frame_heading(frame),
            theme::title(),
        )));
        let headers: Vec<String> = frame["schema"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["name"].as_str().map(str::to_string))
            .collect();
        let rows: Vec<Vec<String>> = frame["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| headers.iter().map(|h| text_of(&row[h.as_str()])).collect())
            .collect();
        if !headers.is_empty() {
            lines.extend(text_table::lines(&headers, &rows, width));
        }
        lines
    }
}

impl View for StreamFrames {
    fn title(&self) -> String {
        format!("Live · {}", self.title)
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.poll(ctx);
        self.poller.restart(ctx.now.instant);
    }

    fn on_key(&mut self, key: KeyEvent, _ctx: &mut Ctx) -> Handled {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll += 1,
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            _ => return Handled::No,
        }
        Handled::Yes
    }

    fn on_fetched(&mut self, id: u64, result: Result<Value, String>, _ctx: &mut Ctx) {
        if self.pending != Some(id) {
            return;
        }
        self.pending = None;
        match result {
            Ok(answer) => self.take(&answer),
            Err(err) => {
                self.note = Some(errors::explain(
                    &err,
                    Subject {
                        what: "this stream's frames",
                        service: "data",
                    },
                ))
            }
        }
    }

    fn on_tick(&mut self, ctx: &mut Ctx) {
        if self.poller.due(ctx.now.instant) {
            self.poll(ctx);
        }
    }

    fn refresh(&mut self, ctx: &mut Ctx) {
        self.poll(ctx);
    }

    fn render(&mut self, frame: &mut Frame, area: Rect, _ui: RenderCtx) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme::border(true))
            .title(Span::styled(format!(" {} ", self.title()), theme::title()))
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let lines = self.lines(inner.width as usize);
        self.viewport = inner.height.max(1) as usize;
        let total = lines.len();
        self.scroll = self.scroll.min(total.saturating_sub(self.viewport));
        let shown: Vec<Line> = lines
            .into_iter()
            .skip(self.scroll)
            .take(self.viewport)
            .collect();
        frame.render_widget(Paragraph::new(shown), inner);
        if total > self.viewport {
            render_scrollbar(frame, area, total - self.viewport, self.scroll);
        }
    }

    fn help(&self) -> Vec<HelpSection> {
        vec![HelpSection::new(
            "Live stream",
            &[
                ("↑ ↓", "scroll the rows"),
                ("r", "poll now"),
                (
                    "esc",
                    "stop watching (the stream stops a minute later unless watched)",
                ),
            ],
        )]
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        vec![("↑↓", "scroll"), ("esc", "stop watching")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_replaces_the_waiting_note_and_moves_the_cursor() {
        let mut view = StreamFrames::new("12:a", "orders");
        view.take(
            &json!({"success": true, "streams": [{"streamKey": "12:a", "state": "frame",
            "frame": {"seq": 4, "status": "live", "rows": [{"region": "EU", "orders": 8}],
                      "schema": [{"name": "region"}, {"name": "orders"}]}}]}),
        );
        assert_eq!(view.seq, 4);
        assert!(view.note.is_none());
        let text: Vec<String> = view.lines(60).iter().map(|l| l.to_string()).collect();
        assert!(text[0].starts_with("frame 4 · live"), "{text:?}");
        assert!(
            text.iter().any(|l| l.contains("EU") && l.contains('8')),
            "{text:?}"
        );
        view.take(&json!({"streams": [{"streamKey": "12:a", "state": "unchanged", "seq": 4}]}));
        assert!(view.frame.is_some() && view.note.is_none());
        view.take(&json!({"streams": [{"streamKey": "12:a", "state": "absent"}]}));
        assert!(view.note.as_deref().unwrap().contains("not running"));
    }
}
