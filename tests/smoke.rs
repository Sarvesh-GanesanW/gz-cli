use std::path::PathBuf;
use std::process::Command;

fn gz() -> Command {
    let bin = env!("CARGO_BIN_EXE_gz");
    let mut cmd = Command::new(bin);
    cmd.env("GZ_PROFILE", "smoke-test-profile");
    // Never touch the developer's real config, even in tests that forget temp_config.
    cmd.env(
        "XDG_CONFIG_HOME",
        std::env::temp_dir().join("gz-smoke-isolated"),
    );
    for var in [
        "GZ_TOKEN",
        "GZ_HOST",
        "GZ_CLIENT",
        "GZ_SITE",
        "GZ_DOMAIN",
        "GZ_AUTH_HOST",
        "GZ_API_KEY",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn temp_config(cmd: &mut Command, name: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("gz-smoke-{}-{name}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    cmd.env("XDG_CONFIG_HOME", &dir);
    dir
}

#[test]
fn help_lists_all_groups() {
    let out = gz().arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for group in [
        "warehouse",
        "sql",
        "table",
        "jobs",
        "notebooks",
        "models",
        "agents",
        "auth",
        "request",
        "doctor",
        "projects",
        "designer",
        "workspaces",
        "schedules",
        "permissions",
        "connections",
        "usage",
        "update",
    ] {
        assert!(text.contains(group), "missing group {group}");
    }
}

#[test]
fn doctor_json_is_machine_readable_without_auth() {
    let mut cmd = gz();
    temp_config(&mut cmd, "t");
    let out = cmd
        .args(["--json", "doctor", "--offline"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["username"], serde_json::Value::Null);
    assert_eq!(value["tokenSource"], "missing");
    assert!(value["version"].is_string());
}

#[test]
fn error_envelope_is_json() {
    let mut cmd = gz();
    temp_config(&mut cmd, "t");
    let out = cmd
        .args(["--json", "request", "bogus", "GET", "/x"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].as_str().unwrap().contains("unknown service"));
}

#[test]
fn gateway_commands_explain_how_to_load_urls() {
    let mut cmd = gz();
    temp_config(&mut cmd, "t");
    let out = cmd.args(["--json", "rte", "list"]).output().unwrap();
    assert!(!out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].as_str().unwrap().contains("gz auth login"));
}

#[test]
fn configure_and_profile_roundtrip() {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, "t");
    let out = cmd
        .args(["configure", "--client", "dev", "--site", "acme"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut show = gz();
    show.env("XDG_CONFIG_HOME", &dir);
    let out = show.args(["--json", "profile", "show"]).output().unwrap();
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["client"], "dev");
    assert_eq!(value["site"], "acme");
    let mut doctor = gz();
    doctor.env("XDG_CONFIG_HOME", &dir);
    doctor.env("GZ_AUTH_HOST", "http://127.0.0.1:9");
    let out = doctor
        .args(["--json", "doctor", "--offline"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let etl = value["services"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["service"] == "etl")
        .unwrap();
    assert_eq!(
        etl["baseUrl"],
        "https://dev-admin-etlprovider.dev.api.groundzero.cloud"
    );
    assert_eq!(etl["source"], "derived");
}

#[test]
fn completion_emits_script() {
    let out = gz().args(["completion", "bash"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("_gz()"));
}

#[cfg(unix)]
#[test]
fn config_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, "perms");
    let out = cmd
        .args(["configure", "--host", "https://example.test"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let file = dir.join("gz/config.toml");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "config.toml must be 0600");
    let dir_mode = std::fs::metadata(dir.join("gz"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700, "config dir must be 0700");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mut again = gz();
    again.env("XDG_CONFIG_HOME", &dir);
    let out = again.args(["configure", "--site", "x"]).output().unwrap();
    assert!(out.status.success());
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "pre-existing config must be tightened to 0600");
}

#[test]
fn stdin_body_and_raw_token_reach_server() {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
            if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&raw);
        assert!(
            head.starts_with("POST /echo "),
            "unexpected request: {head}"
        );
        assert!(
            head.to_lowercase()
                .contains("authorization: stub-test-token\r\n"),
            "token must be sent raw, like the web app: {head}"
        );
        assert!(
            head.to_lowercase().contains("gz-site: acme"),
            "missing gz-site: {head}"
        );
        let len: usize = head
            .lines()
            .find_map(|l| {
                l.strip_prefix("Content-Length: ")
                    .or_else(|| l.strip_prefix("content-length: "))
            })
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let header_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        while raw.len() < header_end + len {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
        }
        let body = &raw[header_end..header_end + len];
        assert_eq!(body, br#"{"secret":"from-stdin"}"#);
        let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"ok\":true,\"n\":1}";
        socket.write_all(response).unwrap();
    });
    let mut cmd = gz();
    temp_config(&mut cmd, "stdin");
    cmd.env("GZ_HOST", format!("http://127.0.0.1:{port}"))
        .env("GZ_TOKEN", "stub-test-token")
        .env("GZ_SITE", "acme")
        .args(["--json", "request", "data", "POST", "/echo", "--data", "@-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"secret":"from-stdin"}"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value, serde_json::json!({"ok": true, "n": 1}));
    server.join().unwrap();
}

/// Serves one request on a local port and hands back its request line,
/// headers, and body, answering with `reply` (a JSON body).
fn serve_once(reply: &'static str) -> (u16, std::thread::JoinHandle<(String, String)>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| {
                l.to_lowercase()
                    .strip_prefix("content-length: ")
                    .map(str::to_string)
            })
            .map(|v| v.trim().parse().unwrap())
            .unwrap_or(0);
        while raw.len() < header_end + len {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
        }
        let body = String::from_utf8_lossy(&raw[header_end..header_end + len]).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        socket.write_all(response.as_bytes()).unwrap();
        (head, body)
    });
    (port, handle)
}

