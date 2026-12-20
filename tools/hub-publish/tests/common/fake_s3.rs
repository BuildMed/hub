//! An in-process fake of R2's S3-compatible API, for the upload tests (#16).
//!
//! It speaks plain HTTP/1.1 on a loopback port, checks every request's SigV4
//! signature and payload hash (a bad one gets 403), and implements what
//! `hub-publish` uses: HEAD, GET, PUT with `If-None-Match: *` and `If-Match`,
//! DELETE and ListObjectsV2 with pagination. Tests can inject faults (a
//! status, a dropped connection, or a PUT applied and then its answer lost),
//! read the request log, and set the clock that stamps `LastModified`.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_publish::sigv4::{self, Credentials, Secret};
use hub_publish::store::{R2Config, Retry, S3Store};

pub const BUCKET: &str = "buildmed-hub-builds";

/// Test credentials, assembled at run time so no file holds a whole secret.
pub fn credentials() -> Credentials {
    Credentials {
        access_key_id: ["fake", "access", "id"].join("-"),
        secret: Secret::new(fake_secret()),
    }
}

pub fn fake_secret() -> String {
    ["fake", "secret", "for", "tests", "only"].join("-")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obj {
    pub bytes: Vec<u8>,
    pub etag: String,
    pub modified: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Answer with this status and do nothing.
    Status(u16),
    /// Close the connection without doing anything or answering.
    Drop,
    /// Do the request, then close the connection without answering.
    ApplyThenDrop,
}

#[derive(Debug, Clone)]
pub struct Fault {
    pub method: &'static str,
    pub key_prefix: String,
    pub action: Action,
    pub times: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub method: String,
    pub key: String,
    pub status: u16,
    /// `if-none-match` or `if-match`, as sent.
    pub condition: Option<String>,
}

#[derive(Default)]
struct State {
    objects: Mutex<BTreeMap<String, Obj>>,
    faults: Mutex<Vec<Fault>>,
    log: Mutex<Vec<Logged>>,
    clock: AtomicU64,
    page: AtomicUsize,
    bad_auth: AtomicUsize,
    etags: AtomicU64,
}

pub struct FakeS3 {
    port: u16,
    state: Arc<State>,
}

impl FakeS3 {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        state.page.store(3, Ordering::SeqCst);
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        Self { port, state }
    }

    pub fn config(&self) -> R2Config {
        self.config_with(credentials())
    }

    pub fn config_with(&self, credentials: Credentials) -> R2Config {
        R2Config {
            endpoint: url::Url::parse(&format!("http://127.0.0.1:{}", self.port)).unwrap(),
            bucket: BUCKET.into(),
            credentials,
        }
    }

    /// A client for this fake, retrying quickly.
    pub fn store(&self) -> S3Store {
        S3Store::new(
            self.config(),
            Retry {
                attempts: 4,
                first_delay: Duration::from_millis(1),
            },
        )
        .unwrap()
    }

    pub fn set_clock(&self, now: u64) {
        self.state.clock.store(now, Ordering::SeqCst);
    }

    pub fn fault(&self, method: &'static str, key_prefix: &str, action: Action, times: usize) {
        self.state.faults.lock().unwrap().push(Fault {
            method,
            key_prefix: key_prefix.into(),
            action,
            times,
        });
    }

    pub fn clear_faults(&self) {
        self.state.faults.lock().unwrap().clear();
    }

    pub fn objects(&self) -> BTreeMap<String, Obj> {
        self.state.objects.lock().unwrap().clone()
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.state
            .objects
            .lock()
            .unwrap()
            .get(key)
            .map(|o| o.bytes.clone())
    }

    /// Stores an object directly, as another writer would.
    pub fn insert(&self, key: &str, bytes: &[u8]) {
        let etag = self.next_etag();
        let modified = self.state.clock.load(Ordering::SeqCst);
        self.state.objects.lock().unwrap().insert(
            key.into(),
            Obj {
                bytes: bytes.to_vec(),
                etag,
                modified,
            },
        );
    }

    pub fn log(&self) -> Vec<Logged> {
        self.state.log.lock().unwrap().clone()
    }

    pub fn clear_log(&self) {
        self.state.log.lock().unwrap().clear();
    }

    pub fn bad_auth(&self) -> usize {
        self.state.bad_auth.load(Ordering::SeqCst)
    }

    fn next_etag(&self) -> String {
        format!("\"e{}\"", self.state.etags.fetch_add(1, Ordering::SeqCst))
    }
}

