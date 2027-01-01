//! A packaged build: the folder players get, and beside it what the product's
//! packaging step says of it.
//!
//! | File | What it holds |
//! |---|---|
//! | `<folder>\` | Only what a player needs |
//! | `<folder>.files.txt` | One line for each file: SHA-256, size and path, two spaces apart, sorted by path |
//! | `<folder>.build.json` | [`Facts`] |
//!
//! The folder must hold exactly the listed files. A stray or changed one means
//! that it isn't what was packaged.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use hub_publish::private::HomeFolder;
use hub_publish::{Listed, PublishError};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Error, refuse};

/// Products that start only with a pass, so a build must know the public keys
/// that sign one.
const CHECKED: [&str; 1] = ["medsim"];
/// The fewest keys such a build holds: the one in use and the next one.
const FEWEST_KEYS: usize = 2;
/// What the ID of a launch key made for tests has in it.
const TEST: &str = "test";
/// Either text file is far smaller.
const MAX_TEXT: u64 = 4 << 20;

/// A public key the program accepts launch passes from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchKey {
    pub id: String,
    pub public: String,
}

/// The launch keys that builds for one track must hold: the same file that
/// the packaging step was given.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchKeys {
    pub product: String,
    pub track: String,
    pub keys: Vec<LaunchKey>,
}

/// What the packaging step says of the build.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Facts {
    schema: u32,
    pub product: String,
    /// The track that is built into the program, such as
    /// `development/windows-x86_64`.
    pub track: String,
    keys: Vec<LaunchKey>,
    /// `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// The whole commit it was built from.
    pub commit: String,
    pub program: Program,
    /// For a product with the launch check.
    refusing_runs: Option<RefusingRuns>,
    /// For people.
    #[serde(rename = "toolchain")]
    _toolchain: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub path: String,
    sha256: String,
    size: u64,
}

/// The packaging step's starts of this very program without a good pass: one
/// with no answer, one for each launch key with a pass that it didn't sign, and
/// one with a pass from a test key. They need the system the product runs on,
/// so they can't be repeated here.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefusingRuns {
    program_sha256: String,
    runs: usize,
    /// How many of them ended as they must.
    refused: usize,
}

#[derive(Debug)]
pub struct Package {
    pub folder: PathBuf,
    pub facts: Facts,
    pub files: Listed,
    /// SHA-256 of the list and the facts, which name everything in it.
    digest: String,
}

impl Package {
    /// Reads the package at `folder` and checks everything it says of itself.
    /// `launch_keys` is what a product with the launch check must hold.
    pub fn open(folder: &Path, launch_keys: Option<&LaunchKeys>) -> Result<Self, Error> {
        let facts_path = beside(folder, ".build.json")?;
        let text = read_text(&facts_path)?;
        let facts: Facts = parse(&text, &facts_path)?;
        let list = read_text(&beside(folder, ".files.txt")?)?;
        let digest = Sha256::new()
            .chain_update(list.len().to_le_bytes())
            .chain_update(&list)
            .chain_update(&text)
            .finalize();
        let package = Self {
            folder: folder.to_owned(),
            files: parse_list(&list)?,
            digest: hex(&digest),
            facts,
        };
        package.check_facts(launch_keys)?;
        package.check_files()?;
        Ok(package)
    }

    /// `<version>-<short commit>`: the build ID, and what players see.
    pub fn id(&self) -> String {
        format!("{}-{}", self.facts.version, &self.facts.commit[..7])
    }

