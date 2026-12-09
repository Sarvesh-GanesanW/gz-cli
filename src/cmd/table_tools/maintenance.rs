//! `gz table maintenance`: a warehouse's scheduled snapshot expiry and
//! compaction, table by table.
//!
//! Endpoints (groundzero-iceberg-provider-api app_routes/table_maintenance.py,
//! site admins only; utils/table_maintenance_store.py `_schedule`;
//! iceberg/tablemaintenance.py; the web app's getMaintenanceSchedules,
//! setTableMaintenance and removeTableMaintenance in lakehouseTableUtils.js
//! and runWarehouseMaintenance in Table/tableActionsApi.js):
//! - `GET /lakehouse/maintenance/{wh}/schedules` → `{schedules:
//!   [{databaseName, tableName, expireSnapshots, compaction, strategy,
//!   sortOrder, computeId, lastExpireAt, lastExpireStatus, lastCompactionAt,
//!   lastCompactionStatus, lastError, updatedBy, updatedAt}]}`
//! - `PUT /lakehouse/maintenance/{wh}/tables/{db}/{t}` `{expireSnapshots,
//!   compaction, strategy, sortOrder?, computeId?, cronExpression?}` →
//!   `{schedule, cronJob: {cronJobName, namespace, schedule, action}}`.
//!   At least one task on; strategy one of `STRATEGIES` (binpack by
//!   default), sort needs sortOrder; cronExpression is the warehouse's one
//!   CronJob, 5 fields, "0 1 * * *" when left out.
//! - `DELETE …/tables/{db}/{t}` → `{deleted, cronJobDeleted}`
//! - `POST /lakehouse/maintenance/{wh}/run` → `{warehouseName, results:
//!   [{tableName, task, status, snapshotsExpired?, sessionId?, error?}]}`;
//!   expiry keeps the table's retention (7 days, last 5 without one)

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use super::args::{
    MaintenanceRemoveArgs, MaintenanceRunArgs, MaintenanceSetArgs, Strategy, WarehouseTarget,
};
use super::{locate_table, refused, warehouse_name};
use crate::cmd::lakehouse_table::LakehouseTable;
use crate::cmd::{confirm, seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::sql::session::{pick_compute, Lakehouse};

const SVC: &str = "lakehouse";
const ADMINS_ONLY: &str = "Only site admins manage scheduled maintenance";
/// The provider's `tablemaintenance.DEFAULT_SCHEDULE`.
pub(crate) const DEFAULT_CRON: &str = "0 1 * * *";
pub(crate) const SCHEDULE_COLUMNS: [&str; 11] = [
    "databaseName",
    "tableName",
    "expireSnapshots",
    "compaction",
    "strategy",
    "sortOrder",
    "computeId",
    "lastExpireStatus",
    "lastExpireAt",
    "lastCompactionStatus",
    "lastCompactionAt",
];
const RESULT_COLUMNS: [&str; 6] = [
    "tableName",
    "task",
    "status",
    "snapshotsExpired",
    "sessionId",
    "error",
];

pub(crate) fn warehouse_path(warehouse: &str) -> String {
    format!("/lakehouse/maintenance/{}", seg(warehouse))
}

pub(crate) fn table_path(table: &LakehouseTable) -> String {
    format!(
        "{}/tables/{}/{}",
        warehouse_path(&table.warehouse),
        seg(&table.name.database),
        seg(&table.name.table)
    )
}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// One field of a Kubernetes CronJob schedule.
struct CronField {
    what: &'static str,
    min: u32,
    max: u32,
    /// Names for `min`, `min + 1`, … (months, weekdays).
    names: &'static [&'static str],
    /// Whether `?` may stand for "any" (the day fields).
    any_mark: bool,
}

const CRON_FIELDS: [CronField; 5] = [
    CronField {
        what: "minute",
        min: 0,
        max: 59,
        names: &[],
        any_mark: false,
    },
    CronField {
        what: "hour",
        min: 0,
        max: 23,
        names: &[],
        any_mark: false,
    },
    CronField {
        what: "day of month",
        min: 1,
        max: 31,
        names: &[],
        any_mark: true,
    },
    CronField {
        what: "month",
        min: 1,
        max: 12,
        names: &MONTHS,
        any_mark: false,
    },
    CronField {
        what: "weekday",
        min: 0,
        max: 6,
        names: &WEEKDAYS,
        any_mark: true,
    },
];

