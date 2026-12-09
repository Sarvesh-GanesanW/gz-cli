//! Progressive estimates of a running query: what
//! `GET /lakehouse/queryestimate/{sessionId}/{queryExecutionId}` answers
//! (groundzero-iceberg-provider-api app_routes/lakehouse_queries.py:153,
//! iceberg/lakehouse_query_client.py:146) while a statement submitted with
//! `progressive: true` runs, and how it is shown.
//!
//! The reply's shape is checked as the web editor checks it
//! (ground-zero pages/Utils/lakehouseEstimateSchema.js); the view, its
//! phases and every sentence follow
//! pages/lakehouse/TabsContainer/progressiveEstimateModel.js and the cells
//! pages/lakehouse/DatabaseCodeEditor/estimateCells.js. Every figure is
//! the session's own; estimates are marked `≈` with their `±` range.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::{json, Map, Value};

use crate::sql::results::{self, Page};
use crate::sql::reuse::grouped;
use crate::tui::theme;

pub const FALLBACK_NOTE: &str =
    "Estimates stopped. The exact answer shows when the statement finishes.";
pub const UNREADABLE_MESSAGE: &str =
    "Estimates could not be read for this query. The exact answer still shows when it finishes.";
const PENDING_TEXT: &str = "…";
const PENDING_COLUMN_NOTE: &str =
    "This value cannot be estimated honestly from part of the data. It shows with the exact answer.";
const CRORE: f64 = 1e7;
const LAKH: f64 = 1e5;
const MIN_DIGITS: i32 = 2;
const MAX_DIGITS: i32 = 4;

/// Where estimating stands, as the session says (`ESTIMATE_PHASES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstimatePhase {
    Estimating,
    /// The session has the exact answer; its rows are loading.
    Exact,
    Stopped,
    Failed,
    /// Estimating gave up (too many groups); the statement runs on.
    Fallback,
}

impl EstimatePhase {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "estimating" => Self::Estimating,
            "exact" => Self::Exact,
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            "fallback" => Self::Fallback,
            _ => return None,
        })
    }

    /// No newer estimate follows, whatever the query does.
    pub fn is_final(self) -> bool {
        matches!(self, Self::Fallback | Self::Failed)
    }
}

/// What one estimate column holds (`COLUMN_KINDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    Key,
    Estimate,
    AtMost,
    AtLeast,
    Pending,
}

impl ColumnKind {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "key" => Self::Key,
            "estimate" => Self::Estimate,
            "atMost" => Self::AtMost,
            "atLeast" => Self::AtLeast,
            "pending" => Self::Pending,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EstimateRow {
    pub values: Vec<Value>,
    pub margins: Vec<Option<f64>>,
}

/// A full estimate, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub version: u64,
    pub phase: EstimatePhase,
    pub fraction_read: f64,
    pub tasks_read: u64,
    pub tasks_total: u64,
    pub confidence: f64,
    pub elapsed_ms: f64,
    pub column_names: Vec<String>,
    pub columns: Vec<ColumnKind>,
    pub rows: Vec<EstimateRow>,
    pub groups_seen: u64,
    pub rows_shown: u64,
    pub rows_total: u64,
    pub groups_final: bool,
    pub notes: Vec<String>,
    pub column_notes: Vec<Option<String>>,
}

/// The query's state in an estimate reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl QueryState {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "RUNNING" => Self::Running,
            "SUCCEEDED" => Self::Succeeded,
            "FAILED" => Self::Failed,
            "CANCELLED" => Self::Cancelled,
            _ => return None,
        })
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// The `estimate` of a reply.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplyEstimate {
    /// None published yet.
    Nothing,
    /// Nothing newer than the version asked `after`.
    Unchanged,
    Full(Box<Estimate>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct EstimateReply {
    pub query_id: String,
    pub status: QueryState,
    pub estimate: ReplyEstimate,
}

impl EstimateReply {
    /// No newer estimate can come: the query ended, or estimating did.
    pub fn is_over(&self) -> bool {
        let final_phase = matches!(&self.estimate, ReplyEstimate::Full(e) if e.phase.is_final());
        self.status.is_terminal() || final_phase
    }
}

/// A reply that breaks the contract (the web's `EstimateShapeError`).
fn shape(field: &str, detail: &str) -> String {
    format!("The estimate reply has an unexpected {field}: {detail}.")
}

fn count(estimate: &Value, field: &str) -> Result<u64, String> {
    estimate[field]
        .as_u64()
        .ok_or_else(|| shape(field, "expected a whole number ≥ 0"))
}

fn fraction(estimate: &Value, field: &str) -> Result<f64, String> {
    estimate[field]
        .as_f64()
        .filter(|v| (0.0..=1.0).contains(v))
        .ok_or_else(|| shape(field, "expected a number from 0 to 1"))
}

fn strings(value: &Value, field: &str, detail: &str) -> Result<Vec<String>, String> {
    value
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|n| n.as_str().map(str::to_string))
                .collect()
        })
        .ok_or_else(|| shape(field, detail))
}

