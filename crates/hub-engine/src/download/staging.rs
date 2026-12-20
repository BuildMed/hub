//! A build's staging folder (ADR 0004, "Library and product folders"):
//!
//! ```text
//! <staging>\<descriptor BLAKE3>\
//!   descriptor.json   the build descriptor's exact bytes
//!   objects\          partly fetched objects, to resume with a range
//!   parts\<n>         file n of the descriptor while it is assembled
//!   build\            finished files, each checked whole, at their paths
//! ```
//!
//! Staging is in the Library, which any local user can write to, so nothing
//! in it is trusted. The files themselves are the resume journal: every run
//! re-hashes what is there and keeps only what matches the descriptor.
//! Links are never followed: a link or reparse point at one of the folders
//! above is refused, and one inside `build\` is removed, never written
//! through. These checks are made by path, so a local user racing the engine
//! could still swap a folder between check and use; ADR 0004's handle-based
//! traversal for the Library comes with #12 (and #54 for trust state).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::DownloadError;
use super::chunk::{Expect, check};
use crate::descriptor::{BuildDescriptor, ChunkRef, FileEntry};
use crate::digest::Blake3Digest;

pub(crate) const DESCRIPTOR_FILE: &str = "descriptor.json";
const OBJECTS: &str = "objects";
const PARTS: &str = "parts";
pub(crate) const BUILD: &str = "build";

/// Where one copy of a chunk goes: file `file` of the descriptor, at `offset`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Target {
    pub file: usize,
    pub offset: u64,
}

/// One object to fetch, and every place its decoded bytes go.
#[derive(Debug, Clone)]
pub(crate) struct Job {
    pub chunk: ChunkRef,
    pub targets: Vec<Target>,
}

/// What a run still has to do, from what staging already holds.
#[derive(Debug)]
pub(crate) struct Plan {
    /// Objects to fetch, in order of first use.
    pub jobs: Vec<Job>,
    /// Descriptor indices of the files not yet finished in `build\`.
    pub unfinished: Vec<usize>,
    /// Bytes of the build already in place and checked.
    pub done_bytes: u64,
}

pub(crate) struct Staging {
    dir: PathBuf,
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> DownloadError + '_ {
    move |e| DownloadError::Io {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

fn unsafe_at(path: &Path) -> DownloadError {
    DownloadError::UnsafeStaging {
        path: path.to_owned(),
    }
}

/// A symlink, junction, mount point or any other reparse point.
fn is_link(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        m.file_type().is_symlink() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        m.file_type().is_symlink()
    }
}

/// Makes sure `path` is a real folder, creating it if it is missing.
fn ensure_dir(path: &Path) -> Result<(), DownloadError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !is_link(&m) => Ok(()),
        Ok(_) => Err(unsafe_at(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(io_error(path))?;
            match fs::symlink_metadata(path) {
                Ok(m) if m.is_dir() && !is_link(&m) => Ok(()),
                _ => Err(unsafe_at(path)),
            }
        }
        Err(e) => Err(io_error(path)(e)),
    }
}

/// The entry at `path` if it is a plain file; `None` if nothing is there.
/// Anything else (a link, a folder) is removed, never followed.
fn plain_file(path: &Path) -> Result<Option<Metadata>, DownloadError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !is_link(&m) => Ok(Some(m)),
        Ok(m) => {
            remove_entry(path, &m)?;
            Ok(None)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(path)(e)),
    }
}

