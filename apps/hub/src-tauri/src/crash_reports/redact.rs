//! What a crash report may carry (`docs/crash-reports.md`, "Privacy").
//!
//! Every event and log goes through [`event`] or [`log`] before it is sent.
//! Fields that may hold personal data are dropped outright (user, request,
//! extra data, tags, breadcrumb data, frame variables and source lines,
//! absolute frame paths, unknown contexts, log attributes off the allowlist).
//! What is left is redacted string by string:
//!
//! - **every string:** whole absolute paths (Windows drive, UNC, `\\?\`,
//!   escaped `\\`, Unix, `~/`, `file:` URLs) become `<path>`; URL user info
//!   and query strings, and email addresses, are removed; this user's home
//!   folder, user name and machine name are replaced wherever they appear;
//!   file and module paths are cut to their last component;
//! - **free text** (messages, exception values, log bodies, breadcrumb
//!   messages): also `Bearer`/`Basic` credentials, values of `key=value`,
//!   `key: value` and `--key value` pairs whose key looks secret, tester keys,
//!   and long opaque tokens.
//!
//! An event or log that can't make the round trip is dropped, not sent.

use std::sync::OnceLock;

use sentry::protocol::{Event, Log};
use serde_json::Value;

pub const PATH: &str = "<path>";
pub const REDACTED: &str = "<redacted>";
const USER: &str = "<user>";
const HOST: &str = "<host>";
const EMAIL: &str = "<email>";

/// Top-level event fields that are never sent.
const EVENT_DROP: &[&str] = &["user", "request", "server_name", "extra", "tags", "modules"];
/// The only contexts sent; others (including the `log` integration's
/// key-value attributes) are dropped.
const CONTEXTS_KEEP: &[&str] = &["os", "device", "rust", "trace", "Rust Log Metadata"];
/// Dropped wherever they appear: frame variables and source lines, absolute
/// frame paths, and free-form `data` maps (breadcrumbs, mechanisms, spans).
const KEYS_DROP: &[&str] = &[
    "abs_path",
    "vars",
    "pre_context",
    "context_line",
    "post_context",
    "data",
];
/// Cut to their last path component (a debug image's `name` is its file).
const BASENAME_KEYS: &[&str] = &["filename", "code_file", "debug_file", "name"];
/// Free text, redacted with the credential rules too.
const TEXT_KEYS: &[&str] = &[
    "message",
    "formatted",
    "params",
    "value",
    "body",
    "description",
];
/// The only log attributes sent.
const LOG_ATTRIBUTES_KEEP: &[&str] = &[
    "sentry.environment",
    "sentry.release",
    "sentry.sdk.name",
    "sentry.sdk.version",
    "sentry.origin",
    "os.name",
    "os.version",
    "logger.target",
    "logger.module_path",
    "logger.file",
    "logger.line",
];

/// An event as it may be sent, or `None` to drop it.
pub fn event(event: Event<'static>) -> Option<Event<'static>> {
    event_with(event, redactor())
}

/// A log as it may be sent, or `None` to drop it.
pub fn log(log: Log) -> Option<Log> {
    log_with(log, redactor())
}

fn event_with(event: Event<'static>, r: &Redactor) -> Option<Event<'static>> {
    let mut json = serde_json::to_value(event).ok()?;
    let top = json.as_object_mut()?;
    top.retain(|k, _| !EVENT_DROP.contains(&k.as_str()));
    if let Some(Value::Object(contexts)) = top.get_mut("contexts") {
        contexts.retain(|k, _| CONTEXTS_KEEP.contains(&k.as_str()));
    }
    walk(&mut json, Mode::Field, r);
    serde_json::from_value(json).ok()
}

fn log_with(mut log: Log, r: &Redactor) -> Option<Log> {
    log.attributes
        .retain(|k, _| LOG_ATTRIBUTES_KEEP.contains(&k.as_str()));
    let mut json = serde_json::to_value(log).ok()?;
    walk(&mut json, Mode::Field, r);
    serde_json::from_value(json).ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Field,
    Text,
    Basename,
}

fn walk(value: &mut Value, mode: Mode, r: &Redactor) {
    match value {
        Value::String(s) => {
            *s = match mode {
                Mode::Field => r.field(s),
                Mode::Text => r.text(s),
                Mode::Basename => r.field(basename(s)),
            };
        }
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, mode, r)),
        Value::Object(map) => {
            map.retain(|k, _| !KEYS_DROP.contains(&k.as_str()));
            for (k, v) in map.iter_mut() {
                let child = if mode == Mode::Text || TEXT_KEYS.contains(&k.as_str()) {
                    Mode::Text
                } else if BASENAME_KEYS.contains(&k.as_str()) {
                    Mode::Basename
                } else {
                    Mode::Field
                };
                walk(v, child, r);
            }
        }
        _ => {}
    }
}

