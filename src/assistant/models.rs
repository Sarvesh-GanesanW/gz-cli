//! Which model answers: a Groundzero mode (from chat `/chat/capabilities`)
//! or one of the user's own LLM connections, chosen the way the web app's
//! model picker does (ground-zero/src/pages/home/chatModels.js), and how a
//! choice goes into the run body (gz-chat-eks ChatRequest: `groundzeroMode`,
//! or `modelProvider`, `modelConnectionName`, and `modelId`; either with
//! `reasoningEffort`).

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::assistant::subagent_settings::{self, Limits};
use crate::cmd::seg;
use crate::http::ApiClient;

/// Connection types that can answer chat (chatModels.js LLM_MODEL_PROVIDERS).
pub const LLM_PROVIDERS: &[&str] = &[
    "ANTHROPIC",
    "AWSBEDROCK",
    "AZUREOPENAI",
    "COHERE",
    "CUSTOMLLM",
    "FIREWORKSAI",
    "GEMINI",
    "HUGGINGFACE",
    "OPENAI",
    "TOGETHERAI",
    "XAI",
];

/// The one connection type the server runs without a saved model id.
const CUSTOM_LLM_PROVIDER: &str = "CUSTOMLLM";

/// Saved-choice prefix for connections: `conn:OPENAI:my-gpt`.
const CONNECTION_KEY: &str = "conn:";

/// What a connection can be asked for (chatCapabilities.js REASONING_EFFORTS):
/// the server maps each to what the connection's provider supports.
const CONNECTION_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundzeroMode {
    pub value: String,
    pub label: String,
    pub efforts: Vec<String>,
    /// The model's conversation budget in tokens, when the server says.
    pub context_window: Option<u64>,
    /// Set when a conversation can grow to where the model costs more.
    pub long_context: Option<LongContextPricing>,
}

/// Where a model's calls move to its higher long-context rates
/// (`longContextPricing` in `/chat/capabilities`, gz-chat-eks
/// docs/CONTEXT_COMPACTION.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongContextPricing {
    /// A call with a larger prompt is billed at the long-context rates.
    pub threshold: u64,
    /// The long-context rate as a percentage of the standard one (200 is
    /// twice the price); `None` when the server can't compare them.
    pub input_percent: Option<u32>,
    pub output_percent: Option<u32>,
}

impl LongContextPricing {
    fn from_value(value: &Value) -> Option<Self> {
        let percent = |key: &str| {
            value[key]
                .as_f64()
                .filter(|times| times.is_finite() && *times > 0.0)
                .map(|times| (times * 100.0).round() as u32)
        };
        Some(Self {
            threshold: value["thresholdTokens"].as_u64().filter(|t| *t > 0)?,
            input_percent: percent("inputMultiplier"),
            output_percent: percent("outputMultiplier"),
        })
    }

