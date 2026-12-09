//! `gz jobs try`, `gz jobs publish` and `gz jobs discard`: run a changed job
//! against branches of the real tables it writes, look at what it changed,
//! then move the tables' main branch to its output or throw it away.
//!
//! Endpoints (each checked against its provider route; the web app calls
//! none of the new ones yet):
//! - `GET /etl/job/options` (etl-provider app.py `etlJobOptionsHandler`):
//!   whether runs take `writeBranch`. An older provider has no such route.
//! - `PUT /lakehouse/tables/{wh}/{db}/{t}/write-branches/{name}` and
//!   `POST …/write-branches/{name}/publish` (iceberg-provider
//!   app_routes/table_versions.py `create_table_write_branch`,
//!   `publish_table_write_branch`).
//! - `DELETE …/branches/{name}` (table_versions.py `delete_table_branch`; the
//!   web app's removeTableRef, lakehouseTableUtils.js:45).
//! - `GET …/versions` through [`History`] (table_versions.py
//!   `list_table_versions`; the web app's getTableVersions,
//!   lakehouseTableUtils.js:26).
//! - `GET /etl/lineage/jobs/{id}` (etl-provider app.py:2121; the web app's
//!   lineageApi.js:133) and `GET /connection/{id}` (the web app's
//!   fetchGetConnectionById, connectionUtils.js:236) find the tables.
//! - `POST /etl/job` submits the run with the web app's body (etlUtlis.js
//!   `submitAJob`) plus `writeBranch`, `writeBranchTables` and `code`.

mod args;
mod refusal;
mod stored_names;
mod tables;

pub use args::{BranchJobArgs, DiscardArgs, PublishArgs, TryArgs};
pub(crate) use tables::check_write_branch;

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::cmd::code_report::ReportedExit;
use crate::cmd::job_fix::resolve_job;
use crate::cmd::jobs::{self, JobRef};
use crate::cmd::lakehouse_table::{route_missing, LakehouseTable};
use crate::cmd::quality::rules::branch::{self as branch_rules, FolderRules, TryChecks};
use crate::cmd::quality::rules::{self, run as rules_run};
use crate::cmd::run_wait::{self, SUCCESS};
use crate::cmd::table_history::report::{self, Subject};
use crate::cmd::{confirm, devloop, quality, seg, Runtime};
use crate::notify;
use crate::output::{self, OutputFormat};
use crate::table_history::diff::Comparison;
use crate::table_history::{History, TableName};

const ETL: &str = "etl";
const LAKEHOUSE: &str = "lakehouse";
const CONNECTIONS: &str = "connections";
const WRITE_BRANCH_OPTION: &str = "writeBranch";
const NOT_DEPLOYED: &str = "it needs the lakehouse and ETL provider updates deployed";

/// The job and the lakehouse tables it writes.
struct Target {
    project: i64,
    project_name: String,
    job: JobRef,
    tables: Vec<LakehouseTable>,
    /// The `--table` flags, repeated in the commands gz suggests.
    extra: Vec<String>,
}

/// How a `gz jobs try` run ended, as far as what to do next goes.
enum TryOutcome<'a> {
    /// The run did not succeed; its logs say why.
    Failed {
        execution: &'a str,
    },
    /// The run passed, but the quality.toml checks on its branch did not.
    ChecksFailed {
        tables: Vec<String>,
    },
    /// The run passed, but a quality gate will refuse the publish.
    Gated {
        blocked: &'a [quality::Blocked],
    },
    Publishable,
}

impl Target {
    /// `1324 --project 1138 --branch try-x --table wh.db.t`.
    fn command_args(&self, branch: &str) -> String {
        let mut text = format!(
            "{} --project {} --branch {branch}",
            self.job.id, self.project
        );
        for table in &self.extra {
            text.push_str(&format!(" --table {table}"));
        }
        text
    }

    fn discard_command(&self, branch: &str) -> String {
        format!("gz jobs discard {}", self.command_args(branch))
    }

    /// The same try again, on the same branch name once it is discarded.
    fn try_command(&self, branch: &str, args: &TryArgs) -> String {
        let mut text = format!("gz jobs try {}", self.command_args(branch));
        if args.dir != Path::new(".") {
            text.push_str(&format!(" --dir {}", args.dir.display()));
        }
        let choice = &args.choice;
        text.push_str(&format!(
            " --compute {} --rte {}",
            choice.compute, choice.rte
        ));
        if let Some(workers) = choice.workers {
            text.push_str(&format!(" --workers {workers}"));
        }
        if let Some(gpu) = choice.gpu {
            text.push_str(&format!(" --gpu {gpu}"));
        }
        text
    }

