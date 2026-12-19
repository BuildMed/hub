//! The build descriptor (ADR 0002, "Build descriptor"): immutable, addressed by
//! its digest, and listing every file of a build with its chunks.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use serde::Deserialize;

use crate::digest::Blake3Digest;
use crate::error::{DocumentError, Problem, Versioned, check_argument, invalid, parse_json};
use crate::path::{PathError, RelativePath, fold};
pub use crate::record::MAX_DESCRIPTOR_LEN;

/// The build descriptor schema version this hub reads.
pub const DESCRIPTOR_SCHEMA: u64 = 1;
/// The largest decoded chunk: FastCDC's 4 MiB maximum (ADR 0002). It bounds
/// what one chunk may decompress to.
pub const MAX_CHUNK_LEN: u64 = 4 * 1024 * 1024;
/// The most launch arguments a descriptor may give.
pub const MAX_ARGUMENTS: usize = 64;
/// The longest launch argument, in characters.
pub const MAX_ARGUMENT_LEN: usize = 1024;
/// The most distinct files and folders one descriptor may name. It bounds the
/// memory the collision check uses, far above a real build's count.
pub const MAX_NAMES: usize = 1_000_000;
/// The folder in every build that holds only signed evidence (ADR 0004).
pub const HUB_FOLDER: &str = ".hub";
/// Declared large media that may be marked `size-only` in any container mode.
pub const SIZE_ONLY_MEDIA: &[&str] = &["bk2", "mp4", "wem"];

/// How the product's containers are protected (ADR 0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerMode {
    /// Every file is fully hashed before every launch, apart from declared large media.
    FullHash,
    /// The product verifies its signed IoStore containers itself, so `.ucas`
    /// files may be checked by size before launch.
    IostoreRuntimeVerified,
}

/// How a stored chunk is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    Raw,
    Zstd,
}

/// One chunk of a file: what it is, not where it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRef {
    blake3: Blake3Digest,
    offset: u64,
    length: u64,
    codec: Codec,
    encoded_length: u64,
}

impl ChunkRef {
    /// A chunk at offset 0, for checking one stored object on its own.
    pub(crate) fn new(
        blake3: Blake3Digest,
        length: u64,
        codec: Codec,
        encoded_length: u64,
    ) -> Self {
        Self {
            blake3,
            offset: 0,
            length,
            codec,
            encoded_length,
        }
    }

    /// The BLAKE3 digest of the decoded chunk, which also keys the stored object.
    pub fn blake3(&self) -> Blake3Digest {
        self.blake3
    }

    /// Where the chunk starts in its file: the sum of the lengths before it.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The decoded length, from 1 to [`MAX_CHUNK_LEN`].
    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// The stored length: equal to `length` when raw, at most `length` when zstd.
    pub fn encoded_length(&self) -> u64 {
        self.encoded_length
    }
}

/// One file of a build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    path: RelativePath,
    length: u64,
    blake3: Blake3Digest,
    executable: bool,
    size_only: bool,
    chunks: Vec<ChunkRef>,
}

impl FileEntry {
    pub fn path(&self) -> &RelativePath {
        &self.path
    }

    /// The file's length, equal to the sum of its chunks' lengths.
    pub fn length(&self) -> u64 {
        self.length
    }

    /// The BLAKE3 digest of the whole file.
    pub fn blake3(&self) -> Blake3Digest {
        self.blake3
    }

    /// Whether the file gets the executable bit where the OS has one.
    pub fn executable(&self) -> bool {
        self.executable
    }

    /// Whether the pre-launch check may compare only its size (ADR 0004).
    pub fn size_only(&self) -> bool {
        self.size_only
    }

    /// The file's chunks in order; an empty file has none.
    pub fn chunks(&self) -> &[ChunkRef] {
        &self.chunks
    }
}

/// How to start the product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryPoint {
    executable: RelativePath,
    arguments: Vec<String>,
    working_directory: Option<RelativePath>,
}

impl EntryPoint {
    /// A fully hashed file listed in the descriptor.
    pub fn executable(&self) -> &RelativePath {
        &self.executable
    }

    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// A folder in the descriptor, or `None` for the build root.
    pub fn working_directory(&self) -> Option<&RelativePath> {
        self.working_directory.as_ref()
    }
}

