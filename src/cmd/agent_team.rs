//! Team agents (`gz agents team`): an orchestrator over member agents, or
//! a swarm whose members hand off to each other.
//!
//! Contract (agent builder `origin/main`, schemas.py ~208-259):
//! - `team: {mode: orchestrator|swarm, members: [{agentId, alias,
//!   description}] (1 or more), entry?: alias (swarm only, a member),
//!   limits: {maxHandoffs 1-300, maxSteps 1-300, timeoutSeconds 30-604800 or
//!   null}}`. Aliases match `^[a-z][a-z0-9_]{0,39}$` and, like agent ids,
//!   appear once; descriptions are at most 500 characters. `extra=forbid`,
//!   so the `ignoredFields` a read returns is never sent back.
//! - Create: `POST /v1/agents` with a client-made `id`, `name`,
//!   `instructions` and `team`, tagged with its project as the web's team
//!   builder does (create/useBuilderActions.js `save`, agentForm.js
//!   `agentPayload`, delegationModel.js `teamPayload`).
//! - Change: `PATCH /v1/agents/{id}` with the whole `team` and the
//!   `expectedVersion` it was read at, so a concurrent edit is refused (409).
//! - An agent has sub-agents or a team, never both: a PATCH leaving both
//!   set is refused with 400 `SubAgentModeConflict` (services/agents.py
//!   `_patched_delegation`).

use anyhow::{bail, Context, Result};
use regex::Regex;
use reqwest::Method;
use serde_json::{json, Value};

use crate::cli::{AgentTeamAction, TeamLimitArgs, TeamMode};
use crate::cmd::{new_uuid, read_text_arg, seg, Runtime};
use crate::output::{self, OutputFormat};
use crate::resolve::lookup::{Candidate, Catalog};
use crate::resolve::pick::{self, Lookup};
use crate::resolve::{looks_like_uuid, Kind};

const AGENTS: &str = "agents";
const ALIAS_PATTERN: &str = r"^[a-z][a-z0-9_]{0,39}$";
const NAME_PATTERN: &str = r"^[A-Za-z][A-Za-z0-9_-]{0,99}$";
const MAX_DESCRIPTION_CHARS: usize = 500;
const MAX_INSTRUCTIONS_CHARS: usize = 100_000;
/// What the web's agent builder records as an agent's source.
const SOURCE: &str = "ground-zero-agent-builder";

/// `gz agents team …`.
pub async fn run(rt: &Runtime, action: &AgentTeamAction) -> Result<()> {
    match action {
        AgentTeamAction::Create {
            project,
            name,
            mode,
            members,
            instructions,
            description,
            model,
            entry,
            limits,
        } => {
            let spec = CreateSpec {
                project: *project,
                name,
                mode: *mode,
                members,
                instructions: &read_text_arg(instructions)?,
                description: description.as_deref(),
                model: model.as_deref(),
                entry: entry.as_deref(),
                limits,
            };
            create(rt, &spec).await
        }
        AgentTeamAction::Show { id } => show(rt, id).await,
        AgentTeamAction::AddMember {
            id,
            agent,
            alias,
            description,
        } => {
            let member = Member {
                agent_id: agent.clone(),
                alias: alias.clone(),
                description: description.clone().unwrap_or_default(),
            };
            edit(rt, id, |team| team.add_member(id, member)).await
        }
        AgentTeamAction::RemoveMember { id, member } => {
            edit(rt, id, |team| team.remove_member(member)).await
        }
        AgentTeamAction::SetMode { id, mode, entry } => {
            edit(rt, id, |team| team.set_mode(*mode, entry.as_deref())).await
        }
        AgentTeamAction::SetEntry { id, alias } => edit(rt, id, |team| team.set_entry(alias)).await,
        AgentTeamAction::SetLimits { id, limits } => {
            if limits.is_empty() {
                bail!(
                    "say which limit to change: --max-handoffs, --max-steps, --timeout-seconds or --no-timeout"
                );
            }
            edit(rt, id, |team| team.set_limits(limits)).await
        }
    }
}

