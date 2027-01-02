//! `hub-keys`: makes and keeps BuildMed Hub's signing keys (#17, ADR 0006).
//!
//! [`ceremony`] makes the root, stable, development and updater keys and root
//! version 1. [`Change`] replaces keys or renews the root, [`authorise`] signs
//! one release key's authorisation again, [`test_keys`] is the restore test,
//! and [`second_copy`] and [`restore`] keep and bring back a copy outside
//! 1Password.
//!
//! - **Private keys** live in a [`KeyStore`]: 1Password, or a second copy. The
//!   tool holds them in memory, wipes them after use as far as the libraries
//!   allow, and never writes one to a file, except a second copy, which is
//!   encrypted.
//! - **Public files** form a [`Snapshot`], the repo's `keys/` folder. It is
//!   checked whole whenever it is read or written.
//! - **What a key may sign** follows from its [`Role`]. A key can't be
//!   authorised for another role's channel.
//!
//! Nothing here prints, logs or formats a private key or a password.

mod backup;
mod files;
mod launch;
mod ops;
mod role;
mod secret;
mod snapshot;
mod store;
mod time;

use std::fmt;
use std::path::PathBuf;

pub use backup::BackupKey;
pub use files::{Lockdown, check_out};
pub use launch::{LaunchKey, check_public};
pub use ops::{
    COPIED, Change, Why, authorise, ceremony, check_passphrase, restore, second_copy, service_keys,
    test_keys,
};
pub use role::Role;
pub use secret::Secret;
pub use snapshot::{EMBEDDED_JSON, Snapshot};
pub use store::{Copy, Extra, KeyStore, OnePassword, find_program};
pub use time::utc_date;

/// The public folder inside an output folder; its contents replace the
/// repo's `keys/`.
pub const KEYS_DIR: &str = "keys";
/// The encrypted keys inside a second copy.
pub const COPY_DIR: &str = "private-keys";

/// The products both release keys may publish.
pub const PRODUCTS: [&str; 2] = ["hub-test-app", "medsim"];
/// Epoch 1 belonged to the first root key (2026-12-19). Hubs that saw it
/// remember positions under it, so a new root starts above it.
pub const FIRST_EPOCH: u64 = 2;

const DAY: u64 = 86_400;
/// How long a root lasts by default: about two years. After that no new
/// release is accepted until a new root version is signed; installed builds
/// keep starting.
pub const DEFAULT_VALID_DAYS: u64 = 730;
const MAX_VALID_DAYS: u64 = 3650;
/// The longest the Development key is authorised for. Its key is on a PC that
/// works unattended, so its permission must lapse on its own.
pub const DEVELOPMENT_DAYS: u64 = 90;
/// The shortest passphrase for a second copy.
pub const MIN_PASSPHRASE_LEN: usize = 20;

/// What went wrong, in words the owner can act on.
#[derive(Debug)]
pub enum Error {
    /// The output folder already exists: the tool never writes over anything.
    OutExists(PathBuf),
    /// The output folder would be inside a Git working tree.
    InRepo(PathBuf),
    /// A bad option.
    Options(String),
    /// A file couldn't be read or written.
    Io(PathBuf, std::io::Error),
    /// A key couldn't be made or opened.
    Key(String),
    /// 1Password refused, or answered something unexpected.
    Vault(String),
    /// A check failed: a public key doesn't match, or a signature doesn't verify.
    Check(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutExists(p) => write!(
                f,
                "{} already exists. The tool never writes over anything: choose a new folder name",
                p.display()
            ),
            Self::InRepo(p) => write!(
                f,
                "{} is inside a copy of a Git repository: choose a folder elsewhere",
                p.display()
            ),
            Self::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Self::Key(m) => write!(f, "couldn't use {m}"),
            Self::Options(m) | Self::Vault(m) => write!(f, "{m}"),
            Self::Check(m) => write!(f, "check failed: {m}"),
        }
    }
}

impl std::error::Error for Error {}
