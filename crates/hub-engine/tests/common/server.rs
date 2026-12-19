//! A small HTTP/1.1 server on 127.0.0.1 for the Worker source's tests, so they
//! never touch the internet. Each connection serves one request and closes.
//! [`worker`] answers like `worker/` does (README, "What a client sees"); tests
//! wrap it to inject faults.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Header names in lowercase.
    pub headers: BTreeMap<String, String>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Send the headers and only this many body bytes, then drop the connection.
    pub cut_after: Option<usize>,
}

impl Response {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            cut_after: None,
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Adds the Worker's marker header, `buildmed-hub-worker: 1`.
    pub fn marked(self) -> Self {
        self.header("buildmed-hub-worker", "1")
    }

    /// A Worker error reply: JSON with the marker.
    pub fn worker_error(status: u16, code: &str) -> Self {
        Response::new(
            status,
            format!(r#"{{"error":"{code}","message":"test"}}"#).into_bytes(),
        )
        .header("content-type", "application/json")
        .marked()
    }
}

type Handler = dyn Fn(&Request) -> Response + Send + Sync;

pub struct Server {
    pub origin: String,
    pub requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    pub fn start(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let log = log.clone();
                let handler = handler.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let Some(request) = read_request(&mut reader) else {
                        return;
                    };
                    log.lock().unwrap().push(request.clone());
                    let response = handler(&request);
                    let mut stream = stream;
                    let _ = write_response(&mut stream, &request, &response);
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Both);
                });
            }
        });
        Self { origin, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn count(&self, path: &str) -> usize {
        self.requests().iter().filter(|r| r.path == path).count()
    }
}

fn read_request(reader: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    Some(Request {
        method,
        path,
        headers,
    })
}

fn write_response(out: &mut impl Write, request: &Request, r: &Response) -> std::io::Result<()> {
    write!(out, "HTTP/1.1 {} X\r\n", r.status)?;
    let has_length = r
        .headers
        .iter()
        .any(|(n, _)| n.eq_ignore_ascii_case("content-length"));
    for (name, value) in &r.headers {
        write!(out, "{name}: {value}\r\n")?;
    }
    if !has_length {
        write!(out, "content-length: {}\r\n", r.body.len())?;
    }
    write!(out, "connection: close\r\n\r\n")?;
    if request.method != "HEAD" {
        let end = r.cut_after.unwrap_or(r.body.len()).min(r.body.len());
        out.write_all(&r.body[..end])?;
    }
    Ok(())
}

/// Answers like the download Worker: a bearer key, `GET` of an object, one
/// `bytes=a-` range, and the marker header on every reply.
pub fn worker(objects: BTreeMap<String, Vec<u8>>, key: String) -> impl Fn(&Request) -> Response {
    move |req| {
        if req.header("authorization") != Some(&format!("Bearer {key}")) {
            return Response::worker_error(401, "key_unknown");
        }
        let Some(body) = objects.get(req.path.trim_start_matches('/')) else {
            return Response::worker_error(404, "not_found");
        };
        serve(body, req)
    }
}

/// A 200 or a 206 for `body`, honouring a `bytes=a-` range.
pub fn serve(body: &[u8], req: &Request) -> Response {
    if let Some(start) = req
        .header("range")
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|s| s.parse::<usize>().ok())
    {
        if start >= body.len() {
            return Response::worker_error(416, "range_not_satisfiable");
        }
        return Response::new(206, body[start..].to_vec())
            .header(
                "content-range",
                &format!("bytes {start}-{}/{}", body.len() - 1, body.len()),
            )
            .marked();
    }
    Response::new(200, body.to_vec()).marked()
}

/// A tester key in the Worker's format, assembled at run time so no file
/// holds a whole one (AGENTS.md, "Tooling").
pub fn fake_key(fill: char) -> String {
    let mut key = String::from("bmhub");
    key.push_str("_tk_");
    key.extend(std::iter::repeat_n(fill, 43));
    key
}