/// The `response` of a queryestimate reply:
/// `{queryExecutionId, status, estimate}`.
pub fn parse_reply(response: &Value) -> Result<EstimateReply, String> {
    if !response.is_object() {
        return Err(shape("response", "expected an object"));
    }
    let query_id = response["queryExecutionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| shape("queryExecutionId", "expected the query id"))?;
    let status = response["status"]
        .as_str()
        .and_then(QueryState::parse)
        .ok_or_else(|| shape("status", &format!("\"{}\"", response["status"])))?;
    let estimate = match &response["estimate"] {
        Value::Null => ReplyEstimate::Nothing,
        value if value["unchanged"] == json!(true) => {
            count(value, "version")?;
            ReplyEstimate::Unchanged
        }
        value => ReplyEstimate::Full(Box::new(parse_estimate(value)?)),
    };
    Ok(EstimateReply {
        query_id: query_id.to_string(),
        status,
        estimate,
    })
}

fn parse_estimate(estimate: &Value) -> Result<Estimate, String> {
    if !estimate.is_object() {
        return Err(shape("estimate", "expected an object"));
    }
    let phase = estimate["phase"]
        .as_str()
        .and_then(EstimatePhase::parse)
        .ok_or_else(|| shape("phase", &format!("\"{}\"", estimate["phase"])))?;
    let groups_final = estimate["groupsFinal"]
        .as_bool()
        .ok_or_else(|| shape("groupsFinal", "expected true or false"))?;
    let elapsed_ms = estimate["elapsedMs"]
        .as_f64()
        .filter(|ms| *ms >= 0.0)
        .ok_or_else(|| shape("elapsedMs", "expected a number ≥ 0"))?;
    let column_names = parse_schema(&estimate["schema"])?;
    let width = column_names.len();
    Ok(Estimate {
        version: count(estimate, "version")?,
        phase,
        fraction_read: fraction(estimate, "fractionRead")?,
        tasks_read: count(estimate, "tasksRead")?,
        tasks_total: count(estimate, "tasksTotal")?,
        confidence: fraction(estimate, "confidence")?,
        elapsed_ms,
        columns: parse_columns(&estimate["columns"], width)?,
        rows: parse_rows(&estimate["rows"], width)?,
        column_names,
        groups_seen: count(estimate, "groupsSeen")?,
        rows_shown: count(estimate, "rowsShown")?,
        rows_total: count(estimate, "rowsTotal")?,
        groups_final,
        notes: strings(&estimate["notes"], "notes", "expected a list of sentences")?,
        column_notes: parse_column_notes(&estimate["columnNotes"], width)?,
    })
}

fn parse_schema(schema: &Value) -> Result<Vec<String>, String> {
    let columns = schema
        .as_array()
        .ok_or_else(|| shape("schema", "expected a list of columns"))?;
    columns
        .iter()
        .enumerate()
        .map(|(i, column)| {
            column["name"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| shape(&format!("schema[{i}]"), "expected { name, type }"))
        })
        .collect()
}

fn parse_columns(columns: &Value, width: usize) -> Result<Vec<ColumnKind>, String> {
    let kinds = columns
        .as_array()
        .filter(|kinds| kinds.len() == width)
        .ok_or_else(|| {
            shape(
                "columns",
                &format!("expected {width} column kinds, one per schema column"),
            )
        })?;
    kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
            kind.as_str()
                .and_then(ColumnKind::parse)
                .ok_or_else(|| shape(&format!("columns[{i}]"), &kind.to_string()))
        })
        .collect()
}