    /// The commands that fit how the run ended: never publish after a failed
    /// run or one the quality gate will refuse.
    fn next_steps(&self, branch: &str, outcome: &TryOutcome, retry: String) -> Vec<String> {
        match outcome {
            TryOutcome::Failed { execution } => vec![
                format!("gz jobs logs --job {execution}"),
                self.discard_command(branch),
                retry,
            ],
            TryOutcome::Gated { blocked } => quality_show_commands(blocked)
                .into_iter()
                .chain([self.discard_command(branch), retry])
                .collect(),
            TryOutcome::ChecksFailed { tables } => tables
                .iter()
                .map(|table| format!("gz quality show {table}"))
                .chain([self.discard_command(branch), retry])
                .collect(),
            TryOutcome::Publishable => vec![
                format!("gz jobs publish {}", self.command_args(branch)),
                self.discard_command(branch),
            ],
        }
    }
}

fn quality_show_commands(blocked: &[quality::Blocked]) -> Vec<String> {
    blocked
        .iter()
        .map(|b| format!("gz quality show {}", b.table))
        .collect()
}

fn gate_reasons(blocked: &[quality::Blocked]) -> String {
    let reasons: Vec<&str> = blocked.iter().map(|b| b.reason.as_str()).collect();
    reasons.join("\n  ")
}

/// The quality gates the branch faces after a passed run. A gate gz can't
/// read is warned about rather than failing a run that already finished.
async fn gates_after_run(
    rt: &Runtime,
    tables: &[LakehouseTable],
    branch: &str,
) -> Vec<quality::Blocked> {
    let tables: Vec<&LakehouseTable> = tables.iter().collect();
    match quality::publish_blockers(rt, &tables, branch).await {
        Ok(blocked) => blocked,
        Err(err) => {
            output::warn(&format!(
                "{err:#}; check `gz quality show WAREHOUSE.DATABASE.TABLE` before publishing"
            ));
            Vec::new()
        }
    }
}

/// Tables in first-seen order, each once whatever its case.
fn unique(tables: impl IntoIterator<Item = LakehouseTable>) -> Vec<LakehouseTable> {
    let mut seen = BTreeSet::new();
    tables
        .into_iter()
        .filter(|table| seen.insert(table.key()))
        .collect()
}

/// The warehouse a lakehouse connection points at (its `config.warehouseName`).
async fn connection_warehouse(rt: &Runtime, connection: &str) -> Result<String> {
    let reply = rt
        .http
        .request_json(
            CONNECTIONS,
            Method::GET,
            &format!("/connection/{}", seg(connection)),
            &[],
            None,
        )
        .await
        .with_context(|| format!("cannot read connection {connection}"))?;
    let row = if reply.is_array() { &reply[0] } else { &reply };
    row["config"]["warehouseName"]
        .as_str()
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .with_context(|| {
            format!("connection {connection} names no warehouse; pass the table with --table")
        })
}

async fn target(rt: &Runtime, args: &BranchJobArgs, dir: &Path) -> Result<Target> {
    let named = args
        .tables
        .iter()
        .map(|text| LakehouseTable::parse(text))
        .collect::<Result<Vec<_>>>()?;
    let project = args.project.or_else(|| devloop::synced_project(dir));
    let (project, job) = resolve_job(rt, &args.job, project).await?;
    let project_name = jobs::project_name(rt, project).await?;
    let lineage = rt
        .http
        .request_json(
            ETL,
            Method::GET,
            &format!("/etl/lineage/jobs/{}", job.id),
            &[],
            None,
        )
        .await
        .with_context(|| format!("cannot read the lineage of job {}", job.name))?;
    let mut warehouses: BTreeMap<String, String> = BTreeMap::new();
    let mut found = Vec::new();
    for written in tables::written_tables(&lineage) {
        let warehouse = match warehouses.get(&written.connection) {
            Some(warehouse) => warehouse.clone(),
            None => {
                let warehouse = connection_warehouse(rt, &written.connection).await?;
                warehouses.insert(written.connection.clone(), warehouse.clone());
                warehouse
            }
        };
        found.push(LakehouseTable {
            warehouse,
            name: TableName {
                database: written.database,
                table: written.table,
            },
        });
    }
    Ok(Target {
        project,
        project_name,
        job,
        tables: unique(
            stored_names::in_stored_case(rt, named.into_iter().chain(found).collect()).await?,
        ),
        extra: args.tables.clone(),
    })
}

