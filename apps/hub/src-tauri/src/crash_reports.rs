//! Crash and error reports to Sentry (`docs/crash-reports.md`).
//!
//! Off unless the build sets `BUILDMED_HUB_SENTRY_DSN` to an `https` DSN: a
//! build without one starts no client and sends nothing. When on, it reports
//! panics in the Tauri process and the hub's own `log` errors, with the hub's
//! version and environment. Everything sent goes through [`redact`] first.

mod redact;

use std::sync::{Arc, mpsc};
use std::time::Duration;

use sentry::integrations::log::LogFilter;
use sentry::types::{Dsn, Scheme};

/// The project's client key, set when the installer is built. It isn't a
/// secret (Sentry calls it a public key), but a build without it sends
/// nothing, so development builds and forks stay quiet.
const DSN: Option<&str> = option_env!("BUILDMED_HUB_SENTRY_DSN");

/// `production` for release builds and `development` for debug ones, unless
/// the build names another (for example `beta`).
const ENVIRONMENT: Option<&str> = option_env!("BUILDMED_HUB_SENTRY_ENVIRONMENT");

/// The longest the hub waits for reports to go, on exit or after a panic.
/// The wait runs on its own thread, so a full queue or a stalled connection
/// can't stretch it.
const FLUSH_DEADLINE: Duration = Duration::from_secs(2);

/// The only `log` targets reported: the hub's own crates. Everything else,
/// in particular the HTTP and TLS crates that carry the reports (`reqwest`,
/// `hyper`, `rustls`) and `sentry` itself, is ignored, so a failed report
/// can't cause another.
const LOG_TARGETS: &[&str] = &["buildmed_hub", "hub_engine"];

/// Keeps the client; dropping it flushes the queue within the deadline.
pub struct Guard(Option<Arc<sentry::Client>>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(client) = self.0.take() {
            flush_within(client, FLUSH_DEADLINE);
        }
    }
}

/// Starts the client if this build has a DSN. Call it once, after the
/// headless commands and the elevation check (which must open no network
/// connection), before Tauri starts.
pub fn init() -> Guard {
    let Some(dsn) = DSN.map(str::trim).filter(|d| !d.is_empty()) else {
        return Guard(None);
    };
    let dsn = match parse_dsn(dsn) {
        Ok(dsn) => dsn,
        Err(e) => {
            eprintln!("BuildMed Hub: crash reports are off ({e})");
            return Guard(None);
        }
    };
    let http = match hub_engine::report_client() {
        Ok(http) => http,
        Err(e) => {
            eprintln!("BuildMed Hub: crash reports are off ({e})");
            return Guard(None);
        }
    };
    let options = client_options(dsn, Arc::new(EngineTransport(http)));
    let client = Arc::new(sentry::Client::from(options));
    sentry::Hub::main().bind_client(Some(Arc::clone(&client)));

    if log::set_boxed_logger(Box::new(logger())).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    let next = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report_panic(info);
        next(info);
    }));
    Guard(Some(client))
}

/// Sends what is queued, waiting at most [`FLUSH_DEADLINE`]. Called before
/// the hub exits, since Tauri's exit doesn't drop [`Guard`].
pub fn flush() {
    if let Some(client) = sentry::Hub::main().client() {
        flush_within(client, FLUSH_DEADLINE);
    }
}

/// Only `https` DSNs: the report client refuses anything else.
fn parse_dsn(dsn: &str) -> Result<Dsn, String> {
    let dsn: Dsn = dsn.parse().map_err(|e| format!("malformed DSN: {e}"))?;
    if dsn.scheme() != Scheme::Https {
        return Err("the DSN isn't https".into());
    }
    Ok(dsn)
}

