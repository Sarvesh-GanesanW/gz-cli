//! Arguments of `gz table layout/partition/sort-order`, `branch`, `tag`,
//! `dropped`, `restore` and `maintenance`. The subcommand enums sit in
//! `cli.rs`, beside `TableAction`.

use clap::{ArgGroup, Args, ValueEnum};

const TABLE_HELP: &str = "Table as WAREHOUSE.DATABASE.TABLE, or DATABASE.TABLE with --warehouse";
const WAREHOUSE_HELP: &str = "Warehouse name or id (default: the one `gz sql` remembers)";

/// One table, named the way `gz table rollback` names it.
#[derive(Args, Debug, Clone)]
pub struct TableTarget {
    #[arg(help = TABLE_HELP)]
    pub table: String,
    #[arg(long, help = WAREHOUSE_HELP)]
    pub warehouse: Option<String>,
}

/// A whole warehouse.
#[derive(Args, Debug, Clone)]
pub struct WarehouseTarget {
    #[arg(long, help = WAREHOUSE_HELP)]
    pub warehouse: Option<String>,
}

pub const LAYOUT_ABOUT: &str = "How a lakehouse table is partitioned and sorted.

Partition fields split the files the table writes by a column's value or a \
transform of it (day of a timestamp, a hash bucket). The sort order is the \
order rows are written in within each file. Change them with \
`gz table partition` and `gz table sort-order`.

Examples:
  gz table layout GZWarehousePROD.sales.orders
  gz table layout sales.orders --warehouse Lineage -o json";

pub const PARTITION_ABOUT: &str = "Add or remove partition fields of a lakehouse table.

--add takes COLUMN[:TRANSFORM[:NAME]]. TRANSFORM is one of:
  identity     the value itself (the default)
  year, month, day   of a date or timestamp column
  hour         of a timestamp column
  bucket[N]    a hash of the value into N buckets
  truncate[N]  the value cut to width N (text, numbers, binary)
NAME names the partition field (default: the lakehouse picks one, such as \
order_date_day). --remove takes a partition field's name, as `gz table \
layout` shows it.

Only files written from now on use the new layout; files already written keep \
theirs until the table is compacted (`gz table compact`). Removing a field \
asks first, unless --yes. Needs AlterTable on the table.

Examples:
  gz table partition sales.orders --add order_date:day
  gz table partition Lineage.sales.orders --add customer_id:bucket[16]:customer_bucket
  gz table partition sales.orders --remove order_date_month --add order_date:day --yes";

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("change").required(true).multiple(true).args(["add", "remove"])))]
pub struct PartitionArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(
        long,
        value_name = "COLUMN[:TRANSFORM[:NAME]]",
        help = "Partition by a column (repeat for several); TRANSFORM defaults to identity"
    )]
    pub add: Vec<String>,
    #[arg(
        long,
        value_name = "FIELD",
        help = "Stop partitioning by this partition field (repeat for several)"
    )]
    pub remove: Vec<String>,
    #[arg(long, short = 'y', help = "Remove fields without asking")]
    pub yes: bool,
}

pub const SORT_ORDER_ABOUT: &str = "Replace the sort order of a lakehouse table.

Each --by is COLUMN[:asc|desc][:nulls-first|nulls-last][:TRANSFORM], in the \
order rows are sorted by. Direction defaults to asc; nulls come first when \
ascending and last when descending unless you say otherwise. TRANSFORM sorts \
by a transform of the column (identity, year, month, day, hour, bucket[N], \
truncate[N]) and defaults to the value itself. --none makes the table \
unsorted.

Only files written from now on are sorted this way. Needs AlterTable.

Examples:
  gz table sort-order sales.orders --by order_date:desc --by region
  gz table sort-order Lineage.sales.orders --by created_at:asc:nulls-last:day
  gz table sort-order sales.orders --none";

