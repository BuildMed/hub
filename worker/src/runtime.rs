//! The Workers runtime side: the fetch entry point and the three bindings.
//!
//! The bindings are declared here rather than through `worker::Bucket` and `worker::KvStore`, so that the only
//! methods this Worker can call are the ones listed below: `get` and `head` on R2, `get` on KV. An R2 binding
//! can't be made read-only on Cloudflare's side (ADR 0003), so this is where "reads only" is enforced, and
//! `worker/tests/worker.test.mjs` ("read-only binding use") checks that no other binding API is used.

use js_sys::futures::JsFuture;
use js_sys::{Object, Promise, Reflect};
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use wasm_bindgen::prelude::*;
use worker::{Context, Env, event};

use crate::handler::{self, Backend, BackendError, Fetched, Method, ObjectMeta, ReplyBody};
use crate::http::{ByteRange, ServedRange};
use crate::index;

/// Binding names, as in `worker/wrangler.toml`.
const BUCKET_BINDING: &str = "BUILDS";
const KEYS_BINDING: &str = "TESTER_KEYS";

#[wasm_bindgen]
extern "C" {
    /// The R2 bucket binding, with only its two read methods declared.
    type ReadOnlyBucket;
    #[wasm_bindgen(method, catch, js_name = get)]
    fn r2_get(this: &ReadOnlyBucket, key: &str, options: &JsValue) -> Result<Promise, JsValue>;
    #[wasm_bindgen(method, catch, js_name = head)]
    fn r2_head(this: &ReadOnlyBucket, key: &str) -> Result<Promise, JsValue>;

    /// An `R2Object` or `R2ObjectBody`.
    type R2ObjectRef;
    #[wasm_bindgen(method, getter)]
    fn size(this: &R2ObjectRef) -> f64;
    #[wasm_bindgen(method, getter, js_name = httpEtag)]
    fn http_etag(this: &R2ObjectRef) -> String;
    #[wasm_bindgen(method, getter, js_name = httpMetadata)]
    fn http_metadata(this: &R2ObjectRef) -> JsValue;
    #[wasm_bindgen(method, getter)]
    fn range(this: &R2ObjectRef) -> JsValue;
    #[wasm_bindgen(method, getter)]
    fn body(this: &R2ObjectRef) -> JsValue;
    #[wasm_bindgen(method, catch, js_name = arrayBuffer)]
    fn array_buffer(this: &R2ObjectRef) -> Result<Promise, JsValue>;

    /// The Workers KV binding, with only `get` declared.
    type KeyNamespace;
    #[wasm_bindgen(method, catch, js_name = get)]
    fn kv_get(this: &KeyNamespace, key: &str) -> Result<Promise, JsValue>;
}

struct Bindings {
    bucket: ReadOnlyBucket,
    keys: KeyNamespace,
    pass_keys: Option<Object>,
}

impl Bindings {
    fn from_env(env: &Env) -> Option<Self> {
        let binding = |name: &str| {
            Reflect::get(env, &JsValue::from_str(name))
                .ok()
                .filter(|v| v.is_object())
        };
        Some(Self {
            bucket: binding(BUCKET_BINDING)?.unchecked_into(),
            keys: binding(KEYS_BINDING)?.unchecked_into(),
            pass_keys: binding("LICENCE_PASS_KEYS").map(JsCast::unchecked_into),
        })
    }
}

async fn settle(promise: Result<Promise, JsValue>) -> Result<JsValue, JsValue> {
    JsFuture::from(promise?).await
}

fn number(value: &JsValue, field: &str) -> Option<u64> {
    let n = Reflect::get(value, &JsValue::from_str(field))
        .ok()?
        .as_f64()?;
    (n >= 0.0 && n.fract() == 0.0).then_some(n as u64)
}

fn meta(object: &R2ObjectRef) -> ObjectMeta {
    let content_type = Reflect::get(&object.http_metadata(), &JsValue::from_str("contentType"))
        .ok()
        .and_then(|v| v.as_string())
        .filter(|v| !v.is_empty());
    ObjectMeta {
        size: object.size() as u64,
        http_etag: object.http_etag(),
        content_type,
    }
}

