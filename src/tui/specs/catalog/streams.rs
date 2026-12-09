//! Catalog › Live streams and Ontology models.
//!
//! Verified contracts (TUI research; groundzero-etl-provider-api):
//! - `POST etl /etl/dataset-stream/list {}` → `{success, streams}`, one row per stream
//!   **run**, keyed by `jobIdentifier` (fallback `sessionId`); read-only, and listing does
//!   not keep streams alive (app.py:5021-5034, dataset_streams/listing.py:161-202)
//! - `POST etl /etl/dataset-stream/stop {"datasetId", "streamKey"}` ends that one stream
//!   for every watcher; without `streamKey` it ends every stream of the dataset, and an
//!   always-on stream is only detached (dataset_streams/stop.py:1-12; web
//!   utils/datasetStreams.js:153-164, LiveStreams.js:249-256). Running rows always carry
//!   `streamKey` (listing.py:152).
//! - The Status cell shows a stream's `health` before its `status`, as the web does
//!   (streamRowModel.js:16-41; health.py:15-17); an always-on stream whose current run was
//!   never recorded is listed with status `stopped` and its health (listing.py:87-90,
//!   230-253).
//! - `POST etl /etl/dataset-stream/runs {"datasetId", "streamKey" | "streamJobId", "limit"}`
//!   → `{success, runs, next}`, newest first; an always-on stream's history is named by its
//!   `streamJobId` (app.py:5640-5660, dataset_streams/runs.py; web datasetStreamJobs.js:136-150)
//! - `POST etl /etl/dataset-stream/job/{restart|turn-off|take-over|reset-checkpoint}
//!   {"datasetId"}` → `{success, job}`; refused with the provider's sentence when the caller
//!   is not the owner and lacks All (job_routes.py:95-120, 196-210, 390-415; web
//!   datasetStreamJobs.js:91-104)
//! - Frames: `POST data /getdata/streamFrames` (`views::stream_frames`)
//! - `GET etl /etl/ontology/models?limit=100&offset=0` → `{items, capabilities}`
//!   (app.py:2837-2898); detail `GET /etl/ontology/models/{id}` can be 100 KB+, so only its
//!   summary is shown; releases `GET …/{id}/releases` (app.py:4058)
//! - `DELETE etl /etl/ontology/models/{id}`: 409 while published releases exist (app.py:2943-2977)

use std::time::Duration;

use serde_json::Value;

use crate::tui::format::{Format, StatusMap};
use crate::tui::nav::{screen, Resource, Source, Verb};
use crate::tui::screen::{
    ActionKind, ActionSpec, After, Column, Cond, DetailField, DetailSpec, Goto, Identity, LinkSpec,
    RelatedSpec, RequestSpec, ScreenSpec, Section, SectionBody, Select, Target,
};
use crate::tui::theme::BadgeTone;
use crate::tui::views::stream_frames::StreamFrames;
use crate::tui::views::Ctx;

static STREAM_STATUS: StatusMap = StatusMap {
    entries: &[
        ("running", "Running", BadgeTone::Good),
        ("stopped", "Stopped", BadgeTone::Muted),
        ("failed", "Failed", BadgeTone::Bad),
        ("ended", "Ended", BadgeTone::Muted),
        ("lagging", "Lagging", BadgeTone::Warn),
        ("restarting", "Restarting", BadgeTone::Warn),
        ("needs_attention", "Needs attention", BadgeTone::Bad),
    ],
    fallback: BadgeTone::Info,
};

/// `health` when the provider gives one, else `status`.
const STATUS_FIELDS: &[&str] = &["health", "status"];

const RUNNING: Cond = Cond {
    field: &["status"],
    any_of: &["running"],
};

const ALWAYS_ON: Cond = Cond {
    field: &["alwaysOn"],
    any_of: &["true"],
};

const LIVE_ONLY: Cond = Cond {
    field: &["alwaysOn"],
    any_of: &["false"],
};

const RUN_COLUMNS: &[Column] = &[
    Column::new("Run", &["jobIdentifier"], Format::Text),
    Column::new("Status", &["status"], Format::Status(&STREAM_STATUS)),
    Column::new("Started", &["startedAt"], Format::RelTime),
    Column::new("Ended", &["endedAt"], Format::RelTime),
    Column::new("Records", &["stats.totalRecords"], Format::Number),
    Column::new("Why it ended", &["endReason"], Format::Text),
];

