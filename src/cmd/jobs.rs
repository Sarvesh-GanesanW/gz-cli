use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{ExternalAction, JobsAction, LineageAction, OntologyAction, RunChoiceArgs};
use crate::cmd::run_insights;
use crate::cmd::run_wait::{self, WaitPlan};
use crate::cmd::{seg, Runtime};
use crate::output::OutputFormat;

const SVC: &str = "etl";

pub async fn run(rt: &Runtime, action: &JobsAction) -> Result<()> {
    match action {
        JobsAction::Run {
            project,
            job,
            choice,
            wait,
            spec_only,
        } => {
            let plan = WaitPlan::from_args(wait);
            run_saved_job(rt, *project, *job, choice, plan, *spec_only).await
        }
        JobsAction::Try(args) => crate::cmd::data_branch::try_job(rt, args).await,
        JobsAction::Publish(args) => crate::cmd::data_branch::publish(rt, args).await,
        JobsAction::Discard(args) => crate::cmd::data_branch::discard(rt, args).await,
        JobsAction::Submit { body, wait } => {
            let spec = crate::cmd::merge_body(body.data.as_deref(), None)?
                .context("pass the job spec with --data (inline JSON, @file, or @-)")?;
            start_run(rt, spec, WaitPlan::from_args(wait)).await
        }
        JobsAction::Abort {
            session,
            execution,
            job_id,
        } => {
            let mut body = json!({"action": "Abort", "sessionId": session});
            if let Some(execution) = execution {
                body["jobIdentifier"] = json!(execution);
            }
            if let Some(job_id) = job_id {
                body["jobId"] = json!(job_id);
            }
            rt.send(SVC, Method::POST, "/etl/job", body).await
        }
        JobsAction::Status { job } => {
            let body = json!({"jobIdentifier": job});
            rt.send(SVC, Method::POST, "/etl/jobStatus", body).await
        }
        JobsAction::Logs {
            job,
            cursor,
            follow,
        } => logs(rt, job, cursor.clone(), *follow).await,
        JobsAction::CurrentRun { job_id } => {
            rt.get(SVC, &format!("/etl/jobs/{job_id}/current-run"), &[])
                .await
        }
        JobsAction::EksLogs { body } => {
            rt.call(SVC, Method::POST, "/etl/ekslogs", body, None).await
        }
        JobsAction::Schedule { body } => {
            rt.call(SVC, Method::POST, "/etl/submitScheduledJob", body, None)
                .await
        }
        JobsAction::Read { body } => rt.call(SVC, Method::POST, "/etl/getdata", body, None).await,
        JobsAction::Metrics { body } => {
            rt.call(SVC, Method::GET, "/etl/consumption-metrics", body, None)
                .await
        }
        JobsAction::ExecutionMetrics { execution } => {
            rt.get(
                SVC,
                &format!("/etl/consumption-metrics/{}", seg(execution)),
                &[],
            )
            .await
        }
        JobsAction::ProjectMetrics => {
            rt.get(SVC, "/etl/consumption-metrics/aggregates/projects", &[])
                .await
        }
        JobsAction::Insights {
            job_id,
            from,
            to,
            provider,
            generate,
            wait_secs,
        } => {
            let now = crate::cmd::job_fix::now_ms();
            let period =
                run_insights::Period::resolve(from.as_deref(), to.as_deref(), *provider, now)?;
            let wait = std::time::Duration::from_secs(*wait_secs);
            run_insights::job(rt, *job_id, &period, *generate, wait).await
        }
        JobsAction::RunInsight {
            execution,
            generate,
            wait_secs,
        } => {
            let wait = std::time::Duration::from_secs(*wait_secs);
            run_insights::run(rt, execution, *generate, wait).await
        }
        JobsAction::Collect { execution, body } => {
            let path = format!("/etl/observability/executions/{}/collect", seg(execution));
            rt.call(SVC, Method::POST, &path, body, None).await
        }
        JobsAction::LineageHealth => rt.get(SVC, "/etl/lineage/health", &[]).await,
        JobsAction::LineageJob { job_id } => {
            rt.get(SVC, &format!("/etl/lineage/jobs/{job_id}"), &[])
                .await
        }
        JobsAction::LineageDataset { dataset_id } => {
            rt.get(SVC, &format!("/etl/lineage/datasets/{dataset_id}"), &[])
                .await
        }
        JobsAction::LineageAssets { connection } => {
            let query = [("connectionId".to_string(), connection.to_string())];
            rt.get(SVC, "/etl/lineage/assets", &query).await
        }
        JobsAction::Lineage { action } => lineage(rt, action).await,
        JobsAction::Ontology { action } => ontology(rt, action).await,
        JobsAction::External { action } => external(rt, action).await,
        JobsAction::Fix(args) => crate::cmd::job_fix::run(rt, args).await,
        JobsAction::Compare { first, second } => {
            crate::cmd::jobs_compare::run(rt, first, second).await
        }
        JobsAction::Backfill(args) => crate::cmd::jobs_backfill::run(rt, args).await,
    }
}

