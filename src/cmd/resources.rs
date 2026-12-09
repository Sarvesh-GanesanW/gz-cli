//! `gz resources`: the site's Resource Master, every resource ever created
//! with who made it, when, and whether it was deleted.
//!
//! Contract: `GET etl /etl/catalog/resources` with `q`, `kinds` (comma
//! list), `status` (all|active|deleted), `createdBy`, `createdFrom`,
//! `createdBefore` (ISO with a zone), `sort` (name|kind|id|createdBy|
//! createdOn), `order` (asc|desc), `limit` (1-100, default 25) and
//! `offset` → `{results: [{kind, id, name, createdBy, createdOn,
//! isDeleted}], total, creators, hasMore, limit, offset}`; a bad value is
//! refused with 422 and its `message` (etl-provider
//! utils/catalog_resources.py:16-200; web pages/apiCatalog/
//! masterResourcesApi.js:4-44, MasterResourceTable.js:27-170).

use anyhow::{bail, Result};
use clap::{Args, ValueEnum};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::Runtime;
use crate::output::{self, OutputFormat};
use crate::tui::format;

const SVC: &str = "etl";
const PATH: &str = "/etl/catalog/resources";
/// The provider's page size when none is asked for, and its largest.
const DEFAULT_PAGE: usize = 25;
const MAX_PAGE: usize = 100;
const MAX_SEARCH_CHARS: usize = 200;

/// A kind of resource the registry records, as the route names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ResourceKind {
    Connection,
    Dashboard,
    Dataset,
    Filter,
    Job,
    Project,
    Schedule,
    Visualization,
    Workspace,
    Experiment,
    Model,
    Notebook,
    Warehouse,
    LakehouseDatabase,
}

impl ResourceKind {
    /// The `kinds` value the route takes.
    pub fn key(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Dashboard => "dashboard",
            Self::Dataset => "dataset",
            Self::Filter => "filter",
            Self::Job => "job",
            Self::Project => "project",
            Self::Schedule => "schedule",
            Self::Visualization => "visualization",
            Self::Workspace => "workspace",
            Self::Experiment => "experiment",
            Self::Model => "model",
            Self::Notebook => "notebook",
            Self::Warehouse => "warehouse",
            Self::LakehouseDatabase => "lakehouse_database",
        }
    }
}

/// The web's label for each registry kind (MasterResourceTable.js:27-42).
pub const KIND_LABELS: &[(&str, &str)] = &[
    ("connection", "Connection"),
    ("dashboard", "Dashboard"),
    ("dataset", "Dataset"),
    ("filter", "Filter"),
    ("job", "ETL Job"),
    ("project", "Project"),
    ("schedule", "Schedule"),
    ("visualization", "Visualization"),
    ("workspace", "Workspace"),
    ("experiment", "Experiment"),
    ("model", "Model"),
    ("notebook", "Notebook"),
    ("warehouse", "Warehouse"),
    ("lakehouse_database", "Lakehouse database"),
];

/// The web's label for a registry kind; an unknown kind shows as sent.
pub fn kind_label(kind: &str) -> String {
    KIND_LABELS
        .iter()
        .find(|(key, _)| *key == kind)
        .map_or(kind, |(_, label)| label)
        .to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ResourceStatus {
    All,
    Active,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ResourceSort {
    Name,
    Kind,
    Id,
    CreatedBy,
    CreatedOn,
}

impl ResourceSort {
    fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Kind => "kind",
            Self::Id => "id",
            Self::CreatedBy => "createdBy",
            Self::CreatedOn => "createdOn",
        }
    }
}

pub const RESOURCES_ABOUT: &str = "\
The site's Resource Master: every connection, dashboard, dataset, filter, \
job, project, schedule, visualization, workspace, experiment, model, \
notebook, warehouse and lakehouse database ever created, with who created \
it, when, and whether it was deleted since. It is the same list as the web \
app's Resource Master page.