impl CronField {
    fn value(&self, text: &str) -> Result<u32> {
        let upper = text.to_ascii_uppercase();
        if let Some(index) = self.names.iter().position(|name| *name == upper) {
            return Ok(self.min + index as u32);
        }
        match text.parse::<u32>() {
            Ok(n) if (self.min..=self.max).contains(&n) => Ok(n),
            _ => bail!(
                "'{text}' is out of range for the {} ({}-{})",
                self.what,
                self.min,
                self.max
            ),
        }
    }

    fn check_item(&self, item: &str) -> Result<()> {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => (range, Some(step)),
            None => (item, None),
        };
        if let Some(step) = step {
            if !matches!(step.parse::<u32>(), Ok(n) if n > 0) {
                bail!("the step in '{item}' must be a whole number above 0");
            }
        }
        if range == "*" || (self.any_mark && range == "?") {
            return Ok(());
        }
        match range.split_once('-') {
            Some((from, to)) => {
                if self.value(from)? > self.value(to)? {
                    bail!("the range '{range}' runs backwards");
                }
                Ok(())
            }
            None => self.value(range).map(|_| ()),
        }
    }

    fn check(&self, text: &str) -> Result<()> {
        text.split(',')
            .try_for_each(|item| self.check_item(item))
            .with_context(|| format!("in the {} field '{text}'", self.what))
    }
}

/// A 5-field schedule (minute hour day month weekday) as a Kubernetes
/// CronJob takes it, trimmed; the provider checks only the field count.
pub(crate) fn check_cron(expression: &str) -> Result<String> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    if fields.len() != CRON_FIELDS.len() {
        bail!(
            "--cron needs 5 fields, minute hour day month weekday, like \"{DEFAULT_CRON}\" (got {} in '{expression}')",
            fields.len()
        );
    }
    for (field, text) in CRON_FIELDS.iter().zip(&fields) {
        field.check(text).context("--cron")?;
    }
    Ok(fields.join(" "))
}

/// A table's maintenance settings, as the `PUT` route takes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScheduleSettings {
    pub expire_snapshots: bool,
    pub compaction: bool,
    pub strategy: Strategy,
    pub sort_order: Option<String>,
    pub compute_id: Option<i64>,
    pub cron: Option<String>,
}

impl ScheduleSettings {
    /// Checks what the provider would refuse, before anything is sent.
    pub fn check(&self) -> Result<()> {
        if !self.expire_snapshots && !self.compaction {
            bail!("turn on --expire-snapshots, --compaction or both; to stop maintaining the table, use `gz table maintenance remove`");
        }
        let has_sort = self
            .sort_order
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        match (self.strategy, has_sort) {
            (Strategy::Sort, false) => {
                bail!("--strategy sort needs --sort-order, e.g. --sort-order \"order_date DESC, region\"")
            }
            (Strategy::Binpack, true) => {
                bail!("--sort-order applies only with --strategy sort")
            }
            _ => {}
        }
        if let Some(cron) = &self.cron {
            check_cron(cron)?;
        }
        Ok(())
    }

    /// The body, with the fields the web app sends (sortOrder only with the
    /// sort strategy) plus computeId and cronExpression when given.
    pub fn body(&self) -> Result<Value> {
        self.check()?;
        let mut body = json!({
            "expireSnapshots": self.expire_snapshots,
            "compaction": self.compaction,
            "strategy": self.strategy.as_str(),
        });
        if let (Strategy::Sort, Some(sort)) = (self.strategy, &self.sort_order) {
            body["sortOrder"] = json!(sort.trim());
        }
        if let Some(id) = self.compute_id {
            body["computeId"] = json!(id);
        }
        if let Some(cron) = &self.cron {
            body["cronExpression"] = json!(check_cron(cron)?);
        }
        Ok(body)
    }
}