fn basename(s: &str) -> &str {
    s.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(s)
}

fn redactor() -> &'static Redactor {
    static REDACTOR: OnceLock<Redactor> = OnceLock::new();
    REDACTOR.get_or_init(Redactor::from_env)
}

/// Redacts strings; holds this machine's home folder, user name and machine
/// name, which are replaced wherever they appear.
pub struct Redactor {
    /// (needle, replacement, whole words only), longest first.
    needles: Vec<(String, &'static str, bool)>,
}

impl Redactor {
    fn from_env() -> Self {
        let get = |var: &str| std::env::var(var).ok();
        Self::new(
            ["USERPROFILE", "HOME"]
                .iter()
                .filter_map(|v| get(v))
                .collect(),
            ["USERNAME", "USER", "LOGNAME"]
                .iter()
                .filter_map(|v| get(v))
                .collect(),
            ["COMPUTERNAME", "HOSTNAME"]
                .iter()
                .filter_map(|v| get(v))
                .collect(),
        )
    }

    pub fn new(homes: Vec<String>, users: Vec<String>, hosts: Vec<String>) -> Self {
        let mut needles = Vec::new();
        for home in homes {
            let home = home.trim_end_matches(['/', '\\']);
            if home.len() > 1 {
                needles.push((home.to_owned(), PATH, false));
                needles.push((home.replace('\\', "/"), PATH, false));
                needles.push((home.replace('\\', "\\\\"), PATH, false));
            }
        }
        // Shorter names would match ordinary words.
        for (names, replacement) in [(users, USER), (hosts, HOST)] {
            for name in names {
                let name = name.trim();
                if name.len() >= 3 {
                    needles.push((name.to_owned(), replacement, true));
                }
            }
        }
        needles.sort_by_key(|(n, _, _)| std::cmp::Reverse(n.len()));
        needles.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
        Self { needles }
    }

    /// Any string: paths, URLs, email addresses and this machine's names.
    pub fn field(&self, s: &str) -> String {
        let s = redact_paths(s);
        let s = redact_urls(&s);
        let s = redact_emails(&s);
        self.replace_needles(&s)
    }

    /// Free text: [`Self::field`], then credentials and opaque tokens.
    pub fn text(&self, s: &str) -> String {
        let s = self.field(s);
        let s = redact_auth_schemes(&s);
        let s = redact_pairs(&s);
        redact_tokens(&s)
    }