/// A job in a DE/ML project, as listed by `/etl/etlJobs/{project}/jobs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRef {
    pub id: i64,
    pub name: String,
}

/// The project's name; `GET /etl/etlProjects/{id}` is unreliable, so it is
/// read from the project list.
pub async fn project_name(rt: &Runtime, project: i64) -> Result<String> {
    let projects = rt
        .http
        .request_json("etlprojects", Method::GET, "/etl/etlProjects", &[], None)
        .await?;
    projects
        .as_array()
        .and_then(|rows| rows.iter().find(|p| p["Id"].as_i64() == Some(project)))
        .and_then(|p| p["Name"].as_str())
        .map(str::to_string)
        .with_context(|| format!("project {project} not found; see `gz projects list`"))
}

/// Every job in a project. The saved-job GET carries no name, so names come
/// from here.
pub async fn project_jobs(rt: &Runtime, project: i64) -> Result<Vec<JobRef>> {
    let path = format!("/etl/etlJobs/{project}/jobs");
    let rows = rt
        .http
        .request_json("etlprojects", Method::GET, &path, &[], None)
        .await?;
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some(JobRef {
                id: row["Id"].as_i64()?,
                name: row["Name"].as_str()?.to_string(),
            })
        })
        .collect())
}

/// Reads the saved job and its project, submits them the way the web app's
/// job editor does, and optionally waits on the run.
async fn run_saved_job(
    rt: &Runtime,
    project: i64,
    job: i64,
    choice: &RunChoiceArgs,
    plan: Option<WaitPlan>,
    spec_only: bool,
) -> Result<()> {
    let job_name = project_jobs(rt, project)
        .await?
        .into_iter()
        .find(|j| j.id == job)
        .map(|j| j.name)
        .with_context(|| {
            format!("job {job} not found in project {project}; see `gz projects jobs {project}`")
        })?;
    let saved = rt
        .http
        .request_json(
            "etlprojects",
            Method::GET,
            &crate::cmd::apps::saved_job_path(&project.to_string(), &job.to_string()),
            &[],
            None,
        )
        .await?;
    let spec = run_spec(
        &project_name(rt, project).await?,
        project,
        job,
        &job_name,
        &saved,
        choice,
    );
    if spec_only {
        println!("{}", serde_json::to_string_pretty(&spec)?);
        return Ok(());
    }
    start_run(rt, spec, plan).await
}

/// Submits a run; with a wait `plan`, waits on it (streaming its logs with
/// `--follow`) and exits with the code of how it ended
/// ([`run_wait::exit`]), so scripts and CI can tell the endings apart.
pub async fn start_run(rt: &Runtime, spec: Value, plan: Option<WaitPlan>) -> Result<()> {
    let job_name = spec["jobName"].as_str().map(str::to_string);
    let started = rt
        .http
        .request_json(SVC, Method::POST, "/etl/job", &[], Some(spec))
        .await?;
    let execution = started["jobIdentifier"].as_str().map(str::to_string);
    let Some(plan) = plan else {
        if let (Some(id), OutputFormat::Table) = (&execution, rt.format) {
            crate::output::success(&format!("run {id} started"));
            crate::output::info(&format!("follow it: gz jobs logs --job {id} --follow"));
            return Ok(());
        }
        return rt.show(started).await;
    };
    let execution =
        execution.context("the run started but returned no job identifier to wait on")?;
    if rt.format == OutputFormat::Table {
        let doing = if plan.follow {
            "streaming logs…"
        } else {
            "waiting for it to end…"
        };
        crate::output::info(&format!("run {execution} started; {doing}"));
    }
    let end = run_wait::wait(rt, &execution, plan).await?;
    run_wait::notify_end(rt, &plan, job_name.as_deref(), &execution, &end).await;
    run_wait::report(rt, &execution, &end)
}

