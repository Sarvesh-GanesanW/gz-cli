//! `gz flows triggers`, `gz flows backfills` and `gz schedules flows`: what
//! starts a flow (flowUtils.js `listFlowTriggers`, `createFlowTrigger`,
//! `updateFlowTrigger`, `rotateWebhookToken`, `deleteFlowTrigger`,
//! `getWebhookUrl`, `listFlowSchedules`, the backfill calls; api.py and
//! services/triggers.py, services/backfills.py).
//!
//! A webhook's token comes back once, from add and rotate; gz shows it once
//! (or writes it to `--out`) through the same path as agent client tokens
//! and never logs it.

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cli::{
    FlowBackfillOrder, FlowBackfillsAction, FlowCatchUp, FlowTriggerKind, FlowTriggerSettings,
    FlowTriggersAction,
};
use crate::cmd::agent_access::Reveal;
use crate::cmd::flow_api::{self, flow_path, SVC};
use crate::cmd::flows::project_query;
use crate::cmd::{confirm, read_data_arg, seg, Runtime};
use crate::output::{self, OutputFormat};

/// Largest webhook body the provider takes (api.py `MAX_WEBHOOK_BODY_BYTES`).
const MAX_WEBHOOK_BODY_BYTES: usize = 256 * 1024;
const BACKFILL_COLUMNS: &[&str] = &[
    "backfillId",
    "status",
    "version",
    "triggerId",
    "rangeStart",
    "rangeEnd",
    "dateCount",
    "runsSucceeded",
    "runsFailed",
    "runsCancelled",
    "runsActive",
    "runOrder",
    "maxAtOnce",
    "createdBy",
    "createdAt",
    "error",
];

fn trigger_path(flow: i64, trigger: i64) -> String {
    flow_path(flow, &format!("/triggers/{trigger}"))
}

fn kind_word(kind: FlowTriggerKind) -> &'static str {
    match kind {
        FlowTriggerKind::Schedule => "schedule",
        FlowTriggerKind::Webhook => "webhook",
        FlowTriggerKind::FileFeed => "file_feed",
        FlowTriggerKind::TableChange => "table_change",
    }
}

fn catch_up_word(catch_up: FlowCatchUp) -> &'static str {
    match catch_up {
        FlowCatchUp::LatestOnly => "latest_only",
        FlowCatchUp::EveryMissed => "every_missed",
    }
}

/// The kind a stored trigger has for people: file-feed and table triggers
/// are stored as `event` with their source in `config`.
fn shown_kind(trigger: &Value) -> String {
    let kind = trigger["kind"].as_str().unwrap_or_default();
    if trigger["config"]["feedId"].is_number() {
        return "file_feed".to_string();
    }
    if trigger["config"]["table"].is_string() {
        return "table_change".to_string();
    }
    kind.to_string()
}

/// What makes a trigger fire, in a few words.
fn trigger_when(trigger: &Value) -> Option<String> {
    let config = &trigger["config"];
    match shown_kind(trigger).as_str() {
        "schedule" => {
            let cron = trigger["cronExpression"].as_str()?;
            Some(match trigger["timeZone"].as_str() {
                Some(zone) => format!("{cron} ({zone})"),
                None => cron.to_string(),
            })
        }
        "file_feed" => Some(format!(
            "feed {} batches {}",
            config["feedId"],
            words(&config["statuses"]).unwrap_or_else(|| "loaded".to_string())
        )),
        "table_change" => Some(format!(
            "{} on {}",
            config["table"].as_str().unwrap_or("?"),
            words(&config["operations"]).unwrap_or_else(|| "append, overwrite, delete".to_string())
        )),
        "webhook" => Some("POST to the flow's webhook URL".to_string()),
        _ => None,
    }
}

