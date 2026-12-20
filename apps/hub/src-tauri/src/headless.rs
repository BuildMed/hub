//! Headless engine commands invoked before Tauri starts (ADR 0004, "Common
//! rules": "Headless commands are handled first").
//!
//! Currently implements `--remove-products` (#22), which the NSIS uninstaller
//! (#23) invokes unelevated with `CreateProcessWithTokenW` when the player
//! checks "Also remove installed BuildMed products".
//!
//! - **Elevation check first:** only [`Elevation::Standard`] (`TokenIsElevated
//!   == 0`) runs. `Elevated`, `AlwaysElevated` (UAC off / built-in
//!   Administrator) and a failed token query do nothing and exit with
//!   [`EXIT_ELEVATED`] (`3`).
//! - **No `%APPDATA%` settings and no `%LOCALAPPDATA%` writes:** discovers
//!   Libraries from the machine default Library plus `state\index\index.json`,
//!   verifies each product folder through the launcher's built-in trust store
//!   ([`HubTrustStore::built_in`], i.e. [`WindowsTrustStore`] on Windows:
//!   ACL-checked machine anchor + pinned per-user checkpoint wrapped read-only
//!   so uninstall never creates or writes `%LOCALAPPDATA%` files), and calls
//!   [`hub_engine::uninstall::uninstall_all_products`].
//! - **Exit codes** (for #23):
//!   - `0` ([`EXIT_OK`]): every managed product was removed (or none were
//!     installed) and `state\index\` + `state\locks\` files were cleared.
//!   - `1` ([`EXIT_INCOMPLETE`]): one or more entries were left behind or an
//!     error prevented complete removal; each leftover item is printed as
//!     `LEFT: <path>: <reason>` on stdout.
//!   - `2` ([`EXIT_BAD_ARGS`]): invalid arguments passed with a headless flag.
//!   - `3` ([`EXIT_ELEVATED`]): refused because the process is elevated or the
//!     elevation check failed.
//!   - `4` ([`EXIT_UNSUPPORTED`]): recognised headless command
//!     (`--delete-app-data`, `--reset-permissions`) is not implemented yet;
//!     refused cleanly before Tauri starts so the GUI never launches.

use std::io;

use hub_engine::elevation::{self, Elevation};
use hub_engine::install::fs::Fs;
use hub_engine::install::{InstallError, Machine};
use hub_engine::launch::RunningBuilds;
use hub_engine::trust::{Embedded, LockedCheckpoint, Trust, TrustStore};
use hub_engine::uninstall::{RemoveAllReport, UninstallError, uninstall_all_products};

use crate::config;
use crate::trust_store::HubTrustStore;

/// Every managed product was removed and `state\index\` + `state\locks\` were
/// cleared cleanly.
pub const EXIT_OK: i32 = 0;
/// One or more items were left behind or removal couldn't complete.
pub const EXIT_INCOMPLETE: i32 = 1;
/// Unexpected or malformed arguments alongside a headless command.
pub const EXIT_BAD_ARGS: i32 = 2;
/// Refused because the process is elevated (`Full` or `Default` with
/// `TokenIsElevated == 1`) or the elevation check failed (ADR 0004).
pub const EXIT_ELEVATED: i32 = 3;
/// Recognised headless command (`--delete-app-data`, `--reset-permissions`)
/// that is not implemented in this build yet (ADR 0004: handled before Tauri
/// starts, never launches the GUI).
pub const EXIT_UNSUPPORTED: i32 = 4;

const REMOVE_PRODUCTS_FLAG: &str = "--remove-products";
const DELETE_APP_DATA_FLAG: &str = "--delete-app-data";
const RESET_PERMISSIONS_FLAG: &str = "--reset-permissions";

/// Parsed headless invocation, or `None` for a normal GUI launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    RemoveProducts,
    /// A headless command named by ADR 0004 that isn't implemented yet.
    Unimplemented(&'static str),
    Invalid(String),
}