#[derive(Args, Debug)]
pub struct SortOrderArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(
        long,
        value_name = "COLUMN[:DIRECTION][:NULLS][:TRANSFORM]",
        required_unless_present = "none",
        help = "Sort by this column (repeat in order)"
    )]
    pub by: Vec<String>,
    #[arg(long, conflicts_with = "by", help = "Make the table unsorted")]
    pub none: bool,
}

const AT_HELP: &str = "The snapshot it names: a branch, a tag, a snapshot id, `current`, \
`previous`, or a UTC date or time like 2026-09-16 (default: the current snapshot)";

pub const BRANCH_CREATE_ABOUT: &str = "Start a branch of a lakehouse table.

A branch is a line of snapshots beside main; it keeps its snapshots from \
expiring while it exists. --at picks where it starts (default: main's current \
snapshot).

--write makes a write branch instead: it starts at the current snapshot and \
turns on write-audit-publish for the table, so a Spark run that sets \
spark.wap.branch to the branch's name writes there instead of main. Publish \
it with `gz table branch publish`. A write branch name is 1 to 64 letters, \
digits, '_' or '-', and a table with data policies cannot have one. \
`gz jobs try` makes and publishes write branches for a whole job.

Needs AlterTable on the table.

Examples:
  gz table branch create sales.orders backfill
  gz table branch create Lineage.sales.orders audit-sept --at 2026-09-30
  gz table branch create sales.orders nightly_fix --write";

#[derive(Args, Debug)]
pub struct BranchCreateArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(help = "Branch name")]
    pub name: String,
    #[arg(long, value_name = "REF", help = AT_HELP)]
    pub at: Option<String>,
    #[arg(
        long,
        conflicts_with = "at",
        help = "Make a write branch a Spark run can write to (starts at the current snapshot)"
    )]
    pub write: bool,
}

pub const TAG_CREATE_ABOUT: &str = "Tag a snapshot of a lakehouse table.

A tag names one snapshot and keeps it from expiring, for a month-end close or \
a release. --at picks the snapshot (default: the current one). Needs \
AlterTable.

Examples:
  gz table tag create sales.orders month-end-close
  gz table tag create Lineage.sales.orders before-backfill --at previous";

#[derive(Args, Debug)]
pub struct TagCreateArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(help = "Tag name")]
    pub name: String,
    #[arg(long, value_name = "REF", help = AT_HELP)]
    pub at: Option<String>,
}

/// A branch or tag to remove or publish.
#[derive(Args, Debug)]
pub struct RefNameArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(help = "Branch or tag name")]
    pub name: String,
    #[arg(long, short = 'y', help = "Do it without asking")]
    pub yes: bool,
}

pub const BRANCH_PUBLISH_ABOUT: &str =
    "Publish a write branch: move main to it and remove the branch.

main fast-forwards to what the branch holds. If someone wrote to main since \
the branch was made, publishing is refused rather than dropping their rows. \
When the table's quality gate is on, the branch needs a passing verdict for \
its head (`gz quality show WAREHOUSE.DATABASE.TABLE`). Asks first, unless \
--yes.

Needs AlterTable, plus Insert for appended rows and Update for other changes.

Example:
  gz table branch publish Lineage.sales.orders nightly_fix";

pub const DROPPED_ABOUT: &str =
    "Tables dropped from a warehouse that you can restore, newest first.

Only tables dropped without PURGE are kept: their files stay in the bucket. \
Tables you could not create in their database again are left out. Restore \
one with `gz table restore`.

Examples:
  gz table dropped --warehouse Lineage
  gz table dropped -o json";

pub const RESTORE_ABOUT: &str =
    "Bring back a dropped table, with its data and history as they were.

Name it by its drop id from `gz table dropped`, or as DATABASE.TABLE for the \
newest drop of that name. It comes back under its old name only: if a table \
by that name exists now, rename or drop that one first; if its database is \
gone, create it first. The drop removed the table's access rules, row \
filters, masks and classification; they do not come back, so set them again \
before sharing it. Needs CreateTable in the database.