/// The `/etl/job` submit body, built from a saved job like the web app's
/// `submitAJob` (etlUtlis.js): job config + project + runtime choice.
pub fn run_spec(
    project_name: &str,
    project: i64,
    job: i64,
    job_name: &str,
    saved: &Value,
    choice: &RunChoiceArgs,
) -> Value {
    let config = &saved["config"];
    let workers = choice.workers.map(Value::from).unwrap_or_else(|| {
        config["minimumWorkers"]
            .as_u64()
            .map(Value::from)
            .unwrap_or(json!(2))
    });
    let gpu = choice.gpu.map(Value::from).unwrap_or_else(|| {
        config["gpuSize"]
            .as_u64()
            .map(Value::from)
            .unwrap_or(json!(0))
    });
    let mut spec = json!({
        "ConnectionNames": config["connectionNames"].as_array().cloned().unwrap_or_default(),
        "projectName": project_name,
        "projectId": project,
        "jobName": job_name.split_whitespace().collect::<String>(),
        "jobId": job,
        "computeId": choice.compute,
        "rteName": choice.rte,
        "minimumWorkers": workers,
        "gpuSize": gpu,
    });
    let sub_jobs = config["selectedJobs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !sub_jobs.is_empty() {
        spec["subJobIds"] = sub_jobs.iter().map(|j| j["Id"].clone()).collect();
        spec["subJobNames"] = sub_jobs.iter().map(|j| j["Name"].clone()).collect();
    }
    let models = config["modelNames"].as_array().cloned().unwrap_or_default();
    if !models.is_empty() {
        spec["modelName"] = Value::Array(models);
        spec["importModel"] = json!(true);
    }
    // Left out unless asked for, as the web does: the provider then uses
    // the job's saved maximum (run_settings.py `spark_workers`).
    if let Some(maximum) = choice.max_workers {
        spec["maximumWorkers"] = json!(maximum);
    }
    spec
}

/// One page of logs, or (`--follow`) every line until the run is done.
async fn logs(rt: &Runtime, job: &str, cursor: Option<String>, follow: bool) -> Result<()> {
    if follow {
        return run_wait::follow_logs(rt, job, cursor).await;
    }
    let mut body = json!({"jobIdentifier": job});
    if let Some(cursor) = &cursor {
        body["cursor"] = json!(cursor);
    }
    rt.send(SVC, Method::POST, "/etl/logs", body).await
}

/// The web app's lineage explorer (`apiCatalog/lineageApi.js`).
async fn lineage(rt: &Runtime, action: &LineageAction) -> Result<()> {
    const ASSETS: &str = "/etl/lineage/assets";
    match action {
        LineageAction::Asset { id, depth, run } => {
            let mut query = Vec::new();
            push_opt(&mut query, "depth", depth);
            push_opt(&mut query, "runId", run);
            rt.get(SVC, &format!("{ASSETS}/{id}"), &query).await
        }
        LineageAction::Movement { id } => crate::cmd::lineage_history::movement(rt, *id).await,
        LineageAction::Impact { id, depth } => {
            let mut query = Vec::new();
            push_opt(&mut query, "depth", depth);
            let value = rt
                .http
                .request_json(
                    SVC,
                    Method::GET,
                    &format!("{ASSETS}/{id}/impact"),
                    &query,
                    None,
                )
                .await?;
            if rt.format != OutputFormat::Table {
                return rt.show(value).await;
            }
            rt.show_columns(
                &value["assets"],
                &["displayName", "assetType", "depth", "assetId"],
            )
        }
        LineageAction::Versions { id, offset, all } => {
            crate::cmd::lineage_history::versions(rt, *id, *offset, *all).await
        }
        LineageAction::Connections => rt.get(SVC, "/etl/lineage/connections", &[]).await,
        LineageAction::Graph(args) => crate::cmd::lineage_graph::run(rt, args).await,
        LineageAction::Export {
            kind,
            format,
            connection,
            offset,
        } => {
            let mut query = vec![
                ("kind".to_string(), kind.clone()),
                ("format".to_string(), format.as_str().to_string()),
            ];
            push_opt(&mut query, "limit", &rt.limit);
            push_opt(&mut query, "connectionId", connection);
            push_opt(&mut query, "offset", offset);
            let value = rt
                .http
                .request_json(SVC, Method::GET, "/etl/lineage/export", &query, None)
                .await?;
            // CSV and OpenLineage come back as text meant for a file or a pipe.
            match value {
                Value::String(text) => {
                    print!("{text}");
                    Ok(())
                }
                other => rt.show(other).await,
            }
        }
    }
}

fn push_opt<T: ToString>(query: &mut Vec<(String, String)>, key: &str, value: &Option<T>) {
    if let Some(value) = value {
        query.push((key.to_string(), value.to_string()));
    }
}