fn words(list: &Value) -> Option<String> {
    let parts: Vec<&str> = list.as_array()?.iter().filter_map(Value::as_str).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

const TRIGGER_COLUMNS: &[&str] = &[
    "triggerId",
    "name",
    "kind",
    "enabled",
    "when",
    "catchUp",
    "nextFireAt",
    "lastFiredAt",
    "lastRunId",
    "lastError",
];

fn trigger_row(trigger: &Value) -> Value {
    json!({
        "triggerId": trigger["triggerId"],
        "name": trigger["name"],
        "kind": shown_kind(trigger),
        "enabled": trigger["isEnabled"],
        "when": trigger_when(trigger),
        "catchUp": trigger["catchUp"],
        "nextFireAt": trigger["nextFireAt"],
        "lastFiredAt": trigger["lastFiredAt"],
        "lastRunId": trigger["lastRunId"],
        "lastError": trigger["lastError"],
    })
}

/// The body to add a trigger, as flowUtils.js `createFlowTrigger` builds
/// it: schedule fields for a schedule, `config` for feed and table triggers.
pub fn add_body(
    kind: FlowTriggerKind,
    name: &str,
    enabled: bool,
    settings: &FlowTriggerSettings,
) -> Result<Value> {
    refuse_foreign_settings(kind, settings)?;
    let mut body = json!({"kind": kind_word(kind), "name": name, "isEnabled": enabled});
    match kind {
        FlowTriggerKind::Schedule => {
            let cron = settings
                .cron
                .as_deref()
                .context("a schedule needs --cron, e.g. --cron \"0 2 * * *\"")?;
            body["cronExpression"] = json!(cron);
            if let Some(zone) = &settings.time_zone {
                body["timeZone"] = json!(zone);
            }
            if let Some(catch_up) = settings.catch_up {
                body["catchUp"] = json!(catch_up_word(catch_up));
            }
        }
        FlowTriggerKind::Webhook => {}
        FlowTriggerKind::FileFeed => {
            let feed = settings
                .feed
                .context("a file-feed trigger needs --feed <feed id> (gz flows feeds list)")?;
            body["config"] = feed_config(feed, &settings.status);
        }
        FlowTriggerKind::TableChange => {
            let table = settings
                .table
                .as_deref()
                .context("a table trigger needs --table WAREHOUSE.DATABASE.TABLE")?;
            body["config"] = table_config(table, &settings.operation);
        }
    }
    Ok(body)
}

fn feed_config(feed: i64, statuses: &[String]) -> Value {
    let mut config = json!({"feedId": feed});
    if !statuses.is_empty() {
        config["statuses"] = json!(statuses);
    }
    config
}

fn table_config(table: &str, operations: &[String]) -> Value {
    let mut config = json!({"table": table});
    if !operations.is_empty() {
        config["operations"] = json!(operations);
    }
    config
}

/// Flags that belong to another kind would be dropped; say so instead.
fn refuse_foreign_settings(kind: FlowTriggerKind, settings: &FlowTriggerSettings) -> Result<()> {
    let schedule =
        settings.cron.is_some() || settings.time_zone.is_some() || settings.catch_up.is_some();
    let feed = settings.feed.is_some() || !settings.status.is_empty();
    let table = settings.table.is_some() || !settings.operation.is_empty();
    let foreign = match kind {
        FlowTriggerKind::Schedule => feed || table,
        FlowTriggerKind::Webhook => schedule || feed || table,
        FlowTriggerKind::FileFeed => schedule || table,
        FlowTriggerKind::TableChange => schedule || feed,
    };
    if foreign {
        bail!(
            "these settings are not for a {} trigger: --cron/--time-zone/--catch-up are for schedules, \
             --feed/--status for file feeds, --table/--operation for table changes",
            kind_word(kind)
        );
    }
    Ok(())
}

/// The PATCH for `gz flows triggers update`: only what was given; a feed or
/// table setting is merged with the trigger's current `config`, which the
/// provider replaces whole.
pub fn update_body(
    current: &Value,
    name: Option<&str>,
    enabled: Option<bool>,
    settings: &FlowTriggerSettings,
) -> Result<Value> {
    let mut patch = Map::new();
    if let Some(name) = name {
        patch.insert("name".into(), json!(name));
    }
    if let Some(enabled) = enabled {
        patch.insert("isEnabled".into(), json!(enabled));
    }
    let kind = match shown_kind(current).as_str() {
        "schedule" => FlowTriggerKind::Schedule,
        "file_feed" => FlowTriggerKind::FileFeed,
        "table_change" => FlowTriggerKind::TableChange,
        _ => FlowTriggerKind::Webhook,
    };
    refuse_foreign_settings(kind, settings)?;
    if let Some(cron) = &settings.cron {
        patch.insert("cronExpression".into(), json!(cron));
    }
    if let Some(zone) = &settings.time_zone {
        patch.insert("timeZone".into(), json!(zone));
    }
    if let Some(catch_up) = settings.catch_up {
        patch.insert("catchUp".into(), json!(catch_up_word(catch_up)));
    }
    let config = &current["config"];
    if settings.feed.is_some() || !settings.status.is_empty() {
        let feed = settings
            .feed
            .or(config["feedId"].as_i64())
            .unwrap_or_default();
        let statuses = if settings.status.is_empty() {
            strings(&config["statuses"])
        } else {
            settings.status.clone()
        };
        patch.insert("config".into(), feed_config(feed, &statuses));
    }
    if settings.table.is_some() || !settings.operation.is_empty() {
        let table = settings
            .table
            .clone()
            .or(config["table"].as_str().map(str::to_string))
            .unwrap_or_default();
        let operations = if settings.operation.is_empty() {
            strings(&config["operations"])
        } else {
            settings.operation.clone()
        };
        patch.insert("config".into(), table_config(&table, &operations));
    }
    if patch.is_empty() {
        bail!("nothing to change: pass --name, --enable, --disable or a setting of the trigger's kind");
    }
    Ok(Value::Object(patch))
}

fn strings(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// Where outside systems call a flow's webhooks (flowUtils.js `getWebhookUrl`).
fn webhook_url(rt: &Runtime) -> Result<String> {
    let resolved = rt.http.resolved();
    let base = resolved.base_for(SVC)?;
    let site = resolved
        .site()
        .context("no site configured; run `gz configure` to set it")?;
    Ok(format!("{base}/webhooks/{}", seg(&site)))
}

pub async fn triggers(rt: &Runtime, action: &FlowTriggersAction) -> Result<()> {
    match action {
        FlowTriggersAction::List { flow } => list(rt, *flow).await,
        FlowTriggersAction::Add {
            flow,
            kind,
            name,
            disabled,
            settings,
            secret,
        } => {
            let body = add_body(*kind, name, !disabled, settings)?;
            let path = flow_path(*flow, "/triggers");
            if *kind != FlowTriggerKind::Webhook {
                let added = flow_api::send(rt, Method::POST, &path, Some(body)).await?;
                let id = &added["triggerId"];
                return flow_api::done(
                    rt,
                    &format!("added trigger {id} ({name}) to flow {flow}"),
                    added,
                );
            }
            let reveal = Reveal {
                what: "webhook token",
                out: secret.out.as_deref(),
            };
            let revealed = reveal
                .request_with(flow_api::send(rt, Method::POST, &path, Some(body)))
                .await?;
            reveal.show(
                rt,
                revealed,
                &format!("added webhook {name} to flow {flow}"),
            )?;
            explain_webhook(rt)
        }
        FlowTriggersAction::Update {
            flow,
            trigger,
            name,
            enable,
            disable,
            settings,
        } => {
            let current = find_trigger(rt, *flow, *trigger).await?;
            let enabled = match (enable, disable) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            };
            let patch = update_body(&current, name.as_deref(), enabled, settings)?;
            let changed = flow_api::send(
                rt,
                Method::PATCH,
                &trigger_path(*flow, *trigger),
                Some(patch),
            )
            .await?;
            flow_api::done(
                rt,
                &format!("trigger {trigger} of flow {flow} updated"),
                changed,
            )
        }
        FlowTriggersAction::RotateToken {
            flow,
            trigger,
            yes,
            secret,
        } => {
            confirm(
                *yes,
                &format!("Give webhook {trigger} of flow {flow} a new token? The old one stops working at once"),
            )?;
            let reveal = Reveal {
                what: "webhook token",
                out: secret.out.as_deref(),
            };
            let body = json!({"rotateToken": true});
            let revealed = reveal
                .request_with(flow_api::send(
                    rt,
                    Method::PATCH,
                    &trigger_path(*flow, *trigger),
                    Some(body),
                ))
                .await?;
            reveal.show(
                rt,
                revealed,
                &format!("webhook {trigger} of flow {flow} has a new token"),
            )?;
            explain_webhook(rt)
        }
        FlowTriggersAction::Delete { flow, trigger, yes } => {
            confirm(
                *yes,
                &format!("Delete trigger {trigger} of flow {flow}? Its runs keep their history"),
            )?;
            flow_api::send(rt, Method::DELETE, &trigger_path(*flow, *trigger), None).await?;
            flow_api::done(
                rt,
                &format!("trigger {trigger} deleted"),
                json!({"deleted": trigger}),
            )
        }
        FlowTriggersAction::Fire {
            token_file,
            data,
            yes,
        } => fire(rt, token_file, data.as_deref(), *yes).await,
    }
}

fn explain_webhook(rt: &Runtime) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return Ok(());
    }
    output::info(&format!(
        "call it: POST {} with Authorization: Bearer <token> and a JSON body (the run's trigger.body)",
        webhook_url(rt)?
    ));
    Ok(())
}

