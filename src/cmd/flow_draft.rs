//! `gz flows draft`, `gz flows versions` and `gz flows cost`: a flow's draft
//! as a YAML or JSON file, its problems, test pins, published versions and
//! what a change costs (flowUtils.js `getFlow`, `saveFlowDraft`,
//! `pinTestSample`, `publishFlow`, `setFlowLiveVersion`,
//! `estimateFlowChangeCost`; api.py `save_draft`, `validate_draft`, ...).
//!
//! Every save names the revision it started from (`expectedRevision`), so a
//! save over someone else's is refused (409 `DraftChanged`). A pulled file
//! records its revision in its first line, which `push` reads back.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{FlowDraftAction, FlowVersionsAction};
use crate::cmd::flow_api::{self, flow_path, money, problem_lines, SVC};
use crate::cmd::flows::print_problems;
use crate::cmd::{confirm, seg, Runtime};
use crate::code_ui::external_editor::EditorCommand;
use crate::output::{self, OutputFormat};

const HEADER_PREFIX: &str = "# gz flow draft";
/// Keys of the draft the engine reads (flows/definition.py) and the canvas
/// groups the web app keeps; anything else is kept as layout, unread.
const DRAFT_KEYS: &[&str] = &[
    "steps",
    "wires",
    "parameters",
    "runAs",
    "limits",
    "testPins",
    "groups",
];
const DRAFT_CHANGED: &str = "DraftChanged";

/// A draft read from a file, with the flow and revision its header records.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftFile {
    pub document: Value,
    pub flow: Option<i64>,
    pub revision: Option<i64>,
}

/// Reads a draft from YAML or JSON (by extension, else whichever parses);
/// `-` reads stdin.
pub fn load(path: &str) -> Result<DraftFile> {
    let text = if path == "-" {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
            .context("cannot read the draft from stdin")?;
        text
    } else {
        std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?
    };
    parse(path, &text)
}

pub fn parse(path: &str, text: &str) -> Result<DraftFile> {
    let lower = path.to_ascii_lowercase();
    let document: Value = if lower.ends_with(".json") {
        serde_json::from_str(text).with_context(|| format!("{path} is not valid JSON"))?
    } else {
        serde_yaml::from_str(text).with_context(|| format!("{path} is not valid YAML or JSON"))?
    };
    if !document.is_object() {
        bail!("{path} must hold a draft object (steps, wires, parameters, …); see gz flows draft --help");
    }
    let (flow, revision) = header_of(text);
    Ok(DraftFile {
        document,
        flow,
        revision,
    })
}

/// `# gz flow draft · flow 12 · revision 3` → (12, 3).
fn header_of(text: &str) -> (Option<i64>, Option<i64>) {
    let Some(header) = text.lines().next().filter(|l| l.starts_with(HEADER_PREFIX)) else {
        return (None, None);
    };
    let number_after = |word: &str| {
        header
            .split('·')
            .map(str::trim)
            .find_map(|part| part.strip_prefix(word)?.trim().parse::<i64>().ok())
    };
    (number_after("flow "), number_after("revision "))
}

fn header(flow: i64, revision: i64) -> String {
    format!("{HEADER_PREFIX} · flow {flow} · revision {revision}")
}

/// The draft as YAML, with the header line when it belongs to a saved flow.
pub fn draft_text(draft: &Value, saved: Option<(i64, i64)>) -> Result<String> {
    let body = serde_yaml::to_string(draft).context("cannot write the draft as YAML")?;
    Ok(match saved {
        Some((flow, revision)) => format!(
            "{}\n# Save it with: gz flows draft push {flow} -f <this file>\n{body}",
            header(flow, revision)
        ),
        None => body,
    })
}

/// Writes a new file, refusing to overwrite one unless `force`.
pub fn write_new_file(path: &str, text: &str, force: bool) -> Result<()> {
    if Path::new(path).exists() && !force {
        bail!("{path} already exists; pass --force to overwrite it");
    }
    std::fs::write(path, text).with_context(|| format!("cannot write {path}"))
}

/// Top-level keys the engine does not read: likely typos, kept as layout.
fn unread_keys(draft: &Value) -> Vec<String> {
    draft
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .filter(|key| !DRAFT_KEYS.contains(&key.as_str()))
        .cloned()
        .collect()
}

