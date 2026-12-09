//! A lineage asset's data movement and schema versions, the same rows
//! `gz jobs lineage movement` and `versions` print (contracts and row
//! builders in `cmd::lineage_history`).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph},
    Frame,
};
use reqwest::Method;
use serde_json::Value;

use super::{text_table, Ctx, Handled, RenderCtx, View};
use crate::cmd::lineage_history::{
    movement_links, movement_notes, version_rows, versions_summary, DEFAULT_VERSIONS,
    MOVEMENT_COLUMNS, VERSION_COLUMNS,
};
use crate::tui::errors::{self, Subject};
use crate::tui::format::text_of;
use crate::tui::help::HelpSection;
use crate::tui::theme;
use crate::tui::ui::widgets::render_scrollbar;

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Loading(u64),
    Ready(Value),
    Failed(String),
}

pub struct AssetHistory {
    asset_id: i64,
    title: String,
    movement: Part,
    versions: Part,
    scroll: usize,
    viewport: usize,
}

const MOVEMENT_HEADERS: [&str; 4] = ["From", "Through", "To", "Evidence"];
const VERSION_HEADERS: [&str; 7] = [
    "Version", "Observed", "Columns", "Added", "Removed", "Changed", "Seen in",
];

impl AssetHistory {
    pub fn new(asset_id: i64, title: impl Into<String>) -> Self {
        Self {
            asset_id,
            title: title.into(),
            movement: Part::Failed(String::new()),
            versions: Part::Failed(String::new()),
            scroll: 0,
            viewport: 1,
        }
    }

    fn fetch(&mut self, ctx: &mut Ctx) {
        let base = format!("/etl/lineage/assets/{}", self.asset_id);
        self.movement =
            Part::Loading(ctx.fetch_raw("etl", Method::GET, format!("{base}/movement"), None));
        self.versions = Part::Loading(ctx.fetch_raw(
            "etl",
            Method::GET,
            format!("{base}/versions?limit={DEFAULT_VERSIONS}&offset=0"),
            None,
        ));
    }

    fn table(
        columns: &[&str],
        headers: &[&str],
        rows: &[Value],
        width: usize,
    ) -> Vec<Line<'static>> {
        let headers: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
        let cells: Vec<Vec<String>> = rows
            .iter()
            .map(|row| columns.iter().map(|c| text_of(&row[*c])).collect())
            .collect();
        text_table::lines(&headers, &cells, width)
    }

    /// What a part still loading or failed shows.
    fn waiting(part: &Part, what: &str) -> Vec<Line<'static>> {
        match part {
            Part::Loading(_) => vec![Line::from(Span::styled(
                format!("Reading {what}…"),
                theme::muted(),
            ))],
            Part::Failed(err) => vec![Line::from(Span::styled(
                err.clone(),
                theme::badge(theme::BadgeTone::Bad),
            ))],
            Part::Ready(_) => Vec::new(),
        }
    }

    fn movement_lines(answer: &Value, width: usize) -> Vec<Line<'static>> {
        let movement = &answer["movement"];
        let links = movement_links(movement);
        let mut lines = if links.is_empty() {
            vec![Line::from(Span::styled(
                "No job, dataset or chart reads or writes it yet.",
                theme::muted(),
            ))]
        } else {
            Self::table(&MOVEMENT_COLUMNS, &MOVEMENT_HEADERS, &links, width)
        };
        for note in movement_notes(movement) {
            lines.push(Line::from(Span::styled(note, theme::muted())));
        }
        lines
    }

    fn version_lines(history: &Value, width: usize) -> Vec<Line<'static>> {
        let rows = version_rows(history);
        if rows.is_empty() {
            return vec![Line::from(Span::styled(
                "No schema versions recorded.",
                theme::muted(),
            ))];
        }
        let mut lines = Self::table(&VERSION_COLUMNS, &VERSION_HEADERS, &rows, width);
        let summary =
            versions_summary(history).replace("next page:", "more with `gz jobs lineage versions`");
        lines.push(Line::from(Span::styled(summary, theme::muted())));
        lines
    }

    fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![Line::from(Span::styled("Data movement", theme::title()))];
        lines.extend(match &self.movement {
            Part::Ready(answer) => Self::movement_lines(answer, width),
            other => Self::waiting(other, "the data movement"),
        });
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("Schema versions", theme::title())));
        lines.extend(match &self.versions {
            Part::Ready(history) => Self::version_lines(history, width),
            other => Self::waiting(other, "the schema versions"),
        });
        lines
    }
}

impl View for AssetHistory {
    fn title(&self) -> String {
        format!("History of {}", self.title)
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.fetch(ctx);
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
        let (part, what) = if self.movement == Part::Loading(id) {
            (&mut self.movement, "this asset's data movement")
        } else if self.versions == Part::Loading(id) {
            (&mut self.versions, "this asset's schema versions")
        } else {
            return;
        };
        *part = match result {
            Ok(answer) => Part::Ready(answer),
            Err(err) => Part::Failed(errors::explain(
                &err,
                Subject {
                    what,
                    service: "etl",
                },
            )),
        };
    }

    fn refresh(&mut self, ctx: &mut Ctx) {
        self.fetch(ctx);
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
            "Asset history",
            &[("↑ ↓", "scroll"), ("r", "read it again"), ("esc", "back")],
        )]
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        vec![("↑↓", "scroll"), ("esc", "back")]
    }

    fn is_busy(&self) -> bool {
        matches!(self.movement, Part::Loading(_)) || matches!(self.versions, Part::Loading(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn movement_and_versions_read_as_tables() {
        let mut view = AssetHistory::new(3601, "mart.orders");
        view.movement = Part::Ready(json!({"movement": {"graph": {
            "assets": [{"assetId": 1, "qualifiedName": "raw.orders"}, {"assetId": 2, "qualifiedName": "mart.orders"}],
            "relations": [{"sourceAssetId": 1, "targetAssetId": 2, "jobVersionId": 5, "runId": 9}],
            "jobVersions": [{"jobVersionId": 5, "jobName": "nightly"}]}}}));
        view.versions = Part::Ready(json!({"versions": [{"versionNumber": 2,
            "schema": {"columns": [{"name": "id"}]}, "changeSummary": {"added": [{"name": "id"}]}}],
            "total": 1, "offset": 0, "hasMore": false}));
        let text: Vec<String> = view.lines(100).iter().map(|l| l.to_string()).collect();
        assert!(
            text.iter().any(|l| l.contains("raw.orders")
                && l.contains("job nightly")
                && l.contains("runtime")),
            "{text:#?}"
        );
        assert!(text.iter().any(|l| l.starts_with("Schema versions")));
        assert!(
            text.iter().any(|l| l.contains("1-1 of 1 versions")),
            "{text:#?}"
        );
    }
}
