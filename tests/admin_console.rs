//! `gz admin sites`, `gz admin git-repos` and `gz admin migrations` against a
//! stub Site Manager: the exact requests (method, path, body, the admin
//! console's Origin and no gz-site where the web sends them from the
//! console) and what gz prints. Each run has its own config folder; nothing
//! leaves 127.0.0.1.

mod route_stub;

use route_stub::{plain, work_dir, Reply, Stub, JSON};
use serde_json::json;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const CONSOLE: &str = "https://admin.stage.example.test";

/// gz on client `stage` at `example.test`, site `acme`, every service at
/// the stub.
fn gz(stub: &Stub, dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in ["GZ_AUTH_HOST", "GZ_API_KEY", "GZ_WEB_URL"] {
        cmd.env_remove(var);
    }
    cmd.current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "admin-console-test")
        .env("GZ_HOST", &stub.base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .env("GZ_CLIENT", "stage")
        .env("GZ_DOMAIN", "example.test")
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    plain(&[out.stdout.as_slice(), out.stderr.as_slice()].concat())
}

fn sites_reply() -> Reply {
    Reply::json(
        json!([
            {"id": 1, "name": "admin", "createdOn": "2026-01-01T00:00:00", "isactive": true, "url": "https://admin.stage.example.test"},
            {"id": 3, "name": "acme", "createdOn": "2026-02-01T00:00:00", "isactive": true, "url": "https://acme.stage.example.test"},
            {"id": 4, "name": "old", "createdOn": "2026-03-01T00:00:00", "isactive": false, "url": "https://old.stage.example.test"}
        ])
        .to_string(),
    )
}

fn assert_from_console(stub: &Stub, method: &str, path: &str) {
    let seen = stub.request(method, path);
    assert_eq!(seen.header("origin"), Some(CONSOLE), "{method} {path}");
    assert_eq!(seen.header("gz-site"), None, "{method} {path}");
    assert_eq!(seen.header("authorization"), Some("stub-token"));
}

#[test]
fn lists_sites_from_the_console_with_an_active_column() {
    let stub = Stub::serve(vec![("GET /admin/site", sites_reply())]);
    let dir = work_dir("admin-console", "sites-list");

    let out = gz(&stub, &dir, &["admin", "sites"]);

    assert!(out.status.success(), "{}", text(&out));
    assert_from_console(&stub, "GET", "/admin/site");
    let shown = text(&out);
    assert!(shown.contains("active"), "{shown}");
    let old = shown.lines().find(|line| line.contains("old")).unwrap();
    assert!(old.contains("false"), "{shown}");
}

#[test]
fn adds_a_site_with_the_client_domain() {
    let stub = Stub::serve(vec![
        ("GET /admin/site", sites_reply()),
        ("POST /admin/site", Reply::json("\"Success\"")),
    ]);
    let dir = work_dir("admin-console", "sites-add");

    let out = gz(&stub, &dir, &["admin", "sites", "add", "finance"]);

    assert!(out.status.success(), "{}", text(&out));
    assert_from_console(&stub, "POST", "/admin/site");
    assert_eq!(
        stub.request("POST", "/admin/site").body(),
        json!({"Name": "finance", "Domain": "stage.example.test"})
    );
    assert!(
        text(&out).contains("added site finance; it opens at https://finance.stage.example.test"),
        "{}",
        text(&out)
    );
}

#[test]
fn refuses_a_taken_or_unfit_site_name_before_adding() {
    let stub = Stub::serve(vec![("GET /admin/site", sites_reply())]);
    let dir = work_dir("admin-console", "sites-add-refused");

    let taken = gz(&stub, &dir, &["admin", "sites", "add", "old"]);
    let unfit = gz(&stub, &dir, &["admin", "sites", "add", "Fin-Ance"]);

    assert!(!taken.status.success());
    assert!(
        text(&taken).contains("a site named old already exists (disabled)"),
        "{}",
        text(&taken)
    );
    assert!(!unfit.status.success());
    assert!(text(&unfit).contains("lower-case letters and digits"));
    assert!(stub.all("POST", "/admin/site").is_empty());
}

