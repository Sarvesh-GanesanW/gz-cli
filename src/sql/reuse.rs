//! How the session answered a SELECT, from its reply's `reuse` field
//! (`Reuse.to_json` in the session's `iceberghelper/answer_reuse.py`,
//! relayed unchanged by the provider): `{kind, appendedRows, reason}`. It
//! rides on a finished submit reply and on a `/queryresults` page. Labels
//! and meanings are the web editor's
//! (ground-zero pages/lakehouse/TabsContainer/answerReuseModel.js).

use serde_json::{json, Value};

const REUSED_LABEL: &str = "Reused";
const FROM_STORED: &str = "Answered from the stored answer of this statement.";

/// `ReuseKind`, exactly as the session writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReuseKind {
    /// Same statement, tables unchanged.
    Same,
    /// Tables only compacted or rewritten, with the same rows.
    UnchangedData,
    /// Only rows appended since were read and merged in.
    Appended,
    /// Ran in full.
    None,
    /// A recent stored answer the session could not check.
    Unverified,
}

impl ReuseKind {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "same" => Self::Same,
            "unchanged-data" => Self::UnchangedData,
            "appended" => Self::Appended,
            "none" => Self::None,
            "unverified" => Self::Unverified,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::UnchangedData => "unchanged-data",
            Self::Appended => "appended",
            Self::None => "none",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reuse {
    pub kind: ReuseKind,
    /// Rows merged in, only when the session sent a whole count.
    pub appended_rows: Option<u64>,
    pub reason: String,
}

/// What to show for a reused answer: a short label and what it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub label: String,
    pub meaning: String,
}

/// The `reuse` field of a reply's `response`, or `None` when there is none
/// or it is not in the session's shape (an unknown kind is not guessed at).
pub fn parse(response: &Value) -> Option<Reuse> {
    let reuse = response.get("reuse")?.as_object()?;
    let kind = ReuseKind::parse(reuse.get("kind")?.as_str()?)?;
    Some(Reuse {
        kind,
        appended_rows: reuse.get("appendedRows").and_then(Value::as_u64),
        reason: reuse
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

impl Reuse {
    /// The answer came from a stored one, whole or extended.
    pub fn is_reused(&self) -> bool {
        !matches!(self.kind, ReuseKind::None)
    }

    /// The label and meaning, or `None` for a statement that ran in full.
    pub fn chip(&self) -> Option<Chip> {
        let meaning = match self.kind {
            ReuseKind::None => return None,
            ReuseKind::Appended => return Some(self.appended_chip()),
            ReuseKind::Same => format!(
                "{FROM_STORED} The tables it reads have not changed since, so nothing was read again."
            ),
            ReuseKind::UnchangedData => format!(
                "{FROM_STORED} Its tables were only compacted or rewritten since, with the same rows, so nothing was read again."
            ),
            ReuseKind::Unverified => "Answered from a recent stored answer of this statement. \
                 This session could not check whether its tables changed since."
                .to_string(),
        };
        Some(Chip {
            label: REUSED_LABEL.to_string(),
            meaning,
        })
    }

    fn appended_chip(&self) -> Chip {
        let Some(count) = self.appended_rows.filter(|n| *n > 0) else {
            return Chip {
                label: REUSED_LABEL.to_string(),
                meaning: format!(
                    "{FROM_STORED} Only the rows added to its tables since were read and merged in."
                ),
            };
        };
        let rows = if count == 1 { "row" } else { "rows" };
        let count = grouped(count);
        Chip {
            label: format!("{REUSED_LABEL} · {count} new {rows} merged"),
            meaning: format!(
                "{FROM_STORED} Only the {count} {rows} added to its tables since were read and merged in."
            ),
        }
    }

    /// For `-o json`: the session's fields, plus whether it was reused and
    /// what that means.
    pub fn to_json(&self) -> Value {
        let chip = self.chip();
        json!({
            "kind": self.kind.as_str(),
            "appendedRows": self.appended_rows,
            "reason": self.reason,
            "reused": self.is_reused(),
            "label": chip.as_ref().map(|c| c.label.clone()),
            "meaning": chip.map(|c| c.meaning),
        })
    }
}

/// `1000` as `1,000` (the web's `toLocaleString('en-US')`).
pub fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reuse(kind: &str, rows: Value) -> Option<Reuse> {
        parse(&json!({"reuse": {"kind": kind, "appendedRows": rows, "reason": ""}}))
    }

    #[test]
    fn every_kind_reads_like_the_web_chip() {
        let cases = [
            ("same", json!(0), "Reused", "have not changed since"),
            (
                "unchanged-data",
                json!(0),
                "Reused",
                "only compacted or rewritten",
            ),
            (
                "appended",
                json!(1000),
                "Reused · 1,000 new rows merged",
                "Only the 1,000 rows",
            ),
            (
                "appended",
                json!(1),
                "Reused · 1 new row merged",
                "Only the 1 row added",
            ),
            ("unverified", json!(0), "Reused", "could not check"),
        ];
        for (kind, rows, label, meaning) in cases {
            let chip = reuse(kind, rows).unwrap().chip().unwrap();
            assert_eq!(chip.label, label);
            assert!(chip.meaning.contains(meaning), "{}", chip.meaning);
        }
    }

    #[test]
    fn a_statement_that_ran_in_full_shows_nothing() {
        let ran = parse(
            &json!({"reuse": {"kind": "none", "appendedRows": 0, "reason": "no cached answer"}}),
        )
        .unwrap();
        assert!(!ran.is_reused());
        assert_eq!(ran.chip(), None);
        assert_eq!(ran.to_json()["reason"], "no cached answer");
    }

    #[test]
    fn appended_rows_are_counted_only_when_the_field_carries_a_count() {
        for rows in [json!(0), Value::Null, json!(-3), json!(2.5), json!("1000")] {
            let chip = reuse("appended", rows).unwrap().chip().unwrap();
            assert_eq!(chip.label, "Reused");
            assert!(!chip.meaning.chars().any(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn unknown_or_malformed_fields_show_nothing() {
        assert_eq!(parse(&json!({})), None);
        assert_eq!(parse(&json!({"reuse": "same"})), None);
        assert_eq!(parse(&json!({"reuse": {"kind": "partial"}})), None);
        assert_eq!(parse(&json!({"reuse": {"kind": 3}})), None);
    }
}
