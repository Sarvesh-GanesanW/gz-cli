//! `gz admin groups add-members` and `remove-members`: change a group's
//! membership for many users in one call. The Identity API's
//! `POST /addUsersToGroup` and `POST /removeUsersFromGroup` take
//! `{groupName, users}` and call Cognito once per user, stopping at the
//! first failure (identity-management routes/setup.routes.mjs,
//! routes/groups.routes.mjs, services/group-actions.mjs). The web's Add users
//! to group sends the first (userActions.js `addMultipleUsersToGroup`).

use std::collections::BTreeSet;
use std::io::BufRead;

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::json;

use super::access::explain_forbidden;
use crate::cli::Confirm;
use crate::cmd::Runtime;
use crate::http::ADMIN_QUERIES;
use crate::output::{self, OutputFormat};

const ADD_PATH: &str = "/addUsersToGroup";
const REMOVE_PATH: &str = "/removeUsersFromGroup";

/// Whether the users join or leave the group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Change {
    Add,
    Remove,
}

impl Change {
    fn path(self) -> &'static str {
        match self {
            Change::Add => ADD_PATH,
            Change::Remove => REMOVE_PATH,
        }
    }

    fn done(self) -> &'static str {
        match self {
            Change::Add => "added",
            Change::Remove => "removed",
        }
    }

    fn preposition(self) -> &'static str {
        match self {
            Change::Add => "to",
            Change::Remove => "from",
        }
    }
}

/// The users named on the command line and in `--from-file`.
pub(super) struct Members<'a> {
    pub listed: &'a [String],
    pub from_file: Option<&'a str>,
}

pub(super) async fn change(
    rt: &Runtime,
    change: Change,
    group: &str,
    members: &Members<'_>,
    confirm: Option<Confirm>,
) -> Result<()> {
    let users = collect_users(members)?;
    if let Some(confirm) = confirm {
        crate::cmd::confirm(
            confirm.yes,
            &format!("Remove {} from group {group}?", count_users(users.len())),
        )?;
    }
    let body = json!({"groupName": group, "users": users});
    rt.http
        .request_json(ADMIN_QUERIES, Method::POST, change.path(), &[], Some(body))
        .await
        .map_err(|err| explained(err, change, group))?;
    if rt.format != OutputFormat::Table {
        let mut reply = json!({"group": group});
        reply[change.done()] = json!(users);
        return rt.show(reply).await;
    }
    output::success(&format!(
        "{} {} {} group {group}",
        change.done(),
        count_users(users.len()),
        change.preposition()
    ));
    Ok(())
}

fn count_users(count: usize) -> String {
    if count == 1 {
        "1 user".to_string()
    } else {
        format!("{count} users")
    }
}

/// A failure names the 403 rule, or says that part of the list may already
/// be applied, since the server goes user by user.
fn explained(err: anyhow::Error, change: Change, group: &str) -> anyhow::Error {
    let said = format!("{err:#}");
    if said.contains("HTTP 403") {
        return explain_forbidden(err, "Changing group membership");
    }
    if said.contains("HTTP 5") {
        return err.context(format!(
            "the server {} users one at a time and stopped at the first it could not change, so some may already be {} {} {group}; check with `gz admin groups members {group}`",
            match change {
                Change::Add => "adds",
                Change::Remove => "removes",
            },
            change.done(),
            change.preposition()
        ));
    }
    err
}

fn collect_users(members: &Members<'_>) -> Result<Vec<String>> {
    let mut names: Vec<String> = members.listed.to_vec();
    if let Some(source) = members.from_file {
        names.extend(read_names(source)?);
    }
    let users = distinct_names(names);
    if users.is_empty() {
        anyhow::bail!("name at least one user, as arguments or with --from-file");
    }
    Ok(users)
}

fn read_names(source: &str) -> Result<Vec<String>> {
    if source == "-" {
        return names_from(std::io::stdin().lock());
    }
    let file = std::fs::File::open(source).with_context(|| format!("cannot read {source}"))?;
    names_from(std::io::BufReader::new(file)).with_context(|| format!("cannot read {source}"))
}

fn names_from(reader: impl BufRead) -> Result<Vec<String>> {
    reader
        .lines()
        .map(|line| line.context("cannot read a line of usernames"))
        .collect()
}

/// Trimmed, without blanks, each name once, in first-seen order.
fn distinct_names(names: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_deduplicated_and_kept_in_order() {
        let names = vec![
            " bo ".into(),
            "ana".into(),
            "".into(),
            "bo".into(),
            "cy".into(),
        ];
        assert_eq!(distinct_names(names), ["bo", "ana", "cy"]);
    }

    #[test]
    fn reads_one_name_per_line() {
        let names = names_from(std::io::Cursor::new("ana\r\n\nbo\n")).unwrap();
        assert_eq!(distinct_names(names), ["ana", "bo"]);
    }

    #[test]
    fn an_empty_list_is_refused() {
        let members = Members {
            listed: &[],
            from_file: None,
        };
        let err = collect_users(&members).unwrap_err().to_string();
        assert!(err.contains("at least one user"), "{err}");
    }

    #[test]
    fn a_server_failure_warns_that_part_may_be_applied() {
        let err = anyhow::anyhow!(
            "POST https://x/addUsersToGroup → HTTP 500 Internal Server Error: User does not exist."
        );
        let said = format!("{:#}", explained(err, Change::Add, "analysts"));
        assert!(
            said.contains("some may already be added to analysts"),
            "{said}"
        );
        assert!(said.contains("User does not exist."), "{said}");
    }
}
