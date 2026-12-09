//! `gz table` commands that work on one lakehouse table or warehouse by
//! name: column statistics (`profile`), moving main back (`rollback`),
//! branches and tags (`refs`), partitioning and sort order (`layout`),
//! dropped tables (`dropped`) and scheduled maintenance (`maintenance`).
//! They all name the table the same way.

pub(crate) mod args;
pub(crate) mod dropped;
pub(crate) mod layout;
pub(crate) mod maintenance;
pub(crate) mod profile;
pub(crate) mod refs;
pub(crate) mod rollback;

use anyhow::{bail, Result};

use crate::cli::{ShellArgs, TableBranchAction, TableMaintenanceAction, TableTagAction};
use crate::cmd::lakehouse_table::LakehouseTable;
use crate::cmd::Runtime;
use crate::table_history::{History, TableName};

/// `gz table branch …`.
pub async fn run_branch(rt: &Runtime, action: &TableBranchAction) -> Result<()> {
    match action {
        TableBranchAction::Create(args) => refs::create_branch(rt, args).await,
        TableBranchAction::Remove(args) => refs::remove(rt, refs::RefKind::Branch, args).await,
        TableBranchAction::Publish(args) => refs::publish(rt, args).await,
    }
}

/// `gz table tag …`.
pub async fn run_tag(rt: &Runtime, action: &TableTagAction) -> Result<()> {
    match action {
        TableTagAction::Create(args) => refs::create_tag(rt, args).await,
        TableTagAction::Remove(args) => refs::remove(rt, refs::RefKind::Tag, args).await,
    }
}

/// `gz table maintenance …`.
pub async fn run_maintenance(rt: &Runtime, action: &TableMaintenanceAction) -> Result<()> {
    match action {
        TableMaintenanceAction::List(args) => maintenance::list(rt, args).await,
        TableMaintenanceAction::Set(args) => maintenance::set(rt, args).await,
        TableMaintenanceAction::Remove(args) => maintenance::remove(rt, args).await,
        TableMaintenanceAction::Run(args) => maintenance::run(rt, args).await,
    }
}

/// The warehouse `--warehouse` names (a name or an id), else the one
/// `gz sql` remembers, else a choice on the terminal.
pub(crate) async fn warehouse_name(rt: &Runtime, flag: Option<&str>) -> Result<String> {
    let shell = ShellArgs {
        warehouse: flag.map(str::to_string),
        ..ShellArgs::default()
    };
    Ok(crate::sql::warehouse(rt, &shell).await?.name)
}

/// A refused request as "{what}: {the provider's reason}. {next}", so the
/// reason comes first and the next step last.
pub(crate) fn refused(err: anyhow::Error, what: &str, next: &str) -> anyhow::Error {
    let reason = crate::http::readable_error(&format!("{err:#}"));
    anyhow::anyhow!("{what}: {}. {next}", reason.trim_end_matches('.'))
}

/// The table `text` names, with its warehouse chosen as [`warehouse_name`]
/// chooses it when `text` names none.
pub(crate) async fn locate_table(
    rt: &Runtime,
    text: &str,
    flag: Option<&str>,
) -> Result<LakehouseTable> {
    let target = Target::parse(text)?;
    let shell = target.shell(&ShellArgs {
        warehouse: flag.map(str::to_string),
        ..ShellArgs::default()
    })?;
    let warehouse = crate::sql::warehouse(rt, &shell).await?;
    Ok(LakehouseTable {
        warehouse: warehouse.name,
        name: target.table,
    })
}

/// A table as the user named it: `WAREHOUSE.DATABASE.TABLE`, or
/// `DATABASE.TABLE` with the warehouse from `--warehouse` or the profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub warehouse: Option<String>,
    pub table: TableName,
}

impl Target {
    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.iter().any(|part| part.trim().is_empty()) {
            bail!("write the table as WAREHOUSE.DATABASE.TABLE or DATABASE.TABLE (got '{text}')");
        }
        match parts[..] {
            [warehouse, database, table] => Ok(Self {
                warehouse: Some(warehouse.to_string()),
                table: TableName::parse(&format!("{database}.{table}"))?,
            }),
            [_, _] => Ok(Self {
                warehouse: None,
                table: TableName::parse(text)?,
            }),
            _ => bail!(
                "write the table as WAREHOUSE.DATABASE.TABLE or DATABASE.TABLE (got '{text}')"
            ),
        }
    }

    /// The session options with the warehouse this table names; refuses a
    /// `--warehouse` that says otherwise.
    fn shell(&self, shell: &ShellArgs) -> Result<ShellArgs> {
        let warehouse = match (&self.warehouse, &shell.warehouse) {
            (Some(named), Some(flag)) if named != flag => bail!(
                "the table names warehouse {named} but --warehouse says {flag}; give one of them"
            ),
            (Some(named), _) => Some(named.clone()),
            (None, flag) => flag.clone(),
        };
        Ok(ShellArgs {
            warehouse,
            ..shell.clone()
        })
    }
}

/// A table with its warehouse chosen and its history read.
pub(crate) struct Located {
    pub warehouse: String,
    pub table: TableName,
    pub history: History,
    /// The session options, set to that warehouse.
    pub shell: ShellArgs,
}

impl Located {
    pub async fn find(rt: &Runtime, text: &str, shell: &ShellArgs) -> Result<Self> {
        let target = Target::parse(text)?;
        let shell = target.shell(shell)?;
        let warehouse = crate::sql::warehouse(rt, &shell).await?;
        let history = History::load(&rt.http, &warehouse.name, &target.table).await?;
        Ok(Self {
            shell: ShellArgs {
                warehouse: Some(warehouse.name.clone()),
                ..shell
            },
            warehouse: warehouse.name,
            table: target.table,
            history,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_names_its_warehouse_or_takes_it_from_the_flag() {
        let full = Target::parse("GZWarehousePROD.DemoDB.ProductionMetrics").unwrap();
        assert_eq!(full.warehouse.as_deref(), Some("GZWarehousePROD"));
        assert_eq!(full.table.to_string(), "DemoDB.ProductionMetrics");

        let short = Target::parse("DemoDB.ProductionMetrics").unwrap();
        assert_eq!(short.warehouse, None);
        let flag = ShellArgs {
            warehouse: Some("Lineage".into()),
            ..ShellArgs::default()
        };
        assert_eq!(
            short.shell(&flag).unwrap().warehouse.as_deref(),
            Some("Lineage")
        );
        assert_eq!(
            full.shell(&ShellArgs::default())
                .unwrap()
                .warehouse
                .as_deref(),
            Some("GZWarehousePROD")
        );
        let clash = format!("{:#}", full.shell(&flag).unwrap_err());
        assert!(clash.contains("--warehouse says Lineage"), "{clash}");
    }

    #[test]
    fn other_shapes_are_refused() {
        for text in ["orders", "a.b.c.d", "wh..orders", ".b.c"] {
            assert!(Target::parse(text).is_err(), "{text}");
        }
    }
}
