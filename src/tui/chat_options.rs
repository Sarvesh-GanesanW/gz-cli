//! The chat composer's model, reasoning effort and permission level, as
//! the web composer offers them (and `gz chat ask --model/--effort/
//! --permission`): Ctrl+L picks a model, Ctrl+T steps through its efforts,
//! Shift+Tab steps through the permission levels the server offers.
//!
//! The choices belong to the open chat: opening another chat or starting a
//! new one goes back to that chat's own model (or the site's default) and
//! to Ask, the web's default level.

use crossterm::event::{KeyCode, KeyEvent};
use serde_json::{json, Map, Value};

use crate::assistant::models::{self, Catalog, LlmConnection, Model, Selection};
use crate::cmd::chat_compose::{self, Permission};
use crate::http::ApiClient;

/// What a run sends for the composer's choices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerChoice {
    /// A model the user picked; `None` keeps the chat's own or the default.
    pub selection: Option<Selection>,
    pub permission: Permission,
}

impl ComposerChoice {
    /// The run fields every request gets (`approvalPolicy`, `planMode`,
    /// `useOntology`), as `gz chat ask` sends them without options.
    pub fn base_fields(&self) -> Map<String, Value> {
        // The web's default ontology context: on, the server picks the models.
        chat_compose::base_fields(
            self.permission,
            chat_compose::OntologyScope::Automatic,
            false,
        )
        .expect("no ontology models, so there are never too many")
    }
}

/// What a picker key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerKey {
    /// Still open, or closed without a change.
    Kept,
    /// The user picked this model.
    Picked(String),
}

#[derive(Debug, Default)]
pub struct ComposerOptions {
    /// The site's models and connections, once loaded.
    pub catalog: Option<Catalog>,
    /// `/chat/capabilities`, for the levels the server offers.
    capabilities: Value,
    /// The model the user picked for the open chat.
    chosen: Option<Selection>,
    permission: Permission,
    /// The open chat's own model fields ([`crate::cmd::chat_continue::carried_fields`]).
    carried: Map<String, Value>,
    /// The highlighted row while the model picker is open.
    pub picker: Option<usize>,
    /// The catalog was asked for (so it is asked for once).
    pub requested: bool,
}