/// A build descriptor whose every path, length and flag passed its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildDescriptor {
    container_mode: ContainerMode,
    entry: EntryPoint,
    files: Vec<FileEntry>,
    total_length: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDescriptor {
    schema: u64,
    container_mode: ContainerMode,
    entry: RawEntry,
    files: Vec<RawFile>,
}

impl Versioned for RawDescriptor {
    fn schema(&self) -> u64 {
        self.schema
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    executable: String,
    #[serde(default)]
    arguments: Vec<String>,
    #[serde(default)]
    working_directory: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    path: String,
    length: u64,
    blake3: String,
    #[serde(default)]
    executable: bool,
    #[serde(default)]
    size_only: bool,
    chunks: Vec<RawChunk>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChunk {
    blake3: String,
    length: u64,
    codec: Codec,
    encoded_length: u64,
}

impl BuildDescriptor {
    /// Parses and checks a build descriptor's bytes. Checking them against the
    /// release record's digest and size is the caller's job (#8).
    pub fn parse(bytes: &[u8]) -> Result<Self, DocumentError> {
        let raw: RawDescriptor = parse_json(bytes, MAX_DESCRIPTOR_LEN, DESCRIPTOR_SCHEMA)?;
        let mut names = Names::new(MAX_NAMES);
        let mut chunk_kinds = HashMap::new();
        let mut files = Vec::with_capacity(raw.files.len());
        let mut total_length = 0u64;
        for (i, file) in raw.files.into_iter().enumerate() {
            let file = check_file(file, i, raw.container_mode, &mut names, &mut chunk_kinds)?;
            total_length = total_length
                .checked_add(file.length)
                .ok_or_else(|| invalid(format!("files[{i}].length"), Problem::OutOfRange))?;
            files.push(file);
        }
        let entry = check_entry(raw.entry, &files, &names)?;
        Ok(Self {
            container_mode: raw.container_mode,
            entry,
            files,
            total_length,
        })
    }

    pub fn container_mode(&self) -> ContainerMode {
        self.container_mode
    }

    pub fn entry(&self) -> &EntryPoint {
        &self.entry
    }

    /// Every file of the build, in the descriptor's order.
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }

    /// The sum of every file's length.
    pub fn total_length(&self) -> u64 {
        self.total_length
    }
}

/// What one stored object is: its decoded length, codec and encoded length.
/// ADR 0002 makes an object's first encoding permanent, so one digest has one.
type ChunkKind = (u64, Codec, u64);

fn check_file(
    raw: RawFile,
    i: usize,
    mode: ContainerMode,
    names: &mut Names,
    chunk_kinds: &mut HashMap<Blake3Digest, ChunkKind>,
) -> Result<FileEntry, DocumentError> {
    let field = |name: &str| format!("files[{i}].{name}");
    let path = parse_build_path(&raw.path).map_err(|e| invalid(field("path"), e))?;
    names
        .add_file(&path)
        .map_err(|p| invalid(field("path"), p))?;
    let blake3 = Blake3Digest::parse_hex(&raw.blake3)
        .ok_or_else(|| invalid(field("blake3"), Problem::Digest))?;
    if raw.size_only && (raw.executable || !size_only_allowed(&path, mode)) {
        return Err(invalid(field("size_only"), Problem::SizeOnlyNotAllowed));
    }
    let mut chunks = Vec::with_capacity(raw.chunks.len());
    let mut offset = 0u64;
    for (j, chunk) in raw.chunks.into_iter().enumerate() {
        let field = |name: &str| format!("files[{i}].chunks[{j}].{name}");
        let blake3 = Blake3Digest::parse_hex(&chunk.blake3)
            .ok_or_else(|| invalid(field("blake3"), Problem::Digest))?;
        if chunk.length == 0 || chunk.length > MAX_CHUNK_LEN {
            return Err(invalid(field("length"), Problem::OutOfRange));
        }
        match chunk.codec {
            Codec::Raw if chunk.encoded_length != chunk.length => {
                return Err(invalid(field("encoded_length"), Problem::RawLength));
            }
            Codec::Zstd if chunk.encoded_length == 0 || chunk.encoded_length > chunk.length => {
                return Err(invalid(field("encoded_length"), Problem::ZstdLength));
            }
            _ => {}
        }
        let kind = (chunk.length, chunk.codec, chunk.encoded_length);
        if *chunk_kinds.entry(blake3).or_insert(kind) != kind {
            return Err(invalid(
                format!("files[{i}].chunks[{j}]"),
                Problem::ChunkMismatch,
            ));
        }
        chunks.push(ChunkRef {
            blake3,
            offset,
            length: chunk.length,
            codec: chunk.codec,
            encoded_length: chunk.encoded_length,
        });
        // Cannot overflow: each length is at most 4 MiB and the document at most 64 MiB.
        offset += chunk.length;
    }
    if offset != raw.length {
        return Err(invalid(
            format!("files[{i}]"),
            Problem::LengthMismatch {
                file: raw.length,
                chunks: offset,
            },
        ));
    }
    // Two publisher slips that staging's hashing (#11) would only catch later.
    match chunks.as_slice() {
        [] if blake3 != empty_digest() => {
            return Err(invalid(field("blake3"), Problem::EmptyFileDigest));
        }
        [only] if only.blake3 != blake3 => {
            return Err(invalid(field("blake3"), Problem::OneChunkDigest));
        }
        _ => {}
    }
    Ok(FileEntry {
        path,
        length: raw.length,
        blake3,
        executable: raw.executable,
        size_only: raw.size_only,
        chunks,
    })
}

fn check_entry(
    raw: RawEntry,
    files: &[FileEntry],
    names: &Names,
) -> Result<EntryPoint, DocumentError> {
    let executable =
        parse_build_path(&raw.executable).map_err(|e| invalid("entry.executable", e))?;
    let listed = files
        .iter()
        .find(|f| f.path == executable)
        .ok_or_else(|| invalid("entry.executable", Problem::NotListed))?;
    if listed.size_only {
        return Err(invalid("entry.executable", Problem::SizeOnlyNotAllowed));
    }
    if !listed.executable {
        return Err(invalid("entry.executable", Problem::NotExecutable));
    }
    if listed.length == 0 {
        return Err(invalid("entry.executable", Problem::EmptyFile));
    }
    if raw.arguments.len() > MAX_ARGUMENTS {
        return Err(invalid("entry.arguments", Problem::OutOfRange));
    }
    for (i, argument) in raw.arguments.iter().enumerate() {
        check_argument(&format!("entry.arguments[{i}]"), argument, MAX_ARGUMENT_LEN)?;
    }
    let working_directory = match raw.working_directory {
        None => None,
        Some(dir) => {
            let dir = parse_build_path(&dir).map_err(|e| invalid("entry.working_directory", e))?;
            if !names.is_folder(&dir) {
                return Err(invalid("entry.working_directory", Problem::NotAFolder));
            }
            Some(dir)
        }
    };
    Ok(EntryPoint {
        executable,
        arguments: raw.arguments,
        working_directory,
    })
}

/// BLAKE3 of no bytes, the only digest an empty file can have.
fn empty_digest() -> Blake3Digest {
    Blake3Digest::from(*blake3::hash(&[]).as_bytes())
}

/// A path inside a build: the ADR 0002 rules, and never under `.hub/`.
fn parse_build_path(raw: &str) -> Result<RelativePath, PathError> {
    let path = RelativePath::parse(raw)?;
    if path
        .segments()
        .next()
        .is_some_and(|first| fold(first) == HUB_FOLDER)
    {
        return Err(PathError::ReservedHubFolder);
    }
    Ok(path)
}

fn size_only_allowed(path: &RelativePath, mode: ContainerMode) -> bool {
    let name = path.segments().last().unwrap_or_default();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    !stem.is_empty()
        && (SIZE_ONLY_MEDIA.contains(&extension.as_str())
            || (extension == "ucas" && mode == ContainerMode::IostoreRuntimeVerified))
}

/// Every file and folder seen so far, as a tree of folded names, so two
/// spellings of one name on NTFS, APFS or casefolding ext4 are caught. Each
/// segment is folded once, so the work grows with the descriptor's size.
struct Names {
    /// (parent node, folded segment) to the node for that name.
    nodes: HashMap<(usize, String), Node>,
    next_id: usize,
    budget: usize,
}

struct Node {
    id: usize,
    spelling: String,
    is_file: bool,
}

/// The node every top-level name hangs from.
const ROOT: usize = 0;

impl Names {
    fn new(budget: usize) -> Self {
        Self {
            nodes: HashMap::new(),
            next_id: ROOT,
            budget,
        }
    }