async fn list(rt: &Runtime, flow: i64) -> Result<()> {
    let listed = flow_api::get(rt, &flow_path(flow, "/triggers"), &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let rows: Vec<Value> = listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(trigger_row)
        .collect();
    if rows.is_empty() {
        output::info(&format!(
            "flow {flow} starts only by hand · add a trigger: gz flows triggers add {flow} --kind schedule --name nightly --cron \"0 2 * * *\""
        ));
        return Ok(());
    }
    flow_api::table(rt, rows, TRIGGER_COLUMNS)
}

async fn find_trigger(rt: &Runtime, flow: i64, trigger: i64) -> Result<Value> {
    let listed = flow_api::get(rt, &flow_path(flow, "/triggers"), &[]).await?;
    listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["triggerId"].as_i64() == Some(trigger))
        .cloned()
        .with_context(|| {
            format!("flow {flow} has no trigger {trigger}; see gz flows triggers list {flow}")
        })
}

/// Calls a webhook as an outside system does: the trigger's own token as a
/// bearer token and no sign-in, so it goes around gz's signed-in client.
async fn fire(rt: &Runtime, token_file: &str, data: Option<&str>, yes: bool) -> Result<()> {
    let token = read_token(token_file)?;
    let body = match read_data_arg(data)? {
        Some(Value::Object(map)) => Value::Object(map),
        Some(_) => bail!("--data must be a JSON object; the run gets it as trigger.body"),
        None => json!({}),
    };
    let payload = serde_json::to_vec(&body)?;
    if payload.len() > MAX_WEBHOOK_BODY_BYTES {
        bail!(
            "a webhook body is at most 256 KB; this one is {} bytes",
            payload.len()
        );
    }
    let url = webhook_url(rt)?;
    confirm(
        yes,
        &format!("Call {url} and start a real run of the webhook's flow?"),
    )?;
    let response = reqwest::Client::new()
        .post(&url)
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .send()
        .await
        .with_context(|| format!("cannot reach {url}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let reason = crate::http::error_detail(&text);
        bail!(
            "the webhook answered {status}: {reason}\n  a wrong or rotated token, an unknown site, and a switched-off \
             trigger all answer 404; check the token and that the trigger is on (gz flows triggers list <flow>)"
        );
    }
    let started: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let run = started["runId"].as_str().unwrap_or("?");
    flow_api::done(
        rt,
        &format!("the webhook started run {run}"),
        started.clone(),
    )
}

fn read_token(source: &str) -> Result<String> {
    let text = if source == "-" {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .context("cannot read the token from stdin")?;
        text
    } else {
        std::fs::read_to_string(source)
            .with_context(|| format!("cannot read the token file {source}"))?
    };
    let token = text.trim().to_string();
    if token.is_empty() {
        bail!("the token file {source} is empty");
    }
    Ok(token)
}

/// `gz schedules flows`: every flow schedule the caller may see, as the
/// Scheduler page lists them (useFlowSchedules.js, `GET /schedules`).
pub async fn list_schedules(rt: &Runtime, projects: &[i64]) -> Result<()> {
    let listed = flow_api::get(rt, "/schedules", &project_query(projects)).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(listed).await;
    }
    let rows: Vec<Value> = listed["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            json!({
                "flowId": item["flowId"],
                "flow": item["flowName"],
                "triggerId": item["triggerId"],
                "schedule": item["name"],
                "when": trigger_when(item),
                "enabled": item["isEnabled"],
                "flowPaused": item["flowIsPaused"],
                "liveVersion": item["liveVersion"],
                "nextRunAt": item["nextRunAt"],
                "lastRun": item["lastRun"]["status"],
                "lastRunAt": item["lastRun"]["createdAt"],
            })
        })
        .collect();
    if rows.is_empty() {
        output::info("no flow schedules · add one: gz flows triggers add <flow> --kind schedule --name <name> --cron \"0 2 * * *\"");
        return Ok(());
    }
    flow_api::table(
        rt,
        rows,
        &[
            "flowId",
            "flow",
            "triggerId",
            "schedule",
            "when",
            "enabled",
            "flowPaused",
            "liveVersion",
            "nextRunAt",
            "lastRun",
            "lastRunAt",
        ],
    )
}