/// Refuse early, before anything is made, when the ETL provider can't run a
/// job on a branch.
async fn require_branch_runs(rt: &Runtime) -> Result<()> {
    let options = match rt
        .http
        .request_json(ETL, Method::GET, "/etl/job/options", &[], None)
        .await
    {
        Ok(options) => options,
        Err(err) if route_missing(&err) => {
            bail!("the ETL provider doesn't support writeBranch yet: {NOT_DEPLOYED}")
        }
        Err(err) => return Err(err),
    };
    if options.get(WRITE_BRANCH_OPTION).is_none() {
        bail!("the ETL provider doesn't support writeBranch yet: {NOT_DEPLOYED}");
    }
    Ok(())
}

/// Starts write branch `branch` of `table`; returns the provider's
/// `response` (`{name, snapshotId, writable}`).
pub(crate) async fn make_write_branch(
    rt: &Runtime,
    table: &LakehouseTable,
    branch: &str,
) -> Result<Value> {
    let path = table.path(&format!("write-branches/{}", seg(branch)));
    match rt
        .http
        .request_json(LAKEHOUSE, Method::PUT, &path, &[], None)
        .await
    {
        Ok(reply) => Ok(reply["response"].clone()),
        Err(err) if route_missing(&err) => {
            bail!("the lakehouse provider doesn't support write branches yet: {NOT_DEPLOYED}")
        }
        Err(err) => Err(err).with_context(|| format!("cannot make branch {branch} of {table}")),
    }
}

/// Removes branch `branch` of `table`; returns the provider's `response`
/// (`{name, deleted}`).
pub(crate) async fn drop_branch(
    rt: &Runtime,
    table: &LakehouseTable,
    branch: &str,
) -> Result<Value> {
    let path = table.path(&format!("branches/{}", seg(branch)));
    rt.http
        .request_json(LAKEHOUSE, Method::DELETE, &path, &[], None)
        .await
        .map(|reply| reply["response"].clone())
        .with_context(|| format!("cannot drop branch {branch} of {table}"))
}

/// Fast-forwards main of `table` to write branch `branch` and removes the
/// branch; returns the provider's `response` (`{name, published,
/// previousSnapshotId, currentSnapshotId, snapshots}`). The error is the
/// provider's reason, with where to look next.
pub(crate) async fn publish_write_branch(
    rt: &Runtime,
    table: &LakehouseTable,
    branch: &str,
) -> Result<Value> {
    let path = table.path(&format!("write-branches/{}/publish", seg(branch)));
    match rt
        .http
        .request_json(LAKEHOUSE, Method::POST, &path, &[], None)
        .await
    {
        Ok(reply) => Ok(reply["response"].clone()),
        Err(err) if route_missing(&err) => {
            bail!("the lakehouse provider doesn't support publishing yet: {NOT_DEPLOYED}")
        }
        Err(err) => bail!(
            "{}",
            with_quality_hint(table, crate::http::readable_error(&format!("{err:#}")))
        ),
    }
}

/// What publishing did to one table, in a line.
pub(crate) fn published_line(table: &LakehouseTable, reply: &Value) -> String {
    if reply["published"] != json!(true) {
        return format!("{table}: the branch had nothing new; main is unchanged");
    }
    format!(
        "{table}: main moved from {} to {} ({} commit(s))",
        reply["previousSnapshotId"].as_str().unwrap_or("?"),
        reply["currentSnapshotId"].as_str().unwrap_or("?"),
        reply["snapshots"].as_array().map_or(0, Vec::len)
    )
}

/// Undo the branches made so far when the try can't go on.
async fn drop_made(rt: &Runtime, made: &[LakehouseTable], branch: &str) {
    for table in made {
        if let Err(err) = drop_branch(rt, table, branch).await {
            output::warn(&format!(
                "{err:#}; drop it with `gz table versions` and the web app"
            ));
        }
    }
}

/// What the run did to one table, read from its history.
struct TableChange {
    text: String,
    json: Value,
}

