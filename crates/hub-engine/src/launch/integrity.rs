//! Checking every file of a build before it launches (#35; ADR 0004, "Before
//! every launch", step 3; ADR 0002, "Build descriptor").
//!
//! [`verify_files`] opens each file the descriptor lists, apart from the entry
//! executable (`verify_entry` in the parent module checks that one through its
//! own pin), folder by folder from the build's handle, and **pins** it
//! ([`Fs::open_pinned`]). It checks the length and, on Unix, the mode, then
//! fully hashes it with BLAKE3, unless the descriptor marks it `size-only`
//! (only declared media and, under `iostore-runtime-verified`, `.ucas`: the
//! descriptor's parser enforces ADR 0002's closed list). Files are checked in
//! parallel, the largest first, so one big file doesn't finish last.
//!
//! **Pins:** on Windows the handles are returned as [`Pins`] and held until
//! the process has started, so nobody can write, replace or rename a checked
//! file, nor a folder above one, in between. Unix has no sharing modes, so a
//! pin there would hold nothing; each file is closed once checked, which also
//! keeps a large build within the process's file-descriptor limit.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::descriptor::{BuildDescriptor, FileEntry};
use crate::digest::Blake3Digest;
use crate::install::fs::{FileMeta, Fs};

use super::{LaunchError, at, io_at};

/// How much one worker reads at a time: large enough for BLAKE3's SIMD to
/// work on many chunks at once.
const READ_BUFFER: usize = 1024 * 1024;
/// The most files checked at once. Reading is mostly bound by the disk, and
/// past this, more readers only add seeks.
const MAX_WORKERS: usize = 8;

/// The checked files' handles, held until the product has started (Windows).
#[derive(Debug, Default)]
pub(super) struct Pins(#[allow(dead_code)] Vec<File>);

/// Whether a pinned handle protects anything on this platform.
const PINS_HOLD: bool = cfg!(windows);

/// Checks every descriptor file but `skip` (the entry executable, checked
/// through its own pin) against
/// the descriptor: its length, its Unix mode, and its BLAKE3 unless it is
/// `size-only`. The first mismatch in the descriptor's order is returned.
pub(super) fn verify_files<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
    skip: Option<&FileEntry>,
) -> Result<Pins, LaunchError> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_WORKERS);
    verify_files_with(fs, build_dir, build_path, descriptor, skip, workers)
}

/// [`verify_files`] with `workers` readers.
fn verify_files_with<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
    skip: Option<&FileEntry>,
    workers: usize,
) -> Result<Pins, LaunchError> {
    let folders = open_folders(fs, build_dir, build_path, descriptor)?;
    // The work, largest first, keeping each file's index in the descriptor.
    let mut work: Vec<(usize, &FileEntry)> = descriptor
        .files()
        .iter()
        .enumerate()
        .filter(|(_, f)| skip.is_none_or(|s| f.path() != s.path()))
        .collect();
    work.sort_by_key(|(i, f)| (std::cmp::Reverse(checked_bytes(f)), *i));

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let errors: Mutex<Vec<(usize, LaunchError)>> = Mutex::new(Vec::new());
    let pins: Mutex<Vec<File>> = Mutex::new(Vec::new());
    let workers = workers.clamp(1, work.len().max(1));
    let worker = || {
        let mut buffer = vec![0u8; READ_BUFFER];
        while !failed.load(Ordering::Relaxed) {
            let Some(&(index, entry)) = work.get(next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            match verify_one(fs, &folders, build_path, entry, &mut buffer) {
                Ok(file) => {
                    if PINS_HOLD {
                        pins.lock().unwrap_or_else(|e| e.into_inner()).push(file);
                    }
                }
                Err(e) => {
                    failed.store(true, Ordering::Relaxed);
                    errors
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((index, e));
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            scope.spawn(worker);
        }
        worker();
    });

    let mut errors = errors.into_inner().unwrap_or_else(|e| e.into_inner());
    errors.sort_by_key(|(i, _)| *i);
    match errors.into_iter().next() {
        Some((_, e)) => Err(e),
        None => Ok(Pins(pins.into_inner().unwrap_or_else(|e| e.into_inner()))),
    }
}

/// The bytes checking `entry` reads.
fn checked_bytes(entry: &FileEntry) -> u64 {
    if entry.size_only() { 0 } else { entry.length() }
}

/// Every folder the descriptor implies, opened from the build's handle and
/// keyed by its path from the build root ("" for the root itself).
fn open_folders<'a, F: Fs>(
    fs: &F,
    build_dir: &'a F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
) -> Result<BTreeMap<String, Folder<'a, F>>, LaunchError> {
    let mut folders: BTreeMap<String, Folder<'a, F>> = BTreeMap::new();
    folders.insert(
        String::new(),
        Folder {
            dir: Handle::Borrowed(build_dir),
            path: build_path.to_owned(),
        },
    );
    for file in descriptor.files() {
        let segments: Vec<&str> = file.path().segments().collect();
        let mut rel = String::new();
        for segment in &segments[..segments.len() - 1] {
            let parent_rel = rel.clone();
            if !rel.is_empty() {
                rel.push('/');
            }
            rel.push_str(segment);
            if folders.contains_key(&rel) {
                continue;
            }
            let parent = &folders[&parent_rel];
            let path = parent.path.join(segment);
            let dir = fs.open_dir(parent.dir.get(), segment).map_err(at(&path))?;
            folders.insert(
                rel.clone(),
                Folder {
                    dir: Handle::Owned(dir),
                    path,
                },
            );
        }
    }
    Ok(folders)
}

