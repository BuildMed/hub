//! Crash and error reports to Sentry (`docs/crash-reports.md`).
//!
//! Off unless the build sets `BUILDMED_HUB_SENTRY_DSN` to an `https` DSN: a
//! build without one starts nothing and sends nothing. Even then nothing is
//! sent, or kept to send later, unless the player said yes to development
//! reports ([`allow`]). When on, it reports
//! panics in the Tauri process, where the UI panicked ([`ui_panicked`]) and
//! the hub's own `log` warnings and errors.
//!
//! **No text made at run time is sent.** Each report is built here, field by
//! field, from compile-time facts (source file and line, function names, the
//! version) and a few numbers. A panic's message is never sent; a log
//! message only when it has no run-time arguments. The SDK's hub,
//! scopes, client and integrations aren't used, only its protocol types and
//! HTTP transport: nothing set on a scope can reach a report, and the panic
//! hook waits on none of the hub's locks.

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::PanicHookInfo;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, SystemTime};

use backtrace::{Backtrace, BacktraceFrame};
use sentry::integrations::{backtrace as frames, contexts, debug_images};
use sentry::protocol::{
    Breadcrumb, Context, DebugImage, DebugMeta, DeviceContext, EnvelopeItem, Event, Exception,
    Frame, Level, Log, LogAttribute, LogLevel, Map, Mechanism, OsContext, Stacktrace, TraceContext,
    TraceId,
};
use sentry::types::{Dsn, Scheme};
use sentry::{Envelope, Transport};

use hub_engine::reports::Uuid;

use crate::panic_place;

/// The project's client key, set when the installer is built. It isn't a
/// secret (Sentry calls it a public key), but a build without it sends
/// nothing, so development builds and forks stay quiet.
const DSN: Option<&str> = option_env!("BUILDMED_HUB_SENTRY_DSN");

/// `production` for release builds and `development` for debug ones, unless
/// the build names another (for example `beta`).
const ENVIRONMENT: &str = match option_env!("BUILDMED_HUB_SENTRY_ENVIRONMENT") {
    Some(name) => name,
    None if cfg!(debug_assertions) => "development",
    None => "production",
};

const RELEASE: &str = concat!(env!("CARGO_PKG_NAME"), "@", env!("CARGO_PKG_VERSION"));

/// The longest the hub waits for a report, on exit or after a panic. The
/// work runs on a helper thread, so nothing it waits for can stretch this.
const DEADLINE: Duration = Duration::from_secs(2);

/// The hub's own crates: the only `log` targets reported, and the frames
/// marked as the app's. The HTTP and TLS crates that carry the reports
/// aren't here, so a failed report can't cause another.
const CRATES: &[&str] = &["buildmed_hub", "hub_engine"];

/// Where those crates' sources live in the repo.
const SOURCES: &[&str] = &["apps/hub/src-tauri/src/", "crates/hub-engine/src/"];

const WITHHELD: &str = "(message withheld: it has run-time text)";

const MAX_BREADCRUMBS: usize = 50;

const MAX_FRAMES: usize = 256;

/// The most UI panics reported in one run of the hub, each from a new place.
/// Reloading the page doesn't start the count again.
const MAX_UI_PANICS: usize = 5;

static REPORTER: OnceLock<&'static Reporter> = OnceLock::new();

thread_local! {
    /// Set on helper threads: a panic there isn't reported.
    static HELPER: Cell<bool> = const { Cell::new(false) };
}

/// Flushes the queue, within the deadline, when dropped.
pub struct Guard(());

impl Drop for Guard {
    fn drop(&mut self) {
        flush();
    }
}

/// Starts reporting if this build has a DSN. Call it once, after the
/// headless commands and the elevation check (which must open no network
/// connection), before Tauri starts.
pub fn init() -> Guard {
    if let Some(transport) = transport_for(DSN) {
        let reporter = Reporter::leak(transport);
        let _ = REPORTER.set(reporter);
        if log::set_logger(reporter).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
        reporter.install_hook(DEADLINE);
    }
    Guard(())
}

/// The ticket of the player's yes, which each yes has its own of. Reports are
/// made and sent from now on only while there is one.
pub fn allow(ticket: Option<Uuid>) {
    if let Some(reporter) = REPORTER.get() {
        reporter.allow(ticket);
    }
}

fn is_yes(consent: u64) -> bool {
    consent % 2 == 1
}

/// `None`, so nothing is ever sent, without a usable DSN.
fn transport_for(dsn: Option<&str>) -> Option<Arc<dyn Transport>> {
    let dsn = dsn.map(str::trim).filter(|d| !d.is_empty())?;
    transport(dsn)
        .inspect_err(|e| eprintln!("BuildMed Hub: crash reports are off ({e})"))
        .ok()
}

/// The UI's panic hook calls this with where it panicked: a file number and
/// a line (`panic_place`), or nothing for a place outside the UI's sources.
/// The webview isn't trusted: no text crosses, and numbers that aren't a
/// line of this build's UI are ignored.
#[tauri::command(async)]
pub fn ui_panicked(place: Option<(u8, u16)>) {
    if let Some(reporter) = REPORTER.get() {
        reporter.ui_panicked(place);
    }
}

