//! A temporary folder removed on drop, without a `tempfile` dependency.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = base().join(format!(
            "hub-engine-test-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// The temp folder, or on Windows, if it isn't on NTFS (the engine refuses
/// any other file system, ADR 0004 "Drives"; a developer may point TEMP at
/// a ReFS Dev Drive), the user's own temp folder under `%LOCALAPPDATA%`.
fn base() -> PathBuf {
    let temp = std::env::temp_dir();
    #[cfg(windows)]
    {
        use hub_engine::install::fs::{Fs, FsError, OsFs};
        let canonical = std::fs::canonicalize(&temp).unwrap_or_else(|_| temp.clone());
        if let Err(FsError::Unsupported(_)) = OsFs.open_path(&canonical) {
            let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set");
            return PathBuf::from(local).join("Temp");
        }
    }
    temp
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
