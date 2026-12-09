//! `gz admin users import`, `import-status`, `set-password` and
//! `gz admin groups add-members` / `remove-members` against a stub Identity
//! API: the exact requests and what gz prints. Each run has its own config
//! folder; nothing leaves 127.0.0.1.

mod route_stub;

use route_stub::{plain, work_dir, Reply, Stub, JSON};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn command(stub: &Stub, dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in ["GZ_AUTH_HOST", "GZ_API_KEY", "GZ_WEB_URL"] {
        cmd.env_remove(var);
    }
    cmd.current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "identity-admin-test")
        .env("GZ_HOST", &stub.base)
        .env("GZ_TOKEN", "stub-id-token")
        .env("GZ_SITE", "acme")
        .env("GZ_CLIENT", "stage")
        .env("GZ_DOMAIN", "example.test")
        .args(args);
    cmd
}

fn gz(stub: &Stub, dir: &Path, args: &[&str]) -> Output {
    command(stub, dir, args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// gz with `input` piped to stdin (not a terminal).
fn gz_with_stdin(stub: &Stub, dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = command(stub, dir, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(out: &Output) -> String {
    plain(&[out.stdout.as_slice(), out.stderr.as_slice()].concat())
}

const USERS_CSV: &str = "name,email,email_verified,cognito:mfa_enabled,cognito:username\nAna,ana@x.test,true,false,ana\n";

#[test]
fn imports_a_csv_as_the_file_part_and_prints_the_job() {
    let stub = Stub::serve(vec![(
        "POST /upload-users",
        Reply::json(r#"{"success":true,"jobId":"import-abc"}"#),
    )]);
    let dir = work_dir("identity-admin", "import");
    std::fs::write(dir.join("users.csv"), USERS_CSV).unwrap();

    let out = gz(&stub, &dir, &["admin", "users", "import", "users.csv"]);

    assert!(out.status.success(), "{}", text(&out));
    let seen = stub.request("POST", "/upload-users");
    assert_eq!(seen.header("authorization"), Some("stub-id-token"));
    assert!(seen
        .header("content-type")
        .is_some_and(|kind| kind.starts_with("multipart/form-data")));
    let body = String::from_utf8_lossy(&seen.raw);
    assert!(
        body.contains("name=\"file\"; filename=\"users.csv\""),
        "{body}"
    );
    assert!(body.contains(USERS_CSV), "{body}");
    let said = text(&out);
    assert!(said.contains("import job import-abc started"), "{said}");
    assert!(
        said.contains("gz admin users import-status import-abc --wait"),
        "{said}"
    );
}

#[test]
fn an_import_cognito_refuses_fails_with_its_reason() {
    let stub = Stub::serve(vec![(
        "POST /upload-users",
        Reply::json(
            r#"{"success":false,"message":"Precondition not met: An import job is already active or none are in a stopped/expired state."}"#,
        ),
    )]);
    let dir = work_dir("identity-admin", "import-refused");
    std::fs::write(dir.join("users.csv"), USERS_CSV).unwrap();

    let out = gz(&stub, &dir, &["admin", "users", "import", "users.csv"]);

    assert!(!out.status.success());
    assert!(
        text(&out).contains("the import did not start: Precondition not met"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_file_without_the_username_column_is_not_sent() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("identity-admin", "import-header");
    std::fs::write(dir.join("users.csv"), "username,email\nana,ana@x.test\n").unwrap();

    let out = gz(&stub, &dir, &["admin", "users", "import", "users.csv"]);

    assert!(!out.status.success());
    assert!(
        text(&out).contains("cognito:username column"),
        "{}",
        text(&out)
    );
    assert!(stub.requests().is_empty());
}

#[test]
fn import_status_posts_the_job_id_and_shows_the_counts() {
    let stub = Stub::serve(vec![(
        "POST /bulk-upload-job-status",
        Reply::json(
            json!({"jobName": "user-import-1", "startDate": "2026-12-09T10:00:00Z",
                "completionDate": "2026-12-09T10:02:00Z", "status": "Succeeded",
                "importedUsers": 41, "skippedUsers": 0, "failedUsers": 1,
                "completionMessage": "Import Job Completed Successfully."})
            .to_string(),
        ),
    )]);
    let dir = work_dir("identity-admin", "import-status");

    let out = gz(
        &stub,
        &dir,
        &["admin", "users", "import-status", "import-abc"],
    );
    let waited = gz(
        &stub,
        &dir,
        &["admin", "users", "import-status", "import-abc", "--wait"],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/bulk-upload-job-status").body(),
        json!({"jobId": "import-abc"})
    );
    let shown = text(&out);
    assert!(
        shown.contains("Succeeded") && shown.contains("41"),
        "{shown}"
    );
    assert!(waited.status.success(), "{}", text(&waited));
}

#[test]
fn waiting_on_a_failed_import_exits_non_zero_with_the_reason() {
    let stub = Stub::serve(vec![(
        "POST /bulk-upload-job-status",
        Reply::json(
            json!({"jobName": "user-import-1", "status": "Failed", "importedUsers": 0,
                "skippedUsers": 0, "failedUsers": 3,
                "completionMessage": "The CSV header is missing required attributes."})
            .to_string(),
        ),
    )]);
    let dir = work_dir("identity-admin", "import-failed");

    let out = gz(
        &stub,
        &dir,
        &["admin", "users", "import-status", "import-abc", "--wait"],
    );

    assert!(!out.status.success());
    assert!(
        text(&out).contains("ended Failed: The CSV header is missing required attributes."),
        "{}",
        text(&out)
    );
}

#[test]
fn an_unknown_import_job_says_to_check_the_id() {
    let stub = Stub::serve(vec![(
        "POST /bulk-upload-job-status",
        Reply::with("404 Not Found", JSON, r#"{"message":"Job not found"}"#),
    )]);
    let dir = work_dir("identity-admin", "import-404");

    let out = gz(&stub, &dir, &["admin", "users", "import-status", "nope"]);

    assert!(!out.status.success());
    assert!(
        text(&out).contains("there is no import job nope"),
        "{}",
        text(&out)
    );
}

#[test]
fn sets_a_password_from_stdin_with_the_admin_route() {
    let stub = Stub::serve(vec![("POST /adminSetPassword", Reply::json("{}"))]);
    let dir = work_dir("identity-admin", "set-password");

    let out = gz_with_stdin(
        &stub,
        &dir,
        &[
            "admin",
            "users",
            "set-password",
            "ana",
            "--password-stdin",
            "--yes",
        ],
        "N3w-Passw0rd!x\n",
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/adminSetPassword").body(),
        json!({"username": "ana", "password": "N3w-Passw0rd!x"})
    );
    let said = text(&out);
    assert!(said.contains("set a new password for ana"), "{said}");
    assert!(
        !said.contains("N3w-Passw0rd!x"),
        "the password is never printed"
    );
}

#[test]
fn a_weak_password_or_no_yes_sends_nothing() {
    let stub = Stub::serve(vec![("POST /adminSetPassword", Reply::json("{}"))]);
    let dir = work_dir("identity-admin", "set-password-refused");

    let weak = gz_with_stdin(
        &stub,
        &dir,
        &[
            "admin",
            "users",
            "set-password",
            "ana",
            "--password-stdin",
            "--yes",
        ],
        "password\n",
    );
    let unconfirmed = gz_with_stdin(
        &stub,
        &dir,
        &["admin", "users", "set-password", "ana", "--password-stdin"],
        "N3w-Passw0rd!x\n",
    );

    assert!(!weak.status.success());
    assert!(
        text(&weak).contains("shorter than 12 characters"),
        "{}",
        text(&weak)
    );
    assert!(!unconfirmed.status.success());
    assert!(
        text(&unconfirmed).contains("pass --yes"),
        "{}",
        text(&unconfirmed)
    );
    assert!(stub.requests().is_empty());
}

#[test]
fn a_refusal_the_server_explains_fails_the_command() {
    let stub = Stub::serve(vec![(
        "POST /adminSetPassword",
        Reply::json(r#"{"success":false,"message":"User does not exist"}"#),
    )]);
    let dir = work_dir("identity-admin", "set-password-unknown");

    let out = gz_with_stdin(
        &stub,
        &dir,
        &[
            "admin",
            "users",
            "set-password",
            "nobody",
            "--password-stdin",
            "--yes",
        ],
        "N3w-Passw0rd!x\n",
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("User does not exist"), "{}", text(&out));
}

#[test]
fn a_403_says_only_admins_set_passwords() {
    let stub = Stub::serve(vec![(
        "POST /adminSetPassword",
        Reply::with(
            "403 Forbidden",
            JSON,
            r#"{"message":"User does not have permissions to perform administrative tasks"}"#,
        ),
    )]);
    let dir = work_dir("identity-admin", "set-password-403");

    let out = gz_with_stdin(
        &stub,
        &dir,
        &[
            "admin",
            "users",
            "set-password",
            "ana",
            "--password-stdin",
            "--yes",
        ],
        "N3w-Passw0rd!x\n",
    );

    assert!(!out.status.success());
    let said = text(&out);
    assert!(
        said.contains("Setting a user's password is for administrators (the Admin group)"),
        "{said}"
    );
}

#[test]
fn adds_users_from_arguments_and_a_file_in_one_call() {
    let stub = Stub::serve(vec![("POST /addUsersToGroup", Reply::json(""))]);
    let dir = work_dir("identity-admin", "add-members");
    std::fs::write(dir.join("users.txt"), "bo\n\ncy\nana\n").unwrap();

    let out = gz(
        &stub,
        &dir,
        &[
            "admin",
            "groups",
            "add-members",
            "analysts",
            "ana",
            "--from-file",
            "users.txt",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/addUsersToGroup").body(),
        json!({"groupName": "analysts", "users": ["ana", "bo", "cy"]})
    );
    assert!(text(&out).contains("added 3 users to group analysts"));
}

#[test]
fn removes_users_after_confirmation() {
    let stub = Stub::serve(vec![(
        "POST /removeUsersFromGroup",
        Reply::json(r#"{"message":"Removed users from group"}"#),
    )]);
    let dir = work_dir("identity-admin", "remove-members");

    let refused = gz(
        &stub,
        &dir,
        &["admin", "groups", "remove-members", "analysts", "ana", "bo"],
    );
    assert!(!refused.status.success());
    assert!(stub.requests().is_empty());

    let out = gz_with_stdin(
        &stub,
        &dir,
        &[
            "--json",
            "admin",
            "groups",
            "remove-members",
            "analysts",
            "--from-file",
            "-",
            "--yes",
        ],
        "ana\nbo\n",
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/removeUsersFromGroup").body(),
        json!({"groupName": "analysts", "users": ["ana", "bo"]})
    );
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        printed,
        json!({"group": "analysts", "removed": ["ana", "bo"]})
    );
}

#[test]
fn a_failed_bulk_add_warns_that_part_may_be_done() {
    let stub = Stub::serve(vec![(
        "POST /addUsersToGroup",
        Reply::with(
            "500 Internal Server Error",
            JSON,
            r#"{"message":"User does not exist."}"#,
        ),
    )]);
    let dir = work_dir("identity-admin", "add-members-failed");

    let out = gz(
        &stub,
        &dir,
        &["admin", "groups", "add-members", "analysts", "ana", "ghost"],
    );

    assert!(!out.status.success());
    let said = text(&out);
    assert!(said.contains("User does not exist."), "{said}");
    assert!(
        said.contains("some may already be added to analysts"),
        "{said}"
    );
}