fn gz_against(port: u16, name: &str) -> Command {
    let mut cmd = gz();
    temp_config(&mut cmd, name);
    cmd.env("GZ_HOST", format!("http://127.0.0.1:{port}"))
        .env("GZ_TOKEN", "stub-test-token");
    cmd
}

#[test]
fn designer_rename_patches_the_name() {
    let (port, server) = serve_once(r#"{"ok":true}"#);
    let out = gz_against(port, "rename")
        .args([
            "--json", "designer", "rename", "dataset", "1888", "new-name",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (head, body) = server.join().unwrap();
    assert!(head.starts_with("PATCH /dataset/1888 "), "{head}");
    assert_eq!(body, r#"{"Name":"new-name"}"#);
}

#[test]
fn log_export_runs_use_the_gateway_query_and_unwrap_runs() {
    let (port, server) = serve_once(r#"{"runs":[{"runId":"r1"}],"total":1}"#);
    let out = gz_against(port, "logruns")
        .args([
            "--json",
            "logs",
            "runs",
            "--trigger",
            "manual",
            "--page-size",
            "5",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (head, _) = server.join().unwrap();
    assert!(
        head.starts_with("GET /log-export/runs?triggerType=manual&limit=5 "),
        "{head}"
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value, serde_json::json!([{"runId": "r1"}]));
}

/// Serves one canned JSON reply and hands back the request head it received.
fn stub_server(reply: &'static str) -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
        socket.write_all(response.as_bytes()).unwrap();
        String::from_utf8_lossy(&raw).to_lowercase()
    });
    (port, handle)
}

/// A signed-in profile pointing every service at the stub.
fn signed_in_profile(name: &str, port: u16) -> Command {
    signed_in_profile_with(name, port, "")
}

/// [`signed_in_profile`] plus extra profile lines.
fn signed_in_profile_with(name: &str, port: u16, extra: &str) -> Command {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, name);
    std::fs::create_dir_all(dir.join("gz")).unwrap();
    std::fs::write(
        dir.join("gz/config.toml"),
        format!(
            "current_profile = \"smoke-test-profile\"\n\n[profiles.smoke-test-profile]\nhost = \"http://127.0.0.1:{port}\"\nsite = \"acme\"\ntoken = \"id-token\"\n{extra}"
        ),
    )
    .unwrap();
    cmd
}

/// A signed-in profile on client `stage` at `example.test`, site `acme`,
/// every service at the stub.
fn tenant_profile(name: &str, port: u16) -> Command {
    signed_in_profile_with(
        name,
        port,
        "client = \"stage\"\ndomain = \"example.test\"\n",
    )
}

#[test]
fn user_admin_sends_the_id_token_and_reads_flat_users() {
    // identity-management users.routes.mjs `/listUsers`: flat rows, no page token.
    let (port, server) = stub_server(
        r#"[{"username":"ana","email":"ana@x.test","enabled":true,"createdOn":"2026-12-01T00:00:00.000Z"},{"username":"bo","email":"bo@x.test","enabled":false,"createdOn":"2026-12-02T00:00:00.000Z"}]"#,
    );
    let out = signed_in_profile("admin", port)
        .args(["admin", "users", "list", "--limit", "5"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("get /listusers "), "{head}");
    assert!(head.contains("authorization: id-token\r\n"), "{head}");
    let table = String::from_utf8_lossy(&out.stdout);
    for cell in ["ana@x.test", "bo@x.test"] {
        assert!(table.contains(cell), "{table}");
    }
}

#[test]
fn user_admin_works_on_a_profile_saved_without_an_access_token() {
    let (port, server) = stub_server(r#"{"Username":"ana","UserAttributes":[]}"#);
    let out = signed_in_profile("admin-get", port)
        .args(["--json", "admin", "users", "get", "ana"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("get /getuser?username=ana "), "{head}");
    assert!(head.contains("authorization: id-token\r\n"), "{head}");
}

#[test]
fn user_admin_list_refuses_a_limit_past_one_cognito_page() {
    let out = signed_in_profile("admin-limit", 9)
        .args(["admin", "users", "list", "--limit", "61"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("at most 60 users"), "{err}");
}

#[test]
fn group_list_reads_bare_group_names() {
    // identity-management groups.routes.mjs `/listGroups`: an array of names.
    let (port, server) = stub_server(r#"["Admin","analysts"]"#);
    let out = signed_in_profile("groups", port)
        .args(["admin", "groups", "list"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("get /listgroups "), "{head}");
    let table = String::from_utf8_lossy(&out.stdout);
    for name in ["Admin", "analysts"] {
        assert!(table.contains(name), "{table}");
    }
}

#[test]
fn sender_emails_come_from_the_admin_console() {
    let (port, server) = stub_server(r#"[]"#);
    let out = tenant_profile("emails", port)
        .args(["--json", "admin", "emails", "list"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(
        head.starts_with("get /notification/identity/list "),
        "{head}"
    );
    assert!(
        head.contains("origin: https://admin.stage.example.test\r\n"),
        "{head}"
    );
    assert!(!head.contains("gz-site:"), "{head}");
}

#[test]
fn the_bill_comes_from_the_admin_console() {
    let (port, server) = stub_server(r#"{"bill":[]}"#);
    let out = tenant_profile("bill", port)
        .args([
            "--json", "admin", "billing", "--year", "2026", "--month", "11",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("post /admin/client/bill "), "{head}");
    assert!(
        head.contains("origin: https://admin.stage.example.test\r\n"),
        "{head}"
    );
}

#[test]
fn site_settings_stay_on_the_tenant_site() {
    let (port, server) = stub_server(r#"{}"#);
    let out = tenant_profile("site-setting", port)
        .args(["--json", "sites", "get", "theme"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("get /admin/sitesetting/theme "), "{head}");
    assert!(
        head.contains("origin: https://acme.stage.example.test\r\n"),
        "{head}"
    );
    assert!(head.contains("gz-site: acme\r\n"), "{head}");
}

#[test]
fn request_takes_gen2_gateway_names() {
    let (port, server) = stub_server(r#"{}"#);
    let out = signed_in_profile("request-gen2", port)
        .args(["--json", "request", "projects", "GET", "/projects"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(server.join().unwrap().starts_with("get /projects "));
}

#[test]
fn column_tags_are_written_with_if_match() {
    let (port, server) = stub_server(r#"{"version":4,"tags":{"pii":"yes"}}"#);
    let out = signed_in_profile("coltags", port)
        .args([
            "--json",
            "tags",
            "column-set",
            "wh",
            "ns",
            "orders",
            "7",
            "--tag",
            "pii=yes",
            "--version",
            "3",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(
        head.starts_with("put /lakehouse/tags/wh/tables/ns/orders/columns/7/tags "),
        "{head}"
    );
    assert!(head.contains("if-match: \"3\"\r\n"), "{head}");
    assert!(head.contains("x-access-type: web\r\n"), "{head}");
    assert!(head.contains("authorization: id-token\r\n"), "{head}");
}

const TEST_KEY: &str = "sk_ci_ana_k1.s3cret";

/// A profile pointing every service at `host`, with an API key and,
/// optionally, a signed-in user's token.
fn key_profile(name: &str, host: &str, with_user: bool) -> Command {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, name);
    std::fs::create_dir_all(dir.join("gz")).unwrap();
    let user = if with_user {
        "token = \"id-token\"\n"
    } else {
        ""
    };
    std::fs::write(
        dir.join("gz/config.toml"),
        format!(
            "current_profile = \"smoke-test-profile\"\n\n[profiles.smoke-test-profile]\nhost = \"{host}\"\nsite = \"acme\"\napi_key = \"{TEST_KEY}\"\n{user}"
        ),
    )
    .unwrap();
    cmd
}

#[test]
fn api_key_goes_to_the_etl_provider_as_bearer() {
    let (port, server) = stub_server(r#"{"items":[]}"#);
    let out = key_profile("key-etl", &format!("http://127.0.0.1:{port}"), false)
        .args(["--json", "jobs", "metrics"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.starts_with("get /etl/consumption-metrics "), "{head}");
    assert!(
        head.contains(&format!(
            "authorization: bearer {}\r\n",
            TEST_KEY.to_lowercase()
        )),
        "{head}"
    );
}

#[test]
fn key_only_callers_are_refused_where_keys_do_not_work() {
    let out = key_profile("key-refuse", "http://127.0.0.1:9", false)
        .args(["warehouse", "list"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("gz auth login"), "{stderr}");
    assert!(stderr.contains("lakehouse"), "{stderr}");
}

#[test]
fn a_signed_in_user_wins_over_a_stored_key() {
    let (port, server) = stub_server(r#"{"items":[]}"#);
    let out = key_profile("key-user", &format!("http://127.0.0.1:{port}"), true)
        .args(["--json", "jobs", "metrics"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.contains("authorization: id-token\r\n"), "{head}");
    assert!(!head.contains("sk_"), "{head}");
}

#[test]
fn an_explicit_env_key_wins_for_jobs_but_not_for_the_lakehouse() {
    let (port, server) = stub_server(r#"{"items":[]}"#);
    let out = key_profile("key-env", &format!("http://127.0.0.1:{port}"), true)
        .env("GZ_API_KEY", "sk_env_bob_k2.other")
        .args(["--json", "jobs", "metrics"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(server
        .join()
        .unwrap()
        .contains("authorization: bearer sk_env_bob_k2.other\r\n"));

    let (port, server) = stub_server(r#"{"response":[]}"#);
    let out = key_profile("key-env-lh", &format!("http://127.0.0.1:{port}"), true)
        .env("GZ_API_KEY", "sk_env_bob_k2.other")
        .args(["--json", "warehouse", "list"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(head.contains("authorization: id-token\r\n"), "{head}");
}

#[test]
fn api_keys_never_travel_over_plain_http_to_other_hosts() {
    let out = key_profile("key-http", "http://example.test", false)
        .args(["jobs", "metrics"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("plain http"), "{stderr}");
}

#[test]
fn api_key_login_rejects_things_that_are_not_keys() {
    use std::io::Write;
    let mut cmd = gz();
    temp_config(&mut cmd, "key-login");
    let mut child = cmd
        .env("GZ_CLIENT", "stage")
        .env("GZ_SITE", "preview")
        .args(["auth", "login", "--api-key"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"eyJ.not.a-key\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("doesn't look like a Groundzero API key"),
        "{stderr}"
    );
}

/// A gz command on `dir`'s config without the helper's GZ_PROFILE, so
/// `--profile` is what picks the profile.
fn gz_in(dir: &std::path::Path) -> Command {
    let mut cmd = gz();
    cmd.env_remove("GZ_PROFILE");
    cmd.env("XDG_CONFIG_HOME", dir);
    cmd
}

fn profiles(dir: &std::path::Path) -> Vec<serde_json::Value> {
    let out = gz_in(dir)
        .args(["--json", "profile", "list"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

fn signed_in_config(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("gz")).unwrap();
    std::fs::write(
        dir.join("gz/config.toml"),
        r#"current_profile = "default"

[profiles.default]
client = "stage"
domain = "example.test"
site = "preview"
token = "eyJ.header.payload.SECRET9876"
refresh_token = "refreshSECRET5432"
access_token = "accessSECRET1111"
username = "sagatest"
cognito_pool_id = "ap-south-1_pool"
cognito_client_id = "client123"

[profiles.default.gateways]
data = "https://data.example.test"
"#,
    )
    .unwrap();
}

#[test]
fn configure_writes_the_profile_the_flag_names_and_leaves_the_current_one() {
    let mut first = gz();
    let dir = temp_config(&mut first, "profile-flag");
    first.env_remove("GZ_PROFILE");
    let out = first
        .args(["configure", "--client", "stage", "--site", "preview"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for args in [
        [
            "--profile",
            "dev",
            "configure",
            "--client",
            "dev",
            "--site",
            "dev",
        ],
        [
            "configure",
            "--profile",
            "dev2",
            "--client",
            "dev",
            "--site",
            "x",
        ],
    ] {
        let out = gz_in(&dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let rows = profiles(&dir);
    let find = |name: &str| rows.iter().find(|r| r["name"] == name).cloned().unwrap();
    assert_eq!(
        (
            find("default")["client"].clone(),
            find("default")["site"].clone()
        ),
        ("stage".into(), "preview".into())
    );
    assert_eq!(find("default")["current"], true);
    assert_eq!(
        (find("dev")["client"].clone(), find("dev")["site"].clone()),
        ("dev".into(), "dev".into())
    );
    assert_eq!(find("dev2")["site"], "x");

    let out = gz_in(&dir)
        .args(["--json", "--profile", "dev", "profile", "show"])
        .output()
        .unwrap();
    let shown: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(shown["name"], "dev");
}

#[test]
fn configure_dry_run_never_prints_tokens() {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, "dry-run-tokens");
    signed_in_config(&dir);
    let out = gz_in(&dir)
        .args(["configure", "--site", "other", "--dry-run"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("SECRET"), "{text}");
    assert!(text.contains("…9876"), "{text}");
}

#[test]
fn pointing_a_profile_at_another_environment_signs_it_out_but_a_new_site_does_not() {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, "env-change");
    signed_in_config(&dir);
    let out = gz_in(&dir)
        .args(["configure", "--site", "other"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        profiles(&dir)[0]["authenticated"],
        true,
        "a new site keeps the sign-in"
    );

    let out = gz_in(&dir)
        .args(["configure", "--client", "dev", "--dry-run"])
        .output()
        .unwrap();
    let preview: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(preview["signsOut"], true);
    assert!(
        profiles(&dir)[0]["authenticated"] == true,
        "a dry run changes nothing"
    );

    let out = gz_in(&dir)
        .args(["configure", "--client", "dev"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("gz auth login"));
    assert_eq!(profiles(&dir)[0]["authenticated"], false);
    let saved = std::fs::read_to_string(dir.join("gz/config.toml")).unwrap();
    for gone in [
        "SECRET",
        "ap-south-1_pool",
        "client123",
        "data.example.test",
        "sagatest",
    ] {
        assert!(!saved.contains(gone), "{gone} should be dropped:\n{saved}");
    }
}

#[test]
fn a_local_web_app_address_is_kept_and_only_http_on_localhost_is_allowed() {
    let mut cmd = gz();
    let dir = temp_config(&mut cmd, "web-url");
    signed_in_config(&dir);
    let out = gz_in(&dir)
        .args(["configure", "--web-url", "http://example.com"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("http on localhost"));
    assert_eq!(
        profiles(&dir)[0]["authenticated"],
        true,
        "a refused change changes nothing"
    );

    let out = gz_in(&dir)
        .args([
            "configure",
            "--web-url",
            "http://dev.dev.local.localhost:3000/",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let saved = std::fs::read_to_string(dir.join("gz/config.toml")).unwrap();
    assert!(
        saved.contains("web_url = \"http://dev.dev.local.localhost:3000\""),
        "{saved}"
    );
    // Another web app means another sign-in.
    assert_eq!(profiles(&dir)[0]["authenticated"], false);

    let out = gz_in(&dir)
        .args(["configure", "--web-url", ""])
        .output()
        .unwrap();
    assert!(out.status.success());
    let saved = std::fs::read_to_string(dir.join("gz/config.toml")).unwrap();
    assert!(!saved.contains("web_url"), "{saved}");
}

#[test]
fn requests_carry_the_local_web_app_as_origin() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut chunk).unwrap();
            raw.extend_from_slice(&chunk[..n]);
        }
        let head = String::from_utf8_lossy(&raw).to_lowercase();
        let response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        socket.write_all(response).unwrap();
        head
    });
    let mut cmd = gz();
    temp_config(&mut cmd, "origin");
    let out = cmd
        .env("GZ_HOST", format!("http://127.0.0.1:{port}"))
        .env("GZ_TOKEN", "stub-test-token")
        .env("GZ_SITE", "dev")
        .env("GZ_WEB_URL", "http://dev.dev.local.localhost:3000/")
        .args(["--json", "request", "data", "GET", "/ping"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = server.join().unwrap();
    assert!(
        head.contains("origin: http://dev.dev.local.localhost:3000\r\n"),
        "{head}"
    );
}

/// Answers each connection with the next `(status line, content type, body)`.
fn serve_sequence(
    replies: &'static [(&'static str, &'static str, &'static str)],
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let mut heads = Vec::new();
        for (status, content_type, body) in replies {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = socket.read(&mut chunk).unwrap();
                raw.extend_from_slice(&chunk[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_string)
                })
                .map(|v| v.trim().parse().unwrap())
                .unwrap_or(0);
            while raw.len() < header_end + len {
                let n = socket.read(&mut chunk).unwrap();
                raw.extend_from_slice(&chunk[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).unwrap();
            heads.push(String::from_utf8_lossy(&raw).to_string());
        }
        heads
    });
    (port, handle)
}

#[test]
fn a_paused_agent_run_exits_non_zero_and_says_how_to_answer() {
    const REPLIES: &[(&str, &str, &str)] = &[
        (
            "200 OK",
            "application/json",
            r#"{"runId":"run-1","sessionId":"s-1"}"#,
        ),
        (
            "200 OK",
            "text/event-stream",
            "data: {\"type\":\"interrupted\",\"runId\":\"run-1\"}\n\n",
        ),
        (
            "200 OK",
            "application/json",
            r#"{"result":{"interrupts":[{"id":"i-1","toolName":"delete_dataset"}]}}"#,
        ),
    ];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "paused-invoke")
        .args([
            "agents",
            "invoke",
            "0a5e1c2d-0000-4000-8000-00000000a001",
            "do it",
        ])
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        !out.status.success(),
        "a paused run must not exit 0: {stderr}"
    );
    assert!(stderr.contains("delete_dataset"), "{stderr}");
    assert!(
        stderr.contains("gz agents resume 0a5e1c2d-0000-4000-8000-00000000a001 run-1"),
        "{stderr}"
    );
    assert!(stderr.contains("i-1"), "{stderr}");
    let heads = server.join().unwrap();
    assert!(
        heads[2].starts_with("GET /v1/agents/0a5e1c2d-0000-4000-8000-00000000a001/runs/run-1 "),
        "{}",
        heads[2]
    );
}

#[test]
fn flows_are_hidden_from_help() {
    let out = gz().arg("--help").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("Flow Builder"), "{text}");
}

#[test]
fn a_missing_flows_api_points_at_teams() {
    const REPLIES: &[(&str, &str, &str)] = &[(
        "404 Not Found",
        "application/json",
        r#"{"detail":"Not Found"}"#,
    )];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "flows-404")
        .args(["flows", "list"])
        .output()
        .unwrap();

    server.join().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("team"), "{stderr}");
    assert!(!stderr.contains("HTTP 404"), "{stderr}");
}

#[test]
fn sub_agent_edits_send_the_version_they_read() {
    const REPLIES: &[(&str, &str, &str)] = &[
        (
            "200 OK",
            "application/json",
            r#"{"version":7,"subAgents":[]}"#,
        ),
        (
            "200 OK",
            "application/json",
            r#"{"version":8,"subAgents":[{"agentId":"0a5e1c2d-0000-4000-8000-00000000c001","alias":"billing"}]}"#,
        ),
    ];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "edit-sub-agents")
        .args([
            "--json",
            "agents",
            "add-sub-agent",
            "0a5e1c2d-0000-4000-8000-00000000a001",
            "0a5e1c2d-0000-4000-8000-00000000c001",
            "--alias",
            "billing",
        ])
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let heads = server.join().unwrap();
    assert!(
        heads[1].starts_with("PATCH /v1/agents/0a5e1c2d-0000-4000-8000-00000000a001 "),
        "{}",
        heads[1]
    );
    assert!(heads[1].contains(r#""expectedVersion":7"#), "{}", heads[1]);
}

const PROJECT_JOBS: &str = r#"[{"Id":3013,"Name":"DQC"},{"Id":3112,"Name":"dq_gate"}]"#;

/// The request lines (`METHOD /path?query`) of each request served.
fn request_lines(heads: &[String]) -> Vec<String> {
    heads
        .iter()
        .map(|head| {
            let line = head.lines().next().unwrap_or_default();
            line.rsplit_once(' ').map_or(line, |(l, _)| l).to_string()
        })
        .collect()
}

#[test]
fn delete_job_takes_the_project_and_the_job_like_job_does() {
    const REPLIES: &[(&str, &str, &str)] = &[
        ("200 OK", "application/json", PROJECT_JOBS),
        ("200 OK", "application/json", r#"{"success":true}"#),
    ];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "delete-job-two")
        .args(["--json", "projects", "delete-job", "1999", "3112"])
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        request_lines(&server.join().unwrap()),
        [
            "GET /etl/etlJobs/1999/jobs",
            "DELETE /etl/etlJobs/jobs/3112"
        ]
    );
}

#[test]
fn delete_job_still_takes_the_job_alone() {
    let (port, server) = serve_once(r#"{"success":true}"#);

    let out = gz_against(port, "delete-job-one")
        .args(["--json", "projects", "delete-job", "3112"])
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (head, _) = server.join().unwrap();
    assert!(head.starts_with("DELETE /etl/etlJobs/jobs/3112 "), "{head}");
}

#[test]
fn a_job_outside_the_project_given_is_not_deleted() {
    const REPLIES: &[(&str, &str, &str)] = &[("200 OK", "application/json", PROJECT_JOBS)];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "delete-job-wrong")
        .args(["projects", "delete-job", "1999", "4000"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("project 1999 has no job 4000; `gz projects jobs 1999` lists its jobs"),
        "{stderr}"
    );
    assert_eq!(
        request_lines(&server.join().unwrap()),
        ["GET /etl/etlJobs/1999/jobs"],
        "nothing is deleted"
    );
}

#[test]
fn job_runs_reads_the_run_history_the_web_app_shows() {
    const REPLIES: &[(&str, &str, &str)] = &[
        ("200 OK", "application/json", PROJECT_JOBS),
        (
            "200 OK",
            "application/json",
            r#"{"items":[{"executionId":"e1","status":"failed","jobId":3013}]}"#,
        ),
    ];
    let (port, server) = serve_sequence(REPLIES);

    let out = gz_against(port, "job-runs")
        .args(["--json", "projects", "job-runs", "1999", "3013"])
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shown: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(shown[0]["executionId"], "e1");
    let lines = request_lines(&server.join().unwrap());
    assert!(
        lines[1].starts_with("GET /etl/consumption-metrics?jobId=3013&workloadType=job&"),
        "the gateway's /runs route is shadowed: {lines:?}"
    );
}

#[test]
fn rename_job_and_unpublish_take_the_project_first_or_leave_it_out() {
    const REPLIES: &[(&str, &str, &str)] = &[
        ("200 OK", "application/json", PROJECT_JOBS),
        ("200 OK", "application/json", r#"{"success":true}"#),
        ("200 OK", "application/json", r#"{"success":true}"#),
        ("200 OK", "application/json", PROJECT_JOBS),
        ("200 OK", "application/json", r#"{"success":true}"#),
    ];
    let (port, server) = serve_sequence(REPLIES);
    let run = |args: &[&str]| {
        let out = gz_against(port, "rename-unpublish")
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run(&["projects", "rename-job", "1999", "3013", "dqc-v2"]);
    run(&["projects", "rename-job", "3013", "dqc-v3"]);
    run(&["projects", "unpublish", "1999", "3112", "dq-gate"]);

    let heads = server.join().unwrap();
    assert_eq!(
        request_lines(&heads),
        [
            "GET /etl/etlJobs/1999/jobs",
            "PATCH /etl/etlJobs/jobs/3013",
            "PATCH /etl/etlJobs/jobs/3013",
            "GET /etl/etlJobs/1999/jobs",
            "DELETE /etl/etlJobs/publish/3112/dq-gate",
        ]
    );
    assert!(heads[1].ends_with(r#"{"Name":"dqc-v2"}"#), "{}", heads[1]);
    assert!(heads[2].ends_with(r#"{"Name":"dqc-v3"}"#), "{}", heads[2]);
}
