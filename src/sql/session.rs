//! The lakehouse calls behind the SQL shell, verified against
//! groundzero-iceberg-provider-api (app_routes/sessions.py,
//! session_state.py, lakehouse_queries.py) and the web app's SQL editor
//! (ground-zero/src/pages/Utils/etlUtlis.js, lakehouseQueryApi.js,
//! pages/lakehouse/TabsContainer/lakehouseStatementRun.js).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cmd::seg;
use crate::http::ApiClient;
use crate::sql::progressive::{self, Change, EstimateSink, EstimateUpdate, EstimateView};
use crate::sql::recovery;
use crate::sql::results::{self, Page, Reply};
use crate::sql::reuse::{self, Reuse};
use crate::sql::workers::Workers;

const SVC: &str = "lakehouse";
/// Starting a session waits for its Spark pod, often a minute or more.
const START_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Rows fetched per page in the shell.
pub const PAGE_SIZE: u32 = 100;
const POLL_FAST: Duration = Duration::from_millis(500);
const POLL_SLOW: Duration = Duration::from_secs(2);
const FAST_POLLS: u32 = 10;
/// A session whose driver is coming back by itself
/// (groundzero-iceberg-provider-api iceberg/session_state.py:23,121).
pub const RESTARTING: &str = "Restarting";
pub const RUNNING: &str = "Running";
/// The provider's answer to a statement sent while the driver restarts
/// (app_routes/lakehouse_queries.py:88-103: HTTP 503, `restarting: true`).
const RESTARTING_REFUSAL: &str = "The lakehouse session is restarting";
/// How long a statement waits for a restarting session before it is given
/// up on, as in the web editor (lakehouseRecoveryModel.js:11).
pub const RESTART_WAIT_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The provider's `retryAfterSeconds`, used when its header is missing.
const RESTART_RETRY: Duration = Duration::from_secs(5);
/// Said when a statement waited out [`RESTART_WAIT_LIMIT`] without being sent
/// (lakehouseRecoveryModel.js:18).
pub const RESTART_WAIT_ENDED: &str =
    "The session is still restarting, so this statement was not sent. Run it again when the session is back.";

/// What a run says of a query the user stopped.
pub const CANCELLED: &str = "Query cancelled";
/// How often a progressive query's estimate is read, as in the web editor
/// (lakehouseEstimatePoller.js `ESTIMATE_POLL_INTERVAL_MS`).
const ESTIMATE_POLL: Duration = Duration::from_secs(1);
/// The longest wait between estimate reads after failures
/// (`ESTIMATE_POLL_MAX_BACKOFF_MS`).
const ESTIMATE_MAX_BACKOFF: Duration = Duration::from_secs(8);
/// HTTP status of a query (or its estimates) the session no longer has.
const NOT_FOUND: &str = "HTTP 404";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warehouse {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compute {
    pub id: i64,
    pub name: String,
    pub description: String,
}

/// The query running right now, so a cancel from the keyboard can name it.
pub type RunningQuery = Arc<Mutex<Option<String>>>;

/// What a statement produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub query_id: Option<String>,
    pub reply: Reply,
    pub elapsed: Duration,
    /// How the session answered, when its reply said (answer reuse).
    pub reuse: Option<Reuse>,
}

#[derive(Clone)]
pub struct Lakehouse {
    http: ApiClient,
}

fn list_of(value: &Value) -> Vec<Value> {
    crate::output::tabular(value)
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn id_of(row: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match &row[k] {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    })
}

impl Lakehouse {
    pub fn new(http: ApiClient) -> Self {
        Self { http }
    }

    pub async fn warehouses(&self) -> Result<Vec<Warehouse>> {
        let value = self
            .http
            .request_json(SVC, Method::GET, "/lakehouse/warehouse", &[], None)
            .await?;
        Ok(list_of(&value)
            .iter()
            .filter_map(|row| {
                Some(Warehouse {
                    id: id_of(row, &["id", "Id"])?,
                    name: row["name"].as_str()?.to_string(),
                })
            })
            .collect())
    }

