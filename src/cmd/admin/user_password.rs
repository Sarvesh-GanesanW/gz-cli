//! `gz admin users set-password`: an admin sets another user's password
//! through the Identity API's `POST /adminSetPassword` {username, password},
//! the route the web's Change password row action calls
//! (pages/usersAndGroups/Users.js `changePassword`, userActions.js
//! `setNewPassword`). The server calls Cognito AdminSetUserPassword with
//! `Permanent: true` and has no temporary option
//! (identity-management services/user-actions.mjs `adminSetUserPassword`).
//! A refusal it explains comes back as HTTP 200 `{success: false, message}`,
//! which the HTTP client already turns into an error.

use std::io::BufRead;

use anyhow::{Context, Result};
use reqwest::Method;
use serde_json::json;

use super::access::explain_forbidden;
use crate::cli::Confirm;
use crate::cmd::auth::prompt_new_password;
use crate::cmd::Runtime;
use crate::cognito;
use crate::http::ADMIN_QUERIES;
use crate::output::{self, OutputFormat};

const SET_PASSWORD_PATH: &str = "/adminSetPassword";

pub(super) async fn set_password(
    rt: &Runtime,
    username: &str,
    password_stdin: bool,
    confirm: Confirm,
) -> Result<()> {
    crate::cmd::confirm(
        confirm.yes,
        &format!("Set a new password for {username}? Their current one stops working"),
    )?;
    let password = read_password(password_stdin)?;
    let body = json!({"username": username, "password": password});
    rt.http
        .request_json(
            ADMIN_QUERIES,
            Method::POST,
            SET_PASSWORD_PATH,
            &[],
            Some(body),
        )
        .await
        .map_err(|err| explain_forbidden(err, "Setting a user's password"))?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"username": username, "passwordSet": true, "permanent": true}))
            .await;
    }
    output::success(&format!(
        "set a new password for {username}; it is permanent, so they sign in with it as is"
    ));
    Ok(())
}

fn read_password(password_stdin: bool) -> Result<String> {
    use std::io::IsTerminal;
    if !password_stdin && std::io::stdin().is_terminal() {
        output::info(cognito::PASSWORD_POLICY);
        return prompt_new_password();
    }
    password_from_line(&mut std::io::stdin().lock())
}

/// The new password from the first line of `lines`, checked against the
/// pool's policy before it is sent.
fn password_from_line(lines: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    lines
        .read_line(&mut line)
        .context("cannot read the new password from stdin")?;
    let password = line.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        anyhow::bail!("send the new password on the first line of stdin");
    }
    if let Some(problem) = cognito::password_policy_problem(&password) {
        anyhow::bail!("{problem}");
    }
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_one_line_and_checks_the_policy() {
        let mut good = std::io::Cursor::new("N3w-Passw0rd!x\nrest\n");
        assert_eq!(password_from_line(&mut good).unwrap(), "N3w-Passw0rd!x");
        let mut weak = std::io::Cursor::new("password\n");
        let err = password_from_line(&mut weak).unwrap_err().to_string();
        assert!(err.contains("shorter than 12 characters"), "{err}");
        let mut empty = std::io::Cursor::new("");
        let err = password_from_line(&mut empty).unwrap_err().to_string();
        assert!(err.contains("first line of stdin"), "{err}");
    }
}