/// Recognises headless CLI flags from `args` (including argv\[0\]). Returns
/// `None` when the hub should start its normal UI.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Option<Command> {
    let rest: Vec<String> = args.into_iter().skip(1).collect();
    if rest.iter().any(|arg| arg == DELETE_APP_DATA_FLAG) {
        return Some(Command::Unimplemented(DELETE_APP_DATA_FLAG));
    }
    if rest.iter().any(|arg| arg == RESET_PERMISSIONS_FLAG) {
        return Some(Command::Unimplemented(RESET_PERMISSIONS_FLAG));
    }
    if !rest.iter().any(|arg| arg == REMOVE_PRODUCTS_FLAG) {
        return None;
    }
    if rest.len() == 1 && rest[0] == REMOVE_PRODUCTS_FLAG {
        Some(Command::RemoveProducts)
    } else {
        Some(Command::Invalid(format!(
            "{REMOVE_PRODUCTS_FLAG} takes no extra arguments"
        )))
    }
}

/// Checks whether this process was invoked as a headless command. If so, runs
/// it and returns its exit code so `main()` exits immediately without starting
/// Tauri.
pub fn maybe_run() -> Option<i32> {
    let cmd = parse_args(std::env::args())?;
    Some(match cmd {
        Command::Invalid(msg) => {
            eprintln!("buildmed-hub: {msg}");
            EXIT_BAD_ARGS
        }
        Command::Unimplemented(flag) => {
            eprintln!("buildmed-hub: {flag} is not implemented in this build yet");
            EXIT_UNSUPPORTED
        }
        Command::RemoveProducts => run_remove_products_os(),
    })
}

fn run_remove_products_os() -> i32 {
    let embedded = match Embedded::parse(config::EMBEDDED) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("buildmed-hub: embedded trust values can't be read: {e}");
            return EXIT_INCOMPLETE;
        }
    };
    let (Some(library), Some(state)) = (config::default_library(), config::default_state()) else {
        eprintln!("buildmed-hub: machine Library or state folder isn't available on this OS");
        return EXIT_INCOMPLETE;
    };
    let inner = match HubTrustStore::built_in() {
        Ok(store) => store,
        Err(e) => {
            eprintln!("buildmed-hub: trust store couldn't be opened: {e}");
            return EXIT_INCOMPLETE;
        }
    };
    let store = ReadOnlyTrustStore::new(inner);
    let machine = Machine::new(state, vec![library]);
    let running = RunningBuilds::default();
    let outcome = run_remove_products_with(
        elevation::elevation,
        &machine,
        &Trust::new(embedded, store),
        &running,
    );
    match outcome {
        Ok(report) => {
            for item in &report.left_behind {
                println!("LEFT: {}: {}", item.path.display(), item.reason);
            }
            if report.left_behind.is_empty() && report.state_cleared {
                EXIT_OK
            } else {
                EXIT_INCOMPLETE
            }
        }
        Err(HeadlessError::Elevated(reason)) => {
            eprintln!("buildmed-hub: refused ({reason})");
            EXIT_ELEVATED
        }
        Err(HeadlessError::Failed(reason)) => {
            eprintln!("buildmed-hub: {reason}");
            EXIT_INCOMPLETE
        }
    }
}

/// Why [`run_remove_products_with`] didn't run or couldn't finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadlessError {
    Elevated(String),
    Failed(String),
}

