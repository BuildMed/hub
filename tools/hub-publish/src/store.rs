//! The remote object store (#16): a narrow [`ObjectStore`] trait, and
//! [`S3Store`], which speaks R2's S3-compatible API with SigV4.
//!
//! Credentials come from the environment or from a file outside any Git
//! working tree ([`R2Config::load`]), never from the command line, and are
//! never logged: errors name the object key and the status, nothing else.
//!
//! Every request that could fail for a passing reason (a dropped connection,
//! a timeout, 408, 409, 429 or 5xx) is retried with backoff. A retried PUT
//! whose first attempt landed then sees its own object and gets 412; callers
//! treat a 412 as "read it and compare", so a retry is always safe.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Client, Method, StatusCode, redirect};
use rustls_platform_verifier::BuilderVerifierExt;
use url::Url;

use crate::sigv4::{self, Credentials, Secret};

/// What a HEAD says about an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    pub size: u64,
    pub etag: String,
}

/// One object in a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub key: String,
    pub size: u64,
    /// Unix seconds.
    pub last_modified: u64,
}

/// When a PUT may happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    /// Only if nothing is stored under the key (`If-None-Match: *`).
    Absent,
    /// Only if the stored object still has this ETag (`If-Match`).
    Matches(String),
}

/// How a conditional PUT ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    Written,
    /// The condition failed (412): something is stored, or it changed.
    PreconditionFailed,
}