fn client_options(dsn: Dsn, transport: Arc<dyn sentry::TransportFactory>) -> sentry::ClientOptions {
    use sentry::integrations::{backtrace, contexts, debug_images};

    let environment = ENVIRONMENT.unwrap_or(if cfg!(debug_assertions) {
        "development"
    } else {
        "production"
    });
    let mut options = sentry::ClientOptions::new()
        .maybe_release(sentry::release_name!())
        .environment(environment)
        // No IP address, user or request data.
        .send_default_pii(false)
        // Set so the contexts integration doesn't fill in the machine's
        // hostname; `redact::event` drops it from events too.
        .server_name("buildmed-hub")
        .traces_sample_rate(if cfg!(debug_assertions) { 1.0 } else { 0.1 })
        .attach_stacktrace(true)
        .in_app_include(["buildmed_hub", "hub_engine"])
        // The defaults, minus the panic integration: `report_panic` replaces
        // it, because its flush can block past any deadline.
        .default_integrations(false)
        .add_integration(backtrace::AttachStacktraceIntegration)
        .add_integration(debug_images::DebugImagesIntegration::default())
        .add_integration(contexts::ContextIntegration::default())
        .add_integration(backtrace::ProcessStacktraceIntegration)
        .before_send(redact::event)
        .before_send_log(redact::log)
        .shutdown_timeout(FLUSH_DEADLINE);
    options.dsn = Some(dsn);
    options.transport = Some(transport);
    options
}

/// `log` records from the hub's own crates: errors become events and Sentry
/// logs, warnings breadcrumbs and Sentry logs, info breadcrumbs only.
fn log_filter(md: &log::Metadata<'_>) -> LogFilter {
    let ours = LOG_TARGETS.iter().any(|t| {
        md.target()
            .strip_prefix(t)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    });
    if !ours {
        return LogFilter::Ignore;
    }
    match md.level() {
        log::Level::Error => LogFilter::Event | LogFilter::Log,
        log::Level::Warn => LogFilter::Breadcrumb | LogFilter::Log,
        log::Level::Info => LogFilter::Breadcrumb,
        _ => LogFilter::Ignore,
    }
}

fn logger() -> impl log::Log {
    sentry::integrations::log::SentryLogger::new().filter(log_filter)
}

/// The panic hook: reports the panic, then waits for it to go, at most
/// [`FLUSH_DEADLINE`], before the previous hook runs (and, in release
/// builds, the process aborts).
fn report_panic(info: &std::panic::PanicHookInfo<'_>) {
    let event = sentry::integrations::panic::PanicIntegration::new().event_from_panic_info(info);
    sentry::Hub::with_active(|hub| {
        hub.capture_event(event);
        if let Some(client) = hub.client() {
            flush_within(client, FLUSH_DEADLINE);
        }
    });
}