struct Req {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
            out.push(u8::from_str_radix(hex, 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Req> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .map(|(_, v)| v.parse().unwrap())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (target, String::new()),
    };
    let query = query
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect();
    Some(Req {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn signature_ok(req: &Req) -> bool {
    let Some(auth) = req.header("authorization") else {
        return false;
    };
    let Some(date) = req.header("x-amz-date") else {
        return false;
    };
    let Some(signed) = auth
        .split("SignedHeaders=")
        .nth(1)
        .and_then(|s| s.split(',').next())
    else {
        return false;
    };
    let payload = sigv4::sha256_hex(&req.body);
    if req.header("x-amz-content-sha256") != Some(payload.as_str()) {
        return false;
    }
    let mut headers = Vec::new();
    for name in signed.split(';') {
        let Some(v) = req.header(name) else {
            return false;
        };
        headers.push((name, v));
    }
    let query: Vec<(&str, &str)> = req
        .query
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let expected = sigv4::authorization(
        &credentials(),
        &sigv4::Request {
            method: &req.method,
            path: &req.path,
            query: &query,
            headers: &headers,
            payload_sha256: &payload,
        },
        date,
        "auto",
        "s3",
    );
    expected == auth
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, String)],
    body: &[u8],
    head: bool,
) {
    let mut out = format!("HTTP/1.1 {status} X\r\n");
    let mut has_len = false;
    for (k, v) in headers {
        has_len |= k.eq_ignore_ascii_case("content-length");
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_len {
        out.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn error_xml(code: &str) -> Vec<u8> {
    format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code></Error>").into_bytes()
}

fn serve(stream: TcpStream, state: &State) {
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    while let Some(req) = read_request(&mut reader) {
        let bucket_prefix = format!("/{BUCKET}");
        let key = req
            .path
            .strip_prefix(&bucket_prefix)
            .map(|k| percent_decode(k.trim_start_matches('/')))
            .unwrap_or_default();
        let is_list = req.method == "GET" && req.query.iter().any(|(k, _)| k == "list-type");
        let method = if is_list {
            "LIST".to_owned()
        } else {
            req.method.clone()
        };
        let condition = req
            .header("if-none-match")
            .map(|v| format!("if-none-match: {v}"))
            .or_else(|| req.header("if-match").map(|v| format!("if-match: {v}")));
        let log = |status: u16| {
            state.log.lock().unwrap().push(Logged {
                method: method.clone(),
                key: key.clone(),
                status,
                condition: condition.clone(),
            });
        };

        if !signature_ok(&req) {
            state.bad_auth.fetch_add(1, Ordering::SeqCst);
            log(403);
            respond(
                &mut writer,
                403,
                &[],
                &error_xml("SignatureDoesNotMatch"),
                false,
            );
            continue;
        }

        // An injected fault, if one matches.
        let action = {
            let mut faults = state.faults.lock().unwrap();
            faults
                .iter_mut()
                .find(|f| f.times > 0 && f.method == method && key.starts_with(&f.key_prefix))
                .map(|f| {
                    f.times -= 1;
                    f.action
                })
        };
        match action {
            Some(Action::Status(code)) => {
                log(code);
                respond(
                    &mut writer,
                    code,
                    &[],
                    &error_xml("Injected"),
                    method == "HEAD",
                );
                continue;
            }
            Some(Action::Drop) => {
                log(0);
                return;
            }
            _ => {}
        }

        let (status, headers, body) = handle(state, &method, &key, &req);
        log(status);
        if action == Some(Action::ApplyThenDrop) {
            return;
        }
        respond(&mut writer, status, &headers, &body, method == "HEAD");
    }
}

fn handle(
    state: &State,
    method: &str,
    key: &str,
    req: &Req,
) -> (u16, Vec<(&'static str, String)>, Vec<u8>) {
    let mut objects = state.objects.lock().unwrap();
    match method {
        "HEAD" | "GET" => match objects.get(key) {
            Some(o) => (
                200,
                vec![
                    ("etag", o.etag.clone()),
                    ("content-length", o.bytes.len().to_string()),
                ],
                if method == "GET" {
                    o.bytes.clone()
                } else {
                    Vec::new()
                },
            ),
            None => (
                404,
                vec![],
                if method == "GET" {
                    error_xml("NoSuchKey")
                } else {
                    Vec::new()
                },
            ),
        },
        "PUT" => {
            let existing = objects.get(key);
            let ok = match (req.header("if-none-match"), req.header("if-match")) {
                (Some("*"), _) => existing.is_none(),
                (_, Some(tag)) => existing.is_some_and(|o| o.etag == tag),
                _ => true,
            };
            if !ok {
                return (412, vec![], error_xml("PreconditionFailed"));
            }
            let etag = format!("\"e{}\"", state.etags.fetch_add(1, Ordering::SeqCst));
            objects.insert(
                key.to_owned(),
                Obj {
                    bytes: req.body.clone(),
                    etag: etag.clone(),
                    modified: state.clock.load(Ordering::SeqCst),
                },
            );
            (200, vec![("etag", etag)], Vec::new())
        }
        "DELETE" => {
            objects.remove(key);
            (204, vec![], Vec::new())
        }
        "LIST" => {
            let q = |name: &str| {
                req.query
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            };
            let prefix = q("prefix").unwrap_or_default();
            let start = q("continuation-token").unwrap_or_default();
            let page = state.page.load(Ordering::SeqCst);
            let matching: Vec<(&String, &Obj)> = objects
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix) && k.as_str() > start.as_str())
                .collect();
            let mut xml = String::from("<?xml version=\"1.0\"?><ListBucketResult>");
            for (k, o) in matching.iter().take(page) {
                let (y, m, d) = sigv4::civil_from_days((o.modified / 86_400) as i64);
                let s = o.modified % 86_400;
                xml.push_str(&format!(
                    "<Contents><Key>{}</Key><LastModified>{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z</LastModified><Size>{}</Size></Contents>",
                    k.replace('&', "&amp;"),
                    s / 3600,
                    s / 60 % 60,
                    s % 60,
                    o.bytes.len()
                ));
            }
            if matching.len() > page {
                xml.push_str(&format!(
                    "<IsTruncated>true</IsTruncated><NextContinuationToken>{}</NextContinuationToken>",
                    matching[page - 1].0
                ));
            } else {
                xml.push_str("<IsTruncated>false</IsTruncated>");
            }
            xml.push_str("</ListBucketResult>");
            (200, vec![], xml.into_bytes())
        }
        _ => (405, vec![], Vec::new()),
    }
}