    pub async fn computes(&self) -> Result<Vec<Compute>> {
        let value = self
            .http
            .request_json("rtes", Method::GET, "/rte/compute", &[], None)
            .await?;
        Ok(list_of(&value)
            .iter()
            .filter_map(|row| {
                Some(Compute {
                    id: id_of(row, &["Id", "id"])?,
                    name: row["Name"].as_str().or(row["name"].as_str())?.to_string(),
                    description: row["Description"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect())
    }

    /// `Starting`, `Restarting`, `Running`, `Stopping`, or `Stopped`.
    pub async fn session_state(&self, session: &str) -> Result<String> {
        let path = format!("/lakehouse/sessionstate/{}", seg(session));
        let value = self
            .http
            .request_json(SVC, Method::GET, &path, &[], None)
            .await?;
        Ok(value["response"]["sessionStatus"]
            .as_str()
            .unwrap_or("Stopped")
            .to_string())
    }

    /// The caller's running and interrupted statements in the session and
    /// its last recovery report (app_routes/session_state.py:65; web
    /// Utils/lakehouseSessionApi.js:39-60). It answers while the driver is
    /// down.
    pub async fn session_queries(&self, session: &str) -> Result<recovery::SessionQueries> {
        let path = format!("/lakehouse/sessionqueries/{}", seg(session));
        let value = self
            .http
            .request_json(SVC, Method::GET, &path, &[], None)
            .await?;
        Ok(recovery::parse(&value["response"]))
    }

    /// Starts a session with `workers`, as the web editor does; the server
    /// answers once the session is ready.
    pub async fn start(&self, compute: i64, warehouse: i64, workers: Workers) -> Result<String> {
        let mut body = json!({"computeId": compute, "warehouseId": warehouse});
        for (key, value) in workers.body_fields() {
            body[key] = value;
        }
        let value = self.start_body(body).await?;
        value["response"]["sessionId"]
            .as_str()
            .map(str::to_string)
            .context("the session started without an id")
    }

    /// `POST /lakehouse/startsession` with `body` as given; the reply.
    pub async fn start_body(&self, body: Value) -> Result<Value> {
        self.http
            .request_json_timeout(
                SVC,
                Method::POST,
                "/lakehouse/startsession",
                Some(body),
                START_TIMEOUT,
            )
            .await
            .context("cannot start a lakehouse session")
    }

    pub async fn stop(&self, session: &str) -> Result<()> {
        let body = json!({"sessionId": session});
        self.http
            .request_json(SVC, Method::POST, "/lakehouse/stopsession", &[], Some(body))
            .await
            .map(|_| ())
    }

    /// Runs one statement asking for progressive estimates, as the web
    /// editor's own runs do; `estimates` hears each new one while the query
    /// runs.
    pub async fn run_progressive(
        &self,
        session: &str,
        warehouse: &str,
        statement: &str,
        running: &RunningQuery,
        estimates: &EstimateSink,
    ) -> Result<Outcome> {
        self.run_with(session, warehouse, statement, running, Some(estimates))
            .await
    }

    /// Runs one statement: submit, wait while it runs (reading estimates
    /// when `estimates` listens), read its first page.
    async fn run_with(
        &self,
        session: &str,
        warehouse: &str,
        statement: &str,
        running: &RunningQuery,
        estimates: Option<&EstimateSink>,
    ) -> Result<Outcome> {
        let started = Instant::now();
        let mut body = json!({
            "query": statement,
            "catalog": warehouse,
            "sessionId": session,
            "pageSize": PAGE_SIZE,
            "pageNumber": 1,
            "asyncQuery": true,
            // The session keeps the result so later pages and \o can read it
            // (the web app's editor asks the same way); rows still come as
            // JSON from /queryresults.
            "resultFormat": "arrow",
        });
        if estimates.is_some() {
            // The session publishes estimates only when asked
            // (lakehouse_queries.py `_request_context`).
            body["progressive"] = json!(true);
        }
        let value = self
            .http
            .request_json(SVC, Method::POST, "/lakehouse/submitquery", &[], Some(body))
            .await?;
        let query_id = value["queryExecutionId"].as_str().map(str::to_string);
        let response = &value["response"];
        let mut reply = results::parse_reply(response);
        let mut reuse = reuse::parse(response);
        if matches!(reply, Reply::Running | Reply::Stored) {
            let id = query_id
                .clone()
                .context("the session kept the query but gave no id")?;
            if reply == Reply::Running {
                let offers_estimates = response["progressive"] == json!(true);
                set_running(running, Some(id.clone()));
                let waited = match estimates {
                    Some(sink) => {
                        self.wait_with_estimates(session, &id, offers_estimates, sink)
                            .await
                    }
                    None => self.wait(session, &id, None).await,
                };
                set_running(running, None);
                waited?;
            }
            let (page, page_reuse) = self
                .page_and_reuse(session, &id, warehouse, 1, PAGE_SIZE)
                .await?;
            // A page read by id keeps what its submit reply said, unless it
            // says so itself (web answerReuseModel.js `withSubmitReuse`).
            reuse = page_reuse.or(reuse);
            reply = Reply::Rows(page);
        }
        Ok(Outcome {
            query_id,
            reply,
            elapsed: started.elapsed(),
            reuse,
        })
    }

    /// Waits for the query while its estimates are read beside the wait,
    /// from the moment the session says it has some: at once when the
    /// submit reply said so, else on the first status that does. The wait
    /// alone decides when the query has ended.
    async fn wait_with_estimates(
        &self,
        session: &str,
        query: &str,
        offers_estimates: bool,
        sink: &EstimateSink,
    ) -> Result<()> {
        let (offers, mut offered) = tokio::sync::watch::channel(offers_estimates);
        let estimates = async {
            if offered.wait_for(|is_offered| *is_offered).await.is_ok() {
                self.watch_estimates(session, query, sink).await;
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            waited = self.wait(session, query, Some(&offers)) => waited,
            () = estimates => unreachable!("the estimate reader never ends the wait"),
        }
    }

    /// Reads the query's estimates about every second, asking only for
    /// versions newer than the last one read, and passes on each change.
    /// Ends when the query or its estimating ends, when the estimates are
    /// gone (404), or when a reply breaks the contract; failures back off
    /// (web lakehouseEstimatePoller.js).
    async fn watch_estimates(&self, session: &str, query: &str, sink: &EstimateSink) {
        let mut view: Option<EstimateView> = None;
        let mut version: Option<u64> = None;
        let mut failures: u32 = 0;
        loop {
            let value = match self.estimate(session, query, version).await {
                Ok(value) => value,
                Err(err) if format!("{err:#}").contains(NOT_FOUND) => return,
                Err(_) => {
                    failures += 1;
                    tokio::time::sleep(estimate_backoff(failures)).await;
                    continue;
                }
            };
            let Ok(reply) = progressive::parse_reply(&value["response"]) else {
                sink(EstimateUpdate::Unreadable);
                return;
            };
            failures = 0;
            if let progressive::ReplyEstimate::Full(estimate) = &reply.estimate {
                version = Some(estimate.version);
            }
            if let Change::To(next) = progressive::next_view(view.as_ref(), &reply) {
                view = next;
                sink(EstimateUpdate::View(view.clone()));
            }
            if reply.is_over() {
                return;
            }
            tokio::time::sleep(ESTIMATE_POLL).await;
        }
    }

    /// The latest estimate of a progressive query; `after` (the version on
    /// show) makes a reply with nothing newer `{unchanged: true}`.
    pub async fn estimate(&self, session: &str, query: &str, after: Option<u64>) -> Result<Value> {
        let path = format!("/lakehouse/queryestimate/{}/{}", seg(session), seg(query));
        let params: Vec<(String, String)> = after
            .map(|version| vec![("after".to_string(), version.to_string())])
            .unwrap_or_default();
        let value = self
            .http
            .request_json(SVC, Method::GET, &path, &params, None)
            .await?;
        // A refusal the provider relayed inside a 200 counts as one too.
        match value["status"].as_u64() {
            Some(status) if status != 200 => bail!(
                "HTTP {status}: {}",
                crate::http::error_detail(&value["response"].to_string())
            ),
            _ => Ok(value),
        }
    }

    /// [`Self::run`], sending the statement again while the provider turns it
    /// away because the session is restarting, for up to
    /// [`RESTART_WAIT_LIMIT`]. For callers with nothing to show meanwhile
    /// (scripts, the TUI's SQL view); the shell queues instead.
    pub async fn run_through_restart(
        &self,
        session: &str,
        warehouse: &str,
        statement: &str,
        running: &RunningQuery,
        estimates: Option<&EstimateSink>,
    ) -> Result<Outcome> {
        let started = Instant::now();
        loop {
            let ran = self
                .run_with(session, warehouse, statement, running, estimates)
                .await;
            let error = match ran {
                Ok(outcome) => return Ok(outcome),
                Err(err) => err,
            };
            let text = format!("{error:#}");
            if !is_restarting_refusal(&text) {
                return Err(error);
            }
            if started.elapsed() >= RESTART_WAIT_LIMIT {
                bail!(RESTART_WAIT_ENDED);
            }
            tokio::time::sleep(restart_retry(&text)).await;
        }
    }

    /// Polls a running query until it finishes; errors if it fails or is
    /// cancelled. `offers` hears when a status first says the query has
    /// progressive estimates.
    async fn wait(
        &self,
        session: &str,
        query: &str,
        offers: Option<&tokio::sync::watch::Sender<bool>>,
    ) -> Result<()> {
        let path = format!("/lakehouse/querystatus/{}/{}", seg(session), seg(query));
        for poll in 0.. {
            tokio::time::sleep(if poll < FAST_POLLS {
                POLL_FAST
            } else {
                POLL_SLOW
            })
            .await;
            let value = self
                .http
                .request_json(SVC, Method::GET, &path, &[], None)
                .await?;
            let status = &value["response"];
            if let (Some(offers), true) = (offers, status["progressive"] == json!(true)) {
                offers.send_replace(true);
            }
            match status["status"].as_str().unwrap_or_default() {
                "SUCCEEDED" => return Ok(()),
                "FAILED" => bail!("{}", status["error"].as_str().unwrap_or("the query failed")),
                "CANCELLED" => bail!(CANCELLED),
                _ => {}
            }
        }
        unreachable!("the poll loop only ends by returning")
    }

    /// One page of a finished query's result.
    pub async fn page(
        &self,
        session: &str,
        query: &str,
        warehouse: &str,
        number: u32,
    ) -> Result<Page> {
        self.page_sized(session, query, warehouse, number, PAGE_SIZE)
            .await
    }

    /// One page of `size` rows; page numbers count in pages of that size.
    pub async fn page_sized(
        &self,
        session: &str,
        query: &str,
        warehouse: &str,
        number: u32,
        size: u32,
    ) -> Result<Page> {
        self.page_and_reuse(session, query, warehouse, number, size)
            .await
            .map(|(page, _)| page)
    }

    /// A page and what it says of how the answer was found.
    async fn page_and_reuse(
        &self,
        session: &str,
        query: &str,
        warehouse: &str,
        number: u32,
        size: u32,
    ) -> Result<(Page, Option<Reuse>)> {
        let path = format!("/lakehouse/queryresults/{}/{}", seg(session), seg(query));
        let params = [
            ("pageNumber".to_string(), number.to_string()),
            ("pageSize".to_string(), size.to_string()),
            ("catalog".to_string(), warehouse.to_string()),
        ];
        let value = self
            .http
            .request_json(SVC, Method::GET, &path, &params, None)
            .await
            .map_err(|err| {
                if err.to_string().contains("CHUNKS_REQUIRED") {
                    anyhow::anyhow!(
                        "this result is larger than the session keeps in memory; use `gz sql export` for all rows"
                    )
                } else {
                    err
                }
            })?;
        let response = &value["response"];
        Ok((results::parse_page(response), reuse::parse(response)))
    }

    /// Every column of every table in `warehouse`, one row each (see
    /// [`crate::sql::catalog`]).
    pub async fn warehouse_schema(&self, warehouse: &str) -> Result<Value> {
        let path = format!("/lakehouse/schema/{}", seg(warehouse));
        self.http
            .request_json(SVC, Method::GET, &path, &[], None)
            .await
    }

    pub async fn cancel(&self, session: &str, query: &str) -> Result<()> {
        let path = format!("/lakehouse/cancelquery/{}/{}", seg(session), seg(query));
        self.http
            .request_json(SVC, Method::POST, &path, &[], None)
            .await
            .map(|_| ())
    }
}

/// Whether a session in `status` can take statements now or soon: running,
/// or restarting by itself (its record brings its settings back).
pub fn is_reusable(status: &str) -> bool {
    status == RUNNING || status == RESTARTING
}

/// Whether a submit failed only because the session's driver is restarting:
/// nothing ran, and the same statement can be sent again.
pub fn is_restarting_refusal(error: &str) -> bool {
    error.contains(RESTARTING_REFUSAL)
}

/// How long the provider asked to wait (` (retry after 5s)` from the HTTP
/// layer), at least a second.
fn restart_retry(error: &str) -> Duration {
    error
        .split_once("(retry after ")
        .and_then(|(_, rest)| rest.split_once("s)"))
        .and_then(|(secs, _)| secs.parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs.max(1)))
        .unwrap_or(RESTART_RETRY)
}

/// The wait after `failures` failed estimate reads in a row.
fn estimate_backoff(failures: u32) -> Duration {
    ESTIMATE_POLL
        .saturating_mul(2u32.saturating_pow(failures))
        .min(ESTIMATE_MAX_BACKOFF)
}

fn set_running(running: &RunningQuery, query: Option<String>) {
    if let Ok(mut slot) = running.lock() {
        *slot = query;
    }
}

/// Finds a warehouse by name (case-insensitive) or id.
pub fn pick_warehouse<'a>(list: &'a [Warehouse], wanted: &str) -> Option<&'a Warehouse> {
    list.iter()
        .find(|w| w.name.eq_ignore_ascii_case(wanted) || w.id.to_string() == wanted)
}

/// Finds a compute size by name (case-insensitive) or id.
pub fn pick_compute<'a>(list: &'a [Compute], wanted: &str) -> Option<&'a Compute> {
    list.iter()
        .find(|c| c.name.eq_ignore_ascii_case(wanted) || c.id.to_string() == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-request HTTP stub; returns its base URL and the request line.
    async fn one_shot(reply: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            head.lines().next().unwrap_or_default().to_string()
        });
        (base, handle)
    }