fn warn_unread_keys(draft: &Value) {
    let unread = unread_keys(draft);
    if !unread.is_empty() {
        output::warn(&format!(
            "kept as layout and not read by the engine: {} (the engine reads {})",
            unread.join(", "),
            DRAFT_KEYS.join(", ")
        ));
    }
}

pub async fn draft(rt: &Runtime, action: &FlowDraftAction) -> Result<()> {
    match action {
        FlowDraftAction::Pull { flow, file, force } => {
            pull(rt, *flow, file.as_deref(), *force).await
        }
        FlowDraftAction::Push {
            flow,
            file,
            revision,
            force,
        } => push(rt, *flow, file, *revision, *force).await,
        FlowDraftAction::Edit { flow } => edit(rt, *flow).await,
        FlowDraftAction::Validate { flow, file } => match (flow, file) {
            (_, Some(file)) => validate_file(rt, file).await,
            (Some(flow), None) => validate_saved(rt, *flow).await,
            (None, None) => bail!("give a flow id or --file"),
        },
        FlowDraftAction::Pin {
            flow,
            step,
            from_run,
        } => pin(rt, *flow, step, from_run).await,
        FlowDraftAction::Unpin { flow, step } => unpin(rt, *flow, step).await,
    }
}

async fn read_flow(rt: &Runtime, flow: i64) -> Result<Value> {
    flow_api::get(rt, &flow_path(flow, ""), &[]).await
}

fn revision_of(found: &Value) -> Result<i64> {
    found["draftRevision"]
        .as_i64()
        .context("the flow service returned no draftRevision")
}

async fn pull(rt: &Runtime, flow: i64, file: Option<&str>, force: bool) -> Result<()> {
    let found = read_flow(rt, flow).await?;
    let revision = revision_of(&found)?;
    let text = draft_text(&found["draft"], Some((flow, revision)))?;
    let default_path = format!("flow-{flow}.yaml");
    let path = file.unwrap_or(&default_path);
    if path == "-" {
        print!("{text}");
        return Ok(());
    }
    write_new_file(path, &text, force)?;
    output::success(&format!(
        "wrote flow {flow}'s draft (revision {revision}) to {path}"
    ));
    print_problems(&found["problems"]);
    output::info(&format!(
        "save your changes: gz flows draft push {flow} -f {path}"
    ));
    Ok(())
}

/// The revision a push starts from: `--revision`, the file's header, or
/// with `--force` whatever is saved now.
async fn base_revision(
    rt: &Runtime,
    flow: i64,
    file: &DraftFile,
    revision: Option<i64>,
    force: bool,
) -> Result<i64> {
    if let Some(revision) = revision {
        return Ok(revision);
    }
    if force {
        return revision_of(&read_flow(rt, flow).await?);
    }
    if let Some(other) = file.flow.filter(|other| *other != flow) {
        bail!("this file was pulled from flow {other}, not flow {flow}; push it to {other}, or pass --force to save it to {flow}");
    }
    file.revision.with_context(|| {
        format!(
            "this file does not say which revision it started from; pass --revision N \
             (gz flows get {flow} shows it), or --force to save over whatever is saved"
        )
    })
}

async fn push(
    rt: &Runtime,
    flow: i64,
    path: &str,
    revision: Option<i64>,
    force: bool,
) -> Result<()> {
    let file = load(path)?;
    warn_unread_keys(&file.document);
    let expected = base_revision(rt, flow, &file, revision, force).await?;
    let saved = save(rt, flow, expected, &file.document).await?;
    let new_revision = revision_of(&saved)?;
    if path != "-" && file.revision.is_some() {
        rewrite_header(path, flow, new_revision)?;
    }
    report_saved(rt, flow, saved, new_revision)
}

async fn save(rt: &Runtime, flow: i64, expected: i64, draft: &Value) -> Result<Value> {
    let body = json!({"expectedRevision": expected, "draft": draft});
    flow_api::send(rt, Method::PUT, &flow_path(flow, "/draft"), Some(body)).await
}

fn report_saved(rt: &Runtime, flow: i64, saved: Value, revision: i64) -> Result<()> {
    if rt.format != OutputFormat::Table {
        return output::print_value(&saved, rt.format, rt.limit);
    }
    output::success(&format!("saved flow {flow}'s draft as revision {revision}"));
    print_problems(&saved["problems"]);
    output::info(&format!(
        "test it: gz flows run {flow} --test · publish: gz flows versions publish {flow}"
    ));
    Ok(())
}

