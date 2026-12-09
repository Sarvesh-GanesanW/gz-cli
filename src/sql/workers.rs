//! How many Spark workers a lakehouse session starts with and may scale to.
//!
//! The web editor sends both counts with every start
//! (ground-zero pages/lakehouse/TabsContainer/useLakehouseSessionControl.js:31,
//! defaults in components/global/RteModal/workerRange.js `LAKEHOUSE_WORKERS`),
//! and the provider refuses a maximum outside 1 to its `WORKER_LIMIT`
//! (groundzero-iceberg-provider-api iceberg/queryhelper.py:47,512).

use anyhow::{bail, Result};
use serde_json::{json, Value};

/// What a lakehouse session starts with when nobody picks (web
/// `LAKEHOUSE_WORKERS.minimum`).
pub const DEFAULT_MINIMUM: u32 = 2;
/// How far it may scale when nobody picks (web `LAKEHOUSE_WORKERS.maximum`).
pub const DEFAULT_MAXIMUM: u32 = 100;
/// The most the provider accepts as a maximum (`WORKER_LIMIT`).
pub const LIMIT: u32 = 1000;

/// The provider's own refusal for a bad maximum (queryhelper.py:522).
fn maximum_refusal() -> String {
    format!("maximumWorkers must be a whole number from 1 to {LIMIT}.")
}

/// A session's worker range, already checked against the provider's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workers {
    pub minimum: u32,
    pub maximum: u32,
}

impl Default for Workers {
    fn default() -> Self {
        Self {
            minimum: DEFAULT_MINIMUM,
            maximum: DEFAULT_MAXIMUM,
        }
    }
}

impl Workers {
    /// The range from `--min-workers` / `--max-workers`; a count not given
    /// is the web's default, held within the other as the web's fields are.
    pub fn from_flags(minimum: Option<u32>, maximum: Option<u32>) -> Result<Self> {
        let maximum_was_given = maximum.is_some();
        let maximum = maximum.unwrap_or(DEFAULT_MAXIMUM.max(minimum.unwrap_or(0)));
        if !(1..=LIMIT).contains(&maximum) {
            bail!(
                "--max-workers {maximum} is out of range: {} Pick 1 to {LIMIT}.",
                maximum_refusal()
            );
        }
        let minimum = match minimum {
            Some(0) => bail!("--min-workers must be at least 1."),
            Some(count) if count > maximum && maximum_was_given => bail!(
                "--min-workers {count} is above --max-workers {maximum}: a session never starts \
                 with more workers than it may scale to. Lower --min-workers or raise --max-workers."
            ),
            Some(count) => count,
            None => DEFAULT_MINIMUM.min(maximum),
        };
        Ok(Self { minimum, maximum })
    }

    /// Whether either flag was passed (they only matter for a new session).
    pub fn were_asked_for(minimum: Option<u32>, maximum: Option<u32>) -> bool {
        minimum.is_some() || maximum.is_some()
    }

    /// The two fields of `POST /lakehouse/startsession`.
    pub fn body_fields(&self) -> [(&'static str, Value); 2] {
        [
            ("minimumWorkers", json!(self.minimum)),
            ("maximumWorkers", json!(self.maximum)),
        ]
    }

    /// `2–100 workers`, or `4 workers` when the session does not scale
    /// (web `workerRangeLabel`).
    pub fn label(&self) -> String {
        let numbers = if self.maximum == self.minimum {
            self.minimum.to_string()
        } else {
            format!("{}–{}", self.minimum, self.maximum)
        };
        let unit = if self.minimum == 1 && self.maximum <= 1 {
            "worker"
        } else {
            "workers"
        };
        format!("{numbers} {unit}")
    }
}

/// Checks the worker counts of a raw `--data` start body the way the
/// provider would, before the session's pod is asked for.
pub fn check_body(body: &Value) -> Result<()> {
    let count = |key: &str| -> Result<Option<u64>> {
        match &body[key] {
            Value::Null => Ok(None),
            value => match value.as_u64() {
                Some(n) => Ok(Some(n)),
                None => bail!("{key} must be a whole number, not {value}"),
            },
        }
    };
    let maximum = count("maximumWorkers")?;
    if let Some(maximum) = maximum {
        if !(1..=u64::from(LIMIT)).contains(&maximum) {
            bail!("{}", maximum_refusal());
        }
    }
    match (count("minimumWorkers")?, maximum) {
        (Some(0), _) => bail!("minimumWorkers must be at least 1."),
        (Some(minimum), Some(maximum)) if minimum > maximum => bail!(
            "minimumWorkers {minimum} is above maximumWorkers {maximum}; lower the minimum or raise the maximum."
        ),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_flags_send_the_webs_defaults() {
        assert_eq!(
            Workers::from_flags(None, None).unwrap(),
            Workers {
                minimum: 2,
                maximum: 100
            }
        );
    }

    #[test]
    fn a_maximum_outside_the_providers_limit_is_refused_up_front() {
        for bad in [0, 1001] {
            let error = Workers::from_flags(None, Some(bad))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("maximumWorkers must be a whole number from 1 to 1000."),
                "{error}"
            );
        }
        assert_eq!(Workers::from_flags(None, Some(1000)).unwrap().maximum, 1000);
    }

    #[test]
    fn the_minimum_stays_within_the_maximum() {
        let error = Workers::from_flags(Some(8), Some(4))
            .unwrap_err()
            .to_string();
        assert!(error.contains("above --max-workers 4"), "{error}");
        assert!(Workers::from_flags(Some(0), None).is_err());
        // A lone maximum below the default minimum pulls the minimum down.
        assert_eq!(
            Workers::from_flags(None, Some(1)).unwrap(),
            Workers {
                minimum: 1,
                maximum: 1
            }
        );
        // A lone minimum above the default maximum raises the maximum to it.
        assert_eq!(
            Workers::from_flags(Some(150), None).unwrap(),
            Workers {
                minimum: 150,
                maximum: 150
            }
        );
    }

    #[test]
    fn labels_read_like_the_webs() {
        assert_eq!(Workers::default().label(), "2–100 workers");
        assert_eq!(
            Workers {
                minimum: 1,
                maximum: 1
            }
            .label(),
            "1 worker"
        );
    }

    #[test]
    fn raw_bodies_are_checked_like_the_provider_does() {
        assert!(check_body(&json!({"computeId": 1})).is_ok());
        assert!(check_body(&json!({"maximumWorkers": 5000})).is_err());
        assert!(check_body(&json!({"maximumWorkers": "10"})).is_err());
        assert!(check_body(&json!({"minimumWorkers": 9, "maximumWorkers": 3})).is_err());
        assert!(check_body(&json!({"minimumWorkers": 3, "maximumWorkers": 9})).is_ok());
    }
}