fn parse_rows(rows: &Value, width: usize) -> Result<Vec<EstimateRow>, String> {
    let rows = rows
        .as_array()
        .ok_or_else(|| shape("rows", "expected a list of rows"))?;
    rows.iter()
        .enumerate()
        .map(|(i, row)| parse_row(row, i, width))
        .collect()
}

fn parse_row(row: &Value, index: usize, width: usize) -> Result<EstimateRow, String> {
    let field = format!("rows[{index}]");
    let values = row["values"].as_array().filter(|v| v.len() == width);
    let margins = row["margins"].as_array().filter(|m| m.len() == width);
    let (Some(values), Some(margins)) = (values, margins) else {
        return Err(shape(
            &field,
            &format!("expected {{ values, margins }} with {width} entries each"),
        ));
    };
    let margins = margins
        .iter()
        .enumerate()
        .map(|(column, margin)| match margin {
            Value::Null => Ok(None),
            value => value
                .as_f64()
                .filter(|m| *m >= 0.0)
                .map(Some)
                .ok_or_else(|| {
                    shape(
                        &format!("{field}.margins[{column}]"),
                        "expected null or a number ≥ 0",
                    )
                }),
        })
        .collect::<Result<_, _>>()?;
    Ok(EstimateRow {
        values: values.clone(),
        margins,
    })
}

/// One note per column; sessions from before `columnNotes` send none.
fn parse_column_notes(notes: &Value, width: usize) -> Result<Vec<Option<String>>, String> {
    if notes.is_null() {
        return Ok(vec![None; width]);
    }
    let problem = || {
        shape(
            "columnNotes",
            &format!("expected {width} entries, each a sentence or null"),
        )
    };
    let notes = notes
        .as_array()
        .filter(|n| n.len() == width)
        .ok_or_else(problem)?;
    notes
        .iter()
        .map(|note| match note {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.clone())),
            _ => Err(problem()),
        })
        .collect()
}

/// What a progressive run passes on while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum EstimateUpdate {
    /// The view changed; `None` when the estimate was dropped.
    View(Option<EstimateView>),
    /// A reply broke the contract; no more estimates are read.
    Unreadable,
}

/// Hears a progressive run's updates (from the run's task).
pub type EstimateSink = std::sync::Arc<dyn Fn(EstimateUpdate) + Send + Sync>;

// ---------- the view ----------

/// What is on show for a progressive query (`VIEW_PHASES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewPhase {
    Estimating,
    /// The exact answer is ready; its rows are loading.
    Settling,
    /// The exact rows are on show.
    Exact,
    /// Stopped by the user; the last estimate stays, marked.
    Stopped,
    /// Estimating gave up and the statement runs on normally.
    Fallback,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EstimateView {
    pub phase: ViewPhase,
    /// `None` once the exact answer is on show.
    pub estimate: Option<Box<Estimate>>,
    pub has_shown_rows: bool,
}

/// How a statement ended, as the view needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    Succeeded,
    Cancelled,
    Failed,
}

fn view_phase(phase: EstimatePhase) -> ViewPhase {
    match phase {
        EstimatePhase::Estimating => ViewPhase::Estimating,
        EstimatePhase::Exact => ViewPhase::Settling,
        EstimatePhase::Stopped => ViewPhase::Stopped,
        // A failed estimate drops the view before this is asked.
        EstimatePhase::Fallback | EstimatePhase::Failed => ViewPhase::Fallback,
    }
}

/// What changed after one reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Same,
    /// A new view, or `None` when the estimate was dropped (it failed).
    To(Option<EstimateView>),
}

/// The view after one queryestimate reply (`nextEstimateView`).
pub fn next_view(view: Option<&EstimateView>, reply: &EstimateReply) -> Change {
    let ReplyEstimate::Full(estimate) = &reply.estimate else {
        return Change::Same;
    };
    let shown_version = view.and_then(|v| v.estimate.as_ref()).map(|e| e.version);
    if shown_version.is_some_and(|version| estimate.version <= version) {
        return Change::Same;
    }
    if estimate.phase == EstimatePhase::Failed {
        return Change::To(None);
    }
    Change::To(Some(EstimateView {
        phase: view_phase(estimate.phase),
        has_shown_rows: view.is_some_and(|v| v.has_shown_rows) || !estimate.rows.is_empty(),
        estimate: Some(estimate.clone()),
    }))
}

impl EstimateView {
    fn row_count(&self) -> usize {
        self.estimate.as_ref().map_or(0, |e| e.rows.len())
    }

