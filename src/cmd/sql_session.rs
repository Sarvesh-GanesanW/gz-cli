//! `gz sql start-session`: starts a lakehouse session the way the web
//! editor does, `POST /lakehouse/startsession {computeId, warehouseId,
//! minimumWorkers, maximumWorkers}` (groundzero-iceberg-provider-api
//! app_routes/sessions.py:175; web useLakehouseSessionControl.js:31), with
//! the worker counts checked against the provider's limits first.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::cmd::{merge_body, Runtime};
use crate::output::{self, OutputFormat};
use crate::sql::session::{pick_compute, pick_warehouse, Lakehouse};
use crate::sql::workers::{self, Workers};

/// What the command was given.
pub struct StartFlags<'a> {
    pub warehouse: Option<&'a str>,
    pub compute: Option<&'a str>,
    pub min_workers: Option<u32>,
    pub max_workers: Option<u32>,
    pub data: Option<&'a str>,
}

pub async fn start_session(rt: &Runtime, flags: &StartFlags<'_>) -> Result<()> {
    let lake = Lakehouse::new(rt.http.clone());
    let mut body = merge_body(flags.data, None)?.unwrap_or_else(|| json!({}));
    if !body.is_object() {
        bail!("--data must be a JSON object, e.g. '{{\"connectionConfig\": {{…}}}}'");
    }
    // Counts in --data are named as the body names them; flags as flags.
    workers::check_body(&body).context("in --data")?;
    fill_workers(&mut body, flags.min_workers, flags.max_workers)?;
    if let Some(wanted) = flags.warehouse {
        let list = lake.warehouses().await?;
        let found = pick_warehouse(&list, wanted).with_context(|| {
            let names: Vec<&str> = list.iter().map(|w| w.name.as_str()).collect();
            format!("no warehouse '{wanted}' (have: {})", names.join(", "))
        })?;
        body["warehouseId"] = json!(found.id);
    }
    if let Some(wanted) = flags.compute {
        let list = lake.computes().await?;
        let found = pick_compute(&list, wanted).with_context(|| {
            let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
            format!("no compute size '{wanted}' (have: {})", names.join(", "))
        })?;
        body["computeId"] = json!(found.id);
    }
    require(&body)?;
    let value = lake.start_body(body).await?;
    rt.show(value.clone()).await?;
    if let (Some(id), OutputFormat::Table) = (value["response"]["sessionId"].as_str(), rt.format) {
        output::info(&format!(
            "session {id} is running · `gz sql stop {id}` stops it (it uses compute until then)"
        ));
    }
    Ok(())
}

/// Sets the worker counts: flags first, then what `--data` holds, then the
/// web editor's defaults, so every start says both as the web does.
fn fill_workers(body: &mut Value, minimum: Option<u32>, maximum: Option<u32>) -> Result<()> {
    let given = |key: &str| body[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let has_raw = |key: &str| !body[key].is_null();
    let minimum = minimum.or_else(|| given("minimumWorkers"));
    let maximum = maximum.or_else(|| given("maximumWorkers"));
    // A raw value that is not a whole number is left for `check_body` to name.
    if (minimum.is_none() && has_raw("minimumWorkers"))
        || (maximum.is_none() && has_raw("maximumWorkers"))
    {
        return Ok(());
    }
    let chosen = Workers::from_flags(minimum, maximum)?;
    for (key, value) in chosen.body_fields() {
        body[key] = value;
    }
    Ok(())
}

/// What the provider needs before it starts a pod.
fn require(body: &Value) -> Result<()> {
    if body["computeId"].is_null() {
        bail!("pass --compute NAME (a compute size, e.g. small; `gz rte compute` lists them)");
    }
    if body["warehouseId"].is_null() && body["connectionConfig"].is_null() {
        bail!("pass --warehouse NAME (`gz warehouse list` shows them)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_win_over_data_and_defaults_fill_the_rest() {
        let mut body = json!({"maximumWorkers": 40});
        fill_workers(&mut body, Some(4), None).unwrap();
        assert_eq!(body, json!({"minimumWorkers": 4, "maximumWorkers": 40}));
        let mut body = json!({});
        fill_workers(&mut body, None, None).unwrap();
        assert_eq!(body, json!({"minimumWorkers": 2, "maximumWorkers": 100}));
        let mut body = json!({"maximumWorkers": 40});
        fill_workers(&mut body, None, Some(10)).unwrap();
        assert_eq!(body["maximumWorkers"], 10);
    }

    #[test]
    fn a_bad_raw_count_is_named_by_the_body_check() {
        let mut body = json!({"maximumWorkers": "ten"});
        fill_workers(&mut body, None, None).unwrap();
        let error = workers::check_body(&body).unwrap_err().to_string();
        assert!(
            error.contains("maximumWorkers must be a whole number"),
            "{error}"
        );
    }

    #[test]
    fn a_compute_and_a_warehouse_are_required() {
        assert!(require(&json!({"warehouseId": 1})).is_err());
        assert!(require(&json!({"computeId": 1})).is_err());
        assert!(require(&json!({"computeId": 1, "connectionConfig": {}})).is_ok());
    }
}