async fn ontology(rt: &Runtime, action: &OntologyAction) -> Result<()> {
    const MODELS: &str = "/etl/ontology/models";
    match action {
        OntologyAction::List => rt.get(SVC, MODELS, &[]).await,
        OntologyAction::Get { id } => rt.get(SVC, &format!("{MODELS}/{id}"), &[]).await,
        OntologyAction::Delete { id } => {
            rt.send_empty(SVC, Method::DELETE, &format!("{MODELS}/{id}"))
                .await
        }
        OntologyAction::Usage { id } => rt.get(SVC, &format!("{MODELS}/{id}/usage"), &[]).await,
        OntologyAction::Calculate { body } => {
            rt.call(
                SVC,
                Method::POST,
                &format!("{MODELS}/calculate"),
                body,
                None,
            )
            .await
        }
        OntologyAction::Releases { id } => {
            rt.get(SVC, &format!("{MODELS}/{id}/releases"), &[]).await
        }
        OntologyAction::Release { id, body } => {
            rt.call(
                SVC,
                Method::POST,
                &format!("{MODELS}/{id}/releases"),
                body,
                None,
            )
            .await
        }
        OntologyAction::Citations { body } => {
            rt.call(
                SVC,
                Method::POST,
                "/etl/ontology/citation-events",
                body,
                None,
            )
            .await
        }
        OntologyAction::Resolve { body } => {
            rt.call(
                SVC,
                Method::POST,
                "/etl/ontology/context:resolve",
                body,
                None,
            )
            .await
        }
        OntologyAction::Define { id, body } => {
            rt.call(
                SVC,
                Method::POST,
                &format!("{MODELS}/{id}/definitions"),
                body,
                None,
            )
            .await
        }
        OntologyAction::PatchDefinition {
            id,
            definition,
            body,
        } => {
            let path = format!("{MODELS}/{id}/definitions/{definition}");
            rt.call(SVC, Method::PATCH, &path, body, None).await
        }
        OntologyAction::PatchDefinitions { id, body } => {
            rt.call(
                SVC,
                Method::PATCH,
                &format!("{MODELS}/{id}/definitions"),
                body,
                None,
            )
            .await
        }
        OntologyAction::Drift { id } => rt.get(SVC, &format!("{MODELS}/{id}/drift"), &[]).await,
        OntologyAction::Imports { id } => rt.get(SVC, &format!("{MODELS}/{id}/imports"), &[]).await,
        OntologyAction::ReadRelease { id, release } => {
            rt.get(
                SVC,
                &format!("{MODELS}/{id}/releases/{}", seg(release)),
                &[],
            )
            .await
        }
    }
}

async fn external(rt: &Runtime, action: &ExternalAction) -> Result<()> {
    match action {
        ExternalAction::Submit { body } => {
            rt.call(SVC, Method::POST, "/external/etl/job", body, None)
                .await
        }
        ExternalAction::Status { body } => {
            rt.call(SVC, Method::GET, "/external/etl/job/status", body, None)
                .await
        }
        ExternalAction::Logs { body } => {
            rt.call(SVC, Method::GET, "/external/etl/job/logs", body, None)
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice() -> RunChoiceArgs {
        RunChoiceArgs {
            compute: 1003,
            rte: "gz-rte-spark-pytorch:1.0.0".into(),
            workers: None,
            max_workers: None,
            gpu: None,
        }
    }

    #[test]
    fn run_spec_matches_the_web_app() {
        let saved = json!({
            "config": {"connectionNames": ["GZS3"], "minimumWorkers": 1, "gpuSize": 0,
                       "selectedJobs": [], "modelNames": []},
        });
        let spec = run_spec("ETL", 1000, 1006, "nightly etl", &saved, &choice());
        assert_eq!(
            spec,
            json!({
                "ConnectionNames": ["GZS3"], "projectName": "ETL", "projectId": 1000,
                "jobName": "nightlyetl", "jobId": 1006, "computeId": 1003,
                "rteName": "gz-rte-spark-pytorch:1.0.0", "minimumWorkers": 1, "gpuSize": 0,
            })
        );
    }

    #[test]
    fn run_spec_adds_sub_jobs_models_and_overrides() {
        let saved = json!({
            "config": {"connectionNames": [], "selectedJobs": [{"Id": 1006, "Name": "a"}],
                       "modelNames": ["churn"]},
        });
        let mut pick = choice();
        pick.workers = Some(4);
        let spec = run_spec("ETL", 1000, 1063, "multi", &saved, &pick);
        assert_eq!(spec["subJobIds"], json!([1006]));
        assert_eq!(spec["subJobNames"], json!(["a"]));
        assert_eq!(spec["modelName"], json!(["churn"]));
        assert_eq!(spec["importModel"], true);
        assert_eq!(spec["minimumWorkers"], 4);
        assert_eq!(spec["gpuSize"], 0);
    }

    #[test]
    fn a_job_without_config_still_gets_runtime_defaults() {
        let spec = run_spec("ETL", 1, 2, "scratch", &json!({"config": null}), &choice());
        assert_eq!(spec["ConnectionNames"], json!([]));
        assert_eq!(spec["minimumWorkers"], 2);
        assert_eq!(spec["gpuSize"], 0);
    }
}