    /// `2× input, 1.5× output`; `None` when the server sent no rates.
    pub fn rates(&self) -> Option<String> {
        let rate = |percent: Option<u32>, what: &str| {
            let times = format!("{:.2}", f64::from(percent?) / 100.0);
            let times = times.trim_end_matches('0').trim_end_matches('.');
            Some(format!("{times}× {what}"))
        };
        let rates: Vec<String> = [
            rate(self.input_percent, "input"),
            rate(self.output_percent, "output"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!rates.is_empty()).then(|| rates.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmConnection {
    pub provider: String,
    pub name: String,
    /// Empty when the connection has no model saved (it can't be used).
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Model {
    Groundzero(GroundzeroMode),
    Connection(LlmConnection),
}

impl Model {
    pub fn label(&self) -> String {
        match self {
            Model::Groundzero(mode) => mode.label.clone(),
            Model::Connection(c) => format!("{} ({})", c.name, c.provider.to_lowercase()),
        }
    }

    /// Stable id for config and `--model`.
    pub fn key(&self) -> String {
        match self {
            Model::Groundzero(mode) => mode.value.clone(),
            Model::Connection(c) => format!("{CONNECTION_KEY}{}:{}", c.provider, c.name),
        }
    }

    pub fn efforts(&self) -> Vec<String> {
        match self {
            Model::Groundzero(mode) => mode.efforts.clone(),
            Model::Connection(_) => CONNECTION_EFFORTS.map(String::from).to_vec(),
        }
    }

    /// What the user must fix before this model can run, if anything
    /// (chatModels.js getChatModelSelectionIssue).
    pub fn setup_issue(&self) -> Option<String> {
        match self {
            Model::Connection(c) if c.model_id.is_empty() && c.provider != CUSTOM_LLM_PROVIDER => {
                Some(format!("Edit {} and add its model.", c.name))
            }
            _ => None,
        }
    }

    /// The conversation budget in tokens; unknown for connections until a
    /// run reports it.
    pub fn context_window(&self) -> Option<u64> {
        match self {
            Model::Groundzero(mode) => mode.context_window,
            Model::Connection(_) => None,
        }
    }

    /// Where its calls start costing more, for a model with two prices.
    pub fn long_context(&self) -> Option<&LongContextPricing> {
        match self {
            Model::Groundzero(mode) => mode.long_context.as_ref(),
            Model::Connection(_) => None,
        }
    }
}

/// A model plus the reasoning effort picked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub model: Model,
    pub effort: Option<String>,
}

impl Selection {
    /// `Claude Opus 5 · high`.
    pub fn label(&self) -> String {
        match &self.effort {
            Some(effort) => format!("{} · {effort}", self.model.label()),
            None => self.model.label(),
        }
    }

    /// Adds this choice to a `POST /chat/runs` body.
    pub fn apply_to(&self, body: &mut Value) {
        match &self.model {
            Model::Groundzero(mode) => {
                body["groundzeroMode"] = json!(mode.value);
            }
            Model::Connection(c) => {
                body["modelProvider"] = json!(c.provider);
                body["modelConnectionName"] = json!(c.name);
                if !c.model_id.is_empty() {
                    body["modelId"] = json!(c.model_id);
                }
            }
        }
        if let Some(effort) = &self.effort {
            body["reasoningEffort"] = json!(effort);
        }
    }
}

/// Everything the picker can offer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub modes: Vec<GroundzeroMode>,
    pub default_mode: Option<String>,
    pub default_effort: Option<String>,
    pub connections: Vec<LlmConnection>,
    /// Helper-agent kinds the chat's `task` tool can start.
    pub subagent_profiles: Vec<SubagentProfile>,
    /// The server reviews actions for auto mode (`features.actionReview`).
    pub action_review: bool,
    /// The review reads recent blocks, so the user can authorize one
    /// (`features.actionReviewAuthorizations`).
    pub action_review_authorizations: bool,
    /// The server lets gz run subagents in the background
    /// (`features.backgroundSubagents`).
    pub background_subagents: bool,
    /// The server takes notes for a running turn (`features.liveSteering`).
    pub live_steering: bool,
    /// Every client tool the server's catalog has (`clientTools`); `None`
    /// from a server too old to list them.
    pub client_tools: Option<Vec<String>>,
    /// What the server accepts in `subagentSettings`; `None` when it doesn't
    /// take them (`features.subagentSettings`).
    pub subagent_settings: Option<Limits>,
    /// What the server takes as `clientContext`; `None` when it doesn't
    /// (`features.localContext`).
    pub local_context: Option<crate::assistant::local_context::Limits>,
    /// What the server takes for team skills; `None` when it has none
    /// (`features.teamSkills`).
    pub team_skills: Option<crate::skills::team::TeamLimits>,
    /// The file types a mention uploads instead of inlining
    /// (`attachments.extensions`, or gz's built-in list).
    pub upload_types: crate::assistant::attachments::UploadTypes,
}

/// One subagent profile from `/chat/capabilities` `subagentProfiles`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentProfile {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// Subagent profiles from a `/chat/capabilities` reply (empty when the
/// server predates subagents).
pub fn subagent_profiles_from(capabilities: &Value) -> Vec<SubagentProfile> {
    capabilities["subagentProfiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"].as_str()?.to_string();
            Some(SubagentProfile {
                label: row["label"].as_str().unwrap_or(&id).to_string(),
                description: row["description"].as_str().unwrap_or_default().to_string(),
                id,
            })
        })
        .collect()
}

impl Catalog {
    pub fn models(&self) -> Vec<Model> {
        self.modes
            .iter()
            .cloned()
            .map(Model::Groundzero)
            .chain(self.connections.iter().cloned().map(Model::Connection))
            .collect()
    }