struct Folder<'a, F: Fs> {
    dir: Handle<'a, F::Dir>,
    path: PathBuf,
}

enum Handle<'a, D> {
    Borrowed(&'a D),
    Owned(D),
}

impl<D> Handle<'_, D> {
    fn get(&self) -> &D {
        match self {
            Handle::Borrowed(d) => d,
            Handle::Owned(d) => d,
        }
    }
}

/// Opens, pins and checks one file.
fn verify_one<F: Fs>(
    fs: &F,
    folders: &BTreeMap<String, Folder<'_, F>>,
    build_path: &Path,
    entry: &FileEntry,
    buffer: &mut [u8],
) -> Result<File, LaunchError> {
    let segments: Vec<&str> = entry.path().segments().collect();
    let (name, parents) = segments.split_last().expect("a path has a segment");
    let folder = &folders[&parents.join("/")];
    let path = folder.path.join(name);
    debug_assert!(path.starts_with(build_path));
    let (file, meta) = fs.open_pinned(folder.dir.get(), name).map_err(at(&path))?;
    check_file(&file, &meta, entry, &path, buffer)?;
    Ok(file)
}

/// The file's length, mode and (unless `size-only`) BLAKE3 against `entry`.
pub(super) fn check_file(
    file: &File,
    meta: &FileMeta,
    entry: &FileEntry,
    path: &Path,
    buffer: &mut [u8],
) -> Result<(), LaunchError> {
    let tampered = || LaunchError::Tampered {
        path: path.to_owned(),
    };
    let mode = if entry.executable() { 0o755 } else { 0o644 };
    if meta.len != entry.length() || meta.mode.is_some_and(|m| m != mode) {
        return Err(tampered());
    }
    if entry.size_only() {
        return Ok(());
    }
    let mut hasher = blake3::Hasher::new();
    let mut read = 0u64;
    // One byte past the length, so a file that grew since it was opened fails.
    let mut limited = file.take(entry.length().saturating_add(1));
    loop {
        let n = match limited.read(buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_at(path)(e)),
        };
        hasher.update(&buffer[..n]);
        read += n as u64;
    }
    if read != entry.length() || Blake3Digest::from(*hasher.finalize().as_bytes()) != entry.blake3()
    {
        return Err(tampered());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::*;
    use crate::install::fs::OsFs;

    const MIB: u64 = 1024 * 1024;

    /// Writes `len` pseudo-random bytes made from `label` to `path` with
    /// `mode`, and returns their BLAKE3.
    fn write_file(path: &Path, label: &str, len: u64, mode: u32) -> blake3::Hash {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut out = std::fs::File::create(path).unwrap();
        let mut source = blake3::Hasher::new()
            .update(label.as_bytes())
            .finalize_xof();
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; MIB as usize];
        let mut left = len;
        while left > 0 {
            let n = left.min(MIB) as usize;
            source.fill(&mut buffer[..n]);
            hasher.update(&buffer[..n]);
            std::io::Write::write_all(&mut out, &buffer[..n]).unwrap();
            left -= n as u64;
        }
        out.sync_all().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
        hasher.finalize()
    }

    /// A descriptor entry for a file of `len` bytes, cut into 4 MiB chunks
    /// with made-up digests (launching never reads the chunks).
    fn entry(path: &str, len: u64, hash: blake3::Hash, executable: bool) -> serde_json::Value {
        let mut chunks = Vec::new();
        let mut offset = 0;
        while offset < len {
            let n = (len - offset).min(4 * MIB);
            let digest = blake3::hash(format!("{path}@{offset}").as_bytes());
            chunks.push(json!({
                "blake3": digest.to_hex().to_string(),
                "length": n,
                "codec": "raw",
                "encoded_length": n,
            }));
            offset += n;
        }
        let mut v = json!({
            "path": path,
            "length": len,
            "blake3": hash.to_hex().to_string(),
            "chunks": chunks,
        });
        if executable {
            v["executable"] = json!(true);
        }
        v
    }

    /// Asks the kernel to forget the file's cached pages, so the next read
    /// comes from the disk.
    #[cfg(target_os = "linux")]
    fn evict(path: &Path) {
        use std::os::unix::io::AsRawFd;
        let f = std::fs::File::open(path).unwrap();
        // SAFETY: an open descriptor; the call only drops clean cached pages.
        unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    }

    #[cfg(not(target_os = "linux"))]
    fn evict(_path: &Path) {}

    /// The launch check's throughput on a synthetic MedSim-sized build:
    /// `BUILDMED_BENCH_GIB` GiB (default 4) in about a thousand files per GiB,
    /// under `BUILDMED_BENCH_DIR` (it must be on a real disk, not a tmpfs).
    /// The build is deleted afterwards.
    ///
    /// `BUILDMED_BENCH_DIR=/path cargo test -p hub-engine --lib --release -- --ignored --nocapture launch_check_throughput`
    #[test]
    #[ignore = "writes several GB; run by hand"]
    fn launch_check_throughput() {
        let base = PathBuf::from(std::env::var("BUILDMED_BENCH_DIR").expect("BUILDMED_BENCH_DIR"));
        let gib: u64 = std::env::var("BUILDMED_BENCH_GIB")
            .ok()
            .map_or(4, |v| v.parse().unwrap());
        let root = base.join(format!("buildmed-bench-{}", std::process::id()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        // Per GiB: one 512 MiB pak, eight 32 MiB paks and a thousand 256 KiB
        // files (shaders, configs, small assets).
        let mut layout: Vec<(String, u64, bool)> =
            vec![("Binaries/Win64/MedSim.exe".into(), 96 * MIB, true)];
        for g in 0..gib {
            layout.push((format!("Content/Paks/big-{g}.pak"), 512 * MIB, false));
            for i in 0..8 {
                layout.push((format!("Content/Paks/mid-{g}-{i}.pak"), 32 * MIB, false));
            }
            for i in 0..1000 {
                layout.push((
                    format!("Content/Small/{g}/{}/f{i}.uasset", i % 20),
                    256 * 1024,
                    false,
                ));
            }
        }
        let started = Instant::now();
        let mut files = Vec::new();
        let mut total = 0;
        for (path, len, exe) in &layout {
            let hash = write_file(
                &root.join(path),
                path,
                *len,
                if *exe { 0o755 } else { 0o644 },
            );
            files.push(entry(path, *len, hash, *exe));
            total += len;
        }
        eprintln!(
            "wrote {} files, {:.2} GiB, in {:.1?}",
            layout.len(),
            total as f64 / (1024.0 * MIB as f64),
            started.elapsed()
        );
        let descriptor = BuildDescriptor::parse(
            &serde_json::to_vec(&json!({
                "schema": 1,
                "container_mode": "full-hash",
                "entry": { "executable": layout[0].0 },
                "files": files,
            }))
            .unwrap(),
        )
        .unwrap();
        let dir = OsFs.open_path(&root).unwrap();

        let gib_total = total as f64 / (1024.0 * MIB as f64);
        for workers in [1, 2, 4, 8] {
            for (path, _, _) in &layout {
                evict(&root.join(path));
            }
            let t = Instant::now();
            verify_files_with(&OsFs, &dir, &root, &descriptor, None, workers).unwrap();
            let s = t.elapsed().as_secs_f64();
            eprintln!(
                "cold, {workers} workers: {s:.2} s, {:.2} GiB/s",
                gib_total / s
            );
        }
        let t = Instant::now();
        verify_files(&OsFs, &dir, &root, &descriptor, None).unwrap();
        let s = t.elapsed().as_secs_f64();
        eprintln!(
            "warm, default workers: {s:.2} s, {:.2} GiB/s",
            gib_total / s
        );
    }
}
