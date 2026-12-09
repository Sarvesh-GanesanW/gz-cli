//! A scripted HTTP server keyed by `METHOD path`, recording each request
//! with its headers and raw body, and a `gz` runner isolated from the
//! user's config. `{BASE}` in a reply body becomes the server's own
//! address (for presigned upload URLs).

// Each test file that includes this module uses only part of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::Value;

pub const JSON: &str = "application/json";
pub const SSE: &str = "text/event-stream";
pub const OK: &str = "200 OK";

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub raw: Vec<u8>,
}

impl Seen {
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    pub fn body(&self) -> Value {
        serde_json::from_slice(&self.raw).unwrap_or(Value::Null)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The query string's pairs, decoded.
    pub fn query(&self) -> Vec<(String, String)> {
        let Some((_, query)) = self.target.split_once('?') else {
            return Vec::new();
        };
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| (decode(k), decode(v)))
            .collect()
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// One scripted reply: status line, content type, extra headers, body.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: &'static str,
    pub kind: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Reply {
    pub fn json(body: impl Into<String>) -> Self {
        Self::with(OK, JSON, body)
    }

    pub fn with(status: &'static str, kind: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            kind,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

pub struct Stub {
    pub base: String,
    log: Arc<Mutex<Vec<Seen>>>,
}

impl Stub {
    pub fn serve(routes: Vec<(&'static str, Reply)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: HashMap<&'static str, Reply> = routes
            .into_iter()
            .map(|(key, mut reply)| {
                reply.body = reply.body.replace("{BASE}", &base);
                (key, reply)
            })
            .collect();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let Some(request) = read(&mut stream) else {
                    continue;
                };
                let key = format!("{} {}", request.method, request.path());
                seen.lock().unwrap().push(request);
                match routes.get(key.as_str()) {
                    Some(reply) => respond(&mut stream, reply),
                    None => respond(
                        &mut stream,
                        &Reply::with("404 Not Found", JSON, r#"{"detail":"Not Found"}"#),
                    ),
                }
            }
        });
        Self { base, log }
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }

    pub fn all(&self, method: &str, path: &str) -> Vec<Seen> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == method && r.path() == path)
            .collect()
    }

    pub fn request(&self, method: &str, path: &str) -> Seen {
        self.all(method, path)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no {method} {path} in {:?}", self.requests()))
    }

    /// Runs gz against this server from `dir`, with config kept in `dir`.
    pub fn gz(&self, dir: &std::path::Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gz"))
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("GZ_PROFILE", "route-stub-test")
            .env("GZ_HOST", &self.base)
            .env("GZ_TOKEN", "stub-token")
            .env("GZ_SITE", "acme")
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    }
}

/// A fresh, empty working folder for one test.
pub fn work_dir(suite: &str, name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gz-{suite}-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A run's event stream: each event with an id, then `[DONE]`.
pub fn sse(events: &[Value]) -> String {
    let mut body = String::new();
    for (i, event) in events.iter().enumerate() {
        body.push_str(&format!("id: {}\ndata: {event}\n\n", i + 1));
    }
    body + "data: [DONE]\n\n"
}

/// Output with ANSI colour codes removed.
pub fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn read(stream: &mut TcpStream) -> Option<Seen> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let headers: Vec<(String, String)> = head
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    let length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    while raw.len() < head_end + length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let mut first = head.lines().next()?.split_whitespace();
    Some(Seen {
        method: first.next()?.to_string(),
        target: first.next()?.to_string(),
        headers,
        raw: raw[head_end..(head_end + length).min(raw.len())].to_vec(),
    })
}

fn respond(stream: &mut TcpStream, reply: &Reply) {
    let extra: String = reply
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        reply.status,
        reply.kind,
        reply.body.len()
    );
    stream.write_all(head.as_bytes()).ok();
    stream.write_all(reply.body.as_bytes()).ok();
}