/// What the schedule does, in words: "expire snapshots and compact (sort by
/// order_date)".
pub(crate) fn tasks_text(schedule: &Value) -> String {
    let mut tasks = Vec::new();
    if schedule["expireSnapshots"] == json!(true) {
        tasks.push("expire snapshots".to_string());
    }
    if schedule["compaction"] == json!(true) {
        tasks.push(
            match (
                schedule["strategy"].as_str(),
                schedule["sortOrder"].as_str(),
            ) {
                (Some("sort"), Some(sort)) => format!("compact (sort by {sort})"),
                _ => "compact (combine small files)".to_string(),
            },
        );
    }
    tasks.join(" and ")
}

async fn compute_id(rt: &Runtime, wanted: Option<&str>) -> Result<Option<i64>> {
    let Some(wanted) = wanted else {
        return Ok(None);
    };
    let computes = Lakehouse::new(rt.http.clone()).computes().await?;
    match pick_compute(&computes, wanted) {
        Some(compute) => Ok(Some(compute.id)),
        None => {
            let names: Vec<&str> = computes.iter().map(|c| c.name.as_str()).collect();
            bail!("no compute size '{wanted}' (have: {})", names.join(", "))
        }
    }
}

pub async fn list(rt: &Runtime, args: &WarehouseTarget) -> Result<()> {
    let warehouse = warehouse_name(rt, args.warehouse.as_deref()).await?;
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::GET,
            &format!("{}/schedules", warehouse_path(&warehouse)),
            &[],
            None,
        )
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("cannot list the scheduled maintenance of {warehouse}"),
                ADMINS_ONLY,
            )
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let schedules = reply["response"]["schedules"].clone();
    if schedules.as_array().is_none_or(Vec::is_empty) {
        output::info(&format!(
            "No table of {warehouse} is under scheduled maintenance; `gz table maintenance set` adds one"
        ));
        return Ok(());
    }
    rt.show_columns(&schedules, &SCHEDULE_COLUMNS)
}

pub async fn set(rt: &Runtime, args: &MaintenanceSetArgs) -> Result<()> {
    let mut settings = ScheduleSettings {
        expire_snapshots: args.expire_snapshots,
        compaction: args.compaction,
        strategy: args.strategy.unwrap_or_default(),
        sort_order: args.sort_order.clone(),
        compute_id: None,
        cron: args.cron.clone(),
    };
    settings.check()?;
    let table = locate_table(rt, &args.target.table, args.target.warehouse.as_deref()).await?;
    settings.compute_id = compute_id(rt, args.compute.as_deref()).await?;
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::PUT,
            &table_path(&table),
            &[],
            Some(settings.body()?),
        )
        .await
        .map_err(|err| refused(err, &format!("{table} was not scheduled"), ADMINS_ONLY))?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let saved = &reply["response"];
    let cron_job = &saved["cronJob"];
    output::success(&format!(
        "{table}: {} on the warehouse's run at \"{}\" (CronJob {}, {})",
        tasks_text(&saved["schedule"]),
        cron_job["schedule"].as_str().unwrap_or(DEFAULT_CRON),
        cron_job["cronJobName"].as_str().unwrap_or("?"),
        cron_job["action"].as_str().unwrap_or("saved"),
    ));
    Ok(())
}

pub async fn remove(rt: &Runtime, args: &MaintenanceRemoveArgs) -> Result<()> {
    let table = locate_table(rt, &args.target.table, args.target.warehouse.as_deref()).await?;
    confirm(
        args.yes,
        &format!("Take {table} out of scheduled maintenance?"),
    )?;
    let reply = rt
        .http
        .request_json(SVC, Method::DELETE, &table_path(&table), &[], None)
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("{table} was not taken out of scheduled maintenance"),
                &format!(
                    "`gz table maintenance list --warehouse {}` shows the schedules",
                    table.warehouse
                ),
            )
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let mut message = format!("{table} is no longer maintained on a schedule");
    if reply["response"]["cronJobDeleted"] == json!(true) {
        message.push_str("; it was the warehouse's last table, so its run was removed too");
    }
    output::success(&message);
    Ok(())
}