fn branch_change(table: &LakehouseTable, history: &History, branch: &str) -> Result<TableChange> {
    let head = history
        .branches
        .iter()
        .find(|named| named.name == branch)
        .with_context(|| format!("{table} has no branch {branch} any more"))?;
    if history.current.as_deref() == Some(head.snapshot.as_str()) {
        return Ok(TableChange {
            text: format!("{table}\n  unchanged: the run wrote nothing to it\n"),
            json: json!({"table": table.to_string(), "changed": false}),
        });
    }
    let comparison = Comparison::between(history, "main", branch)?;
    let subject = Subject {
        table: &table.name,
        warehouse: &table.warehouse,
        history,
    };
    let mut diff = report::diff_json(&subject, &comparison, None);
    diff["changed"] = json!(true);
    Ok(TableChange {
        text: report::diff_summary(&subject, &comparison),
        json: diff,
    })
}

/// Why main can't be fast-forwarded to the branch, if it can't.
fn publish_blocker(table: &LakehouseTable, history: &History, branch: &str) -> Option<String> {
    let head = history.branches.iter().find(|named| named.name == branch)?;
    let main = history.current.as_deref()?;
    let head = history.snapshot(&head.snapshot)?;
    let on_line = history.line(head).iter().any(|s| s.id == main);
    (!on_line).then(|| format!("{table}: main has moved on (now {main}) since the branch was made"))
}

