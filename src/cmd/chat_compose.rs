//! What the web composer sends with a chat run besides the prompt
//! (ground-zero src/pages/home/hooks/useChatStreaming.js `sendMessage`):
//! the model and reasoning effort from the site's catalog, the permission
//! level, attached documents, ontology context and plan mode, checked
//! against the chat service's own rules (gz-chat-eks
//! api/routes/chat/request_models.py `ChatRequest`). Shared by `gz chat ask`
//! and the TUI chat.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use serde_json::{json, Map, Value};

use crate::assistant::attachments::{self, UploadTypes};
use crate::assistant::models::{self, Catalog, LlmConnection, Model, Selection};
use crate::cmd::Runtime;
use crate::http::ApiClient;

/// Run fields that name the model; a new choice replaces all of them, since
/// the server refuses a connection's fields next to a Groundzero mode
/// (request_models.py `validate_ontology_selection`).
const MODEL_FIELDS: [&str; 5] = [
    "groundzeroMode",
    "modelProvider",
    "modelConnectionName",
    "modelId",
    "reasoningEffort",
];
/// The provider a Groundzero mode runs on (request_models.py `model_provider`).
const GROUNDZERO_PROVIDER: &str = "GZ";
/// Most ontology models one chat can be scoped to (request_models.py
/// `ontology_model_ids` max_length; web contextOptions.js MAX_SELECTED_MODELS).
pub const MAX_ONTOLOGY_MODELS: usize = 20;
/// Largest ontology model id the server takes (`ONTOLOGY_MAX_SAFE_INTEGER`,
/// JavaScript's largest safe integer).
const MAX_ONTOLOGY_MODEL_ID: u64 = (1 << 53) - 1;

/// The composer's permission levels, in the web pill's words and order
/// (ground-zero src/pages/home/utils/approvalLevels.js `APPROVAL_LEVELS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum Permission {
    /// Ask before actions: every change waits for your approval
    #[default]
    Ask,
    /// Allow actions: they run, deletes still ask
    Allow,
    /// Auto: a review runs routine actions and asks for risky ones
    Auto,
}

impl Permission {
    pub const ALL: [Permission; 3] = [Permission::Ask, Permission::Allow, Permission::Auto];

    /// The run's `approvalPolicy` (gz-chat-eks agent/tool_risk.py
    /// `GOVERNED_POLICIES`).
    pub fn policy(self) -> &'static str {
        match self {
            Permission::Ask => "ask",
            Permission::Allow => "confirm_destructive",
            Permission::Auto => "auto",
        }
    }

    /// The pill's short label.
    pub fn label(self) -> &'static str {
        match self {
            Permission::Ask => "Ask",
            Permission::Allow => "Allow",
            Permission::Auto => "Auto",
        }
    }

    /// Whether the chat service offers this level: Ask is what every
    /// server does by default; the others need `features.approvalPolicies`
    /// (capabilities.py).
    pub fn is_offered(self, capabilities: &Value) -> bool {
        self == Permission::Ask || offered_policies(capabilities).contains(&self.policy())
    }

    /// The next level the server offers after this one, wrapping to Ask.
    pub fn next_offered(self, capabilities: &Value) -> Permission {
        let at = Self::ALL
            .iter()
            .position(|level| *level == self)
            .unwrap_or(0);
        Self::ALL
            .iter()
            .cycle()
            .skip(at + 1)
            .take(Self::ALL.len())
            .copied()
            .find(|level| level.is_offered(capabilities))
            .unwrap_or(Permission::Ask)
    }
}

