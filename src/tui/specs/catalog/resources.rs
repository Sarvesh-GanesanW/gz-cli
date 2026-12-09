//! Catalog › Resource master: every resource the site ever created, newest
//! first, a page at a time, with who created it and whether it is deleted.
//!
//! Contract: `GET etl /etl/catalog/resources?status=all&sort=createdOn&order=desc&limit=&offset=`
//! → `{results: [{kind, id, name, createdBy, createdOn, isDeleted}], total, hasMore,
//! limit, offset}` (etl-provider utils/catalog_resources.py; web pages/apiCatalog/
//! masterResourcesApi.js, MasterResourceTable.js). The CLI (`gz resources`) takes every
//! filter; the screen's ctrl+f filters the rows loaded.

use serde_json::{json, Value};

use crate::cmd::resources::KIND_LABELS;
use crate::tui::format::{Format, StatusMap};
use crate::tui::nav::{screen, Resource, Source};
use crate::tui::screen::{
    Column, DetailField, DetailSpec, Identity, ScreenSpec, Section, SectionBody,
};
use crate::tui::shape::Paging;
use crate::tui::theme::BadgeTone;

static RESOURCE_STATUS: StatusMap = StatusMap {
    entries: &[
        ("active", "Active", BadgeTone::Good),
        ("deleted", "Deleted", BadgeTone::Muted),
    ],
    fallback: BadgeTone::Info,
};

/// A row's key (an id is unique only within its kind) and status word.
fn enrich(row: &mut Value, _now_ms: i64) {
    let key = format!(
        "{}:{}",
        row["kind"].as_str().unwrap_or_default(),
        crate::tui::format::text_of(&row["id"])
    );
    let status = if row["isDeleted"] == json!(true) {
        "deleted"
    } else {
        "active"
    };
    row["key"] = json!(key);
    row["status"] = json!(status);
}

pub static RESOURCES: ScreenSpec = ScreenSpec {
    noun: "resource",
    columns: &[
        Column::new("Name", &["name"], Format::Text),
        Column::new("Type", &["kind"], Format::Label(KIND_LABELS)).width(18),
        Column::new("Resource ID", &["id"], Format::Text).width(12),
        Column::new("Status", &["status"], Format::Status(&RESOURCE_STATUS)).width(8),
        Column::new("Created By", &["createdBy"], Format::Text),
        Column::new("Created On", &["createdOn"], Format::DateTime).width(17),
    ],
    // The server orders newest first; keep its order across pages.
    sort: None,
    identity: Identity {
        id: &["key"],
        title: &["name"],
    },
    detail: Some(DetailSpec {
        badge: Some((&["status"], &RESOURCE_STATUS)),
        subtitle: &[(&["kind"], Format::Label(KIND_LABELS))],
        sections: &[Section {
            title: "Resource",
            body: SectionBody::Fields(&[
                DetailField::new("Type", &["kind"], Format::Label(KIND_LABELS)),
                DetailField::new("Resource ID", &["id"], Format::Text),
                DetailField::new("Created by", &["createdBy"], Format::Text),
                DetailField::new("Created on", &["createdOn"], Format::DateTime),
                DetailField::new("Created", &["createdOn"], Format::RelTime),
            ]),
        }],
        ..DetailSpec::BLANK
    }),
    enrich: Some(enrich),
    paging: Some(Paging {
        size: 100,
        max: 100,
    }),
    empty: "No resources recorded yet.",
    ..ScreenSpec::BLANK
};

pub const RESOURCE: Resource = screen(
    "Resource master",
    Source::get(
        "etl",
        "/etl/catalog/resources?status=all&sort=createdOn&order=desc",
    ),
    &RESOURCES,
);

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::tui::app::test_support::*;

    #[test]
    fn rows_page_newest_first_with_the_webs_labels() {
        let mut app = app();
        app.open_and_focus(resource("Catalog", "Resource master"));
        let request = last_fetch(&app);
        assert_eq!(
            request.path,
            "/etl/catalog/resources?status=all&sort=createdOn&order=desc&limit=100&offset=0"
        );
        answer(
            &mut app,
            json!({"results": [
                {"kind": "job", "id": 7, "name": "nightly", "createdBy": "ana",
                 "createdOn": "2026-11-01T10:00:00Z", "isDeleted": false},
                {"kind": "dataset", "id": 7, "name": "orders", "createdBy": null,
                 "createdOn": "2026-10-01T10:00:00Z", "isDeleted": true}],
                "total": 2, "hasMore": false, "limit": 100, "offset": 0}),
        );
        let grid = app.view().unwrap().grid();
        assert_eq!(grid.rows.len(), 2, "the same id in two kinds is two rows");
        let col = |name: &str| grid.cols.iter().position(|c| c == name).unwrap();
        assert_eq!(grid.rows[0][col("Type")], "ETL Job");
        assert_eq!(grid.rows[1][col("Status")], "Deleted");
    }
}
