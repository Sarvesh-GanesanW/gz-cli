//! `gz jobs lineage movement` and `versions`: how data moved into and out of
//! a lineage asset, and its schema versions, read the way the web's lineage
//! page reads them. The row builders are pure so the TUI's asset history
//! view shows the same lines.
//!
//! Contracts (etl-provider app.py:2431-2457, 2577-2620; site-manager
//! `fn_r_lineage_asset_movement` extensions.mjs:144-166 and
//! `fn_r_lineage_asset_versions_v2` lineage-catalog.mjs:1118-1235; web
//! pages/apiCatalog/lineageApi.js `getAssetMovement`,
//! `getAssetLineageVersions`, lineage/movement/movementTopology.js,
//! lineage/LineageSchemaPanel.js):
//! - `GET /etl/lineage/assets/{id}/movement` → `{movement: {graph: {assets,
//!   relations, jobVersions}, presentation: {datasets, visualizations,
//!   dashboards}, truncation: {omitted, limits}, unresolved}}`; hidden items
//!   stay as `{…id, masked: true}`.
//! - `GET /etl/lineage/assets/{id}/versions?limit=1..100&offset=` →
//!   `{versions: [{assetVersionId, versionNumber, schemaHash, schema,
//!   changeSummary: {added, removed, changed}, observedOn, createdOn,
//!   latestObservation: {jobVersionId, runId, …}}], total, returned, limit,
//!   offset, nextOffset, hasMore}`.

use std::collections::HashMap;

use anyhow::{bail, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};

const SVC: &str = "etl";
const ASSETS: &str = "/etl/lineage/assets";
/// The web's page of versions, and the route's largest.
pub const DEFAULT_VERSIONS: usize = 20;
const MAX_VERSIONS: usize = 100;

/// Runtime beats code beats a saved config, as the web ranks a link's proof.
const EVIDENCE_STRENGTH: [&str; 3] = ["saved", "code", "runtime"];

pub const MOVEMENT_COLUMNS: [&str; 4] = ["from", "via", "to", "evidence"];
pub const VERSION_COLUMNS: [&str; 7] = [
    "version", "observed", "columns", "added", "removed", "changed", "seenIn",
];

/// `gz jobs lineage movement <id>`.
pub async fn movement(rt: &Runtime, asset: u64) -> Result<()> {
    let answer = rt
        .http
        .request_json(
            SVC,
            Method::GET,
            &format!("{ASSETS}/{asset}/movement"),
            &[],
            None,
        )
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(answer).await;
    }
    let movement = &answer["movement"];
    let links = movement_links(movement);
    if links.is_empty() {
        output::info(&format!(
            "No recorded data movement for asset {asset}: no job, dataset or chart reads or writes it yet."
        ));
    } else {
        output::print_with_columns(&Value::Array(links), rt.format, None, &MOVEMENT_COLUMNS)?;
    }
    for note in movement_notes(movement) {
        output::info(&note);
    }
    Ok(())
}

/// `gz jobs lineage versions <id>`: one page, or `all` of them.
pub async fn versions(rt: &Runtime, asset: u64, offset: u64, all: bool) -> Result<()> {
    let limit = match rt.limit {
        None => DEFAULT_VERSIONS,
        Some(n) if (1..=MAX_VERSIONS).contains(&n) => n,
        Some(_) => {
            bail!("--limit is a page of 1 to {MAX_VERSIONS} versions; use --all for every one")
        }
    };
    let mut page = read_versions(rt, asset, if all { MAX_VERSIONS } else { limit }, offset).await?;
    if all {
        let mut versions = page["versions"].as_array().cloned().unwrap_or_default();
        while page["hasMore"] == json!(true) {
            let next = page["nextOffset"]
                .as_u64()
                .unwrap_or(offset + versions.len() as u64);
            page = read_versions(rt, asset, MAX_VERSIONS, next).await?;
            versions.extend(page["versions"].as_array().cloned().unwrap_or_default());
        }
        page["versions"] = Value::Array(versions);
        page["offset"] = json!(offset);
        page["hasMore"] = json!(false);
    }
    if rt.format != OutputFormat::Table {
        return output::print_value(&page, rt.format, None);
    }
    let rows = version_rows(&page);
    if rows.is_empty() {
        output::info(&format!("Asset {asset} has no recorded schema versions."));
        return Ok(());
    }
    output::print_with_columns(&Value::Array(rows), rt.format, None, &VERSION_COLUMNS)?;
    if !rt.quiet {
        output::info(&versions_summary(&page));
    }
    Ok(())
}

