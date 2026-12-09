//! `gz auth password`: change your own password with Cognito's
//! ChangePassword. That call takes an access token, which gz does not keep,
//! so gz first signs in again with the current password (SRP, and the MFA
//! step if the account has one) and uses that session's access token. The
//! session's ID and refresh tokens then replace the stored ones, so the user
//! stays signed in.
//!
//! The Identity API's `/changePassword` route is not used: it hands Cognito
//! the request's Authorization header, an ID token, as the access token, so
//! it cannot succeed (identity-management routes/password.routes.mjs).

use std::io::BufRead;

use anyhow::{Context, Result};
use serde_json::json;

use crate::cmd::auth::{prompt_new_password, read_secret};
use crate::cmd::{prompt_line, Runtime};
use crate::cognito::{self, PoolConfig, Step, Tokens};
use crate::config::{self, load_config, save_config};
use crate::output::{self, OutputFormat};

const NOT_SIGNED_IN: &str =
    "changing your password needs a Cognito sign-in; run `gz auth login` first";

/// The current password and the chosen new one.
struct PasswordChange {
    current: String,
    proposed: String,
}

impl PasswordChange {
    /// Refuses a new password the pool would refuse, before any call.
    fn checked(current: String, proposed: String) -> Result<Self> {
        if current.is_empty() {
            anyhow::bail!("the current password cannot be empty");
        }
        if let Some(problem) = cognito::password_policy_problem(&proposed) {
            anyhow::bail!("{problem}");
        }
        if proposed == current {
            anyhow::bail!("the new password is the same as the current one; choose another");
        }
        Ok(Self { current, proposed })
    }
}

pub(super) async fn run(
    rt: &Runtime,
    password_stdin: bool,
    mfa_code: Option<String>,
) -> Result<()> {
    let resolved = rt.http.resolved();
    let username = resolved.profile.username.clone().context(NOT_SIGNED_IN)?;
    let pool = resolved.profile.pool().context(NOT_SIGNED_IN)?;
    let change = read_change(password_stdin)?;
    let tokens = change_password(rt.http.raw(), &pool, &username, &change, mfa_code).await?;
    keep_signed_in(&resolved.profile_name, &tokens)?;
    if rt.format != OutputFormat::Table {
        return rt
            .show(json!({"username": username, "passwordChanged": true, "signedIn": true}))
            .await;
    }
    output::success(&format!(
        "Password changed for {username}; you are still signed in"
    ));
    Ok(())
}

/// Hidden prompts on a terminal; with `--password-stdin` (or piped input)
/// three lines: the current password, then the new one twice.
fn read_change(password_stdin: bool) -> Result<PasswordChange> {
    use std::io::IsTerminal;
    if !password_stdin && std::io::stdin().is_terminal() {
        let current = read_secret("Current password", false)?;
        output::info(cognito::PASSWORD_POLICY);
        let proposed = prompt_new_password()?;
        return PasswordChange::checked(current, proposed);
    }
    change_from_lines(&mut std::io::stdin().lock())
}

fn change_from_lines(lines: &mut impl BufRead) -> Result<PasswordChange> {
    let mut next = || -> Result<Option<String>> {
        let mut line = String::new();
        let read = lines
            .read_line(&mut line)
            .context("cannot read the passwords from stdin")?;
        Ok((read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_string()))
    };
    let (Some(current), Some(proposed), Some(again)) = (next()?, next()?, next()?) else {
        anyhow::bail!(
            "send three lines on stdin: the current password, then the new password twice"
        );
    };
    if proposed != again {
        anyhow::bail!("the two new passwords on stdin differ");
    }
    PasswordChange::checked(current, proposed)
}