/// The tables that have the branch, with their histories.
async fn tables_on_branch(
    rt: &Runtime,
    target: &Target,
    branch: &str,
) -> Result<Vec<(LakehouseTable, History)>> {
    let mut found = Vec::new();
    for table in &target.tables {
        let history = History::load(&rt.http, &table.warehouse, &table.name).await?;
        if history.branches.iter().any(|named| named.name == branch) {
            found.push((table.clone(), history));
        }
    }
    if found.is_empty() {
        bail!(
            "no table job {} writes has a branch named {branch}; `gz table versions <database.table>` lists a table's branches, and --table adds a table its lineage doesn't show",
            target.job.name
        );
    }
    Ok(found)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

pub async fn try_job(rt: &Runtime, args: &TryArgs) -> Result<()> {
    let mut ending = None;
    let result = run_try(rt, args, &mut ending).await;
    let message = match (&result, ending) {
        (_, Some(ending)) => ending,
        (Ok(()), None) => format!("Try of job {} finished", args.target.job),
        (Err(err), None) => format!("Try of job {} could not finish: {err:#}", args.target.job),
    };
    let notice = notify::Notice {
        title: "gz jobs try",
        message,
    };
    notify::send_if(notify::wanted(rt, args.notify.choice()), notice).await;
    result
}

/// The try; `ending` is set to how it ended once the run is over.
async fn run_try(rt: &Runtime, args: &TryArgs, ending: &mut Option<String>) -> Result<()> {
    let target = target(rt, &args.target, &args.dir).await?;
    let branch = args
        .branch
        .clone()
        .unwrap_or_else(|| tables::default_branch(&target.job.name, now_secs()));
    tables::check_branch(&branch)?;
    if target.tables.is_empty() {
        bail!(
            "the lineage of job {} shows no lakehouse table it writes; pass each one with --table warehouse.database.table",
            target.job.name
        );
    }
    let local = devloop::synced_job_code(&args.dir, target.project, &target.job.name)?;
    let written: Vec<&LakehouseTable> = target.tables.iter().collect();
    let folder_rules = FolderRules::for_tables(&args.dir, &written)?;
    if let Some(folder) = &folder_rules {
        let unused = folder.unused(&written);
        if !unused.is_empty() && !rt.quiet {
            output::info(&format!(
                "{} has rules for tables job {} doesn't write, left unchecked: {}",
                folder.file.path.display(),
                target.job.name,
                unused.join(", ")
            ));
        }
    }
    require_branch_runs(rt).await?;
    let saved = devloop::saved_job(rt, target.project, target.job.id).await?;
    let mut spec = jobs::run_spec(
        &target.project_name,
        target.project,
        target.job.id,
        &target.job.name,
        &saved,
        &args.choice,
    );
    spec["writeBranch"] = json!(branch);
    spec["writeBranchTables"] = target
        .tables
        .iter()
        .map(|t| {
            json!({
                "warehouseName": t.warehouse,
                "databaseName": t.name.database,
                "tableName": t.name.table,
            })
        })
        .collect();
    let code_from = match &local {
        Some((file, code)) => {
            spec["code"] = json!(code);
            file.clone()
        }
        None => "the saved code".to_string(),
    };
    let tables_text: Vec<String> = target.tables.iter().map(|t| t.to_string()).collect();
    if !rt.quiet {
        output::info(&format!(
            "Trying job {} ({code_from}) on branch {branch} of {}",
            target.job.name,
            tables_text.join(", ")
        ));
    }

    let mut made = Vec::new();
    for table in &target.tables {
        if let Err(err) = make_write_branch(rt, table, &branch).await {
            drop_made(rt, &made, &branch).await;
            return Err(err);
        }
        made.push(table.clone());
    }
    let started = match rt
        .http
        .request_json(ETL, Method::POST, "/etl/job", &[], Some(spec))
        .await
    {
        Ok(started) => started,
        Err(err) => {
            drop_made(rt, &made, &branch).await;
            let removed = format!("the run was not started, and gz removed branch {branch} again");
            if let Some(explained) = refusal::explain(&format!("{err:#}")) {
                bail!("{explained}\n{removed}");
            }
            return Err(err.context(removed));
        }
    };
    let execution = started["jobIdentifier"]
        .as_str()
        .context("the ETL provider started a run but sent no run id")?
        .to_string();
    if started.get(WRITE_BRANCH_OPTION).is_none() {
        output::warn("the ETL provider didn't confirm the branch; check main before publishing");
    }
    let status = if rt.format == OutputFormat::Table {
        output::info(&format!("run {execution} started; following its logs"));
        run_wait::follow(rt, &execution).await?
    } else {
        run_wait::wait_until_final(rt, &execution).await?
    };

    let mut changes = Vec::new();
    for table in &target.tables {
        let history = History::load(&rt.http, &table.warehouse, &table.name).await?;
        changes.push(branch_change(table, &history, &branch)?);
    }
    let checks = match &folder_rules {
        Some(folder) if status == SUCCESS && !folder.rules.is_empty() => Some(
            branch_rules::check_try(
                rt,
                folder,
                &branch,
                target.project,
                args.choice.compute,
                &args.choice.rte,
            )
            .await,
        ),
        _ => None,
    };
    let checks_passed = checks.as_ref().is_none_or(TryChecks::passed);
    let blocked = if status == SUCCESS {
        gates_after_run(rt, &target.tables, &branch).await
    } else {
        Vec::new()
    };
    let outcome = if status != SUCCESS {
        TryOutcome::Failed {
            execution: &execution,
        }
    } else if !checks_passed {
        TryOutcome::ChecksFailed {
            tables: folder_rules
                .iter()
                .flat_map(|folder| folder.rules.iter().map(|r| r.table.to_string()))
                .collect(),
        }
    } else if !blocked.is_empty() {
        TryOutcome::Gated { blocked: &blocked }
    } else {
        TryOutcome::Publishable
    };
    let next = target.next_steps(&branch, &outcome, target.try_command(&branch, args));
    if rt.format != OutputFormat::Table {
        rt.show(json!({
            "job": {"id": target.job.id, "name": target.job.name, "project": target.project},
            "branch": branch,
            "code": code_from,
            "run": {"jobIdentifier": execution, "status": status},
            "tables": changes.iter().map(|c| c.json.clone()).collect::<Vec<_>>(),
            "qualityChecks": checks.as_ref().map(checks_json),
            "qualityBlocks": blocked.iter().map(|b| b.reason.clone()).collect::<Vec<_>>(),
            "next": next,
        }))
        .await?;
    } else {
        println!();
        for change in &changes {
            println!("{}", change.text);
        }
        if let Some(checks) = &checks {
            show_checks(rt, checks)?;
        }
        if !blocked.is_empty() {
            println!(
                "Publishing will be refused: the quality gate needs a passing verdict on the branch's head.\n  {}\n",
                gate_reasons(&blocked)
            );
        }
        println!("Next:");
        for step in &next {
            println!("  {step}");
        }
    }
    *ending = Some(try_ending(&target.job.name, &branch, &status, &outcome));
    if status != SUCCESS {
        bail!(
            "run {execution} ended with status {}; main is unchanged and branch {branch} is kept to look at",
            if status.is_empty() { "unknown" } else { &status },
        );
    }
    if !checks_passed {
        output::warn(&format!(
            "the quality.toml checks failed; main is unchanged and branch {branch} is kept to look at"
        ));
        return Err(ReportedExit(rules_run::CHECKS_FAILED_EXIT).into());
    }
    Ok(())
}

/// How a try ended, for its notification.
fn try_ending(job: &str, branch: &str, status: &str, outcome: &TryOutcome) -> String {
    let what = format!("Try of job {job} on branch {branch}");
    match outcome {
        TryOutcome::Failed { .. } if status == "Aborted" => format!("{what}: the run was aborted"),
        TryOutcome::Failed { .. } => format!("{what}: the run failed"),
        TryOutcome::ChecksFailed { .. } => {
            format!("{what}: the run succeeded but the quality checks failed")
        }
        TryOutcome::Gated { .. } => {
            format!("{what}: the run succeeded; the quality gate will refuse publishing")
        }
        TryOutcome::Publishable => format!("{what}: succeeded, ready to publish"),
    }
}

/// The quality.toml checks of a try, after what the run changed.
fn show_checks(rt: &Runtime, checks: &TryChecks) -> Result<()> {
    println!("Quality checks (quality.toml):");
    match checks {
        TryChecks::Ran(run) => rules::show_outcomes(rt, run)?,
        TryChecks::Failed(why) => output::warn(&format!("the checks could not run: {why}")),
    }
    println!();
    Ok(())
}

fn checks_json(checks: &TryChecks) -> Value {
    match checks {
        TryChecks::Ran(run) => rules::outcomes_json(run),
        TryChecks::Failed(why) => json!({"passed": false, "error": why}),
    }
}

pub async fn publish(rt: &Runtime, args: &PublishArgs) -> Result<()> {
    tables::check_branch(&args.branch)?;
    let target = target(rt, &args.target, Path::new(".")).await?;
    let found = tables_on_branch(rt, &target, &args.branch).await?;
    let blocked: Vec<String> = found
        .iter()
        .filter_map(|(table, history)| publish_blocker(table, history, &args.branch))
        .collect();
    if !blocked.is_empty() {
        bail!(
            "nothing was published: {}. Publishing would drop those commits; discard the branch (`gz jobs discard {}`) and try the job again",
            blocked.join("; "),
            target.command_args(&args.branch)
        );
    }
    let tables: Vec<&LakehouseTable> = found.iter().map(|(table, _)| table).collect();
    refuse_unchecked_rules(rt, &target, &tables, args).await?;
    let refused = quality::publish_blockers(rt, &tables, &args.branch).await?;
    if !refused.is_empty() {
        bail!(
            "nothing was published: the quality gate refuses {} table(s):\n  {}\n`{}` shows the verdict. To start over, discard the branch (`{}`) and try the job again",
            refused.len(),
            gate_reasons(&refused),
            quality_show_commands(&refused).join("`, `"),
            target.discard_command(&args.branch)
        );
    }
    let names: Vec<String> = found.iter().map(|(t, _)| t.to_string()).collect();
    confirm(
        args.yes,
        &format!(
            "Publish branch {} to main of {}?",
            args.branch,
            names.join(", ")
        ),
    )?;
    let mut published = Vec::new();
    for (table, _) in &found {
        let reply = match publish_write_branch(rt, table, &args.branch).await {
            Ok(reply) => reply,
            Err(cause) => {
                let done: Vec<String> = published
                    .iter()
                    .map(|(t, _): &(LakehouseTable, Value)| t.to_string())
                    .collect();
                bail!(
                    "{table} was not published: {cause}. Published already: {}",
                    if done.is_empty() {
                        "none".to_string()
                    } else {
                        done.join(", ")
                    }
                );
            }
        };
        published.push((table.clone(), reply));
    }
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({
                "branch": args.branch,
                "tables": published.iter().map(|(t, r)| {
                    let mut row = r.clone();
                    row["table"] = json!(t.to_string());
                    row
                }).collect::<Vec<_>>(),
            }))
            .await;
    }
    for (table, reply) in &published {
        output::success(&published_line(table, reply));
    }
    Ok(())
}