#[test]
fn disables_a_site_by_name_with_yes() {
    let stub = Stub::serve(vec![
        ("GET /admin/site", sites_reply()),
        ("POST /admin/site/3", Reply::json("\"Success\"")),
    ]);
    let dir = work_dir("admin-console", "sites-disable");

    let refused = gz(&stub, &dir, &["admin", "sites", "disable", "acme"]);
    assert!(!refused.status.success());
    assert!(text(&refused).contains("pass --yes"), "{}", text(&refused));
    assert!(stub.all("POST", "/admin/site/3").is_empty());

    let out = gz(&stub, &dir, &["admin", "sites", "disable", "acme", "--yes"]);

    assert!(out.status.success(), "{}", text(&out));
    assert_from_console(&stub, "POST", "/admin/site/3");
    assert_eq!(
        stub.request("POST", "/admin/site/3").body(),
        json!({"Name": "acme", "Domain": "stage.example.test"})
    );
    assert!(text(&out).contains("disabled site acme"));
}

#[test]
fn a_disabled_site_is_not_disabled_again() {
    let stub = Stub::serve(vec![("GET /admin/site", sites_reply())]);
    let dir = work_dir("admin-console", "sites-disable-twice");

    let out = gz(&stub, &dir, &["admin", "sites", "disable", "old", "--yes"]);

    assert!(!out.status.success());
    assert!(text(&out).contains("site old is already disabled"));
}