fn range_options(range: ByteRange) -> JsValue {
    let options = Object::new();
    let set = |field: &str, value: u64| {
        // `byte_range` clamps every value to 2^53 - 1, so the conversion is exact.
        let _ = Reflect::set(
            &options,
            &JsValue::from_str(field),
            &JsValue::from_f64(value as f64),
        );
    };
    match range {
        ByteRange::Bounded { offset, length } => {
            set("offset", offset);
            set("length", length);
        }
        ByteRange::From { offset } => set("offset", offset),
        ByteRange::Suffix { length } => set("suffix", length),
    }
    let wrapper = Object::new();
    let _ = Reflect::set(&wrapper, &JsValue::from_str("range"), &options);
    wrapper.into()
}

/// R2 rejects a range it can't serve (one starting at or past the end) with error code 10039 in the message.
/// Any other failure is a storage error (502), never a silent 416.
fn is_range_error(error: &JsValue) -> bool {
    Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|m| m.as_string())
        .is_some_and(|message| message.contains("(10039)"))
}

fn log_failure(what: &str, error: &JsValue) {
    // Never includes the tester key: the only names passed to the bindings are object keys and KV entry hashes.
    let message = Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "unknown error".to_owned());
    worker::console_error!("{what} failed: {message}");
}

const CACHE_TTL_SECS: u64 = 30;
const MAX_CACHED_SHARDS: usize = 256;
const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;

// One cache per isolate. Only a positive lookup can skip R2, so a new
// release is accessible immediately even with an older shard in memory.
struct Cached {
    key: String,
    bytes: Vec<u8>,
    loaded: u64,
}

thread_local! {
    static BAD_PINS: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
    static CACHE: RefCell<VecDeque<Cached>> = const { RefCell::new(VecDeque::new()) };
}

/// Only configured IDs reach here. Log once per ID per isolate, never the value.
pub(crate) fn log_bad_pin(kid: &str) {
    if BAD_PINS.with_borrow_mut(|seen| seen.insert(kid.to_owned())) {
        worker::console_error!("Invalid LICENCE_PASS_KEYS public key for kid {kid}");
    }
}

impl Backend for Bindings {
    type Body = web_sys::ReadableStream;

    fn now(&self) -> u64 {
        (js_sys::Date::now() / 1000.0) as u64
    }

    fn pinned_key(&self, kid: &str) -> Option<String> {
        let keys = self.pass_keys.as_ref()?;
        let name = JsValue::from_str(kid);
        if !Object::has_own(keys, &name) {
            return None;
        }
        // A present non-string value is a malformed pin, unlike an unknown ID.
        Some(
            Reflect::get(keys, &name)
                .ok()?
                .as_string()
                .unwrap_or_default(),
        )
    }

    async fn member(&self, key: &str, digest: &[u8; 32], now: u64) -> Result<bool, BackendError> {
        if CACHE.with_borrow(|cache| {
            cache.iter().any(|item| {
                item.key == key
                    && now.saturating_sub(item.loaded) < CACHE_TTL_SECS
                    && index::contains(key, &item.bytes, digest, now)
            })
        }) {
            return Ok(true);
        }
        let value = settle(self.bucket.r2_get(key, &JsValue::UNDEFINED))
            .await
            .map_err(|_| BackendError)?;
        if value.is_null() || value.is_undefined() {
            return Ok(false);
        }
        let object: &R2ObjectRef = value.unchecked_ref();
        if object.size() > index::MAX_BYTES as f64 {
            return Ok(false);
        }
        let buffer = settle(object.array_buffer())
            .await
            .map_err(|_| BackendError)?;
        let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
        if !index::contains(key, &bytes, digest, now) {
            return Ok(false);
        }
        CACHE.with_borrow_mut(|cache| {
            cache.retain(|item| item.key != key);
            let mut size = bytes.len() + cache.iter().map(|item| item.bytes.len()).sum::<usize>();
            while cache.len() >= MAX_CACHED_SHARDS || size > MAX_CACHE_BYTES {
                size -= cache.pop_front().unwrap().bytes.len();
            }
            cache.push_back(Cached {
                key: key.to_owned(),
                bytes,
                loaded: now,
            });
        });
        Ok(true)
    }