/// Sends what is queued, waiting at most [`DEADLINE`]. Called before the hub
/// exits, since Tauri's exit doesn't drop [`Guard`].
pub fn flush() {
    if let Some(reporter) = REPORTER.get() {
        reporter.flush(DEADLINE);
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

/// Sentry's HTTP transport on the engine's client: one TLS stack, the
/// platform's certificate verifier, HTTPS only.
fn transport(dsn: &str) -> Result<Arc<dyn Transport>, String> {
    let mut options = sentry::ClientOptions::new();
    options.dsn = Some(parse_dsn(dsn)?);
    let options =
        sentry::TransportOptions::try_from_client_options(&options).ok_or("the DSN is missing")?;
    Ok(Arc::new(
        sentry::transports::ReqwestHttpTransportOptions::from(options)
            .with_client(hub_engine::report_client()?)
            .build(),
    ))
}

struct Reporter {
    transport: Arc<dyn Transport>,
    /// Counts the answers, and a yes is odd. So what was noted under one yes is
    /// never sent under another. It starts with a no.
    consent: AtomicU64,
    /// Digits and dots only.
    os_version: Option<String>,
    /// Links this run's reports to each other; random, never stored.
    trace: TraceId,
    breadcrumbs: Mutex<VecDeque<Breadcrumb>>,
    /// The yes of now. Locked for the whole of a change.
    ticket: Mutex<Option<Uuid>>,
    /// The places of the UI panics reported so far.
    ui_panics: Mutex<Vec<String>>,
}

/// What the panic hook reads on the panicking thread. Nothing here holds
/// run-time text.
struct PanicFacts {
    /// The file, reduced by [`source_file`], and the line.
    at: Option<(String, u32)>,
    thread: &'static str,
    /// Addresses only; the helper thread looks up the names.
    backtrace: Backtrace,
}

impl PanicFacts {
    fn read(info: &PanicHookInfo<'_>) -> Self {
        let at = info
            .location()
            .and_then(|l| Some((source_file(l.file())?, l.line())));
        Self {
            at,
            thread: match std::thread::current().name() {
                Some("main") => "main",
                Some("tokio-rt-worker") => "tokio-rt-worker",
                _ => "other",
            },
            backtrace: walk_stack(),
        }
    }
}

impl Reporter {
    /// Leaked on purpose: the hook and the logger live as long as the
    /// process, and dropping the SDK's transport can block.
    fn leak(transport: Arc<dyn Transport>) -> &'static Self {
        let os_version = match contexts::utils::os_context() {
            Some(Context::Os(os)) => os.version.as_deref().and_then(numeric_version),
            _ => None,
        };
        Box::leak(Box::new(Self {
            transport,
            consent: AtomicU64::new(0),
            os_version,
            trace: TraceId::default(),
            breadcrumbs: Mutex::default(),
            ticket: Mutex::default(),
            ui_panics: Mutex::default(),
        }))
    }

    /// Reports each panic, then runs the hook that was there before. The
    /// panicking thread waits at most `deadline`, whatever locks it holds.
    fn install_hook(&'static self, deadline: Duration) {
        let next = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !HELPER.try_with(Cell::get).unwrap_or(true)
                && let Some(consent) = self.consent()
            {
                let facts = PanicFacts::read(info);
                within(deadline, move || {
                    self.send(consent, self.panic_event(facts).into());
                    self.transport.flush(deadline)
                });
            }
            next(info);
        }));
    }

    /// The player's yes of now. Without one nothing is even noted.
    fn consent(&self) -> Option<u64> {
        Some(self.consent.load(Ordering::SeqCst)).filter(|n| is_yes(*n))
    }

    /// Every report goes out here, and only under the yes it was made under.
    fn send(&self, consent: u64, report: Envelope) {
        if self.consent() == Some(consent) {
            self.transport.send_envelope(report);
        }
    }

    /// What was noted for the next report goes with the answer it was noted
    /// under.
    fn allow(&self, ticket: Option<Uuid>) {
        let mut now = self.ticket.lock().unwrap_or_else(|e| e.into_inner());
        if *now == ticket {
            return;
        }
        let mut breadcrumbs = self.breadcrumbs.lock().unwrap_or_else(|e| e.into_inner());
        // The next even number, for a no, or the odd one after it.
        let next = (self.consent.load(Ordering::SeqCst) | 1) + 1;
        let next = next + u64::from(ticket.is_some());
        self.consent.store(next, Ordering::SeqCst);
        breadcrumbs.clear();
        *now = ticket;
    }

    fn flush(&'static self, deadline: Duration) -> bool {
        within(deadline, move || self.transport.flush(deadline))
    }

    fn panic_event(&self, mut facts: PanicFacts) -> Event<'static> {
        facts.backtrace.resolve();
        let at = facts.at.map_or_else(
            || "unknown".to_owned(),
            |(file, line)| format!("{file}:{line}"),
        );
        Event {
            level: Level::Fatal,
            fingerprint: vec!["panic".into(), at.clone().into()].into(),
            exception: vec![Exception {
                ty: "panic".into(),
                // Never the payload: even a `&'static str` one can be made
                // at run time (`panic_any` with a value from a `OnceLock`).
                value: Some(at),
                mechanism: Some(Mechanism {
                    ty: "panic".into(),
                    handled: Some(false),
                    ..Default::default()
                }),
                stacktrace: stacktrace(&facts.backtrace),
                ..Default::default()
            }]
            .into(),
            tags: [("thread".to_owned(), facts.thread.to_owned())].into(),
            debug_meta: std::borrow::Cow::Owned(DebugMeta {
                images: own_image().into_iter().collect(),
                ..Default::default()
            }),
            ..self.event()
        }
    }

    /// Reports a UI panic, unless its place isn't one of ours, was reported
    /// before, or [`MAX_UI_PANICS`] is reached.
    fn ui_panicked(&self, place: Option<(u8, u16)>) {
        let Some(consent) = self.consent() else {
            return;
        };
        let at = match place {
            Some(place) => match panic_place::name(place) {
                Some(at) => at,
                None => return,
            },
            None => "outside the UI's sources".to_owned(),
        };
        {
            let Ok(mut reported) = self.ui_panics.lock() else {
                return;
            };
            if reported.len() >= MAX_UI_PANICS || reported.contains(&at) {
                return;
            }
            reported.push(at.clone());
        }
        self.send(
            consent,
            Event {
                level: Level::Fatal,
                fingerprint: vec!["ui-panic".into(), at.clone().into()].into(),
                exception: vec![Exception {
                    ty: "UI panic".into(),
                    value: Some(at),
                    mechanism: Some(Mechanism {
                        ty: "panic".into(),
                        handled: Some(false),
                        ..Default::default()
                    }),
                    ..Default::default()
                }]
                .into(),
                tags: [("thread".to_owned(), "ui".to_owned())].into(),
                ..self.event()
            }
            .into(),
        );
    }

    /// What every event carries.
    fn event(&self) -> Event<'static> {
        let contexts: Map<String, Context> = [
            (
                "os".to_owned(),
                Context::from(OsContext {
                    name: Some(std::env::consts::OS.into()),
                    version: self.os_version.clone(),
                    ..Default::default()
                }),
            ),
            (
                "device".to_owned(),
                DeviceContext {
                    arch: Some(std::env::consts::ARCH.into()),
                    ..Default::default()
                }
                .into(),
            ),
            (
                "trace".to_owned(),
                TraceContext {
                    trace_id: self.trace,
                    ..Default::default()
                }
                .into(),
            ),
        ]
        .into();
        Event {
            platform: "native".into(),
            release: Some(RELEASE.into()),
            environment: Some(ENVIRONMENT.into()),
            contexts,
            // Never waits: a panic can interrupt a thread that holds this.
            breadcrumbs: self
                .breadcrumbs
                .try_lock()
                .map(|b| b.iter().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
                .into(),
            ..Default::default()
        }
    }
}