    /// Estimate rows are on show in place of a result.
    pub fn has_estimate_rows(&self) -> bool {
        matches!(
            self.phase,
            ViewPhase::Estimating | ViewPhase::Settling | ViewPhase::Stopped
        ) && self.row_count() > 0
    }

    /// The view once the statement settled (`settledView`): the exact answer
    /// replaces shown estimates, a stop keeps them marked, a failure drops
    /// them.
    pub fn settled(&self, how: Settled) -> Option<EstimateView> {
        match how {
            Settled::Cancelled => self.stopped(),
            Settled::Succeeded if self.has_shown_rows => Some(EstimateView {
                phase: ViewPhase::Exact,
                estimate: None,
                has_shown_rows: true,
            }),
            Settled::Succeeded | Settled::Failed => None,
        }
    }

    fn stopped(&self) -> Option<EstimateView> {
        if self.has_estimate_rows() {
            return Some(EstimateView {
                phase: ViewPhase::Stopped,
                ..self.clone()
            });
        }
        (self.phase == ViewPhase::Exact).then(|| self.clone())
    }

    /// Why estimates gave way to a normal run, in the session's words.
    pub fn fallback_note(&self) -> Option<String> {
        (self.phase == ViewPhase::Fallback).then(|| {
            self.estimate
                .as_ref()
                .and_then(|e| e.notes.first().cloned())
                .unwrap_or_else(|| FALLBACK_NOTE.to_string())
        })
    }

    /// The status pill: `Estimate · 12% read`, `Stopped · estimate from 37%
    /// read`, or `Exact`; nothing when there is nothing progressive to say.
    pub fn pill(&self) -> Option<String> {
        if self.phase == ViewPhase::Exact {
            return Some("Exact".to_string());
        }
        if !self.has_estimate_rows() {
            return None;
        }
        let read = percent_read(self.estimate.as_ref()?.fraction_read);
        Some(match self.phase {
            ViewPhase::Stopped => format!("Stopped · estimate from {read} read"),
            _ => format!("Estimate · {read} read"),
        })
    }

    /// The Messages line of a stop that kept an estimate.
    pub fn stopped_message(&self) -> Option<String> {
        let estimate = self.estimate.as_ref()?;
        Some(format!(
            "Query stopped. An estimate from {} of the data is shown; it is not an exact answer.",
            percent_read(estimate.fraction_read)
        ))
    }

    /// The quiet line over the estimate rows: what they are.
    fn about_line(&self, estimate: &Estimate) -> String {
        if self.phase == ViewPhase::Stopped {
            return format!(
                "Stopped early: estimates from {} of the data, not exact answers. Run the query again for the exact answer.",
                percent_read(estimate.fraction_read)
            );
        }
        let firms_up = "Estimates firm up as more data is read.";
        if estimate.groups_final {
            firms_up.to_string()
        } else {
            format!("{firms_up} Rows may still appear, move or drop out.")
        }
    }

    /// Everything to draw, `max_rows` estimate rows at most.
    pub fn lines(&self, width: usize, max_rows: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(note) = self.fallback_note() {
            lines.extend(wrapped(&note, width, theme::muted()));
            return lines;
        }
        let Some(pill) = self.pill() else {
            return lines;
        };
        let tone = match self.phase {
            ViewPhase::Stopped => Style::default().fg(theme::WARN),
            ViewPhase::Exact => Style::default().fg(theme::OK),
            _ => theme::brand(),
        };
        lines.push(Line::from(Span::styled(
            pill,
            tone.add_modifier(Modifier::BOLD),
        )));
        let Some(estimate) = self.estimate.as_ref().filter(|_| self.has_estimate_rows()) else {
            return lines;
        };
        lines.extend(wrapped(&self.about_line(estimate), width, theme::muted()));
        let page = as_page(estimate, max_rows);
        lines.extend(results::render(&page, width, false));
        let mut footer = rows_label(estimate);
        if page.rows.len() < estimate.rows.len() {
            footer.push_str(&format!(" · {} on screen", page.rows.len()));
        }
        lines.push(Line::from(Span::styled(
            footer,
            theme::muted().add_modifier(Modifier::ITALIC),
        )));
        lines.extend(wrapped(&detail(estimate), width, theme::muted()));
        for note in pending_column_notes(estimate) {
            lines.extend(wrapped(&note, width, theme::muted()));
        }
        lines
    }
}