/// Moves a pushed file's header to the revision just saved, so the next
/// push from it starts from there.
fn rewrite_header(path: &str, flow: i64, revision: i64) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
    let Some((_, rest)) = text.split_once('\n') else {
        return Ok(());
    };
    std::fs::write(path, format!("{}\n{rest}", header(flow, revision)))
        .with_context(|| format!("saved, but cannot update {path}'s header to revision {revision}"))
}

/// Pulls the draft into a temporary file, opens the user's editor on it,
/// shows the edited draft's problems and saves it. A refused save keeps the
/// file and says how to save it.
async fn edit(rt: &Runtime, flow: i64) -> Result<()> {
    let found = read_flow(rt, flow).await?;
    let revision = revision_of(&found)?;
    let original = draft_text(&found["draft"], Some((flow, revision)))?;
    let path = edit_path(flow);
    std::fs::write(&path, &original).with_context(|| format!("cannot write {}", path.display()))?;
    EditorCommand::from_env().run(&path).await?;
    let edited = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    if edited == original {
        std::fs::remove_file(&path).ok();
        output::info("no changes; nothing saved");
        return Ok(());
    }
    let shown = path.display().to_string();
    let file = parse(&shown, &edited).with_context(|| {
        format!("your edit is kept in {shown}; fix it and save it with gz flows draft push {flow} -f {shown}")
    })?;
    warn_unread_keys(&file.document);
    let body = json!({"expectedRevision": revision, "draft": file.document});
    let answer = rt
        .http
        .request_json_coded(
            SVC,
            Method::PUT,
            &flow_path(flow, "/draft"),
            &[],
            Some(body),
            &[409, 422],
        )
        .await?;
    match answer {
        Ok(saved) => {
            std::fs::remove_file(&path).ok();
            let new_revision = revision_of(&saved)?;
            report_saved(rt, flow, saved, new_revision)
        }
        Err(refusal) if refusal.code == DRAFT_CHANGED => bail!(
            "{}\nyour edit is kept in {shown}; save it over the other change with \
             gz flows draft push {flow} -f {shown} --force, or pull again and redo it",
            refusal.message
        ),
        Err(refusal) => Err(
            flow_api::refusal_error(&refusal, &flow_path(flow, "/draft"))
                .context(format!("your edit is kept in {shown}")),
        ),
    }
}

fn edit_path(flow: i64) -> PathBuf {
    std::env::temp_dir().join(format!("gz-flow-{flow}-{}.yaml", crate::cmd::new_uuid()))
}

async fn validate_file(rt: &Runtime, path: &str) -> Result<()> {
    let file = load(path)?;
    warn_unread_keys(&file.document);
    let body = json!({"draft": file.document});
    let answer = flow_api::send(rt, Method::POST, "/flow-drafts/validate", Some(body)).await?;
    report_validation(rt, path, answer)
}

async fn validate_saved(rt: &Runtime, flow: i64) -> Result<()> {
    let found = read_flow(rt, flow).await?;
    let problems = found["problems"].clone();
    let answer = json!({
        "isValid": problems.as_array().is_none_or(Vec::is_empty),
        "problems": problems,
    });
    report_validation(rt, &format!("flow {flow}'s draft"), answer)
}

/// Prints the problems and fails when there are any, so scripts can gate on it.
fn report_validation(rt: &Runtime, what: &str, answer: Value) -> Result<()> {
    let lines = problem_lines(&answer["problems"]);
    if rt.format != OutputFormat::Table {
        output::print_value(&answer, rt.format, rt.limit)?;
    } else if lines.is_empty() {
        output::success(&format!("{what} has no problems"));
    }
    if lines.is_empty() {
        return Ok(());
    }
    let listed: Vec<String> = lines.iter().map(|line| format!("  · {line}")).collect();
    bail!(
        "{what} has {} problem{}:\n{}",
        lines.len(),
        if lines.len() == 1 { "" } else { "s" },
        listed.join("\n")
    )
}

