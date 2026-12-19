//! Shared helpers: temporary folders, throwaway keys made at run time, and the
//! Hub Test App's two versions staged as build folders.

#![allow(dead_code)]

pub mod fake_s3;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use hub_engine::record::{Arch, Os};
use hub_publish::key::SigningKey;
use hub_publish::{ContainerMode, Launch, Release};

/// A folder under the system temp folder, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hub-publish-test-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A throwaway Ed25519 key made at run time; nothing key-shaped is in the repo.
pub fn throwaway_key() -> SigningKey {
    let pair =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    SigningKey::from_minisign(&pair.sk).unwrap()
}

/// A run-time password for throwaway key files.
pub fn password() -> String {
    ["throwaway", "test", "password"].join("-")
}

/// Writes a throwaway key as a password-protected minisign secret key file
/// in `dir`, and returns its path and public key.
pub fn key_file(dir: &Path, password: &str) -> (PathBuf, String) {
    let pair = minisign::KeyPair::generate_encrypted_keypair(
        minisign::KeyAlgorithm::Ed25519,
        Some(password.to_owned()),
    )
    .unwrap();
    let path = dir.join("release.key");
    fs::write(&path, pair.sk.to_box(None).unwrap().to_string()).unwrap();
    (path, pair.pk.to_base64())
}

/// The workspace root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The executable both versions share. The real one is built by Cargo; this
/// stand-in has the same name and is large enough to need several chunks, so
/// the tests don't depend on a release build of the app.
pub fn test_app_exe() -> Vec<u8> {
    let mut out = vec![0u8; 6 * 1024 * 1024 + 4321];
    blake3::Hasher::new()
        .update(b"hub-test-app.exe stand-in")
        .finalize_xof()
        .fill(&mut out);
    // A compressible stretch, so some chunks are stored as zstd.
    out[1_000_000..2_500_000].fill(b'.');
    out
}

/// Stages one version of the Hub Test App as `scripts/stage-test-app.sh`
/// does: the executable, `apps/hub-test-app/builds/<version>/`, and the notices.
pub fn stage_test_app(version: &str, dir: &Path) {
    let app = repo().join("apps/hub-test-app");
    copy_tree(&app.join("builds").join(version), dir);
    fs::copy(
        app.join("THIRD-PARTY-NOTICES.txt"),
        dir.join("THIRD-PARTY-NOTICES.txt"),
    )
    .unwrap();
    fs::write(dir.join("hub-test-app.exe"), test_app_exe()).unwrap();
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Every file under `root` by relative path, with its bytes.
pub fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                out.insert(rel.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Between the release's issue time and its expiry.
pub const NOW: u64 = 1_797_600_000;

pub fn release(version: &str, sequence: u64) -> Release {
    Release {
        product: "hub-test-app".into(),
        channel: "stable".into(),
        os: Os::Windows,
        arch: Arch::X86_64,
        build_id: format!("2026.12.19-{version}"),
        version: format!("{}.0.0", &version[1..]),
        epoch: 1,
        sequence,
        issued_at: NOW - 3600,
        expires_at: NOW + 7 * 86_400,
        min_hub_version: "0.1.0".into(),
    }
}

pub fn launch() -> Launch {
    Launch {
        executable: "hub-test-app.exe".into(),
        arguments: Vec::new(),
        working_directory: None,
        container_mode: ContainerMode::FullHash,
    }
}

/// Where the record for the test app's track is written.
pub fn release_dir(out: &Path) -> PathBuf {
    out.join("releases/hub-test-app/stable/windows-x86_64")
}