/// `0.123` as `12%`, never rounded up to a whole read before it is one.
pub fn percent_read(fraction: f64) -> String {
    if fraction > 0.0 && fraction < 0.01 {
        return "<1%".to_string();
    }
    format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).floor() as u64)
}

/// How many estimate rows are on show, and of how many.
pub fn rows_label(estimate: &Estimate) -> String {
    let total = grouped(estimate.rows_total);
    if estimate.rows_shown < estimate.rows_total {
        return format!("Showing first {} of {total}", grouped(estimate.rows_shown));
    }
    let rows = if estimate.rows_total == 1 {
        "row"
    } else {
        "rows"
    };
    format!("{total} {rows}")
}

/// The numbers behind the estimate (the web's "i" beside its line), and the
/// session's notes on the estimate as a whole.
pub fn detail(estimate: &Estimate) -> String {
    let groups = if estimate.groups_seen == 1 {
        "group"
    } else {
        "groups"
    };
    let settled = if estimate.groups_final {
        "; no new group can appear"
    } else {
        ""
    };
    let mut parts = vec![
        format!(
            "± ranges are {}% confidence intervals.",
            (estimate.confidence * 100.0).round() as u64
        ),
        format!(
            "{} of {} file parts read in {:.1} s.",
            grouped(estimate.tasks_read),
            grouped(estimate.tasks_total),
            estimate.elapsed_ms / 1000.0
        ),
        format!(
            "{} {groups} found so far{settled}.",
            grouped(estimate.groups_seen)
        ),
        "≤ and ≥ values are the smallest and largest read so far.".to_string(),
    ];
    let column_notes: Vec<&String> = estimate.column_notes.iter().flatten().collect();
    parts.extend(
        estimate
            .notes
            .iter()
            .filter(|note| !column_notes.contains(note))
            .cloned(),
    );
    parts.join(" ")
}

/// `name: why it waits` for each column that cannot be estimated yet.
fn pending_column_notes(estimate: &Estimate) -> Vec<String> {
    estimate
        .columns
        .iter()
        .enumerate()
        .filter(|(_, kind)| **kind == ColumnKind::Pending)
        .map(|(i, _)| {
            let note = estimate.column_notes[i]
                .as_deref()
                .unwrap_or(PENDING_COLUMN_NOTE);
            format!("{PENDING_TEXT} {}: {note}", estimate.column_names[i])
        })
        .collect()
}

fn wrapped(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    crate::tui::chat::wrap(text, width.max(10))
        .into_iter()
        .map(|piece| Line::from(Span::styled(piece, style)))
        .collect()
}

/// The estimate's first `max_rows` rows as a result page of cell texts.
pub fn as_page(estimate: &Estimate, max_rows: usize) -> Page {
    let rows = estimate
        .rows
        .iter()
        .take(max_rows)
        .map(|row| {
            let cells: Map<String, Value> = estimate
                .column_names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let text = cell_text(
                        estimate.columns[i],
                        &row.values[i],
                        row.margins[i],
                        estimate.confidence,
                    );
                    (name.clone(), Value::String(text))
                })
                .collect();
            Value::Object(cells)
        })
        .collect();
    Page {
        columns: estimate.column_names.clone(),
        column_types: Vec::new(),
        rows,
        page_number: 1,
        has_more: false,
        total_records: None,
    }
}

/// How one cell reads: `≈ 4.12 Cr ± 2%` for an estimate, `≤ 12 so far` /
/// `≥ 990 so far` for MIN/MAX bounds, `…` while a value cannot be
/// estimated, and group keys as they are.
pub fn cell_text(kind: ColumnKind, value: &Value, margin: Option<f64>, _confidence: f64) -> String {
    match kind {
        ColumnKind::Key => plain_value(value),
        ColumnKind::Estimate => match (value.as_f64(), margin) {
            (Some(point), Some(margin)) if value.is_number() => format!(
                "≈ {} {}",
                indian_compact(point, supported_digits(point, margin)),
                format_margin(point, margin)
            ),
            _ => PENDING_TEXT.to_string(),
        },
        ColumnKind::AtMost => bound(value, "≤"),
        ColumnKind::AtLeast => bound(value, "≥"),
        ColumnKind::Pending => PENDING_TEXT.to_string(),
    }
}

