//! Uninstalling a product (#22; ADR 0004, "Uninstall").
//!
//! [`uninstall_product`] removes one product from a Library, and
//! [`uninstall_all_products`] removes every managed product across all known
//! Libraries (backing the headless `--remove-products` command that the NSIS
//! uninstaller invokes unelevated, #23).
//!
//! - **Verified, managed folders only:** before deleting a single byte, the
//!   engine checks `receipt.json` (product ID, canonical path and volume ID)
//!   and cryptographically verifies the active build's `.hub\` evidence
//!   against [`Trust::verify_managed_evidence`]. An unmanaged folder, a moved
//!   folder, a forged receipt or a reparse point is refused without touching
//!   it. (A build whose signing epoch was later revoked still verifies as
//!   managed so a player can always uninstall it.)
//! - **Player data and unexpected files stay:** player saves, settings and
//!   logs live outside `builds\` and are never touched. Even inside the
//!   product folder, uninstall removes only plain regular files listed by a
//!   verified descriptor, `.hub\` evidence files, verified staging files,
//!   `receipt.json`, and directories that are now empty (`Fs::remove_file`
//!   and `Fs::remove_empty_dir`). Any unmanaged file, subfolder or reparse
//!   point is left untouched and reported in [`Uninstalled::left_behind`].
//! - **Running builds:** refuses to uninstall while any build of the product
//!   is in `running` or probed in use on disk via [`build_in_use`] (#69,
//!   covering builds started by another Windows user or before a hub restart),
//!   returning [`UninstallError::BuildInUse`] before deleting anything.
//! - **Hub index & machine state:** [`uninstall_product`] removes the product
//!   from `state\index\index.json`. [`uninstall_all_products`] clears plain
//!   files inside `state\index\` and `state\locks\` (leaving both folders
//!   empty) once every managed product has been removed cleanly.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::descriptor::{BuildDescriptor, HUB_FOLDER, MAX_DESCRIPTOR_LEN};
use crate::digest::Blake3Digest;
use crate::id::{BuildId, ProductId};
use crate::install::fs::{EntryKind, Fs, FsError};
use crate::install::{
    InstallError, MAX_RECEIPT_LEN, Machine, ProductLock, RECEIPT_FILE, Receipt, build_in_use,
    read_limited,
};
use crate::launch::{EVIDENCE_FILES, LaunchError, ROOTS, RunningBuilds, read_evidence};
use crate::trust::{Trust, TrustError, TrustStore};

const BUILDS: &str = "builds";
const STAGING: &str = "staging";
const STAGING_OBJECTS: &str = "objects";
const STAGING_PARTS: &str = "parts";
const STAGING_BUILD: &str = "build";
const STAGING_DESCRIPTOR: &str = "descriptor.json";

/// Why uninstalling a product failed.
#[derive(Debug, Error)]
pub enum UninstallError {
    #[error("the product isn't installed in this Library")]
    NotInstalled,
    #[error("build {build} is running, so the product can't be uninstalled")]
    BuildInUse { build: BuildId },
    /// The folder doesn't have a valid receipt matching signed BuildMed
    /// evidence, so nothing was deleted.
    #[error(
        "{path:?} couldn't be verified as a managed product folder ({reason}); nothing was removed"
    )]
    Unverified { path: PathBuf, reason: String },
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error(transparent)]
    Trust(#[from] TrustError),
}

/// An entry that uninstall refused to delete or couldn't remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftBehind {
    pub path: PathBuf,
    pub reason: String,
}

/// What [`uninstall_product`] removed and left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uninstalled {
    pub product: ProductId,
    pub library: PathBuf,
    pub build: BuildId,
    /// Managed files deleted.
    pub removed_files: usize,
    /// `true` if `<Library>\<ProductId>\` itself was removed (empty after
    /// deleting managed files); `false` if unmanaged or locked items stay.
    pub folder_removed: bool,
    /// Unmanaged files, folders, links or locked items left untouched.
    pub left_behind: Vec<LeftBehind>,
    /// Non-fatal issues after removal (for example, updating the Hub index).
    pub warnings: Vec<String>,
}

/// What [`uninstall_all_products`] removed and left behind across all known
/// Libraries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoveAllReport {
    pub removed: Vec<Uninstalled>,
    pub left_behind: Vec<LeftBehind>,
    /// `true` if every managed product was removed cleanly and all files
    /// inside `state\index\` and `state\locks\` were cleared.
    pub state_cleared: bool,
}