    /// What tells this package from every other, one made again from the same
    /// commit included.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn size(&self) -> (usize, u64) {
        (self.files.len(), self.files.values().map(|f| f.1).sum())
    }

    fn check_facts(&self, launch_keys: Option<&LaunchKeys>) -> Result<(), Error> {
        let facts = &self.facts;
        if facts.schema != 1 {
            return Err(refuse!(
                "the build's facts are in form {}, and this tool reads form 1",
                facts.schema
            ));
        }
        let numbers: Vec<&str> = facts.version.split('.').collect();
        if numbers.len() != 3 || !numbers.iter().all(|n| n.parse::<u32>().is_ok()) {
            return Err(refuse!("{:?} isn't a version like 1.2.3", facts.version));
        }
        if !is_hex(&facts.commit, 40) {
            return Err(refuse!("{:?} isn't a whole commit ID", facts.commit));
        }
        let program = &facts.program;
        if self.files.get(&program.path) != Some(&(program.sha256.clone(), program.size)) {
            return Err(refuse!(
                "the facts describe another {} than the list of files",
                program.path
            ));
        }
        let is_test = |k: &&LaunchKey| k.id.to_ascii_lowercase().contains(TEST);
        if let Some(test) = facts.keys.iter().find(is_test) {
            return Err(refuse!(
                "the program accepts passes signed with the test key {}. It must never go out",
                test.id
            ));
        }
        if CHECKED.contains(&facts.product.as_str()) {
            let count = facts.keys.len();
            let distinct = |of: fn(&LaunchKey) -> &String| {
                facts.keys.iter().map(of).collect::<BTreeSet<_>>().len() == count
            };
            if count < FEWEST_KEYS || !distinct(|k| &k.id) || !distinct(|k| &k.public) {
                return Err(refuse!(
                    "the program needs at least {FEWEST_KEYS} launch keys, all different"
                ));
            }
            for key in &facts.keys {
                hub_keys::check_public(&key.id, &key.public)
                    .map_err(|e| refuse!("the launch key {:?} isn't one: {e}", key.id))?;
            }
            let shown = facts.refusing_runs.as_ref().is_some_and(|r| {
                r.program_sha256 == program.sha256 && r.runs == count + 2 && r.refused == r.runs
            });
            if !shown {
                return Err(refuse!(
                    "the facts don't show that this program refuses to start without a good pass"
                ));
            }
        }
        match launch_keys {
            Some(wanted) => {
                if wanted.keys.is_empty()
                    || (&wanted.product, &wanted.track, &wanted.keys)
                        != (&facts.product, &facts.track, &facts.keys)
                {
                    return Err(refuse!(
                        "the program holds other launch keys, or is for another product or track, \
                         than the file given with --launch-keys"
                    ));
                }
            }
            None if CHECKED.contains(&facts.product.as_str()) => {
                return Err(refuse!(
                    "{} starts only with a launch pass, so name the file of its launch keys with \
                     --launch-keys",
                    facts.product
                ));
            }
            None => {}
        }
        Ok(())
    }

    /// Checks that the folder holds the listed files, unchanged, and no other.
    fn check_files(&self) -> Result<(), Error> {
        let mut found = walk(&self.folder)?;
        for (path, (sha256, size)) in &self.files {
            let Some(file) = found.remove(path) else {
                return Err(refuse!("{path} is listed, but isn't in the folder"));
            };
            let (actual, length, home) =
                read(&file).map_err(|e| refuse!("{}: {e}", file.display()))?;
            if (&actual, &length) != (sha256, size) {
                return Err(refuse!("{path} isn't the file that was packaged"));
            }
            if let Some(at) = home {
                let file = path.clone();
                return Err(PublishError::HomeFolder { file, at }.into());
            }
        }
        if let Some(path) = found.keys().next() {
            return Err(refuse!("{path} is in the folder, but isn't listed"));
        }
        self.check_version_file()
    }

    /// The Hub Test App's program is the same in every version, and
    /// `version.txt` says which one it is. So the facts of one version beside
    /// the files of another would otherwise go unnoticed.
    fn check_version_file(&self) -> Result<(), Error> {
        if self.facts.product != "hub-test-app" {
            return Ok(());
        }
        let says = read_text(&self.folder.join("version.txt"))?;
        if says.trim() != self.facts.version {
            return Err(refuse!(
                "version.txt says {:?}, and the build's facts say {:?}",
                says.trim(),
                self.facts.version
            ));
        }
        Ok(())
    }
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `<folder><ending>`, beside the folder.
fn beside(folder: &Path, ending: &str) -> Result<PathBuf, Error> {
    let mut name: OsString = folder
        .file_name()
        .ok_or_else(|| refuse!("{} doesn't name a folder", folder.display()))?
        .to_owned();
    name.push(ending);
    Ok(folder.with_file_name(name))
}

fn read_text(path: &Path) -> Result<String, Error> {
    let failed = |e: io::Error| refuse!("{}: {e}", path.display());
    if fs::metadata(path).map_err(failed)?.len() > MAX_TEXT {
        return Err(refuse!("{} is too large", path.display()));
    }
    fs::read_to_string(path).map_err(failed)
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Error> {
    parse(&read_text(path)?, path)
}

fn parse<T: serde::de::DeserializeOwned>(text: &str, path: &Path) -> Result<T, Error> {
    serde_json::from_str(text).map_err(|e| refuse!("{}: {e}", path.display()))
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_list(text: &str) -> Result<Listed, Error> {
    let mut files = Listed::new();
    for line in text.lines() {
        let entry = line.split_once("  ").and_then(|(sha256, rest)| {
            let (size, path) = rest.split_once("  ")?;
            (is_hex(sha256, 64) && !path.is_empty()).then_some(())?;
            Some((path, sha256, size.parse().ok()?))
        });
        let Some((path, sha256, size)) = entry else {
            return Err(refuse!(
                "the list of files has a line that isn't one: {line:?}"
            ));
        };
        let twice = files.insert(path.to_owned(), (sha256.to_owned(), size));
        if twice.is_some() {
            return Err(refuse!("the list of files names {path} twice"));
        }
    }
    if files.is_empty() {
        return Err(refuse!("the list of files is empty"));
    }
    Ok(files)
}

/// Every file under `root` by its path with forward slashes. Links are
/// refused by `hub-publish`, and count as an unlisted file here.
fn walk(root: &Path) -> Result<BTreeMap<String, PathBuf>, Error> {
    let mut files = BTreeMap::new();
    let mut folders = vec![(root.to_owned(), String::new())];
    while let Some((folder, prefix)) = folders.pop() {
        let failed = |e: io::Error| refuse!("{}: {e}", folder.display());
        for entry in fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| refuse!("{} isn't named in Unicode", entry.path().display()))?;
            let path = format!("{prefix}{name}");
            if entry.file_type().map_err(failed)?.is_dir() {
                folders.push((entry.path(), format!("{path}/")));
            } else {
                files.insert(path, entry.path());
            }
        }
    }
    Ok(files)
}

/// The file's SHA-256, its length, and where it names a home folder if it does.
fn read(path: &Path) -> io::Result<(String, u64, Option<usize>)> {
    let mut reading = Reading::default();
    let length = io::copy(&mut File::open(path)?, &mut reading)?;
    let digest = hex(&reading.sha256.finalize());
    Ok((digest, length, reading.home.end()))
}

#[derive(Default)]
struct Reading {
    sha256: Sha256,
    home: HomeFolder,
}

impl io::Write for Reading {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.sha256.update(bytes);
        self.home.read(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
