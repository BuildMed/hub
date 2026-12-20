//! The request flow, independent of the Workers runtime so it can be tested natively.
//!
//! 1. Only `GET` and `HEAD` (no KV or R2 read otherwise).
//! 2. A bearer and a well-formed object key.
//! 3. Check a tester key in KV, or verify the pass and authorise the exact object (including membership).
//! 4. One R2 call for the object: `head` for `HEAD`, `get` (optionally ranged) for `GET`. The body is handed to the
//!    response as the runtime's own stream: never buffered, decompressed or hashed here.

use crate::access::{KeyStatus, TesterKey, bearer};
use crate::http::{ByteRange, ServedRange, byte_range, object_key};
use crate::pass::{self, Access};

/// Present on every response this Worker writes, so a client can tell them from Cloudflare's own error pages
/// (such as error 1027, the Free plan's daily request limit), which never carry it.
pub const MARKER_HEADER: &str = "buildmed-hub-worker";
pub const MARKER_VALUE: &str = "1";

/// Metadata of an R2 object, as the response needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    pub size: u64,
    /// The quoted HTTP ETag (`httpEtag`).
    pub http_etag: String,
    pub content_type: Option<String>,
}

/// What a ranged or whole `get` returned.
pub enum Fetched<B> {
    Found {
        meta: ObjectMeta,
        /// Set when the `get` was ranged: what R2 says it served.
        served: Option<ServedRange>,
        body: B,
    },
    Missing,
    /// R2 refused the range (for example, it starts past the end).
    RangeNotSatisfiable,
}

/// Failures of KV or R2 themselves (not "missing").
#[derive(Debug)]
pub struct BackendError;

/// The two stores the Worker reads. The wasm implementation (`crate::runtime`) can't write either: its R2
/// binding type declares only `get` and `head`, and its KV binding only `get`.
#[allow(
    async_fn_in_trait,
    reason = "the Workers runtime is single-threaded, so futures needn't be Send"
)]
pub trait Backend {
    /// A body stream owned by the runtime.
    type Body;
    fn now(&self) -> u64;
    fn pinned_key(&self, kid: &str) -> Option<String>;
    async fn member(&self, shard: &str, digest: &[u8; 32], now: u64) -> Result<bool, BackendError>;
    async fn key_entry(&self, kv_name: &str) -> Result<Option<String>, BackendError>;
    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>, BackendError>;
    async fn get(
        &self,
        key: &str,
        range: Option<ByteRange>,
    ) -> Result<Fetched<Self::Body>, BackendError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Other,
}

impl Method {
    pub fn parse(method: &str) -> Self {
        match method {
            "GET" => Self::Get,
            "HEAD" => Self::Head,
            _ => Self::Other,
        }
    }
}

pub struct Request<'a> {
    pub method: Method,
    pub path: &'a str,
    pub authorization: Option<&'a str>,
    pub range: Option<&'a str>,
    /// `If-Range`: when present, `Range` is ignored and the whole object is sent. Checking the validator would
    /// need a second R2 call, and RFC 9110 (section 13.1.5) allows sending the whole object instead, so a
    /// resumed download can't join bytes of two versions of an object.
    pub if_range: Option<&'a str>,
}

/// The response to send.
pub struct Reply<B> {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: ReplyBody<B>,
}

pub enum ReplyBody<B> {
    Empty,
    /// A JSON error document: `{"error":"<code>","message":"<text>"}`.
    Json(String),
    /// The object's bytes, streamed by the runtime.
    Object(B),
}

/// Why a request was refused. The code is stable; clients match on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    MethodNotAllowed,
    MissingOrMalformedKey,
    InvalidPass,
    OutOfScope,
    UnknownKey,
    RevokedKey,
    UnreadableKeyEntry,
    BadObjectKey,
    NotFound,
    RangeNotSatisfiable,
    Backend,
}