/// The `approvalPolicy` values the server lists as permission levels.
fn offered_policies(capabilities: &Value) -> Vec<&str> {
    capabilities["features"]["approvalPolicies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// `gz chat ask` options for what the web composer sends with a message.
#[derive(Args, Debug, Clone, Default)]
pub struct ComposerArgs {
    #[arg(
        long,
        value_name = "MODEL",
        help = "Model to answer: a Groundzero model's value or label, or one of your model connections by name (list: `gz chat models`); default: the chat's own model, else the site's default"
    )]
    pub model: Option<String>,
    #[arg(
        long,
        value_name = "EFFORT",
        help = "Reasoning effort: low, medium, high, xhigh or max, as the model offers (`gz chat models` lists each model's efforts)"
    )]
    pub effort: Option<String>,
    #[arg(
        long,
        value_enum,
        default_value_t = Permission::Ask,
        help = "Permission level for actions the assistant takes; not remembered between asks"
    )]
    pub permission: Permission,
    #[arg(
        long = "attach",
        value_name = "FILE",
        help = "Attach a document (pdf, spreadsheet, csv, text, image, ETL export, …); repeat for several. A continued chat keeps its files"
    )]
    pub attach: Vec<PathBuf>,
    #[arg(
        long,
        help = "Leave out business context from your ontology (on by default, as on the web; the server picks the relevant ontology models)"
    )]
    pub no_ontology: bool,
    #[arg(
        long,
        value_name = "MODEL",
        conflicts_with = "no_ontology",
        value_parser = ontology_model_id,
        help = "Take ontology context only from this ontology model, by name or id; repeat for several, up to 20 (list: `gz jobs ontology list`)"
    )]
    pub ontology_model: Vec<u64>,
    #[arg(
        long,
        help = "Plan mode: the assistant writes a plan for you to review before it acts"
    )]
    pub plan: bool,
}

impl ComposerArgs {
    fn picks_a_model(&self) -> bool {
        self.model.is_some() || self.effort.is_some()
    }

    /// Whether checking these options needs the server's capabilities.
    fn needs_capabilities(&self) -> bool {
        self.picks_a_model() || self.permission != Permission::Ask || !self.attach.is_empty()
    }

    fn ontology(&self) -> OntologyScope<'_> {
        match (self.no_ontology, self.ontology_model.as_slice()) {
            (true, _) => OntologyScope::Off,
            (false, []) => OntologyScope::Automatic,
            (false, ids) => OntologyScope::Models(ids),
        }
    }
}

/// One `--ontology-model` id, at most the largest the server takes
/// (request_models.py `ontology_model_ids`). `crate::resolve` has already
/// swapped a name for its id; it first parses the line with `0` in each
/// name's place, so zero passes here and [`ontology_models`] refuses it.
fn ontology_model_id(text: &str) -> Result<u64, String> {
    text.trim()
        .parse::<u64>()
        .ok()
        .filter(|id| *id <= MAX_ONTOLOGY_MODEL_ID)
        .ok_or_else(|| {
            format!("no ontology model `{text}`; `gz jobs ontology list` shows the names and ids")
        })
}

/// The ontology context a run asks for. The web's default is on, with the
/// server choosing the models (chatPageModel.js `DEFAULT_ONTOLOGY_SCOPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OntologyScope<'a> {
    /// Context from the ontology models the server finds relevant.
    #[default]
    Automatic,
    /// Context from these ontology models only.
    Models(&'a [u64]),
    /// No ontology context.
    Off,
}

/// The fields every run gets, as the web sends them: the permission level,
/// plan mode and ontology context. `ontologyModelIds` goes only when
/// ontology is on and models are picked (useChatStreaming.js `sendMessage`).
pub fn base_fields(
    permission: Permission,
    ontology: OntologyScope,
    plan: bool,
) -> Result<Map<String, Value>> {
    let mut fields = Map::new();
    fields.insert("approvalPolicy".into(), json!(permission.policy()));
    fields.insert("planMode".into(), json!(plan));
    fields.insert("useOntology".into(), json!(ontology != OntologyScope::Off));
    if let OntologyScope::Models(ids) = ontology {
        fields.insert("ontologyModelIds".into(), json!(ontology_models(ids)?));
    }
    Ok(fields)
}