--limit sets the page size (1-100, default 25); --offset or --all read \
further. Times take a UTC date or time (2026-11-01, 2026-11-01T08:00), \
an instant with a zone, or an age back from now (30m, 6h, 7d, 2w).

Examples:
  gz resources --kind dataset --kind dashboard --status deleted
  gz resources --search churn --created-by ana --created-from 7d
  gz resources --sort name --order asc --all -o csv > resources.csv
  gz resources --creators";

#[derive(Args, Debug)]
pub struct ResourcesArgs {
    #[arg(
        long,
        short = 's',
        value_name = "TEXT",
        help = "Name containing this text, or an exact resource id"
    )]
    pub search: Option<String>,
    #[arg(
        long = "kind",
        value_enum,
        value_name = "KIND",
        help = "Only this kind (repeat for several)"
    )]
    pub kinds: Vec<ResourceKind>,
    #[arg(
        long,
        value_enum,
        default_value = "all",
        help = "Active, deleted or both"
    )]
    pub status: ResourceStatus,
    #[arg(
        long,
        value_name = "USER",
        help = "Only what this user created; \"\" for resources with no creator"
    )]
    pub created_by: Option<String>,
    #[arg(long, value_name = "WHEN", help = "Created at or after this time")]
    pub created_from: Option<String>,
    #[arg(long, value_name = "WHEN", help = "Created before this time")]
    pub created_before: Option<String>,
    #[arg(long, value_enum, default_value = "created-on", help = "Sort by")]
    pub sort: ResourceSort,
    #[arg(
        long,
        value_parser = ["asc", "desc"],
        default_value = "desc",
        help = "Sort direction"
    )]
    pub order: String,
    #[arg(long, default_value_t = 0, help = "Rows to skip (for the next page)")]
    pub offset: u64,
    #[arg(long, conflicts_with = "offset", help = "Read every page")]
    pub all: bool,
    #[arg(
        long,
        conflicts_with_all = ["all", "offset"],
        help = "List the site's creators (for --created-by) instead of resources"
    )]
    pub creators: bool,
}

pub async fn run(rt: &Runtime, args: &ResourcesArgs) -> Result<()> {
    let filters = filters(args, crate::cmd::job_fix::now_ms())?;
    let page_size = page_size(rt.limit)?;
    if args.all && rt.limit.is_some() {
        bail!("--all reads every page; leave out --limit");
    }
    if args.creators {
        let page = fetch(rt, &filters, 1, 0).await?;
        return show_creators(rt, &page);
    }
    if !args.all {
        let page = fetch(rt, &filters, page_size, args.offset).await?;
        return show_page(rt, &page);
    }
    let mut rows = Vec::new();
    let mut offset = 0;
    loop {
        let page = fetch(rt, &filters, MAX_PAGE, offset).await?;
        let results = page["results"].as_array().cloned().unwrap_or_default();
        offset += results.len() as u64;
        rows.extend(results);
        if page["hasMore"] != json!(true) {
            let total = page["total"].clone();
            let all = json!({"results": rows, "total": total, "hasMore": false,
                             "limit": rows.len(), "offset": 0,
                             "creators": page["creators"].clone()});
            return show_page(rt, &all);
        }
    }
}