/// `gz agents add-sub-agent`/`remove-sub-agent` on a team agent: the
/// server would refuse the PATCH (`SubAgentModeConflict`), so say why and
/// what to use instead.
pub fn refuse_sub_agents_on_team(id: &str, agent: &Value) -> Result<()> {
    let Some(mode) = agent["team"]["mode"].as_str() else {
        return Ok(());
    };
    bail!(
        "agent {id} is a team ({mode}): a team delegates to its members, and an agent can have \
         sub-agents or a team, not both.\n\
         Change its members with: gz agents team add-member {id} <agent> --alias <name>\n\
         or: gz agents team remove-member {id} <alias>   (see them: gz agents team show {id})"
    )
}

/// One team member as the API stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    agent_id: String,
    alias: String,
    description: String,
}

impl Member {
    fn from_value(value: &Value) -> Self {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
        Self {
            agent_id: text("agentId"),
            alias: text("alias"),
            description: text("description"),
        }
    }

    fn to_value(&self) -> Value {
        json!({"agentId": self.agent_id, "alias": self.alias, "description": self.description})
    }
}

/// Team run limits; `None` leaves maxHandoffs/maxSteps to the server's
/// default and means no time limit for timeoutSeconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    max_handoffs: Option<u64>,
    max_steps: Option<u64>,
    timeout_seconds: Option<u64>,
}

impl Limits {
    fn from_value(value: &Value) -> Self {
        Self {
            max_handoffs: value["maxHandoffs"].as_u64(),
            max_steps: value["maxSteps"].as_u64(),
            timeout_seconds: value["timeoutSeconds"].as_u64(),
        }
    }

    /// The web's `limitsPayload`: unset counts are left out, an unset
    /// timeout is sent as null.
    fn to_value(self) -> Value {
        let mut limits = json!({"timeoutSeconds": self.timeout_seconds});
        if let Some(n) = self.max_handoffs {
            limits["maxHandoffs"] = json!(n);
        }
        if let Some(n) = self.max_steps {
            limits["maxSteps"] = json!(n);
        }
        limits
    }

    fn apply(&mut self, args: &TeamLimitArgs) {
        if let Some(n) = args.max_handoffs {
            self.max_handoffs = Some(n.into());
        }
        if let Some(n) = args.max_steps {
            self.max_steps = Some(n.into());
        }
        if let Some(n) = args.timeout_seconds {
            self.timeout_seconds = Some(n.into());
        }
        if args.no_timeout {
            self.timeout_seconds = None;
        }
    }
}

impl TeamLimitArgs {
    fn is_empty(&self) -> bool {
        self.max_handoffs.is_none()
            && self.max_steps.is_none()
            && self.timeout_seconds.is_none()
            && !self.no_timeout
    }
}

/// A team as the API reads and writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Team {
    mode: TeamMode,
    members: Vec<Member>,
    entry: Option<String>,
    limits: Limits,
}

impl Team {
    /// The agent's team, or why it has none.
    fn of_agent(id: &str, agent: &Value) -> Result<Self> {
        let team = &agent["team"];
        let mode = match team["mode"].as_str() {
            Some("orchestrator") => TeamMode::Orchestrator,
            Some("swarm") => TeamMode::Swarm,
            Some(other) => bail!("agent {id} has a team mode gz does not know: {other}"),
            None => bail!(
                "agent {id} is not a team agent. Create one with: gz agents team create … \
                 (an agent that calls others as tools uses: gz agents add-sub-agent)"
            ),
        };
        Ok(Self {
            mode,
            members: team["members"]
                .as_array()
                .into_iter()
                .flatten()
                .map(Member::from_value)
                .collect(),
            entry: team["entry"].as_str().map(str::to_string),
            limits: Limits::from_value(&team["limits"]),
        })
    }