    async fn key_entry(&self, kv_name: &str) -> Result<Option<String>, BackendError> {
        let value = settle(self.keys.kv_get(kv_name)).await.map_err(|e| {
            log_failure("KV get", &e);
            BackendError
        })?;
        Ok(value.as_string())
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>, BackendError> {
        let value = settle(self.bucket.r2_head(key)).await.map_err(|e| {
            log_failure("R2 head", &e);
            BackendError
        })?;
        if value.is_null() || value.is_undefined() {
            return Ok(None);
        }
        Ok(Some(meta(value.unchecked_ref())))
    }

    async fn get(
        &self,
        key: &str,
        range: Option<ByteRange>,
    ) -> Result<Fetched<Self::Body>, BackendError> {
        let options = range.map_or(JsValue::UNDEFINED, range_options);
        let value = match settle(self.bucket.r2_get(key, &options)).await {
            Ok(value) => value,
            Err(error) if range.is_some() && is_range_error(&error) => {
                return Ok(Fetched::RangeNotSatisfiable);
            }
            Err(error) => {
                log_failure("R2 get", &error);
                return Err(BackendError);
            }
        };
        if value.is_null() || value.is_undefined() {
            return Ok(Fetched::Missing);
        }
        let object: &R2ObjectRef = value.unchecked_ref();
        let body = object.body();
        if !body.is_object() {
            log_failure("R2 get", &JsValue::from_str("object has no body"));
            return Err(BackendError);
        }
        let served = range.map(|_| {
            let echoed = object.range();
            ServedRange {
                offset: number(&echoed, "offset"),
                length: number(&echoed, "length"),
                suffix: number(&echoed, "suffix"),
            }
        });
        Ok(Fetched::Found {
            meta: meta(object),
            served,
            body: body.unchecked_into(),
        })
    }
}

/// Takes the raw `web_sys::Request`: `worker::Request` would convert the whole `request.cf` object on every
/// request, which profiling showed to be the largest CPU cost here.
#[event(fetch)]
async fn fetch(
    req: web_sys::Request,
    env: Env,
    _ctx: Context,
) -> worker::Result<web_sys::Response> {
    let Some(bindings) = Bindings::from_env(&env) else {
        worker::console_error!("missing binding {BUCKET_BINDING} or {KEYS_BINDING}");
        return reply(handler::misconfigured());
    };
    let headers = req.headers();
    let authorization = headers.get("authorization")?;
    let range = headers.get("range")?;
    let if_range = headers.get("if-range")?;
    let url = req.url();
    let request = handler::Request {
        method: Method::parse(&req.method()),
        path: url_path(&url),
        authorization: authorization.as_deref(),
        range: range.as_deref(),
        if_range: if_range.as_deref(),
    };
    reply(handler::handle(&bindings, request).await)
}

/// The path of an absolute URL the runtime hands over (`https://host/path?query`), without query or fragment.
fn url_path(url: &str) -> &str {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    after_scheme.find('/').map_or("/", |i| &after_scheme[i..])
}

fn reply(reply: handler::Reply<web_sys::ReadableStream>) -> worker::Result<web_sys::Response> {
    let headers = web_sys::Headers::new()?;
    for (name, value) in &reply.headers {
        headers.set(name, value)?;
    }
    let init = web_sys::ResponseInit::new();
    init.set_status(reply.status);
    init.set_headers(&headers);
    let response = match reply.body {
        ReplyBody::Empty => web_sys::Response::new_with_opt_str_and_init(None, &init)?,
        ReplyBody::Json(json) => web_sys::Response::new_with_opt_str_and_init(Some(&json), &init)?,
        // The runtime's own stream: R2 bytes go straight to the client and never enter wasm.
        ReplyBody::Object(stream) => {
            web_sys::Response::new_with_opt_readable_stream_and_init(Some(&stream), &init)?
        }
    };
    Ok(response)
}