/// The query of every page but `limit` and `offset`, in the web's order.
pub fn filters(args: &ResourcesArgs, now_ms: i64) -> Result<Vec<(String, String)>> {
    let search = args.search.as_deref().unwrap_or_default().trim();
    if search.chars().count() > MAX_SEARCH_CHARS {
        bail!("--search takes at most {MAX_SEARCH_CHARS} characters");
    }
    let mut query = vec![("q".to_string(), search.to_string())];
    let mut kinds: Vec<&str> = Vec::new();
    for kind in &args.kinds {
        if !kinds.contains(&kind.key()) {
            kinds.push(kind.key());
        }
    }
    if !kinds.is_empty() {
        query.push(("kinds".into(), kinds.join(",")));
    }
    let status = match args.status {
        ResourceStatus::All => "all",
        ResourceStatus::Active => "active",
        ResourceStatus::Deleted => "deleted",
    };
    query.push(("status".into(), status.into()));
    if let Some(creator) = &args.created_by {
        query.push(("createdBy".into(), creator.clone()));
    }
    let from = instant(args.created_from.as_deref(), "--created-from", now_ms)?;
    let before = instant(args.created_before.as_deref(), "--created-before", now_ms)?;
    if let (Some((from_ms, _)), Some((before_ms, _))) = (&from, &before) {
        if from_ms >= before_ms {
            bail!("--created-from must be earlier than --created-before");
        }
    }
    if let Some((_, text)) = from {
        query.push(("createdFrom".into(), text));
    }
    if let Some((_, text)) = before {
        query.push(("createdBefore".into(), text));
    }
    query.push(("sort".into(), args.sort.key().into()));
    query.push(("order".into(), args.order.clone()));
    Ok(query)
}

/// An instant flag as epoch ms and the UTC text the route takes.
fn instant(raw: Option<&str>, flag: &str, now_ms: i64) -> Result<Option<(i64, String)>> {
    let Some(raw) = raw.map(str::trim) else {
        return Ok(None);
    };
    let at = age_ms(raw)
        .map(|age| now_ms - age)
        .or_else(|| format::epoch_ms(&Value::String(raw.to_string())));
    match at {
        Some(at) => Ok(Some((at, format::iso8601_utc(at)))),
        None => bail!(
            "{flag} takes a UTC date or time like 2026-11-01 or 2026-11-01T08:00, or an age like 7d"
        ),
    }
}

/// `30m`, `6h`, `7d`, `2w` in milliseconds.
fn age_ms(text: &str) -> Option<i64> {
    const MINUTE_MS: i64 = 60_000;
    let unit = text.chars().last()?;
    let amount: i64 = text[..text.len() - unit.len_utf8()].parse().ok()?;
    let unit_ms = match unit {
        'm' => MINUTE_MS,
        'h' => 60 * MINUTE_MS,
        'd' => 24 * 60 * MINUTE_MS,
        'w' => 7 * 24 * 60 * MINUTE_MS,
        _ => return None,
    };
    (amount > 0).then_some(amount * unit_ms)
}

fn page_size(limit: Option<usize>) -> Result<usize> {
    match limit {
        None => Ok(DEFAULT_PAGE),
        Some(n) if (1..=MAX_PAGE).contains(&n) => Ok(n),
        Some(_) => bail!("--limit is a page of 1 to {MAX_PAGE} resources; use --all for every one"),
    }
}

async fn fetch(
    rt: &Runtime,
    filters: &[(String, String)],
    limit: usize,
    offset: u64,
) -> Result<Value> {
    let mut query = filters.to_vec();
    query.push(("limit".into(), limit.to_string()));
    query.push(("offset".into(), offset.to_string()));
    rt.http
        .request_json(SVC, Method::GET, PATH, &query, None)
        .await
}

/// One table row per resource, in the web's columns.
pub fn rows(page: &Value) -> Vec<Value> {
    page["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            json!({
                "name": r["name"],
                "type": kind_label(r["kind"].as_str().unwrap_or_default()),
                "id": r["id"],
                "status": if r["isDeleted"] == json!(true) { "deleted" } else { "active" },
                "createdBy": r["createdBy"],
                "createdOn": r["createdOn"],
            })
        })
        .collect()
}

/// "1-25 of 137" and how to read the next page.
pub fn page_summary(page: &Value) -> String {
    let offset = page["offset"].as_u64().unwrap_or(0);
    let shown = page["results"].as_array().map_or(0, Vec::len) as u64;
    let total = page["total"].as_u64().unwrap_or(offset + shown);
    if shown == 0 {
        return format!("No resources here ({total} match).");
    }
    let mut text = format!("{}-{} of {total}", offset + 1, offset + shown);
    if page["hasMore"] == json!(true) {
        text.push_str(&format!(" · next page: --offset {}", offset + shown));
    }
    text
}