/// Uninstalls `product` from `library` under `lock`, removing only verified,
/// managed files and updating the Hub index.
pub fn uninstall_product<F: Fs, T: TrustStore>(
    machine: &Machine<F>,
    trust: &Trust<T>,
    lock: &ProductLock,
    library: &Path,
    running: &[BuildId],
) -> Result<Uninstalled, UninstallError> {
    let product = lock.product();
    if let Some(build) = running.first() {
        return Err(UninstallError::BuildInUse {
            build: build.clone(),
        });
    }

    let fs = machine.fs();
    let lib = fs.open_path(library).map_err(install_at(library))?;
    let lib_canonical = fs.path_of(&lib).map_err(install_at(library))?;
    let product_path = lib_canonical.join(product.as_str());
    let product_dir = match fs.open_dir(&lib, product.as_str()) {
        Ok(dir) => dir,
        Err(FsError::NotFound) => return Err(UninstallError::NotInstalled),
        Err(e) => return Err(install_at(&product_path)(e)),
    };

    // 1. Verify receipt.json: must parse, name this product, and match this
    //    folder's canonical path and volume ID.
    let receipt = read_verified_receipt(fs, &product_dir, &product_path, product)?;
    let active_build = receipt.build().clone();
    if running.contains(&active_build) {
        return Err(UninstallError::BuildInUse {
            build: active_build,
        });
    }

    // 2. Verify the active build's `.hub\` signed evidence against Trust.
    //    Nothing has been deleted yet; any failure leaves the folder untouched.
    let builds_path = product_path.join(BUILDS);
    let builds = match fs.open_dir(&product_dir, BUILDS) {
        Ok(dir) => dir,
        Err(FsError::NotFound) => {
            return Err(UninstallError::Unverified {
                path: builds_path,
                reason: "the builds folder is missing".into(),
            });
        }
        Err(FsError::Unsafe) => {
            return Err(UninstallError::Unverified {
                path: builds_path,
                reason: "the builds folder is a link or not a directory".into(),
            });
        }
        Err(e) => return Err(install_at(&builds_path)(e)),
    };
    let active_path = builds_path.join(active_build.as_str());
    let active_dir = match fs.open_dir(&builds, active_build.as_str()) {
        Ok(dir) => dir,
        Err(FsError::NotFound) => {
            return Err(UninstallError::Unverified {
                path: active_path,
                reason: "the active build folder is missing".into(),
            });
        }
        Err(FsError::Unsafe) => {
            return Err(UninstallError::Unverified {
                path: active_path,
                reason: "the active build folder is a link or not a directory".into(),
            });
        }
        Err(FsError::InUse) => {
            return Err(UninstallError::BuildInUse {
                build: active_build,
            });
        }
        Err(e) => return Err(install_at(&active_path)(e)),
    };
    // Probe the active build for any open/mapped files or working directories
    // across users and hub restarts (#69) before deleting anything.
    match build_in_use(fs, &active_dir) {
        Ok(true) | Err(FsError::InUse) => {
            return Err(UninstallError::BuildInUse {
                build: active_build,
            });
        }
        Ok(false) => {}
        Err(e) => return Err(install_at(&active_path)(e)),
    }
    let active_descriptor = verify_build_dir(
        fs,
        trust,
        &active_dir,
        &active_path,
        product,
        &active_build,
        Some(receipt.descriptor()),
    )?;

    // Also probe every other managed build folder (old builds, `~old-*` from
    // `reactivate`, and `~trash-*` from #69 collection) BEFORE deleting a
    // single file, so a product with any build in use is refused whole.
    let mut build_entries = fs.list_strict(&builds).map_err(install_at(&builds_path))?;
    build_entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in &build_entries {
        if entry.name.eq_ignore_ascii_case(active_build.as_str()) || entry.kind != EntryKind::Dir {
            continue;
        }
        let Some(other_id) = parse_managed_build_id(&entry.name) else {
            continue;
        };
        let entry_path = builds_path.join(&entry.name);
        match fs.open_dir(&builds, &entry.name) {
            Ok(other_dir) => match build_in_use(fs, &other_dir) {
                Ok(true) | Err(FsError::InUse) => {
                    return Err(UninstallError::BuildInUse { build: other_id });
                }
                Ok(false) | Err(FsError::NotFound) => {}
                Err(e) => return Err(install_at(&entry_path)(e)),
            },
            Err(FsError::NotFound) => {}
            Err(FsError::InUse) => return Err(UninstallError::BuildInUse { build: other_id }),
            Err(e) => return Err(install_at(&entry_path)(e)),
        }
    }

    // 3. Verified and idle! Delete only managed files and empty dirs, never
    //    following reparse points or deleting unmanaged entries.
    let mut removed_files = 0usize;
    let mut left_behind = Vec::new();

    // 3a. Other build folders in `builds\` (e.g. old builds, `~old-*` and
    //     `~trash-*` leftovers): remove only those whose own `.hub\` evidence
    //     verifies for this product.
    for entry in build_entries {
        if entry.name.eq_ignore_ascii_case(active_build.as_str()) {
            continue;
        }
        let entry_path = builds_path.join(&entry.name);
        if entry.kind != EntryKind::Dir {
            left_behind.push(LeftBehind {
                path: entry_path,
                reason: "unmanaged entry in builds".into(),
            });
            continue;
        }
        let Some(other_id) = parse_managed_build_id(&entry.name) else {
            left_behind.push(LeftBehind {
                path: entry_path,
                reason: "unmanaged folder in builds".into(),
            });
            continue;
        };
        let other_dir = match fs.open_dir(&builds, &entry.name) {
            Ok(d) => d,
            Err(e) => {
                left_behind.push(LeftBehind {
                    path: entry_path,
                    reason: e.to_string(),
                });
                continue;
            }
        };
        let other_desc =
            match verify_build_dir(fs, trust, &other_dir, &entry_path, product, &other_id, None) {
                Ok(desc) => desc,
                Err(e) => {
                    left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: format!("unverified build folder ({e})"),
                    });
                    continue;
                }
            };
        let before_left = left_behind.len();
        let (removed, managed_failed) =
            remove_build_contents(fs, &other_dir, &entry_path, &other_desc, &mut left_behind);
        removed_files += removed;
        if !managed_failed {
            removed_files += remove_hub_evidence(fs, &other_dir, &entry_path, &mut left_behind);
        }
        drop(other_dir);
        remove_empty_or_record(
            fs,
            &builds,
            &entry.name,
            &entry_path,
            before_left,
            &mut left_behind,
        );
    }

    // 3b. Active build: remove descriptor-listed files first, keeping `.hub\`
    //     and `receipt.json` intact if any managed file failed to delete (e.g.
    //     locked by another process) so a retry can still verify and finish.
    let before_active_left = left_behind.len();
    let (active_removed, active_managed_failed) = remove_build_contents(
        fs,
        &active_dir,
        &active_path,
        &active_descriptor,
        &mut left_behind,
    );
    removed_files += active_removed;
    if active_managed_failed {
        let first = left_behind
            .last()
            .map(|l| format!("{:?}: {}", l.path, l.reason))
            .unwrap_or_else(|| "a managed build file couldn't be removed".into());
        return Err(UninstallError::Install(InstallError::Io {
            path: active_path,
            message: format!("couldn't finish removing the active build ({first})"),
        }));
    }
    removed_files += remove_hub_evidence(fs, &active_dir, &active_path, &mut left_behind);
    drop(active_dir);
    remove_empty_or_record(
        fs,
        &builds,
        active_build.as_str(),
        &active_path,
        before_active_left,
        &mut left_behind,
    );

    // 3c. Staging folder (if present): remove verified staging contents only.
    match fs.open_dir(&product_dir, STAGING) {
        Ok(staging_dir) => {
            let staging_path = product_path.join(STAGING);
            let before_staging_left = left_behind.len();
            removed_files +=
                remove_verified_staging(fs, &staging_dir, &staging_path, &mut left_behind);
            drop(staging_dir);
            remove_empty_or_record(
                fs,
                &product_dir,
                STAGING,
                &staging_path,
                before_staging_left,
                &mut left_behind,
            );
        }
        Err(FsError::NotFound) => {}
        Err(e) => left_behind.push(LeftBehind {
            path: product_path.join(STAGING),
            reason: e.to_string(),
        }),
    }

    // 3d. Remove receipt.json, temporary receipt files, empty `builds\`, and
    //     note any unexpected top-level entries inside the product folder.
    match fs.remove_file(&product_dir, RECEIPT_FILE) {
        Ok(()) => removed_files += 1,
        Err(FsError::NotFound) => {}
        Err(e) => return Err(install_at(&product_path.join(RECEIPT_FILE))(e)),
    }
    let temp_prefix = format!("{RECEIPT_FILE}~");
    match fs.list_strict(&product_dir) {
        Ok(mut entries) => {
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            for entry in entries {
                if entry.name == BUILDS || entry.name == STAGING {
                    continue;
                }
                let entry_path = product_path.join(&entry.name);
                if entry.kind == EntryKind::File && entry.name.starts_with(&temp_prefix) {
                    match fs.remove_file(&product_dir, &entry.name) {
                        Ok(()) => removed_files += 1,
                        Err(e) => left_behind.push(LeftBehind {
                            path: entry_path,
                            reason: e.to_string(),
                        }),
                    }
                } else {
                    left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: "unmanaged entry in product folder".into(),
                    });
                }
            }
        }
        Err(e) => left_behind.push(LeftBehind {
            path: product_path.clone(),
            reason: format!("couldn't list product folder: {e}"),
        }),
    }

    drop(builds);
    let builds_had_left = left_behind.iter().any(|l| l.path.starts_with(&builds_path));
    if let Err(e) = fs.remove_empty_dir(&product_dir, BUILDS)
        && !matches!(e, FsError::NotFound)
        && !builds_had_left
    {
        left_behind.push(LeftBehind {
            path: builds_path,
            reason: e.to_string(),
        });
    }
    drop(product_dir);

    let folder_removed = match fs.remove_empty_dir(&lib, product.as_str()) {
        Ok(()) | Err(FsError::NotFound) => true,
        Err(e) => {
            if left_behind.is_empty() {
                left_behind.push(LeftBehind {
                    path: product_path,
                    reason: e.to_string(),
                });
            }
            false
        }
    };

    // 4. Update the Hub index.
    let mut warnings = Vec::new();
    if let Err(e) = machine.remove_product_from_index(product) {
        warnings.push(format!("updating the Hub index: {e}"));
    }

    Ok(Uninstalled {
        product: product.clone(),
        library: lib_canonical,
        build: active_build,
        removed_files,
        folder_removed,
        left_behind,
        warnings,
    })
}