/// `log` records from the hub's own crates: errors become events and Sentry
/// logs, warnings breadcrumbs and Sentry logs, info breadcrumbs only. A
/// record's text is sent only when it has no run-time arguments; its
/// key-value pairs are never read.
impl log::Log for Reporter {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info && our_crate(metadata.target()).is_some()
    }

    fn log(&self, record: &log::Record<'_>) {
        let Some(krate) = our_crate(record.target()).filter(|_| self.enabled(record.metadata()))
        else {
            return;
        };
        let Some(consent) = self.consent() else {
            return;
        };
        // A target can be made at run time; the module path can't.
        let module = record
            .module_path_static()
            .filter(|m| our_crate(m).is_some())
            .unwrap_or(krate);
        let at = record
            .file_static()
            .and_then(source_file)
            .zip(record.line());
        let body = record.args().as_str().unwrap_or(WITHHELD);
        let (level, log_level) = match record.level() {
            log::Level::Error => (Level::Error, LogLevel::Error),
            log::Level::Warn => (Level::Warning, LogLevel::Warn),
            _ => (Level::Info, LogLevel::Info),
        };

        if record.level() == log::Level::Error {
            let place = at.as_ref().map_or_else(
                || module.to_owned(),
                |(file, line)| format!("{file}:{line}"),
            );
            self.send(
                consent,
                Event {
                    level,
                    logger: Some(module.into()),
                    message: Some(format!("{place}: {body}")),
                    fingerprint: vec!["log".into(), place.into()].into(),
                    ..self.event()
                }
                .into(),
            );
        } else if let Ok(mut breadcrumbs) = self.breadcrumbs.try_lock()
            && self.consent() == Some(consent)
        {
            if breadcrumbs.len() == MAX_BREADCRUMBS {
                breadcrumbs.pop_front();
            }
            breadcrumbs.push_back(Breadcrumb {
                ty: "log".into(),
                level,
                category: Some(module.into()),
                message: Some(body.into()),
                ..Default::default()
            });
        }

        if record.level() <= log::Level::Warn {
            let mut attributes: Map<String, LogAttribute> = [
                ("sentry.release", RELEASE),
                ("sentry.environment", ENVIRONMENT),
                ("os.name", std::env::consts::OS),
                ("logger.target", module),
            ]
            .map(|(k, v)| (k.to_owned(), v.into()))
            .into();
            if let Some(version) = &self.os_version {
                attributes.insert("os.version".into(), version.clone().into());
            }
            if let Some((file, line)) = at {
                attributes.insert("logger.file".into(), file.into());
                attributes.insert("logger.line".into(), line.into());
            }
            let mut envelope = Envelope::new();
            envelope.add_item(EnvelopeItem::from(vec![Log {
                level: log_level,
                body: body.into(),
                trace_id: Some(self.trace),
                timestamp: SystemTime::now(),
                severity_number: None,
                attributes,
            }]));
            self.send(consent, envelope);
        }
    }

    fn flush(&self) {}
}

/// Runs `work` on a helper thread and waits at most `deadline` for it. The
/// SDK's own flush queues its request with a blocking send before its
/// timeout starts, so it can't be trusted to return in time.
fn within(deadline: Duration, work: impl FnOnce() -> bool + Send + 'static) -> bool {
    let (done, wait) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("crash-reports".into())
        .spawn(move || {
            HELPER.set(true);
            let _ = done.send(work());
        });
    spawned.is_ok() && wait.recv_timeout(deadline).unwrap_or(false)
}

/// Which of [`CRATES`] a module path or `log` target belongs to.
fn our_crate(path: &str) -> Option<&'static str> {
    CRATES.iter().copied().find(|name| {
        path.strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    })
}