/// Signs in with the current password, then changes it with that
/// session's access token. Returns the session's tokens.
async fn change_password(
    http: &reqwest::Client,
    pool: &PoolConfig,
    username: &str,
    change: &PasswordChange,
    mfa_code: Option<String>,
) -> Result<Tokens> {
    let first = cognito::sign_in(http, pool, username, &change.current)
        .await
        .context("cannot confirm your current password")?;
    let tokens = match first {
        Step::Done(tokens) => tokens,
        Step::NeedsMfa { session, username } => {
            let code = match mfa_code {
                Some(code) => code,
                None => prompt_line("Authenticator code: ")?,
            };
            cognito::answer_mfa(http, pool, &session, &username, code.trim()).await?
        }
        Step::NeedsNewPassword(_) => anyhow::bail!(
            "this account still has its temporary password; `gz auth login` sets your own"
        ),
    };
    let access_token = tokens
        .access_token
        .as_deref()
        .context("the sign-in reply had no access token, so the password cannot be changed")?;
    cognito::change_password(http, pool, access_token, &change.current, &change.proposed)
        .await
        .context("Cognito did not change the password")?;
    Ok(tokens)
}

/// Stores the new session's ID and refresh tokens, as `gz auth login` does.
fn keep_signed_in(profile: &str, tokens: &Tokens) -> Result<()> {
    let mut config = load_config()?;
    let entry = config.profile_mut(profile);
    entry.token = Some(tokens.id_token.clone());
    entry.expires_at = Some(config::now_unix() + tokens.expires_in);
    if let Some(refresh) = &tokens.refresh_token {
        entry.refresh_token = Some(refresh.clone());
    }
    save_config(&config)
        .map(|_| ())
        .context("the password changed, but gz cannot save the new session; run `gz auth login`")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    const CURRENT: &str = "Old-Passw0rd!x";
    const PROPOSED: &str = "N3w-Passw0rd!x";

    /// One Cognito call as the stub saw it: its X-Amz-Target and body.
    type Seen = Arc<Mutex<Vec<(String, Value)>>>;

    fn read_call(stream: &mut TcpStream) -> Option<(String, Value)> {
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let head_end = loop {
            let n = stream.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
        let header = |name: &str| {
            head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_string())
            })
        };
        let length: usize = header("content-length")?.parse().ok()?;
        while raw.len() < head_end + length {
            let n = stream.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let body = serde_json::from_slice(&raw[head_end..head_end + length]).ok()?;
        Some((header("x-amz-target")?, body))
    }

    /// A Cognito stub: SRP challenge, then (optionally) the MFA step, then
    /// tokens; ChangePassword answers `{}`.
    fn cognito_stub(with_mfa: bool) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            let tokens = json!({"AuthenticationResult": {
                "IdToken": "fresh-id", "AccessToken": "fresh-access",
                "RefreshToken": "fresh-refresh", "ExpiresIn": 3600}});
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let Some((target, body)) = read_call(&mut stream) else {
                    continue;
                };
                let action = target.rsplit('.').next().unwrap_or_default().to_string();
                let responds_with_mfa = with_mfa
                    && action == "RespondToAuthChallenge"
                    && body["ChallengeName"] == "PASSWORD_VERIFIER";
                log.lock().unwrap().push((action.clone(), body));
                let reply = match action.as_str() {
                    "InitiateAuth" => json!({
                        "ChallengeName": "PASSWORD_VERIFIER",
                        "ChallengeParameters": {
                            "USER_ID_FOR_SRP": "ana-id",
                            "SALT": "a1b2c3",
                            "SRP_B": "abcdef0123456789",
                            "SECRET_BLOCK": "c2VjcmV0",
                        }
                    }),
                    "RespondToAuthChallenge" if responds_with_mfa => json!({
                        "ChallengeName": "SOFTWARE_TOKEN_MFA",
                        "Session": "mfa-session",
                        "ChallengeParameters": {}
                    }),
                    "RespondToAuthChallenge" => tokens.clone(),
                    "ChangePassword" => json!({}),
                    _ => json!({"__type": "UnknownOperationException"}),
                };
                let text = reply.to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-amz-json-1.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
                stream.write_all(answer.as_bytes()).ok();
            }
        });
        (url, seen)
    }

    fn pool() -> PoolConfig {
        PoolConfig {
            pool_id: "ap-south-1_Ab1".into(),
            client_id: "cid42".into(),
        }
    }

    fn change() -> PasswordChange {
        PasswordChange::checked(CURRENT.into(), PROPOSED.into()).unwrap()
    }

    #[tokio::test]
    async fn signs_in_again_then_changes_the_password_with_that_access_token() {
        let (url, seen) = cognito_stub(false);
        cognito::test_endpoint::set(Some(url));

        let tokens = change_password(&reqwest::Client::new(), &pool(), "ana", &change(), None)
            .await
            .unwrap();

        cognito::test_endpoint::set(None);
        assert_eq!(tokens.id_token, "fresh-id");
        assert_eq!(tokens.refresh_token.as_deref(), Some("fresh-refresh"));
        let calls = seen.lock().unwrap().clone();
        let actions: Vec<&str> = calls.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(
            actions,
            ["InitiateAuth", "RespondToAuthChallenge", "ChangePassword"]
        );
        assert_eq!(calls[0].1["AuthFlow"], "USER_SRP_AUTH");
        assert_eq!(calls[0].1["AuthParameters"]["USERNAME"], "ana");
        assert_eq!(
            calls[2].1,
            json!({
                "AccessToken": "fresh-access",
                "PreviousPassword": CURRENT,
                "ProposedPassword": PROPOSED,
            })
        );
    }

    #[tokio::test]
    async fn answers_the_mfa_step_before_changing_the_password() {
        let (url, seen) = cognito_stub(true);
        cognito::test_endpoint::set(Some(url));

        let tokens = change_password(
            &reqwest::Client::new(),
            &pool(),
            "ana",
            &change(),
            Some(" 123456 ".into()),
        )
        .await
        .unwrap();

        cognito::test_endpoint::set(None);
        assert_eq!(tokens.id_token, "fresh-id");
        let calls = seen.lock().unwrap().clone();
        let actions: Vec<&str> = calls.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(
            actions,
            [
                "InitiateAuth",
                "RespondToAuthChallenge",
                "RespondToAuthChallenge",
                "ChangePassword"
            ]
        );
        assert_eq!(calls[2].1["ChallengeName"], "SOFTWARE_TOKEN_MFA");
        assert_eq!(calls[2].1["Session"], "mfa-session");
        assert_eq!(
            calls[2].1["ChallengeResponses"]["SOFTWARE_TOKEN_MFA_CODE"],
            "123456"
        );
        assert_eq!(calls[3].1["AccessToken"], "fresh-access");
    }

    #[test]
    fn reads_the_current_then_the_new_password_twice_from_stdin() {
        let mut input = std::io::Cursor::new(format!("{CURRENT}\n{PROPOSED}\n{PROPOSED}\n"));
        let change = change_from_lines(&mut input).unwrap();
        assert_eq!(change.current, CURRENT);
        assert_eq!(change.proposed, PROPOSED);
    }

    #[test]
    fn missing_lines_on_stdin_say_what_to_send() {
        let mut input = std::io::Cursor::new(format!("{CURRENT}\n{PROPOSED}\n"));
        let err = change_from_lines(&mut input).err().unwrap().to_string();
        assert!(err.contains("three lines"), "{err}");
    }

    #[test]
    fn refuses_a_weak_or_unchanged_password_before_any_call() {
        let weak = PasswordChange::checked(CURRENT.into(), "short".into())
            .err()
            .unwrap()
            .to_string();
        assert!(weak.contains("shorter than 12 characters"), "{weak}");
        let same = PasswordChange::checked(CURRENT.into(), CURRENT.into())
            .err()
            .unwrap()
            .to_string();
        assert!(same.contains("same as the current one"), "{same}");
    }
}