/// Removes every verified, managed product across all known Libraries (those
/// given to [`Machine`] plus any listed in `state\index\index.json`), calling
/// [`uninstall_product`] for each one.
///
/// Anything inaccessible, running, busy or unverified is left alone and
/// reported in [`RemoveAllReport::left_behind`]. When every managed product is
/// removed with no blockers or unavailable Libraries, plain files inside
/// `state\index\` and `state\locks\` are also removed, leaving both folders
/// empty (ADR 0004, `--remove-products`).
pub fn uninstall_all_products<F: Fs, T: TrustStore>(
    machine: &Machine<F>,
    trust: &Trust<T>,
    running: &RunningBuilds,
) -> Result<RemoveAllReport, UninstallError> {
    let mut report = RemoveAllReport::default();
    let mut libraries: Vec<PathBuf> = machine.libraries().to_vec();
    match machine.read_index_only() {
        Ok(Some(index)) => {
            for lib in index.libraries() {
                let path = PathBuf::from(lib);
                if !libraries.iter().any(|l| same_path(l, &path)) {
                    libraries.push(path);
                }
            }
        }
        Ok(None) => {}
        Err(e @ InstallError::State { .. }) => {
            // If `state\` itself is missing, there's nothing to lock or clear.
            return Err(UninstallError::Install(e));
        }
        Err(e) => {
            report.left_behind.push(LeftBehind {
                path: PathBuf::from("state/index/index.json"),
                reason: e.to_string(),
            });
            return Ok(report);
        }
    }

    let fs = machine.fs();
    let mut visited_canonical: Vec<PathBuf> = Vec::new();
    let mut had_blocker = false;

    for library in libraries {
        let lib_dir = match fs.open_path(&library) {
            Ok(dir) => dir,
            Err(FsError::NotFound) => continue,
            Err(e) => {
                had_blocker = true;
                report.left_behind.push(LeftBehind {
                    path: library,
                    reason: format!("Library couldn't be opened safely ({e})"),
                });
                continue;
            }
        };
        let canonical = match fs.path_of(&lib_dir) {
            Ok(p) => p,
            Err(e) => {
                had_blocker = true;
                report.left_behind.push(LeftBehind {
                    path: library,
                    reason: e.to_string(),
                });
                continue;
            }
        };
        if visited_canonical.iter().any(|p| same_path(p, &canonical)) {
            continue;
        }
        visited_canonical.push(canonical.clone());

        let mut entries = match fs.list_strict(&lib_dir) {
            Ok(entries) => entries,
            Err(e) => {
                had_blocker = true;
                report.left_behind.push(LeftBehind {
                    path: canonical,
                    reason: e.to_string(),
                });
                continue;
            }
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        drop(lib_dir);

        for entry in entries {
            let entry_path = canonical.join(&entry.name);
            if entry.kind != EntryKind::Dir {
                report.left_behind.push(LeftBehind {
                    path: entry_path,
                    reason: "not a managed product folder".into(),
                });
                continue;
            }
            let Ok(product) = ProductId::parse(&entry.name) else {
                report.left_behind.push(LeftBehind {
                    path: entry_path,
                    reason: "folder name isn't a BuildMed product ID".into(),
                });
                continue;
            };
            let lock = match machine.lock(&product) {
                Ok(lock) => lock,
                Err(e) => {
                    had_blocker = true;
                    report.left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: e.to_string(),
                    });
                    continue;
                }
            };
            let running_builds = running.builds(&lock);
            let outcome = uninstall_product(machine, trust, &lock, &canonical, &running_builds);
            drop(lock);
            match outcome {
                Ok(uninstalled) => {
                    report
                        .left_behind
                        .extend(uninstalled.left_behind.iter().cloned());
                    report.removed.push(uninstalled);
                }
                Err(UninstallError::NotInstalled) => {}
                Err(e) => {
                    had_blocker = true;
                    report.left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: e.to_string(),
                    });
                }
            }
        }
    }

    if !had_blocker {
        match machine.clear_state_files() {
            Ok(left) => {
                report.state_cleared = left.is_empty();
                for (path, reason) in left {
                    report.left_behind.push(LeftBehind { path, reason });
                }
            }
            Err(e) => {
                report.left_behind.push(LeftBehind {
                    path: PathBuf::from("state"),
                    reason: e.to_string(),
                });
            }
        }
    }

    Ok(report)
}

