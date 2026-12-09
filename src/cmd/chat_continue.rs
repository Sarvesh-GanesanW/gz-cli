//! Continuing a chat keeps its model and its files. The chat server does
//! not remember either between runs: each run uses the model and documents
//! its request names, so a follow-up without them silently switches to the
//! site's default model and drops the attached files. Like the web app
//! (ground-zero useChatStreaming.js `sendMessage`), gz reads the
//! conversation first and sends the same choices again.

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::{json, Map, Value};

use crate::cmd::seg;
use crate::http::ApiClient;

const CHAT: &str = "chat";
/// The provider a Groundzero mode runs on; any other provider is a saved
/// model connection (gz-chat-eks request_models.py `model_provider`).
const GROUNDZERO_PROVIDER: &str = "GZ";

/// Run-request fields that keep a conversation's model, reasoning effort,
/// data connection and documents, from its `GET /chat/conversations/{id}`
/// reply (gz-chat-eks conversations.py `_conversation_detail_payload` and
/// `_public_conversation_payload`): a Groundzero mode is sent as
/// `groundzeroMode`, a saved connection as `modelProvider`,
/// `modelConnectionName` and `modelId`, documents as `docIds` with `useRag`.
pub fn carried_fields(conversation: &Value) -> Map<String, Value> {
    let mut fields = Map::new();
    let text = |key: &str| {
        conversation[key]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    match text("modelProvider") {
        Some(provider) if provider != GROUNDZERO_PROVIDER => {
            fields.insert("modelProvider".into(), json!(provider));
            for key in ["modelConnectionName", "modelId"] {
                if let Some(value) = text(key) {
                    fields.insert(key.into(), json!(value));
                }
            }
        }
        _ => {
            if let Some(mode) = text("groundzeroMode") {
                fields.insert("groundzeroMode".into(), json!(mode));
            }
        }
    }
    for key in ["reasoningEffort", "connectionName"] {
        if let Some(value) = text(key) {
            fields.insert(key.into(), json!(value));
        }
    }
    let documents: Vec<&str> = conversation["documentIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !documents.is_empty() {
        fields.insert("docIds".into(), json!(documents));
        fields.insert("useRag".into(), json!(true));
    }
    fields
}

/// Reads conversation `id` and returns [`carried_fields`] for its next run.
pub async fn continued_fields(http: &ApiClient, id: &str) -> Result<Map<String, Value>> {
    let path = format!("/chat/conversations/{}", seg(id));
    let conversation = http
        .request_json(CHAT, Method::GET, &path, &[], None)
        .await
        .with_context(|| {
            format!("cannot read conversation {id} to keep its model and files; check the id with `gz chat list`")
        })?;
    Ok(carried_fields(&conversation))
}

/// Adds `fields` to a run body, replacing what it had.
pub fn apply(body: &mut Value, fields: Map<String, Value>) {
    if let Value::Object(map) = body {
        map.extend(fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_groundzero_chat_keeps_its_mode_effort_and_documents() {
        let conversation = json!({
            "conversationId": "c1", "modelProvider": "GZ", "groundzeroMode": "opus",
            "reasoningEffort": "high", "documentIds": ["d1", "d2"], "connectionName": "",
            "messages": [],
        });
        assert_eq!(
            Value::Object(carried_fields(&conversation)),
            json!({"groundzeroMode": "opus", "reasoningEffort": "high", "docIds": ["d1", "d2"], "useRag": true})
        );
    }

    #[test]
    fn a_connection_chat_keeps_its_provider_connection_and_model() {
        let conversation = json!({
            "modelProvider": "OPENAI", "modelConnectionName": "team-gpt", "modelId": "gpt-6",
            "connectionName": "warehouse",
        });
        assert_eq!(
            Value::Object(carried_fields(&conversation)),
            json!({"modelProvider": "OPENAI", "modelConnectionName": "team-gpt", "modelId": "gpt-6", "connectionName": "warehouse"})
        );
    }

    #[test]
    fn an_empty_conversation_adds_nothing() {
        assert!(carried_fields(&json!({"messages": []})).is_empty());
    }
}