pub async fn backfills(rt: &Runtime, action: &FlowBackfillsAction) -> Result<()> {
    match action {
        FlowBackfillsAction::List { flow } => {
            let listed = flow_api::get(rt, &flow_path(*flow, "/backfills"), &[]).await?;
            if rt.format == OutputFormat::Table
                && listed["items"].as_array().is_none_or(Vec::is_empty)
            {
                output::info(&format!("flow {flow} has no backfills"));
                return Ok(());
            }
            rt.show_columns(&listed, BACKFILL_COLUMNS)
        }
        FlowBackfillsAction::Create {
            flow,
            from,
            to,
            trigger,
            date,
            version,
            order,
            max_at_once,
            yes,
        } => {
            let request = BackfillRequest {
                from,
                to,
                trigger: *trigger,
                dates: date,
                version: *version,
                order: *order,
                max_at_once: *max_at_once,
            };
            let body = request.body()?;
            confirm(
                *yes,
                &format!(
                    "Run flow {flow} for {}? Each date is a real run",
                    request.describe()
                ),
            )?;
            let created = flow_api::send(
                rt,
                Method::POST,
                &flow_path(*flow, "/backfills"),
                Some(body),
            )
            .await?;
            // As BackfillDialog.js reads it: the new row's dates, else its count.
            let dates = created["logicalDates"]
                .as_array()
                .map(|dates| dates.len() as u64)
                .or_else(|| created["dateCount"].as_u64());
            let size = dates
                .map(|n| format!(" for {n} date(s)"))
                .unwrap_or_default();
            let message = format!(
                "backfill {} created{size} · follow it: gz flows backfills list {flow}",
                created["backfillId"]
            );
            flow_api::done(rt, &message, created)
        }
        FlowBackfillsAction::Cancel {
            flow,
            backfill,
            yes,
        } => {
            confirm(
                *yes,
                &format!("Cancel backfill {backfill} of flow {flow}? No more dates start and its runs are cancelled"),
            )?;
            let path = flow_path(*flow, &format!("/backfills/{backfill}/cancel"));
            let cancelled = flow_api::send(rt, Method::POST, &path, None).await?;
            flow_api::done(rt, &format!("backfill {backfill} cancelled"), cancelled)
        }
    }
}