/// Reads and checks `receipt.json` directly through `product_dir`: must exist,
/// parse cleanly, name `product`, and match `product_dir`'s canonical path and
/// volume ID.
fn read_verified_receipt<F: Fs>(
    fs: &F,
    product_dir: &F::Dir,
    product_path: &Path,
    product: &ProductId,
) -> Result<Receipt, UninstallError> {
    let receipt_path = product_path.join(RECEIPT_FILE);
    let bytes = match fs.open_read(product_dir, RECEIPT_FILE) {
        Ok((file, _)) => read_limited(file, MAX_RECEIPT_LEN).map_err(|e| {
            UninstallError::Install(InstallError::Io {
                path: receipt_path.clone(),
                message: e.to_string(),
            })
        })?,
        Err(FsError::NotFound) => {
            return Err(UninstallError::Unverified {
                path: product_path.to_owned(),
                reason: "there is no receipt.json".into(),
            });
        }
        Err(FsError::Unsafe) => {
            return Err(UninstallError::Unverified {
                path: receipt_path,
                reason: "receipt.json is a link or not a plain file".into(),
            });
        }
        Err(e) => return Err(install_at(&receipt_path)(e)),
    };
    let receipt = Receipt::parse(&bytes).map_err(|e| UninstallError::Unverified {
        path: receipt_path.clone(),
        reason: format!("receipt.json is invalid: {e}"),
    })?;
    if receipt.product() != product {
        return Err(UninstallError::Unverified {
            path: receipt_path,
            reason: format!("receipt.json is for product {}", receipt.product()),
        });
    }
    let here = fs.path_of(product_dir).map_err(install_at(product_path))?;
    let volume = fs
        .volume_id(product_dir)
        .map_err(install_at(product_path))?;
    if here.to_str() != Some(receipt.path()) || volume != receipt.volume() {
        return Err(UninstallError::Unverified {
            path: product_path.to_owned(),
            reason: "receipt.json names a different folder or volume".into(),
        });
    }
    Ok(receipt)
}

