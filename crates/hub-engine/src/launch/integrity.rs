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
//! **Pins (Windows):** every folder the descriptor implies is opened pinned
//! ([`Fs::open_dir_pinned`]: nobody can rename or delete it) before any of
//! its files is read, and every checked file is pinned (nobody can write,
//! replace or rename it). The handles come back as [`Pins`]: file pins are
//! released once the process has started, while folder pins stay in
//! [`Launched`](super::Launched) until the product exits. This prevents
//! renaming the pinned folders. Individual files can still be replaced
//! once their pins are released. Unix has no sharing modes, so each file
//! and its folders are closed after the check to stay within the process's
//! descriptor limit even on large builds.
//!
//! **Which error:** when several of these files fail, the one reported is the
//! first in the descriptor's order (the entry executable is checked before
//! all of them, so a change to it is reported first). After a failure, files
//! after it in that order are skipped (a read in progress stops at its next
//! buffer), and files before it are still checked.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::descriptor::{BuildDescriptor, FileEntry};
use crate::digest::Blake3Digest;
use crate::install::fs::{FileMeta, Fs};

use super::{LaunchError, at, io_at};
use crate::download::Cancel;

/// How much one worker reads at a time: large enough for BLAKE3's SIMD to
/// work on many chunks at once.
const READ_BUFFER: usize = 1024 * 1024;
/// The most files checked at once.
const MAX_WORKERS: usize = 8;

/// Whether a pinned handle protects anything on this platform.
const PINS_HOLD: bool = cfg!(windows);

/// The checked files' and folders' handles (Windows; empty on Unix).
/// File pins are held until the process has started; folder pins are returned
/// via [`Pins::into_folders`] so [`Launched`](super::Launched) can hold them
/// until the product exits.
pub(super) struct Pins<D> {
    folders: Vec<D>,
    _files: Vec<File>,
}

impl<D> Pins<D> {
    /// Drops the file pins and returns the pinned folder handles.
    pub(super) fn into_folders(self) -> Vec<D> {
        self.folders
    }
}

/// Checks every descriptor file but `skip` (the entry executable, checked
/// through its own pin) against the descriptor: its length, its Unix mode,
/// and its BLAKE3 unless it is `size-only`.
pub(super) fn verify_files<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
    skip: Option<&FileEntry>,
    cancel: &Cancel,
) -> Result<Pins<F::Dir>, LaunchError> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, MAX_WORKERS);
    verify_files_with(fs, build_dir, build_path, descriptor, skip, cancel, workers)
}

/// No failure yet.
const NONE_FAILED: usize = usize::MAX;

/// [`verify_files`] with at most `workers` readers.
fn verify_files_with<F: Fs>(
    fs: &F,
    build_dir: &F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
    skip: Option<&FileEntry>,
    cancel: &Cancel,
    workers: usize,
) -> Result<Pins<F::Dir>, LaunchError> {
    let folders = if PINS_HOLD {
        Some(pin_folders(fs, build_dir, build_path, descriptor)?)
    } else {
        None
    };
    // The work, largest first, keeping each file's index in the descriptor.
    let mut work: Vec<(usize, &FileEntry)> = descriptor
        .files()
        .iter()
        .enumerate()
        .filter(|(_, f)| skip.is_none_or(|s| f.path() != s.path()))
        .collect();
    work.sort_by_key(|(i, f)| (std::cmp::Reverse(checked_bytes(f)), *i));

    let next = AtomicUsize::new(0);
    // The lowest descriptor index that failed so far.
    let first_failed = AtomicUsize::new(NONE_FAILED);
    let errors: Mutex<Vec<(usize, LaunchError)>> = Mutex::new(Vec::new());
    let pinned: Mutex<Vec<File>> = Mutex::new(Vec::new());
    let check = Check {
        fs,
        build_dir,
        build_path,
        folders: folders.as_ref(),
    };
    let worker = || {
        let mut buffer = vec![0u8; READ_BUFFER];
        while let Some(&(index, entry)) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
            // A file after a failure in the descriptor's order can't be the
            // one reported.
            let wanted = || index < first_failed.load(Ordering::Relaxed) && !cancel.is_cancelled();
            if !wanted() {
                continue;
            }
            match check.one(entry, &mut buffer, &wanted) {
                Ok(Some(file)) => {
                    if PINS_HOLD {
                        pinned.lock().unwrap_or_else(|e| e.into_inner()).push(file);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    first_failed.fetch_min(index, Ordering::Relaxed);
                    errors
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((index, e));
                }
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..workers.clamp(1, work.len().max(1)) {
            // A thread the OS can't start means fewer readers, not a failure.
            if std::thread::Builder::new()
                .name("buildmed-launch-check".into())
                .spawn_scoped(scope, worker)
                .is_err()
            {
                break;
            }
        }
        worker();
    });

    // Some files weren't checked, so the build can't be called good.
    if cancel.is_cancelled() {
        return Err(LaunchError::Cancelled);
    }
    let errors = errors.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some((_, e)) = errors.into_iter().min_by_key(|(i, _)| *i) {
        return Err(e);
    }
    Ok(Pins {
        folders: folders
            .map(|f| f.into_values().filter_map(|f| f.dir.owned()).collect())
            .unwrap_or_default(),
        _files: pinned.into_inner().unwrap_or_else(|e| e.into_inner()),
    })
}

/// The bytes checking `entry` reads.
fn checked_bytes(entry: &FileEntry) -> u64 {
    if entry.size_only() { 0 } else { entry.length() }
}

/// Every folder the descriptor implies, opened pinned from the build's
/// handle, keyed by its path from the build root ("" for the root itself).
fn pin_folders<'a, F: Fs>(
    fs: &F,
    build_dir: &'a F::Dir,
    build_path: &Path,
    descriptor: &BuildDescriptor,
) -> Result<BTreeMap<String, Folder<'a, F::Dir>>, LaunchError> {
    let mut folders: BTreeMap<String, Folder<'a, F::Dir>> = BTreeMap::new();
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
            let dir = fs
                .open_dir_pinned(parent.dir.get(), segment)
                .map_err(at(&path))?;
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

