//! `gz table branch` and `gz table tag`: start and remove a lakehouse
//! table's branches and tags, start a write branch and publish it.
//!
//! Endpoints (groundzero-iceberg-provider-api app_routes/table_versions.py;
//! iceberg/table_versions.py and iceberg/write_branches.py):
//! - `PUT /lakehouse/tables/{wh}/{db}/{t}/branches/{name}` and
//!   `PUT …/tags/{name}` with `{snapshotId}` (the current snapshot when
//!   left out) → 201 `{name, snapshotId}`; the web app's createTableRef
//!   (lakehouseTableUtils.js), from TableVersions.js.
//! - `DELETE …/branches/{name}` and `DELETE …/tags/{name}` → `{name,
//!   deleted}`; the web app's removeTableRef. Branches go through
//!   `data_branch::drop_branch`, as `gz jobs discard` does.
//! - `PUT …/write-branches/{name}` (no body) → 201 `{name, snapshotId,
//!   writable}` and `POST …/write-branches/{name}/publish` → `{name,
//!   published, previousSnapshotId, currentSnapshotId, snapshots}`; the web
//!   app's publishWriteBranch (Table/tableActionsApi.js). Both through
//!   `data_branch`, which `gz jobs try/publish` use.
//!
//! Snapshot ids are text: they are 64-bit and the provider sends and takes
//! them as strings.

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use super::args::{BranchCreateArgs, RefNameArgs, TableTarget, TagCreateArgs};
use super::{locate_table, refused};
use crate::cmd::data_branch::{
    check_write_branch, drop_branch, make_write_branch, publish_write_branch, published_line,
};
use crate::cmd::lakehouse_table::LakehouseTable;
use crate::cmd::{confirm, seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::table_history::History;

const SVC: &str = "lakehouse";
const MAIN: &str = "main";
const WRITE_BRANCH_NAME: &str = "a write branch name";

/// A branch or a tag: the two kinds of named snapshot reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefKind {
    Branch,
    Tag,
}

impl RefKind {
    fn word(self) -> &'static str {
        match self {
            RefKind::Branch => "branch",
            RefKind::Tag => "tag",
        }
    }

    /// The route segment: `branches` or `tags`.
    fn segment(self) -> &'static str {
        match self {
            RefKind::Branch => "branches",
            RefKind::Tag => "tags",
        }
    }

    /// What removing one lets go, as the web app's confirm says it.
    fn removal_effect(self) -> &'static str {
        match self {
            RefKind::Branch => "Snapshots written only to this branch can then expire.",
            RefKind::Tag => "Its snapshot can expire once nothing else points at it.",
        }
    }
}

/// `…/branches/{name}` or `…/tags/{name}` of `table`.
pub(crate) fn ref_path(table: &LakehouseTable, kind: RefKind, name: &str) -> String {
    table.path(&format!("{}/{}", kind.segment(), seg(name)))
}

/// Refuses a name the route can't carry: empty, or with a `/`.
pub(crate) fn check_ref_name(kind: RefKind, name: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("give the {} a name", kind.word());
    }
    if name.contains('/') {
        bail!("a {} name can't contain '/' (got '{name}')", kind.word());
    }
    Ok(())
}

/// The body of a create: `{snapshotId}`, or `{}` for the current snapshot.
pub(crate) fn create_body(snapshot: Option<&str>) -> Value {
    match snapshot {
        Some(id) => json!({"snapshotId": id}),
        None => json!({}),
    }
}

fn is_snapshot_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The snapshot id `--at` names: as given when it is an id, else resolved
/// from the table's history (a branch, a tag, `previous`, a time).
async fn snapshot_at(
    rt: &Runtime,
    table: &LakehouseTable,
    at: Option<&str>,
) -> Result<Option<String>> {
    let Some(at) = at.map(str::trim) else {
        return Ok(None);
    };
    if is_snapshot_id(at) {
        return Ok(Some(at.to_string()));
    }
    let history = History::load(&rt.http, &table.warehouse, &table.name).await?;
    Ok(Some(history.resolve(at).context("--at")?.id.clone()))
}

async fn create(
    rt: &Runtime,
    kind: RefKind,
    target: &TableTarget,
    name: &str,
    at: Option<&str>,
) -> Result<()> {
    check_ref_name(kind, name)?;
    let table = locate_table(rt, &target.table, target.warehouse.as_deref()).await?;
    let snapshot = snapshot_at(rt, &table, at).await?;
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::PUT,
            &ref_path(&table, kind, name),
            &[],
            Some(create_body(snapshot.as_deref())),
        )
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("{} {name} of {table} was not created", kind.word()),
                &format!(
                    "`gz table versions {}` lists its snapshots, branches and tags",
                    table.name
                ),
            )
        })?;
    let made = &reply["response"];
    if rt.format != OutputFormat::Table {
        return rt.show(made.clone()).await;
    }
    output::success(&format!(
        "{} {name} of {table} points at snapshot {}",
        capitalized(kind.word()),
        made["snapshotId"].as_str().unwrap_or("?")
    ));
    Ok(())
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