async fn read_versions(rt: &Runtime, asset: u64, limit: usize, offset: u64) -> Result<Value> {
    let query = [
        ("limit".to_string(), limit.to_string()),
        ("offset".to_string(), offset.to_string()),
    ];
    rt.http
        .request_json(
            SVC,
            Method::GET,
            &format!("{ASSETS}/{asset}/versions"),
            &query,
            None,
        )
        .await
}

// ---------- movement ----------

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn id_of(value: &Value, camel: &str, snake: &str) -> Option<String> {
    text(&value[camel]).or_else(|| text(&value[snake]))
}

fn items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

fn is_masked(value: &Value) -> bool {
    value["masked"] == json!(true)
}

/// What a node is called: its name, or "Restricted …" when hidden.
fn named(item: &Value, names: &[&str], kind: &str, id: &str) -> String {
    if is_masked(item) {
        return format!("Restricted {kind}");
    }
    names
        .iter()
        .find_map(|key| text(&item[*key]))
        .unwrap_or_else(|| format!("{} {id}", capitalised(kind)))
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// How a relation was proven, as the web words it.
fn relation_evidence(relation: &Value) -> &'static str {
    let runtime = text(&relation["runId"]).is_some()
        || relation["runIds"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
        || relation["evidence"]["runtimeConfirmed"] == json!(true);
    if runtime {
        "runtime"
    } else {
        "code"
    }
}

/// One row per recorded hop: an asset through a job or dataset into
/// another asset, then a dataset into each chart and each chart into its
/// dashboards. A hop recorded twice keeps its strongest proof.
pub fn movement_links(movement: &Value) -> Vec<Value> {
    let graph = &movement["graph"];
    let presentation = &movement["presentation"];
    let assets: HashMap<String, String> = items(graph, "assets")
        .filter_map(|asset| {
            let id = id_of(asset, "assetId", "asset_id")?;
            let name = named(
                asset,
                &["qualifiedName", "displayName", "name"],
                "asset",
                &id,
            );
            Some((id, name))
        })
        .collect();
    let datasets: HashMap<String, String> = items(presentation, "datasets")
        .filter_map(|dataset| {
            let id = text(&dataset["datasetId"])?;
            Some((id.clone(), named(dataset, &["name"], "dataset", &id)))
        })
        .collect();
    let workloads: HashMap<String, String> = items(graph, "jobVersions")
        .filter_map(|version| {
            let id = id_of(version, "jobVersionId", "job_version_id")?;
            let dataset = id_of(version, "datasetId", "dataset_id");
            if is_masked(version) {
                let kind = if version["workloadType"] == json!("dataset") {
                    "dataset"
                } else {
                    "job"
                };
                return Some((id, format!("Restricted {kind}")));
            }
            let name = match dataset.as_ref().and_then(|d| datasets.get(d)) {
                Some(name) => format!("dataset {name}"),
                None if version["workloadType"] == json!("dataset") || dataset.is_some() => {
                    format!("dataset {}", named(version, &["jobName"], "dataset", &id))
                }
                None => format!("job {}", named(version, &["jobName"], "job", &id)),
            };
            Some((id, name))
        })
        .collect();
    let mut links: Vec<(String, String, String, &'static str)> = Vec::new();
    let mut add = |from: String, via: String, to: String, evidence: &'static str| match links
        .iter_mut()
        .find(|l| l.0 == from && l.1 == via && l.2 == to)
    {
        Some(link) => link.3 = stronger(link.3, evidence),
        None => links.push((from, via, to, evidence)),
    };
    for relation in items(graph, "relations") {
        let ends = (
            id_of(relation, "sourceAssetId", "source_asset_id").and_then(|id| assets.get(&id)),
            id_of(relation, "targetAssetId", "target_asset_id").and_then(|id| assets.get(&id)),
            id_of(relation, "jobVersionId", "job_version_id").and_then(|id| workloads.get(&id)),
        );
        if let (Some(from), Some(to), Some(via)) = ends {
            add(
                from.clone(),
                via.clone(),
                to.clone(),
                relation_evidence(relation),
            );
        }
    }
    let mut charts: HashMap<String, String> = HashMap::new();
    for chart in items(presentation, "visualizations") {
        let (Some(id), Some(dataset)) =
            (text(&chart["visualizationId"]), text(&chart["datasetId"]))
        else {
            continue;
        };
        let Some(dataset_name) = datasets.get(&dataset) else {
            continue;
        };
        let name = named(chart, &["name"], "visualization", &id);
        add(
            format!("dataset {dataset_name}"),
            "—".into(),
            format!("chart {name}"),
            "saved",
        );
        charts.insert(id, name);
    }
    for dashboard in items(presentation, "dashboards") {
        let Some(id) = text(&dashboard["dashboardId"]) else {
            continue;
        };
        let name = named(dashboard, &["name"], "dashboard", &id);
        for chart in items(dashboard, "visualizationIds").filter_map(text) {
            if let Some(chart_name) = charts.get(&chart) {
                add(
                    format!("chart {chart_name}"),
                    "—".into(),
                    format!("dashboard {name}"),
                    "saved",
                );
            }
        }
    }
    links
        .into_iter()
        .map(|(from, via, to, evidence)| json!({"from": from, "via": via, "to": to, "evidence": evidence}))
        .collect()
}

fn stronger(left: &'static str, right: &'static str) -> &'static str {
    let rank = |e: &str| EVIDENCE_STRENGTH.iter().position(|s| *s == e).unwrap_or(0);
    if rank(right) > rank(left) {
        right
    } else {
        left
    }
}

/// What the view leaves out: items past the provider's limits, hidden ones
/// and links it could not resolve.
pub fn movement_notes(movement: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    let omitted = &movement["truncation"]["omitted"];
    let omitted_total: u64 = omitted
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, count)| count.as_u64())
        .sum();
    if omitted_total > 0 {
        let parts: Vec<String> = omitted
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, count)| {
                let count = count.as_u64().filter(|n| *n > 0)?;
                Some(format!(
                    "{count} {}",
                    key.trim_end_matches("Count").to_lowercase()
                ))
            })
            .collect();
        notes.push(format!(
            "Too large to show whole: {} more left out. Open the asset in the web's lineage page for all of it.",
            parts.join(", ")
        ));
    }
    let masked = ["assets", "jobVersions"]
        .iter()
        .flat_map(|key| items(&movement["graph"], key))
        .chain(
            ["datasets", "visualizations", "dashboards"]
                .iter()
                .flat_map(|key| items(&movement["presentation"], key)),
        )
        .filter(|item| is_masked(item))
        .count();
    if masked > 0 {
        notes.push(format!(
            "{masked} item(s) you have no access to show as Restricted."
        ));
    }
    let unresolved: u64 = movement["unresolved"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, count)| count.as_u64())
        .sum();
    if unresolved > 0 {
        notes.push(format!(
            "{unresolved} recorded link(s) could not be resolved to a resource."
        ));
    }
    notes
}