struct Folder<'a, D> {
    dir: Handle<'a, D>,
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

    fn owned(self) -> Option<D> {
        match self {
            Handle::Borrowed(_) => None,
            Handle::Owned(d) => Some(d),
        }
    }
}

/// What every worker shares.
struct Check<'a, 'f, F: Fs> {
    fs: &'a F,
    build_dir: &'a F::Dir,
    build_path: &'a Path,
    /// The pinned folders (Windows); `None` opens each file's folders for it.
    folders: Option<&'a BTreeMap<String, Folder<'f, F::Dir>>>,
}

impl<F: Fs> Check<'_, '_, F> {
    /// Opens, pins and checks one file: `Ok(None)` if `wanted` turned false
    /// while it was read.
    fn one(
        &self,
        entry: &FileEntry,
        buffer: &mut [u8],
        wanted: &dyn Fn() -> bool,
    ) -> Result<Option<File>, LaunchError> {
        let segments: Vec<&str> = entry.path().segments().collect();
        let (name, parents) = segments.split_last().expect("a path has a segment");
        let (dir, folder_path) = match self.folders {
            Some(folders) => {
                let folder = &folders[&parents.join("/")];
                (Handle::Borrowed(folder.dir.get()), folder.path.clone())
            }
            None => {
                let mut path = self.build_path.to_owned();
                let mut dir = Handle::Borrowed(self.build_dir);
                for segment in parents {
                    path.push(segment);
                    let child = self.fs.open_dir(dir.get(), segment).map_err(at(&path))?;
                    dir = Handle::Owned(child);
                }
                (dir, path)
            }
        };
        let path = folder_path.join(name);
        let (file, meta) = self.fs.open_pinned(dir.get(), name).map_err(at(&path))?;
        let complete = check_file_while(&file, &meta, entry, &path, buffer, wanted)?;
        Ok(complete.then_some(file))
    }
}