async fn create_write_branch(rt: &Runtime, target: &TableTarget, name: &str) -> Result<()> {
    check_write_branch(name, WRITE_BRANCH_NAME)?;
    let table = locate_table(rt, &target.table, target.warehouse.as_deref()).await?;
    let made = make_write_branch(rt, &table, name).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(made).await;
    }
    output::success(&format!(
        "Write branch {name} of {table} starts at snapshot {}. A Spark run with spark.wap.branch={name} writes the table there; publish it with `gz table branch publish {table} {name}`",
        made["snapshotId"].as_str().unwrap_or("?")
    ));
    Ok(())
}

pub async fn create_branch(rt: &Runtime, args: &BranchCreateArgs) -> Result<()> {
    if args.write {
        return create_write_branch(rt, &args.target, &args.name).await;
    }
    create(
        rt,
        RefKind::Branch,
        &args.target,
        &args.name,
        args.at.as_deref(),
    )
    .await
}

pub async fn create_tag(rt: &Runtime, args: &TagCreateArgs) -> Result<()> {
    create(
        rt,
        RefKind::Tag,
        &args.target,
        &args.name,
        args.at.as_deref(),
    )
    .await
}

pub async fn remove(rt: &Runtime, kind: RefKind, args: &RefNameArgs) -> Result<()> {
    check_ref_name(kind, &args.name)?;
    if kind == RefKind::Branch && args.name == MAIN {
        bail!("main can't be removed: it is the table itself");
    }
    let table = locate_table(rt, &args.target.table, args.target.warehouse.as_deref()).await?;
    confirm(
        args.yes,
        &format!(
            "Remove {} {} of {table}? {}",
            kind.word(),
            args.name,
            kind.removal_effect()
        ),
    )?;
    let removed = match kind {
        RefKind::Branch => drop_branch(rt, &table, &args.name).await?,
        RefKind::Tag => rt
            .http
            .request_json(
                SVC,
                Method::DELETE,
                &ref_path(&table, kind, &args.name),
                &[],
                None,
            )
            .await
            .map(|reply| reply["response"].clone())
            .map_err(|err| {
                refused(
                    err,
                    &format!("tag {} of {table} was not removed", args.name),
                    &format!("`gz table versions {}` lists its tags", table.name),
                )
            })?,
    };
    if rt.format != OutputFormat::Table {
        return rt.show(removed).await;
    }
    output::success(&format!(
        "{} {} of {table} removed",
        capitalized(kind.word()),
        args.name
    ));
    Ok(())
}

pub async fn publish(rt: &Runtime, args: &RefNameArgs) -> Result<()> {
    check_write_branch(&args.name, WRITE_BRANCH_NAME)?;
    let table = locate_table(rt, &args.target.table, args.target.warehouse.as_deref()).await?;
    confirm(
        args.yes,
        &format!(
            "Publish {name} to {table}? main moves to what {name} holds and the branch is removed; if someone wrote to main since the branch was made, publishing is refused",
            name = args.name
        ),
    )?;
    let reply = publish_write_branch(rt, &table, &args.name)
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("{} was not published to {table}", args.name),
                &format!(
                    "`gz table versions {}` shows main and the branch",
                    table.name
                ),
            )
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    output::success(&format!(
        "{}; branch {} removed",
        published_line(&table, &reply),
        args.name
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_the_kind_and_encode_the_name() {
        let table = LakehouseTable::parse("Lineage.sales.orders").unwrap();
        assert_eq!(
            ref_path(&table, RefKind::Tag, "month end"),
            "/lakehouse/tables/Lineage/sales/orders/tags/month%20end"
        );
        assert_eq!(
            ref_path(&table, RefKind::Branch, "backfill"),
            "/lakehouse/tables/Lineage/sales/orders/branches/backfill"
        );
    }

    #[test]
    fn a_create_names_its_snapshot_or_leaves_it_to_the_provider() {
        assert_eq!(
            create_body(Some("5512873420917")),
            json!({"snapshotId": "5512873420917"})
        );
        assert_eq!(create_body(None), json!({}));
        assert!(is_snapshot_id("104"));
        assert!(!is_snapshot_id("previous"));
    }

    #[test]
    fn names_a_route_cannot_carry_are_refused() {
        assert!(check_ref_name(RefKind::Tag, " ").is_err());
        let slash = format!("{:#}", check_ref_name(RefKind::Branch, "a/b").unwrap_err());
        assert!(slash.contains("can't contain '/'"), "{slash}");
        check_ref_name(RefKind::Tag, "month-end close").unwrap();
    }
}