/// Verifies a build folder's `.hub\` signed evidence via
/// [`Trust::verify_managed_evidence`] and checks its record matches `product`,
/// `build`, and (for the active build) `expected_descriptor`.
fn verify_build_dir<F: Fs, T: TrustStore>(
    fs: &F,
    trust: &Trust<T>,
    build_dir: &F::Dir,
    build_path: &Path,
    product: &ProductId,
    build: &BuildId,
    expected_descriptor: Option<Blake3Digest>,
) -> Result<BuildDescriptor, UninstallError> {
    let (evidence, descriptor_bytes) =
        read_evidence(fs, trust, build_dir, build_path).map_err(|e| match e {
            LaunchError::Trust(t) => UninstallError::Trust(t),
            other => UninstallError::Unverified {
                path: build_path.to_owned(),
                reason: other.to_string(),
            },
        })?;
    let verified = trust
        .verify_managed_evidence(&evidence, &descriptor_bytes)
        .map_err(|e| {
            if LaunchError::Trust(e.clone()).needs_repair() {
                UninstallError::Unverified {
                    path: build_path.to_owned(),
                    reason: e.to_string(),
                }
            } else {
                UninstallError::Trust(e)
            }
        })?;
    let record = verified.record();
    if record.product() != product {
        return Err(UninstallError::Unverified {
            path: build_path.to_owned(),
            reason: "signed record is for another product".into(),
        });
    }
    if !record
        .build_id()
        .as_str()
        .eq_ignore_ascii_case(build.as_str())
    {
        return Err(UninstallError::Unverified {
            path: build_path.to_owned(),
            reason: "signed record is for another build".into(),
        });
    }
    if let Some(expected) = expected_descriptor
        && record.descriptor().blake3() != expected
    {
        return Err(UninstallError::Unverified {
            path: build_path.to_owned(),
            reason: "signed record doesn't match the receipt's descriptor".into(),
        });
    }
    Ok(verified.descriptor().clone())
}