Examples:
  gz table restore 42 --warehouse Lineage
  gz table restore sales.orders --warehouse Lineage";

#[derive(Args, Debug)]
pub struct RestoreArgs {
    #[arg(
        value_name = "DROP_ID|DATABASE.TABLE",
        help = "Drop id from `gz table dropped`, or DATABASE.TABLE for its newest drop"
    )]
    pub dropped: String,
    #[arg(long, help = WAREHOUSE_HELP)]
    pub warehouse: Option<String>,
}

/// How a scheduled compaction rewrites files (the provider's
/// `table_maintenance_store.STRATEGIES`).
#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strategy {
    /// Combine small files.
    #[default]
    Binpack,
    /// Combine and sort by --sort-order.
    Sort,
}

impl Strategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Strategy::Binpack => "binpack",
            Strategy::Sort => "sort",
        }
    }
}

pub const MAINTENANCE_SET_ABOUT: &str = "Put a table under scheduled maintenance, or change what it gets.

The warehouse's maintenance run expires the table's old snapshots \
(--expire-snapshots), compacts it (--compaction), or both. This replaces the \
table's settings: what you leave off is turned off. To take the table out, \
use `gz table maintenance remove`.

Snapshots expire by the table's retention settings \
(history.expire.max-snapshot-age-ms and history.expire.min-snapshots-to-keep, \
shown by `gz tags retention`); a table without them keeps snapshots newer \
than 7 days and at least the last 5.

Compaction runs on a Spark session: --strategy binpack (the default) combines \
small files, --strategy sort also sorts them by --sort-order, written as \
engine sort text (\"order_date DESC NULLS LAST, region\"). --compute picks the \
session's size (default: the smallest).

One run a warehouse: --cron sets when it runs, as a 5-field cron schedule \
(minute hour day month weekday) on the cluster's clock. Every set rewrites \
that schedule, and without --cron it goes back to \"0 1 * * *\" (01:00 daily). \
A run starts at most 5 compactions; the rest wait for the next run.

Site admins only.

Examples:
  gz table maintenance set sales.orders --expire-snapshots --compaction
  gz table maintenance set Lineage.sales.orders --compaction --strategy sort --sort-order \"order_date DESC\" --compute small
  gz table maintenance set sales.orders --expire-snapshots --cron \"30 2 * * *\"";

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("tasks").required(true).multiple(true).args(["expire_snapshots", "compaction"])))]
pub struct MaintenanceSetArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(long, help = "Expire old snapshots by the table's retention settings")]
    pub expire_snapshots: bool,
    #[arg(long, help = "Compact the table's files")]
    pub compaction: bool,
    #[arg(
        long,
        value_enum,
        requires = "compaction",
        help = "How compaction rewrites files (default: binpack)"
    )]
    pub strategy: Option<Strategy>,
    #[arg(
        long,
        value_name = "SORT",
        requires = "compaction",
        help = "Engine sort text for --strategy sort, e.g. \"order_date DESC, region\""
    )]
    pub sort_order: Option<String>,
    #[arg(
        long,
        value_name = "NAME|ID",
        requires = "compaction",
        help = "Compute size for compaction (default: the smallest)"
    )]
    pub compute: Option<String>,
    #[arg(
        long,
        value_name = "CRON",
        help = "When the warehouse's run happens: minute hour day month weekday (default: \"0 1 * * *\")"
    )]
    pub cron: Option<String>,
}

#[derive(Args, Debug)]
pub struct MaintenanceRemoveArgs {
    #[command(flatten)]
    pub target: TableTarget,
    #[arg(long, short = 'y', help = "Remove without asking")]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct MaintenanceRunArgs {
    #[arg(long, help = WAREHOUSE_HELP)]
    pub warehouse: Option<String>,
    #[arg(long, short = 'y', help = "Run without asking")]
    pub yes: bool,
}
