//! Crash and error reports to Sentry (`docs/crash-reports.md`).
//!
//! Off unless the build sets `BUILDMED_HUB_SENTRY_DSN`: a build without it
//! starts no client and sends nothing. When on, it reports panics in the
//! Tauri process, `log` errors as events (warnings and errors also as Sentry
//! logs), and the hub's version and environment. Reports carry no IP address
//! or other default PII, no machine name, and every path is cut down so it
//! names no user folder (`scrub`).

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use sentry::protocol::{Event, Log};

/// The project's client key, set when the installer is built. It isn't a
/// secret (Sentry calls it a public key), but a build without it sends
/// nothing, so development builds and forks stay quiet.
const DSN: Option<&str> = option_env!("BUILDMED_HUB_SENTRY_DSN");

/// `production` for release builds and `development` for debug ones, unless
/// the build names another (for example `beta`).
const ENVIRONMENT: Option<&str> = option_env!("BUILDMED_HUB_SENTRY_ENVIRONMENT");

/// Keeps the client alive; dropping it flushes the queue.
pub struct Guard(#[allow(dead_code)] Option<sentry::ClientInitGuard>);

/// Starts the client if this build has a DSN. Call it once, after the
/// headless commands and the elevation check (which must open no network
/// connection), before Tauri starts.
pub fn init() -> Guard {
    let Some(dsn) = DSN.filter(|d| !d.trim().is_empty()) else {
        return Guard(None);
    };
    if let Err(e) = dsn.parse::<sentry::types::Dsn>() {
        eprintln!("BuildMed Hub: crash reports are off (malformed DSN: {e})");
        return Guard(None);
    }
    let client = match hub_engine::report_client() {
        Ok(client) => client,
        Err(e) => {
            eprintln!("BuildMed Hub: crash reports are off ({e})");
            return Guard(None);
        }
    };
    let environment = ENVIRONMENT.unwrap_or(if cfg!(debug_assertions) {
        "development"
    } else {
        "production"
    });
    let options = sentry::ClientOptions::new()
        .dsn(dsn)
        .maybe_release(sentry::release_name!())
        .environment(environment)
        // No IP address, user or request data.
        .send_default_pii(false)
        // Set so the contexts integration doesn't fill in the machine's
        // hostname; `scrub_event` removes it from events too.
        .server_name("buildmed-hub")
        .traces_sample_rate(if cfg!(debug_assertions) { 1.0 } else { 0.1 })
        .attach_stacktrace(true)
        .in_app_include(["buildmed_hub", "hub_engine"])
        // Through the engine's rustls client: one TLS stack, the platform's
        // certificate verifier, HTTPS only.
        .transport(EngineTransport(client))
        .before_send(scrub_event)
        .before_send_log(scrub_log)
        .shutdown_timeout(Duration::from_secs(2));
    let guard = sentry::init(options);

    // `log` records: errors become events, warnings breadcrumbs and Sentry
    // logs, info a breadcrumb only.
    let logger = sentry::integrations::log::SentryLogger::new().filter(|md| {
        use sentry::integrations::log::LogFilter;
        match md.level() {
            log::Level::Error => LogFilter::Event | LogFilter::Log,
            log::Level::Warn => LogFilter::Breadcrumb | LogFilter::Log,
            log::Level::Info => LogFilter::Breadcrumb,
            _ => LogFilter::Ignore,
        }
    });
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    Guard(Some(guard))
}

/// Sentry's reqwest transport on the engine's client.
struct EngineTransport(hub_engine::ReportClient);

impl sentry::TransportFactory for EngineTransport {
    fn create_transport_with_options(
        &self,
        options: sentry::TransportOptions,
    ) -> Arc<dyn sentry::Transport> {
        Arc::new(
            sentry::transports::ReqwestHttpTransportOptions::from(options)
                .with_client(self.0.clone())
                .build(),
        )
    }
}

/// Sends what is queued, waiting at most two seconds. Called before the hub
/// exits, since Tauri's exit doesn't drop [`Guard`].
pub fn flush() {
    if let Some(client) = sentry::Hub::current().client() {
        client.flush(Some(Duration::from_secs(2)));
    }
}

fn scrub_event(event: Event<'static>) -> Option<Event<'static>> {
    let mut event = scrub_serde(event)?;
    event.server_name = None;
    event.user = None;
    event.request = None;
    Some(event)
}

fn scrub_log(log: Log) -> Option<Log> {
    let mut log = scrub_serde(log)?;
    log.attributes.remove("server.address");
    log.attributes.remove("user.id");
    log.attributes.remove("user.name");
    log.attributes.remove("user.email");
    Some(log)
}

/// Runs [`scrub`] over every string in `value`. A value that can't make the
/// round trip is dropped rather than sent unscrubbed.
fn scrub_serde<T: serde::Serialize + serde::de::DeserializeOwned>(value: T) -> Option<T> {
    let mut json = serde_json::to_value(value).ok()?;
    let home = home_dir();
    scrub_json(&mut json, home.as_deref());
    serde_json::from_value(json).ok()
}

fn scrub_json(value: &mut serde_json::Value, home: Option<&str>) {
    match value {
        serde_json::Value::String(s) => {
            if let Cow::Owned(clean) = scrub(s, home) {
                *s = clean;
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| scrub_json(v, home)),
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| scrub_json(v, home)),
        _ => {}
    }
}

/// This user's home folder, as the OS reports it.
fn home_dir() -> Option<String> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(var)
        .ok()
        .filter(|h| h.trim_end_matches(['/', '\\']).len() > 1)
}

/// Replaces this user's home folder with `~`, then the user name in any
/// `…/home/<name>`, `/Users/<name>`, `\Users\<name>` or `/root` path (also
/// another user's, such as the build machine's in a frame's path) with
/// `<user>`.
fn scrub<'a>(text: &'a str, home: Option<&str>) -> Cow<'a, str> {
    let mut out = Cow::Borrowed(text);
    if let Some(home) = home.map(|h| h.trim_end_matches(['/', '\\'])) {
        for form in [home.to_owned(), home.replace('\\', "/")] {
            if let Some(clean) = replace_ci(&out, &form) {
                out = Cow::Owned(clean);
            }
        }
    }
    let mut result = String::with_capacity(out.len());
    let mut rest: &str = &out;
    let mut changed = false;
    'outer: while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let mut first: Option<(usize, usize)> = None;
        for marker in ["/home/", "/users/", "\\users\\", "/root/"] {
            if let Some(at) = lower.find(marker)
                && first.is_none_or(|(f, _)| at < f)
            {
                first = Some((at, marker.len()));
            }
        }
        let Some((at, len)) = first else {
            result.push_str(rest);
            break 'outer;
        };
        let marker = &rest[at..at + len];
        result.push_str(&rest[..at]);
        if marker.eq_ignore_ascii_case("/root/") {
            result.push_str("/<user>/");
            rest = &rest[at + len..];
            changed = true;
            continue;
        }
        result.push_str(marker);
        let after = &rest[at + len..];
        let end = after
            .find(['/', '\\', '"', '\'', ' ', ':', ')'])
            .unwrap_or(after.len());
        let name = &after[..end];
        if name.is_empty() || name == "<user>" || name.eq_ignore_ascii_case("public") {
            result.push_str(name);
        } else {
            result.push_str("<user>");
            changed = true;
        }
        rest = &after[end..];
    }
    if changed { Cow::Owned(result) } else { out }
}