/// Removes only the files listed by `descriptor` (plain regular files via
/// `Fs::remove_file`) and the descriptor's subdirectories when empty
/// (`Fs::remove_empty_dir`). Any unexpected file, folder or reparse point is
/// left untouched and recorded in `left_behind`.
///
/// Returns `(removed_files, any_managed_file_failed)`.
fn remove_build_contents<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
    left_behind: &mut Vec<LeftBehind>,
) -> (usize, bool) {
    let mut folders: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    folders.entry(String::new()).or_default();
    for file in descriptor.files() {
        let segments: Vec<&str> = file.path().segments().collect();
        let mut parent = String::new();
        for (i, segment) in segments.iter().enumerate() {
            let last = i + 1 == segments.len();
            let entry = folders.entry(parent.clone()).or_default();
            if last {
                entry.1.insert((*segment).to_owned());
            } else {
                entry.0.insert((*segment).to_owned());
            }
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(segment);
        }
    }
    remove_descriptor_tree(fs, build_dir, build_path, "", &folders, true, left_behind)
}

fn remove_descriptor_tree<F: Fs>(
    fs: &F,
    dir: &F::Dir,
    dir_path: &Path,
    rel: &str,
    folders: &BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
    skip_hub: bool,
    left_behind: &mut Vec<LeftBehind>,
) -> (usize, bool) {
    let (expected_dirs, expected_files) = &folders[rel];
    let mut entries = match fs.list_strict(dir) {
        Ok(e) => e,
        Err(e) => {
            left_behind.push(LeftBehind {
                path: dir_path.to_owned(),
                reason: e.to_string(),
            });
            return (0, true);
        }
    };
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    let mut removed = 0usize;
    let mut managed_failed = false;

    for entry in entries {
        if skip_hub && rel.is_empty() && entry.name == HUB_FOLDER {
            continue;
        }
        let entry_path = dir_path.join(&entry.name);
        if expected_files.contains(&entry.name) {
            if entry.kind != EntryKind::File {
                left_behind.push(LeftBehind {
                    path: entry_path,
                    reason: "expected a managed file, found a link or folder".into(),
                });
                continue;
            }
            match fs.remove_file(dir, &entry.name) {
                Ok(()) | Err(FsError::NotFound) => removed += 1,
                Err(e) => {
                    managed_failed = true;
                    left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: e.to_string(),
                    });
                }
            }
        } else if expected_dirs.contains(&entry.name) {
            if entry.kind != EntryKind::Dir {
                left_behind.push(LeftBehind {
                    path: entry_path,
                    reason: "expected a managed folder, found a link or file".into(),
                });
                continue;
            }
            let child_dir = match fs.open_dir(dir, &entry.name) {
                Ok(d) => d,
                Err(e) => {
                    managed_failed = true;
                    left_behind.push(LeftBehind {
                        path: entry_path,
                        reason: e.to_string(),
                    });
                    continue;
                }
            };
            let child_rel = if rel.is_empty() {
                entry.name.clone()
            } else {
                format!("{rel}/{}", entry.name)
            };
            let before_child_left = left_behind.len();
            let (child_removed, child_failed) = remove_descriptor_tree(
                fs,
                &child_dir,
                &entry_path,
                &child_rel,
                folders,
                false,
                left_behind,
            );
            removed += child_removed;
            managed_failed |= child_failed;
            drop(child_dir);
            remove_empty_or_record(
                fs,
                dir,
                &entry.name,
                &entry_path,
                before_child_left,
                left_behind,
            );
        } else {
            left_behind.push(LeftBehind {
                path: entry_path,
                reason: "unmanaged entry in build folder".into(),
            });
        }
    }
    (removed, managed_failed)
}