impl Refusal {
    pub fn status(self) -> u16 {
        match self {
            Self::MethodNotAllowed => 405,
            Self::MissingOrMalformedKey | Self::UnknownKey | Self::InvalidPass => 401,
            Self::RevokedKey | Self::UnreadableKeyEntry | Self::OutOfScope => 403,
            Self::BadObjectKey => 400,
            Self::NotFound => 404,
            Self::RangeNotSatisfiable => 416,
            Self::Backend => 502,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::MethodNotAllowed => "method_not_allowed",
            Self::MissingOrMalformedKey => "key_missing",
            Self::InvalidPass => "pass_invalid",
            Self::OutOfScope => "pass_scope",
            Self::UnknownKey => "key_unknown",
            Self::RevokedKey => "key_revoked",
            Self::UnreadableKeyEntry => "key_entry_unreadable",
            Self::BadObjectKey => "bad_object_key",
            Self::NotFound => "not_found",
            Self::RangeNotSatisfiable => "range_not_satisfiable",
            Self::Backend => "storage_unavailable",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::MethodNotAllowed => "Only GET and HEAD are supported.",
            Self::MissingOrMalformedKey => {
                "Send a licence pass or tester key in an Authorization: Bearer header."
            }
            Self::InvalidPass => "The licence pass is invalid or expired.",
            Self::OutOfScope => "The licence pass does not cover this object.",
            Self::UnknownKey => "This tester key isn't recognised.",
            Self::RevokedKey => "This tester key has been revoked. Ask BuildMed for a new one.",
            Self::UnreadableKeyEntry => {
                "This tester key can't be checked. Ask BuildMed to reissue it."
            }
            Self::BadObjectKey => "The path isn't a valid object name.",
            Self::NotFound => "No such object.",
            Self::RangeNotSatisfiable => "The requested range is outside the object.",
            Self::Backend => "Storage is unavailable. Try again later.",
        }
    }
}

pub async fn handle<B: Backend>(backend: &B, request: Request<'_>) -> Reply<B::Body> {
    match serve(backend, &request).await {
        Ok(reply) => reply,
        Err(refusal) => refuse(refusal),
    }
}

async fn serve<B: Backend>(backend: &B, request: &Request<'_>) -> Result<Reply<B::Body>, Refusal> {
    if request.method == Method::Other {
        return Err(Refusal::MethodNotAllowed);
    }
    let token = bearer(request.authorization).ok_or(Refusal::MissingOrMalformedKey)?;
    let object = object_key(request.path).ok_or(Refusal::BadObjectKey)?;
    if let Some(key) = TesterKey::parse(token) {
        let entry = backend
            .key_entry(&key.kv_name())
            .await
            .map_err(|_| Refusal::Backend)?;
        match KeyStatus::from_entry(entry.as_deref()) {
            KeyStatus::Active => {}
            KeyStatus::Unknown => return Err(Refusal::UnknownKey),
            KeyStatus::Revoked => return Err(Refusal::RevokedKey),
            KeyStatus::Unreadable => return Err(Refusal::UnreadableKeyEntry),
        }
    } else if token.contains('.') {
        let now = backend.now();
        let scope =
            pass::verify(token, now, |kid| backend.pinned_key(kid)).ok_or(Refusal::InvalidPass)?;
        if let Access::Member { shard, digest } = scope.access(object).ok_or(Refusal::OutOfScope)?
            && !backend
                .member(&shard, &digest, now)
                .await
                .map_err(|_| Refusal::Backend)?
        {
            return Err(Refusal::OutOfScope);
        }
    } else {
        return Err(Refusal::MissingOrMalformedKey);
    }

    if request.method == Method::Head {
        let meta = backend
            .head(object)
            .await
            .map_err(|BackendError| Refusal::Backend)?
            .ok_or(Refusal::NotFound)?;
        return Ok(Reply {
            status: 200,
            headers: object_headers(&meta, meta.size),
            body: ReplyBody::Empty,
        });
    }

    let range = match request.if_range {
        Some(_) => None,
        None => byte_range(request.range),
    };
    match backend
        .get(object, range)
        .await
        .map_err(|BackendError| Refusal::Backend)?
    {
        Fetched::Missing => Err(Refusal::NotFound),
        Fetched::RangeNotSatisfiable => Err(Refusal::RangeNotSatisfiable),
        Fetched::Found { meta, served, body } => {
            let Some(served) = served else {
                return Ok(Reply {
                    status: 200,
                    headers: object_headers(&meta, meta.size),
                    body: ReplyBody::Object(body),
                });
            };
            let Some((first, last)) = served.bounds(meta.size) else {
                return Err(Refusal::RangeNotSatisfiable);
            };
            let mut headers = object_headers(&meta, last - first + 1);
            headers.push((
                "content-range",
                format!("bytes {first}-{last}/{}", meta.size),
            ));
            Ok(Reply {
                status: 206,
                headers,
                body: ReplyBody::Object(body),
            })
        }
    }
}