/// `text` with every case-insensitive (ASCII) match of `needle` replaced by
/// `~`, or `None` if there was none.
fn replace_ci(text: &str, needle: &str) -> Option<String> {
    if needle.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    if !lower.contains(&lower_needle) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (at, _) in lower.match_indices(&lower_needle) {
        out.push_str(&text[last..at]);
        out.push('~');
        last = at + needle.len();
    }
    out.push_str(&text[last..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_folder_becomes_tilde() {
        assert_eq!(
            scrub(
                "failed at /srv/players/ann/data/x",
                Some("/srv/players/ann")
            ),
            "failed at ~/data/x"
        );
        assert_eq!(
            scrub(r"C:\USERS\Ann\AppData\Local\x", Some(r"C:\Users\Ann")),
            r"~\AppData\Local\x"
        );
        assert_eq!(scrub("C:/Users/Ann/x", Some(r"C:\Users\Ann")), "~/x");
    }

    #[test]
    fn user_folders_lose_their_names() {
        assert_eq!(
            scrub("/home/builder/.cargo/registry/src/x.rs", None),
            "/home/<user>/.cargo/registry/src/x.rs"
        );
        assert_eq!(
            scrub(r"open C:\Users\Bob Smith\Desktop", None),
            r"open C:\Users\<user> Smith\Desktop"
        );
        assert_eq!(scrub("/Users/ann/Library", None), "/Users/<user>/Library");
        assert_eq!(scrub("/root/.cargo/x", None), "/<user>/.cargo/x");
        assert_eq!(scrub(r"C:\Users\Public\x", None), r"C:\Users\Public\x");
        assert_eq!(scrub("no paths here", None), "no paths here");
        assert!(matches!(scrub("no paths here", None), Cow::Borrowed(_)));
    }

    #[test]
    fn events_lose_machine_and_user() {
        let mut event = Event {
            server_name: Some("ANNS-LAPTOP".into()),
            message: Some(r"can't open C:\Users\ann\x".into()),
            ..Default::default()
        };
        event.user = Some(sentry::User {
            username: Some("ann".into()),
            ..Default::default()
        });
        let event = scrub_event(event).expect("kept");
        assert_eq!(event.server_name, None);
        assert_eq!(event.user, None);
        assert_eq!(
            event.message.as_deref(),
            Some(r"can't open C:\Users\<user>\x")
        );
    }
}