    fn add_file(&mut self, path: &RelativePath) -> Result<(), Problem> {
        let full = path.as_str();
        let mut parent = ROOT;
        let mut end = 0;
        let count = path.segments().count();
        for (n, segment) in path.segments().enumerate() {
            end += segment.len();
            let is_file = n + 1 == count;
            match self.nodes.entry((parent, fold(segment))) {
                Entry::Occupied(seen) => {
                    let seen = seen.get();
                    if is_file || seen.is_file || seen.spelling != segment {
                        return Err(Problem::Collision(
                            full[..end - segment.len()].to_owned() + &seen.spelling,
                        ));
                    }
                    parent = seen.id;
                }
                Entry::Vacant(slot) => {
                    if self.next_id >= self.budget {
                        return Err(Problem::TooManyNames);
                    }
                    self.next_id += 1;
                    parent = self.next_id;
                    slot.insert(Node {
                        id: parent,
                        spelling: segment.to_owned(),
                        is_file,
                    });
                }
            }
            end += 1;
        }
        Ok(())
    }

    /// Whether `path` is a folder in the tree, spelled exactly as listed.
    fn is_folder(&self, path: &RelativePath) -> bool {
        let mut parent = ROOT;
        for segment in path.segments() {
            match self.nodes.get(&(parent, fold(segment))) {
                Some(node) if !node.is_file && node.spelling == segment => parent = node.id,
                _ => return false,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{DocumentError, Problem};
    use crate::path::PathError;
    use serde_json::{Value, json};

    const VECTOR: &[u8] = include_bytes!("../tests/vectors/build-descriptor.json");
    const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn with(edit: impl FnOnce(&mut Value)) -> Result<BuildDescriptor, DocumentError> {
        let mut value: Value = serde_json::from_slice(VECTOR).unwrap();
        edit(&mut value);
        BuildDescriptor::parse(&serde_json::to_vec(&value).unwrap())
    }

    fn problem(field: &str, edit: impl FnOnce(&mut Value)) -> Problem {
        match with(edit) {
            Err(DocumentError::Invalid { field: f, problem }) if f == field => problem,
            other => panic!("expected a problem with `{field}`, got {other:?}"),
        }
    }

    fn file(path: &str) -> Value {
        json!({ "path": path, "length": 1, "blake3": ZERO,
                "chunks": [{ "blake3": ZERO, "length": 1, "codec": "raw", "encoded_length": 1 }] })
    }

    fn push(v: &mut Value, f: Value) {
        v["files"].as_array_mut().unwrap().push(f);
    }

    #[test]
    fn rejects_an_unknown_schema_version() {
        assert_eq!(
            with(|v| v["schema"] = json!(7)).unwrap_err(),
            DocumentError::UnknownSchema(7)
        );
    }

    #[test]
    fn rejects_an_unknown_container_mode_or_codec() {
        assert!(matches!(
            with(|v| v["container_mode"] = json!("trust-me")),
            Err(DocumentError::Malformed(_))
        ));
        assert!(matches!(
            with(|v| v["files"][0]["chunks"][0]["codec"] = json!("lzma")),
            Err(DocumentError::Malformed(_))
        ));
    }

    #[test]
    fn rejects_a_storage_location_in_a_chunk() {
        let err = with(|v| v["files"][0]["chunks"][0]["url"] = json!("https://example.com/c"))
            .unwrap_err();
        assert!(matches!(err, DocumentError::Malformed(_)), "{err:?}");
    }

    #[test]
    fn rejects_an_oversized_descriptor_before_parsing() {
        let big = vec![b' '; MAX_DESCRIPTOR_LEN + 1];
        assert!(matches!(
            BuildDescriptor::parse(&big),
            Err(DocumentError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_chunk_lengths_that_do_not_add_up_to_the_file_length() {
        assert_eq!(
            problem("files[0]", |v| v["files"][0]["length"] = json!(1_310_721)),
            Problem::LengthMismatch {
                file: 1_310_721,
                chunks: 1_310_720
            }
        );
        assert_eq!(
            problem("files[2]", |v| v["files"][2]["length"] = json!(5)),
            Problem::LengthMismatch { file: 5, chunks: 0 }
        );
    }

    #[test]
    fn rejects_empty_and_oversized_chunks() {
        assert_eq!(
            problem("files[0].chunks[1].length", |v| {
                v["files"][0]["chunks"][1] =
                    json!({ "blake3": ZERO, "length": 0, "codec": "raw", "encoded_length": 0 })
            }),
            Problem::OutOfRange
        );
        let over = MAX_CHUNK_LEN + 1;
        assert_eq!(
            problem("files[0].chunks[0].length", |v| {
                v["files"][0]["length"] = json!(over + 262_144);
                v["files"][0]["chunks"][0] = json!({ "blake3": ZERO, "length": over, "codec": "raw", "encoded_length": over });
            }),
            Problem::OutOfRange
        );
    }

    #[test]
    fn rejects_encoded_lengths_inconsistent_with_the_codec() {
        assert_eq!(
            problem(
                "files[0].chunks[1].encoded_length",
                |v| v["files"][0]["chunks"][1]["encoded_length"] = json!(1)
            ),
            Problem::RawLength
        );
        for bad in [0, 1_048_577] {
            assert_eq!(
                problem(
                    "files[0].chunks[0].encoded_length",
                    |v| v["files"][0]["chunks"][0]["encoded_length"] = json!(bad)
                ),
                Problem::ZstdLength
            );
        }
    }

    #[test]
    fn checks_every_file_path_against_the_path_rules() {
        assert_eq!(
            problem("files[3].path", |v| push(v, file("Windows/../../evil.dll"))),
            Problem::Path(PathError::ParentSegment)
        );
        assert_eq!(
            problem("files[3].path", |v| push(v, file("C:evil.dll"))),
            Problem::Path(PathError::Drive)
        );
        assert_eq!(
            problem("files[3].path", |v| push(v, file("aux.dll"))),
            Problem::Path(PathError::ReservedName)
        );
    }

    #[test]
    fn rejects_files_under_the_reserved_hub_folder() {
        for path in [".hub/release.json", ".HUB/x", ".Hub/roots/1.json"] {
            assert_eq!(
                problem("files[3].path", |v| push(v, file(path))),
                Problem::Path(PathError::ReservedHubFolder),
                "{path}"
            );
        }
        assert!(with(|v| push(v, file("Windows/.hub/fine.txt"))).is_ok());
    }

    #[test]
    fn rejects_paths_that_collide_after_case_folding_and_normalisation() {
        let collides = |path: &str| problem("files[3].path", |v| push(v, file(path)));
        let with_existing = Problem::Collision("Windows/HubTestApp.exe".into());
        assert_eq!(collides("Windows/HubTestApp.exe"), with_existing);
        assert_eq!(
            collides("WINDOWS/hubtestapp.EXE"),
            Problem::Collision("Windows".into())
        );
        assert_eq!(collides("Windows/HUBTESTAPP.exe"), with_existing);
        assert_eq!(collides("Windows/\u{ff28}ubTestApp.exe"), with_existing);
    }

    #[test]
    fn rejects_a_folder_spelled_two_ways() {
        assert_eq!(
            problem("files[3].path", |v| push(v, file("windows/Other.txt"))),
            Problem::Collision("Windows".into())
        );
    }

    #[test]
    fn rejects_a_file_that_is_also_a_folder() {
        assert_eq!(
            problem("files[3].path", |v| push(
                v,
                file("Windows/HubTestApp.exe/inner")
            )),
            Problem::Collision("Windows/HubTestApp.exe".into())
        );
        assert_eq!(
            problem("files[3].path", |v| push(v, file("windows"))),
            Problem::Collision("Windows".into())
        );
    }

    fn flagged(path: &str, flag: &str) -> Value {
        let mut f = file(path);
        f[flag] = json!(true);
        f
    }

    #[test]
    fn allows_size_only_on_declared_large_media() {
        for path in ["Movies/a.bk2", "Movies/b.MP4", "Audio/c.wem"] {
            assert!(
                with(|v| push(v, flagged(path, "size_only"))).is_ok(),
                "{path}"
            );
        }
    }

    #[test]
    fn allows_size_only_on_ucas_only_under_iostore_runtime_verified() {
        assert_eq!(
            problem("files[3].size_only", |v| push(
                v,
                flagged("Paks/global.ucas", "size_only")
            )),
            Problem::SizeOnlyNotAllowed
        );
        let verified = with(|v| {
            v["container_mode"] = json!("iostore-runtime-verified");
            push(v, flagged("Paks/global.ucas", "size_only"));
        });
        assert_eq!(
            verified.unwrap().container_mode(),
            ContainerMode::IostoreRuntimeVerified
        );
    }

    #[test]
    fn refuses_size_only_on_everything_else() {
        for path in [
            "Paks/a.pak",
            "Paks/a.utoc",
            "Paks/a.sig",
            "a.dll",
            "a.ini",
            "bk2",
            "a.bk2.exe",
            "a.ucas.txt",
        ] {
            assert_eq!(
                problem("files[3].size_only", |v| {
                    v["container_mode"] = json!("iostore-runtime-verified");
                    push(v, flagged(path, "size_only"));
                }),
                Problem::SizeOnlyNotAllowed,
                "{path}"
            );
        }
    }

    #[test]
    fn refuses_size_only_on_an_executable_file() {
        let mut f = flagged("Movies/a.bk2", "size_only");
        f["executable"] = json!(true);
        assert_eq!(
            problem("files[3].size_only", |v| push(v, f)),
            Problem::SizeOnlyNotAllowed
        );
    }

    #[test]
    fn checks_the_launch_path_against_the_path_rules() {
        let field = "entry.executable";
        assert_eq!(
            problem(field, |v| v["entry"]["executable"] =
                json!("C:\\Windows\\cmd.exe")),
            Problem::Path(PathError::Drive)
        );
        assert_eq!(
            problem(field, |v| v["entry"]["executable"] =
                json!("\\\\?\\C:\\x.exe")),
            Problem::Path(PathError::DeviceNamespace)
        );
        assert_eq!(
            problem(field, |v| v["entry"]["executable"] = json!("../x.exe")),
            Problem::Path(PathError::ParentSegment)
        );
    }

    #[test]
    fn the_launch_path_must_be_a_hashed_file_in_the_descriptor() {
        assert_eq!(
            problem("entry.executable", |v| v["entry"]["executable"] =
                json!("Windows/Other.exe")),
            Problem::NotListed
        );
        assert_eq!(
            problem("entry.executable", |v| v["entry"]["executable"] =
                json!("Windows")),
            Problem::NotListed
        );
        assert_eq!(
            problem("entry.executable", |v| v["entry"]["executable"] =
                json!("Windows/windows/HubTestApp.exe")),
            Problem::NotListed
        );
        assert_eq!(
            problem("entry.executable", |v| v["entry"]["executable"] =
                json!("Windows/Content/Movies/Intro.bk2")),
            Problem::SizeOnlyNotAllowed
        );
    }

    #[test]
    fn checks_the_working_directory_against_the_path_rules() {
        let field = "entry.working_directory";
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] =
                json!("\\\\server\\share")),
            Problem::Path(PathError::Unc)
        );
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] =
                json!("Windows/..")),
            Problem::Path(PathError::ParentSegment)
        );
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] = json!("/tmp")),
            Problem::Path(PathError::Absolute)
        );
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] = json!(".hub")),
            Problem::Path(PathError::ReservedHubFolder)
        );
    }

    #[test]
    fn the_working_directory_must_be_a_folder_in_the_descriptor() {
        let field = "entry.working_directory";
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] =
                json!("Elsewhere")),
            Problem::NotAFolder
        );
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] =
                json!("WINDOWS")),
            Problem::NotAFolder
        );
        assert_eq!(
            problem(field, |v| v["entry"]["working_directory"] =
                json!("Windows/HubTestApp.exe")),
            Problem::NotAFolder
        );
        let at_root = with(|v| {
            drop(
                v["entry"]
                    .as_object_mut()
                    .unwrap()
                    .remove("working_directory"),
            )
        })
        .unwrap();
        assert_eq!(at_root.entry().working_directory(), None);
    }

    #[test]
    fn rejects_launch_arguments_with_control_characters_or_too_many() {
        assert_eq!(
            problem("entry.arguments[0]", |v| v["entry"]["arguments"] =
                json!(["a\u{0}b"])),
            Problem::Text
        );
        let empty = with(|v| v["entry"]["arguments"] = json!(["", "-x"])).unwrap();
        assert_eq!(empty.entry().arguments(), ["", "-x"]);
        let many = vec!["x"; MAX_ARGUMENTS + 1];
        assert_eq!(
            problem("entry.arguments", |v| v["entry"]["arguments"] = json!(many)),
            Problem::OutOfRange
        );
    }

    #[test]
    fn rejects_duplicate_fields() {
        let doc = String::from_utf8(VECTOR.to_vec()).unwrap().replacen(
            "\"container_mode\": \"full-hash\",",
            "\"container_mode\": \"full-hash\", \"container_mode\": \"full-hash\",",
            1,
        );
        assert!(matches!(
            BuildDescriptor::parse(doc.as_bytes()),
            Err(DocumentError::Malformed(_))
        ));
    }

    #[test]
    fn one_chunk_digest_has_one_length_and_encoding() {
        let reused = "f9e8d7c6b5a4938271605f4e3d2c1b0af9e8d7c6b5a4938271605f4e3d2c1b0a";
        assert_eq!(
            problem(
                "files[1].chunks[0]",
                |v| v["files"][1]["chunks"][0]["blake3"] = json!(reused)
            ),
            Problem::ChunkMismatch
        );
        let mut same = file("Other.bin");
        same["length"] = json!(262_144);
        same["chunks"] = json!([{ "blake3": reused, "length": 262_144, "codec": "zstd", "encoded_length": 1000 }]);
        assert_eq!(
            problem("files[3].chunks[0]", |v| push(v, same)),
            Problem::ChunkMismatch
        );
        let mut identical = file("Copy.bin");
        identical["length"] = json!(262_144);
        identical["blake3"] = json!(reused);
        identical["chunks"] = json!([{ "blake3": reused, "length": 262_144, "codec": "raw", "encoded_length": 262_144 }]);
        assert!(with(|v| push(v, identical)).is_ok());
    }

    #[test]
    fn the_launch_file_must_be_marked_executable() {
        assert_eq!(
            problem("entry.executable", |v| v["files"][0]["executable"] =
                json!(false)),
            Problem::NotExecutable
        );
    }

    #[test]
    fn rejects_launch_arguments_with_bidi_controls() {
        assert_eq!(
            problem("entry.arguments[0]", |v| v["entry"]["arguments"] =
                json!(["a\u{2066}b"])),
            Problem::Text
        );
    }

    /// Every path the rules refuse is refused the same way as a file path, a
    /// launch path, a working directory and a product ID.
    #[test]
    fn every_entry_point_refuses_every_bad_path() {
        let cases = [
            ("/abs", PathError::Absolute),
            ("C:x", PathError::Drive),
            ("\\\\srv\\share", PathError::Unc),
            ("\\\\?\\C:\\x", PathError::DeviceNamespace),
            ("..", PathError::ParentSegment),
            ("con", PathError::ReservedName),
            ("nul.txt", PathError::ReservedName),
            ("ab:c", PathError::Colon),
            ("ab.", PathError::TrailingDotOrSpace),
            ("ab ", PathError::TrailingDotOrSpace),
            ("ab~1", PathError::ShortName),
            (".hu\u{ad}b", PathError::InvalidCharacter),
            ("a\\b", PathError::Backslash),
            ("e\u{301}", PathError::NotNormalized),
            ("a//b", PathError::EmptySegment),
            ("./a", PathError::DotSegment),
            ("a\u{ff0f}b", PathError::FoldsToSeparator),
        ];
        for (raw, expected) in cases {
            let err = Problem::Path(expected);
            assert_eq!(
                problem("files[3].path", |v| push(v, file(raw))),
                err,
                "file {raw:?}"
            );
            assert_eq!(
                problem("entry.executable", |v| v["entry"]["executable"] =
                    json!(raw)),
                err,
                "exe {raw:?}"
            );
            assert_eq!(
                problem(
                    "entry.working_directory",
                    |v| v["entry"]["working_directory"] = json!(raw)
                ),
                err,
                "dir {raw:?}"
            );
            assert_eq!(
                crate::id::ProductId::parse(raw),
                Err(crate::id::IdError::Path(expected)),
                "id {raw:?}"
            );
        }
    }

    #[test]
    fn parses_many_files_in_deep_folders() {
        let deep: String = vec!["abcdefg"; 125].join("/");
        let files: Vec<Value> = (0..50).map(|n| file(&format!("{deep}/{n}"))).collect();
        assert!(with(|v| v["files"].as_array_mut().unwrap().extend(files)).is_ok());
    }

    #[test]
    fn caps_the_names_one_descriptor_may_create() {
        let mut names = Names::new(3);
        assert!(
            names
                .add_file(&RelativePath::parse("a/b/c").unwrap())
                .is_ok()
        );
        assert!(
            names
                .add_file(&RelativePath::parse("a/b/d").unwrap())
                .is_err_and(|p| p == Problem::TooManyNames)
        );
        assert!(
            names
                .add_file(&RelativePath::parse("a/c").unwrap())
                .is_err()
        );
    }

    #[test]
    fn pins_the_wire_shape_of_nested_objects_and_enums() {
        // serde's derive would take a struct from an array and a unit variant from a map (#50).
        for (name, edit) in [
            (
                "entry as an array",
                Box::new(|v: &mut Value| {
                    v["entry"] = json!(["Windows/HubTestApp.exe", ["--launched-by-hub"], "Windows"])
                }) as Box<dyn FnOnce(&mut Value)>,
            ),
            (
                "a file as an array",
                Box::new(|v: &mut Value| {
                    v["files"][2] = json!([
                        "Windows/HOW-TO-PLAY.txt",
                        0,
                        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
                        false,
                        false,
                        []
                    ])
                }),
            ),
            (
                "a chunk as an array",
                Box::new(|v: &mut Value| {
                    v["files"][0]["chunks"][1] = json!([
                        "f9e8d7c6b5a4938271605f4e3d2c1b0af9e8d7c6b5a4938271605f4e3d2c1b0a",
                        262_144,
                        "raw",
                        262_144
                    ])
                }),
            ),
            (
                "a codec as a map",
                Box::new(|v: &mut Value| {
                    v["files"][0]["chunks"][1]["codec"] = json!({ "raw": null })
                }),
            ),
            (
                "a container mode as a map",
                Box::new(|v: &mut Value| v["container_mode"] = json!({ "full-hash": null })),
            ),
            (
                "the whole document as an array",
                Box::new(|v: &mut Value| {
                    *v = json!([1, "full-hash", v["entry"].clone(), v["files"].clone()])
                }),
            ),
        ] {
            assert!(
                matches!(with(edit), Err(DocumentError::Malformed(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_newer_schema_is_reported_even_when_its_shape_changed() {
        assert_eq!(
            with(|v| {
                v["schema"] = json!(2);
                v["entry"] = json!("moved");
                v["new_field"] = json!(true);
            })
            .unwrap_err(),
            DocumentError::UnknownSchema(2)
        );
        assert!(matches!(
            BuildDescriptor::parse(b"{\"schema\": 1, \"container_mode\": "),
            Err(DocumentError::Malformed(_))
        ));
    }

    #[test]
    fn an_empty_file_has_the_digest_of_no_bytes() {
        assert_eq!(
            problem("files[2].blake3", |v| v["files"][2]["blake3"] = json!(ZERO)),
            Problem::EmptyFileDigest
        );
    }

    #[test]
    fn a_one_chunk_file_has_its_chunks_digest() {
        let mut f = file("One.bin");
        f["blake3"] = json!("1111111111111111111111111111111111111111111111111111111111111111");
        assert_eq!(
            problem("files[3].blake3", |v| push(v, f)),
            Problem::OneChunkDigest
        );
    }

    #[test]
    fn refuses_an_empty_launch_file() {
        assert_eq!(
            problem("entry.executable", |v| {
                v["files"][2]["executable"] = json!(true);
                v["entry"]["executable"] = json!("Windows/HOW-TO-PLAY.txt");
            }),
            Problem::EmptyFile
        );
    }
}