/// Removes an entry without following it.
fn remove_entry(path: &Path, m: &Metadata) -> Result<(), DownloadError> {
    let result = if is_link(m) {
        // A directory symlink or junction on Windows is removed as a folder.
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    } else if m.is_dir() {
        // Handle-based since Rust 1.58.1 (CVE-2022-21658): never follows links.
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(io_error(path))
}

/// Creates a new file at `path`, replacing whatever entry was there without
/// following it.
fn create_fresh(path: &Path) -> Result<File, DownloadError> {
    if let Ok(m) = fs::symlink_metadata(path) {
        remove_entry(path, &m)?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_error(path))
}

/// The BLAKE3 digest of a plain file, if it is exactly `length` bytes long.
fn hash_file(path: &Path, length: u64) -> Result<Option<Blake3Digest>, DownloadError> {
    let Some(m) = plain_file(path)? else {
        return Ok(None);
    };
    if m.len() != length {
        return Ok(None);
    }
    let file = File::open(path).map_err(io_error(path))?;
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(file.take(length.saturating_add(1)))
        .map_err(io_error(path))?;
    let digest = Blake3Digest::from(*hasher.finalize().as_bytes());
    // The file may have changed length since it was measured.
    let m = fs::symlink_metadata(path).map_err(io_error(path))?;
    Ok((m.len() == length).then_some(digest))
}

impl Staging {
    /// Opens (creating as needed) the staging folder for one descriptor.
    pub(crate) fn open(root: &Path, descriptor: Blake3Digest) -> Result<Self, DownloadError> {
        ensure_dir(root)?;
        let dir = root.join(descriptor.to_string());
        ensure_dir(&dir)?;
        for sub in [OBJECTS, PARTS, BUILD] {
            ensure_dir(&dir.join(sub))?;
        }
        Ok(Self { dir })
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn build_root(&self) -> PathBuf {
        self.dir.join(BUILD)
    }

    fn part(&self, file: usize) -> PathBuf {
        self.dir.join(PARTS).join(file.to_string())
    }

    fn final_path(&self, entry: &FileEntry) -> PathBuf {
        let mut path = self.build_root();
        path.extend(entry.path().segments());
        path
    }

    fn partial(&self, name: &str) -> PathBuf {
        self.dir.join(OBJECTS).join(name)
    }

    /// The saved descriptor, if it is still exactly the expected bytes.
    pub(crate) fn read_descriptor(
        &self,
        expect: &Expect,
    ) -> Result<Option<Vec<u8>>, DownloadError> {
        let path = self.dir.join(DESCRIPTOR_FILE);
        if plain_file(&path)?.is_none() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        File::open(&path)
            .and_then(|f| {
                f.take(expect.stored_len().saturating_add(1))
                    .read_to_end(&mut bytes)
            })
            .map_err(io_error(&path))?;
        Ok(check(expect, bytes).ok())
    }

    pub(crate) fn write_descriptor(&self, bytes: &[u8]) -> Result<(), DownloadError> {
        let tmp = self.dir.join(format!("{DESCRIPTOR_FILE}.tmp"));
        let path = self.dir.join(DESCRIPTOR_FILE);
        let mut file = create_fresh(&tmp)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(io_error(&tmp))?;
        drop(file);
        if let Ok(m) = fs::symlink_metadata(&path) {
            remove_entry(&path, &m)?;
        }
        fs::rename(&tmp, &path).map_err(io_error(&path))
    }

    /// What was saved of a partly fetched object, if it is a usable prefix length.
    pub(crate) fn load_partial(&self, name: &str, limit: u64) -> Result<Vec<u8>, DownloadError> {
        let path = self.partial(name);
        let Some(m) = plain_file(&path)? else {
            return Ok(Vec::new());
        };
        if m.len() >= limit {
            self.drop_partial(name)?;
            return Ok(Vec::new());
        }
        let mut bytes = Vec::new();
        File::open(&path)
            .and_then(|f| f.take(limit).read_to_end(&mut bytes))
            .map_err(io_error(&path))?;
        Ok(bytes)
    }

    pub(crate) fn save_partial(&self, name: &str, bytes: &[u8]) -> Result<(), DownloadError> {
        let path = self.partial(name);
        if bytes.is_empty() {
            return self.drop_partial(name);
        }
        let mut file = create_fresh(&path)?;
        file.write_all(bytes).map_err(io_error(&path))
    }

    pub(crate) fn drop_partial(&self, name: &str) -> Result<(), DownloadError> {
        let path = self.partial(name);
        match fs::symlink_metadata(&path) {
            Ok(m) => remove_entry(&path, &m),
            Err(_) => Ok(()),
        }
    }

    /// Checks what staging holds against the descriptor, keeps what matches,
    /// copies chunks it already holds to where else they are needed, and
    /// returns what is left to fetch.
    ///
    /// Nothing an earlier run left is ever written to: it may be a hard link
    /// to a file elsewhere (an installed build's, say). Each unfinished file
    /// is assembled in a new part file; the verified pieces of the old part,
    /// or of a finished file that no longer checks out, are copied into it,
    /// and the old name is then removed, which never touches another link.
    pub(crate) fn plan(&self, descriptor: &BuildDescriptor) -> Result<Plan, DownloadError> {
        let all: Vec<usize> = (0..descriptor.files().len()).collect();
        self.plan_subset(descriptor, &all, HashMap::new())
    }

    /// Like [`Staging::plan`], but stages only the descriptor indices in
    /// `subset` (used by Repair, #21). For any file in `subset`, verified
    /// chunks from an existing read-only `File` handle in `existing` (e.g. a
    /// damaged installed file opened through `Fs::open_read`) are copied into
    /// the fresh part file so only corrupted or missing chunks are refetched.
    /// Existing handles are only read, never written to or removed.
    pub(crate) fn plan_subset(
        &self,
        descriptor: &BuildDescriptor,
        subset: &[usize],
        mut existing: HashMap<usize, File>,
    ) -> Result<Plan, DownloadError> {
        self.remove_extras(descriptor)?;
        let files = descriptor.files();
        let mut done_bytes = 0u64;
        let mut unfinished = Vec::new();
        let mut damaged = HashMap::new();
        for &i in subset {
            let entry = &files[i];
            let path = self.final_path(entry);
            let digest = hash_file(&path, entry.length())?;
            if digest == Some(entry.blake3()) && mode_ok(&path, entry.executable()) {
                done_bytes += entry.length();
                continue;
            }
            if plain_file(&path)?.is_some() {
                damaged.insert(i, path);
            }
            unfinished.push(i);
        }
        self.remove_stale_parts(&unfinished)?;

        // For each chunk still needed: where it is already good, and where it isn't.
        struct Need {
            chunk: ChunkRef,
            good: Option<Target>,
            missing: Vec<Target>,
        }
        let mut needs: Vec<Need> = Vec::new();
        let mut by_digest: HashMap<Blake3Digest, usize> = HashMap::new();
        let mut buf = Vec::new();
        for &i in &unfinished {
            let entry = &files[i];
            let part = self.part(i);
            let old = self.dir.join(PARTS).join(format!("{i}.old"));
            // The earlier part, else the damaged finished file, becomes `old`.
            if plain_file(&part)?.is_some() {
                fs::rename(&part, &old).map_err(io_error(&part))?;
                if let Some(path) = damaged.remove(&i) {
                    fs::remove_file(&path).map_err(io_error(&path))?;
                }
            } else if let Some(path) = damaged.remove(&i) {
                fs::rename(&path, &old).map_err(io_error(&path))?;
            }
            let mut previous = match plain_file(&old)? {
                Some(_) => Some(File::open(&old).map_err(io_error(&old))?),
                None => None,
            };
            let mut installed = existing.remove(&i);
            let mut fresh = create_fresh(&part)?;
            fresh.set_len(entry.length()).map_err(io_error(&part))?;
            for chunk in entry.chunks() {
                let target = Target {
                    file: i,
                    offset: chunk.offset(),
                };
                buf.resize(chunk.length() as usize, 0);
                // Check the interrupted part first, then the installed file
                // (read-only) to salvage intact chunks from a damaged file.
                let read_good = |file: &mut Option<File>, buf: &mut [u8]| {
                    file.as_mut().is_some_and(|f| {
                        f.seek(SeekFrom::Start(chunk.offset()))
                            .and_then(|_| f.read_exact(buf))
                            .is_ok()
                            && Blake3Digest::from(*blake3::hash(buf).as_bytes()) == chunk.blake3()
                    })
                };
                let good =
                    read_good(&mut previous, &mut buf) || read_good(&mut installed, &mut buf);
                if good {
                    fresh
                        .seek(SeekFrom::Start(chunk.offset()))
                        .and_then(|_| fresh.write_all(&buf))
                        .map_err(io_error(&part))?;
                }
                let n = *by_digest.entry(chunk.blake3()).or_insert_with(|| {
                    needs.push(Need {
                        chunk: chunk.clone(),
                        good: None,
                        missing: Vec::new(),
                    });
                    needs.len() - 1
                });
                if good {
                    done_bytes += chunk.length();
                    needs[n].good.get_or_insert(target);
                } else {
                    needs[n].missing.push(target);
                }
            }
            drop(previous);
            drop(installed);
            if let Ok(m) = fs::symlink_metadata(&old) {
                remove_entry(&old, &m)?;
            }
        }

        let mut jobs = Vec::new();
        for need in needs {
            if need.missing.is_empty() {
                continue;
            }
            if let Some(good) = need.good {
                // Already held elsewhere in this build: copy it, checked again.
                let bytes = self.read_region(good, &need.chunk)?;
                if Blake3Digest::from(*blake3::hash(&bytes).as_bytes()) == need.chunk.blake3() {
                    self.write_chunk(&need.missing, &bytes)?;
                    done_bytes += need.chunk.length() * need.missing.len() as u64;
                    continue;
                }
            }
            jobs.push(Job {
                chunk: need.chunk,
                targets: need.missing,
            });
        }
        Ok(Plan {
            jobs,
            unfinished,
            done_bytes,
        })
    }

    fn read_region(&self, at: Target, chunk: &ChunkRef) -> Result<Vec<u8>, DownloadError> {
        let path = self.part(at.file);
        let mut bytes = vec![0; chunk.length() as usize];
        let mut file = File::open(&path).map_err(io_error(&path))?;
        file.seek(SeekFrom::Start(at.offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(io_error(&path))?;
        Ok(bytes)
    }

    /// Writes a checked chunk's decoded bytes to each of its targets.
    pub(crate) fn write_chunk(
        &self,
        targets: &[Target],
        bytes: &[u8],
    ) -> Result<(), DownloadError> {
        for t in targets {
            let path = self.part(t.file);
            if plain_file(&path)?.is_none() {
                return Err(unsafe_at(&path));
            }
            let mut file = OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(io_error(&path))?;
            file.seek(SeekFrom::Start(t.offset))
                .and_then(|_| file.write_all(bytes))
                .map_err(io_error(&path))?;
        }
        Ok(())
    }

    /// Checks each assembled file whole and moves it to its path in `build\`.
    pub(crate) fn finish(
        &self,
        descriptor: &BuildDescriptor,
        unfinished: &[usize],
    ) -> Result<(), DownloadError> {
        for &i in unfinished {
            let entry = &descriptor.files()[i];
            let part = self.part(i);
            if hash_file(&part, entry.length())? != Some(entry.blake3()) {
                let _ = fs::remove_file(&part);
                return Err(DownloadError::FileMismatch {
                    path: entry.path().to_string(),
                });
            }
            // Write access: Windows' FlushFileBuffers needs it.
            let file = OpenOptions::new()
                .write(true)
                .open(&part)
                .map_err(io_error(&part))?;
            set_executable(&file, entry.executable()).map_err(io_error(&part))?;
            file.sync_all().map_err(io_error(&part))?;
            drop(file);
            let mut parent = self.build_root();
            let segments: Vec<&str> = entry.path().segments().collect();
            for segment in &segments[..segments.len() - 1] {
                parent.push(segment);
                ensure_dir(&parent)?;
            }
            let path = parent.join(segments[segments.len() - 1]);
            if let Ok(m) = fs::symlink_metadata(&path) {
                remove_entry(&path, &m)?;
            }
            fs::rename(&part, &path).map_err(io_error(&path))?;
        }
        // Partial objects are no longer needed.
        let objects = self.dir.join(OBJECTS);
        for entry in fs::read_dir(&objects).map_err(io_error(&objects))? {
            let entry = entry.map_err(io_error(&objects))?;
            let path = entry.path();
            let m = fs::symlink_metadata(&path).map_err(io_error(&path))?;
            remove_entry(&path, &m)?;
        }
        Ok(())
    }

    /// Removes every entry of `parts\` that isn't an unfinished file's part.
    fn remove_stale_parts(&self, unfinished: &[usize]) -> Result<(), DownloadError> {
        let keep: HashSet<String> = unfinished.iter().map(usize::to_string).collect();
        let parts = self.dir.join(PARTS);
        for entry in fs::read_dir(&parts).map_err(io_error(&parts))? {
            let entry = entry.map_err(io_error(&parts))?;
            let path = entry.path();
            let m = fs::symlink_metadata(&path).map_err(io_error(&path))?;
            let named = entry.file_name().to_str().is_some_and(|n| keep.contains(n));
            if !named || !m.is_file() || is_link(&m) {
                remove_entry(&path, &m)?;
            }
        }
        Ok(())
    }

    /// Removes everything under `build\` that the descriptor doesn't list,
    /// including any link, without following it.
    fn remove_extras(&self, descriptor: &BuildDescriptor) -> Result<(), DownloadError> {
        let mut files = HashSet::new();
        let mut dirs = HashSet::new();
        for entry in descriptor.files() {
            let path = entry.path().as_str();
            files.insert(path.to_owned());
            let mut end = 0;
            while let Some(i) = path[end..].find('/') {
                end += i;
                dirs.insert(path[..end].to_owned());
                end += 1;
            }
        }
        remove_extras_in(&self.build_root(), "", &files, &dirs)
    }
}

fn remove_extras_in(
    dir: &Path,
    prefix: &str,
    files: &HashSet<String>,
    dirs: &HashSet<String>,
) -> Result<(), DownloadError> {
    for entry in fs::read_dir(dir).map_err(io_error(dir))? {
        let entry = entry.map_err(io_error(dir))?;
        let path = entry.path();
        let m = fs::symlink_metadata(&path).map_err(io_error(&path))?;
        let rel = entry
            .file_name()
            .to_str()
            .map(|name| format!("{prefix}{name}"));
        let keep_dir = rel.as_ref().is_some_and(|r| dirs.contains(r));
        let keep_file = rel.as_ref().is_some_and(|r| files.contains(r));
        if is_link(&m) {
            remove_entry(&path, &m)?;
        } else if m.is_dir() && keep_dir {
            remove_extras_in(&path, &format!("{}/", rel.unwrap()), files, dirs)?;
        } else if !(m.is_file() && keep_file) {
            remove_entry(&path, &m)?;
        }
    }
    Ok(())
}

/// Whether a finished file has the mode its descriptor entry asks for.
#[cfg(unix)]
fn mode_ok(path: &Path, executable: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let want = if executable { 0o755 } else { 0o644 };
    fs::symlink_metadata(path).is_ok_and(|m| m.permissions().mode() & 0o777 == want)
}

#[cfg(not(unix))]
fn mode_ok(_: &Path, _: bool) -> bool {
    true
}

#[cfg(unix)]
fn set_executable(file: &File, executable: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_executable(_: &File, _: bool) -> io::Result<()> {
    Ok(())
}
