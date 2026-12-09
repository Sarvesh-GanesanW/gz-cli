//! `gz table layout`, `gz table partition` and `gz table sort-order`: how a
//! lakehouse table is partitioned and sorted, and changing it.
//!
//! Endpoints (groundzero-iceberg-provider-api app_routes/table_versions.py
//! `get_table_layout`, `change_table_partitioning`,
//! `change_table_sort_order`; iceberg/table_versions.py `describe_layout`,
//! `_transform`, `change_sort_order`; the web app's getTableLayout,
//! changeTablePartitioning and changeTableSortOrder, lakehouseTableUtils.js):
//! - `GET /lakehouse/tables/{wh}/{db}/{t}/layout` → `{partitionSpec: [{name,
//!   column, transform}], sortOrder: [{column, transform, direction,
//!   nullOrder}]}`
//! - `PUT …/partitioning` `{add: [{column, transform, name?}], remove:
//!   [name]}` → the new layout
//! - `PUT …/sort-order` `{fields: [{column, direction, nullOrder,
//!   transform?}]}` → the new layout; an empty list unsorts
//!
//! Transforms, directions and null orders are checked here first, against
//! the lists the provider accepts; columns and whether a transform fits a
//! column's type are the provider's to check.

use std::collections::HashSet;

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use super::args::{PartitionArgs, SortOrderArgs, TableTarget};
use super::{locate_table, refused};
use crate::cmd::lakehouse_table::LakehouseTable;
use crate::cmd::{confirm, Runtime};
use crate::output::{self, OutputFormat};

const SVC: &str = "lakehouse";
const TRANSFORMS_HELP: &str = "identity, year, month, day, hour, bucket[N] or truncate[N]";

/// A partition or sort transform, as the provider parses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transform {
    Identity,
    Year,
    Month,
    Day,
    Hour,
    Bucket(u32),
    Truncate(u32),
}

impl Transform {
    pub fn parse(text: &str) -> Result<Self> {
        let lower = text.trim().to_ascii_lowercase();
        let simple = match lower.as_str() {
            "identity" => Some(Self::Identity),
            "year" => Some(Self::Year),
            "month" => Some(Self::Month),
            "day" => Some(Self::Day),
            "hour" => Some(Self::Hour),
            _ => None,
        };
        if let Some(transform) = simple {
            return Ok(transform);
        }
        let unknown = || anyhow::anyhow!("unknown transform '{text}': use {TRANSFORMS_HELP}");
        let (name, rest) = lower.split_once('[').ok_or_else(unknown)?;
        let width = rest.strip_suffix(']').ok_or_else(unknown)?;
        let make = match name {
            "bucket" => Self::Bucket,
            "truncate" => Self::Truncate,
            _ => return Err(unknown()),
        };
        match width.parse::<u32>() {
            Ok(n) if n > 0 => Ok(make(n)),
            _ => bail!("{name}[N] needs a whole number above 0 (got '{text}')"),
        }
    }

    /// As the provider reads it: `day`, `bucket[16]`.
    pub fn text(self) -> String {
        match self {
            Self::Identity => "identity".into(),
            Self::Year => "year".into(),
            Self::Month => "month".into(),
            Self::Day => "day".into(),
            Self::Hour => "hour".into(),
            Self::Bucket(n) => format!("bucket[{n}]"),
            Self::Truncate(n) => format!("truncate[{n}]"),
        }
    }
}

fn column_of<'a>(spec: &'a str, part: Option<&'a str>) -> Result<&'a str> {
    match part.map(str::trim) {
        Some(column) if !column.is_empty() => Ok(column),
        _ => bail!("'{spec}' names no column; write COLUMN first"),
    }
}

