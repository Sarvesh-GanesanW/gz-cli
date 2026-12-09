//! Live streams: status badges and stopping one stream.

use crossterm::event::KeyCode;
use serde_json::json;

use crate::tui::app::test_support::*;
use crate::tui::app::{App, Overlay};

/// Rows as `POST /etl/dataset-stream/list` gives them (listing.py): two
/// streams of one dataset, a lagging one, and an always-on stream whose
/// current run was never recorded.
fn streams() -> App {
    let mut app = app();
    app.open_and_focus(resource("Catalog", "Live streams"));
    answer(
        &mut app,
        json!({"success": true, "streams": [
            {"datasetId": 7, "datasetName": "orders", "streamKey": "7:shared", "kind": "shared",
             "sessionId": "s1", "jobIdentifier": "j1", "status": "running", "health": null,
             "alwaysOn": false},
            {"datasetId": 7, "datasetName": "orders", "streamKey": "7:preview:ana", "kind": "preview",
             "sessionId": "s2", "jobIdentifier": "j2", "status": "running", "health": "lagging",
             "alwaysOn": false},
            {"datasetId": 9, "datasetName": "events", "streamKey": null, "sessionId": null,
             "jobIdentifier": null, "status": "stopped", "health": "needs_attention",
             "alwaysOn": true, "owner": "robin", "endReason": "Spark could not start"},
        ]}),
    );
    app
}

#[test]
fn health_comes_before_status_in_the_badge() {
    let app = streams();
    let grid = app.view().unwrap().grid();
    let status = grid.cols.iter().position(|c| c == "Status").unwrap();
    let shown: Vec<&str> = grid.rows.iter().map(|r| r[status].as_str()).collect();
    assert!(shown.contains(&"Running"), "{shown:?}");
    assert!(shown.contains(&"Lagging"), "{shown:?}");
    assert!(
        shown.contains(&"Needs attention"),
        "an always-on stream with no run says why: {shown:?}"
    );
}

#[test]
fn stop_ends_only_the_selected_stream() {
    let mut app = streams();
    select_row(&mut app, &["jobIdentifier"], "j2");
    press(&mut app, &[KeyCode::Char('x')]);
    let Some(Overlay::Confirm { confirm, request }) = &app.overlay else {
        panic!("stop asks first");
    };
    assert!(confirm.message.contains("other streams keep running"));
    assert_eq!(request.path, "/etl/dataset-stream/stop");
    assert_eq!(
        request.body,
        Some(json!({"datasetId": 7, "streamKey": "7:preview:ana"})),
        "the provider stops every stream of the dataset without a streamKey"
    );
}