fn object_headers(meta: &ObjectMeta, length: u64) -> Vec<(&'static str, String)> {
    vec![
        (MARKER_HEADER, MARKER_VALUE.to_owned()),
        ("accept-ranges", "bytes".to_owned()),
        ("cache-control", "private, no-transform".to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
        (
            "content-type",
            meta.content_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
        ),
        ("content-length", length.to_string()),
        ("etag", meta.http_etag.clone()),
    ]
}

/// The reply when the Worker's bindings are missing (a deployment mistake).
pub fn misconfigured<B>() -> Reply<B> {
    refuse(Refusal::Backend)
}

fn refuse<B>(refusal: Refusal) -> Reply<B> {
    let mut headers = vec![
        (MARKER_HEADER, MARKER_VALUE.to_owned()),
        ("cache-control", "no-store".to_owned()),
        ("content-type", "application/json".to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
    ];
    match refusal {
        Refusal::MethodNotAllowed => headers.push(("allow", "GET, HEAD".to_owned())),
        Refusal::MissingOrMalformedKey | Refusal::UnknownKey | Refusal::InvalidPass => {
            headers.push((
                "www-authenticate",
                "Bearer realm=\"buildmed-hub\"".to_owned(),
            ));
        }
        _ => {}
    }
    Reply {
        status: refusal.status(),
        headers,
        // Codes and messages are fixed ASCII with no quote or backslash, so they need no escaping.
        body: ReplyBody::Json(format!(
            "{{\"error\":\"{}\",\"message\":\"{}\"}}",
            refusal.code(),
            refusal.message()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::tests::fake_key;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    /// Polls a future that the fakes make ready at once.
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the fake backend never waits"),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Kv(String),
        Membership(String, [u8; 32]),
        Head(String),
        Get(String, Option<ByteRange>),
    }

    #[derive(Default)]
    struct Fake {
        keys: HashMap<String, String>,
        pin: Option<String>,
        objects: HashMap<String, Vec<u8>>,
        fail: bool,
        calls: RefCell<Vec<Call>>,
    }

    impl Fake {
        fn with_key(mut self, key: &str, status: &str) -> Self {
            let name = TesterKey::parse(key).unwrap().kv_name();
            self.keys.insert(name, status.to_owned());
            self
        }
        fn with_object(mut self, name: &str, bytes: &[u8]) -> Self {
            self.objects.insert(name.to_owned(), bytes.to_vec());
            self
        }
        fn meta(bytes: &[u8]) -> ObjectMeta {
            ObjectMeta {
                size: bytes.len() as u64,
                http_etag: "\"e\"".to_owned(),
                content_type: None,
            }
        }
        fn r2_calls(&self) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|c| !matches!(c, Call::Kv(_)))
                .count()
        }
    }

    /// Mirrors R2: a range starting past the end is refused, others are clamped and echoed as offset and length.
    impl Backend for Fake {
        type Body = Vec<u8>;
        fn now(&self) -> u64 {
            1_700_000_000
        }
        fn pinned_key(&self, kid: &str) -> Option<String> {
            self.pin.clone().filter(|_| kid == "test-pass")
        }
        async fn member(
            &self,
            shard: &str,
            digest: &[u8; 32],
            now: u64,
        ) -> Result<bool, BackendError> {
            self.calls
                .borrow_mut()
                .push(Call::Membership(shard.to_owned(), *digest));
            if self.fail {
                return Err(BackendError);
            }
            Ok(self
                .objects
                .get(shard)
                .is_some_and(|bytes| crate::index::contains(shard, bytes, digest, now)))
        }
        async fn key_entry(&self, kv_name: &str) -> Result<Option<String>, BackendError> {
            self.calls.borrow_mut().push(Call::Kv(kv_name.to_owned()));
            if self.fail {
                return Err(BackendError);
            }
            Ok(self.keys.get(kv_name).cloned())
        }
        async fn head(&self, key: &str) -> Result<Option<ObjectMeta>, BackendError> {
            self.calls.borrow_mut().push(Call::Head(key.to_owned()));
            Ok(self.objects.get(key).map(|b| Self::meta(b)))
        }
        async fn get(
            &self,
            key: &str,
            range: Option<ByteRange>,
        ) -> Result<Fetched<Vec<u8>>, BackendError> {
            self.calls
                .borrow_mut()
                .push(Call::Get(key.to_owned(), range));
            let Some(bytes) = self.objects.get(key) else {
                return Ok(Fetched::Missing);
            };
            let size = bytes.len() as u64;
            let (offset, length) = match range {
                None => {
                    return Ok(Fetched::Found {
                        meta: Self::meta(bytes),
                        served: None,
                        body: bytes.clone(),
                    });
                }
                Some(ByteRange::Bounded { offset, length }) => (offset, length),
                Some(ByteRange::From { offset }) => (offset, size.saturating_sub(offset)),
                Some(ByteRange::Suffix { length }) => {
                    (size.saturating_sub(length), length.min(size))
                }
            };
            if offset >= size {
                return Ok(Fetched::RangeNotSatisfiable);
            }
            let length = length.min(size - offset);
            Ok(Fetched::Found {
                meta: Self::meta(bytes),
                served: Some(ServedRange {
                    offset: Some(offset),
                    length: Some(length),
                    suffix: None,
                }),
                body: bytes[offset as usize..(offset + length) as usize].to_vec(),
            })
        }
    }

    fn request<'a>(
        method: &str,
        path: &'a str,
        auth: Option<&'a str>,
        range: Option<&'a str>,
    ) -> Request<'a> {
        Request {
            method: Method::parse(method),
            path,
            authorization: auth,
            range,
            if_range: None,
        }
    }

    fn header<'r, B>(reply: &'r Reply<B>, name: &str) -> Option<&'r str> {
        reply
            .headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    fn error_code<B>(reply: &Reply<B>) -> String {
        match &reply.body {
            ReplyBody::Json(json) => json.clone(),
            _ => panic!("expected a JSON error"),
        }
    }

    fn setup() -> (String, String, Fake) {
        let key = fake_key('a');
        let revoked = fake_key('b');
        let fake = Fake::default()
            .with_key(&key, "active")
            .with_key(&revoked, "revoked")
            .with_object("chunks/ab/abc", b"0123456789");
        (format!("Bearer {key}"), format!("Bearer {revoked}"), fake)
    }

    fn signed_pass() -> (String, String) {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as b64};
        use ed25519_compact::{KeyPair, Seed};
        use std::hash::{BuildHasher, RandomState};

        // Throwaway test fixture, independent of Node and any real key material.
        let random = RandomState::new();
        let seed = std::array::from_fn(|i| random.hash_one(i) as u8);
        let pair = KeyPair::from_seed(Seed::new(seed));
        let header =
            b64.encode(r#"{"alg":"EdDSA","typ":"buildmed-licence-pass+jwt","kid":"test-pass"}"#);
        let claims = b64.encode(concat!(
            r#"{"iss":"buildmed-portal","aud":"buildmed-download","sub":"00000000-0000-4000-8000-000000000001","#,
            r#""product":"medsim","track":"stable/windows-x86_64","iat":1700000000,"exp":1700000300,"#,
            r#""jti":"00000000-0000-4000-8000-000000000002"}"#,
        ));
        let input = format!("{header}.{claims}");
        let signature = b64.encode(pair.sk.sign(input.as_bytes(), None).as_ref());
        (
            format!("Bearer {input}.{signature}"),
            b64.encode(pair.pk.as_ref()),
        )
    }

    #[test]
    fn licence_refusals_never_read_the_requested_object() {
        let (auth, pin) = signed_pass();
        let mut fake = Fake {
            pin: Some(pin),
            ..Fake::default()
        };
        let path = format!("/chunks/{}", "ab".repeat(32));
        let other = "/releases/medsim-pro/stable/windows-x86_64/release.json";
        let bad = format!("{auth}x");
        for (credential, object, fail, status, code) in [
            (&bad, path.as_str(), false, 401, "pass_invalid"),
            (&auth, other, false, 403, "pass_scope"),
            (&auth, &path, false, 403, "pass_scope"),
            (&auth, &path, true, 502, "storage_unavailable"),
        ] {
            fake.fail = fail;
            let reply = block_on(handle(
                &fake,
                request("GET", object, Some(credential), Some("bytes=0-1")),
            ));
            assert_eq!(reply.status, status);
            assert!(error_code(&reply).contains(code));
            assert_eq!(header(&reply, "www-authenticate").is_some(), status == 401);
            let calls = fake.calls.take();
            if status == 401 || object == other {
                assert!(calls.is_empty());
            } else {
                assert_eq!(
                    calls,
                    [Call::Membership(
                        "membership/v1/medsim/stable/windows-x86_64/chunks/ab".into(),
                        [0xab; 32]
                    )]
                );
            }
        }
    }

    #[test]
    fn streams_a_whole_object_with_one_r2_get() {
        let (auth, _, fake) = setup();
        let reply = block_on(handle(
            &fake,
            request("GET", "/chunks/ab/abc", Some(&auth), None),
        ));
        assert_eq!(reply.status, 200);
        assert_eq!(header(&reply, "content-length"), Some("10"));
        assert_eq!(
            header(&reply, "content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(header(&reply, MARKER_HEADER), Some("1"));
        assert!(matches!(reply.body, ReplyBody::Object(ref b) if b == b"0123456789"));
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert!(matches!(&calls[0], Call::Kv(name) if name.starts_with("tk:")));
        assert_eq!(calls[1], Call::Get("chunks/ab/abc".into(), None));
    }

    #[test]
    fn head_uses_one_r2_head() {
        let (auth, _, fake) = setup();
        let reply = block_on(handle(
            &fake,
            request("HEAD", "/chunks/ab/abc", Some(&auth), Some("bytes=0-1")),
        ));
        assert_eq!(reply.status, 200);
        assert_eq!(header(&reply, "content-length"), Some("10"));
        assert!(matches!(reply.body, ReplyBody::Empty));
        assert_eq!(fake.calls.borrow()[1], Call::Head("chunks/ab/abc".into()));
        assert_eq!(fake.r2_calls(), 1);
    }

    #[test]
    fn serves_ranges() {
        let (auth, _, fake) = setup();
        for (range, status, content_range, body) in [
            ("bytes=2-4", 206, Some("bytes 2-4/10"), &b"234"[..]),
            ("bytes=8-", 206, Some("bytes 8-9/10"), b"89"),
            ("bytes=-3", 206, Some("bytes 7-9/10"), b"789"),
            ("bytes=5-500", 206, Some("bytes 5-9/10"), b"56789"),
            ("bytes=0-1,3-4", 200, None, b"0123456789"),
        ] {
            let reply = block_on(handle(
                &fake,
                request("GET", "/chunks/ab/abc", Some(&auth), Some(range)),
            ));
            assert_eq!(reply.status, status, "{range}");
            assert_eq!(header(&reply, "content-range"), content_range, "{range}");
            assert_eq!(
                header(&reply, "content-length"),
                Some(body.len().to_string().as_str())
            );
            assert!(
                matches!(reply.body, ReplyBody::Object(ref b) if b == body),
                "{range}"
            );
        }
        let reply = block_on(handle(
            &fake,
            request("GET", "/chunks/ab/abc", Some(&auth), Some("bytes=10-")),
        ));
        assert_eq!(reply.status, 416);
        assert!(error_code(&reply).contains("range_not_satisfiable"));
        assert_eq!(fake.r2_calls(), 6);
    }

    #[test]
    fn missing_object_is_404() {
        let (auth, _, fake) = setup();
        let reply = block_on(handle(
            &fake,
            request("GET", "/chunks/ab/nope", Some(&auth), None),
        ));
        assert_eq!(reply.status, 404);
        assert!(error_code(&reply).contains("\"error\":\"not_found\""));
        let reply = block_on(handle(
            &fake,
            request("HEAD", "/chunks/ab/nope", Some(&auth), None),
        ));
        assert_eq!(reply.status, 404);
        assert_eq!(fake.r2_calls(), 2);
    }

    #[test]
    fn refusals_read_no_r2_and_malformed_requests_read_no_kv() {
        let (auth, revoked, fake) = setup();
        let unknown = format!("Bearer {}", fake_key('c'));
        // (method, path, authorization, status, error code, KV reads)
        type Case<'a> = (&'a str, &'a str, Option<&'a str>, u16, &'a str, usize);
        let cases: [Case; 7] = [
            (
                "PUT",
                "/chunks/ab/abc",
                Some(&auth),
                405,
                "method_not_allowed",
                0,
            ),
            (
                "DELETE",
                "/chunks/ab/abc",
                Some(&auth),
                405,
                "method_not_allowed",
                0,
            ),
            ("GET", "/chunks/ab/abc", None, 401, "key_missing", 0),
            (
                "GET",
                "/chunks/ab/abc",
                Some("Bearer bmhub_tk_short"),
                401,
                "key_missing",
                0,
            ),
            ("GET", "/../secret", Some(&auth), 400, "bad_object_key", 0),
            (
                "GET",
                "/chunks/ab/abc",
                Some(&unknown),
                401,
                "key_unknown",
                1,
            ),
            (
                "GET",
                "/chunks/ab/abc",
                Some(&revoked),
                403,
                "key_revoked",
                1,
            ),
        ];
        for (method, path, auth, status, code, kv_reads) in cases {
            fake.calls.borrow_mut().clear();
            let reply = block_on(handle(&fake, request(method, path, auth, None)));
            assert_eq!(reply.status, status, "{method} {path} {code}");
            assert!(
                error_code(&reply).contains(&format!("\"error\":\"{code}\"")),
                "{code}"
            );
            assert_eq!(header(&reply, MARKER_HEADER), Some("1"));
            assert_eq!(fake.calls.borrow().len(), kv_reads, "{code}");
            assert_eq!(header(&reply, "www-authenticate").is_some(), status == 401);
        }
    }

    #[test]
    fn if_range_sends_the_whole_object() {
        let (auth, _, fake) = setup();
        let mut req = request("GET", "/chunks/ab/abc", Some(&auth), Some("bytes=2-4"));
        req.if_range = Some("\"old\"");
        let reply = block_on(handle(&fake, req));
        assert_eq!(reply.status, 200);
        assert_eq!(header(&reply, "content-range"), None);
        assert_eq!(
            fake.calls.borrow()[1],
            Call::Get("chunks/ab/abc".into(), None)
        );
    }

    #[test]
    fn bad_entries_and_backend_failures_fail_closed() {
        let key = fake_key('a');
        let auth = format!("Bearer {key}");
        let fake = Fake::default().with_key(&key, "yes").with_object("a", b"x");
        let reply = block_on(handle(&fake, request("GET", "/a", Some(&auth), None)));
        assert_eq!(reply.status, 403);
        assert_eq!(fake.r2_calls(), 0);
        let fake = Fake {
            fail: true,
            ..Fake::default()
                .with_key(&key, "active")
                .with_object("a", b"x")
        };
        let reply = block_on(handle(&fake, request("GET", "/a", Some(&auth), None)));
        assert_eq!(reply.status, 502);
        assert_eq!(fake.r2_calls(), 0);
    }

    #[test]
    fn error_bodies_are_json() {
        for refusal in [
            Refusal::MethodNotAllowed,
            Refusal::MissingOrMalformedKey,
            Refusal::InvalidPass,
            Refusal::OutOfScope,
            Refusal::UnknownKey,
            Refusal::RevokedKey,
            Refusal::UnreadableKeyEntry,
            Refusal::BadObjectKey,
            Refusal::NotFound,
            Refusal::RangeNotSatisfiable,
            Refusal::Backend,
        ] {
            let reply: Reply<()> = refuse(refusal);
            let json = error_code(&reply);
            assert!(
                json.starts_with("{\"error\":\"") && json.ends_with("\"}"),
                "{json}"
            );
            assert_eq!(json.matches("\":\"").count(), 2, "{json}");
        }
    }
}