// ---------- versions ----------

fn column_names(columns: &Value) -> String {
    let names: Vec<String> = columns
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|column| match column {
            Value::String(name) => Some(name.clone()),
            other => text(&other["name"]).or_else(|| text(&other["columnName"])),
        })
        .collect();
    names.join(", ")
}

/// One row per schema version, newest first as the provider orders them.
pub fn version_rows(history: &Value) -> Vec<Value> {
    items(history, "versions")
        .map(|version| {
            let summary = &version["changeSummary"];
            let observed = ["observedOn", "catalogObservedOn", "createdOn"]
                .iter()
                .find_map(|key| text(&version[*key]));
            let observation = &version["latestObservation"];
            let seen_in = match (
                text(&observation["jobVersionId"]),
                text(&observation["runId"]),
            ) {
                (Some(job), Some(run)) => format!("job version {job}, run {run}"),
                (Some(job), None) => format!("job version {job}"),
                (None, Some(run)) => format!("run {run}"),
                (None, None) => String::new(),
            };
            json!({
                "version": version["versionNumber"],
                "observed": observed,
                "columns": version["schema"]["columns"].as_array().map(Vec::len),
                "added": column_names(&summary["added"]),
                "removed": column_names(&summary["removed"]),
                "changed": column_names(&summary["changed"]),
                "seenIn": seen_in,
                "schemaHash": version["schemaHash"],
            })
        })
        .collect()
}