#[test]
fn a_403_on_sites_says_who_may_manage_them() {
    let stub = Stub::serve(vec![(
        "GET /admin/site",
        Reply::with("403 Forbidden", JSON, r#"{"message":"Forbidden"}"#),
    )]);
    let dir = work_dir("admin-console", "sites-403");

    let out = gz(&stub, &dir, &["admin", "sites", "list"]);

    assert!(!out.status.success());
    let said = text(&out);
    assert!(said.contains("HTTP 403"), "{said}");
    assert!(
        said.contains("Managing sites is for administrators (the Admin group)"),
        "{said}"
    );
}

fn registry_reply() -> Reply {
    Reply::json(
        json!([
            {"id": 7, "siteName": "acme", "provider": "github", "repositoryId": "123",
             "repositoryName": "etl-jobs", "workspace": "", "organization": "", "region": "",
             "enabled": true, "createdBy": "root", "createdOn": "2026-12-01T00:00:00Z",
             "modifiedBy": "root", "modifiedOn": "2026-12-01T00:00:00Z"},
            {"id": 8, "siteName": "beta", "provider": "gitlab", "repositoryId": "9",
             "repositoryName": "old-repo", "workspace": "", "organization": "", "region": "",
             "enabled": false, "createdBy": "root", "createdOn": "2026-11-01T00:00:00Z",
             "modifiedBy": "ana", "modifiedOn": "2026-12-02T00:00:00Z"}
        ])
        .to_string(),
    )
}

#[test]
fn lists_the_git_registry_from_the_console_and_filters_it() {
    let stub = Stub::serve(vec![(
        "GET /admin/git-repositories/registry",
        registry_reply(),
    )]);
    let dir = work_dir("admin-console", "git-list");

    let all = gz(&stub, &dir, &["admin", "git-repos", "list"]);
    let active = gz(
        &stub,
        &dir,
        &["--json", "admin", "git-repos", "list", "--active"],
    );

    assert!(all.status.success(), "{}", text(&all));
    assert_from_console(&stub, "GET", "/admin/git-repositories/registry");
    let table = text(&all);
    assert!(
        table.contains("etl-jobs") && table.contains("old-repo"),
        "{table}"
    );
    assert!(
        !table.contains("workspace"),
        "unused scope columns hide: {table}"
    );
    let rows: serde_json::Value = serde_json::from_slice(&active.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["repositoryName"], "etl-jobs");
}

#[test]
fn approves_a_repository_with_every_scope_field() {
    let stub = Stub::serve(vec![(
        "POST /admin/git-repositories",
        Reply::json(
            json!({"id": 9, "siteName": "acme", "provider": "azure-devops", "repositoryId": "r-1",
                "repositoryName": "pipelines", "workspace": "", "organization": "contoso",
                "region": "", "enabled": true})
            .to_string(),
        ),
    )]);
    let dir = work_dir("admin-console", "git-add");

    let out = gz(
        &stub,
        &dir,
        &[
            "admin",
            "git-repos",
            "add",
            "--site",
            "acme",
            "--provider",
            "azure-devops",
            "--repository-id",
            "r-1",
            "--name",
            "pipelines",
            "--organization",
            "contoso",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/admin/git-repositories").body(),
        json!({"siteName": "acme", "provider": "azure-devops", "repositoryId": "r-1",
            "repositoryName": "pipelines", "workspace": "", "organization": "contoso",
            "region": ""})
    );
    assert!(
        text(&out).contains("approved pipelines for site acme (registry ID 9)"),
        "{}",
        text(&out)
    );
}

#[test]
fn removes_an_approval_from_the_console() {
    let stub = Stub::serve(vec![(
        "DELETE /admin/git-repositories/7",
        Reply::json(r#"{"success":true}"#),
    )]);
    let dir = work_dir("admin-console", "git-remove");

    let out = gz(&stub, &dir, &["admin", "git-repos", "remove", "7", "--yes"]);

    assert!(out.status.success(), "{}", text(&out));
    assert_from_console(&stub, "DELETE", "/admin/git-repositories/7");
    assert!(text(&out).contains("removed approval 7"));
}

#[test]
fn removing_an_unknown_approval_says_where_to_look() {
    let stub = Stub::serve(vec![(
        "DELETE /admin/git-repositories/99",
        Reply::with(
            "404 Not Found",
            JSON,
            r#"{"message":"Repository registration not found."}"#,
        ),
    )]);
    let dir = work_dir("admin-console", "git-remove-404");

    let out = gz(
        &stub,
        &dir,
        &["admin", "git-repos", "remove", "99", "--yes"],
    );

    assert!(!out.status.success());
    let said = text(&out);
    assert!(said.contains("no active approval with ID 99"), "{said}");
    assert!(
        said.contains("Repository registration not found."),
        "{said}"
    );
}

fn migrations_reply() -> Reply {
    Reply::json(
        json!([
            {"site": "acme", "tracked": true, "version": 68, "latest": 68, "pending": [],
             "changedAfterApply": [], "unknownVersions": []},
            {"site": "beta", "tracked": true, "version": 66, "latest": 68,
             "pending": ["0067_dataset_stream_job.sql", "0068_dataset_shared_window_cost.sql"],
             "changedAfterApply": [], "unknownVersions": []},
            {"site": "gone", "error": "No site named gone"}
        ])
        .to_string(),
    )
}

#[test]
fn shows_each_sites_migration_state_from_the_console() {
    let stub = Stub::serve(vec![("GET /admin/migrations/status", migrations_reply())]);
    let dir = work_dir("admin-console", "migrations");

    let out = gz(&stub, &dir, &["admin", "migrations", "status"]);

    assert!(out.status.success(), "{}", text(&out));
    assert_from_console(&stub, "GET", "/admin/migrations/status");
    let shown = text(&out);
    let beta = shown.lines().find(|line| line.contains("beta")).unwrap();
    assert!(beta.contains("0067_dataset_stream_job.sql"), "{shown}");
    assert!(shown.contains("No site named gone"), "{shown}");
    assert!(
        shown.contains("3 sites: 1 up to date, 1 with pending migrations, 1 unreadable"),
        "{shown}"
    );
}

#[test]
fn migration_status_narrows_to_one_site() {
    let stub = Stub::serve(vec![("GET /admin/migrations/status", migrations_reply())]);
    let dir = work_dir("admin-console", "migrations-site");

    let out = gz(
        &stub,
        &dir,
        &["--json", "admin", "migrations", "status", "--site", "beta"],
    );
    let unknown = gz(
        &stub,
        &dir,
        &["admin", "migrations", "status", "--site", "nope"],
    );

    assert!(out.status.success(), "{}", text(&out));
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["pending"].as_array().unwrap().len(), 2);
    assert!(!unknown.status.success());
    assert!(text(&unknown).contains("no site named nope"));
}

#[test]
fn console_commands_need_the_client() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("admin-console", "no-client");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in ["GZ_CLIENT", "GZ_DOMAIN", "GZ_AUTH_HOST", "GZ_API_KEY"] {
        cmd.env_remove(var);
    }
    let out = cmd
        .current_dir(&dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "admin-console-test")
        .env("GZ_HOST", &stub.base)
        .env("GZ_TOKEN", "stub-token")
        .env("GZ_SITE", "acme")
        .stdin(Stdio::null())
        .args(["admin", "migrations", "status"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(
        text(&out).contains("gz configure --client"),
        "{}",
        text(&out)
    );
    assert!(stub.requests().is_empty());
}