fn bound(value: &Value, sign: &str) -> String {
    if value.is_null() {
        return PENDING_TEXT.to_string();
    }
    format!("{sign} {} so far", plain_value(value))
}

/// A value as the result grid shows it (`formatOutputCellValue`).
fn plain_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Digits the margin supports: a value known to ±2% shows three
/// significant digits, never so many that noise reads as precision.
fn supported_digits(value: f64, margin: f64) -> i32 {
    let size = value.abs();
    if margin == 0.0 || size == 0.0 {
        return MAX_DIGITS;
    }
    let digits = (size / margin).log10().ceil() as i32 + 1;
    digits.clamp(MIN_DIGITS, MAX_DIGITS)
}

/// The ± part: a share of the value, or an amount when the value is about
/// zero and a percentage would mean nothing.
fn format_margin(value: f64, margin: f64) -> String {
    if margin == 0.0 {
        return "± 0".to_string();
    }
    let size = value.abs();
    if size == 0.0 || margin >= size {
        return format!("± {}", indian_compact(margin, MIN_DIGITS));
    }
    let percent = margin / size * 100.0;
    if percent < 0.1 {
        "± <0.1%".to_string()
    } else if percent < 1.0 {
        format!("± {percent:.1}%")
    } else {
        format!("± {}%", percent.round() as u64)
    }
}

/// `value` in Indian units (L for lakh, Cr for crore) with `digits`
/// significant digits: `41234567` at 3 digits is `4.12 Cr`.
pub fn indian_compact(value: f64, digits: i32) -> String {
    let size = value.abs();
    if size >= CRORE {
        return format!("{} Cr", indian_significant(value / CRORE, digits));
    }
    if size >= LAKH {
        return format!("{} L", indian_significant(value / LAKH, digits));
    }
    indian_significant(value, digits)
}

/// `Intl.NumberFormat('en-IN', {maximumSignificantDigits})`: the shortest
/// decimal for `value`, rounded half away from zero as ICU does.
fn indian_significant(value: f64, digits: i32) -> String {
    if value == 0.0 || !value.is_finite() {
        return "0".to_string();
    }
    let (figures, point) = rounded_figures(value.abs(), digits.max(1) as usize);
    let (whole, fraction) = if point <= 0 {
        (
            "0".to_string(),
            format!("{}{figures}", "0".repeat(point.unsigned_abs() as usize)),
        )
    } else if point as usize >= figures.len() {
        (
            format!("{figures}{}", "0".repeat(point as usize - figures.len())),
            String::new(),
        )
    } else {
        let (whole, fraction) = figures.split_at(point as usize);
        (whole.to_string(), fraction.to_string())
    };
    signed(
        value,
        &indian_grouping(&whole),
        fraction.trim_end_matches('0'),
    )
}

/// The significant figures of `value` (> 0) kept to `digits`, and where the
/// decimal point goes (`0.0412` → `("412", -1)`).
fn rounded_figures(value: f64, digits: usize) -> (String, i32) {
    let shortest = format!("{value:e}");
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let mut point: i32 = exponent.parse::<i32>().unwrap_or(0) + 1;
    let mut figures: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    if figures.len() > digits {
        let rounds_up = figures[digits] >= 5;
        figures.truncate(digits);
        if rounds_up {
            let mut at = digits;
            loop {
                if at == 0 {
                    figures.insert(0, 1);
                    figures.truncate(digits);
                    point += 1;
                    break;
                }
                at -= 1;
                if figures[at] == 9 {
                    figures[at] = 0;
                } else {
                    figures[at] += 1;
                    break;
                }
            }
        }
    }
    let text = figures.iter().map(|d| char::from(b'0' + d)).collect();
    (text, point)
}