/// "1-20 of 31 versions · next page: --offset 20".
pub fn versions_summary(history: &Value) -> String {
    let offset = history["offset"].as_u64().unwrap_or(0);
    let shown = history["versions"].as_array().map_or(0, Vec::len) as u64;
    let total = history["total"].as_u64().unwrap_or(offset + shown);
    let mut text = format!("{}-{} of {total} versions", offset + 1, offset + shown);
    if history["hasMore"] == json!(true) {
        let next = history["nextOffset"].as_u64().unwrap_or(offset + shown);
        text.push_str(&format!(" · next page: --offset {next}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn movement() -> Value {
        json!({
            "graph": {
                "centerAssetId": 2,
                "assets": [
                    {"assetId": 1, "qualifiedName": "raw.orders", "assetType": "TABLE"},
                    {"assetId": 2, "qualifiedName": "mart.orders", "assetType": "TABLE"},
                    {"assetId": 3, "masked": true},
                ],
                "relations": [
                    {"relationId": 9, "sourceAssetId": 1, "targetAssetId": 2, "jobVersionId": 5},
                    {"relationId": 10, "sourceAssetId": 1, "targetAssetId": 2, "jobVersionId": 5, "runId": 77},
                    {"relationId": 11, "sourceAssetId": 2, "targetAssetId": 3, "jobVersionId": 6},
                ],
                "jobVersions": [
                    {"jobVersionId": 5, "jobId": 41, "jobName": "nightly_orders"},
                    {"jobVersionId": 6, "masked": true},
                ],
            },
            "presentation": {
                "datasets": [{"datasetId": 8, "name": "Orders live"}],
                "visualizations": [{"visualizationId": 12, "datasetId": 8, "name": "Revenue"}],
                "dashboards": [{"dashboardId": 20, "name": "Sales", "visualizationIds": [12]}],
            },
            "truncation": {"omitted": {"assetCount": 3, "relationCount": 0}, "limits": {}},
            "unresolved": {"relations": 1},
        })
    }

    #[test]
    fn a_hop_keeps_its_strongest_proof_and_hidden_items_stay_restricted() {
        let links = movement_links(&movement());
        assert_eq!(
            links[0],
            json!({"from": "raw.orders", "via": "job nightly_orders", "to": "mart.orders", "evidence": "runtime"})
        );
        assert_eq!(links[1]["via"], "Restricted job");
        assert_eq!(links[1]["to"], "Restricted asset");
        assert_eq!(links.len(), 4, "{links:#?}");
        assert_eq!(
            links[2],
            json!({"from": "dataset Orders live", "via": "—", "to": "chart Revenue", "evidence": "saved"})
        );
        assert_eq!(links[3]["to"], "dashboard Sales");
    }

    #[test]
    fn notes_say_what_was_left_out() {
        let notes = movement_notes(&movement());
        assert!(notes[0].contains("3 asset"), "{notes:?}");
        assert!(notes[1].starts_with("2 item(s)"), "{notes:?}");
        assert!(notes[2].starts_with("1 recorded link"), "{notes:?}");
    }

    #[test]
    fn versions_show_their_column_changes_and_where_they_were_seen() {
        let history = json!({"versions": [{
            "assetVersionId": 4, "versionNumber": 3, "schemaHash": "ab",
            "schema": {"columns": [{"name": "id"}, {"name": "total"}]},
            "changeSummary": {"added": [{"name": "total"}], "removed": ["old"], "changed": []},
            "observedOn": "2026-11-01T10:00:00Z",
            "latestObservation": {"jobVersionId": 5, "runId": 77}}],
            "total": 31, "offset": 0, "hasMore": true, "nextOffset": 20});
        let rows = version_rows(&history);
        assert_eq!(rows[0]["columns"], 2);
        assert_eq!(rows[0]["added"], "total");
        assert_eq!(rows[0]["removed"], "old");
        assert_eq!(rows[0]["seenIn"], "job version 5, run 77");
        assert_eq!(
            versions_summary(&history),
            "1-1 of 31 versions · next page: --offset 20"
        );
    }
}