/// Why a request failed after its retries.
#[derive(Debug)]
pub enum StoreError {
    Status {
        method: &'static str,
        key: String,
        status: u16,
        code: Option<String>,
    },
    Transport {
        method: &'static str,
        key: String,
        error: String,
    },
    /// The object is longer than any object of its kind.
    TooLarge { key: String, limit: u64 },
    /// The listing couldn't be read.
    Listing(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status {
                method,
                key,
                status,
                code,
            } => {
                write!(f, "{method} {key}: the store answered {status}")?;
                if let Some(code) = code {
                    write!(f, " ({code})")?;
                }
                Ok(())
            }
            Self::Transport { method, key, error } => write!(f, "{method} {key}: {error}"),
            Self::TooLarge { key, limit } => {
                write!(
                    f,
                    "{key} is longer than {limit} bytes, more than any object of its kind"
                )
            }
            Self::Listing(why) => write!(f, "the bucket listing couldn't be read: {why}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// The operations `hub-publish` needs from a bucket. Implemented by
/// [`S3Store`] for R2, and by the tests' fakes.
pub trait ObjectStore {
    /// The bucket's name.
    fn bucket(&self) -> &str;
    /// The address it is reached at. Another account can have a bucket of the
    /// same name.
    fn endpoint(&self) -> &str;
    fn head(&self, key: &str) -> Result<Option<ObjectInfo>, StoreError>;
    /// The object's bytes, or `None` if nothing is stored. More than `limit`
    /// bytes is [`StoreError::TooLarge`].
    fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>, StoreError>;
    fn put(&self, key: &str, body: &[u8], condition: &Condition) -> Result<Put, StoreError>;
    /// Every object whose key starts with `prefix`.
    fn list(&self, prefix: &str) -> Result<Vec<Listed>, StoreError>;
    /// Deletes the object; deleting a missing object is not an error.
    fn delete(&self, key: &str) -> Result<(), StoreError>;
    /// The operations made so far, as R2 bills them.
    fn ops(&self) -> OpCounts {
        OpCounts::default()
    }
}

/// Requests made, by R2's billing class: Class A (PUT, LIST), Class B (HEAD,
/// GET) and free (DELETE). Every attempt counts, retries included.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpCounts {
    pub class_a: u64,
    pub class_b: u64,
    pub free: u64,
}

/// Where the bucket is and how to sign for it.
#[derive(Debug, Clone)]
pub struct R2Config {
    /// `https://<account id>.r2.cloudflarestorage.com`. Plain `http` is
    /// allowed only for a loopback address (the tests' fake).
    pub endpoint: Url,
    pub bucket: String,
    pub credentials: Credentials,
}

/// The environment variables [`R2Config::load`] reads.
pub const ENV_ENDPOINT: &str = "HUB_R2_ENDPOINT";
pub const ENV_ACCESS_KEY_ID: &str = "HUB_R2_ACCESS_KEY_ID";
pub const ENV_SECRET_ACCESS_KEY: &str = "HUB_R2_SECRET_ACCESS_KEY";
pub const ENV_BUCKET: &str = "HUB_R2_BUCKET";
pub const ENV_CREDENTIALS_FILE: &str = "HUB_R2_CREDENTIALS";

impl R2Config {
    /// Reads the configuration from `file` if given, else from the file
    /// `HUB_R2_CREDENTIALS` names, else from `HUB_R2_ENDPOINT`,
    /// `HUB_R2_ACCESS_KEY_ID`, `HUB_R2_SECRET_ACCESS_KEY` and
    /// `HUB_R2_BUCKET`. A file holds the same names as `NAME=value` lines;
    /// it must be outside any Git working tree and, on Unix, readable by its
    /// owner only.
    pub fn load(file: Option<&Path>, env: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let from_file = match file
            .map(Path::to_owned)
            .or_else(|| env(ENV_CREDENTIALS_FILE).map(PathBuf::from))
        {
            Some(path) => Some(read_credentials_file(&path)?),
            None => None,
        };
        let get = |name: &str| -> Option<String> {
            match &from_file {
                Some(pairs) => pairs
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone()),
                None => env(name),
            }
            .filter(|v| !v.is_empty())
        };
        let source = if from_file.is_some() {
            "the credentials file"
        } else {
            "the environment"
        };
        let need = |name: &str| get(name).ok_or_else(|| format!("{name} isn't set in {source}"));
        let endpoint = need(ENV_ENDPOINT)?;
        let endpoint = Url::parse(&endpoint).map_err(|_| format!("{ENV_ENDPOINT} isn't a URL"))?;
        check_endpoint(&endpoint)?;
        // No default: a build for one bucket must never reach another.
        let bucket = need(ENV_BUCKET)?;
        let named = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if !bucket.bytes().all(named) {
            return Err(format!("{ENV_BUCKET} isn't a bucket name"));
        }
        Ok(Self {
            endpoint,
            bucket,
            credentials: Credentials {
                access_key_id: need(ENV_ACCESS_KEY_ID)?,
                secret: Secret::new(need(ENV_SECRET_ACCESS_KEY)?),
            },
        })
    }
}

fn check_endpoint(url: &Url) -> Result<(), String> {
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d == "localhost",
        None => false,
    };
    let ok = match url.scheme() {
        "https" => true,
        "http" => loopback,
        _ => false,
    };
    if !ok || url.path() != "/" || url.query().is_some() || !url.username().is_empty() {
        return Err(format!(
            "{ENV_ENDPOINT} must be an https origin with no path, such as \
             https://<account id>.r2.cloudflarestorage.com"
        ));
    }
    Ok(())
}

fn read_credentials_file(path: &Path) -> Result<Vec<(String, String)>, String> {
    let shown = path.display();
    let full = std::fs::canonicalize(path).map_err(|e| format!("{shown}: {e}"))?;
    let folder = full.parent().unwrap_or(&full);
    if crate::key::in_git_tree(folder).map_err(|e| format!("{shown}: {e}"))? {
        return Err(format!(
            "{shown} is inside a Git working tree; keep R2 credentials outside every clone"
        ));
    }
    let meta = std::fs::metadata(&full).map_err(|e| format!("{shown}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "{shown} can be read by other users; make it readable by you only (chmod 600)"
            ));
        }
    }
    if !meta.is_file() || meta.len() > 16 * 1024 {
        return Err(format!("{shown} isn't a credentials file"));
    }
    let text = std::fs::read_to_string(&full).map_err(|e| format!("{shown}: {e}"))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Never echo the line: it may hold the secret.
        let (k, v) = line
            .split_once('=')
            .ok_or_else(|| format!("{shown}: line {} isn't NAME=value", n + 1))?;
        out.push((k.trim().to_owned(), v.trim().trim_matches('"').to_owned()));
    }
    Ok(out)
}