    /// The server's default, shown when nothing was chosen.
    pub fn default_selection(&self) -> Option<Selection> {
        let value = self.default_mode.as_deref()?;
        let mode = self.modes.iter().find(|m| m.value == value)?.clone();
        Some(Selection {
            model: Model::Groundzero(mode),
            effort: self.default_effort.clone(),
        })
    }

    /// Finds a model by saved key, mode value or label, or connection name
    /// (case-insensitive). The effort is kept only if the model offers it.
    pub fn resolve(&self, wanted: &str, effort: Option<&str>) -> Option<Selection> {
        let needle = wanted.trim().to_lowercase();
        let model = self.models().into_iter().find(|m| {
            m.key().to_lowercase() == needle
                || m.label().to_lowercase() == needle
                || matches!(m, Model::Groundzero(g) if g.label.to_lowercase() == needle)
                || matches!(m, Model::Connection(c) if c.name.to_lowercase() == needle)
        })?;
        let effort = effort
            .filter(|e| model.efforts().iter().any(|x| x == e))
            .map(str::to_string);
        Some(Selection { model, effort })
    }
}

/// Groundzero modes from a `/chat/capabilities` reply.
pub fn modes_from(capabilities: &Value) -> Vec<GroundzeroMode> {
    capabilities["groundzeroModes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(GroundzeroMode {
                value: m["value"].as_str()?.to_string(),
                label: m["label"]
                    .as_str()
                    .unwrap_or(m["value"].as_str()?)
                    .to_string(),
                efforts: m["reasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.as_str().map(str::to_string))
                    .collect(),
                context_window: m["contextWindowTokens"].as_u64(),
                long_context: LongContextPricing::from_value(&m["longContextPricing"]),
            })
        })
        .collect()
}

/// The model id saved on a connection row (connectionConfig.js
/// getConnectionModelId): top-level fields first, then its `config`.
pub fn connection_model_id(row: &Value) -> String {
    let config = match &row["config"] {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        other => other.clone(),
    };
    ["modelId", "model_id", "model", "deploymentName"]
        .iter()
        .find_map(|key| row[key].as_str().or(config[key].as_str()))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The model id from a `GET /connection/{id}` reply, which is a one-row list
/// (connectionUtils.js).
fn detail_model_id(detail: &Value) -> String {
    connection_model_id(detail.get(0).unwrap_or(detail))
}

/// LLM connections from `/connection` rows: filtered to chat-capable types,
/// deduped by provider + name, sorted by name then provider.
pub fn connections_from(rows: &[Value]) -> Vec<LlmConnection> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<LlmConnection> = rows
        .iter()
        .filter_map(|row| {
            let provider = row["type"].as_str()?.to_uppercase();
            let name = row["Name"]
                .as_str()
                .or(row["name"].as_str())?
                .trim()
                .to_string();
            (LLM_PROVIDERS.contains(&provider.as_str()) && !name.is_empty()).then(|| {
                LlmConnection {
                    model_id: connection_model_id(row),
                    provider,
                    name,
                }
            })
        })
        .filter(|c| seen.insert(format!("{}:{}", c.provider, c.name)))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.provider.cmp(&b.provider)));
    out
}

/// Loads the picker's lists. Connections without a model id in the list are
/// looked up one by one, as the web app does.
pub async fn load(http: &ApiClient) -> Result<Catalog> {
    let capabilities = load_capabilities(http).await?;
    Ok(catalog_from(&capabilities, load_connections(http).await))
}

/// The chat service's `/chat/capabilities` reply.
pub async fn load_capabilities(http: &ApiClient) -> Result<Value> {
    http.request_json("chat", Method::GET, "/chat/capabilities", &[], None)
        .await
        .context("cannot load the model list")
}