fn signed(value: f64, whole: &str, fraction: &str) -> String {
    let sign = if value < 0.0 { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

/// `1234567` as `12,34,567`: the last three digits, then pairs.
fn indian_grouping(digits: &str) -> String {
    if digits.len() <= 3 {
        return digits.to_string();
    }
    let (head, tail) = digits.split_at(digits.len() - 3);
    let mut groups = Vec::new();
    let mut rest = head;
    while rest.len() > 2 {
        let (front, pair) = rest.split_at(rest.len() - 2);
        groups.push(pair);
        rest = front;
    }
    groups.push(rest);
    groups.reverse();
    format!("{},{tail}", groups.join(","))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The estimate the web's contract fixture shows.
    pub(crate) fn sample_view() -> EstimateView {
        view_of(&fixture())
    }

    /// The web's contract fixture (Utils/__tests__/fixtures/queryEstimateReply.json).
    pub(crate) fn fixture() -> Value {
        json!({
            "queryExecutionId": "q-progressive-1",
            "status": "RUNNING",
            "estimate": {
                "version": 7, "phase": "estimating", "fractionRead": 0.12,
                "tasksRead": 37, "tasksTotal": 312, "confidence": 0.95, "elapsedMs": 4200,
                "schema": [
                    {"name": "region", "type": "string"}, {"name": "order_day", "type": "date"},
                    {"name": "revenue", "type": "double"}, {"name": "orders", "type": "bigint"},
                    {"name": "smallest_order", "type": "decimal(12,2)"},
                    {"name": "largest_order", "type": "decimal(12,2)"},
                    {"name": "rounded_avg", "type": "double"}, {"name": "distinct_buyers", "type": "bigint"}
                ],
                "columns": ["key", "key", "estimate", "estimate", "atMost", "atLeast", "pending", "pending"],
                "rows": [
                    {"values": ["North", "2026-11-01", 41234567.5, 18234, "12.00", "990.50", null, null],
                     "margins": [null, null, 824691.35, 402.1, null, null, null, null]},
                    {"values": ["South", "2026-11-01", 0.4, null, "3.10", "120.00", null, null],
                     "margins": [null, null, 1.2, null, null, null, null, null]}
                ],
                "groupsSeen": 1234, "rowsShown": 2, "rowsTotal": 1180, "groupsFinal": false,
                "notes": [
                    "rounded_avg rounds an average, which cannot be estimated honestly until the exact answer.",
                    "distinct_buyers counts distinct values, which only the exact answer can give.",
                    "Parts are read in random order, so early estimates stand for the whole table."
                ],
                "columnNotes": [null, null, null, null, null, null,
                    "rounded_avg rounds an average, which cannot be estimated honestly until the exact answer.",
                    "distinct_buyers counts distinct values, which only the exact answer can give."]
            }
        })
    }

    fn view_of(reply: &Value) -> EstimateView {
        let reply = parse_reply(reply).unwrap();
        match next_view(None, &reply) {
            Change::To(Some(view)) => view,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_contract_fixture_parses_into_typed_fields() {
        let reply = parse_reply(&fixture()).unwrap();
        assert_eq!(reply.status, QueryState::Running);
        let ReplyEstimate::Full(estimate) = reply.estimate else {
            panic!("expected an estimate");
        };
        assert_eq!(estimate.version, 7);
        assert_eq!(estimate.columns[4], ColumnKind::AtMost);
        assert_eq!(estimate.rows[0].margins[2], Some(824691.35));
        assert_eq!(estimate.column_notes[0], None);
    }

    #[test]
    fn a_broken_reply_names_the_field() {
        let mut broken = fixture();
        broken["estimate"]["columns"] = json!(["key"]);
        let error = parse_reply(&broken).unwrap_err();
        assert!(
            error.starts_with("The estimate reply has an unexpected columns"),
            "{error}"
        );
        let mut wrong_phase = fixture();
        wrong_phase["estimate"]["phase"] = json!("guessing");
        assert!(parse_reply(&wrong_phase).unwrap_err().contains("phase"));
    }

    #[test]
    fn unchanged_and_older_versions_change_nothing() {
        let view = view_of(&fixture());
        let unchanged = parse_reply(&json!({"queryExecutionId": "q", "status": "RUNNING",
            "estimate": {"version": 7, "unchanged": true}}))
        .unwrap();
        assert_eq!(next_view(Some(&view), &unchanged), Change::Same);
        let same_version = parse_reply(&fixture()).unwrap();
        assert_eq!(next_view(Some(&view), &same_version), Change::Same);
        let mut failed = fixture();
        failed["estimate"]["version"] = json!(8);
        failed["estimate"]["phase"] = json!("failed");
        let failed = parse_reply(&failed).unwrap();
        assert_eq!(next_view(Some(&view), &failed), Change::To(None));
    }

    #[test]
    fn cells_read_like_the_webs() {
        let estimate =
            |value: Value, margin: f64| cell_text(ColumnKind::Estimate, &value, Some(margin), 0.95);
        assert_eq!(estimate(json!(41234567.5), 824691.35), "≈ 4.12 Cr ± 2%");
        assert_eq!(estimate(json!(18234), 402.1), "≈ 18,200 ± 2%");
        assert_eq!(estimate(json!(0.4), 1.2), "≈ 0.4 ± 1.2");
        assert_eq!(estimate(json!(250000), 0.0), "≈ 2.5 L ± 0");
        assert_eq!(
            cell_text(ColumnKind::Estimate, &Value::Null, None, 0.95),
            "…"
        );
        assert_eq!(
            cell_text(ColumnKind::AtMost, &json!("12.00"), None, 0.95),
            "≤ 12.00 so far"
        );
        assert_eq!(
            cell_text(ColumnKind::AtLeast, &json!("990.50"), None, 0.95),
            "≥ 990.50 so far"
        );
        assert_eq!(
            cell_text(ColumnKind::Pending, &Value::Null, None, 0.95),
            "…"
        );
        assert_eq!(indian_compact(1234567.0, 4), "12.35 L");
        assert_eq!(indian_compact(99999.0, 4), "1,00,000");
        assert_eq!(indian_compact(-12345.0, 4), "-12,350");
        assert_eq!(indian_compact(0.35, 1), "0.4");
        assert_eq!(indian_compact(0.0412, 2), "0.041");
    }

    #[test]
    fn the_pill_line_and_rows_label_follow_the_phase() {
        let view = view_of(&fixture());
        assert_eq!(view.pill().unwrap(), "Estimate · 12% read");
        let estimate = view.estimate.as_ref().unwrap();
        assert_eq!(rows_label(estimate), "Showing first 2 of 1,180");
        assert_eq!(
            view.about_line(estimate),
            "Estimates firm up as more data is read. Rows may still appear, move or drop out."
        );
        let detail = detail(estimate);
        assert!(detail.starts_with("± ranges are 95% confidence intervals. 37 of 312 file parts read in 4.2 s. 1,234 groups found so far."), "{detail}");
        assert!(detail.ends_with(
            "Parts are read in random order, so early estimates stand for the whole table."
        ));
        assert!(
            !detail.contains("rounded_avg"),
            "column notes go with their column"
        );

        let stopped = view.settled(Settled::Cancelled).unwrap();
        assert_eq!(stopped.pill().unwrap(), "Stopped · estimate from 12% read");
        assert_eq!(
            stopped.stopped_message().unwrap(),
            "Query stopped. An estimate from 12% of the data is shown; it is not an exact answer."
        );
        let exact = view.settled(Settled::Succeeded).unwrap();
        assert_eq!(exact.pill().unwrap(), "Exact");
        assert_eq!(view.settled(Settled::Failed), None);
        assert_eq!(percent_read(0.004), "<1%");
        assert_eq!(percent_read(0.999), "99%");
    }

    #[test]
    fn a_fallback_shows_the_sessions_note_and_no_rows() {
        let mut reply = fixture();
        reply["estimate"]["phase"] = json!("fallback");
        reply["estimate"]["rows"] = json!([]);
        reply["estimate"]["notes"] = json!(["Estimates stopped: more than 200,000 groups. The exact answer shows when the statement finishes."]);
        let parsed = parse_reply(&reply).unwrap();
        assert!(parsed.is_over(), "no estimate follows a fallback");
        let view = view_of(&reply);
        assert_eq!(view.pill(), None);
        let text = results::tests_text(&view.lines(120, 10));
        assert!(
            text[0].starts_with("Estimates stopped: more than 200,000 groups."),
            "{text:?}"
        );
    }

    #[test]
    fn the_lines_show_estimates_with_their_ranges() {
        let view = view_of(&fixture());
        let text = results::tests_text(&view.lines(160, 10)).join("\n");
        assert!(text.contains("Estimate · 12% read"), "{text}");
        assert!(text.contains("≈ 4.12 Cr ± 2%"), "{text}");
        assert!(text.contains("≤ 12.00 so far"), "{text}");
        assert!(text.contains("Showing first 2 of 1,180"), "{text}");
        assert!(
            text.contains("… rounded_avg: rounded_avg rounds an average"),
            "{text}"
        );
        let capped = results::tests_text(&view.lines(160, 1)).join("\n");
        assert!(
            capped.contains("Showing first 2 of 1,180 · 1 on screen"),
            "{capped}"
        );
    }
}