    /// The `team` field for a create or PATCH (delegationModel.js
    /// `teamPayload`): `entry` only for a swarm, which the API requires.
    fn to_value(&self) -> Value {
        let mut team = json!({
            "mode": self.mode.as_str(),
            "members": self.members.iter().map(Member::to_value).collect::<Vec<_>>(),
            "limits": self.limits.to_value(),
        });
        if let (TeamMode::Swarm, Some(entry)) = (self.mode, &self.entry) {
            team["entry"] = json!(entry);
        }
        team
    }

    /// The checks the API makes, so a mistake is named before a request.
    fn validate(&self, team_id: Option<&str>) -> Result<()> {
        if self.members.is_empty() {
            bail!("a team needs at least one member");
        }
        let pattern = Regex::new(ALIAS_PATTERN).expect("the alias pattern is valid");
        for (at, member) in self.members.iter().enumerate() {
            let alias = &member.alias;
            if !pattern.is_match(alias) {
                bail!(
                    "alias '{alias}' must start with a lowercase letter and use only lowercase \
                     letters, digits and _ (up to 40)"
                );
            }
            if member.description.chars().count() > MAX_DESCRIPTION_CHARS {
                bail!("the description of {alias} is over {MAX_DESCRIPTION_CHARS} characters");
            }
            if team_id == Some(member.agent_id.as_str()) {
                bail!("a team can't be its own member");
            }
            let earlier = &self.members[..at];
            if earlier.iter().any(|m| m.alias == *alias) {
                bail!("two members are called {alias}; each alias must be unique");
            }
            if earlier.iter().any(|m| m.agent_id == member.agent_id) {
                bail!("agent {} is in the team twice", member.agent_id);
            }
        }
        if self.mode == TeamMode::Swarm {
            if let Some(entry) = &self.entry {
                self.member_at(entry)
                    .with_context(|| format!("the entry member {entry} is not in the team"))?;
            }
        }
        Ok(())
    }

    fn member_at(&self, key: &str) -> Option<usize> {
        self.members
            .iter()
            .position(|m| m.alias == key || m.agent_id == key)
    }

