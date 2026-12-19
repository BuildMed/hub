//! No log line or error the tester key code writes shows the key (#14).
//!
//! A capturing logger records every log line at every level while each
//! operation runs, its success and its failures, and the captured text and
//! every error's `Display` and `Debug` are grepped for the key. It is its own
//! test binary because a process has one global logger.

use std::sync::{Mutex, OnceLock};

use hub_engine::tester_key::{KeyStore, MemoryStore, StoreError, StoreOp, TesterKeys};

struct Capture(Mutex<Vec<String>>);

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        let line = format!("{} {} {}", record.level(), record.target(), record.args());
        self.0.lock().unwrap().push(line);
    }
    fn flush(&self) {}
}

fn capture() -> &'static Capture {
    static LOGGER: OnceLock<&'static Capture> = OnceLock::new();
    LOGGER.get_or_init(|| {
        let logger: &'static Capture = Box::leak(Box::new(Capture(Mutex::new(Vec::new()))));
        log::set_logger(logger).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        logger
    })
}

fn fake_key(fill: &str) -> String {
    let mut key = String::from("bmhub");
    key.push_str("_tk_");
    while key.len() < 9 + 43 {
        key.push_str(fill);
    }
    key.truncate(9 + 43);
    key
}

/// Fails if `text` contains the key, its body, or any 12-character run of it.
fn assert_clean(text: &str, key: &str) {
    let body = &key[9..];
    for start in 0..=body.len() - 12 {
        let run = &body[start..start + 12];
        assert!(!text.contains(run), "leaked {run:?} in {text:?}");
    }
}

fn run_everything<S: KeyStore>(keys: &TesterKeys<S>, key: &str, out: &mut Vec<String>) {
    let mut record = |text: String| out.push(text);
    let mut malformed = key.to_owned();
    malformed.push('!');
    let mut short = key.to_owned();
    short.pop();
    for pasted in [key.to_owned(), format!(" {key}\n"), malformed, short] {
        match keys.set(pasted) {
            Ok(()) => record("set ok".into()),
            Err(e) => record(format!("{e} {e:?}")),
        }
    }
    match keys.is_set() {
        Ok(set) => record(format!("is set {set}")),
        Err(e) => record(format!("{e} {e:?}")),
    }
    match keys.current() {
        Ok(found) => record(format!("{found:?}")),
        Err(e) => record(format!("{e} {e:?}")),
    }
    match keys.remove() {
        Ok(()) => record("removed".into()),
        Err(e) => record(format!("{e} {e:?}")),
    }
}

#[test]
fn logs_and_errors_never_show_the_key() {
    let logger = capture();
    let key = fake_key("Kq7-xZ_3vN");
    let mut out = Vec::new();

    run_everything(&TesterKeys::new(MemoryStore::new()), &key, &mut out);
    for error in [
        StoreError::Unsupported,
        StoreError::Corrupt,
        StoreError::Os {
            op: StoreOp::Save,
            code: 1312,
        },
    ] {
        run_everything(
            &TesterKeys::new(MemoryStore::failing(error)),
            &key,
            &mut out,
        );
    }
    #[cfg(windows)]
    {
        use hub_engine::tester_key::CredentialManager;
        /// Removes the throwaway credential even if the test fails.
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = CredentialManager::for_target(&self.0).delete();
            }
        }
        let slot = Cleanup(format!("org.buildmed.hub.test/logs-{}", std::process::id()));
        let store = CredentialManager::for_target(&slot.0);
        run_everything(&TesterKeys::new(store), &key, &mut out);
    }

    let logs = logger.0.lock().unwrap().join("\n");
    // The successful operations did log, so the grep has something to read.
    assert!(logs.contains("tester key saved"), "{logs}");
    assert!(logs.contains("tester key removed"), "{logs}");
    assert_clean(&logs, &key);
    assert_clean(&out.join("\n"), &key);
}