/// A function name without the crate hashes that Rust's v0 symbol names carry:
/// `buildmed_hub[1f2e3d]::run` becomes `buildmed_hub::run`. A type such as
/// `[u8]` stays, since no name comes right before its bracket.
fn without_crate_hashes(function: &str) -> String {
    let mut name = String::with_capacity(function.len());
    let mut rest = function;
    while let Some(open) = rest.find('[') {
        let (before, from_open) = rest.split_at(open);
        name.push_str(before);
        let hash = from_open[1..].split_once(']').filter(|(hash, _)| {
            before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                && (1..=16).contains(&hash.len())
                && hash.chars().all(|c| c.is_ascii_hexdigit())
        });
        rest = hash.map_or_else(
            || {
                name.push('[');
                &from_open[1..]
            },
            |(_, after)| after,
        );
    }
    name + rest
}

/// A compiler-recorded source path as it may be sent: from the repo's root
/// for our crates, otherwise the bare file name, since the folders name the
/// build machine's.
fn source_file(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let ours = SOURCES.iter().find_map(|root| {
        let at = path.rfind(root)?;
        (at == 0 || path[..at].ends_with('/')).then(|| &path[at..])
    });
    let file = ours.or_else(|| path.rsplit('/').next())?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "/_-.+".contains(c);
    (!file.is_empty() && file.chars().all(plain)).then(|| file.to_owned())
}

/// The leading digits and dots: a custom kernel's version can name anyone.
fn numeric_version(version: &str) -> Option<String> {
    let end = version
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(version.len());
    let version = version[..end].trim_matches('.');
    (!version.is_empty()).then(|| version.to_owned())
}

// `walk_stack` was reviewed for these targets only. On 32-bit Windows the
// backtrace crate walks with DbgHelp, which needs the lock `walk_stack` skips.
#[cfg(not(all(
    any(windows, target_os = "linux", target_os = "macos"),
    any(target_arch = "x86_64", target_arch = "aarch64"),
)))]
compile_error!("crash_reports::walk_stack hasn't been reviewed for this target");

/// This thread's frame addresses, without the backtrace crate's global lock:
/// another thread can hold that, and this runs before the deadline starts.
fn walk_stack() -> Backtrace {
    let mut frames: Vec<BacktraceFrame> = Vec::new();
    // SAFETY: the crate's lock guards state that symbol lookup and 32-bit
    // Windows walks share. On the targets we ship, a walk is only
    // `_Unwind_Backtrace` or `RtlVirtualUnwind` over this thread's own stack.
    // The closure doesn't panic.
    unsafe {
        backtrace::trace_unsynchronized(|frame| {
            frames.push(frame.clone().into());
            frames.len() < MAX_FRAMES
        });
    }
    frames.into()
}

/// What the SDK calls a frame it found no symbol for.
const UNNAMED: &str = "<unknown>";

/// The frames up to the panic, each rebuilt from its address, function name
/// and reduced source file.
fn stacktrace(backtrace: &Backtrace) -> Option<Stacktrace> {
    let mut trace: Vec<Frame> = frames::backtrace_to_stacktrace(backtrace)?
        .frames
        .into_iter()
        .map(|frame| {
            // A symbol never needs a slash; one that has it may hold a path.
            let function = frame
                .function
                .map(|f| without_crate_hashes(&f))
                .filter(|f| f != UNNAMED && f.len() <= 512 && !f.contains(['/', '\\']));
            // Unset without a name, as in a release build: Sentry decides
            // once it has named the frame, and would keep a `false`.
            let in_app = function
                .as_deref()
                .map(|f| our_crate(f.trim_start_matches(['<', '&'])).is_some());
            Frame {
                filename: frame.abs_path.as_deref().and_then(source_file),
                function,
                lineno: frame.lineno,
                instruction_addr: frame.instruction_addr,
                in_app,
                ..Default::default()
            }
        })
        .collect();
    // Oldest first: drop the panic machinery and this module's hook.
    if let Some(panic) = trace.iter().position(|f| {
        f.function.as_deref().is_some_and(|f| {
            f.contains("rust_begin_unwind") || f.contains("panicking::begin_panic")
        })
    }) {
        trace.truncate(panic);
    }
    Some(Stacktrace {
        frames: trace,
        ..Default::default()
    })
}