/// `COLUMN[:TRANSFORM[:NAME]]` as the provider's `{column, transform, name}`.
pub(crate) fn partition_field(spec: &str) -> Result<Value> {
    let mut parts = spec.splitn(3, ':');
    let column = column_of(spec, parts.next())?;
    let transform = match parts.next().map(str::trim) {
        None | Some("") => Transform::Identity,
        Some(text) => Transform::parse(text)?,
    };
    let mut field = json!({"column": column, "transform": transform.text()});
    match parts.next().map(str::trim) {
        Some("") => bail!("'{spec}' ends in an empty name; leave the last ':' off"),
        Some(name) => field["name"] = json!(name),
        None => {}
    }
    Ok(field)
}

/// The `PUT …/partitioning` body.
pub(crate) fn partitioning_body(add: &[String], remove: &[String]) -> Result<Value> {
    let add = add
        .iter()
        .map(|spec| partition_field(spec))
        .collect::<Result<Vec<_>>>()?;
    let remove: Vec<&str> = remove.iter().map(|name| name.trim()).collect();
    if remove.iter().any(|name| name.is_empty()) {
        bail!("--remove needs a partition field name; `gz table layout` lists them");
    }
    if add.is_empty() && remove.is_empty() {
        bail!("name a partition field to add or remove");
    }
    Ok(json!({"add": add, "remove": remove}))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NullOrder {
    First,
    Last,
}

fn direction_of(word: &str) -> Option<Direction> {
    match word {
        "asc" => Some(Direction::Asc),
        "desc" => Some(Direction::Desc),
        _ => None,
    }
}

fn null_order_of(word: &str) -> Option<NullOrder> {
    match word {
        "nulls-first" | "first" => Some(NullOrder::First),
        "nulls-last" | "last" => Some(NullOrder::Last),
        _ => None,
    }
}

fn set_once<T>(slot: &mut Option<T>, value: T, what: &str, spec: &str) -> Result<()> {
    if slot.is_some() {
        bail!("'{spec}' gives the {what} twice");
    }
    *slot = Some(value);
    Ok(())
}

/// `COLUMN[:asc|desc][:nulls-first|nulls-last][:TRANSFORM]` (the parts after
/// the column in any order) as the provider's sort field. Nulls default
/// as the provider's do: first when ascending, last when descending.
pub(crate) fn sort_field(spec: &str) -> Result<Value> {
    let mut parts = spec.split(':');
    let column = column_of(spec, parts.next())?;
    let (mut direction, mut nulls, mut transform) = (None, None, None);
    for part in parts {
        let word = part.trim().to_ascii_lowercase();
        if let Some(found) = direction_of(&word) {
            set_once(&mut direction, found, "direction", spec)?;
        } else if let Some(found) = null_order_of(&word) {
            set_once(&mut nulls, found, "null order", spec)?;
        } else {
            let found = Transform::parse(&word).with_context(|| {
                format!("in '{spec}': each part after the column is asc or desc, nulls-first or nulls-last, or a transform")
            })?;
            set_once(&mut transform, found, "transform", spec)?;
        }
    }
    let direction = direction.unwrap_or(Direction::Asc);
    let nulls = nulls.unwrap_or(match direction {
        Direction::Asc => NullOrder::First,
        Direction::Desc => NullOrder::Last,
    });
    let mut field = json!({
        "column": column,
        "direction": match direction { Direction::Asc => "asc", Direction::Desc => "desc" },
        "nullOrder": match nulls { NullOrder::First => "first", NullOrder::Last => "last" },
    });
    if let Some(transform) = transform {
        field["transform"] = json!(transform.text());
    }
    Ok(field)
}

/// The `PUT …/sort-order` body; no specs make the table unsorted.
pub(crate) fn sort_order_body(specs: &[String]) -> Result<Value> {
    let fields = specs
        .iter()
        .map(|spec| sort_field(spec))
        .collect::<Result<Vec<_>>>()?;
    let mut seen = HashSet::new();
    for field in &fields {
        let column = field["column"].as_str().unwrap_or_default();
        if !seen.insert(column.to_string()) {
            bail!("{column} is sorted by twice; a column can be sorted by only once");
        }
    }
    Ok(json!({"fields": fields}))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("—")
}

/// `nulls-first` (pyiceberg's name) as "nulls first".
fn nulls_text(value: &Value) -> String {
    text(value).replace('-', " ")
}

/// The layout as text: partition fields, then the sort order.
pub(crate) fn layout_text(table: &LakehouseTable, layout: &Value) -> String {
    let mut lines = vec![format!("Layout of {table}")];
    let partitions = layout["partitionSpec"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if partitions.is_empty() {
        lines.push("  Not partitioned".into());
    } else {
        lines.push("  Partitioned by".into());
        let width = partitions
            .iter()
            .map(|f| text(&f["name"]).chars().count())
            .max()
            .unwrap_or(0);
        for field in &partitions {
            lines.push(format!(
                "    {:<width$}  {} of {}",
                text(&field["name"]),
                text(&field["transform"]),
                text(&field["column"]),
            ));
        }
    }
    let sorts = layout["sortOrder"].as_array().cloned().unwrap_or_default();
    if sorts.is_empty() {
        lines.push("  Not sorted".into());
    } else {
        lines.push("  Sorted by".into());
        for (position, field) in sorts.iter().enumerate() {
            let transform = match text(&field["transform"]) {
                "identity" => String::new(),
                other => format!(" ({other})"),
            };
            lines.push(format!(
                "    {}. {}{transform} {}, {}",
                position + 1,
                text(&field["column"]),
                text(&field["direction"]),
                nulls_text(&field["nullOrder"]),
            ));
        }
    }
    lines.join("\n") + "\n"
}

async fn show_layout(rt: &Runtime, table: &LakehouseTable, reply: Value) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    print!("{}", layout_text(table, &reply["response"]));
    Ok(())
}

pub async fn show(rt: &Runtime, target: &TableTarget) -> Result<()> {
    let table = locate_table(rt, &target.table, target.warehouse.as_deref()).await?;
    let reply = rt
        .http
        .request_json(SVC, Method::GET, &table.path("layout"), &[], None)
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("cannot read the layout of {table}"),
                "Reading it needs Select on the table",
            )
        })?;
    show_layout(rt, &table, reply).await
}