/// Refuses a publish when a table the folder's quality.toml declares has
/// no passing verdict from those rules for the branch's current head.
async fn refuse_unchecked_rules(
    rt: &Runtime,
    target: &Target,
    tables: &[&LakehouseTable],
    args: &PublishArgs,
) -> Result<()> {
    let Some(folder) = FolderRules::for_tables(&args.dir, tables)? else {
        return Ok(());
    };
    let problems = branch_rules::publish_problems(rt, &folder, &args.branch).await?;
    if problems.is_empty() {
        return Ok(());
    }
    bail!(
        "nothing was published: the quality.toml checks of the latest try failed or are missing:\n  {}\nRun them on the branch again: {}\nOr discard the branch (`{}`) and try the job again",
        problems.join("\n  "),
        branch_rules::recheck_command(&folder, target.project, &args.branch).join("; "),
        target.discard_command(&args.branch)
    );
}

/// The provider's own quality refusal (HTTP 409) can arrive when a verdict
/// changed after gz looked; point at the verdict it is about.
fn with_quality_hint(table: &LakehouseTable, cause: String) -> String {
    let is_quality_refusal = cause.starts_with("HTTP 409") && cause.contains("quality");
    if is_quality_refusal {
        format!("{cause} (`gz quality show {table}` shows the verdict)")
    } else {
        cause
    }
}