    fn aliases(&self) -> String {
        self.members
            .iter()
            .map(|m| m.alias.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// A swarm starts with its entry member; without one, the first.
    fn settle_entry(&mut self) {
        if self.mode != TeamMode::Swarm {
            self.entry = None;
            return;
        }
        let kept = self
            .entry
            .as_deref()
            .is_some_and(|entry| self.members.iter().any(|m| m.alias == entry));
        if !kept {
            self.entry = self.members.first().map(|m| m.alias.clone());
        }
    }

    fn add_member(&mut self, team_id: &str, member: Member) -> Result<()> {
        self.members.push(member);
        self.validate(Some(team_id))
    }

    /// Removing the entry member hands the start to the first one left
    /// (delegationModel.js `teamWithMembers`).
    fn remove_member(&mut self, key: &str) -> Result<()> {
        let at = self.member_at(key).with_context(|| {
            format!("the team has no member {key} (members: {})", self.aliases())
        })?;
        if self.members.len() == 1 {
            bail!(
                "{key} is the team's only member, and a team needs at least one. Add another \
                 member first, or delete the team with: gz agents delete <id>"
            );
        }
        self.members.remove(at);
        self.settle_entry();
        Ok(())
    }

    fn set_mode(&mut self, mode: TeamMode, entry: Option<&str>) -> Result<()> {
        if entry.is_some() && mode != TeamMode::Swarm {
            bail!("--entry is only used by a swarm");
        }
        self.mode = mode;
        if let Some(entry) = entry {
            self.entry = Some(entry.to_string());
            self.validate(None)?;
        }
        self.settle_entry();
        Ok(())
    }

    fn set_entry(&mut self, alias: &str) -> Result<()> {
        if self.mode != TeamMode::Swarm {
            bail!(
                "only a swarm has an entry member; this team is an orchestrator. Switch with: \
                 gz agents team set-mode <id> swarm --entry {alias}"
            );
        }
        if !self.members.iter().any(|m| m.alias == alias) {
            bail!(
                "the team has no member {alias} (members: {})",
                self.aliases()
            );
        }
        self.entry = Some(alias.to_string());
        Ok(())
    }

    fn set_limits(&mut self, limits: &TeamLimitArgs) -> Result<()> {
        self.limits.apply(limits);
        Ok(())
    }

    /// Rows for the table view: one per member, the entry marked.
    fn member_rows(&self) -> Value {
        let rows: Vec<Value> = self
            .members
            .iter()
            .map(|m| {
                let mut row = m.to_value();
                if self.entry.as_deref() == Some(m.alias.as_str()) {
                    row["entry"] = json!("starts");
                }
                row
            })
            .collect();
        Value::Array(rows)
    }

    /// The team's settings, one per line, for the table view.
    fn summary(&self) -> Vec<(&'static str, String)> {
        let count = |n: Option<u64>| n.map_or("300 (default)".to_string(), |n| n.to_string());
        let mut lines = vec![("mode", self.mode.as_str().to_string())];
        if self.mode == TeamMode::Swarm {
            let entry = self
                .entry
                .clone()
                .unwrap_or_else(|| "first member".to_string());
            lines.push(("entry", entry));
            lines.push(("max handoffs", count(self.limits.max_handoffs)));
        }
        lines.push(("max member runs", count(self.limits.max_steps)));
        let timeout = self
            .limits
            .timeout_seconds
            .map_or("none of its own".to_string(), |s| format!("{s}s"));
        lines.push(("timeout", timeout));
        lines
    }
}

/// `gz agents team create`'s arguments.
struct CreateSpec<'a> {
    project: u64,
    name: &'a str,
    mode: TeamMode,
    members: &'a [String],
    instructions: &'a str,
    description: Option<&'a str>,
    model: Option<&'a str>,
    entry: Option<&'a str>,
    limits: &'a TeamLimitArgs,
}

impl CreateSpec<'_> {
    /// The checks the web's builder and the API make before saving.
    fn validate(&self) -> Result<()> {
        if !Regex::new(NAME_PATTERN)
            .expect("the name pattern is valid")
            .is_match(self.name)
        {
            bail!(
                "name '{}' must start with a letter and use only letters, digits, _ and - (up to 100)",
                self.name
            );
        }
        let instructions = self.instructions.trim();
        if instructions.is_empty() {
            bail!("--instructions is empty; say what the team does and when to use each member");
        }
        if instructions.chars().count() > MAX_INSTRUCTIONS_CHARS {
            bail!("--instructions is over {MAX_INSTRUCTIONS_CHARS} characters");
        }
        if self
            .description
            .is_some_and(|d| d.trim().chars().count() > MAX_DESCRIPTION_CHARS)
        {
            bail!("--description is over {MAX_DESCRIPTION_CHARS} characters");
        }
        if self.mode == TeamMode::Orchestrator && self.model.is_none_or(|m| m.trim().is_empty()) {
            bail!("an orchestrator needs a model: --model <MODEL_ID> (list: gz agents models)");
        }
        if self.mode != TeamMode::Swarm && self.entry.is_some() {
            bail!("--entry is only used by a swarm");
        }
        Ok(())
    }

    /// The `POST /v1/agents` body (agentForm.js `agentPayload` with the
    /// project tags useBuilderActions.js adds).
    fn body(&self, id: &str, project_name: &str, team: &Team) -> Value {
        let project_id = self.project.to_string();
        let mut body = json!({
            "id": id,
            "name": self.name,
            "description": self.description.map(str::trim).filter(|d| !d.is_empty()),
            "instructions": self.instructions.trim(),
            "isExposed": false,
            "metadata": {
                "source": SOURCE,
                "projectId": project_id,
                "projectName": project_name,
            },
            "tools": [],
            "tags": {"project-id": project_id, "project-name": project_name},
            "team": team.to_value(),
        });
        if let Some(model) = self.model.map(str::trim).filter(|m| !m.is_empty()) {
            body["modelId"] = json!(model);
        }
        body
    }
}