pub async fn partition(rt: &Runtime, args: &PartitionArgs) -> Result<()> {
    let body = partitioning_body(&args.add, &args.remove)?;
    let target = &args.target;
    let table = locate_table(rt, &target.table, target.warehouse.as_deref()).await?;
    if !args.remove.is_empty() {
        confirm(
            args.yes,
            &format!(
                "Stop partitioning {table} by {}? Files already written keep their layout until the table is compacted",
                args.remove.join(", ")
            ),
        )?;
    }
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::PUT,
            &table.path("partitioning"),
            &[],
            Some(body),
        )
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("the partitioning of {table} was not changed"),
                &format!("`gz table layout {table}` shows it now"),
            )
        })?;
    if rt.format == OutputFormat::Table && !rt.quiet {
        output::success(&format!(
            "Partitioning of {table} changed. New files use it; files already written keep theirs until `gz table compact`."
        ));
    }
    show_layout(rt, &table, reply).await
}

pub async fn sort_order(rt: &Runtime, args: &SortOrderArgs) -> Result<()> {
    let body = sort_order_body(&args.by)?;
    let target = &args.target;
    let table = locate_table(rt, &target.table, target.warehouse.as_deref()).await?;
    let reply = rt
        .http
        .request_json(SVC, Method::PUT, &table.path("sort-order"), &[], Some(body))
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("the sort order of {table} was not changed"),
                &format!("`gz table layout {table}` shows it now"),
            )
        })?;
    if rt.format == OutputFormat::Table && !rt.quiet {
        let what = if args.none {
            "is now unsorted"
        } else {
            "has a new sort order"
        };
        output::success(&format!(
            "{table} {what}. Files written from now on follow it."
        ));
    }
    show_layout(rt, &table, reply).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_are_the_providers_list() {
        for (text, provider) in [
            ("identity", "identity"),
            ("Day", "day"),
            ("year", "year"),
            ("month", "month"),
            ("hour", "hour"),
            ("bucket[16]", "bucket[16]"),
            ("truncate[4]", "truncate[4]"),
        ] {
            assert_eq!(Transform::parse(text).unwrap().text(), provider);
        }
        for bad in [
            "void",
            "bucket",
            "bucket[0]",
            "bucket[x]",
            "truncate(4)",
            "days",
        ] {
            let err = format!("{:#}", Transform::parse(bad).unwrap_err());
            assert!(err.contains(bad), "{err}");
        }
    }

    #[test]
    fn partition_fields_default_to_identity_and_name_is_optional() {
        assert_eq!(
            partition_field("region").unwrap(),
            json!({"column": "region", "transform": "identity"})
        );
        assert_eq!(
            partition_field("order_date:day").unwrap(),
            json!({"column": "order_date", "transform": "day"})
        );
        assert_eq!(
            partition_field("id:bucket[16]:id_bucket").unwrap(),
            json!({"column": "id", "transform": "bucket[16]", "name": "id_bucket"})
        );
        assert!(partition_field(":day").is_err());
        assert!(partition_field("id:day:").is_err());
    }

    #[test]
    fn the_partitioning_body_sends_both_lists_like_the_web() {
        let body =
            partitioning_body(&["order_date:day".into()], &["order_date_month".into()]).unwrap();
        assert_eq!(
            body,
            json!({"add": [{"column": "order_date", "transform": "day"}], "remove": ["order_date_month"]})
        );
        assert!(partitioning_body(&[], &[" ".into()]).is_err());
    }

    #[test]
    fn sort_fields_take_their_parts_in_any_order_with_the_providers_defaults() {
        assert_eq!(
            sort_field("region").unwrap(),
            json!({"column": "region", "direction": "asc", "nullOrder": "first"})
        );
        assert_eq!(
            sort_field("order_date:desc").unwrap(),
            json!({"column": "order_date", "direction": "desc", "nullOrder": "last"})
        );
        assert_eq!(
            sort_field("created_at:day:nulls-first:DESC").unwrap(),
            json!({"column": "created_at", "direction": "desc", "nullOrder": "first", "transform": "day"})
        );
        let twice = format!("{:#}", sort_field("a:asc:desc").unwrap_err());
        assert!(twice.contains("direction twice"), "{twice}");
        let unknown = format!("{:#}", sort_field("a:sideways").unwrap_err());
        assert!(unknown.contains("asc or desc"), "{unknown}");
    }

    #[test]
    fn a_column_is_sorted_by_once_and_none_unsorts() {
        let err = format!(
            "{:#}",
            sort_order_body(&["a".into(), "a:desc".into()]).unwrap_err()
        );
        assert!(err.contains("sorted by twice"), "{err}");
        assert_eq!(sort_order_body(&[]).unwrap(), json!({"fields": []}));
    }

    #[test]
    fn the_layout_reads_as_partition_fields_then_sort_order() {
        let table = LakehouseTable::parse("Lineage.sales.orders").unwrap();
        let layout = json!({
            "partitionSpec": [
                {"name": "order_date_day", "column": "order_date", "transform": "day"},
                {"name": "id_bucket", "column": "id", "transform": "bucket[16]"},
            ],
            "sortOrder": [
                {"column": "region", "transform": "identity", "direction": "asc", "nullOrder": "nulls-first"},
                {"column": "created_at", "transform": "day", "direction": "desc", "nullOrder": "nulls-last"},
            ],
        });
        assert_eq!(
            layout_text(&table, &layout),
            "Layout of Lineage.sales.orders\n  Partitioned by\n    order_date_day  day of order_date\n    id_bucket       bucket[16] of id\n  Sorted by\n    1. region asc, nulls first\n    2. created_at (day) desc, nulls last\n"
        );
        let bare = layout_text(&table, &json!({"partitionSpec": [], "sortOrder": []}));
        assert!(
            bare.contains("Not partitioned") && bare.contains("Not sorted"),
            "{bare}"
        );
    }
}