pub async fn discard(rt: &Runtime, args: &DiscardArgs) -> Result<()> {
    tables::check_branch(&args.branch)?;
    let target = target(rt, &args.target, Path::new(".")).await?;
    let found = tables_on_branch(rt, &target, &args.branch).await?;
    let mut dropped = Vec::new();
    for (table, _) in &found {
        drop_branch(rt, table, &args.branch).await?;
        dropped.push(table.to_string());
    }
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"branch": args.branch, "dropped": dropped}))
            .await;
    }
    for table in &dropped {
        output::success(&format!("{table}: branch {} dropped", args.branch));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_history::test_support::snapshot;

    fn history(main: u64, branch_head: u64) -> History {
        History::parse(&json!({
            "currentSnapshotId": main.to_string(),
            "snapshots": [
                snapshot(13, Some(11), "2026-11-11T09:03:00+00:00", json!({"added-records": "5", "total-records": "15"})),
                snapshot(12, Some(11), "2026-11-11T09:02:00+00:00", json!({"added-records": "1", "total-records": "11"})),
                snapshot(11, None, "2026-11-11T09:01:00+00:00", json!({"added-records": "10", "total-records": "10"})),
            ],
            "branches": [
                {"name": "main", "snapshotId": main.to_string()},
                {"name": "try-1", "snapshotId": branch_head.to_string()},
            ],
            "tags": [],
        }))
        .unwrap()
    }

    fn orders() -> LakehouseTable {
        LakehouseTable::parse("Lineage.sales.orders").unwrap()
    }

    #[test]
    fn a_branch_built_on_main_can_be_published() {
        assert_eq!(publish_blocker(&orders(), &history(11, 13), "try-1"), None);
    }

    #[test]
    fn a_main_with_its_own_commits_blocks_publishing() {
        assert_eq!(
            publish_blocker(&orders(), &history(12, 13), "try-1").as_deref(),
            Some("Lineage.sales.orders: main has moved on (now 12) since the branch was made")
        );
    }

    #[test]
    fn an_untouched_branch_reports_no_change() {
        let change = branch_change(&orders(), &history(11, 11), "try-1").unwrap();
        assert_eq!(change.json["changed"], json!(false));
        assert!(change.text.contains("unchanged"), "{}", change.text);
    }

    #[test]
    fn a_written_branch_reports_the_diff_from_main() {
        let change = branch_change(&orders(), &history(11, 13), "try-1").unwrap();
        assert_eq!(change.json["changed"], json!(true));
        assert_eq!(change.json["from"]["snapshotId"], json!("11"));
        assert_eq!(change.json["to"]["snapshotId"], json!("13"));
        assert!(
            change.text.starts_with("sales.orders · Lineage"),
            "{}",
            change.text
        );
    }

    #[test]
    fn tables_are_kept_once_whatever_their_case() {
        let tables = unique([
            LakehouseTable::parse("Lineage.sales.orders").unwrap(),
            LakehouseTable::parse("lineage.SALES.orders").unwrap(),
            LakehouseTable::parse("lineage.sales.returns").unwrap(),
        ]);
        let names: Vec<String> = tables.iter().map(|t| t.to_string()).collect();
        assert_eq!(names, ["Lineage.sales.orders", "lineage.sales.returns"]);
    }
}