async fn pin(rt: &Runtime, flow: i64, step: &str, run: &str) -> Result<()> {
    let revision = revision_of(&read_flow(rt, flow).await?)?;
    let body = json!({"expectedRevision": revision, "fromRunId": run});
    let path = flow_path(flow, &format!("/draft/test-pins/{}", seg(step)));
    let pinned = flow_api::send(rt, Method::PUT, &path, Some(body)).await?;
    flow_api::done(
        rt,
        &format!("step {step} keeps its output from run {run}; draft tests use it instead of running the step"),
        pinned,
    )
}

async fn unpin(rt: &Runtime, flow: i64, step: &str) -> Result<()> {
    let revision = revision_of(&read_flow(rt, flow).await?)?;
    let path = flow_path(flow, &format!("/draft/test-pins/{}", seg(step)));
    let query = [("expectedRevision".to_string(), revision.to_string())];
    let unpinned = flow_api::call(rt, Method::DELETE, &path, &query, None).await?;
    flow_api::done(rt, &format!("step {step} is no longer pinned"), unpinned)
}

pub async fn versions(rt: &Runtime, action: &FlowVersionsAction) -> Result<()> {
    match action {
        FlowVersionsAction::List { flow } => {
            let listed = flow_api::get(rt, &flow_path(*flow, "/versions"), &[]).await?;
            if rt.format == OutputFormat::Table
                && listed["items"].as_array().is_none_or(Vec::is_empty)
            {
                output::info(&format!(
                    "flow {flow} has no published version · gz flows versions publish {flow}"
                ));
                return Ok(());
            }
            rt.show_columns(
                &listed,
                &["version", "isLive", "note", "publishedBy", "publishedAt"],
            )
        }
        FlowVersionsAction::Show { flow, version } => show_version(rt, *flow, *version).await,
        FlowVersionsAction::Publish { flow, note, yes } => {
            publish(rt, *flow, note.as_deref(), *yes).await
        }
        FlowVersionsAction::SetLive { flow, version, yes } => {
            confirm(
                *yes,
                &format!("Make version {version} of flow {flow} the live one? Its triggers run it from now on"),
            )?;
            let body = json!({"version": version});
            let changed = flow_api::send(
                rt,
                Method::PUT,
                &flow_path(*flow, "/live-version"),
                Some(body),
            )
            .await?;
            flow_api::done(
                rt,
                &format!("version {version} of flow {flow} is live"),
                changed,
            )
        }
    }
}