/// How often and how patiently to retry.
#[derive(Debug, Clone, Copy)]
pub struct Retry {
    pub attempts: u32,
    pub first_delay: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 6,
            first_delay: Duration::from_millis(500),
        }
    }
}

/// R2 through its S3-compatible API.
pub struct S3Store {
    config: R2Config,
    client: Client,
    runtime: tokio::runtime::Runtime,
    retry: Retry,
    class_a: AtomicU64,
    class_b: AtomicU64,
    free: AtomicU64,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(120);

impl S3Store {
    pub fn new(config: R2Config, retry: Retry) -> Result<Self, String> {
        check_endpoint(&config.endpoint)?;
        let loopback = config.endpoint.scheme() == "http";
        // As the engine's client: ring's provider, the platform's roots.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_platform_verifier()
            .map_err(|e| e.to_string())?
            .with_no_client_auth();
        let mut builder = Client::builder()
            .tls_backend_preconfigured(tls)
            .redirect(redirect::Policy::none())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .https_only(!loopback);
        if loopback {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            config,
            client,
            runtime,
            retry,
            class_a: AtomicU64::new(0),
            class_b: AtomicU64::new(0),
            free: AtomicU64::new(0),
        })
    }

    fn url(&self, key: &str, query: &[(&str, &str)]) -> (Url, String) {
        let path = format!("/{}/{}", self.config.bucket, sigv4::uri_encode(key, true));
        let mut url = self.config.endpoint.clone();
        url.set_path(&path);
        let q = sigv4::canonical_query(query);
        url.set_query(if q.is_empty() { None } else { Some(&q) });
        (url, path)
    }

    /// The counter R2 bills a request to: PUT and LIST are Class A, HEAD and
    /// GET Class B, DELETE is free.
    fn counter(&self, name: &str) -> &AtomicU64 {
        match name {
            "PUT" | "LIST" => &self.class_a,
            "DELETE" => &self.free,
            _ => &self.class_b,
        }
    }

    /// Sends one signed request with retries; returns the final status,
    /// headers and body (read up to `limit` bytes).
    fn send(
        &self,
        name: &'static str,
        key: &str,
        query: &[(&str, &str)],
        extra: &[(&str, String)],
        body: &[u8],
        limit: u64,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), StoreError> {
        let method = match name {
            "HEAD" => Method::HEAD,
            "PUT" => Method::PUT,
            "DELETE" => Method::DELETE,
            _ => Method::GET,
        };
        let (url, path) = self.url(key, query);
        let host = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or_default()),
            None => url.host_str().unwrap_or_default().to_owned(),
        };
        let payload = sigv4::sha256_hex(body);
        let mut delay = self.retry.first_delay;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let date = sigv4::amz_date(now);
            let mut signed: Vec<(&str, &str)> = vec![
                ("host", &host),
                ("x-amz-content-sha256", &payload),
                ("x-amz-date", &date),
            ];
            for (k, v) in extra {
                signed.push((k, v));
            }
            let auth = sigv4::authorization(
                &self.config.credentials,
                &sigv4::Request {
                    method: method.as_str(),
                    path: &path,
                    query,
                    headers: &signed,
                    payload_sha256: &payload,
                },
                &date,
                "auto",
                "s3",
            );
            let mut headers = HeaderMap::new();
            for (k, v) in &signed[1..] {
                headers.insert(
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()).expect("a header name"),
                    HeaderValue::from_str(v).expect("a header value"),
                );
            }
            let mut auth = HeaderValue::from_str(&auth).expect("a header value");
            auth.set_sensitive(true);
            headers.insert(reqwest::header::AUTHORIZATION, auth);
            self.counter(name).fetch_add(1, Ordering::Relaxed);
            let request = self
                .client
                .request(method.clone(), url.clone())
                .headers(headers)
                .body(body.to_vec());
            let result = self.runtime.block_on(async {
                let response = request.send().await?;
                let status = response.status();
                let headers = response.headers().clone();
                let mut response = response;
                let mut out = Vec::new();
                let mut too_large = false;
                while let Some(chunk) = response.chunk().await? {
                    if out.len() as u64 + chunk.len() as u64 > limit {
                        too_large = true;
                        break;
                    }
                    out.extend_from_slice(&chunk);
                }
                Ok::<_, reqwest::Error>((status, headers, out, too_large))
            });
            let retryable = match &result {
                Ok((status, ..)) => {
                    status.is_server_error() || matches!(status.as_u16(), 408 | 409 | 429)
                }
                Err(_) => true,
            };
            if retryable && attempt < self.retry.attempts {
                std::thread::sleep(delay);
                delay = delay.saturating_mul(2).min(Duration::from_secs(30));
                continue;
            }
            return match result {
                Ok((status, _, _, true)) if status.is_success() => Err(StoreError::TooLarge {
                    key: key.to_owned(),
                    limit,
                }),
                Ok((status, headers, body, _)) => Ok((status, headers, body)),
                Err(e) => Err(StoreError::Transport {
                    method: name,
                    key: key.to_owned(),
                    // Without the URL: it holds nothing secret, but stays short.
                    error: e.without_url().to_string(),
                }),
            };
        }
    }

    fn fail(name: &'static str, key: &str, status: StatusCode, body: &[u8]) -> StoreError {
        StoreError::Status {
            method: name,
            key: key.to_owned(),
            status: status.as_u16(),
            code: xml_value(&String::from_utf8_lossy(body), "Code"),
        }
    }
}