/// `w`: the stream's frames, live.
fn watch_frames(row: &Value, ctx: &mut Ctx) {
    match row["streamKey"].as_str() {
        Some(key) => {
            let title = row["datasetName"].as_str().unwrap_or(key).to_string();
            ctx.push(Box::new(StreamFrames::new(key, title)));
        }
        None => ctx.toast(
            crate::tui::app::Tone::Info,
            "This stream has no running run to watch",
        ),
    }
}

const fn job_request(path: &'static str, success: &'static str) -> ActionKind {
    ActionKind::Request(RequestSpec {
        source: Source::post("etl", path, r#"{"datasetId":{datasetId}}"#),
        success,
        after: After::Refresh,
    })
}

pub static STREAMS: ScreenSpec = ScreenSpec {
    noun: "stream",
    columns: &[
        Column::new("Dataset", &["datasetName", "datasetId"], Format::Text),
        Column::new("Status", STATUS_FIELDS, Format::Status(&STREAM_STATUS)).width(15),
        Column::new("Runtime", &["rteName"], Format::Text),
        Column::new("Started", &["startedAt"], Format::RelTime).width(10),
        Column::new("Records/s", &["stats.recordsPerSecond"], Format::Number).width(9),
        Column::new("Total", &["stats.totalRecords"], Format::Number),
    ],
    identity: Identity {
        id: &["jobIdentifier", "sessionId", "datasetId"],
        title: &["datasetName", "datasetId"],
    },
    detail: Some(DetailSpec {
        badge: Some((STATUS_FIELDS, &STREAM_STATUS)),
        subtitle: &[(&["rteName"], Format::Text)],
        sections: &[
            Section {
                title: "Run",
                body: SectionBody::Fields(&[
                    DetailField::new("Why it ended", &["endReason"], Format::Text).optional(),
                    DetailField::new("Started by", &["startedBy"], Format::Text),
                    DetailField::new("Started", &["startedAt"], Format::DateTime),
                    DetailField::new("Ended", &["endedAt"], Format::DateTime).optional(),
                    DetailField::new("Stopped by", &["stoppedBy"], Format::Text).optional(),
                    DetailField::new("Watched", &["watched"], Format::Bool),
                    DetailField::new("Always on", &["alwaysOn"], Format::Bool),
                    DetailField::new("Owner", &["owner"], Format::Text).optional(),
                ]),
            },
            Section {
                title: "Stats",
                body: SectionBody::Object(&["stats"]),
            },
        ],
        related: &[
            RelatedSpec {
                title: "Runs",
                source: Source::post(
                    "etl",
                    "/etl/dataset-stream/runs",
                    r#"{"datasetId":{datasetId},"streamKey":"{streamKey}","limit":20}"#,
                ),
                columns: RUN_COLUMNS,
                when: Some(LIVE_ONLY),
                empty: "No runs recorded",
                limit: 20,
            },
            RelatedSpec {
                title: "Runs",
                source: Source::post(
                    "etl",
                    "/etl/dataset-stream/runs",
                    r#"{"datasetId":{datasetId},"streamJobId":{streamJobId},"limit":20}"#,
                ),
                columns: RUN_COLUMNS,
                when: Some(ALWAYS_ON),
                empty: "No runs recorded",
                limit: 20,
            },
        ],
        ..DetailSpec::BLANK
    }),
    actions: &[
        ActionSpec::new('w', "Watch frames", ActionKind::Custom(watch_frames)).when(RUNNING),
        ActionSpec::new('R', "Restart always-on stream", job_request("/etl/dataset-stream/job/restart", "Always-on stream restarting"))
            .confirm("Restart the always-on stream of {datasetName}? Watchers see a short gap.")
            .when(ALWAYS_ON),
        ActionSpec::new('T', "Turn off always-on stream", job_request("/etl/dataset-stream/job/turn-off", "Always-on stream turned off"))
            .destructive("Turn off the always-on stream of {datasetName}? It stops and stays off until turned on; its settings are kept.")
            .when(ALWAYS_ON),
        ActionSpec::new('t', "Take over always-on stream", job_request("/etl/dataset-stream/job/take-over", "You own the always-on stream"))
            .confirm("Take over the always-on stream of {datasetName}? It restarts and then runs with your access.")
            .when(ALWAYS_ON),
        ActionSpec::new('C', "Reset checkpoint", job_request("/etl/dataset-stream/job/reset-checkpoint", "Checkpoint reset"))
            .destructive("Reset the checkpoint of {datasetName}'s always-on stream? It reads its source again from the start, and its table may get rows twice.")
            .when(ALWAYS_ON),
        ActionSpec::new(
        'x',
        "Stop stream",
        ActionKind::Request(RequestSpec {
            source: Source::post(
                "etl",
                "/etl/dataset-stream/stop",
                r#"{"datasetId":{datasetId},"streamKey":"{streamKey}"}"#,
            ),
            success: "Stream stopped",
            after: After::Refresh,
        }),
    )
    .destructive(
        "Stop this stream of {datasetName}? It stops for everyone watching it; the dataset's other streams keep running. An always-on stream keeps running and is only detached.",
    )
    .when(RUNNING),
    ],
    links: &[LinkSpec {
        key: 'D',
        label: "dataset",
        goto: Goto {
            target: Target {
                module: "Designer",
                resource: "Datasets",
            },
            select: Select::Row {
                field: &["Id"],
                from: &["datasetId"],
            },
        },
        when: None,
    }],
    // The web polls every 5 s while the tab is visible.
    poll: Some(Duration::from_secs(5)),
    empty: "No streams yet.",
    ..ScreenSpec::BLANK
};

pub const STREAMS_RESOURCE: Resource = screen(
    "Live streams",
    Source::post("etl", "/etl/dataset-stream/list", "{}"),
    &STREAMS,
);

// ---------- ontology ----------

static MODEL_STATUS: StatusMap = StatusMap {
    entries: &[
        ("published", "Published", BadgeTone::Good),
        ("draft", "Draft", BadgeTone::Warn),
    ],
    fallback: BadgeTone::Info,
};

const CAN_DELETE: Cond = Cond {
    field: &["capabilities.canDelete"],
    any_of: &["true"],
};

const RELEASE_COLUMNS: &[Column] = &[
    Column::new("Version", &["version"], Format::Text),
    Column::new("By", &["createdBy"], Format::Text),
    Column::new("Created", &["createdAt"], Format::RelTime),
    Column::new("Definitions", &["definitionCount"], Format::Number),
];

pub static MODELS: ScreenSpec = ScreenSpec {
    noun: "ontology model",
    columns: &[
        Column::new("Model", &["name"], Format::Text),
        Column::new("Domain", &["domain"], Format::Text),
        Column::new("Status", &["status"], Format::Status(&MODEL_STATUS)).width(9),
        Column::new("Definitions", &["definitionCount"], Format::Number).width(11),
        Column::new("Relationships", &["relationshipCount"], Format::Number).width(13),
        Column::new("Updated", &["updatedAt"], Format::RelTime).width(10),
    ],
    identity: Identity {
        id: &["id"],
        title: &["name"],
    },
    detail: Some(DetailSpec {
        badge: Some((&["status"], &MODEL_STATUS)),
        subtitle: &[(&["domain"], Format::Text)],
        sections: &[Section {
            title: "Summary",
            body: SectionBody::Fields(&[
                DetailField::new("Description", &["description"], Format::Text).optional(),
                DetailField::new("Draft version", &["version"], Format::Number),
                DetailField::new("Created by", &["createdBy"], Format::Text),
                DetailField::new("Updated", &["updatedAt"], Format::RelTime),
                DetailField::new("Definitions", &["definitionCount"], Format::Number).optional(),
                DetailField::new("Relationships", &["relationshipCount"], Format::Number)
                    .optional(),
            ]),
        }],
        related: &[RelatedSpec {
            title: "Releases",
            source: Source::get("etl", "/etl/ontology/models/{id}/releases?limit=20&offset=0"),
            columns: RELEASE_COLUMNS,
            when: None,
            empty: "Never published",
            limit: 20,
        }],
        ..DetailSpec::BLANK
    }),
    actions: &[ActionSpec::new(
        'd',
        "Delete model",
        ActionKind::Request(RequestSpec {
            source: Source::new("etl", Verb::Delete, "/etl/ontology/models/{id}", None),
            success: "Ontology model deleted",
            after: After::RefreshAndClose,
        }),
    )
    .destructive(
        "Delete ontology model {name} and its draft and review history, permanently? A model with published releases can't be deleted until they are.",
    )
    .when(CAN_DELETE)],
    empty: "No ontology model yet. Models are created in the web app.",
    ..ScreenSpec::BLANK
};

pub const MODELS_RESOURCE: Resource = screen(
    "Ontology models",
    Source::get("etl", "/etl/ontology/models?limit=100&offset=0"),
    &MODELS,
);

#[cfg(test)]
mod tests;