/// A backfill as typed, turned into flowUtils.js `createFlowBackfill`'s body.
pub struct BackfillRequest<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub trigger: Option<i64>,
    pub dates: &'a [String],
    pub version: Option<i64>,
    pub order: Option<FlowBackfillOrder>,
    pub max_at_once: Option<u32>,
}

impl BackfillRequest<'_> {
    pub fn body(&self) -> Result<Value> {
        if self.trigger.is_none() && self.dates.is_empty() {
            bail!("say which dates: --trigger <schedule> for its firings in the range, or --date (repeatable)");
        }
        for (flag, time) in [("--from", self.from), ("--to", self.to)]
            .into_iter()
            .chain(self.dates.iter().map(|date| ("--date", date.as_str())))
        {
            require_offset(flag, time)?;
        }
        let mut body = json!({"rangeStart": self.from, "rangeEnd": self.to});
        if let Some(trigger) = self.trigger {
            body["triggerId"] = json!(trigger);
        }
        if let Some(version) = self.version {
            body["version"] = json!(version);
        }
        if !self.dates.is_empty() {
            body["dates"] = json!(self.dates);
        }
        if let Some(order) = self.order {
            body["runOrder"] = json!(match order {
                FlowBackfillOrder::OldestFirst => "oldest_first",
                FlowBackfillOrder::NewestFirst => "newest_first",
            });
        }
        if let Some(max) = self.max_at_once {
            body["maxAtOnce"] = json!(max);
        }
        Ok(body)
    }

    fn describe(&self) -> String {
        match self.trigger {
            Some(trigger) => format!(
                "schedule {trigger}'s dates from {} to {}",
                self.from, self.to
            ),
            None => format!("{} listed date(s)", self.dates.len()),
        }
    }
}

