//! What an admin command says when the caller may not run it.

use anyhow::Result;

use crate::cmd::Runtime;

/// Calls made from the admin console (`admin.{client}.{domain}`) need the
/// client to build that address; without it they would go out as a tenant
/// site's call, which Site Manager refuses or answers from the wrong
/// database.
pub(super) fn require_console(rt: &Runtime) -> Result<()> {
    if rt.http.resolved().admin_console_url().is_some() {
        return Ok(());
    }
    anyhow::bail!(
        "this command runs from the admin console, whose address needs the client name; set it with `gz configure --client <client>`"
    )
}

/// A 403 turned into who may do `what` and what to do instead; any other
/// error is returned unchanged.
pub(super) fn explain_forbidden(err: anyhow::Error, what: &str) -> anyhow::Error {
    let said = crate::http::readable_error(&format!("{err:#}"));
    if !said.contains("HTTP 403") {
        return err;
    }
    anyhow::anyhow!(
        "{said}\n{what} is for administrators (the Admin group); ask an administrator to do it or to add you to that group, then sign in again with `gz auth login` so your token carries the group."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_403_says_who_may_do_it() {
        let err = anyhow::anyhow!(
            "GET https://x/admin/migrations/status → HTTP 403 Forbidden: Admin access required."
        );
        let said = explain_forbidden(err, "Reading site migrations").to_string();
        assert!(
            said.starts_with("HTTP 403 Forbidden: Admin access required."),
            "{said}"
        );
        assert!(
            said.contains("Reading site migrations is for administrators (the Admin group)"),
            "{said}"
        );
    }

    #[test]
    fn other_errors_pass_through() {
        let err = anyhow::anyhow!("GET https://x → HTTP 500 Internal Server Error: boom");
        assert_eq!(
            explain_forbidden(err, "x").to_string(),
            "GET https://x → HTTP 500 Internal Server Error: boom"
        );
    }
}