async fn show_version(rt: &Runtime, flow: i64, version: i64) -> Result<()> {
    let found = flow_api::get(rt, &flow_path(flow, &format!("/versions/{version}")), &[]).await?;
    if rt.format != OutputFormat::Table {
        return rt.show(found).await;
    }
    let definition = &found["definition"];
    let wires = json!(definition["wires"].as_array().map_or(0, Vec::len));
    println!("flow {flow} · version {version}");
    flow_api::record(&[
        ("note", &found["note"]),
        ("published by", &found["publishedBy"]),
        ("published at", &found["publishedAt"]),
        ("runs as", &definition["runAs"]["connection"]),
        ("spend cap (USD)", &definition["limits"]["spendUsd"]),
        ("wires", &wires),
    ]);
    let steps: Vec<Value> = definition["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| json!({"id": step["id"], "kind": step["kind"], "title": step["title"]}))
        .collect();
    flow_api::table(rt, steps, &["id", "kind", "title"])?;
    output::info(&format!(
        "the whole definition: gz flows versions show {flow} {version} -o yaml"
    ));
    Ok(())
}

/// Publishes the saved draft; its problems are listed before anything is asked.
async fn publish(rt: &Runtime, flow: i64, note: Option<&str>, yes: bool) -> Result<()> {
    let found = read_flow(rt, flow).await?;
    let revision = revision_of(&found)?;
    let problems = problem_lines(&found["problems"]);
    if !problems.is_empty() {
        let listed: Vec<String> = problems.iter().map(|line| format!("  · {line}")).collect();
        bail!(
            "flow {flow}'s draft can't publish yet:\n{}\nnext: fix them (gz flows draft edit {flow}) and publish again",
            listed.join("\n")
        );
    }
    confirm(
        yes,
        &format!("Publish revision {revision} of flow {flow}'s draft as its live version? Its triggers run it from now on"),
    )?;
    let mut body = json!({"expectedRevision": revision});
    if let Some(note) = note {
        body["note"] = json!(note);
    }
    let published =
        flow_api::send(rt, Method::POST, &flow_path(flow, "/versions"), Some(body)).await?;
    let version = published["version"].as_i64().unwrap_or_default();
    flow_api::done(
        rt,
        &format!(
            "published flow {flow} version {version}; it is live · run it: gz flows run {flow}"
        ),
        published,
    )
}

/// `gz flows cost`: a run's cost, live version against the draft.
pub async fn cost(rt: &Runtime, flow: i64, file: Option<&str>) -> Result<()> {
    let body = match file {
        Some(path) => json!({"draft": load(path)?.document}),
        None => json!({}),
    };
    let estimate = flow_api::send(
        rt,
        Method::POST,
        &flow_path(flow, "/cost-estimate"),
        Some(body),
    )
    .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(estimate).await;
    }
    println!("{}", estimate["label"].as_str().unwrap_or("estimate"));
    let per_run = |side: &Value| match &side["perRunUsd"] {
        Value::Null if side.is_null() => "—".to_string(),
        Value::Null => format!(
            "at least {} a run; {} step(s) have no price yet",
            money(&side["knownUsd"]).unwrap_or_default(),
            side["unpricedSteps"]
        ),
        value => format!("{} a run", money(value).unwrap_or_default()),
    };
    let live = &estimate["live"];
    if !live.is_null() {
        println!("  live v{}  {}", live["version"], per_run(live));
    }
    println!("  draft     {}", per_run(&estimate["draft"]));
    if let Some(difference) = money(&estimate["differenceUsd"]) {
        println!("  change    {difference}");
    }
    let rows: Vec<Value> = estimate["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| {
            json!({
                "step": step["stepKey"],
                "kind": step["kind"],
                "change": step["change"],
                "live": money(&step["live"]["perRunUsd"]),
                "draft": money(&step["draft"]["perRunUsd"]),
                "difference": money(&step["differenceUsd"]),
                "basis": step["draft"]["basis"].as_str().or(step["live"]["basis"].as_str()),
            })
        })
        .collect();
    flow_api::table(
        rt,
        rows,
        &[
            "step",
            "kind",
            "change",
            "live",
            "draft",
            "difference",
            "basis",
        ],
    )?;
    output::info(&format!(
        "from the last {} finished real runs, at ${}/hour of compute",
        estimate["runsConsidered"], estimate["computeUsdPerHour"]
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pulled_file_round_trips_with_its_flow_and_revision() {
        let draft = json!({"steps": [{"id": "a", "kind": "manual_trigger"}], "wires": []});
        let text = draft_text(&draft, Some((12, 3))).unwrap();
        assert!(
            text.starts_with("# gz flow draft · flow 12 · revision 3\n"),
            "{text}"
        );
        let read = parse("flow-12.yaml", &text).unwrap();
        assert_eq!(read.document, draft);
        assert_eq!((read.flow, read.revision), (Some(12), Some(3)));
    }

    #[test]
    fn json_and_headerless_files_have_no_revision() {
        let read = parse("d.json", r#"{"steps": []}"#).unwrap();
        assert_eq!((read.flow, read.revision), (None, None));
        assert!(parse("d.json", "[1]").is_err());
        assert!(parse("d.yaml", "steps: [").is_err());
    }

    #[test]
    fn unread_keys_are_the_ones_the_engine_ignores() {
        let draft = json!({"steps": [], "limits": {}, "groups": [], "step": [], "viewport": {}});
        assert_eq!(
            unread_keys(&draft),
            vec!["step".to_string(), "viewport".to_string()]
        );
    }

    #[test]
    fn the_header_moves_to_the_saved_revision() {
        let path = std::env::temp_dir().join(format!("gz-flow-header-{}.yaml", std::process::id()));
        let text = draft_text(&json!({"steps": []}), Some((4, 1))).unwrap();
        std::fs::write(&path, text).unwrap();
        rewrite_header(path.to_str().unwrap(), 4, 2).unwrap();
        let read = load(path.to_str().unwrap()).unwrap();
        assert_eq!(read.revision, Some(2));
        assert_eq!(read.document, json!({"steps": []}));
        std::fs::remove_file(path).ok();
    }
}