impl ObjectStore for S3Store {
    fn bucket(&self) -> &str {
        &self.config.bucket
    }

    fn endpoint(&self) -> &str {
        self.config.endpoint.as_str()
    }

    fn head(&self, key: &str) -> Result<Option<ObjectInfo>, StoreError> {
        let (status, headers, body) = self.send("HEAD", key, &[], &[], b"", 0)?;
        match status.as_u16() {
            200 => {
                let size = headers
                    .get(reqwest::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok()?.parse().ok())
                    .ok_or_else(|| Self::fail("HEAD", key, status, b""))?;
                Ok(Some(ObjectInfo {
                    size,
                    etag: etag(&headers),
                }))
            }
            404 => Ok(None),
            _ => Err(Self::fail("HEAD", key, status, &body)),
        }
    }

    fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>, StoreError> {
        let (status, _, body) = self.send("GET", key, &[], &[], b"", limit)?;
        match status.as_u16() {
            200 => Ok(Some(body)),
            404 => Ok(None),
            _ => Err(Self::fail("GET", key, status, &body)),
        }
    }

    fn put(&self, key: &str, body: &[u8], condition: &Condition) -> Result<Put, StoreError> {
        let header = match condition {
            Condition::Absent => ("if-none-match", "*".to_owned()),
            Condition::Matches(etag) => ("if-match", etag.clone()),
        };
        let (status, _, reply) = self.send("PUT", key, &[], &[header], body, 64 * 1024)?;
        match status.as_u16() {
            200 | 201 => Ok(Put::Written),
            412 => Ok(Put::PreconditionFailed),
            _ => Err(Self::fail("PUT", key, status, &reply)),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<Listed>, StoreError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut query = vec![("list-type", "2"), ("prefix", prefix)];
            if let Some(t) = &token {
                query.push(("continuation-token", t));
            }
            let (status, _, body) = self.send("LIST", "", &query, &[], b"", 16 * 1024 * 1024)?;
            if status.as_u16() != 200 {
                return Err(Self::fail("LIST", prefix, status, &body));
            }
            let text =
                String::from_utf8(body).map_err(|_| StoreError::Listing("not UTF-8".into()))?;
            let (page, next) = parse_listing(&text).map_err(StoreError::Listing)?;
            out.extend(page);
            match next {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        let (status, _, body) = self.send("DELETE", key, &[], &[], b"", 64 * 1024)?;
        match status.as_u16() {
            200 | 204 | 404 => Ok(()),
            _ => Err(Self::fail("DELETE", key, status, &body)),
        }
    }

    fn ops(&self) -> OpCounts {
        OpCounts {
            class_a: self.class_a.load(Ordering::Relaxed),
            class_b: self.class_b.load(Ordering::Relaxed),
            free: self.free.load(Ordering::Relaxed),
        }
    }
}

fn etag(headers: &HeaderMap) -> String {
    headers
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

/// The text of the first `<name>…</name>` in `xml`, unescaped.
fn xml_value(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some(unescape(&xml[start..end]))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// One ListObjectsV2 page: its objects and the next continuation token.
pub fn parse_listing(xml: &str) -> Result<(Vec<Listed>, Option<String>), String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Contents>") {
        let end = rest[start..]
            .find("</Contents>")
            .ok_or("an unclosed <Contents>")?
            + start;
        let item = &rest[start..end];
        let key = xml_value(item, "Key").ok_or("an object without a key")?;
        let size = xml_value(item, "Size")
            .and_then(|s| s.parse().ok())
            .ok_or("an object without a size")?;
        let last_modified = xml_value(item, "LastModified")
            .and_then(|s| sigv4::parse_iso8601(&s))
            .ok_or("an object without a modification time")?;
        out.push(Listed {
            key,
            size,
            last_modified,
        });
        rest = &rest[end..];
    }
    let truncated = xml_value(xml, "IsTruncated").as_deref() == Some("true");
    let next = if truncated {
        Some(xml_value(xml, "NextContinuationToken").ok_or("a truncated page without a token")?)
    } else {
        None
    };
    Ok((out, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn a_bucket_must_be_named() {
        for bucket in [None, Some(""), Some("a/b"), Some("A")] {
            let mut pairs = vec![
                (ENV_ENDPOINT, "https://acc.r2.cloudflarestorage.com"),
                (ENV_ACCESS_KEY_ID, "id"),
                (ENV_SECRET_ACCESS_KEY, "not-one"),
            ];
            pairs.extend(bucket.map(|b| (ENV_BUCKET, b)));
            let e = R2Config::load(None, env(&pairs)).unwrap_err();
            assert!(e.contains(ENV_BUCKET), "{bucket:?}: {e}");
        }
    }

    #[test]
    fn loads_from_the_environment_and_refuses_plain_http_off_loopback() {
        let secret = ["not", "a", "real", "secret"].join("-");
        let c = R2Config::load(
            None,
            env(&[
                (ENV_ENDPOINT, "https://acc.r2.cloudflarestorage.com"),
                (ENV_ACCESS_KEY_ID, "id"),
                (ENV_SECRET_ACCESS_KEY, &secret),
                (ENV_BUCKET, "builds"),
            ]),
        )
        .unwrap();
        assert_eq!(c.bucket, "builds");
        assert!(!format!("{c:?}").contains(&secret));
        for bad in [
            "http://acc.r2.cloudflarestorage.com",
            "https://acc.r2.cloudflarestorage.com/bucket",
            "ftp://127.0.0.1",
        ] {
            let e = R2Config::load(
                None,
                env(&[
                    (ENV_ENDPOINT, bad),
                    (ENV_ACCESS_KEY_ID, "id"),
                    (ENV_SECRET_ACCESS_KEY, &secret),
                ]),
            )
            .unwrap_err();
            assert!(!e.contains(&secret));
        }
        let pairs = [(ENV_ENDPOINT, "http://127.0.0.1:9"), (ENV_BUCKET, "builds")];
        let e = R2Config::load(None, env(&pairs)).unwrap_err();
        assert!(e.contains(ENV_ACCESS_KEY_ID), "{e}");
    }

    #[test]
    fn parses_a_listing_page() {
        let xml = "<ListBucketResult><IsTruncated>true</IsTruncated>\
            <Contents><Key>chunks/a&amp;b</Key><LastModified>2026-12-19T00:00:00.000Z</LastModified>\
            <Size>5</Size></Contents><Contents><Key>x</Key><Size>0</Size>\
            <LastModified>1970-01-01T00:00:01Z</LastModified></Contents>\
            <NextContinuationToken>tok</NextContinuationToken></ListBucketResult>";
        let (items, next) = parse_listing(xml).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "chunks/a&b");
        assert_eq!(items[0].size, 5);
        assert_eq!(items[1].last_modified, 1);
        assert_eq!(next.as_deref(), Some("tok"));
    }
}