async fn create(rt: &Runtime, spec: &CreateSpec<'_>) -> Result<()> {
    spec.validate()?;
    let mut catalog = Catalog::new(rt);
    let mut members = Vec::with_capacity(spec.members.len());
    for raw in spec.members {
        let (agent, alias, description) = parse_member(raw)?;
        let agent_id = agent_id_for(rt, &mut catalog, agent).await?;
        members.push(Member {
            agent_id,
            alias: alias.to_string(),
            description: description.to_string(),
        });
    }
    let mut team = Team {
        mode: spec.mode,
        members,
        entry: spec.entry.map(str::to_string),
        limits: Limits::default(),
    };
    team.limits.apply(spec.limits);
    team.validate(None)?;
    team.settle_entry();
    let project_name = project_name(&mut catalog, spec.project).await?;
    let id = new_uuid();
    let created = rt
        .http
        .request_json(
            AGENTS,
            Method::POST,
            "/v1/agents",
            &[],
            Some(spec.body(&id, &project_name, &team)),
        )
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(created).await;
    }
    let created_id = created["id"].as_str().unwrap_or(&id);
    output::success(&format!(
        "created team {} ({created_id}) as a draft in project {project_name}",
        spec.name
    ));
    output::info(&format!(
        "try it: gz agents invoke {created_id} \"…\" --draft · submit for approval: gz agents submit-approval {created_id}"
    ));
    Ok(())
}

/// `AGENT:ALIAS[:DESCRIPTION]` (the description may contain `:`).
fn parse_member(raw: &str) -> Result<(&str, &str, &str)> {
    let mut parts = raw.splitn(3, ':');
    let agent = parts.next().unwrap_or_default().trim();
    let alias = parts.next().unwrap_or_default().trim();
    let description = parts.next().unwrap_or_default().trim();
    if agent.is_empty() || alias.is_empty() {
        bail!("--member {raw} must be AGENT:ALIAS[:DESCRIPTION], e.g. --member ledger:ledger:'Books payments'");
    }
    Ok((agent, alias, description))
}

/// An agent's id from its id or name.
async fn agent_id_for(rt: &Runtime, catalog: &mut Catalog, agent: &str) -> Result<String> {
    if looks_like_uuid(agent) {
        return Ok(agent.to_string());
    }
    let candidates = catalog.list(Kind::Agent, None).await?;
    let lookup = Lookup {
        candidates: &candidates,
        by_id: true,
        scope: None,
    };
    let found = pick::choose(rt, Kind::Agent, agent, lookup, |several| {
        pick::listed(Kind::Agent, agent, several)
    })?;
    Ok(found.id)
}

/// The project's name, which the web tags the agent with.
async fn project_name(catalog: &mut Catalog, project: u64) -> Result<String> {
    let projects: Vec<Candidate> = catalog.list(Kind::Project, None).await?;
    projects
        .into_iter()
        .find(|p| p.id == project.to_string())
        .map(|p| p.name)
        .with_context(|| {
            format!("no project {project} that you can see; list them: gz projects list")
        })
}

async fn read_agent(rt: &Runtime, id: &str) -> Result<Value> {
    rt.http
        .request_json(
            AGENTS,
            Method::GET,
            &format!("/v1/agents/{}", seg(id)),
            &[],
            None,
        )
        .await
}

async fn show(rt: &Runtime, id: &str) -> Result<()> {
    let agent = read_agent(rt, id).await?;
    let team = Team::of_agent(id, &agent)?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"id": agent["id"], "name": agent["name"], "team": agent["team"]}))
            .await;
    }
    print_team(rt, &agent, &team)
}

