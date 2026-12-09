//! Watching a stream's frames through the data provider, which also renews
//! the stream's lease: a stream nobody polls for a minute stops by itself.
//!
//! Contract (data-provider app.py:724-748, utils/stream_frames.py:205-262,
//! 475-516, 600-680; web utils/datasetStreams.js:18-33, 179-185):
//! `POST data /getdata/streamFrames {streams: [{streamKey, afterSeq}]}` →
//! `{streams: [{streamKey, datasetId, state, seq?, message?, frame?}],
//! success}`; `state` is frame (with `{seq, asOf, status, message,
//! sessionId, rows, schema, truncated}`), unchanged, deferred (too much for
//! one answer; ask again), absent (not running), unavailable (try again) or
//! denied.

use std::time::Duration;

use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const DATA: &str = "data";
const FRAMES: &str = "/getdata/streamFrames";
/// After this many unreadable polls in a row the watcher is told (the web's
/// UNREACHABLE_AFTER_MISSED_POLLS); polling goes on.
const UNREACHABLE_AFTER: u32 = 3;
/// How long a stream just started may take to publish its first frame.
const FIRST_FRAME_POLLS: u32 = 30;

/// What one poll said about the watched stream.
#[derive(Debug, Clone, PartialEq)]
pub enum PollState {
    Frame(Value),
    Unchanged,
    /// More frames than one answer holds; ask again at once.
    Deferred,
    Absent,
    Unavailable(String),
    Denied(String),
}

/// The watched stream's entry in a poll answer.
pub fn poll_state(answer: &Value, stream_key: &str) -> Result<PollState> {
    if answer["status"] == json!("error") {
        bail!("{}", output::scalar_text(&answer["message"]));
    }
    let entry = answer["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["streamKey"] == json!(stream_key))
        .cloned()
        .unwrap_or(Value::Null);
    let message = || output::scalar_text(&entry["message"]);
    Ok(match entry["state"].as_str() {
        Some("frame") => PollState::Frame(entry["frame"].clone()),
        Some("unchanged") => PollState::Unchanged,
        Some("deferred") => PollState::Deferred,
        Some("absent") => PollState::Absent,
        Some("denied") => PollState::Denied(message()),
        Some("unavailable") => PollState::Unavailable(message()),
        _ => PollState::Unavailable("the data provider did not answer for this stream".into()),
    })
}

async fn poll(rt: &Runtime, stream_key: &str, after_seq: u64) -> Result<PollState> {
    let body = json!({"streams": [{"streamKey": stream_key, "afterSeq": after_seq}]});
    let answer = rt
        .http
        .request_json(DATA, Method::POST, FRAMES, &[], Some(body))
        .await?;
    poll_state(&answer, stream_key)
}

/// Prints each new frame until Ctrl-C, or the first one with `once`.
pub async fn watch(rt: &Runtime, stream_key: &str, once: bool, every: Duration) -> Result<()> {
    let mut seq = 0;
    let mut missed = 0;
    let mut waited = 0;
    if !once && rt.format == OutputFormat::Table && !rt.quiet {
        output::info(&format!("watching {stream_key} · Ctrl-C stops watching (the stream stops a minute later unless someone else watches)"));
    }
    loop {
        match poll(rt, stream_key, seq).await? {
            PollState::Frame(frame) => {
                missed = 0;
                seq = frame["seq"].as_u64().unwrap_or(seq + 1);
                print_frame(rt, stream_key, &frame)?;
                if once {
                    return Ok(());
                }
            }
            PollState::Deferred => continue,
            PollState::Unchanged => missed = 0,
            PollState::Absent if seq == 0 && waited < FIRST_FRAME_POLLS => waited += 1,
            PollState::Absent => bail!(
                "stream {stream_key} is not running; start it with `gz datasets streams start <DATASET>`"
            ),
            PollState::Denied(message) => bail!("{message}"),
            PollState::Unavailable(message) => {
                missed += 1;
                if missed == UNREACHABLE_AFTER {
                    output::warn(&format!("{message} Still trying."));
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(every) => {}
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

/// A frame: its header line and rows as a table, or one JSON line.
fn print_frame(rt: &Runtime, stream_key: &str, frame: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        let line = json!({"streamKey": stream_key, "frame": frame});
        return output::print_value(&line, rt.format, None);
    }
    output::info(&frame_heading(frame));
    let rows = frame["rows"].clone();
    if rows.as_array().is_some_and(|r| !r.is_empty()) {
        let columns: Vec<String> = frame["schema"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|column| column["name"].as_str().map(str::to_string))
            .collect();
        let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
        output::print_with_columns(&rows, rt.format, rt.limit, &columns)?;
    }
    Ok(())
}

/// "frame 42 · live · as of 2026-11-01T10:00:00Z · 120 rows (truncated)".
pub fn frame_heading(frame: &Value) -> String {
    let mut parts = vec![format!("frame {}", output::scalar_text(&frame["seq"]))];
    if let Some(status) = frame["status"].as_str() {
        parts.push(status.to_string());
    }
    if let Some(at) = frame["asOf"].as_str() {
        parts.push(format!("as of {at}"));
    }
    let rows = frame["rows"].as_array().map_or(0, Vec::len);
    let truncated = if frame["truncated"] == json!(true) {
        " (truncated)"
    } else {
        ""
    };
    parts.push(format!("{rows} rows{truncated}"));
    if let Some(message) = frame["message"].as_str() {
        parts.push(message.to_string());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_poll_state_is_read_for_the_watched_stream() {
        let answer = json!({"success": true, "streams": [
            {"streamKey": "12:a", "datasetId": 12, "state": "unchanged", "seq": 4},
            {"streamKey": "12:b", "datasetId": 12, "state": "frame",
             "frame": {"seq": 5, "rows": [{"x": 1}], "status": "live"}},
            {"streamKey": "12:c", "datasetId": 12, "state": "denied", "message": "Not yours."}]});
        assert_eq!(poll_state(&answer, "12:a").unwrap(), PollState::Unchanged);
        assert!(
            matches!(poll_state(&answer, "12:b").unwrap(), PollState::Frame(f) if f["seq"] == 5)
        );
        assert_eq!(
            poll_state(&answer, "12:c").unwrap(),
            PollState::Denied("Not yours.".into())
        );
        let refused =
            json!({"status": "error", "errorCode": 400, "message": "streams must be a list"});
        assert!(poll_state(&refused, "12:a").is_err());
    }

    #[test]
    fn the_heading_says_which_frame_and_how_complete() {
        let frame = json!({"seq": 42, "status": "live", "asOf": "2026-11-01T10:00:00Z",
                           "rows": [{}, {}], "truncated": true, "message": null});
        assert_eq!(
            frame_heading(&frame),
            "frame 42 · live · as of 2026-11-01T10:00:00Z · 2 rows (truncated)"
        );
    }
}