/// The provider takes times with a UTC offset only (pydantic `AwareDatetime`).
pub(crate) fn require_offset(flag: &str, value: &str) -> Result<()> {
    let time = value.split_once('T').map(|(_, time)| time);
    let has_offset = time.is_some_and(|time| {
        time.ends_with(['Z', 'z']) || time.rfind(['+', '-']).is_some_and(|at| at >= 5)
    });
    if !has_offset {
        bail!("{flag} needs a date, time and UTC offset, e.g. 2026-11-01T00:00:00Z, got '{value}'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> FlowTriggerSettings {
        FlowTriggerSettings {
            cron: None,
            time_zone: None,
            catch_up: None,
            feed: None,
            status: Vec::new(),
            table: None,
            operation: Vec::new(),
        }
    }

    #[test]
    fn a_schedule_sends_its_cron_zone_and_catch_up() {
        let mut given = settings();
        given.cron = Some("0 2 * * *".into());
        given.time_zone = Some("Europe/London".into());
        given.catch_up = Some(FlowCatchUp::EveryMissed);
        let body = add_body(FlowTriggerKind::Schedule, "nightly", true, &given).unwrap();
        assert_eq!(
            body,
            json!({"kind": "schedule", "name": "nightly", "isEnabled": true,
                   "cronExpression": "0 2 * * *", "timeZone": "Europe/London", "catchUp": "every_missed"})
        );
        assert!(add_body(FlowTriggerKind::Schedule, "x", true, &settings()).is_err());
    }

    #[test]
    fn feed_and_table_triggers_carry_config() {
        let mut feed = settings();
        feed.feed = Some(4);
        feed.status = vec!["loaded".into(), "failed".into()];
        let body = add_body(FlowTriggerKind::FileFeed, "f", false, &feed).unwrap();
        assert_eq!(body["kind"], "file_feed");
        assert_eq!(
            body["config"],
            json!({"feedId": 4, "statuses": ["loaded", "failed"]})
        );
        let mut table = settings();
        table.table = Some("Lake.sales.orders".into());
        let body = add_body(FlowTriggerKind::TableChange, "t", true, &table).unwrap();
        assert_eq!(body["config"], json!({"table": "Lake.sales.orders"}));
    }

    #[test]
    fn settings_of_another_kind_are_refused() {
        let mut given = settings();
        given.cron = Some("* * * * *".into());
        let err = add_body(FlowTriggerKind::Webhook, "w", true, &given).unwrap_err();
        assert!(
            err.to_string().contains("not for a webhook trigger"),
            "{err}"
        );
    }

    #[test]
    fn an_update_merges_one_config_setting_with_the_rest() {
        let current = json!({"kind": "event", "config": {"source": "file_feed", "feedId": 4, "statuses": ["failed"]}});
        let mut given = settings();
        given.feed = Some(9);
        let patch = update_body(&current, None, Some(false), &given).unwrap();
        assert_eq!(
            patch,
            json!({"isEnabled": false, "config": {"feedId": 9, "statuses": ["failed"]}})
        );
        assert!(update_body(&current, None, None, &settings()).is_err());
    }

    #[test]
    fn triggers_read_as_what_starts_them() {
        let schedule = json!({"kind": "schedule", "cronExpression": "0 2 * * *", "timeZone": "UTC", "config": {}});
        assert_eq!(trigger_when(&schedule).unwrap(), "0 2 * * * (UTC)");
        let table =
            json!({"kind": "event", "config": {"table": "L.s.o", "operations": ["append"]}});
        assert_eq!(shown_kind(&table), "table_change");
        assert_eq!(trigger_when(&table).unwrap(), "L.s.o on append");
    }

    #[test]
    fn a_backfill_needs_dates_with_offsets() {
        let dates = vec!["2026-11-01T02:00:00Z".to_string()];
        let request = BackfillRequest {
            from: "2026-11-01T00:00:00Z",
            to: "2026-11-02T00:00:00+01:00",
            trigger: None,
            dates: &dates,
            version: Some(2),
            order: Some(FlowBackfillOrder::NewestFirst),
            max_at_once: Some(3),
        };
        assert_eq!(
            request.body().unwrap(),
            json!({"rangeStart": "2026-11-01T00:00:00Z", "rangeEnd": "2026-11-02T00:00:00+01:00",
                   "version": 2, "dates": ["2026-11-01T02:00:00Z"], "runOrder": "newest_first", "maxAtOnce": 3})
        );
        let no_dates = BackfillRequest {
            dates: &[],
            ..request
        };
        assert!(no_dates.body().is_err());
        let naive = BackfillRequest {
            from: "2026-11-01",
            trigger: Some(1),
            dates: &[],
            to: "2026-11-02T00:00:00Z",
            version: None,
            order: None,
            max_at_once: None,
        };
        assert!(naive
            .body()
            .unwrap_err()
            .to_string()
            .contains("--from needs"));
    }
}