fn print_team(rt: &Runtime, agent: &Value, team: &Team) -> Result<()> {
    let name = agent["name"].as_str().unwrap_or_default();
    println!("{name}");
    for (label, value) in team.summary() {
        println!("  {}  {value}", output::dim(&format!("{label:<16}")));
    }
    rt.show_columns(
        &team.member_rows(),
        &["alias", "agentId", "description", "entry"],
    )
}

/// Reads the team, applies `change`, and PATCHes it at the version read.
async fn edit(rt: &Runtime, id: &str, change: impl FnOnce(&mut Team) -> Result<()>) -> Result<()> {
    let agent = read_agent(rt, id).await?;
    let mut team = Team::of_agent(id, &agent)?;
    change(&mut team)?;
    let mut body = json!({"team": team.to_value()});
    if agent["version"].is_number() {
        body["expectedVersion"] = agent["version"].clone();
    }
    let path = format!("/v1/agents/{}", seg(id));
    let updated = rt
        .http
        .request_json(AGENTS, Method::PATCH, &path, &[], Some(body))
        .await?;
    if rt.format != OutputFormat::Table {
        return rt.show(updated).await;
    }
    output::success(&format!("updated team {id}"));
    let saved = Team::of_agent(id, &updated).unwrap_or(team);
    print_team(rt, &updated, &saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(agent: &str, alias: &str) -> Member {
        Member {
            agent_id: agent.into(),
            alias: alias.into(),
            description: String::new(),
        }
    }

    fn swarm() -> Team {
        Team::of_agent(
            "t",
            &json!({"team": {
                "mode": "swarm",
                "members": [
                    {"agentId": "a1", "alias": "reader", "description": "reads"},
                    {"agentId": "a2", "alias": "writer", "description": ""},
                ],
                "entry": "writer",
                "limits": {"maxHandoffs": 300, "maxSteps": 20, "timeoutSeconds": null},
                "ignoredFields": ["modelId"],
            }}),
        )
        .unwrap()
    }

    #[test]
    fn a_read_team_is_written_back_without_read_only_fields() {
        assert_eq!(
            swarm().to_value(),
            json!({
                "mode": "swarm",
                "members": [
                    {"agentId": "a1", "alias": "reader", "description": "reads"},
                    {"agentId": "a2", "alias": "writer", "description": ""},
                ],
                "entry": "writer",
                "limits": {"maxHandoffs": 300, "maxSteps": 20, "timeoutSeconds": null},
            })
        );
    }

    #[test]
    fn an_orchestrator_never_sends_an_entry() {
        let mut team = swarm();
        team.set_mode(TeamMode::Orchestrator, None).unwrap();
        assert!(team.to_value().get("entry").is_none());
        assert!(team.set_entry("reader").is_err());
        assert!(team
            .set_mode(TeamMode::Orchestrator, Some("reader"))
            .is_err());
    }

    #[test]
    fn becoming_a_swarm_starts_with_the_first_member_unless_told() {
        let mut team = swarm();
        team.set_mode(TeamMode::Orchestrator, None).unwrap();
        team.set_mode(TeamMode::Swarm, None).unwrap();
        assert_eq!(team.entry.as_deref(), Some("reader"));
        team.set_mode(TeamMode::Swarm, Some("writer")).unwrap();
        assert_eq!(team.entry.as_deref(), Some("writer"));
        assert!(team.set_mode(TeamMode::Swarm, Some("nobody")).is_err());
    }

    #[test]
    fn removing_the_entry_member_hands_the_start_to_the_first_left() {
        let mut team = swarm();
        team.remove_member("writer").unwrap();
        assert_eq!(team.entry.as_deref(), Some("reader"));
        let error = team.remove_member("reader").unwrap_err().to_string();
        assert!(error.contains("only member"), "{error}");
        let error = team.remove_member("ghost").unwrap_err().to_string();
        assert!(
            error.contains("no member ghost (members: reader)"),
            "{error}"
        );
    }

    #[test]
    fn added_members_are_checked_like_the_api_does() {
        let mut team = swarm();
        assert!(team.clone().add_member("t", member("a3", "Bad")).is_err());
        assert!(team
            .clone()
            .add_member("t", member("a3", "reader"))
            .is_err());
        assert!(team.clone().add_member("t", member("a1", "again")).is_err());
        assert!(team.clone().add_member("t", member("t", "itself")).is_err());
        team.add_member("t", member("a3", "checker")).unwrap();
        assert_eq!(team.members.len(), 3);
    }

    #[test]
    fn limits_change_only_where_asked() {
        let mut team = swarm();
        let args = TeamLimitArgs {
            timeout_seconds: Some(600),
            ..TeamLimitArgs::default()
        };
        team.set_limits(&args).unwrap();
        assert_eq!(
            team.to_value()["limits"],
            json!({"maxHandoffs": 300, "maxSteps": 20, "timeoutSeconds": 600})
        );
        let clear = TeamLimitArgs {
            no_timeout: true,
            ..TeamLimitArgs::default()
        };
        team.set_limits(&clear).unwrap();
        assert_eq!(team.to_value()["limits"]["timeoutSeconds"], Value::Null);
        assert!(!clear.is_empty());
        assert!(TeamLimitArgs::default().is_empty());
    }

    #[test]
    fn members_parse_with_colons_in_the_description() {
        assert_eq!(
            parse_member("ledger:books:Use for: payments").unwrap(),
            ("ledger", "books", "Use for: payments")
        );
        assert_eq!(parse_member("a:b").unwrap(), ("a", "b", ""));
        assert!(parse_member("only-agent").is_err());
    }

    #[test]
    fn a_plain_agent_is_not_a_team_and_a_team_refuses_sub_agents() {
        let error = Team::of_agent("x", &json!({"team": null}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not a team agent"), "{error}");
        let error = refuse_sub_agents_on_team("x", &json!({"team": {"mode": "swarm"}}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("sub-agents or a team, not both"), "{error}");
        assert!(error.contains("gz agents team add-member x"), "{error}");
        assert!(refuse_sub_agents_on_team("x", &json!({"team": null})).is_ok());
    }

    fn spec<'a>(
        mode: TeamMode,
        model: Option<&'a str>,
        limits: &'a TeamLimitArgs,
    ) -> CreateSpec<'a> {
        CreateSpec {
            project: 7,
            name: "invoice_team",
            mode,
            members: &[],
            instructions: " Route invoices. ",
            description: Some("Invoices"),
            model,
            entry: None,
            limits,
        }
    }

    #[test]
    fn an_orchestrator_needs_a_model_and_a_swarm_does_not() {
        let limits = TeamLimitArgs::default();
        let error = spec(TeamMode::Orchestrator, None, &limits)
            .validate()
            .unwrap_err()
            .to_string();
        assert!(error.contains("--model"), "{error}");
        assert!(spec(TeamMode::Swarm, None, &limits).validate().is_ok());
    }

    #[test]
    fn the_create_body_matches_the_web_team_builder() {
        let limits = TeamLimitArgs::default();
        let team = Team {
            mode: TeamMode::Orchestrator,
            members: vec![member("a1", "reader")],
            entry: None,
            limits: Limits::default(),
        };
        let body = spec(TeamMode::Orchestrator, Some("m-1"), &limits).body("u-1", "Sales", &team);
        assert_eq!(
            body,
            json!({
                "id": "u-1",
                "name": "invoice_team",
                "description": "Invoices",
                "instructions": "Route invoices.",
                "modelId": "m-1",
                "isExposed": false,
                "metadata": {"source": SOURCE, "projectId": "7", "projectName": "Sales"},
                "tools": [],
                "tags": {"project-id": "7", "project-name": "Sales"},
                "team": {
                    "mode": "orchestrator",
                    "members": [{"agentId": "a1", "alias": "reader", "description": ""}],
                    "limits": {"timeoutSeconds": null},
                },
            })
        );
    }
}
