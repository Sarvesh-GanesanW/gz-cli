//! `gz fs get`, `put`, `cp` and `mv` against a stub file manager: the exact
//! requests (routes, fields, multipart parts) and what gz prints and saves.
//! Each run has its own config and working folder; nothing leaves
//! 127.0.0.1.

mod route_stub;

use route_stub::{plain, work_dir, Reply, Stub, JSON};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

fn gz_at(base: &str, dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gz"));
    for var in ["GZ_AUTH_HOST", "GZ_API_KEY", "GZ_WEB_URL"] {
        cmd.env_remove(var);
    }
    cmd.current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("GZ_PROFILE", "fs-files-test")
        .env("GZ_HOST", base)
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

/// One request as the scripted server saw it.
#[derive(Clone, Debug)]
struct Call {
    path: String,
    raw: Vec<u8>,
}

impl Call {
    fn body(&self) -> Value {
        serde_json::from_slice(&self.raw).unwrap_or(Value::Null)
    }
}

type Script = fn(&Call) -> (&'static str, String);

/// A server whose answer depends on the request, for replies that change
/// from call to call.
fn scripted(script: Script) -> (String, Arc<Mutex<Vec<Call>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let Some(call) = read_call(&mut stream) else {
                continue;
            };
            seen.lock().unwrap().push(call.clone());
            let (status, body) = script(&call);
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).ok();
        }
    });
    (base, log)
}

fn read_call(stream: &mut TcpStream) -> Option<Call> {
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
    let length = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while raw.len() < head_end + length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let target = head.lines().next()?.split_whitespace().nth(1)?.to_string();
    Some(Call {
        path: target.split('?').next()?.to_string(),
        raw: raw[head_end..(head_end + length).min(raw.len())].to_vec(),
    })
}

#[test]
fn one_path_downloads_that_file() {
    let stub = Stub::serve(vec![(
        "POST /api/storage/getFile",
        Reply::with("200 OK", "text/csv", "id,total\n1,9\n"),
    )]);
    let dir = work_dir("fs-files", "get-one");

    let out = gz_at(
        &stub.base,
        &dir,
        &[
            "fs",
            "get",
            "--connection",
            "landing",
            "--path",
            "raw/orders.csv",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/api/storage/getFile").body(),
        json!({"ConnectionName": "landing", "fileNameWithPrefix": "raw/orders.csv"})
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("orders.csv")).unwrap(),
        "id,total\n1,9\n"
    );
}

#[test]
fn several_paths_download_one_zip() {
    let stub = Stub::serve(vec![(
        "POST /api/storage/getFiles",
        Reply::with("200 OK", "application/zip", "PK-zip-bytes"),
    )]);
    let dir = work_dir("fs-files", "get-many");

    let out = gz_at(
        &stub.base,
        &dir,
        &[
            "fs",
            "get",
            "--connection",
            "landing",
            "--path",
            "raw/a.csv",
            "--path",
            "raw/b.csv",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/api/storage/getFiles").body(),
        json!({"ConnectionName": "landing", "fileNames": ["raw/a.csv", "raw/b.csv"]})
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("landing.zip")).unwrap(),
        "PK-zip-bytes"
    );
    assert!(
        text(&out).contains("saved landing.zip (2 files"),
        "{}",
        text(&out)
    );
}

#[test]
fn files_sharing_a_name_are_not_zipped_together() {
    let stub = Stub::serve(vec![]);
    let dir = work_dir("fs-files", "get-clash");

    let out = gz_at(
        &stub.base,
        &dir,
        &[
            "fs",
            "get",
            "--connection",
            "landing",
            "--path",
            "x/a.csv",
            "--path",
            "y/a.csv",
        ],
    );

    assert!(!out.status.success());
    assert!(text(&out).contains("more than one file is named a.csv"));
    assert!(stub.requests().is_empty());
}