    fn lake_at(base: &str) -> Lakehouse {
        let config = crate::config::Config::default();
        let resolved = crate::config::resolve(
            &config,
            Some("t"),
            Some(base.to_string()),
            Some("tok".into()),
        );
        let http = ApiClient::new(resolved, crate::output::OutputFormat::Json, true, 0, 5).unwrap();
        Lakehouse::new(http)
    }

    #[tokio::test]
    async fn cancel_posts_to_the_query_path() {
        let (base, request) = one_shot(r#"{"status":200,"response":{"status":"CANCELLED"}}"#).await;
        lake_at(&base).cancel("s1", "q 1").await.unwrap();
        assert_eq!(
            request.await.unwrap(),
            "POST /lakehouse/cancelquery/s1/q%201 HTTP/1.1"
        );
    }

    #[tokio::test]
    async fn session_state_reads_the_status_field() {
        let (base, request) =
            one_shot(r#"{"status":200,"response":{"sessionId":"s1","sessionStatus":"Starting"}}"#)
                .await;
        assert_eq!(
            lake_at(&base).session_state("s1").await.unwrap(),
            "Starting"
        );
        assert!(request
            .await
            .unwrap()
            .starts_with("GET /lakehouse/sessionstate/s1 "));
    }

    #[tokio::test]
    async fn pages_of_a_chosen_size_ask_for_that_size() {
        let (base, request) =
            one_shot(r#"{"status":200,"response":{"data":[],"pageNumber":3}}"#).await;
        let page = lake_at(&base)
            .page_sized("s1", "q1", "WH", 3, 5000)
            .await
            .unwrap();
        assert_eq!(page.page_number, 3);
        let line = request.await.unwrap();
        assert!(
            line.starts_with("GET /lakehouse/queryresults/s1/q1?"),
            "{line}"
        );
        assert!(
            line.contains("pageNumber=3") && line.contains("pageSize=5000"),
            "{line}"
        );
    }

    #[tokio::test]
    async fn warehouse_schema_reads_the_editors_schema_route() {
        let (base, request) = one_shot(r#"{"status":200,"response":[]}"#).await;
        lake_at(&base).warehouse_schema("GZ WH").await.unwrap();
        assert!(request
            .await
            .unwrap()
            .starts_with("GET /lakehouse/schema/GZ%20WH "));
    }

    #[test]
    fn picks_by_name_or_id() {
        let warehouses = vec![
            Warehouse {
                id: 1108,
                name: "GZWarehousePROD".into(),
            },
            Warehouse {
                id: 1114,
                name: "Lineage".into(),
            },
        ];
        assert_eq!(
            pick_warehouse(&warehouses, "gzwarehouseprod").unwrap().id,
            1108
        );
        assert_eq!(pick_warehouse(&warehouses, "1114").unwrap().name, "Lineage");
        assert!(pick_warehouse(&warehouses, "nope").is_none());
        let computes = vec![Compute {
            id: 1000,
            name: "mini".into(),
            description: "Mini".into(),
        }];
        assert_eq!(pick_compute(&computes, "MINI").unwrap().id, 1000);
    }
}