/// The file's length, mode and (unless `size-only`) BLAKE3 against `entry`.
/// It stops early with `Ok(false)` once `wanted` is false.
pub(super) fn check_file_while(
    mut file: &File,
    meta: &FileMeta,
    entry: &FileEntry,
    path: &Path,
    buffer: &mut [u8],
    wanted: &dyn Fn() -> bool,
) -> Result<bool, LaunchError> {
    let tampered = || LaunchError::Tampered {
        path: path.to_owned(),
    };
    let mode = if entry.executable() { 0o755 } else { 0o644 };
    if meta.len != entry.length() || meta.mode.is_some_and(|m| m != mode) {
        return Err(tampered());
    }
    if entry.size_only() {
        return Ok(true);
    }
    let mut hasher = blake3::Hasher::new();
    let mut read = 0u64;
    // One byte past the length, so a file that grew since it was opened fails.
    let limit = entry.length().saturating_add(1);
    while read < limit {
        if !wanted() {
            return Ok(false);
        }
        let room = (limit - read).min(buffer.len() as u64) as usize;
        let n = match file.read(&mut buffer[..room]) {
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
    Ok(true)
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
            let digest = if len <= 4 * MIB {
                hash
            } else {
                blake3::hash(format!("{path}@{offset}").as_bytes())
            };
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

    /// Reads and hashes every file in `layout` bypassing Windows' file cache
    /// (`FILE_FLAG_NO_BUFFERING`), so the benchmark measures cold disk reads on
    /// Windows where `evict` is a no-op. Every file in `launch_check_throughput`
    /// is a multiple of 4 KiB.
    #[cfg(windows)]
    fn hash_unbuffered(root: &Path, layout: &[(String, u64, bool)], workers: usize) {
        use std::alloc::{Layout, alloc_zeroed, dealloc};
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_NO_BUFFERING;

        struct AlignedBuf(*mut u8, Layout);
        impl AlignedBuf {
            fn new(size: usize) -> Self {
                let layout = Layout::from_size_align(size, 4096).unwrap();
                // SAFETY: non-zero layout; zeroed so `&mut [u8]` is initialized.
                let ptr = unsafe { alloc_zeroed(layout) };
                assert!(!ptr.is_null());
                Self(ptr, layout)
            }
            fn as_mut_slice(&mut self) -> &mut [u8] {
                // SAFETY: exclusively borrowed, initialized for `self.1.size()` bytes.
                unsafe { std::slice::from_raw_parts_mut(self.0, self.1.size()) }
            }
        }
        impl Drop for AlignedBuf {
            fn drop(&mut self) {
                // SAFETY: matches `alloc_zeroed` in `new`.
                unsafe { dealloc(self.0, self.1) };
            }
        }

        let mut work: Vec<(&str, u64)> = layout.iter().map(|(p, l, _)| (p.as_str(), *l)).collect();
        work.sort_by_key(|(_, l)| std::cmp::Reverse(*l));
        let next = AtomicUsize::new(0);
        let worker = || {
            let mut buf = AlignedBuf::new(READ_BUFFER);
            let slice = buf.as_mut_slice();
            while let Some(&(rel, len)) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
                let mut f = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(FILE_FLAG_NO_BUFFERING)
                    .open(root.join(rel))
                    .unwrap();
                let mut hasher = blake3::Hasher::new();
                let mut read = 0u64;
                while read < len {
                    let n = f.read(slice).unwrap();
                    if n == 0 {
                        break;
                    }
                    hasher.update(&slice[..n]);
                    read += n as u64;
                }
                assert_eq!(read, len);
                let _ = hasher.finalize();
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..workers.clamp(1, work.len().max(1)) {
                std::thread::Builder::new()
                    .name("buildmed-bench-unbuffered".into())
                    .spawn_scoped(scope, worker)
                    .unwrap();
            }
            worker();
        });
    }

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
        // Created here, so the cleanup only ever removes what this run made.
        std::fs::create_dir(&root).unwrap();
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
        let pass_label = if cfg!(target_os = "linux") {
            "cold"
        } else {
            "cached"
        };
        for workers in [1, 2, 4, 8] {
            for (path, _, _) in &layout {
                evict(&root.join(path));
            }
            let t = Instant::now();
            verify_files_with(
                &OsFs,
                &dir,
                &root,
                &descriptor,
                None,
                &Cancel::default(),
                workers,
            )
            .unwrap();
            let s = t.elapsed().as_secs_f64();
            eprintln!(
                "{pass_label}, {workers} workers: {s:.2} s, {:.2} GiB/s",
                gib_total / s
            );
        }
        #[cfg(windows)]
        for workers in [1, 2, 4, 8] {
            let t = Instant::now();
            hash_unbuffered(&root, &layout, workers);
            let s = t.elapsed().as_secs_f64();
            eprintln!(
                "unbuffered (FILE_FLAG_NO_BUFFERING), {workers} workers: {s:.2} s, {:.2} GiB/s",
                gib_total / s
            );
        }
        // The launch path itself: the entry hashed through its pin, then the
        // rest in parallel, with the tree listed before and after.
        let entry = &descriptor.files()[0];
        let (exe_dir, exe_name) = layout[0].0.rsplit_once('/').unwrap();
        let mut exe_parent = OsFs.open_path(&root).unwrap();
        for segment in exe_dir.split('/') {
            exe_parent = OsFs.open_dir(&exe_parent, segment).unwrap();
        }
        for (label, cold) in [("cold", true), ("warm", false)] {
            if cold {
                for (path, _, _) in &layout {
                    evict(&root.join(path));
                }
            }
            let t = Instant::now();
            super::super::check_tree(&OsFs, &dir, &root, &descriptor).unwrap();
            let (file, meta) = OsFs.open_pinned(&exe_parent, exe_name).unwrap();
            let mut buffer = vec![0; READ_BUFFER];
            assert!(check_file_while(&file, &meta, entry, &root, &mut buffer, &|| true).unwrap());
            let pins = verify_files(
                &OsFs,
                &dir,
                &root,
                &descriptor,
                Some(entry),
                &Cancel::default(),
            )
            .unwrap();
            super::super::check_tree(&OsFs, &dir, &root, &descriptor).unwrap();
            let s = t.elapsed().as_secs_f64();
            drop((pins, file));
            eprintln!("launch path, {label}: {s:.2} s, {:.2} GiB/s", gib_total / s);
        }
    }
}