#[test]
fn uploads_each_file_into_the_folder() {
    let stub = Stub::serve(vec![(
        "POST /api/storage/uploadFile",
        Reply::json(r#"{"success":true,"message":"File uploaded successfully."}"#),
    )]);
    let dir = work_dir("fs-files", "put-many");
    std::fs::write(dir.join("a.csv"), "alpha").unwrap();
    std::fs::write(dir.join("b.csv"), "beta").unwrap();

    let out = gz_at(
        &stub.base,
        &dir,
        &[
            "fs",
            "put",
            "--connection",
            "landing",
            "--dir",
            "/raw/2024/",
            "a.csv",
            "b.csv",
        ],
    );

    assert!(out.status.success(), "{}", text(&out));
    let uploads = stub.all("POST", "/api/storage/uploadFile");
    assert_eq!(uploads.len(), 2);
    for (upload, (name, content)) in uploads.iter().zip([("a.csv", "alpha"), ("b.csv", "beta")]) {
        let body = String::from_utf8_lossy(&upload.raw);
        assert!(
            body.contains(&format!("name=\"file\"; filename=\"{name}\"")),
            "{body}"
        );
        assert!(body.contains(content), "{body}");
        assert!(
            body.contains(r#"{"ConnectionName":"landing","filePath":"raw/2024"}"#),
            "{body}"
        );
    }
    let shown = text(&out);
    assert!(
        shown.contains("raw/2024/a.csv") && shown.contains("raw/2024/b.csv"),
        "{shown}"
    );
}

#[test]
fn one_refused_upload_does_not_hide_the_others() {
    fn script(call: &Call) -> (&'static str, String) {
        if String::from_utf8_lossy(&call.raw).contains("filename=\"secret.csv\"") {
            let refusal = r#"{"success":false,"message":"You do not have permission to use this storage connection."}"#;
            return ("403 FORBIDDEN", refusal.to_string());
        }
        ("200 OK", r#"{"success":true}"#.to_string())
    }
    let (base, seen) = scripted(script);
    let dir = work_dir("fs-files", "put-partial");
    std::fs::write(dir.join("secret.csv"), "x").unwrap();
    std::fs::write(dir.join("ok.csv"), "y").unwrap();

    let out = gz_at(
        &base,
        &dir,
        &[
            "fs",
            "put",
            "--connection",
            "landing",
            "secret.csv",
            "ok.csv",
        ],
    );

    assert!(!out.status.success());
    assert_eq!(seen.lock().unwrap().len(), 2);
    let shown = text(&out);
    assert!(shown.contains("You do not have permission"), "{shown}");
    assert!(shown.contains("uploaded"), "{shown}");
    assert!(shown.contains("1 of 2 files were not uploaded"), "{shown}");
    assert!(shown.contains("gz fs connections"), "{shown}");
}

#[test]
fn copy_sends_the_pairs_then_resends_what_was_unfinished() {
    fn script(call: &Call) -> (&'static str, String) {
        let files = call.body()["files"].as_array().cloned().unwrap_or_default();
        let reply = if files.len() == 2 {
            json!({"success": true,
                "done": [{"from": "raw/a.csv", "to": "archive/a.csv", "bytes": 2048}],
                "skipped": [], "failed": [], "unfinished": [files[1]]})
        } else {
            json!({"success": true, "done": [], "skipped": [],
                "failed": [{"from": "raw/b.csv", "to": "archive/b.csv",
                    "message": "A file already exists at the target."}],
                "unfinished": []})
        };
        ("200 OK", reply.to_string())
    }
    let (base, seen) = scripted(script);
    let dir = work_dir("fs-files", "cp");

    let out = gz_at(
        &base,
        &dir,
        &[
            "fs",
            "cp",
            "--connection",
            "landing",
            "--to-connection",
            "archive-bucket",
            "--to-dir",
            "archive",
            "raw/a.csv",
            "raw/b.csv",
        ],
    );

    assert!(!out.status.success(), "a failed file fails the command");
    let calls = seen.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].path, "/api/storage/copyFiles");
    assert_eq!(
        calls[0].body(),
        json!({"ConnectionName": "landing", "TargetConnectionName": "archive-bucket",
            "overwrite": "fail",
            "files": [{"from": "raw/a.csv", "to": "archive/a.csv"},
                      {"from": "raw/b.csv", "to": "archive/b.csv"}]})
    );
    assert_eq!(
        calls[1].body()["files"],
        json!([{"from": "raw/b.csv", "to": "archive/b.csv"}])
    );
    let shown = text(&out);
    assert!(shown.contains("2.0 KB"), "{shown}");
    assert!(
        shown.contains("A file already exists at the target."),
        "{shown}"
    );
    assert!(shown.contains("copied 1, 1 failed"), "{shown}");
    assert!(shown.contains("1 of 2 files were not copied"), "{shown}");
}

#[test]
fn move_with_replace_asks_first_then_sends_overwrite_replace() {
    let stub = Stub::serve(vec![(
        "POST /api/storage/moveFiles",
        Reply::json(
            json!({"success": true,
                "done": [{"from": "raw/a.csv", "to": "raw/renamed.csv", "bytes": 5}],
                "skipped": [], "failed": [], "unfinished": []})
            .to_string(),
        ),
    )]);
    let dir = work_dir("fs-files", "mv");
    let args = [
        "fs",
        "mv",
        "--connection",
        "landing",
        "--to",
        "raw/renamed.csv",
        "--overwrite",
        "replace",
        "raw/a.csv",
    ];

    let unconfirmed = gz_at(&stub.base, &dir, &args);
    assert!(!unconfirmed.status.success());
    assert!(text(&unconfirmed).contains("pass --yes"));
    assert!(stub.requests().is_empty());

    let mut confirmed = args.to_vec();
    confirmed.push("--yes");
    let out = gz_at(
        &stub.base,
        &dir,
        &["--json"]
            .iter()
            .chain(&confirmed)
            .copied()
            .collect::<Vec<_>>(),
    );

    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        stub.request("POST", "/api/storage/moveFiles").body(),
        json!({"ConnectionName": "landing", "overwrite": "replace",
            "files": [{"from": "raw/a.csv", "to": "raw/renamed.csv"}]})
    );
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["done"][0]["to"], "raw/renamed.csv");
}

#[test]
fn a_refused_connection_names_the_server_reason() {
    let stub = Stub::serve(vec![(
        "POST /api/storage/copyFiles",
        Reply::with(
            "403 FORBIDDEN",
            JSON,
            r#"{"success":false,"message":"You do not have permission to use this storage connection."}"#,
        ),
    )]);
    let dir = work_dir("fs-files", "cp-403");

    let out = gz_at(
        &stub.base,
        &dir,
        &[
            "fs",
            "cp",
            "--connection",
            "finance",
            "--to",
            "b.csv",
            "a.csv",
        ],
    );

    assert!(!out.status.success());
    let said = text(&out);
    assert!(
        said.contains("You do not have permission to use this storage connection."),
        "{said}"
    );
    assert!(
        said.contains("`gz fs connections` lists the ones you can"),
        "{said}"
    );
}