/// Removes the verified `.hub\` evidence files and empty `.hub\roots\` and
/// `.hub\` folders, never deleting anything unexpected.
fn remove_hub_evidence<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    left_behind: &mut Vec<LeftBehind>,
) -> usize {
    let hub_path = build_path.join(HUB_FOLDER);
    let hub_dir = match fs.open_dir(build_dir, HUB_FOLDER) {
        Ok(d) => d,
        Err(FsError::NotFound) => return 0,
        Err(e) => {
            left_behind.push(LeftBehind {
                path: hub_path,
                reason: e.to_string(),
            });
            return 0;
        }
    };
    let mut removed = 0usize;
    let before_hub_left = left_behind.len();
    let roots_path = hub_path.join(ROOTS);
    match fs.open_dir(&hub_dir, ROOTS) {
        Ok(roots_dir) => {
            let before_roots_left = left_behind.len();
            match fs.list_strict(&roots_dir) {
                Ok(entries) => {
                    for entry in entries {
                        let path = roots_path.join(&entry.name);
                        if entry.kind == EntryKind::File && is_root_evidence_name(&entry.name) {
                            match fs.remove_file(&roots_dir, &entry.name) {
                                Ok(()) | Err(FsError::NotFound) => removed += 1,
                                Err(e) => left_behind.push(LeftBehind {
                                    path,
                                    reason: e.to_string(),
                                }),
                            }
                        } else {
                            left_behind.push(LeftBehind {
                                path,
                                reason: "unmanaged entry in .hub/roots".into(),
                            });
                        }
                    }
                }
                Err(e) => left_behind.push(LeftBehind {
                    path: roots_path.clone(),
                    reason: e.to_string(),
                }),
            }
            drop(roots_dir);
            remove_empty_or_record(
                fs,
                &hub_dir,
                ROOTS,
                &roots_path,
                before_roots_left,
                left_behind,
            );
        }
        Err(FsError::NotFound) => {}
        Err(e) => left_behind.push(LeftBehind {
            path: roots_path,
            reason: e.to_string(),
        }),
    }

    let allowed: HashSet<&str> = EVIDENCE_FILES.iter().map(|(n, _)| *n).collect();
    match fs.list_strict(&hub_dir) {
        Ok(entries) => {
            for entry in entries {
                if entry.name == ROOTS {
                    continue;
                }
                let path = hub_path.join(&entry.name);
                if entry.kind == EntryKind::File && allowed.contains(entry.name.as_str()) {
                    match fs.remove_file(&hub_dir, &entry.name) {
                        Ok(()) | Err(FsError::NotFound) => removed += 1,
                        Err(e) => left_behind.push(LeftBehind {
                            path,
                            reason: e.to_string(),
                        }),
                    }
                } else {
                    left_behind.push(LeftBehind {
                        path,
                        reason: "unmanaged entry in .hub".into(),
                    });
                }
            }
        }
        Err(e) => left_behind.push(LeftBehind {
            path: hub_path.clone(),
            reason: e.to_string(),
        }),
    }
    drop(hub_dir);
    remove_empty_or_record(
        fs,
        build_dir,
        HUB_FOLDER,
        &hub_path,
        before_hub_left,
        left_behind,
    );
    removed
}

fn is_root_evidence_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".json")
        .or_else(|| name.strip_suffix(".sig"))
    else {
        return false;
    };
    !stem.is_empty()
        && stem.bytes().all(|b| b.is_ascii_digit())
        && !stem.starts_with('0')
        && stem.len() <= 4
}

/// Removes verified staging subdirectories (`<descriptor BLAKE3>\`) inside
/// `staging\`, leaving anything unverified or non-plain untouched.
fn remove_verified_staging<F: Fs>(
    fs: &F,
    staging_dir: &F::Dir,
    staging_path: &Path,
    left_behind: &mut Vec<LeftBehind>,
) -> usize {
    let mut removed = 0usize;
    let mut entries = match fs.list_strict(staging_dir) {
        Ok(e) => e,
        Err(e) => {
            left_behind.push(LeftBehind {
                path: staging_path.to_owned(),
                reason: e.to_string(),
            });
            return 0;
        }
    };
    entries.sort_by(|a, b| a.name.cmp(&b.name));

    for entry in entries {
        let sub_path = staging_path.join(&entry.name);
        let Some(expected_digest) = Blake3Digest::parse_hex(&entry.name) else {
            left_behind.push(LeftBehind {
                path: sub_path,
                reason: "unmanaged entry in staging".into(),
            });
            continue;
        };
        if entry.kind != EntryKind::Dir {
            left_behind.push(LeftBehind {
                path: sub_path,
                reason: "unmanaged entry in staging".into(),
            });
            continue;
        }
        let sub_dir = match fs.open_dir(staging_dir, &entry.name) {
            Ok(d) => d,
            Err(e) => {
                left_behind.push(LeftBehind {
                    path: sub_path,
                    reason: e.to_string(),
                });
                continue;
            }
        };

        // Check `descriptor.json` matches the folder's BLAKE3 digest.
        let descriptor = fs
            .open_read(&sub_dir, STAGING_DESCRIPTOR)
            .ok()
            .and_then(|(file, _)| read_limited(file, MAX_DESCRIPTOR_LEN).ok())
            .filter(|bytes| {
                bytes.len() <= MAX_DESCRIPTOR_LEN
                    && Blake3Digest::from(*blake3::hash(bytes).as_bytes()) == expected_digest
            })
            .and_then(|bytes| BuildDescriptor::parse(&bytes).ok());

        if let Some(desc) = &descriptor {
            if let Ok(build_dir) = fs.open_dir(&sub_dir, STAGING_BUILD) {
                let (r, _) = remove_build_contents(
                    fs,
                    &build_dir,
                    &sub_path.join(STAGING_BUILD),
                    desc,
                    left_behind,
                );
                removed += r;
                drop(build_dir);
                let _ = fs.remove_empty_dir(&sub_dir, STAGING_BUILD);
            }
            if let Ok(objects_dir) = fs.open_dir(&sub_dir, STAGING_OBJECTS) {
                removed += remove_plain_files_in(
                    fs,
                    &objects_dir,
                    &sub_path.join(STAGING_OBJECTS),
                    left_behind,
                );
                drop(objects_dir);
                let _ = fs.remove_empty_dir(&sub_dir, STAGING_OBJECTS);
            }
            if let Ok(parts_dir) = fs.open_dir(&sub_dir, STAGING_PARTS) {
                removed += remove_plain_files_in(
                    fs,
                    &parts_dir,
                    &sub_path.join(STAGING_PARTS),
                    left_behind,
                );
                drop(parts_dir);
                let _ = fs.remove_empty_dir(&sub_dir, STAGING_PARTS);
            }
            if fs.remove_file(&sub_dir, STAGING_DESCRIPTOR).is_ok() {
                removed += 1;
            }
        } else {
            // No verified descriptor yet: only remove empty staging subdirs.
            for sub in [STAGING_BUILD, STAGING_OBJECTS, STAGING_PARTS] {
                let _ = fs.remove_empty_dir(&sub_dir, sub);
            }
        }
        drop(sub_dir);
        if fs.remove_empty_dir(staging_dir, &entry.name).is_err() {
            left_behind.push(LeftBehind {
                path: sub_path,
                reason: "unverified or non-empty staging folder".into(),
            });
        }
    }
    removed
}