pub async fn run(rt: &Runtime, args: &MaintenanceRunArgs) -> Result<()> {
    let warehouse = warehouse_name(rt, args.warehouse.as_deref()).await?;
    confirm(
        args.yes,
        &format!(
            "Run the maintenance of {warehouse} now? It expires snapshots and starts up to 5 compactions, each on a Spark session"
        ),
    )?;
    let reply = rt
        .http
        .request_json(
            SVC,
            Method::POST,
            &format!("{}/run", warehouse_path(&warehouse)),
            &[],
            None,
        )
        .await
        .map_err(|err| {
            refused(
                err,
                &format!("the maintenance of {warehouse} did not run"),
                ADMINS_ONLY,
            )
        })?;
    if rt.format != OutputFormat::Table {
        return rt.show(reply).await;
    }
    let results = reply["response"]["results"].clone();
    if results.as_array().is_none_or(Vec::is_empty) {
        output::info(&format!(
            "Nothing ran: no table of {warehouse} is under scheduled maintenance"
        ));
        return Ok(());
    }
    rt.show_columns(&results, &RESULT_COLUMNS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> ScheduleSettings {
        ScheduleSettings {
            expire_snapshots: true,
            compaction: true,
            strategy: Strategy::Binpack,
            sort_order: None,
            compute_id: None,
            cron: None,
        }
    }

    #[test]
    fn crons_are_five_kubernetes_fields() {
        for good in [
            "0 1 * * *",
            "*/15 2-4 1,15 JAN-MAR mon-fri",
            "30 3 ? * 0",
            "  0   1 * * *  ",
        ] {
            check_cron(good).unwrap();
        }
        assert_eq!(check_cron("  0   1 * * *  ").unwrap(), "0 1 * * *");
        for (bad, says) in [
            ("0 1 * *", "needs 5 fields"),
            ("0 1 * * * 2026", "needs 5 fields"),
            ("@daily", "needs 5 fields"),
            ("60 1 * * *", "for the minute"),
            ("0 24 * * *", "for the hour"),
            ("0 1 0 * *", "for the day of month"),
            ("0 1 * 13 *", "for the month"),
            ("0 1 * * 7", "for the weekday"),
            ("0 1 * * MON-SUN", "runs backwards"),
            ("*/0 1 * * *", "above 0"),
            ("? 1 * * *", "for the minute"),
        ] {
            let err = format!("{:#}", check_cron(bad).unwrap_err());
            assert!(err.contains(says), "{bad}: {err}");
        }
    }

    #[test]
    fn the_body_sends_the_webs_fields_and_the_optional_ones_when_given() {
        assert_eq!(
            settings().body().unwrap(),
            json!({"expireSnapshots": true, "compaction": true, "strategy": "binpack"})
        );
        let sorted = ScheduleSettings {
            strategy: Strategy::Sort,
            sort_order: Some(" order_date DESC ".into()),
            compute_id: Some(1000),
            cron: Some("30 2 * * *".into()),
            ..settings()
        };
        assert_eq!(
            sorted.body().unwrap(),
            json!({"expireSnapshots": true, "compaction": true, "strategy": "sort",
                   "sortOrder": "order_date DESC", "computeId": 1000, "cronExpression": "30 2 * * *"})
        );
    }

    #[test]
    fn settings_the_provider_refuses_are_refused_first() {
        let nothing = ScheduleSettings {
            expire_snapshots: false,
            compaction: false,
            ..settings()
        };
        assert!(format!("{:#}", nothing.check().unwrap_err()).contains("maintenance remove"));
        let unsorted = ScheduleSettings {
            strategy: Strategy::Sort,
            ..settings()
        };
        assert!(format!("{:#}", unsorted.check().unwrap_err()).contains("needs --sort-order"));
        let stray = ScheduleSettings {
            sort_order: Some("a".into()),
            ..settings()
        };
        assert!(format!("{:#}", stray.check().unwrap_err()).contains("only with --strategy sort"));
    }

    #[test]
    fn tasks_read_as_words() {
        assert_eq!(
            tasks_text(
                &json!({"expireSnapshots": true, "compaction": true, "strategy": "sort", "sortOrder": "a"})
            ),
            "expire snapshots and compact (sort by a)"
        );
        assert_eq!(
            tasks_text(
                &json!({"expireSnapshots": false, "compaction": true, "strategy": "binpack"})
            ),
            "compact (combine small files)"
        );
    }

    #[test]
    fn paths_encode_every_part() {
        let table = LakehouseTable::parse("Ware house.sales.or ders").unwrap();
        assert_eq!(
            table_path(&table),
            "/lakehouse/maintenance/Ware%20house/tables/sales/or%20ders"
        );
    }
}