fn show_page(rt: &Runtime, page: &Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(page, rt.format, None);
    }
    let table = Value::Array(rows(page));
    output::print_with_columns(
        &table,
        rt.format,
        None,
        &["name", "type", "id", "status", "createdBy", "createdOn"],
    )?;
    if !rt.quiet {
        output::info(&page_summary(page));
    }
    Ok(())
}

fn show_creators(rt: &Runtime, page: &Value) -> Result<()> {
    let creators = page["creators"].clone();
    if rt.format != OutputFormat::Table {
        return output::print_value(&creators, rt.format, None);
    }
    for creator in creators.as_array().into_iter().flatten() {
        match creator.as_str() {
            Some("") | None => println!("{}", output::dim("(no creator)  use --created-by \"\"")),
            Some(name) => println!("{name}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Probe {
        #[command(flatten)]
        args: ResourcesArgs,
    }

    fn args(line: &[&str]) -> ResourcesArgs {
        Probe::try_parse_from([&["probe"], line].concat())
            .unwrap()
            .args
    }

    const NOW: i64 = 1_762_603_200_000; // 2025-11-08T12:00:00Z

    #[test]
    fn filters_follow_the_web_and_dedupe_kinds() {
        let query = filters(
            &args(&[
                "-s",
                " churn ",
                "--kind",
                "job",
                "--kind",
                "job",
                "--kind",
                "lakehouse-database",
                "--status",
                "deleted",
                "--created-by",
                "",
                "--sort",
                "created-by",
                "--order",
                "asc",
            ]),
            NOW,
        )
        .unwrap();
        let pairs: Vec<(&str, &str)> = query
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("q", "churn"),
                ("kinds", "job,lakehouse_database"),
                ("status", "deleted"),
                ("createdBy", ""),
                ("sort", "createdBy"),
                ("order", "asc")
            ]
        );
    }

    #[test]
    fn times_become_utc_instants_and_must_be_in_order() {
        let query = filters(
            &args(&[
                "--created-from",
                "7d",
                "--created-before",
                "2025-11-08T10:30",
            ]),
            NOW,
        )
        .unwrap();
        assert!(query.contains(&("createdFrom".into(), "2025-11-01T12:00:00Z".into())));
        assert!(query.contains(&("createdBefore".into(), "2025-11-08T10:30:00Z".into())));
        let err = filters(
            &args(&[
                "--created-from",
                "2025-11-08",
                "--created-before",
                "2025-11-01",
            ]),
            NOW,
        )
        .unwrap_err();
        assert!(err.to_string().contains("earlier than"), "{err}");
        let err = filters(&args(&["--created-from", "last week"]), NOW).unwrap_err();
        assert!(err.to_string().contains("--created-from takes"), "{err}");
    }

    #[test]
    fn the_page_size_is_the_providers_range() {
        assert_eq!(page_size(None).unwrap(), 25);
        assert_eq!(page_size(Some(100)).unwrap(), 100);
        assert!(page_size(Some(101)).is_err());
        assert!(page_size(Some(0)).is_err());
    }

    #[test]
    fn rows_use_the_webs_labels_and_the_summary_says_how_to_go_on() {
        let page = json!({"results": [
            {"kind": "lakehouse_database", "id": 7, "name": "sales", "createdBy": "ana",
             "createdOn": "2026-11-01T10:00:00", "isDeleted": true}],
            "total": 30, "hasMore": true, "limit": 1, "offset": 4});
        assert_eq!(rows(&page)[0]["type"], "Lakehouse database");
        assert_eq!(rows(&page)[0]["status"], "deleted");
        assert_eq!(page_summary(&page), "5-5 of 30 · next page: --offset 5");
    }
}