/// Runs `--remove-products` with injected elevation check, machine, trust
/// store and running-builds set (used both by the CLI and by tests).
pub fn run_remove_products_with<F: Fs, T: TrustStore>(
    check_elevation: impl FnOnce() -> io::Result<Elevation>,
    machine: &Machine<F>,
    trust: &Trust<T>,
    running: &RunningBuilds,
) -> Result<RemoveAllReport, HeadlessError> {
    match check_elevation() {
        Ok(e) if e.may_cleanup() => {}
        Ok(Elevation::Elevated) => {
            return Err(HeadlessError::Elevated(
                "cleanup commands refuse to run elevated".into(),
            ));
        }
        Ok(Elevation::AlwaysElevated) => {
            return Err(HeadlessError::Elevated(
                "cleanup commands refuse when Windows runs apps as administrator".into(),
            ));
        }
        Ok(Elevation::Standard) => unreachable!("may_cleanup is true for Standard"),
        Err(e) => {
            return Err(HeadlessError::Elevated(format!(
                "couldn't verify elevation token: {e}"
            )));
        }
    }

    match uninstall_all_products(machine, trust, running) {
        Ok(report) => Ok(report),
        Err(UninstallError::Install(InstallError::State { path, reason })) => {
            Err(HeadlessError::Failed(format!(
                "machine state folder {} is missing or unusable: {reason}",
                path.display()
            )))
        }
        Err(e) => Err(HeadlessError::Failed(e.to_string())),
    }
}

/// Read-only wrapper around [`HubTrustStore`] for `--remove-products`:
///
/// - Reads and verifies the machine trust anchor through the exact same
///   `HubTrustStore` (`WindowsTrustStore` on Windows) the launcher uses.
/// - When the per-user trust folder exists (including if a link or reparse
///   point was planted there), locks and reads the checkpoint through the
///   inner store's pinned handle checks (failing closed on unsafe paths),
///   while suppressing checkpoint writes (`replace_checkpoint` is a no-op).
/// - When the per-user trust folder does not exist at all (`NotFound`), avoids
///   creating `%LOCALAPPDATA%\org.buildmed.hub\trust\` during uninstall.
pub struct ReadOnlyTrustStore {
    inner: HubTrustStore,
}

impl ReadOnlyTrustStore {
    pub fn new(inner: HubTrustStore) -> Self {
        Self { inner }
    }
}

impl TrustStore for ReadOnlyTrustStore {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        self.inner.read_anchor()
    }

    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        let dir = self.inner.checkpoint_dir();
        if matches!(
            std::fs::symlink_metadata(&dir),
            Err(e) if e.kind() == io::ErrorKind::NotFound
        ) {
            return Ok(Box::new(EmptyCheckpoint));
        }
        let guard = self.inner.lock_checkpoint()?;
        Ok(Box::new(ReadOnlyGuard(guard)))
    }
}

struct EmptyCheckpoint;

impl LockedCheckpoint for EmptyCheckpoint {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    fn replace_checkpoint(&self, _bytes: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

struct ReadOnlyGuard<'a>(Box<dyn LockedCheckpoint + 'a>);

impl LockedCheckpoint for ReadOnlyGuard<'_> {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        self.0.read_checkpoint()
    }

    fn replace_checkpoint(&self, _bytes: &[u8]) -> io::Result<()> {
        // Never create or modify per-user app-data files during uninstall.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        std::iter::once("buildmed-hub.exe")
            .chain(items.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn parse_args_recognises_headless_commands_before_gui() {
        assert_eq!(parse_args(argv(&[])), None);
        assert_eq!(parse_args(argv(&["--dev-config", "dev.json"])), None);
        assert_eq!(
            parse_args(argv(&["--remove-products"])),
            Some(Command::RemoveProducts)
        );
        assert_eq!(
            parse_args(argv(&["--delete-app-data"])),
            Some(Command::Unimplemented("--delete-app-data"))
        );
        assert_eq!(
            parse_args(argv(&["--remove-products", "--delete-app-data"])),
            Some(Command::Unimplemented("--delete-app-data"))
        );
        assert_eq!(
            parse_args(argv(&["--delete-app-data", "--remove-products"])),
            Some(Command::Unimplemented("--delete-app-data"))
        );
        assert_eq!(
            parse_args(argv(&["--reset-permissions", "hub-test-app"])),
            Some(Command::Unimplemented("--reset-permissions"))
        );
        assert!(matches!(
            parse_args(argv(&["--remove-products", "--extra"])),
            Some(Command::Invalid(_))
        ));
        assert!(matches!(
            parse_args(argv(&["--remove-products", "hub-test-app"])),
            Some(Command::Invalid(_))
        ));
    }
}