impl ComposerOptions {
    /// Takes a [`fetch_catalog`] reply.
    pub fn set_catalog(&mut self, reply: &Value) {
        let connections = reply["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some(LlmConnection {
                    provider: row["provider"].as_str()?.to_string(),
                    name: row["name"].as_str()?.to_string(),
                    model_id: row["modelId"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect();
        self.capabilities = reply["capabilities"].clone();
        self.catalog = Some(models::catalog_from(&self.capabilities, connections));
    }

    /// Back to the chat's own model and Ask, for another chat.
    pub fn reset(&mut self) {
        self.chosen = None;
        self.permission = Permission::default();
        self.carried = Map::new();
        self.picker = None;
    }

    /// The open chat's own model, from its `GET /chat/conversations/{id}`.
    pub fn set_carried(&mut self, conversation: &Value) {
        self.carried = crate::cmd::chat_continue::carried_fields(conversation);
    }

    /// What the next run sends.
    pub fn choice(&self) -> ComposerChoice {
        ComposerChoice {
            selection: self.chosen.clone(),
            permission: self.permission,
        }
    }

    /// The model and effort the next run uses: the pick, else the chat's
    /// own, else the site's default.
    pub fn effective(&self) -> Option<Selection> {
        if let Some(chosen) = &self.chosen {
            return Some(chosen.clone());
        }
        let catalog = self.catalog.as_ref()?;
        match chat_compose::carried_model(catalog, &self.carried) {
            Ok(Some(model)) => Some(Selection {
                model,
                effort: self
                    .carried
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            }),
            Ok(None) => catalog.default_selection(),
            Err(_) => None,
        }
    }

    /// `Claude Opus 5 · high · Ask` for the composer's border.
    pub fn label(&self) -> String {
        let model = match (&self.catalog, self.effective()) {
            (None, _) if self.requested => "loading models…".to_string(),
            (None, _) => "default model".to_string(),
            (Some(_), Some(selection)) => selection.label(),
            (Some(_), None) => "chat's model".to_string(),
        };
        format!("{model} · {}", self.permission.label())
    }

    /// Steps to the next level the server offers.
    pub fn cycle_permission(&mut self) -> Permission {
        self.permission = self.permission.next_offered(&self.capabilities);
        self.permission
    }

    /// Steps the model in use to its next reasoning effort; `None` when
    /// it offers no choice (or models are still loading).
    pub fn cycle_effort(&mut self) -> Option<String> {
        let mut selection = self.effective()?;
        let efforts = selection.model.efforts();
        if efforts.len() < 2 {
            return None;
        }
        let at = selection
            .effort
            .as_ref()
            .and_then(|e| efforts.iter().position(|x| x == e));
        let next = at.map_or(0, |i| (i + 1) % efforts.len());
        selection.effort = Some(efforts[next].clone());
        self.chosen = Some(selection);
        self.chosen.as_ref().and_then(|s| s.effort.clone())
    }

    /// Every model the picker lists.
    pub fn models(&self) -> Vec<Model> {
        self.catalog
            .as_ref()
            .map(Catalog::models)
            .unwrap_or_default()
    }

    /// Opens the picker on the model in use; false while models load.
    pub fn open_picker(&mut self) -> bool {
        let listed = self.models();
        if listed.is_empty() {
            return false;
        }
        let current = self.effective().map(|s| s.model.key());
        self.picker = Some(
            listed
                .iter()
                .position(|m| Some(m.key()) == current)
                .unwrap_or(0),
        );
        true
    }

    /// Moves, picks or closes the open picker.
    pub fn picker_key(&mut self, key: KeyEvent) -> Result<PickerKey, String> {
        let Some(at) = self.picker else {
            return Ok(PickerKey::Kept);
        };
        let listed = self.models();
        let last = listed.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.picker = Some(at.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.picker = Some((at + 1).min(last)),
            KeyCode::Esc => self.picker = None,
            KeyCode::Enter => {
                self.picker = None;
                let model = listed.get(at).cloned().ok_or("no model there")?;
                return self.pick(model);
            }
            _ => {}
        }
        Ok(PickerKey::Kept)
    }

    /// Uses `model` for the open chat, keeping the effort when it offers it.
    fn pick(&mut self, model: Model) -> Result<PickerKey, String> {
        let catalog = self.catalog.as_ref().ok_or("models are still loading")?;
        let mut carried = self.carried.clone();
        if let Some(effort) = self.effective().and_then(|s| s.effort) {
            carried.insert("reasoningEffort".into(), json!(effort));
        }
        let selection = chat_compose::choose_selection(catalog, Some(&model.key()), None, &carried)
            .map_err(|err| err.to_string())?
            .ok_or("no model picked")?;
        let label = selection.label();
        self.chosen = Some(selection);
        Ok(PickerKey::Picked(label))
    }
}

/// Loads what the composer offers, off the UI thread: the capabilities and
/// the user's model connections (with their model ids), as JSON for the
/// task's answer.
pub async fn fetch_catalog(client: ApiClient) -> Result<Value, String> {
    let capabilities = models::load_capabilities(&client)
        .await
        .map_err(|err| format!("{err:#}"))?;
    let connections: Vec<Value> = models::load_connections(&client)
        .await
        .into_iter()
        .map(|c| json!({"provider": c.provider, "name": c.name, "modelId": c.model_id}))
        .collect();
    Ok(json!({"capabilities": capabilities, "connections": connections}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn loaded() -> ComposerOptions {
        let mut options = ComposerOptions::default();
        options.set_catalog(&json!({
            "capabilities": {
                "defaultGroundzeroMode": "sonnet", "defaultReasoningEffort": "low",
                "groundzeroModes": [
                    {"value": "opus", "label": "Opus", "reasoningEfforts": ["low", "high"]},
                    {"value": "sonnet", "label": "Sonnet", "reasoningEfforts": ["low", "medium"]},
                ],
                "features": {"approvalPolicies": ["ask", "confirm_destructive", "auto"]},
            },
            "connections": [{"provider": "OPENAI", "name": "team-gpt", "modelId": "gpt-6"}],
        }));
        options
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn shows_the_default_until_the_chat_or_the_user_says_otherwise() {
        let mut options = ComposerOptions::default();
        assert_eq!(options.label(), "default model · Ask");
        options.requested = true;
        assert_eq!(options.label(), "loading models… · Ask");
        options = loaded();
        assert_eq!(options.label(), "Sonnet · low · Ask");
        options.set_carried(
            &json!({"modelProvider": "GZ", "groundzeroMode": "opus", "reasoningEffort": "high"}),
        );
        assert_eq!(options.label(), "Opus · high · Ask");
        assert_eq!(
            options.choice().selection,
            None,
            "the chat's own model is carried, not re-sent"
        );
    }

    #[test]
    fn picking_a_model_keeps_an_effort_it_offers() {
        let mut options = loaded();
        assert_eq!(options.cycle_effort().as_deref(), Some("medium"));
        assert!(options.open_picker());
        assert_eq!(options.picker, Some(1));
        options.picker_key(key(KeyCode::Up)).unwrap();
        assert_eq!(
            options.picker_key(key(KeyCode::Enter)).unwrap(),
            PickerKey::Picked("Opus · low".into())
        );
        let choice = options.choice();
        assert_eq!(choice.selection.unwrap().model.key(), "opus");
        assert!(options.open_picker());
        options.picker_key(key(KeyCode::Down)).unwrap();
        options.picker_key(key(KeyCode::Down)).unwrap();
        assert_eq!(
            options.picker_key(key(KeyCode::Enter)).unwrap(),
            PickerKey::Picked("team-gpt (openai) · low".into())
        );
    }

    #[test]
    fn permission_steps_through_the_offered_levels_and_resets() {
        let mut options = loaded();
        assert_eq!(options.cycle_permission(), Permission::Allow);
        assert_eq!(
            options.choice().base_fields()["approvalPolicy"],
            "confirm_destructive"
        );
        assert_eq!(options.cycle_permission(), Permission::Auto);
        assert_eq!(options.cycle_permission(), Permission::Ask);
        options.cycle_permission();
        options.reset();
        assert_eq!(options.choice(), ComposerChoice::default());
        let mut old_server = ComposerOptions::default();
        assert_eq!(old_server.cycle_permission(), Permission::Ask);
    }
}