/// The user's chat-capable model connections. A connection list that can't
/// be read offers none, as in the web app's picker.
pub async fn load_connections(http: &ApiClient) -> Vec<LlmConnection> {
    let rows = http
        .request_json("connections", Method::GET, "/connection", &[], None)
        .await
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let mut connections = connections_from(&rows);
    for connection in connections.iter_mut().filter(|c| c.model_id.is_empty()) {
        let Some(id) = rows
            .iter()
            .find(|r| r["Name"].as_str().or(r["name"].as_str()) == Some(connection.name.as_str()))
            .and_then(|r| r["Id"].as_i64().or(r["id"].as_i64()))
        else {
            continue;
        };
        let path = format!("/connection/{}", seg(&id.to_string()));
        if let Ok(detail) = http
            .request_json("connections", Method::GET, &path, &[], None)
            .await
        {
            connection.model_id = detail_model_id(&detail);
        }
    }
    connections
}

/// The picker's lists from a `/chat/capabilities` reply and the user's
/// connections.
pub fn catalog_from(capabilities: &Value, connections: Vec<LlmConnection>) -> Catalog {
    Catalog {
        modes: modes_from(capabilities),
        default_mode: capabilities["defaultGroundzeroMode"]
            .as_str()
            .map(str::to_string),
        default_effort: capabilities["defaultReasoningEffort"]
            .as_str()
            .map(str::to_string),
        connections,
        subagent_profiles: subagent_profiles_from(capabilities),
        action_review: capabilities["features"]["actionReview"].as_bool() == Some(true),
        action_review_authorizations: capabilities["features"]["actionReviewAuthorizations"]
            .as_bool()
            == Some(true),
        background_subagents: capabilities["features"]["backgroundSubagents"].as_bool()
            == Some(true),
        live_steering: capabilities["features"]["liveSteering"].as_bool() == Some(true),
        client_tools: capabilities["clientTools"].as_array().map(|names| {
            names
                .iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect()
        }),
        subagent_settings: subagent_settings::limits_from(capabilities),
        local_context: crate::assistant::local_context::limits_from(capabilities),
        team_skills: crate::skills::team::limits_from(capabilities),
        upload_types: crate::assistant::attachments::UploadTypes::from_capabilities(capabilities),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog {
            modes: modes_from(&json!({"groundzeroModes": [
                {"value": "opus", "label": "Claude Opus 5", "reasoningEfforts": ["low", "high"], "contextWindowTokens": 872000},
                {"value": "sonnet55", "label": "Claude Sonnet 5.5", "reasoningEfforts": ["low"]},
            ]})),
            default_mode: Some("sonnet55".into()),
            default_effort: Some("low".into()),
            connections: connections_from(&[
                json!({"Name": "zeta-gpt", "type": "OPENAI", "config": "{\"model\":\"gpt-5\"}"}),
                json!({"Name": "alpha", "type": "anthropic", "modelId": "claude-x"}),
                json!({"Name": "alpha", "type": "ANTHROPIC", "modelId": "dup"}),
                json!({"Name": "chat-store", "type": "AICHATSTORAGE"}),
                json!({"Name": "s3", "type": "AWSS3"}),
            ]),
            subagent_profiles: Vec::new(),
            action_review: false,
            action_review_authorizations: false,
            background_subagents: false,
            live_steering: false,
            client_tools: None,
            subagent_settings: None,
            local_context: None,
            team_skills: None,
            upload_types: Default::default(),
        }
    }

    #[test]
    fn reads_the_context_window_when_listed() {
        let c = catalog();
        assert_eq!(c.modes[0].context_window, Some(872_000));
        assert_eq!(c.modes[1].context_window, None);
        assert_eq!(
            Model::Connection(c.connections[0].clone()).context_window(),
            None
        );
    }

    #[test]
    fn reads_where_a_model_starts_costing_more() {
        let modes = modes_from(&json!({"groundzeroModes": [
            {"value": "sol61", "longContextPricing":
                {"thresholdTokens": 272000, "inputMultiplier": 2.0, "outputMultiplier": 1.5}},
            {"value": "luna", "longContextPricing":
                {"thresholdTokens": 272000, "inputMultiplier": null, "outputMultiplier": 1.25}},
            {"value": "opus"},
            {"value": "odd", "longContextPricing": {"thresholdTokens": 0}},
        ]}));
        let pricing = modes[0].long_context.as_ref().unwrap();
        assert_eq!(pricing.threshold, 272_000);
        assert_eq!(pricing.rates().as_deref(), Some("2× input, 1.5× output"));
        let partial = modes[1].long_context.as_ref().unwrap();
        assert_eq!(partial.rates().as_deref(), Some("1.25× output"));
        assert_eq!(modes[2].long_context, None, "one price");
        assert_eq!(modes[3].long_context, None, "no usable threshold");
    }

    #[test]
    fn reads_subagent_profiles() {
        let profiles = subagent_profiles_from(&json!({"subagentProfiles": [
            {"id": "analyst", "label": "Analyst", "description": "lakehouse reads"},
            {"label": "no id"},
        ]}));
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].label, "Analyst");
        assert!(subagent_profiles_from(&json!({})).is_empty());
    }

    #[test]
    fn builds_connections_like_the_web_app() {
        let c = catalog().connections;
        assert_eq!(c.len(), 2, "filtered to LLM types and deduped: {c:?}");
        assert_eq!(
            (c[0].name.as_str(), c[0].model_id.as_str()),
            ("alpha", "claude-x")
        );
        assert_eq!(
            (c[1].provider.as_str(), c[1].model_id.as_str()),
            ("OPENAI", "gpt-5")
        );
    }

    #[test]
    fn groundzero_choices_send_mode_and_effort() {
        let selection = catalog().resolve("Claude Opus 5", Some("high")).unwrap();
        let mut body = json!({});
        selection.apply_to(&mut body);
        assert_eq!(
            body,
            json!({"groundzeroMode": "opus", "reasoningEffort": "high"})
        );
        assert_eq!(selection.label(), "Claude Opus 5 · high");
    }

    #[test]
    fn connection_choices_send_provider_name_and_model() {
        let selection = catalog().resolve("zeta-gpt", None).unwrap();
        let mut body = json!({"groundzeroMode": "x"});
        body.as_object_mut().unwrap().remove("groundzeroMode");
        selection.apply_to(&mut body);
        assert_eq!(
            body,
            json!({"modelProvider": "OPENAI", "modelConnectionName": "zeta-gpt", "modelId": "gpt-5"})
        );
        assert_eq!(
            catalog()
                .resolve(&selection.model.key(), None)
                .unwrap()
                .model,
            selection.model
        );
    }

    #[test]
    fn reads_the_model_from_a_connection_detail_reply() {
        let detail = json!([{
            "name": "AnthropicTestKey",
            "type": "ANTHROPIC",
            "config": {"model": "claude-opus-5-5"},
        }]);
        assert_eq!(detail_model_id(&detail), "claude-opus-5-5");
        assert_eq!(detail_model_id(&json!([])), "");
    }

    #[test]
    fn a_connection_needs_a_saved_model_unless_it_is_a_custom_endpoint() {
        let connection = |provider: &str, model_id: &str| {
            Model::Connection(LlmConnection {
                provider: provider.into(),
                name: "alpha".into(),
                model_id: model_id.into(),
            })
        };
        assert_eq!(
            connection("ANTHROPIC", "").setup_issue().as_deref(),
            Some("Edit alpha and add its model.")
        );
        assert_eq!(connection("ANTHROPIC", "claude-x").setup_issue(), None);
        assert_eq!(connection("CUSTOMLLM", "").setup_issue(), None);
    }

    #[test]
    fn connection_choices_send_the_effort_picked_for_them() {
        let selection = catalog().resolve("alpha", Some("xhigh")).unwrap();
        let mut body = json!({});
        selection.apply_to(&mut body);
        assert_eq!(
            body,
            json!({
                "modelProvider": "ANTHROPIC",
                "modelConnectionName": "alpha",
                "modelId": "claude-x",
                "reasoningEffort": "xhigh",
            })
        );
        assert_eq!(selection.label(), "alpha (anthropic) · xhigh");
        assert_eq!(
            catalog().resolve("alpha", Some("turbo")).unwrap().effort,
            None,
            "not an effort level"
        );
    }

    #[test]
    fn resolves_by_key_value_or_label_and_reports_the_default() {
        let c = catalog();
        assert_eq!(c.resolve("OPUS", None).unwrap().model.key(), "opus");
        assert!(c.resolve("nope", None).is_none());
        assert_eq!(
            c.default_selection().unwrap().label(),
            "Claude Sonnet 5.5 · low"
        );
        assert_eq!(
            c.resolve("opus", Some("max")).unwrap().effort,
            None,
            "unsupported effort dropped"
        );
    }
}