    fn replace_needles(&self, s: &str) -> String {
        let mut out = s.to_owned();
        for (needle, replacement, words) in &self.needles {
            out = replace_ci(&out, needle, replacement, *words);
        }
        out
    }
}

/// Replaces each ASCII-case-insensitive match of `needle` in `s`; with
/// `words`, only matches not inside a longer word.
fn replace_ci(s: &str, needle: &str, replacement: &str, words: bool) -> String {
    let hay = s.to_ascii_lowercase();
    let pin = needle.to_ascii_lowercase();
    if pin.is_empty() || !hay.contains(&pin) {
        return s.to_owned();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = hay[from..].find(&pin) {
        let at = from + found;
        let end = at + pin.len();
        let word_ok =
            !words || ((at == 0 || !is_word(b[at - 1])) && (end == b.len() || !is_word(b[end])));
        if word_ok && s.is_char_boundary(at) && s.is_char_boundary(end) {
            out.push_str(&s[copied..at]);
            out.push_str(replacement);
            copied = end;
            from = end;
        } else {
            from = at + 1;
            while from < hay.len() && !hay.is_char_boundary(from) {
                from += 1;
            }
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn is_sep(c: u8) -> bool {
    c == b'/' || c == b'\\'
}

/// Characters a path component starts with.
fn is_component(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, b'_' | b'.' | b'-' | b'~' | b'$' | b'%' | b'?')
        || c >= 0x80
}

/// Characters that end a path (a space ends one only sometimes).
fn ends_path(c: u8) -> bool {
    matches!(
        c,
        b'"' | b'\'' | b'`' | b'<' | b'>' | b'|' | b',' | b';' | b'[' | b']' | b'{' | b'}' | b'*'
    ) || (c.is_ascii_whitespace() && c != b' ')
}

/// Folders whose child is a user's name.
fn is_user_parent(component: &[u8]) -> bool {
    let c = component.to_ascii_lowercase();
    matches!(
        c.as_slice(),
        b"users" | b"home" | b"documents and settings" | b"profiles"
    )
}

/// Every absolute path in `s` becomes [`PATH`].
fn redact_paths(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = path_at(b, i) {
            out.push_str(&s[copied..i]);
            out.push_str(PATH);
            copied = end;
            i = end;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

/// Where the path starting at `i` ends, if one starts there.
fn path_at(b: &[u8], i: usize) -> Option<usize> {
    let prev = i.checked_sub(1).map(|p| b[p]);
    if prev.is_some_and(|p| {
        p.is_ascii_alphanumeric()
            || matches!(p, b'_' | b'-' | b'.' | b'/' | b'\\' | b'%' | b'$')
            || p >= 0x80
    }) {
        return None;
    }
    let at = |k: usize| b.get(i + k).copied();
    let starts = if b[i..].len() >= 5 && b[i..i + 5].eq_ignore_ascii_case(b"file:") {
        true
    } else if b[i].is_ascii_alphabetic() && at(1) == Some(b':') && at(2).is_some_and(is_sep) {
        // C:\ or C:/
        true
    } else if b[i] == b'~' {
        at(1).is_some_and(is_sep)
    } else if is_sep(b[i]) {
        if b[i] == b'/' && at(1) == Some(b'/') && prev == Some(b':') {
            // a URL's `://`
            false
        } else {
            // `\\server`, `\\?\`, `\\\\` (escaped), `/x`, `\x`
            let mut k = i;
            while k < b.len() && is_sep(b[k]) {
                k += 1;
            }
            b.get(k).is_some_and(|&c| is_component(c))
        }
    } else {
        false
    };
    if !starts {
        return None;
    }

    let mut j = i;
    let mut component = i;
    // Whether the component being read is a user's name (after `Users\`):
    // it runs to the next separator, spaces and all.
    let mut user_name = false;
    while j < b.len() {
        let c = b[j];
        if is_sep(c) {
            if j > component {
                user_name = is_user_parent(&b[component..j]);
            }
            component = j + 1;
        } else if ends_path(c) || (user_name && c == b':') {
            break;
        } else if c == b' ' && !user_name {
            // "Program Files (x86)\x": carry on if one of the next three
            // words has a separator.
            if !separator_ahead(&b[j + 1..], 3) {
                break;
            }
        }
        j += 1;
    }
    // Leave a sentence's closing punctuation.
    while j > i + 1 && matches!(b[j - 1], b'.' | b':' | b')' | b' ') {
        if b[j - 1] == b')' && b[i..j].contains(&b'(') {
            break;
        }
        j -= 1;
    }
    (j > i + 1).then_some(j)
}

/// Whether one of the next `words` space-separated words in `rest` holds a
/// path separator, before anything that ends a path.
fn separator_ahead(rest: &[u8], words: usize) -> bool {
    let mut seen = 0;
    for &c in rest {
        if is_sep(c) {
            return true;
        }
        if ends_path(c) {
            return false;
        }
        if c == b' ' {
            seen += 1;
            if seen == words {
                return false;
            }
        }
    }
    false
}

/// URL user info and query strings and fragments are removed.
fn redact_urls(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = s[from..].find("://") {
        let host = from + found + 3;
        let end = b[host..]
            .iter()
            .position(|&c| {
                c.is_ascii_whitespace() || matches!(c, b'"' | b'\'' | b'<' | b'>' | b'`')
            })
            .map_or(b.len(), |p| host + p);
        let authority_end = b[host..end]
            .iter()
            .position(|&c| matches!(c, b'/' | b'?' | b'#'))
            .map_or(end, |p| host + p);
        if let Some(at) = b[host..authority_end].iter().rposition(|&c| c == b'@') {
            out.push_str(&s[copied..host]);
            out.push_str(REDACTED);
            copied = host + at;
        }
        if let Some(q) = b[authority_end..end]
            .iter()
            .position(|&c| c == b'?' || c == b'#')
        {
            let q = authority_end + q;
            out.push_str(&s[copied..=q]);
            out.push_str(REDACTED);
            copied = end;
        }
        from = end.max(host);
    }
    out.push_str(&s[copied..]);
    out
}

fn redact_emails(s: &str) -> String {
    let b = s.as_bytes();
    let local = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-');
    let domain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-');
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'@' {
            let mut start = i;
            while start > copied && local(b[start - 1]) {
                start -= 1;
            }
            let mut end = i + 1;
            while end < b.len() && domain(b[end]) {
                end += 1;
            }
            while end > i + 1 && b[end - 1] == b'.' {
                end -= 1;
            }
            let host = &s[i + 1..end];
            let tld_ok = host.contains('.')
                && host
                    .rsplit('.')
                    .next()
                    .is_some_and(|t| t.len() >= 2 && t.bytes().all(|c| c.is_ascii_alphabetic()));
            if start < i && tld_ok {
                out.push_str(&s[copied..start]);
                out.push_str(EMAIL);
                copied = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

/// Whether a key name looks like it holds a secret.
fn secret_key(name: &str) -> bool {
    const PARTS: &[&str] = &[
        "token",
        "secret",
        "passw",
        "pwd",
        "auth",
        "cookie",
        "session",
        "credential",
        "signature",
        "licen",
        "private",
        "key",
    ];
    let name = name.to_ascii_lowercase();
    PARTS.iter().any(|p| name.contains(p))
}

fn value_end(b: &[u8], start: usize) -> usize {
    b[start..]
        .iter()
        .position(|&c| {
            c.is_ascii_whitespace()
                || matches!(
                    c,
                    b'"' | b'\'' | b'&' | b',' | b';' | b'}' | b')' | b']' | b'`'
                )
        })
        .map_or(b.len(), |p| start + p)
}

/// `Bearer x` and `Basic x` (a value of 12 or more characters): the
/// credential goes.
fn redact_auth_schemes(s: &str) -> String {
    let mut out = s.to_owned();
    for (scheme, min) in [("bearer ", 1), ("basic ", 12)] {
        let hay = out.to_ascii_lowercase();
        let b = out.as_bytes();
        let mut next = String::with_capacity(out.len());
        let mut copied = 0;
        for (at, _) in hay.match_indices(scheme) {
            if at < copied || (at > 0 && is_word(b[at - 1])) {
                continue;
            }
            let start = at + scheme.len();
            let end = value_end(b, start);
            if end >= start + min && &out[start..end] != REDACTED {
                next.push_str(&out[copied..start]);
                next.push_str(REDACTED);
                copied = end;
            }
        }
        next.push_str(&out[copied..]);
        out = next;
    }
    out
}

/// `key=value`, `key: value`, `"key": "value"` and `--key value` where the key
/// looks secret: the value goes.
fn redact_pairs(s: &str) -> String {
    let b = s.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.');
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let mut value_start = None;
        if (c == b'=' || c == b':') && b.get(i + 1) != Some(&b':') && (i == 0 || b[i - 1] != b':') {
            // The key before it, past a closing quote.
            let mut end = i;
            if end > 0 && matches!(b[end - 1], b'"' | b'\'') {
                end -= 1;
            }
            let mut start = end;
            while start > 0 && ident(b[start - 1]) {
                start -= 1;
            }
            if start < end && secret_key(&s[start..end]) {
                let mut v = i + 1;
                while v < b.len() && b[v] == b' ' {
                    v += 1;
                }
                if v < b.len() && matches!(b[v], b'"' | b'\'') {
                    v += 1;
                }
                value_start = Some(v);
            }
        } else if c == b'-'
            && b.get(i + 1) == Some(&b'-')
            && (i == 0 || b[i - 1].is_ascii_whitespace())
        {
            // `--tester-key value`
            let mut end = i + 2;
            while end < b.len() && ident(b[end]) {
                end += 1;
            }
            if end > i + 2 && b.get(end) == Some(&b' ') && secret_key(&s[i + 2..end]) {
                value_start = Some(end + 1);
            }
        }
        if let Some(v) = value_start.filter(|&v| v >= copied) {
            let end = value_end(b, v);
            if end > v && &s[v..end] != REDACTED {
                out.push_str(&s[copied..v]);
                out.push_str(REDACTED);
                copied = end;
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&s[copied..]);
    out
}

/// Tester keys, and runs of 32 or more letters, digits, `_`, `-`, `+`, `/`
/// or `=` with both letters and digits (API keys, hashes, base64).
fn redact_tokens(s: &str) -> String {
    let b = s.as_bytes();
    let tok = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'+' | b'/' | b'=');
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if !tok(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && tok(b[i]) {
            i += 1;
        }
        let run = &s[start..i];
        let tester_key = run.to_ascii_lowercase().contains("bmhub_tk_");
        let opaque = run.len() >= 32
            && run.bytes().any(|c| c.is_ascii_digit())
            && run.bytes().any(|c| c.is_ascii_alphabetic());
        if tester_key || opaque {
            out.push_str(&s[copied..start]);
            out.push_str(REDACTED);
            copied = i;
        }
    }
    out.push_str(&s[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none() -> Redactor {
        Redactor::new(vec![], vec![], vec![])
    }

    #[track_caller]
    fn field(input: &str, want: &str) {
        assert_eq!(none().field(input), want, "input: {input}");
    }

    #[track_caller]
    fn text(input: &str, want: &str) {
        assert_eq!(none().text(input), want, "input: {input}");
    }

    #[test]
    fn whole_windows_paths_go() {
        field(
            r"open C:\Users\Bob Smith\Desktop\a.txt failed",
            "open <path> failed",
        );
        field(r"open C:\Users\Bob Smith", "open <path>");
        field(r"C:\Users\Bob Smith: denied", "<path>: denied");
        field("C:/Users/ann/x", "<path>");
        field(r"c:\users\ann", "<path>");
        field(r"at D:\Games\BuildMed\Hub\buildmed-hub.exe.", "at <path>.");
        field(
            r"in C:\Program Files (x86)\BuildMed\Hub now",
            "in <path> now",
        );
        field(r"(C:\Users\ann\x)", "(<path>)");
    }

    #[test]
    fn escaped_and_unc_paths_go() {
        field(r#"path: "C:\\Users\\name\\AppData""#, r#"path: "<path>""#);
        field(r"\\host\share\x", "<path>");
        field(r"\\\\host\\share", "<path>");
        field(r"\\?\C:\Users\ann\x", "<path>");
        field(r"\\?\Volume{0b1c}\x", "<path>{0b1c}<path>");
        field("file:///C:/Users/ann/x", "<path>");
    }

    #[test]
    fn unix_and_mac_paths_go() {
        field("/Users/Ann Lee/Library/x failed", "<path> failed");
        field("/home/bob/.cargo/registry/src/x.rs:12", "<path>");
        field("~/.config/x", "<path>");
        field("Error:/root/x", "Error:<path>");
        field("read/write and 1/2", "read/write and 1/2");
    }

    #[test]
    fn urls_keep_host_and_path_only() {
        field(
            "https://dl.buildmed.org/v1/x",
            "https://dl.buildmed.org/v1/x",
        );
        field(
            "https://bob:pw@dl.buildmed.org/v1/x?key=abc#f",
            "https://<redacted>@dl.buildmed.org/v1/x?<redacted>",
        );
    }

    #[test]
    fn emails_go() {
        field("mail ann.lee+x@example.co.uk now", "mail <email> now");
        field("buildmed-hub@0.1.0", "buildmed-hub@0.1.0");
    }

    #[test]
    fn this_machines_names_go() {
        let r = Redactor::new(
            vec![r"E:\Profiles\ann".into()],
            vec!["ann".into(), "jo".into()],
            vec!["ANNS-LAPTOP".into()],
        );
        assert_eq!(r.field("ann on anns-laptop, joe"), "<user> on <host>, joe");
        assert_eq!(r.field("banner"), "banner");
        assert_eq!(r.field(r"E:\\Profiles\\ann\\x"), "<path>");
        assert_eq!(r.field("profile=E:/Profiles/ann"), "profile=<path>");
    }

    #[test]
    fn credentials_go() {
        let key = format!(
            "{}{}",
            "bmhub_", "tk_0123456789abcdefghijABCDEFGHIJ-_0123456789a"
        );
        text(
            "Authorization: Bearer abc.def",
            "Authorization: <redacted> <redacted>",
        );
        text("access_token=abc123&x=1", "access_token=<redacted>&x=1");
        text(
            r#"{"refresh_token": "abc"}"#,
            r#"{"refresh_token": "<redacted>"}"#,
        );
        text("password: hunter2", "password: <redacted>");
        text(
            "run --tester-key abc --verbose",
            "run --tester-key <redacted> --verbose",
        );
        text(&format!("bad key {key}"), "bad key <redacted>");
        text(
            "digest 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "digest <redacted>",
        );
        text(
            "hub_engine::tester_key::load failed",
            "hub_engine::tester_key::load failed",
        );
        text("3 of 4 files", "3 of 4 files");
    }

    #[test]
    fn basenames() {
        assert_eq!(
            basename(r"C:\Users\ann\buildmed-hub.exe"),
            "buildmed-hub.exe"
        );
        assert_eq!(basename("/lib/x.so"), "x.so");
        assert_eq!(basename("x"), "x");
    }
}