/// Flushes on a helper thread and waits at most `deadline` for it. The
/// SDK's own flush queues its request with a blocking send before its
/// timeout starts, so it can't be trusted to return in time.
fn flush_within(client: Arc<sentry::Client>, deadline: Duration) -> bool {
    let (done, wait) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("crash-report-flush".into())
        .spawn(move || {
            let _ = done.send(client.flush(Some(deadline)));
        });
    spawned.is_ok() && wait.recv_timeout(deadline).unwrap_or(false)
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

#[cfg(test)]
mod tests {
    //! These run the real client options against a transport that keeps
    //! each envelope as the bytes that would go over the wire.

    use std::sync::Mutex;
    use std::time::Instant;

    use sentry::protocol::{
        Breadcrumb, DebugImage, DebugMeta, Event, Exception, Frame, Level, Mechanism, Stacktrace,
        SymbolicDebugImage,
    };

    use super::*;

    type OnSend = Box<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    struct Wire {
        sent: Mutex<Vec<String>>,
        on_send: Option<OnSend>,
        stall: Duration,
    }

    impl sentry::Transport for Wire {
        fn send_envelope(&self, envelope: sentry::Envelope) {
            let mut bytes = Vec::new();
            envelope.to_writer(&mut bytes).expect("envelope serialises");
            self.sent
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&bytes).into_owned());
            if let Some(on_send) = &self.on_send {
                on_send();
            }
        }

        fn flush(&self, _timeout: Duration) -> bool {
            // A stalled endpoint that ignores the timeout.
            std::thread::sleep(self.stall);
            true
        }
    }

    fn dsn() -> Dsn {
        "https://public@o1.ingest.example.com/1".parse().unwrap()
    }

    fn client(wire: Arc<Wire>) -> Arc<sentry::Client> {
        Arc::new(sentry::Client::from(client_options(dsn(), Arc::new(wire))))
    }

    fn sent(wire: &Wire) -> String {
        wire.sent.lock().unwrap().join("\n")
    }

    fn record(
        target: &str,
        level: log::Level,
        message: std::fmt::Arguments<'_>,
        kv: &[(&str, &str)],
    ) {
        let logger = logger();
        let kvs: Vec<(&str, &str)> = kv.to_vec();
        log::Log::log(
            &logger,
            &log::Record::builder()
                .target(target)
                .level(level)
                .args(message)
                .key_values(&kvs)
                .build(),
        );
    }

    /// A tester key, assembled so no file holds a whole one.
    fn tester_key() -> String {
        format!(
            "{}{}{}",
            "bmhub", "_tk_", "Zq3vX9kLm2Np8Rt5Wy7Bc4Df6Gh1Jk0Ls-_Qe2Ua9Io"
        )
    }

    #[test]
    fn dsns_must_be_https() {
        assert!(parse_dsn("https://k@o1.ingest.example.com/1").is_ok());
        assert!(parse_dsn("http://k@o1.ingest.example.com/1").is_err());
        assert!(parse_dsn("not a dsn").is_err());
    }

    #[test]
    fn only_the_hubs_own_log_targets_count() {
        fn md(target: &str) -> log::Metadata<'_> {
            log::Metadata::builder()
                .target(target)
                .level(log::Level::Error)
                .build()
        }
        for theirs in [
            "rustls::conn",
            "reqwest::connect",
            "hyper_util::client::legacy",
            "sentry",
            "sentry_core::client",
            "hub_engine_extra",
            "tao",
        ] {
            assert_eq!(log_filter(&md(theirs)), LogFilter::Ignore, "{theirs}");
        }
        for ours in [
            "hub_engine",
            "hub_engine::tester_key",
            "buildmed_hub::library",
        ] {
            assert_eq!(
                log_filter(&md(ours)),
                LogFilter::Event | LogFilter::Log,
                "{ours}"
            );
        }
    }

    #[test]
    fn outgoing_envelopes_carry_no_personal_data_or_credentials() {
        let wire = Arc::new(Wire::default());
        let client = client(Arc::clone(&wire));
        let hub = Arc::new(sentry::Hub::new(
            Some(Arc::clone(&client)),
            Default::default(),
        ));
        let key = tester_key();
        sentry::Hub::run(hub, || {
            sentry::add_breadcrumb(Breadcrumb {
                message: Some(r"opened C:\Users\Quvbert Zyxnor\Desktop".into()),
                data: [("user.email".to_owned(), "quvbert@example.com".into())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            });
            record(
                "hub_engine::sign_in",
                log::Level::Warn,
                format_args!("signing in with Bearer {key}"),
                &[("user.id", "u-12345"), ("user.username", "quvbertzyxnor")],
            );
            sentry::configure_scope(|scope| {
                scope.set_user(Some(sentry::User {
                    id: Some("u-12345".into()),
                    email: Some("quvbert@example.com".into()),
                    ..Default::default()
                }));
                scope.set_extra(
                    "args",
                    r"--tester-key secretvalue C:\Users\Quvbert Zyxnor".into(),
                );
                scope.set_tag("host", "QUVBERTS-PC");
            });
            let panic_text = format!(
                r#"called `Result::unwrap()` on an `Err` value: open "C:\\Users\\quvbert.zyxnor\\AppData\\Local\\org.buildmed.hub\\settings.json" with access_token=tok123456 and key {key} from \\QUVBERTS-PC\share\x"#
            );
            sentry::capture_event(Event {
                level: Level::Fatal,
                exception: vec![Exception {
                    ty: "panic".into(),
                    value: Some(panic_text),
                    mechanism: Some(Mechanism {
                        ty: "panic".into(),
                        handled: Some(false),
                        data: [("argv".to_owned(), "--password hunter2".into())]
                            .into_iter()
                            .collect(),
                        ..Default::default()
                    }),
                    stacktrace: Some(Stacktrace {
                        frames: vec![Frame {
                            function: Some("buildmed_hub::library::load".into()),
                            filename: Some(r"D:\Qjvgames\BuildMed\src\library.rs".into()),
                            abs_path: Some(r"D:\Qjvgames\BuildMed\src\library.rs".into()),
                            lineno: Some(42),
                            context_line: Some("let password = \"hunter2\";".into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                }]
                .into(),
                debug_meta: std::borrow::Cow::Owned(DebugMeta {
                    images: vec![DebugImage::Symbolic(SymbolicDebugImage {
                        name:
                            r"\\QUVBERTS-PC\Qjvgames\Quvbert Zyxnor\BuildMed Hub\buildmed-hub.exe"
                                .into(),
                        arch: None,
                        image_addr: 0.into(),
                        image_size: 0,
                        image_vmaddr: 0.into(),
                        id: Default::default(),
                        code_id: None,
                        debug_file: Some("/Users/quvbert zyxnor/hub.pdb".into()),
                    })],
                    ..Default::default()
                }),
                ..Default::default()
            });
            record(
                "hub_engine::download",
                log::Level::Error,
                format_args!(
                    "GET https://quvbert:zyxpass9@dl.buildmed.org/v1/x?sig=abc failed for quvbert@example.com"
                ),
                &[("user.email", "quvbert@example.com")],
            );
        });
        client.flush(Some(Duration::from_secs(1)));
        let out = sent(&wire);

        // Something was sent: the panic, the log error, the Sentry logs.
        assert!(out.contains("\"type\":\"panic\""), "{out}");
        assert!(out.contains("buildmed_hub::library::load"), "{out}");
        assert!(out.contains("\"filename\":\"library.rs\""), "{out}");
        assert!(out.contains("buildmed-hub.exe"), "{out}");
        assert!(out.contains("\"type\":\"log\""), "{out}");
        assert!(
            out.contains("https://<redacted>@dl.buildmed.org/v1/x?<redacted>"),
            "{out}"
        );

        // The envelope lists the libraries this test really loaded, so the
        // planted values are ones no library or symbol name contains (macOS
        // loads `libobjc`, which has "bob" in it). Any letter case counts.
        let lower = out.to_ascii_lowercase();
        for leak in [
            "Quvbert",
            "Zyxnor",
            "QUVBERTS-PC",
            "u-12345",
            "example.com",
            "AppData",
            "org.buildmed.hub",
            "Qjvgames",
            "hunter2",
            "tok123456",
            "secretvalue",
            "mhub_tk_",
            "Zq3vX9kLm2",
            "user.username",
            "user.email",
            "user.id",
            "server_name",
            "abs_path",
            "zyxpass9",
        ] {
            assert!(
                !lower.contains(&leak.to_ascii_lowercase()),
                "{leak:?} leaked:\n{out}"
            );
        }
        for var in ["HOME", "USERPROFILE", "USER", "USERNAME"] {
            if let Ok(value) = std::env::var(var)
                && value.len() >= 3
            {
                assert!(!out.contains(&value), "${var} leaked:\n{out}");
            }
        }
    }

    #[test]
    fn a_failed_report_causes_no_more_reports() {
        // The transport's failure logs through the HTTP and TLS crates, as a
        // certificate error does, while the hub's logger is in place.
        let wire = Arc::new(Wire {
            on_send: Some(Box::new(|| {
                for target in [
                    "rustls::conn",
                    "reqwest::connect",
                    "hyper_util::client",
                    "sentry",
                ] {
                    record(
                        target,
                        log::Level::Error,
                        format_args!("invalid peer certificate: UnknownIssuer"),
                        &[],
                    );
                }
            })),
            ..Default::default()
        });
        let client = client(Arc::clone(&wire));
        let hub = Arc::new(sentry::Hub::new(
            Some(Arc::clone(&client)),
            Default::default(),
        ));
        sentry::Hub::run(hub, || {
            record(
                "hub_engine::download",
                log::Level::Error,
                format_args!("download failed"),
                &[],
            );
        });
        client.flush(Some(Duration::from_secs(1)));
        std::thread::sleep(Duration::from_millis(100));
        client.flush(Some(Duration::from_secs(1)));
        let sent = wire.sent.lock().unwrap();
        // One event and one batch of Sentry logs, and nothing about TLS.
        assert_eq!(sent.len(), 2, "{sent:#?}");
        assert!(
            !sent.iter().any(|e| e.contains("UnknownIssuer")),
            "{sent:#?}"
        );
    }

    #[test]
    fn flushing_keeps_its_deadline_when_the_endpoint_stalls() {
        let wire = Arc::new(Wire {
            stall: Duration::from_secs(10),
            ..Default::default()
        });
        let client = client(wire);
        let start = Instant::now();
        assert!(!flush_within(client, Duration::from_millis(200)));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }
}