/// The hub's own executable, which is what the release's debug symbols are
/// for, under a fixed name: a player can rename or move the file. Other
/// loaded modules aren't sent, since they show what is installed.
fn own_image() -> Option<DebugImage> {
    let here = own_image as *const () as u64;
    debug_images::debug_images()
        .into_iter()
        .find_map(|image| match image {
            DebugImage::Symbolic(mut image)
                if (image.image_addr.0..image.image_addr.0.saturating_add(image.image_size))
                    .contains(&here) =>
            {
                image.name = "buildmed-hub".into();
                image.debug_file = None;
                Some(DebugImage::Symbolic(image))
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    //! These check whole envelopes, as the bytes that would go over the
    //! wire. A panic hook is process-wide, so its tests run this test binary
    //! again as a child ([`child`]), which prints its envelopes.

    use std::hint::black_box;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    use super::*;

    const CASE: &str = "BUILDMED_HUB_CRASH_REPORT_CASE";
    const WIRE: &str = "WIRE ";
    const CANARY: &str = "Qzvcanary7";

    /// Run-time texts, and the parts of them that must never be sent: every
    /// form that got through the redaction this design replaced.
    const TEXTS: &[(&str, &[&str])] = &[
        (r"open D:\Games\Clinic West", &["Clinic", "West"]),
        (
            "open /Users/O'Connor/PrivateCase/app",
            &["Connor", "PrivateCase"],
        ),
        (
            "open /Applications/BuildMed PatientAlpha",
            &["PatientAlpha"],
        ),
        (r#"run --password "Zebra77""#, &["Zebra77"]),
        ("Bearer  Mango42", &["Mango42"]),
        ("Authorization: Basic YTpi", &["YTpi"]),
        (r#"password="crow river""#, &["crow", "river"]),
        (r"C:\Users\Quvbert Zyxnor\Desktop", &["Quvbert", "Zyxnor"]),
        (r"C:\\Users\\quvbert.zyxnor\\AppData", &["AppData"]),
        (r"\\QUVBERTS-PC\share\x", &["QUVBERTS-PC"]),
        (
            "https://quvbert:zyxpass9@example.com/x?sig=qjvsig",
            &["zyxpass9", "example.com", "qjvsig"],
        ),
        ("key Zq3vX9kLm2Np8Rt5Wy7Bc4Df6Gh1Jk0Ls", &["Zq3vX9kLm2"]),
        ("plain Qzvcanary7 words", &[CANARY]),
    ];

    #[derive(Default)]
    struct Wire {
        sent: Mutex<Vec<String>>,
        /// Print each envelope, for the parent process.
        print: bool,
        stall: Option<Duration>,
        on_send: OnceLock<Box<dyn Fn() + Send + Sync>>,
    }

    impl Transport for Wire {
        fn send_envelope(&self, envelope: Envelope) {
            if let Some(stall) = self.stall {
                std::thread::sleep(stall);
            }
            let mut bytes = Vec::new();
            envelope.to_writer(&mut bytes).expect("envelope serialises");
            let text = String::from_utf8(bytes).expect("UTF-8");
            if self.print {
                let lines: String = text.lines().map(|l| format!("\n{WIRE}{l}")).collect();
                println!("{lines}");
            }
            self.sent.lock().unwrap().push(text);
            if let Some(on_send) = self.on_send.get() {
                on_send();
            }
        }

        fn flush(&self, _timeout: Duration) -> bool {
            // A stalled endpoint that ignores the timeout.
            if let Some(stall) = self.stall {
                std::thread::sleep(stall);
            }
            true
        }
    }

    fn reporter(wire: Wire) -> (&'static Reporter, Arc<Wire>) {
        log::set_max_level(log::LevelFilter::Info);
        let wire = Arc::new(wire);
        // Most tests are about what a report holds, so the player said yes.
        let reporter = Reporter::leak(wire.clone());
        // Nobody has in a hub that has just started.
        assert_eq!(reporter.consent(), None);
        reporter.allow(Uuid::random());
        (reporter, wire)
    }

    #[track_caller]
    fn assert_clean(sent: &str) {
        let lower = sent.to_ascii_lowercase();
        let parts = TEXTS.iter().flat_map(|(_, parts)| *parts);
        for part in parts.chain(&["user.", "server_name", "abs_path", "extra"]) {
            assert!(
                !lower.contains(&part.to_ascii_lowercase()),
                "{part:?} leaked:\n{sent}"
            );
        }
    }

    /// Runs `case` in a child process and returns what it sent. Fails if the
    /// child is still running after 30 seconds.
    fn run_child(case: &str, envs: &[(&str, &str)]) -> (String, bool) {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_reports::tests::child",
                "--ignored",
                "--nocapture",
            ])
            .env(CASE, case)
            .envs(envs.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        });
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the {case:?} child hung");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let sent = reader
            .join()
            .unwrap()
            .lines()
            .filter_map(|l| l.trim_end().strip_prefix(WIRE).map(|l| format!("{l}\n")))
            .collect();
        (sent, status.success())
    }

    fn note(reporter: &'static Reporter, level: log::Level, text: std::fmt::Arguments<'_>) {
        let record = log::Record::builder()
            .args(text)
            .level(level)
            .target("buildmed_hub")
            .build();
        log::Log::log(reporter, &record);
    }

    #[test]
    fn nothing_is_noted_or_sent_without_the_players_yes() {
        let (reporter, wire) = reporter(Wire::default());
        let fail = |info: std::fmt::Arguments<'_>, error: std::fmt::Arguments<'_>| {
            note(reporter, log::Level::Info, info);
            note(reporter, log::Level::Warn, info);
            note(reporter, log::Level::Error, error);
            reporter.ui_panicked(None);
        };
        reporter.allow(None);
        fail(format_args!("before info"), format_args!("before error"));
        assert!(wire.sent.lock().unwrap().is_empty());

        // A note of before isn't in it, and the UI's panic counts as new.
        reporter.allow(Uuid::random());
        fail(format_args!("after info"), format_args!("after error"));
        let sent = wire.sent.lock().unwrap().join("\n");
        assert!(sent.contains("after info") && sent.contains("after error"));
        assert!(sent.contains("UI panic") && !sent.contains("before"));

        // Neither is one from under an earlier yes.
        reporter.allow(None);
        reporter.allow(Uuid::random());
        wire.sent.lock().unwrap().clear();
        note(reporter, log::Level::Error, format_args!("later"));
        let sent = wire.sent.lock().unwrap().join("\n");
        assert!(sent.contains("later") && !sent.contains("after"));

        // Also if the no between two was never seen: each yes has a ticket.
        note(reporter, log::Level::Info, format_args!("later info"));
        reporter.allow(Uuid::random());
        wire.sent.lock().unwrap().clear();
        note(reporter, log::Level::Error, format_args!("last"));
        let sent = wire.sent.lock().unwrap().join("\n");
        assert!(sent.contains("last") && !sent.contains("later"));
    }

    /// Looking up names takes a while, and the answer can change meanwhile.
    #[test]
    fn a_report_goes_out_under_its_own_yes_only() {
        let (reporter, wire) = reporter(Wire::default());
        let send = |consent| reporter.send(consent, reporter.event().into());
        let ticket = Uuid::random();
        reporter.allow(ticket.clone());
        let first = reporter.consent().unwrap();
        // The same again is no change.
        reporter.allow(ticket);
        send(first);
        assert_eq!(wire.sent.lock().unwrap().len(), 1);
        reporter.allow(None);
        assert_eq!(reporter.consent(), None);
        send(first);
        reporter.allow(Uuid::random());
        send(first);
        assert_eq!(wire.sent.lock().unwrap().len(), 1);
        send(reporter.consent().unwrap());
        assert_eq!(wire.sent.lock().unwrap().len(), 2);
    }

    #[test]
    #[ignore = "run by the other tests as a child process"]
    fn child() {
        let Ok(case) = std::env::var(CASE) else {
            return;
        };
        if case == "no_dsn" {
            // What `main` does, in a process where nothing else has run.
            assert!(DSN.is_none(), "run the tests without a DSN");
            let _reports = init();
            ui_panicked(Some((6, 30)));
            assert!(REPORTER.get().is_none());
            assert_eq!(log::max_level(), log::LevelFilter::Off);
            return;
        }
        let (reporter, _) = reporter(Wire {
            print: true,
            stall: (case == "stall").then_some(Duration::from_secs(120)),
            ..Default::default()
        });
        if matches!(case.as_str(), "stall" | "under_lock" | "backtrace_lock") {
            // As in release builds, where the panic then aborts.
            std::panic::set_hook(Box::new(|_| std::process::abort()));
        }
        // Looking up a debug build's symbols takes a second or more, so only
        // the cases about the deadline use the real one.
        reporter.install_hook(match case.as_str() {
            "stall" | "backtrace_lock" => DEADLINE,
            _ => Duration::from_secs(20),
        });
        match case.as_str() {
            "texts" => {
                for (text, _) in TEXTS {
                    let text = black_box(*text).to_owned();
                    let _ = std::thread::Builder::new()
                        .name(text.clone())
                        .spawn(move || panic!("{text}"))
                        .unwrap()
                        .join();
                }
                let error = black_box(Err::<(), _>(CANARY.to_owned()));
                let _ = std::thread::spawn(move || error.unwrap()).join();
                // A `&'static str` payload made at run time.
                static CONFIG: OnceLock<String> = OnceLock::new();
                let value = CONFIG
                    .get_or_init(|| std::env::var("PROBE").unwrap())
                    .as_str();
                let _ = std::thread::spawn(move || std::panic::panic_any(value)).join();
                let expected = black_box(CANARY).to_owned();
                let nothing = black_box(None::<u8>);
                let _ = std::thread::spawn(move || nothing.expect(&expected)).join();
            }
            "plain" => {
                let _ = std::thread::spawn(|| panic!("Qzvcanary7 literal")).join();
            }
            "backtrace_lock" => {
                let (held, wait) = mpsc::channel();
                std::thread::spawn(move || {
                    // The crate holds its lock while this closure runs.
                    backtrace::trace(|_| {
                        let _ = held.send(());
                        std::thread::sleep(Duration::from_secs(120));
                        false
                    });
                });
                wait.recv().unwrap();
                panic!("held");
            }
            "stall" => panic!("stalled"),
            "under_lock" => {
                let options = sentry::ClientOptions::new()
                    .dsn("https://public@o1.ingest.example.com/1")
                    .transport(Arc::new(Arc::new(Wire::default())));
                sentry::Hub::current().bind_client(Some(Arc::new(options.into())));
                // The SDK holds its hub's write lock while this runs.
                sentry::add_breadcrumb(|| -> Breadcrumb { panic!("held") });
            }
            other => unreachable!("{other}"),
        }
    }

    #[test]
    fn panics_send_no_run_time_text() {
        let (sent, ok) = run_child("texts", &[("PROBE", CANARY)]);
        assert!(ok);
        assert_eq!(
            sent.matches(r#""type":"event""#).count(),
            TEXTS.len() + 3,
            "{sent}"
        );
        assert_clean(&sent);
    }

    #[test]
    fn panics_send_where_they_happened_and_no_message() {
        let (sent, ok) = run_child("plain", &[]);
        assert!(ok);
        for kept in [
            "apps/hub/src-tauri/src/crash_reports.rs:",
            r#""type":"panic","value":"apps/hub/src-tauri/src/crash_reports.rs:"#,
            r#""function":"buildmed_hub::crash_reports::tests::child"#,
            r#""filename":"apps/hub/src-tauri/src/crash_reports.rs""#,
            r#""in_app":true"#,
            r#""name":"buildmed-hub""#,
            r#""tags":{"thread":"other"}"#,
            RELEASE,
        ] {
            assert!(sent.contains(kept), "{kept:?} is missing:\n{sent}");
        }
        assert_clean(&sent);
    }

    #[test]
    fn only_named_frames_say_whether_they_are_ours() {
        // Without its symbols, a release build's frames are addresses only.
        let mut backtrace = walk_stack();
        let unnamed = stacktrace(&backtrace).unwrap().frames;
        assert!(!unnamed.is_empty());
        for frame in &unnamed {
            assert!(frame.instruction_addr.is_some(), "{frame:?}");
            assert_eq!((&frame.function, frame.in_app), (&None, None));
        }

        backtrace.resolve();
        let named = stacktrace(&backtrace).unwrap().frames;
        let in_app = |name: &str| {
            let is = |f: &&Frame| f.function.as_deref().is_some_and(|f| f.starts_with(name));
            named.iter().find(is).and_then(|f| f.in_app)
        };
        let ours = "buildmed_hub::crash_reports::tests::only_named_frames";
        assert_eq!(in_app(ours), Some(true), "{named:#?}");
        assert_eq!(in_app("std::"), Some(false), "{named:#?}");
        for frame in &named {
            assert_eq!(
                frame.function.is_some(),
                frame.in_app.is_some(),
                "{frame:?}"
            );
        }
    }

    #[test]
    fn names_that_match_protocol_words_lose_nothing() {
        for name in ["fatal", "error", "panic", "native"] {
            let (sent, ok) = run_child("plain", &[("USER", name), ("USERNAME", name)]);
            assert!(ok);
            assert!(sent.contains(r#""level":"fatal""#), "{name}:\n{sent}");
            assert!(sent.contains(r#""type":"panic""#), "{name}:\n{sent}");
        }
    }

    #[test]
    fn a_panic_under_the_sdks_lock_is_sent_and_ends() {
        let (sent, ok) = run_child("under_lock", &[]);
        assert!(!ok, "the previous hook aborts");
        assert!(sent.contains(r#""type":"panic""#), "{sent}");
    }

    #[test]
    fn a_stall_or_a_held_lock_cannot_hold_a_panic() {
        for case in ["stall", "backtrace_lock"] {
            let start = Instant::now();
            let (_, ok) = run_child(case, &[]);
            assert!(!ok, "{case}: the previous hook aborts");
            assert!(
                start.elapsed() < DEADLINE + Duration::from_secs(10),
                "{case}"
            );
        }
    }

    #[test]
    fn flushing_keeps_its_deadline_when_the_endpoint_stalls() {
        let (reporter, _) = reporter(Wire {
            stall: Some(Duration::from_secs(10)),
            ..Default::default()
        });
        let start = Instant::now();
        assert!(!reporter.flush(Duration::from_millis(200)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn logs_and_scopes_send_no_run_time_text() {
        let (reporter, wire) = reporter(Wire::default());
        sentry::configure_scope(|scope| {
            scope.set_tag("tag", CANARY);
            scope.set_extra("extra", CANARY.into());
            scope.set_user(Some(sentry::User {
                username: Some(CANARY.into()),
                email: Some("quvbert@example.com".into()),
                ..Default::default()
            }));
        });
        sentry::add_breadcrumb(Breadcrumb {
            message: Some(CANARY.into()),
            data: [("user.email".to_owned(), CANARY.into())].into(),
            ..Default::default()
        });
        for (text, _) in TEXTS {
            let text = black_box(*text);
            let target = format!("hub_engine::{text}");
            log::info!(logger: reporter, "{text}");
            log::warn!(logger: reporter, target: &target, "{text}");
            log::error!(logger: reporter, "user.id" = text, "user.username" = text; "{text}");
        }
        log::warn!(logger: reporter, "a plain warning");
        log::error!(logger: reporter, "a plain error");
        let sent = wire.sent.lock().unwrap().join("\n");

        // Per text: an event for the error, and a log each for the two.
        let (events, logs) = (TEXTS.len() + 1, 2 * TEXTS.len() + 2);
        assert_eq!(sent.matches(r#""type":"event""#).count(), events, "{sent}");
        assert_eq!(
            sent.matches(r#""type":"log","item_count""#).count(),
            logs,
            "{sent}"
        );
        for kept in [
            WITHHELD,
            r#""message":"a plain warning""#,
            ": a plain error",
            r#""body":"a plain error""#,
            r#""logger":"buildmed_hub::crash_reports::tests""#,
            r#""value":"apps/hub/src-tauri/src/crash_reports.rs""#,
        ] {
            assert!(sent.contains(kept), "{kept:?} is missing:\n{sent}");
        }
        assert_clean(&sent);
    }

    #[test]
    fn a_failed_report_causes_no_more_reports() {
        // The transport's failure logs through the HTTP and TLS crates, as a
        // certificate error does.
        let (reporter, wire) = reporter(Wire::default());
        let _ = wire.on_send.set(Box::new(move || {
            for target in [
                "rustls::conn",
                "reqwest::connect",
                "hyper_util::client",
                "sentry",
                "hub_engine_extra",
            ] {
                log::error!(logger: reporter, target: target, "invalid peer certificate");
            }
        }));
        log::error!(logger: reporter, target: "hub_engine::download", "download failed");
        let sent = wire.sent.lock().unwrap();
        // One event and one Sentry log, and nothing about TLS.
        assert_eq!(sent.len(), 2, "{sent:#?}");
        assert!(!sent.iter().any(|e| e.contains("certificate")), "{sent:#?}");
    }

    /// The number of `file` in the UI's sources, as the webview sends it.
    fn ui_place(file: &str, line: u32) -> Option<(u8, u16)> {
        let place = panic_place::find(&format!("apps/hub/src/{file}"), line);
        assert!(place.is_some(), "{file}:{line}");
        place
    }

    #[test]
    fn a_ui_panic_sends_exactly_these_fields() {
        let (reporter, wire) = reporter(Wire::default());
        log::info!(logger: reporter, "tester key saved");
        reporter.ui_panicked(ui_place("main.rs", 30));
        let sent = wire.sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "{sent:#?}");
        let mut event: serde_json::Value =
            serde_json::from_str(sent[0].lines().nth(2).unwrap()).unwrap();

        // The fields that differ from run to run, checked by shape.
        let mut take = |path: &str| event.pointer_mut(path).map(serde_json::Value::take);
        assert!(take("/event_id").is_some_and(|v| v.is_string()));
        assert!(take("/timestamp").is_some_and(|v| v.is_number()));
        assert!(take("/breadcrumbs/values/0/timestamp").is_some_and(|v| v.is_number()));
        assert!(take("/contexts/trace/trace_id").is_some_and(|v| v.is_string()));
        assert!(take("/contexts/trace/span_id").is_some_and(|v| v.is_string()));
        if let Some(version) = take("/contexts/os/version") {
            let version = version.as_str().unwrap().to_owned();
            assert_eq!(numeric_version(&version), Some(version));
        }
        let mut os = serde_json::json!({"type": "os", "name": std::env::consts::OS});
        if reporter.os_version.is_some() {
            os["version"] = serde_json::Value::Null;
        }
        let at = "apps/hub/src/main.rs:30";
        assert_eq!(
            event,
            serde_json::json!({
                "event_id": null,
                "timestamp": null,
                "level": "fatal",
                "platform": "native",
                "release": RELEASE,
                "environment": ENVIRONMENT,
                "fingerprint": ["ui-panic", at],
                "exception": {"values": [{
                    "type": "UI panic",
                    "value": at,
                    "mechanism": {"type": "panic", "handled": false},
                }]},
                "tags": {"thread": "ui"},
                "contexts": {
                    "os": os,
                    "device": {"type": "device", "arch": std::env::consts::ARCH},
                    "trace": {"type": "trace", "trace_id": null, "span_id": null},
                },
                "breadcrumbs": {"values": [{
                    "timestamp": null,
                    "type": "log",
                    "category": "buildmed_hub::crash_reports::tests",
                    "message": "tester key saved",
                }]},
            })
        );
    }

    #[test]
    fn a_looping_or_hostile_ui_cannot_flood() {
        let (reporter, wire) = reporter(Wire::default());
        // Numbers that are no line of the UI send nothing, and don't count.
        for place in [(0, 0), (0, u16::MAX), (u8::MAX, 1), (u8::MAX, u16::MAX)] {
            reporter.ui_panicked(Some(place));
        }
        assert_eq!(wire.sent.lock().unwrap().len(), 0);
        for _ in 0..1000 {
            reporter.ui_panicked(ui_place("main.rs", 30));
            reporter.ui_panicked(None);
        }
        assert_eq!(wire.sent.lock().unwrap().len(), 2);
        for file in 0..=u8::MAX {
            for line in 0..200 {
                reporter.ui_panicked(Some((file, line)));
            }
        }
        assert_eq!(wire.sent.lock().unwrap().len(), MAX_UI_PANICS);
    }

    /// Calls the command as the webview does, through Tauri's own parsing.
    #[test]
    fn the_command_takes_two_small_numbers_or_nothing() {
        use tauri::test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets};
        let app = mock_builder()
            .invoke_handler(tauri::generate_handler![ui_panicked])
            .build(mock_context(noop_assets()))
            .unwrap();
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let call = |args: serde_json::Value| {
            get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: "ui_panicked".into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: webview.url().unwrap(),
                    body: args.into(),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .is_ok()
        };
        use serde_json::json;
        for good in [json!({"place": [6, 30]}), json!({"place": null})] {
            assert!(call(good.clone()), "{good}");
        }
        for bad in [
            json!({"place": CANARY}),
            json!({"place": [CANARY, 1]}),
            json!({"place": [1, CANARY]}),
            json!({"place": ["6", "30"]}),
            json!({"place": [-1, 1]}),
            json!({"place": [256, 1]}),
            json!({"place": [1, 65536]}),
            json!({"place": [1.5, 1]}),
            json!({"place": [1]}),
            json!({"place": [1, 2, 3]}),
            json!({"place": {"file": "main.rs"}}),
            json!({"place": true}),
        ] {
            assert!(!call(bad.clone()), "{bad}");
        }
    }

    #[test]
    fn nothing_starts_or_is_sent_without_a_dsn() {
        for dsn in [None, Some(""), Some("  "), Some("not a dsn")] {
            assert!(transport_for(dsn).is_none(), "{dsn:?}");
        }
        assert!(transport_for(Some("http://k@o1.ingest.example.com/1")).is_none());
        let (sent, ok) = run_child("no_dsn", &[]);
        assert!(ok, "starting without a DSN set up reporting");
        assert_eq!(sent, "");
    }

    #[test]
    fn dsns_must_be_https() {
        assert!(parse_dsn("https://k@o1.ingest.example.com/1").is_ok());
        assert!(parse_dsn("http://k@o1.ingest.example.com/1").is_err());
        assert!(parse_dsn("not a dsn").is_err());
    }

    #[test]
    fn function_names_lose_crate_hashes_only() {
        for (name, plain) in [
            (
                "buildmed_hub[8c29dc3bdd76396d]::crash_reports::walk_stack",
                "buildmed_hub::crash_reports::walk_stack",
            ),
            (
                "<hub_engine[1f]::net::Client as core[a0b1]::fmt::Debug>::fmt",
                "<hub_engine::net::Client as core::fmt::Debug>::fmt",
            ),
            ("buildmed_hub::run", "buildmed_hub::run"),
            (
                "<[u8] as a::B>::c::<[u8; 4]>",
                "<[u8] as a::B>::c::<[u8; 4]>",
            ),
            ("a[not_hex]::b[", "a[not_hex]::b["),
        ] {
            assert_eq!(without_crate_hashes(name), plain);
        }
        assert_eq!(
            our_crate(&without_crate_hashes("buildmed_hub[8c29]::run")),
            Some("buildmed_hub")
        );
    }

    #[test]
    fn source_files_lose_the_build_machines_folders() {
        let file = |path| source_file(path);
        assert_eq!(
            file(r"D:\Quvbert Zyxnor\hub\crates\hub-engine\src\net.rs").as_deref(),
            Some("crates/hub-engine/src/net.rs")
        );
        assert_eq!(
            file("/home/x/.cargo/a-1.0/src/lib.rs").as_deref(),
            Some("lib.rs")
        );
        assert_eq!(file("/x/Quvbert Zyxnor").as_deref(), None);
        assert_eq!(file("").as_deref(), None);
    }

    #[test]
    fn os_versions_are_numbers() {
        assert_eq!(
            numeric_version("7.0.0-48-quvbert").as_deref(),
            Some("7.0.0")
        );
        assert_eq!(numeric_version("10.0.26200").as_deref(), Some("10.0.26200"));
        assert_eq!(numeric_version("quvbert"), None);
    }
}