/// Unique ontology model ids in the order given (the server refuses
/// duplicates; the web drops them).
fn ontology_models(ids: &[u64]) -> Result<Vec<u64>> {
    if ids.contains(&0) {
        anyhow::bail!("no ontology model 0; `gz jobs ontology list` shows the names and ids");
    }
    let mut unique: Vec<u64> = Vec::new();
    for id in ids {
        if !unique.contains(id) {
            unique.push(*id);
        }
    }
    if unique.len() > MAX_ONTOLOGY_MODELS {
        anyhow::bail!(
            "--ontology-model names {} models; a chat can use at most {MAX_ONTOLOGY_MODELS}. Pick fewer, or leave the flag out to let the server choose",
            unique.len()
        );
    }
    Ok(unique)
}

/// Replaces the body's model fields with `selection`.
pub fn apply_selection(body: &mut Value, selection: &Selection) {
    if let Value::Object(map) = body {
        for field in MODEL_FIELDS {
            map.remove(field);
        }
    }
    selection.apply_to(body);
}

/// Adds documents to the body, after any it already names, as the web does
/// for a follow-up (useChatStreaming.js: the chat's `documentIds` plus the
/// new uploads, with `useRag`).
pub fn add_documents(body: &mut Value, document_ids: &[String]) {
    if document_ids.is_empty() {
        return;
    }
    let mut ids: Vec<String> = body["docIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_string))
        .collect();
    for id in document_ids {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    body["docIds"] = json!(ids);
    body["useRag"] = json!(true);
}

/// The model a conversation's carried fields name
/// ([`crate::cmd::chat_continue::carried_fields`]); `Ok(None)` when it names
/// none. A Groundzero mode the site no longer offers is an error.
pub fn carried_model(catalog: &Catalog, carried: &Map<String, Value>) -> Result<Option<Model>> {
    let text = |key: &str| carried.get(key).and_then(Value::as_str);
    if let Some(provider) = text("modelProvider").filter(|p| *p != GROUNDZERO_PROVIDER) {
        let name = text("modelConnectionName").unwrap_or_default();
        let listed = catalog
            .connections
            .iter()
            .find(|c| c.provider == provider && c.name == name);
        let connection = listed.cloned().unwrap_or_else(|| LlmConnection {
            provider: provider.to_string(),
            name: name.to_string(),
            model_id: text("modelId").unwrap_or_default().to_string(),
        });
        return Ok(Some(Model::Connection(connection)));
    }
    let Some(mode) = text("groundzeroMode") else {
        return Ok(None);
    };
    match catalog.modes.iter().find(|m| m.value == mode) {
        Some(found) => Ok(Some(Model::Groundzero(found.clone()))),
        None => anyhow::bail!(
            "this chat's model `{mode}` is no longer offered on this site; pick one with --model (list: `gz chat models`)"
        ),
    }
}

/// The site's default model (`defaultGroundzeroMode`).
fn default_model(catalog: &Catalog) -> Result<Model> {
    catalog
        .default_selection()
        .map(|selection| selection.model)
        .context("the chat service named no default model; pick one with --model (list: `gz chat models`)")
}

/// The model and effort to send for `--model`/`--effort`, or `None` when
/// neither was given (the chat's own or the site's default then applies).
/// Without `--effort`, a newly picked model keeps the chat's effort when it
/// offers it, else the site's default effort, else its first (the web's
/// chatPageModel.js `normalizeReasoningForMode`).
pub fn choose_selection(
    catalog: &Catalog,
    model: Option<&str>,
    effort: Option<&str>,
    carried: &Map<String, Value>,
) -> Result<Option<Selection>> {
    let picked = match model {
        Some(wanted) => Some(find_model(catalog, wanted)?),
        None if effort.is_some() => Some(match carried_model(catalog, carried)? {
            Some(model) => model,
            None => default_model(catalog)?,
        }),
        None => None,
    };
    let Some(model) = picked else {
        return Ok(None);
    };
    let offered = model.efforts();
    let effort = match effort {
        Some(wanted) => {
            if !offered.iter().any(|e| e == wanted) {
                anyhow::bail!(
                    "{} offers reasoning effort {}; `{wanted}` is not one of them",
                    model.label(),
                    or_list(&offered)
                );
            }
            Some(wanted.to_string())
        }
        None => {
            let keep = carried.get("reasoningEffort").and_then(Value::as_str);
            [keep, catalog.default_effort.as_deref()]
                .into_iter()
                .flatten()
                .find(|e| offered.iter().any(|o| o == e))
                .map(str::to_string)
                .or_else(|| offered.first().cloned())
        }
    };
    Ok(Some(Selection { model, effort }))
}

fn find_model(catalog: &Catalog, wanted: &str) -> Result<Model> {
    let Some(found) = catalog.resolve(wanted, None) else {
        let names: Vec<String> = catalog.models().iter().map(Model::key).collect();
        anyhow::bail!(
            "no model `{wanted}` on this site. Choose one of: {} (details: `gz chat models`)",
            names.join(", ")
        );
    };
    if let Some(issue) = found.model.setup_issue() {
        anyhow::bail!("{} can't answer yet: {issue}", found.model.label());
    }
    Ok(found.model)
}

/// `low, medium or high`.
fn or_list(items: &[String]) -> String {
    match items {
        [] => "none".to_string(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// Refuses a level the server does not offer instead of silently sending
/// Ask, as the web's pill would.
pub fn check_permission(permission: Permission, capabilities: &Value) -> Result<()> {
    if permission.is_offered(capabilities) {
        return Ok(());
    }
    anyhow::bail!(
        "this site's chat service does not offer the {} permission level; use --permission ask",
        permission.label()
    )
}

/// What the chat takes as attachments (capabilities.py `attachments`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentRules {
    pub types: UploadTypes,
    /// Most documents one run may name (`maxFilesPerRequest`).
    pub max_files: Option<usize>,
    pub max_bytes: u64,
}

impl AttachmentRules {
    pub fn from_capabilities(capabilities: &Value) -> Self {
        let rules = &capabilities["attachments"];
        Self {
            types: UploadTypes::from_capabilities(capabilities),
            max_files: rules["maxFilesPerRequest"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok()),
            max_bytes: rules["maxFileBytes"]
                .as_u64()
                .unwrap_or(attachments::MAX_UPLOAD_BYTES),
        }
    }

    /// Checks every file before anything is uploaded; `already` is how
    /// many documents the chat carries.
    pub fn check(&self, files: &[PathBuf], already: usize) -> Result<()> {
        if let Some(max) = self.max_files {
            if already + files.len() > max {
                anyhow::bail!(
                    "a message can carry at most {max} documents; this one would have {} ({already} already in the chat). Attach fewer, or start a new chat",
                    already + files.len()
                );
            }
        }
        files.iter().try_for_each(|file| self.check_file(file))
    }

    fn check_file(&self, file: &Path) -> Result<()> {
        let meta = std::fs::metadata(file)
            .with_context(|| format!("cannot read --attach {}", file.display()))?;
        if !meta.is_file() {
            anyhow::bail!("--attach {} is not a file", file.display());
        }
        let extension = file
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !self.types.accepts(&extension) {
            anyhow::bail!(
                "the chat does not take .{extension} files ({}); it takes {}",
                file.display(),
                self.types.accepted()
            );
        }
        if meta.len() > self.max_bytes {
            anyhow::bail!(
                "{} is {} bytes; the chat takes files up to {} bytes",
                file.display(),
                meta.len(),
                self.max_bytes
            );
        }
        Ok(())
    }
}

/// Uploads each file through the chat's document flow and returns their
/// document ids, in order.
async fn upload_all(rt: &Runtime, files: &[PathBuf]) -> Result<Vec<String>> {
    let mut ids = Vec::with_capacity(files.len());
    for file in files {
        let reply = attachments::upload(&rt.http, file)
            .await
            .with_context(|| format!("cannot attach {}", file.display()))?;
        ids.push(attachments::document_id(&reply)?);
        if !rt.quiet {
            crate::output::info(&format!("attached {}", file.display()));
        }
    }
    Ok(ids)
}

/// Adds the composer's choices to a `POST /chat/runs` body that already
/// carries the conversation's own fields (`carried`). Everything is checked
/// against the site's catalog before any file is uploaded.
pub async fn apply(
    rt: &Runtime,
    body: &mut Value,
    options: &ComposerArgs,
    carried: &Map<String, Value>,
) -> Result<()> {
    let fields = base_fields(options.permission, options.ontology(), options.plan)?;
    crate::cmd::chat_continue::apply(body, fields);
    if !options.needs_capabilities() {
        return Ok(());
    }
    let capabilities = models::load_capabilities(&rt.http).await?;
    check_permission(options.permission, &capabilities)?;
    if options.picks_a_model() {
        let catalog = load_catalog(&rt.http, &capabilities).await;
        let selection = choose_selection(
            &catalog,
            options.model.as_deref(),
            options.effort.as_deref(),
            carried,
        )?;
        if let Some(selection) = selection {
            apply_selection(body, &selection);
        }
    }
    if options.attach.is_empty() {
        return Ok(());
    }
    let carried_documents = body["docIds"].as_array().map_or(0, Vec::len);
    AttachmentRules::from_capabilities(&capabilities).check(&options.attach, carried_documents)?;
    let ids = upload_all(rt, &options.attach).await?;
    add_documents(body, &ids);
    Ok(())
}

async fn load_catalog(http: &ApiClient, capabilities: &Value) -> Catalog {
    models::catalog_from(capabilities, models::load_connections(http).await)
}

/// The rows of `gz chat models`: every model the composer can pick, its
/// reasoning efforts, and which is the site's default.
pub fn model_rows(catalog: &Catalog) -> Value {
    let rows: Vec<Value> = catalog
        .models()
        .iter()
        .map(|model| {
            let is_default = matches!(model, Model::Groundzero(mode)
                if catalog.default_mode.as_deref() == Some(mode.value.as_str()));
            let (kind, model_id) = match model {
                Model::Groundzero(_) => ("Groundzero".to_string(), None),
                Model::Connection(c) => (
                    format!("connection ({})", c.provider.to_lowercase()),
                    Some(c.model_id.clone()).filter(|id| !id.is_empty()),
                ),
            };
            json!({
                "model": model.key(),
                "label": model.label(),
                "kind": kind,
                "efforts": model.efforts().join(", "),
                "default": is_default,
                "defaultEffort": if is_default { json!(catalog.default_effort) } else { Value::Null },
                "contextWindowTokens": model.context_window(),
                "modelId": model_id,
                "issue": model.setup_issue(),
            })
        })
        .collect();
    json!(rows)
}

/// `gz chat models`: the models and efforts `--model`/`--effort` take.
pub async fn list_models(rt: &Runtime) -> Result<()> {
    let catalog = models::load(&rt.http).await?;
    rt.show_columns(
        &model_rows(&catalog),
        &["model", "label", "kind", "efforts", "default", "issue"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capabilities() -> Value {
        json!({
            "defaultGroundzeroMode": "sonnet",
            "defaultReasoningEffort": "low",
            "groundzeroModes": [
                {"value": "opus", "label": "Claude Opus 5", "reasoningEfforts": ["low", "high", "max"]},
                {"value": "sonnet", "label": "Claude Sonnet 5", "reasoningEfforts": ["low", "medium"]},
                {"value": "deep", "label": "Deep", "reasoningEfforts": ["high", "xhigh"]},
            ],
            "features": {"approvalPolicies": ["ask", "confirm_destructive", "auto"]},
            "attachments": {"maxFilesPerRequest": 2, "maxFileBytes": 10, "extensions": [".pdf", ".txt"]},
        })
    }

    fn catalog() -> Catalog {
        models::catalog_from(
            &capabilities(),
            models::connections_from(&[
                json!({"Name": "team-gpt", "type": "OPENAI", "modelId": "gpt-6"}),
                json!({"Name": "no-model", "type": "OPENAI"}),
            ]),
        )
    }

    fn carried(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn levels_map_to_the_servers_policies() {
        let pairs: Vec<(&str, &str)> = Permission::ALL
            .iter()
            .map(|p| (p.label(), p.policy()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("Ask", "ask"),
                ("Allow", "confirm_destructive"),
                ("Auto", "auto")
            ]
        );
    }

    #[test]
    fn only_offered_levels_pass_and_cycle() {
        let old = json!({"features": {}});
        assert!(check_permission(Permission::Ask, &old).is_ok());
        let refused = check_permission(Permission::Auto, &old)
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("does not offer the Auto permission level"),
            "{refused}"
        );
        assert_eq!(Permission::Ask.next_offered(&old), Permission::Ask);
        let partial = json!({"features": {"approvalPolicies": ["ask", "auto"]}});
        assert_eq!(Permission::Ask.next_offered(&partial), Permission::Auto);
        assert_eq!(Permission::Auto.next_offered(&partial), Permission::Ask);
        assert_eq!(
            Permission::Ask.next_offered(&capabilities()),
            Permission::Allow
        );
    }

    #[test]
    fn base_fields_match_the_web_payload() {
        assert_eq!(
            Value::Object(base_fields(Permission::Allow, OntologyScope::Off, false).unwrap()),
            json!({"approvalPolicy": "confirm_destructive", "planMode": false, "useOntology": false})
        );
        assert_eq!(
            Value::Object(base_fields(Permission::Ask, OntologyScope::Automatic, true).unwrap()),
            json!({"approvalPolicy": "ask", "planMode": true, "useOntology": true})
        );
        assert_eq!(
            Value::Object(
                base_fields(Permission::Auto, OntologyScope::Models(&[7, 3, 7]), false).unwrap()
            ),
            json!({"approvalPolicy": "auto", "planMode": false, "useOntology": true, "ontologyModelIds": [7, 3]})
        );
        let many: Vec<u64> = (1..=21).collect();
        assert!(base_fields(Permission::Ask, OntologyScope::Models(&many), false).is_err());
        assert!(base_fields(Permission::Ask, OntologyScope::Models(&[0]), false).is_err());
    }

    #[test]
    fn a_picked_model_keeps_a_supported_effort_or_takes_the_default() {
        let c = catalog();
        let none = Map::new();
        let pick = |model, effort, carried: &Map<String, Value>| {
            choose_selection(&c, model, effort, carried)
                .unwrap()
                .unwrap()
        };
        let opus = pick(Some("Claude Opus 5"), None, &none);
        assert_eq!(
            (opus.model.key(), opus.effort.as_deref()),
            ("opus".into(), Some("low"))
        );
        let kept = pick(
            Some("opus"),
            None,
            &carried(json!({"reasoningEffort": "max"})),
        );
        assert_eq!(kept.effort.as_deref(), Some("max"));
        let first = pick(Some("deep"), None, &none);
        assert_eq!(first.effort.as_deref(), Some("high"));
        let connection = pick(Some("team-gpt"), Some("xhigh"), &none);
        let mut body = json!({"groundzeroMode": "opus", "reasoningEffort": "low"});
        apply_selection(&mut body, &connection);
        assert_eq!(
            body,
            json!({"modelProvider": "OPENAI", "modelConnectionName": "team-gpt", "modelId": "gpt-6", "reasoningEffort": "xhigh"})
        );
    }

    #[test]
    fn an_effort_alone_applies_to_the_chats_model_or_the_default() {
        let c = catalog();
        let chat = carried(json!({"groundzeroMode": "opus", "reasoningEffort": "low"}));
        let picked = choose_selection(&c, None, Some("max"), &chat)
            .unwrap()
            .unwrap();
        assert_eq!(picked.model.key(), "opus");
        let fresh = choose_selection(&c, None, Some("medium"), &Map::new())
            .unwrap()
            .unwrap();
        assert_eq!(
            (fresh.model.key(), fresh.effort.as_deref()),
            ("sonnet".into(), Some("medium"))
        );
        let wrong = choose_selection(&c, None, Some("max"), &Map::new())
            .unwrap_err()
            .to_string();
        assert_eq!(
            wrong,
            "Claude Sonnet 5 offers reasoning effort low or medium; `max` is not one of them"
        );
        let gone = carried(json!({"groundzeroMode": "retired"}));
        assert!(choose_selection(&c, None, Some("low"), &gone)
            .unwrap_err()
            .to_string()
            .contains("`retired` is no longer offered"));
        assert!(choose_selection(&c, None, None, &chat).unwrap().is_none());
    }

    #[test]
    fn unknown_or_unusable_models_are_refused_with_the_choices() {
        let c = catalog();
        let unknown = choose_selection(&c, Some("gpt-9"), None, &Map::new())
            .unwrap_err()
            .to_string();
        assert!(unknown.contains("no model `gpt-9`"), "{unknown}");
        assert!(
            unknown.contains("opus, sonnet, deep, conn:OPENAI:no-model, conn:OPENAI:team-gpt"),
            "{unknown}"
        );
        let unusable = choose_selection(&c, Some("no-model"), None, &Map::new())
            .unwrap_err()
            .to_string();
        assert!(
            unusable.contains("Edit no-model and add its model."),
            "{unusable}"
        );
    }

    #[test]
    fn documents_add_to_the_chats_own() {
        let mut body = json!({"docIds": ["d1"], "useRag": true});
        add_documents(&mut body, &["d2".into(), "d1".into()]);
        assert_eq!(body, json!({"docIds": ["d1", "d2"], "useRag": true}));
        let mut fresh = json!({"useRag": false});
        add_documents(&mut fresh, &[]);
        assert_eq!(fresh, json!({"useRag": false}));
    }

    #[test]
    fn attachments_are_checked_before_upload() {
        let dir = std::env::temp_dir().join(format!("gz-compose-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("a.PDF");
        std::fs::write(&small, "12345").unwrap();
        let big = dir.join("b.txt");
        std::fs::write(&big, "0123456789ab").unwrap();
        let script = dir.join("c.sh");
        std::fs::write(&script, "x").unwrap();
        let rules = AttachmentRules::from_capabilities(&capabilities());
        assert!(rules.check(std::slice::from_ref(&small), 1).is_ok());
        let too_many = rules
            .check(&[small.clone(), small.clone()], 1)
            .unwrap_err()
            .to_string();
        assert!(too_many.contains("at most 2 documents"), "{too_many}");
        let too_big = rules.check(&[big], 0).unwrap_err().to_string();
        assert!(too_big.contains("up to 10 bytes"), "{too_big}");
        let wrong_type = rules.check(&[script], 0).unwrap_err().to_string();
        assert!(
            wrong_type.contains("does not take .sh files"),
            "{wrong_type}"
        );
        assert!(wrong_type.contains("it takes pdf, txt"), "{wrong_type}");
        assert!(rules.check(&[dir.join("missing.pdf")], 0).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_rows_mark_the_default_and_list_efforts() {
        let rows = model_rows(&catalog());
        assert_eq!(rows[1]["model"], "sonnet");
        assert_eq!(rows[1]["default"], true);
        assert_eq!(rows[1]["defaultEffort"], "low");
        assert_eq!(rows[0]["efforts"], "low, high, max");
        assert_eq!(rows[4]["model"], "conn:OPENAI:team-gpt");
        assert_eq!(rows[4]["modelId"], "gpt-6");
        assert_eq!(rows[3]["issue"], "Edit no-model and add its model.");
    }
}