fn remove_plain_files_in<F: Fs>(
    fs: &F,
    dir: &F::Dir,
    dir_path: &Path,
    left_behind: &mut Vec<LeftBehind>,
) -> usize {
    let mut removed = 0usize;
    match fs.list_strict(dir) {
        Ok(entries) => {
            for entry in entries {
                let path = dir_path.join(&entry.name);
                if entry.kind == EntryKind::File {
                    match fs.remove_file(dir, &entry.name) {
                        Ok(()) | Err(FsError::NotFound) => removed += 1,
                        Err(e) => left_behind.push(LeftBehind {
                            path,
                            reason: e.to_string(),
                        }),
                    }
                } else {
                    left_behind.push(LeftBehind {
                        path,
                        reason: "not a plain staging file".into(),
                    });
                }
            }
        }
        Err(e) => left_behind.push(LeftBehind {
            path: dir_path.to_owned(),
            reason: e.to_string(),
        }),
    }
    removed
}

/// Removes `name` in `parent` if empty; if removal fails (other than
/// `NotFound`) and no child failure was already recorded since `before_left`,
/// records the failure in `left_behind` so errors are never dropped silently.
fn remove_empty_or_record<F: Fs>(
    fs: &F,
    parent: &F::Dir,
    name: &str,
    path: &Path,
    before_left: usize,
    left_behind: &mut Vec<LeftBehind>,
) {
    if let Err(e) = fs.remove_empty_dir(parent, name)
        && !matches!(e, FsError::NotFound)
        && left_behind.len() == before_left
    {
        left_behind.push(LeftBehind {
            path: path.to_owned(),
            reason: e.to_string(),
        });
    }
}

/// Parses any managed build folder name inside `builds\`:
/// - a plain `<buildId>`,
/// - `~trash-<buildId>` (left when #69 build collection detached an old build),
/// - `~old-<buildId>-<pid>-<counter>` (left when [`Machine::reactivate`] moved
///   a same-ID build aside).
///
/// The folder's `.hub\` signed evidence is still verified cryptographically
/// against [`Trust::verify_managed_evidence`] before anything inside is removed.
fn parse_managed_build_id(name: &str) -> Option<BuildId> {
    if let Ok(id) = BuildId::parse(name) {
        return Some(id);
    }
    if let Some(rest) = name.strip_prefix("~trash-") {
        return BuildId::parse(rest)
            .ok()
            .or_else(|| parse_aside_build_id(rest));
    }
    parse_aside_build_id(name)
}

/// Parses a `~old-<buildId>-<pid>-<counter>` folder name left when
/// [`Machine::reactivate`] moved an old active build aside, so uninstall can
/// still cryptographically verify its `.hub\` evidence and clean it up.
fn parse_aside_build_id(name: &str) -> Option<BuildId> {
    let rest = name.strip_prefix("~old-")?;
    let (rest, counter) = rest.rsplit_once('-')?;
    let (build_str, pid) = rest.rsplit_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(counter) {
        return None;
    }
    BuildId::parse(build_str).ok()
}

fn install_at(path: &Path) -> impl Fn(FsError) -> UninstallError + '_ {
    move |e| match e {
        FsError::Unsafe => UninstallError::Install(InstallError::Unsafe {
            path: path.to_owned(),
        }),
        other => UninstallError::Install(InstallError::Io {
            path: path.to_owned(),
            message: other.to_string(),
        }),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\");
        let text = text.trim_end_matches('\\').to_owned();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    norm(a) == norm(b)
}
