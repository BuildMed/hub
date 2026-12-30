//! Activating a staged build and keeping the Hub index (#12; ADR 0004,
//! "Library and product folders" and "The Hub index"). Builds are published
//! and staged for real (#11), then activated through the `Fs` seam: the real
//! filesystem, or a wrapper around it that injects failures.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;

use common::publish::{Published, file, noise, publish, text};
use common::temp::TempDir;
use common::*;
use hub_engine::download::{
    FolderSource, ObjectKey, Options, Source, SourceError, StagedBuild, download_size, stage,
};
use hub_engine::id::{BuildId, ProductId};
use hub_engine::install::fs::{DirEntry, Durability, FileMeta, Fs, FsError, OsFs};
use hub_engine::install::{
    Activated, HubIndex, InstallError, KeptBecause, Machine, Receipt, SPACE_RESERVE, SkipReason,
};
use hub_engine::trust::{AcceptedRelease, Embedded, Trust};
use serde_json::json;

const PRODUCT: &str = "hub-test-app";

/// A machine's `state\` (made as setup would) and one Library, in a temp folder.
struct World {
    _tmp: TempDir,
    root: PathBuf,
    state: PathBuf,
    library: PathBuf,
}

impl World {
    fn new(label: &str) -> Self {
        let tmp = TempDir::new(label);
        // The walk from the volume root refuses links, and macOS's temp folder
        // sits behind one (`/var` -> `/private/var`).
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let state = root.join("state");
        std::fs::create_dir_all(state.join("index")).unwrap();
        std::fs::create_dir_all(state.join("locks")).unwrap();
        let library = root.join("Library");
        std::fs::create_dir_all(&library).unwrap();
        Self {
            _tmp: tmp,
            root,
            state,
            library,
        }
    }

    fn machine(&self) -> Machine {
        Machine::new(&self.state, vec![self.library.clone()])
    }

    fn machine_with<F: Fs>(&self, fs: F) -> Machine<F> {
        Machine::with_fs(fs, &self.state, vec![self.library.clone()])
    }

    fn product_dir(&self) -> PathBuf {
        self.library.join(PRODUCT)
    }

    fn build_dir(&self, build: &str) -> PathBuf {
        self.product_dir().join("builds").join(build)
    }

    fn receipt(&self) -> Receipt {
        Receipt::parse(&std::fs::read(self.product_dir().join("receipt.json")).unwrap()).unwrap()
    }

    /// Publishes `published` as build `build_id` and stages it in this Library.
    async fn stage(&self, published: &Published, build_id: &str) -> (StagedBuild, AcceptedRelease) {
        let source = self
            .root
            .join(format!("source-{build_id}-{}", published.descriptor_hex()));
        published.write_to(&source);
        let accepted = release(published, build_id);
        // As the hub will: under the product's lock, in the staging folder
        // the engine prepares.
        let machine = self.machine();
        let lock = machine.lock(&product()).unwrap();
        let staging = machine.prepare_staging(&lock, &self.library).unwrap();
        assert_eq!(staging, self.product_dir().join("staging"));
        let staged = stage(
            Arc::new(FolderSource::new(source)),
            &accepted,
            &staging,
            &Options::default(),
            None,
        )
        .await
        .unwrap();
        (staged, accepted)
    }
}

/// Signed evidence for `published` as build `build_id`, accepted by `Trust`.
fn release(published: &Published, build_id: &str) -> AcceptedRelease {
    let p = Publisher::new();
    let key = TestKey::new("release-1");
    let mut record = record_value(&key, 1, 1);
    record["descriptor"] = json!({
        "blake3": published.descriptor_hex(),
        "size": published.descriptor.len(),
    });
    record["build_id"] = json!(build_id);
    let evidence = p.evidence_with(&key, key_auth_json(1, 1, &key), record, 1, 1);
    let store = MemStore::default();
    let embedded = Embedded::parse(&p.embedded(1, &[], json!([]))).unwrap();
    Trust::new(embedded, &store)
        .accept(&common::test_track(), &evidence, NOW)
        .unwrap()
}

fn product() -> ProductId {
    ProductId::parse(PRODUCT).unwrap()
}

fn build(id: &str) -> BuildId {
    BuildId::parse(id).unwrap()
}

/// Version 1 of a small product: an executable, an unchanged data file, one
/// file v2 changes and one it removes.
fn v1() -> Published {
    publish(
        vec![
            file("app.exe", noise("exe", 40_000)),
            file("data/unchanged.txt", text("same in both ", 30_000)),
            file("data/greeting.txt", text("hello v1 ", 5_000)),
            file("data/removed-in-v2.txt", text("bye ", 1_000)),
        ],
        16 * 1024,
    )
}

fn v2() -> Published {
    publish(
        vec![
            file("app.exe", noise("exe", 40_000)),
            file("data/unchanged.txt", text("same in both ", 30_000)),
            file("data/greeting.txt", text("hello v2 ", 5_000)),
            file("data/added-in-v2.txt", text("new ", 2_000)),
        ],
        16 * 1024,
    )
}

fn assert_build(world: &World, build: &str, published: &Published) {
    let dir = world.build_dir(build);
    for f in &published.files {
        let path = dir.join(&f.path);
        assert_eq!(std::fs::read(&path).unwrap(), f.bytes, "{}", f.path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o777,
                if f.executable { 0o755 } else { 0o644 },
                "{}",
                f.path
            );
        }
    }
    // Nothing else but the evidence.
    let mut found = Vec::new();
    walk(&dir, "", &mut found);
    let mut expected: Vec<String> = published.files.iter().map(|f| f.path.clone()).collect();
    expected.extend(
        [
            ".hub/descriptor.json",
            ".hub/key-auth.json",
            ".hub/key-auth.sig",
            ".hub/release.json",
            ".hub/release.sig",
            ".hub/roots/1.json",
            ".hub/roots/1.sig",
        ]
        .map(String::from),
    );
    expected.sort();
    found.sort();
    assert_eq!(found, expected);
    assert_eq!(
        std::fs::read(dir.join(".hub/descriptor.json")).unwrap(),
        published.descriptor
    );
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), &format!("{name}/"), out);
        } else {
            out.push(name);
        }
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

fn links(path: &Path) -> u64 {
    let parent = OsFs.open_path(path.parent().unwrap()).unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    OsFs.open_read(&parent, name).unwrap().1.links
}

async fn activate_v1(world: &World, machine: &Machine<impl Fs>) -> Activated {
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap()
}

// ---- Activating ----

#[tokio::test]
async fn a_staged_build_becomes_active_with_its_evidence() {
    let world = World::new("install-first");
    let machine = world.machine();
    let done = activate_v1(&world, &machine).await;
    assert_eq!(done.build, build("v1"));
    assert_eq!(done.previous, None);

    let receipt = world.receipt();
    assert_eq!(receipt.product(), &product());
    assert_eq!(receipt.build(), &build("v1"));
    assert_eq!(receipt.path(), world.product_dir().to_str().unwrap());
    assert_eq!(receipt.descriptor().to_string(), v1().descriptor_hex());
    assert_build(&world, "v1", &v1());
    // Staging is cleaned up, and nothing temporary is left behind.
    assert_eq!(
        names(&world.product_dir()),
        ["builds", "receipt.json", "staging"]
    );
    assert!(names(&world.product_dir().join("staging")).is_empty());
    assert_eq!(names(&world.product_dir().join("builds")), ["v1"]);

    let loaded = machine.index().unwrap();
    assert!(!loaded.rebuilt);
    let entry = loaded.index.product(&product()).unwrap();
    assert_eq!(entry.build, build("v1"));
    assert_eq!(entry.library, world.library.to_str().unwrap());
    assert_eq!(loaded.index.libraries(), [world.library.to_str().unwrap()]);
}

#[tokio::test]
async fn unchanged_files_are_hard_linked_from_the_previous_build() {
    let world = World::new("install-link");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    // v1 is still running, so it stays and its links can be counted.
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
        .unwrap();
    assert_eq!(done.previous, Some(build("v1")));
    assert_eq!(done.linked_from_previous, 2, "app.exe and unchanged.txt");
    assert_eq!(world.receipt().build(), &build("v2"));
    assert_build(&world, "v2", &v2());
    assert_build(&world, "v1", &v1());
    let unchanged = world.build_dir("v2").join("data/unchanged.txt");
    assert_eq!(links(&unchanged), 2);
    // A changed file is a file of its own: the old build's is untouched.
    assert_eq!(links(&world.build_dir("v2").join("data/greeting.txt")), 1);
    assert_eq!(
        done.collected.kept,
        [("v1".to_owned(), KeptBecause::Running)]
    );
}

#[tokio::test]
async fn the_previous_build_stays_until_the_old_process_has_exited() {
    let world = World::new("install-keep");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
        .unwrap();
    assert_eq!(names(&world.product_dir().join("builds")), ["v1", "v2"]);

    // Still running: kept again.
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[build("v1")])
        .unwrap();
    assert!(collected.removed.is_empty());
    assert_eq!(names(&world.product_dir().join("builds")), ["v1", "v2"]);

    // Exited (#13 reports it): removed, and v2's linked files are unharmed.
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(collected.removed, ["v1"]);
    assert_eq!(names(&world.product_dir().join("builds")), ["v2"]);
    assert_build(&world, "v2", &v2());
    assert_eq!(links(&world.build_dir("v2").join("data/unchanged.txt")), 1);
}

#[tokio::test]
async fn a_previous_build_that_isnt_running_goes_once_the_new_one_is_committed() {
    let world = World::new("install-replace");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(done.collected.removed, ["v1"]);
    assert_eq!(names(&world.product_dir().join("builds")), ["v2"]);
    assert_build(&world, "v2", &v2());
}

#[tokio::test]
async fn one_letter_names_are_linked_and_renamed() {
    // Windows refuses a link or rename buffer shorter than its structure,
    // which a one-letter name would give.
    let world = World::new("install-short");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    let short = || {
        publish(
            vec![file("x", noise("x", 2_000)), file("d/y", text("y ", 1_000))],
            16 * 1024,
        )
    };
    let (staged, accepted) = world.stage(&short(), "1").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(done.copied, 0, "linked from staging, not copied");
    // Linked, not moved: a move would also leave nothing copied (#77, 9a).
    let f = machine.fs().0.lock().unwrap();
    assert_eq!(f.linked, ["x", "y"]);
    assert!(f.moved.is_empty(), "{:?}", f.moved);
    drop(f);
    assert_eq!(world.receipt().build(), &build("1"));
    assert_build(&world, "1", &short());
}

#[tokio::test]
async fn the_active_build_cant_be_activated_again() {
    let world = World::new("install-again");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::AlreadyActive), "{err:?}");
    assert_build(&world, "v1", &v1());
}

#[tokio::test]
async fn evidence_for_another_release_is_refused() {
    let world = World::new("install-evidence");
    let machine = world.machine();
    let (staged, _) = world.stage(&v1(), "v1").await;
    let other = release(&v2(), "v2");
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &other, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::EvidenceMismatch), "{err:?}");
    assert!(!world.product_dir().join("receipt.json").exists());
}

#[tokio::test]
async fn a_build_staged_in_another_library_is_refused() {
    let world = World::new("install-elsewhere");
    let machine = world.machine();
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let other = world.root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &other, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::StagingElsewhere), "{err:?}");
}

// ---- The per-product lock ----

#[tokio::test]
async fn one_product_operation_at_a_time() {
    let world = World::new("install-lock");
    let machine = world.machine();
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    assert!(matches!(machine.lock(&product()), Err(InstallError::Busy)));
    // Another product isn't blocked.
    let other = machine.lock(&ProductId::parse("medsim").unwrap()).unwrap();
    drop(other);
    drop(lock);
    let lock = machine.lock(&product()).unwrap();

    // Activating needs this product's lock.
    let medsim = machine.lock(&ProductId::parse("medsim").unwrap()).unwrap();
    let err = machine
        .activate(&medsim, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::WrongLock), "{err:?}");
    drop(lock);
}

#[test]
fn the_state_folders_come_from_setup() {
    let world = World::new("install-nostate");
    std::fs::remove_dir_all(world.state.join("locks")).unwrap();
    let err = world.machine().lock(&product()).unwrap_err();
    assert!(matches!(err, InstallError::State { .. }), "{err:?}");
    // The engine doesn't create it: setup sets its permissions (ADR 0004).
    assert!(!world.state.join("locks").exists());
}

// ---- Failures before the commit change nothing ----

/// The real filesystem, with failures a test switches on.
#[derive(Default)]
struct Faults {
    links_fail: bool,
    /// The free space reported from the `free_space_from`th call on (counting
    /// from 0); the real figure before it.
    free_space: Option<u64>,
    free_space_from: usize,
    free_space_calls: usize,
    /// Fails a rename whose target has this name.
    fail_rename_to: Option<String>,
    /// Panics at a rename whose target has this name, as if the process died
    /// there: no undo runs.
    panic_at_rename_to: Option<String>,
    /// Makes a committed rename's flush fail.
    flush_fails: bool,
    /// Makes `sync_file` fail.
    sync_fails: bool,
    /// Makes `sync_dir` fail on the `builds` folder.
    builds_sync_fails: bool,
    /// Before each rename by handle, tries to move what is at the old name
    /// aside, as another Library writer could, and records whether it worked.
    try_swaps: bool,
    swaps: Vec<(String, bool)>,
    renames: Vec<String>,
    /// Files hard-linked and files moved, by target name.
    linked: Vec<String>,
    moved: Vec<String>,
    /// File name `file_in_use` reports as in use, or fails probing.
    in_use_file: Option<String>,
    fail_probe_file: Option<String>,
    /// Folder name `dir_in_use` reports as in use.
    in_use_dir: Option<String>,
    /// Report a sharing violation from the first listing after retirement.
    busy_after_rename: bool,
    #[cfg(windows)]
    open_before_rename: Option<PathBuf>,
    #[cfg(windows)]
    held: Option<std::fs::File>,
}

impl Faults {
    /// Records a rename to `to_name`, failing or "crashing" as set.
    fn rename_to(&mut self, to_name: &str) -> Result<(), FsError> {
        self.renames.push(to_name.to_owned());
        if self.panic_at_rename_to.as_deref() == Some(to_name) {
            panic!("simulated crash before renaming to {to_name}");
        }
        if self.fail_rename_to.as_deref() == Some(to_name) {
            return Err(FsError::Io(std::io::Error::other("power cut")));
        }
        Ok(())
    }

    fn swap(&mut self, parent: &<OsFs as Fs>::Dir, name: &str) {
        if !self.try_swaps {
            return;
        }
        let dir = OsFs.path_of(parent).unwrap();
        let aside = dir.join(format!("{name}.swapped"));
        let moved = std::fs::rename(dir.join(name), &aside).is_ok();
        if moved {
            // Put it back, so the run can go on and the test can fail clearly.
            std::fs::rename(&aside, dir.join(name)).unwrap();
        }
        self.swaps.push((name.to_owned(), moved));
    }
}

struct Faulty(Mutex<Faults>);

impl Faulty {
    fn new(f: Faults) -> Self {
        Self(Mutex::new(f))
    }
}

impl Fs for Faulty {
    type Dir = <OsFs as Fs>::Dir;

    fn open_path(&self, path: &Path) -> Result<Self::Dir, FsError> {
        OsFs.open_path(path)
    }
    fn open_dir(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.open_dir(parent, name)
    }
    fn create_dir(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.create_dir(parent, name)
    }
    fn list(&self, dir: &Self::Dir) -> Result<Vec<DirEntry>, FsError> {
        OsFs.list(dir)
    }
    fn list_strict(&self, dir: &Self::Dir) -> Result<Vec<DirEntry>, FsError> {
        let mut f = self.0.lock().unwrap();
        if f.busy_after_rename && f.renames.last().is_some_and(|n| n.starts_with("~trash-")) {
            f.busy_after_rename = false;
            return Err(FsError::InUse);
        }
        drop(f);
        OsFs.list_strict(dir)
    }
    fn open_dir_pinned(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.open_dir_pinned(parent, name)
    }
    fn open_dir_for_removal(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.open_dir_for_removal(parent, name)
    }
    fn remove_leaf(&self, parent: &Self::Dir, name: &str) -> Result<(), FsError> {
        OsFs.remove_leaf(parent, name)
    }
    fn create_dir_pinned(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.create_dir_pinned(parent, name)
    }
    fn remove_open_dir(
        &self,
        dir: Self::Dir,
        parent: &Self::Dir,
        name: &str,
    ) -> Result<(), FsError> {
        OsFs.remove_open_dir(dir, parent, name)
    }
    fn remove_open_file(
        &self,
        file: std::fs::File,
        parent: &Self::Dir,
        name: &str,
    ) -> Result<(), FsError> {
        OsFs.remove_open_file(file, parent, name)
    }
    fn sync_file(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError> {
        if self.0.lock().unwrap().sync_fails {
            return Err(FsError::Io(std::io::Error::other("the disk went away")));
        }
        OsFs.sync_file(dir, name)
    }
    fn rename_open_dir(
        &self,
        dir: &Self::Dir,
        parent: &Self::Dir,
        name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        {
            let mut f = self.0.lock().unwrap();
            f.swap(parent, name);
            f.rename_to(to_name)?;
            #[cfg(windows)]
            if to_name.starts_with("~trash-")
                && let Some(path) = f.open_before_rename.take()
            {
                // File::open shares read, write AND delete. The first probe
                // has already finished, so only the rename can stop us here.
                f.held = Some(std::fs::File::open(path).unwrap());
                let result = OsFs.rename_open_dir(dir, parent, name, to, to_name);
                assert!(
                    result.is_err(),
                    "NTFS renamed a tree with an open descendant"
                );
                return result;
            }
        }
        OsFs.rename_open_dir(dir, parent, name, to, to_name)
    }
    fn commit_file(
        &self,
        file: &std::fs::File,
        parent: &Self::Dir,
        name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<Durability, FsError> {
        let flush_fails = {
            let mut f = self.0.lock().unwrap();
            f.swap(parent, name);
            f.rename_to(to_name)?;
            f.flush_fails
        };
        let done = OsFs.commit_file(file, parent, name, to, to_name)?;
        Ok(if flush_fails {
            Durability::Uncertain("the disk went away".into())
        } else {
            done
        })
    }
    fn open_read(&self, dir: &Self::Dir, name: &str) -> Result<(std::fs::File, FileMeta), FsError> {
        OsFs.open_read(dir, name)
    }
    fn open_pinned(
        &self,
        dir: &Self::Dir,
        name: &str,
    ) -> Result<(std::fs::File, FileMeta), FsError> {
        OsFs.open_pinned(dir, name)
    }
    fn create_new(
        &self,
        dir: &Self::Dir,
        name: &str,
        executable: bool,
    ) -> Result<std::fs::File, FsError> {
        OsFs.create_new(dir, name, executable)
    }
    fn open_lock_file(&self, dir: &Self::Dir, name: &str) -> Result<std::fs::File, FsError> {
        OsFs.open_lock_file(dir, name)
    }
    fn hard_link(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        if self.0.lock().unwrap().links_fail {
            return Err(FsError::Io(std::io::Error::other("too many links")));
        }
        OsFs.hard_link(from, from_name, to, to_name)?;
        self.0.lock().unwrap().linked.push(to_name.to_owned());
        Ok(())
    }
    fn rename(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        self.0.lock().unwrap().rename_to(to_name)?;
        OsFs.rename(from, from_name, to, to_name)?;
        self.0.lock().unwrap().moved.push(to_name.to_owned());
        Ok(())
    }
    fn remove(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError> {
        OsFs.remove(dir, name)
    }
    fn remove_file(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError> {
        OsFs.remove_file(dir, name)
    }
    fn remove_empty_dir(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError> {
        OsFs.remove_empty_dir(dir, name)
    }
    fn sync_dir(&self, dir: &Self::Dir) -> Result<(), FsError> {
        let is_builds = OsFs.path_of(dir).unwrap().file_name() == Some("builds".as_ref());
        if is_builds && self.0.lock().unwrap().builds_sync_fails {
            return Err(FsError::Io(std::io::Error::other("the disk went away")));
        }
        OsFs.sync_dir(dir)
    }
    fn free_space(&self, dir: &Self::Dir) -> Result<u64, FsError> {
        let mut f = self.0.lock().unwrap();
        let call = f.free_space_calls;
        f.free_space_calls += 1;
        match f.free_space {
            Some(n) if call >= f.free_space_from => Ok(n),
            _ => OsFs.free_space(dir),
        }
    }
    fn volume_id(&self, dir: &Self::Dir) -> Result<String, FsError> {
        OsFs.volume_id(dir)
    }
    fn path_of(&self, dir: &Self::Dir) -> Result<PathBuf, FsError> {
        OsFs.path_of(dir)
    }
    fn file_in_use(&self, dir: &Self::Dir, name: &str) -> Result<bool, FsError> {
        let f = self.0.lock().unwrap();
        if f.fail_probe_file.as_deref() == Some(name) {
            return Err(FsError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "access denied while probing",
            )));
        }
        if f.in_use_file.as_deref() == Some(name) {
            return Ok(true);
        }
        drop(f);
        OsFs.file_in_use(dir, name)
    }
    fn dir_in_use(&self, dir: &Self::Dir) -> Result<bool, FsError> {
        let folder = OsFs
            .path_of(dir)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        if let Some(target) = self.0.lock().unwrap().in_use_dir.as_deref()
            && folder.as_deref() == Some(target)
        {
            return Ok(true);
        }
        OsFs.dir_in_use(dir)
    }
}

#[tokio::test]
async fn a_failed_link_falls_back_to_the_staged_file() {
    let world = World::new("install-nolink");
    let machine = world.machine_with(Faulty::new(Faults {
        links_fail: true,
        ..Faults::default()
    }));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
        .unwrap();
    assert_eq!(done.linked_from_previous, 0);
    assert_eq!(
        done.copied, 0,
        "staging holds every file, so nothing is copied"
    );
    assert_build(&world, "v2", &v2());
    assert_build(&world, "v1", &v1());
    assert_eq!(links(&world.build_dir("v2").join("data/unchanged.txt")), 1);
}

#[tokio::test]
async fn a_failed_link_with_nothing_staged_copies_and_checks_the_space_first() {
    let world = World::new("install-copy");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    // As a delta update will (#20): staging holds only what changed.
    let staged_unchanged = staged.build_root().join("data/unchanged.txt");
    std::fs::remove_file(&staged_unchanged).unwrap();
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().links_fail = true;

    // Room for the evidence and the receipt (the first check), and for the
    // copy alone, but not for both: the copy's own check refuses it, before
    // anything is switched (#77, 5 and 9b).
    {
        let mut f = machine.fs().0.lock().unwrap();
        f.free_space = Some(SPACE_RESERVE + 30_000 + 16 * 1024);
        f.free_space_from = 1;
        f.free_space_calls = 0;
    }
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
        .unwrap_err();
    // The copy plus the evidence still to come, which takes at least a
    // receipt's room.
    let receipt_room = hub_engine::install::MAX_RECEIPT_LEN as u64;
    assert!(
        matches!(err, InstallError::NoSpace { needed, .. } if needed >= 30_000 + receipt_room),
        "{err:?}"
    );
    assert_eq!(
        machine.fs().0.lock().unwrap().free_space_calls,
        2,
        "the first check passed and the copy's refused"
    );
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_build(&world, "v1", &v1());
    assert_eq!(names(&world.product_dir().join("builds")), ["v1"]);

    // With room, the unchanged file is copied from v1. (So is any file the
    // refused try had already moved out of staging and then removed with
    // its unfinished folder; v1 holds those too.)
    machine.fs().0.lock().unwrap().free_space = None;
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
        .unwrap();
    assert!(done.copied >= 1, "{}", done.copied);
    assert_build(&world, "v2", &v2());
    assert_build(&world, "v1", &v1());
}

#[tokio::test]
async fn a_crash_before_the_receipt_switch_leaves_the_old_build_active() {
    let world = World::new("install-crash");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().fail_rename_to = Some("receipt.json".into());
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Io { .. }), "{err:?}");
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_build(&world, "v1", &v1());
    // Nothing was written into the old build, and its files weren't moved.
    assert_eq!(links(&world.build_dir("v1").join("data/greeting.txt")), 1);

    // The next try finishes the job.
    machine.fs().0.lock().unwrap().fail_rename_to = None;
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(world.receipt().build(), &build("v2"));
    assert_eq!(names(&world.product_dir().join("builds")), ["v2"]);
    // The finished build was renamed into place before the receipt was
    // switched by renaming a finished file over it, and the index came last.
    let renames = machine.fs().0.lock().unwrap().renames.clone();
    let last = |name: &str| renames.iter().rposition(|r| r == name).unwrap();
    assert!(last("v2") < last("receipt.json"), "{renames:?}");
    assert!(last("receipt.json") < last("index.json"), "{renames:?}");
}

#[tokio::test]
async fn a_damaged_staged_file_is_never_activated() {
    let world = World::new("install-damaged");
    let machine = world.machine();
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    std::fs::write(staged.build_root().join("data/greeting.txt"), b"tampered").unwrap();
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(
        matches!(&err, InstallError::Missing { path } if path == "data/greeting.txt"),
        "{err:?}"
    );
    assert!(!world.product_dir().join("receipt.json").exists());
    assert!(names(&world.product_dir().join("builds")).is_empty());
}

/// Runs `f`, which is expected to panic as a [`Faults::panic_at_rename_to`]
/// crash, as if the process had died there.
fn crash(f: impl FnOnce()) {
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let payload = crashed.expect_err("the simulated crash didn't happen");
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_default();
    assert!(
        message.starts_with("simulated crash"),
        "another panic: {message}"
    );
}

fn temporaries(dir: &Path) -> Vec<String> {
    names(dir).into_iter().filter(|n| n.contains('~')).collect()
}

#[tokio::test]
async fn a_hub_killed_before_or_during_the_switch_leaves_the_old_build_and_restarts_cleanly() {
    // #77, 9c: no undo runs, as when the process is killed or the power cut.
    for crash_before in ["v2", "receipt.json"] {
        let world = World::new("install-killed");
        activate_v1(&world, &world.machine()).await;
        let (staged, accepted) = world.stage(&v2(), "v2").await;
        {
            let machine = world.machine_with(Faulty::new(Faults {
                panic_at_rename_to: Some(crash_before.into()),
                ..Faults::default()
            }));
            let lock = machine.lock(&product()).unwrap();
            crash(|| {
                let _ = machine.activate(&lock, &world.library, &staged, &accepted, &[]);
            });
        }
        // What the dead process left: the old build is still the active one,
        // beside the new folder (renamed into place or not) and the flushed
        // new receipt under its temporary name.
        assert_eq!(world.receipt().build(), &build("v1"), "{crash_before}");
        assert_build(&world, "v1", &v1());
        let builds = world.product_dir().join("builds");
        let left = if crash_before == "v2" { "~v2" } else { "v2" };
        let mut want = vec!["v1".to_owned(), left.to_owned()];
        want.sort();
        assert_eq!(names(&builds), want, "{crash_before}");
        let temps = temporaries(&world.product_dir());
        assert!(
            matches!(temps.as_slice(), [t] if t.starts_with("receipt.json~")),
            "{temps:?}"
        );

        // A new hub finishes the job and clears what was left.
        let machine = world.machine();
        let lock = machine.lock(&product()).unwrap();
        let done = machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap();
        assert_eq!(done.durability, Durability::Durable);
        assert_eq!(world.receipt().build(), &build("v2"));
        assert_build(&world, "v2", &v2());
        assert_eq!(names(&builds), ["v2"], "{crash_before}");
        assert!(temporaries(&world.product_dir()).is_empty());
    }
}

#[tokio::test]
async fn an_unflushed_switch_keeps_the_previous_build() {
    // #77, 3: the receipt was renamed but flushing it failed.
    let world = World::new("install-unflushed");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().flush_fails = true;
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert!(
        matches!(done.durability, Durability::Uncertain(_)),
        "{:?}",
        done.durability
    );
    assert_eq!(
        done.collected.kept,
        [("v1".to_owned(), KeptBecause::DurabilityUncertain)]
    );
    assert!(done.collected.removed.is_empty());
    assert!(
        done.warnings
            .iter()
            .any(|w| w.contains("may not be on disk"))
    );
    assert_eq!(world.receipt().build(), &build("v2"));
    assert_build(&world, "v1", &v1());
    assert_build(&world, "v2", &v2());

    // A collection that still can't flush the receipt keeps it.
    machine.fs().0.lock().unwrap().sync_fails = true;
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert!(collected.removed.is_empty());
    assert_eq!(
        collected.kept,
        [("v1".to_owned(), KeptBecause::DurabilityUncertain)]
    );
    assert_build(&world, "v1", &v1());

    // Once the receipt flushes, a later collection (a new hub, here) removes it.
    drop(lock);
    let fresh = world.machine();
    let lock = fresh.lock(&product()).unwrap();
    let collected = fresh
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(collected.removed, ["v1"]);
    assert_build(&world, "v2", &v2());
}

#[tokio::test]
async fn reactivating_a_kept_build_flushes_the_receipt_before_replacing_it() {
    // #77 round 2, finding 1: v1 was kept after an unflushed switch to v2,
    // and v1 is published again. Its folder may only be replaced once v2's
    // receipt is on disk.
    let world = World::new("install-republish");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().flush_fails = true;
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    machine.fs().0.lock().unwrap().flush_fails = false;
    drop(lock);

    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().sync_fails = true;
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Io { .. }), "{err:?}");
    assert_eq!(world.receipt().build(), &build("v2"));
    assert_build(&world, "v1", &v1());

    machine.fs().0.lock().unwrap().sync_fails = false;
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_build(&world, "v1", &v1());
}

#[tokio::test]
async fn a_failed_flush_of_the_builds_folder_stops_before_the_switch() {
    // #77 round 2, finding 4 (it matters on Unix; the seam is the same).
    let world = World::new("install-builds-sync");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().builds_sync_fails = true;
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Io { .. }), "{err:?}");
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_eq!(names(&world.product_dir().join("builds")), ["v1"]);
    assert!(temporaries(&world.product_dir()).is_empty());
}

#[tokio::test]
async fn a_first_install_whose_index_write_failed_is_found_at_the_next_read() {
    // #77 round 1, finding 1: an index with no entry for the product.
    let world = World::new("install-first-index");
    std::fs::write(
        world.state.join("index/index.json"),
        br#"{"schema": 1, "libraries": [], "products": []}"#,
    )
    .unwrap();
    let machine = world.machine_with(Faulty::new(Faults {
        fail_rename_to: Some("index.json".into()),
        ..Faults::default()
    }));
    let done = activate_v1(&world, &machine).await;
    assert!(
        done.warnings.iter().any(|w| w.contains("Hub index")),
        "{:?}",
        done.warnings
    );

    let loaded = world.machine().index().unwrap();
    assert!(!loaded.rebuilt);
    assert_eq!(loaded.index.product(&product()).unwrap().build, build("v1"));
    let on_disk =
        HubIndex::parse(&std::fs::read(world.state.join("index/index.json")).unwrap()).unwrap();
    assert_eq!(on_disk.product(&product()).unwrap().build, build("v1"));
}

#[tokio::test]
async fn a_failed_index_update_is_put_right_at_the_next_read() {
    // #77, 4: the receipt switched, the index write after it failed.
    let world = World::new("install-stale-index");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().fail_rename_to = Some("index.json".into());
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert!(
        done.warnings.iter().any(|w| w.contains("Hub index")),
        "{:?}",
        done.warnings
    );
    let on_disk =
        HubIndex::parse(&std::fs::read(world.state.join("index/index.json")).unwrap()).unwrap();
    assert_eq!(on_disk.product(&product()).unwrap().build, build("v1"));

    let loaded = world.machine().index().unwrap();
    assert!(!loaded.rebuilt);
    assert_eq!(loaded.index.product(&product()).unwrap().build, build("v2"));
    // And the correction was written back.
    let on_disk =
        HubIndex::parse(&std::fs::read(world.state.join("index/index.json")).unwrap()).unwrap();
    assert_eq!(on_disk.product(&product()).unwrap().build, build("v2"));
}

#[tokio::test]
async fn an_index_the_reader_would_refuse_is_never_written() {
    // #77, 7: the index already lists as many Libraries as it may.
    let world = World::new("install-full-index");
    let libraries: Vec<String> = (0..hub_engine::install::MAX_INDEX_ENTRIES)
        .map(|i| {
            world
                .root
                .join(format!("gone-{i}"))
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    let full = json!({ "schema": 1, "libraries": libraries, "products": [] });
    std::fs::write(
        world.state.join("index/index.json"),
        serde_json::to_vec(&full).unwrap(),
    )
    .unwrap();
    let machine = world.machine();
    let done = activate_v1(&world, &machine).await;
    assert!(
        done.warnings.iter().any(|w| w.contains("Hub index")),
        "{:?}",
        done.warnings
    );
    // The index is as it was, not taken as lost and rebuilt.
    let loaded = machine.index().unwrap();
    assert!(!loaded.rebuilt);
    assert_eq!(loaded.index.libraries().len(), libraries.len());
}

// ---- Links and reparse points are refused, never followed ----

/// A folder link: a symlink on Unix, a junction on Windows (which needs no
/// privilege to make).
fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // cmd doesn't take `\\?\` paths, which canonicalize gives.
        let plain = |p: &Path| {
            let s = p.to_str().unwrap();
            s.strip_prefix(r"\\?\").unwrap_or(s).to_owned()
        };
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &plain(link), &plain(target)])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

#[tokio::test]
async fn a_linked_builds_folder_is_refused() {
    let world = World::new("install-junction-builds");
    let machine = world.machine();
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    dir_link(&outside, &world.product_dir().join("builds"));
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
    assert!(
        names(&outside).is_empty(),
        "nothing was written through the link"
    );
}

#[tokio::test]
async fn a_linked_library_path_is_refused() {
    let world = World::new("install-junction-library");
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    let alias = world.root.join("alias");
    dir_link(&world.library, &alias);
    let machine = Machine::new(&world.state, vec![alias.clone()]);
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &alias, &staged, &accepted, &[])
        .unwrap_err();
    // The Library is opened, and refused, before anything else is checked.
    assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
    assert!(!world.product_dir().join("receipt.json").exists());
}

#[tokio::test]
async fn a_link_inside_the_previous_build_is_never_followed() {
    let world = World::new("install-junction-previous");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    // Someone swaps v1's data folder for a link to a folder of their own,
    // holding a file with the right name but other content.
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("unchanged.txt"), b"not the product's").unwrap();
    let data = world.build_dir("v1").join("data");
    std::fs::remove_dir_all(&data).unwrap();
    dir_link(&outside, &data);

    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    // Only app.exe came from v1; the rest came from staging.
    assert_eq!(done.linked_from_previous, 1);
    assert_build(&world, "v2", &v2());
    // v1 was removed without following its link.
    assert_eq!(done.collected.removed, ["v1"]);
    assert_eq!(names(&outside), ["unchanged.txt"]);
    assert_eq!(
        std::fs::read(outside.join("unchanged.txt")).unwrap(),
        b"not the product's"
    );
}

#[tokio::test]
async fn a_link_planted_in_builds_is_removed_without_following_it() {
    let world = World::new("install-junction-planted");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
    dir_link(&outside, &world.product_dir().join("builds").join("v0"));
    let lock = machine.lock(&product()).unwrap();
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(collected.removed, ["v0"]);
    assert_eq!(names(&world.product_dir().join("builds")), ["v1"]);
    assert_eq!(names(&outside), ["keep.txt"]);
}

#[tokio::test]
async fn a_linked_product_folder_is_refused() {
    let world = World::new("install-junction-product");
    let machine = world.machine();
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    // Staged elsewhere, then the product folder becomes a link to it.
    let (staged, accepted) = world.stage(&v1(), "v1").await;
    std::fs::rename(world.product_dir(), outside.join(PRODUCT)).unwrap();
    dir_link(&outside.join(PRODUCT), &world.product_dir());
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
    assert!(!outside.join(PRODUCT).join("receipt.json").exists());
}

// ---- The Hub index ----

#[tokio::test]
async fn a_lost_index_is_rebuilt_from_the_receipts() {
    let world = World::new("install-index-lost");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let before = machine.index().unwrap().index;
    std::fs::remove_file(world.state.join("index").join("index.json")).unwrap();

    let loaded = machine.index().unwrap();
    assert!(loaded.rebuilt);
    assert_eq!(loaded.index, before);
    // And it was written back.
    let saved = std::fs::read(world.state.join("index").join("index.json")).unwrap();
    assert_eq!(HubIndex::parse(&saved).unwrap(), before);
    assert!(!machine.index().unwrap().rebuilt);
}

#[tokio::test]
async fn a_corrupt_index_is_rebuilt_and_bad_receipts_are_skipped() {
    let world = World::new("install-index-corrupt");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    std::fs::write(world.state.join("index").join("index.json"), b"{ not json").unwrap();
    // A product folder with a receipt for another product, one with none,
    // and a link pretending to be a product.
    let impostor = world.library.join("medsim");
    std::fs::create_dir_all(&impostor).unwrap();
    std::fs::copy(
        world.product_dir().join("receipt.json"),
        impostor.join("receipt.json"),
    )
    .unwrap();
    std::fs::create_dir_all(world.library.join("empty")).unwrap();
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    dir_link(&outside, &world.library.join("linked"));

    let loaded = machine.index().unwrap();
    assert!(loaded.rebuilt);
    let ids: Vec<&str> = loaded
        .index
        .products()
        .iter()
        .map(|p| p.product.as_str())
        .collect();
    assert_eq!(ids, [PRODUCT]);
    let mut skipped: Vec<(String, SkipReason)> = loaded
        .skipped
        .into_iter()
        .map(|s| (s.name, s.reason))
        .collect();
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(skipped.len(), 3, "{skipped:?}");
    assert_eq!(skipped[0], ("empty".into(), SkipReason::NoReceipt));
    assert_eq!(skipped[1], ("linked".into(), SkipReason::Unsafe));
    assert_eq!(skipped[2], ("medsim".into(), SkipReason::WrongProduct));
}

#[tokio::test]
async fn activating_with_a_lost_index_rebuilds_it_with_every_known_library() {
    let world = World::new("install-index-activate");
    let second = world.root.join("Second");
    std::fs::create_dir_all(&second).unwrap();
    let machine = Machine::new(&world.state, vec![world.library.clone(), second.clone()]);
    activate_v1(&world, &machine).await;
    let index = machine.index().unwrap().index;
    assert_eq!(
        index.libraries(),
        [world.library.to_str().unwrap(), second.to_str().unwrap()]
    );
    assert_eq!(index.products().len(), 1);
}

#[tokio::test]
async fn a_library_the_player_adds_is_indexed_by_its_canonical_path() {
    let world = World::new("install-index-add");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let added = world.root.join("Added");
    std::fs::create_dir_all(&added).unwrap();

    let canonical = machine.add_library(&added).unwrap();
    assert_eq!(canonical, added.to_str().unwrap());
    // Adding it again changes nothing, and the product stays listed.
    machine.add_library(&added).unwrap();
    let index = machine.index().unwrap().index;
    assert_eq!(
        index.libraries(),
        [world.library.to_str().unwrap(), added.to_str().unwrap()]
    );
    assert_eq!(index.products().len(), 1);
    // A missing folder isn't added.
    let missing = machine
        .add_library(&world.root.join("Missing"))
        .unwrap_err();
    assert!(matches!(missing, InstallError::Io { .. }), "{missing:?}");
    assert_eq!(machine.index().unwrap().index.libraries().len(), 2);
}

#[tokio::test]
async fn a_library_behind_a_link_is_not_added() {
    let world = World::new("install-index-add-link");
    let machine = world.machine();
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let linked = world.root.join("linked");
    dir_link(&outside, &linked);
    let err = machine.add_library(&linked).unwrap_err();
    assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
    assert!(machine.index().unwrap().index.libraries().len() == 1);
}

#[tokio::test]
async fn a_build_size_counts_its_files_and_skips_links() {
    let world = World::new("install-build-size");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    fn walk(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let meta = std::fs::symlink_metadata(e.path()).unwrap();
                if meta.is_dir() {
                    walk(&e.path())
                } else {
                    meta.len()
                }
            })
            .sum()
    }
    let expected = walk(&world.build_dir("v1"));
    assert!(expected > 0);
    let size = machine
        .build_size(&world.library, &product(), &build("v1"))
        .unwrap();
    assert_eq!(size, expected);

    // A link planted in the build isn't followed.
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("big.bin"), vec![0u8; 4096]).unwrap();
    dir_link(&outside, &world.build_dir("v1").join("planted"));
    let size = machine
        .build_size(&world.library, &product(), &build("v1"))
        .unwrap();
    assert_eq!(size, expected);

    // A build that isn't there is an error, not zero.
    assert!(
        machine
            .build_size(&world.library, &product(), &build("v9"))
            .is_err()
    );
}

// ---- Windows behaviour ----

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn query_excludes_only_its_own_open() {
        let world = World::new("install-win-query");
        let root = OsFs.open_path(&world.library).unwrap();
        let path = world.library.join("file");
        std::fs::write(&path, b"data").unwrap();
        assert!(!OsFs.dir_in_use(&root).unwrap());
        assert!(!OsFs.file_in_use(&root, "file").unwrap());
        // A second, independent open in the very same process counts.
        let dir = OsFs.open_path(&world.library).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        assert!(OsFs.dir_in_use(&root).unwrap());
        assert!(OsFs.file_in_use(&root, "file").unwrap());
        drop((dir, file));
        assert!(!OsFs.dir_in_use(&root).unwrap());
        assert!(!OsFs.file_in_use(&root, "file").unwrap());
    }

    #[tokio::test]
    async fn delete_shared_open_between_probe_and_rename_preserves_the_build() {
        let world = World::new("install-win-rename-race");
        let machine = world.machine_with(Faulty::new(Faults::default()));
        activate_v1(&world, &machine).await;
        let (staged, accepted) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        machine
            .activate(&lock, &world.library, &staged, &accepted, &[build("v1")])
            .unwrap();

        let path = world.build_dir("v1").join("data/greeting.txt");
        machine.fs().0.lock().unwrap().open_before_rename = Some(path.clone());
        let result = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(result.kept, [("v1".into(), KeptBecause::InUse)]);
        assert!(machine.fs().0.lock().unwrap().held.take().is_some());
        assert_build(&world, "v1", &v1());
        drop(lock);

        // Replacing a kept target must use the same guarded operation.
        let (staged, accepted) = world.stage(&v1(), "v1").await;
        let lock = machine.lock(&product()).unwrap();
        machine.fs().0.lock().unwrap().open_before_rename = Some(path);
        let err = machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap_err();
        assert!(matches!(err, InstallError::BuildInUse { .. }), "{err:?}");
        assert!(machine.fs().0.lock().unwrap().held.take().is_some());
        assert_build(&world, "v1", &v1());
        assert_eq!(world.receipt().build(), &build("v2"));
        let result = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(result.removed, ["v1"]);
        assert_build(&world, "v2", &v2());
    }

    #[tokio::test]
    async fn an_old_build_in_use_is_kept_until_its_files_are_released() {
        let world = World::new("install-win-inuse");
        let machine = world.machine();
        activate_v1(&world, &machine).await;
        // A running product holds its files open without FILE_SHARE_DELETE.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ
            .open(world.build_dir("v1").join("data/greeting.txt"))
            .unwrap();
        let (staged, accepted) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        // #13 didn't report it running, but the pre-removal probe sees the open
        // handle and keeps the whole build intact (#69).
        let done = machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap();
        assert_eq!(world.receipt().build(), &build("v2"));
        assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
        assert_build(&world, "v1", &v1());
        drop(held);
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.removed, ["v1"]);
        assert_build(&world, "v2", &v2());
    }

    struct KillOnDrop(std::process::Child);

    impl KillOnDrop {
        fn stop(mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn cmd_exe() -> PathBuf {
        std::env::var_os("ComSpec")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"))
    }

    /// Waits for one byte on the child's stdout so the process is guaranteed
    /// running before assertions start.
    fn wait_ready(child: &mut std::process::Child) {
        use std::io::Read;
        let mut one = [0u8; 1];
        let stdout = child.stdout.as_mut().expect("stdout piped");
        stdout.read_exact(&mut one).unwrap();
    }

    #[tokio::test]
    async fn a_file_held_open_by_another_process_keeps_the_old_build_whole() {
        use std::process::{Command, Stdio};

        let world = World::new("install-win-other-proc");
        let machine = world.machine();
        activate_v1(&world, &machine).await;
        assert!(
            !machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );

        // Open with default sharing (FILE_SHARE_READ | WRITE | DELETE) — the
        // exact case where deletion would otherwise remove sibling files or
        // unlink the open data file — and pass ownership to another process
        // (via its stderr handle so stdin stays piped to keep it alive).
        let opened = std::fs::File::open(world.build_dir("v1").join("data/greeting.txt")).unwrap();
        let mut child = Command::new(cmd_exe())
            .args(["/Q", "/C", "echo READY& set /p x="])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(opened))
            .spawn()
            .unwrap();
        wait_ready(&mut child);
        let holder = KillOnDrop(child);

        // Also check the multi-process overflow path (STATUS_INFO_LENGTH_MISMATCH
        // when more than one PID holds the same file).
        {
            let opened2 =
                std::fs::File::open(world.build_dir("v1").join("data/greeting.txt")).unwrap();
            let mut child2 = Command::new(cmd_exe())
                .args(["/Q", "/C", "echo READY& set /p x="])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::from(opened2))
                .spawn()
                .unwrap();
            wait_ready(&mut child2);
            let _holder2 = KillOnDrop(child2);
            assert!(
                machine
                    .build_in_use(&world.library, &product(), &build("v1"), &[])
                    .unwrap()
            );
        }

        assert!(
            machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );

        // Update v1 -> v2 with an empty `running` list (as after a hub restart
        // or from another Windows user's hub): v1 must stay completely whole.
        let (staged_v2, accepted_v2) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        let done = machine
            .activate(&lock, &world.library, &staged_v2, &accepted_v2, &[])
            .unwrap();
        assert_eq!(world.receipt().build(), &build("v2"));
        assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
        assert_build(&world, "v1", &v1());

        // A later `collect_old_builds` still keeps v1 whole.
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
        assert_build(&world, "v1", &v1());
        drop(lock);

        // Re-activating v1 while another process holds it fails with BuildInUse
        // and leaves v1 whole.
        let (staged_v1, accepted_v1) = world.stage(&v1(), "v1").await;
        let lock = machine.lock(&product()).unwrap();
        let err = machine
            .activate(&lock, &world.library, &staged_v1, &accepted_v1, &[])
            .unwrap_err();
        assert!(
            matches!(err, InstallError::BuildInUse { ref build } if build.as_str() == "v1"),
            "{err:?}"
        );
        assert_build(&world, "v1", &v1());

        // Once the other process exits, v1 is no longer in use and is removed.
        holder.stop();
        assert!(
            !machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.removed, ["v1"]);
        assert!(!world.build_dir("v1").exists());
        assert_build(&world, "v2", &v2());
    }

    #[tokio::test]
    async fn a_running_executable_in_an_old_build_keeps_it_whole_across_restarts() {
        use std::process::{Command, Stdio};

        let exe_bytes = std::fs::read(cmd_exe()).unwrap();
        let pub_v1 = publish(
            vec![
                file("app.exe", exe_bytes.clone()),
                file("data/unchanged.txt", text("same ", 4_000)),
                file("data/only-v1.txt", text("v1 only ", 2_000)),
            ],
            16 * 1024,
        );
        let pub_v2 = publish(
            vec![
                file("app.exe", exe_bytes),
                file("data/unchanged.txt", text("same ", 4_000)),
                file("data/only-v2.txt", text("v2 only ", 2_000)),
            ],
            16 * 1024,
        );

        let world = World::new("install-win-running-exe");
        let machine = world.machine();
        let (staged_v1, accepted_v1) = world.stage(&pub_v1, "v1").await;
        let lock = machine.lock(&product()).unwrap();
        machine
            .activate(&lock, &world.library, &staged_v1, &accepted_v1, &[])
            .unwrap();
        drop(lock);

        // Even a read-only idle file must not read as in use.
        let exe_path = world.build_dir("v1").join("app.exe");
        let mut perms = std::fs::metadata(&exe_path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&exe_path, perms).unwrap();
        assert!(
            !machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );

        // Run v1's executable directly (not in `RunningBuilds`, and read-only).
        let mut child = Command::new(&exe_path)
            .args(["/Q", "/C", "echo READY& set /p x="])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_ready(&mut child);
        let running_exe = KillOnDrop(child);

        assert!(
            machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );
        let (staged_v2, accepted_v2) = world.stage(&pub_v2, "v2").await;
        let lock = machine.lock(&product()).unwrap();
        let done = machine
            .activate(&lock, &world.library, &staged_v2, &accepted_v2, &[])
            .unwrap();
        assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
        assert_build(&world, "v1", &pub_v1);

        running_exe.stop();
        assert!(
            !machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.removed, ["v1"]);
        assert!(!world.build_dir("v1").exists());
        assert_build(&world, "v2", &pub_v2);
    }

    #[tokio::test]
    async fn a_folder_held_as_working_directory_keeps_the_old_build_whole() {
        use std::process::{Command, Stdio};

        let world = World::new("install-win-cwd");
        let machine = world.machine();
        activate_v1(&world, &machine).await;

        // No file in v1 is open; another process only uses `v1\data` as its CWD.
        let mut child = Command::new(cmd_exe())
            .args(["/Q", "/C", "echo READY& set /p x="])
            .current_dir(world.build_dir("v1").join("data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_ready(&mut child);
        let holder = KillOnDrop(child);

        assert!(
            machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );
        let (staged, accepted) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        let done = machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap();
        assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
        assert_build(&world, "v1", &v1());

        holder.stop();
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.removed, ["v1"]);
        assert!(!world.build_dir("v1").exists());
    }

    #[tokio::test]
    async fn build_in_use_does_not_follow_junctions_inside_a_build() {
        let world = World::new("install-win-inuse-junction");
        let machine = world.machine();
        activate_v1(&world, &machine).await;

        let outside = world.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join("held.txt");
        std::fs::write(&outside_file, b"busy").unwrap();
        let _held = std::fs::File::open(&outside_file).unwrap();
        dir_link(&outside, &world.build_dir("v1").join("linked"));

        assert!(
            !machine
                .build_in_use(&world.library, &product(), &build("v1"), &[])
                .unwrap()
        );

        // A junction at the build folder itself is refused as unsafe.
        dir_link(&outside, &world.build_dir("v-link"));
        let err = machine
            .build_in_use(&world.library, &product(), &build("v-link"), &[])
            .unwrap_err();
        assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn the_receipt_is_switched_while_a_reader_has_it_open() {
        let world = World::new("install-win-reader");
        let machine = world.machine();
        activate_v1(&world, &machine).await;
        // std opens with FILE_SHARE_READ | WRITE | DELETE, as a reader should.
        let mut reader = std::fs::File::open(world.product_dir().join("receipt.json")).unwrap();
        let (staged, accepted) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap();
        // The open handle still reads the old receipt, a new one the new
        // (#77, 9d).
        let mut old = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut old).unwrap();
        assert_eq!(Receipt::parse(&old).unwrap().build(), &build("v1"));
        assert_eq!(world.receipt().build(), &build("v2"));
        drop(reader);
        assert_eq!(world.receipt().build(), &build("v2"));
    }

    #[tokio::test]
    async fn a_junction_inside_staging_is_refused() {
        let world = World::new("install-win-staging");
        let machine = world.machine();
        let (staged, accepted) = world.stage(&v1(), "v1").await;
        let outside = world.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let data = staged.build_root().join("data");
        std::fs::rename(&data, outside.join("data")).unwrap();
        dir_link(&outside.join("data"), &data);
        let lock = machine.lock(&product()).unwrap();
        let err = machine
            .activate(&lock, &world.library, &staged, &accepted, &[])
            .unwrap_err();
        assert!(matches!(err, InstallError::Missing { .. }), "{err:?}");
        assert!(!world.product_dir().join("receipt.json").exists());
    }

    #[test]
    fn a_held_lock_file_cant_be_renamed_deleted_or_replaced() {
        // #77, 1: otherwise a user could move the locked file aside, and
        // another hub would lock a new one at its name.
        let world = World::new("install-win-lockfile");
        let machine = world.machine();
        let lock = machine.lock(&product()).unwrap();
        let path = world.state.join("locks").join("product-hub-test-app.lock");
        let aside = world.state.join("locks").join("aside.lock");
        assert!(std::fs::rename(&path, &aside).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        std::fs::write(&aside, b"").unwrap();
        assert!(std::fs::rename(&aside, &path).is_err());
        assert!(matches!(machine.lock(&product()), Err(InstallError::Busy)));
        // Released, it can be moved: the refusals above were the lock's.
        drop(lock);
        std::fs::remove_file(&aside).unwrap();
        std::fs::rename(&path, &aside).unwrap();
    }

    #[tokio::test]
    async fn the_new_build_and_receipt_cant_be_swapped_before_the_switch() {
        // #77, 2: another Library writer tries to move the filled build
        // folder and the flushed receipt aside just before each is renamed.
        let world = World::new("install-win-swap");
        let machine = world.machine_with(Faulty::new(Faults {
            try_swaps: true,
            ..Faults::default()
        }));
        activate_v1(&world, &machine).await;
        let swaps = machine.fs().0.lock().unwrap().swaps.clone();
        let tried: Vec<&str> = swaps.iter().map(|(n, _)| n.as_str()).collect();
        assert!(tried.contains(&"~v1"), "{swaps:?}");
        assert!(
            tried.iter().any(|n| n.starts_with("receipt.json~")),
            "{swaps:?}"
        );
        assert!(swaps.iter().all(|(_, moved)| !moved), "{swaps:?}");
        assert_build(&world, "v1", &v1());
    }

    #[test]
    fn a_pinned_folder_and_a_new_file_are_renamed_by_handle() {
        let tmp = TempDir::new("install-win-by-handle");
        let root = OsFs
            .open_path(&std::fs::canonicalize(tmp.path()).unwrap())
            .unwrap();
        let dir = OsFs.create_dir_pinned(&root, "~b").unwrap();
        assert!(std::fs::rename(tmp.path().join("~b"), tmp.path().join("x")).is_err());
        OsFs.rename_open_dir(&dir, &root, "~b", &root, "b").unwrap();
        assert!(tmp.path().join("b").is_dir());

        let mut file = OsFs.create_new(&root, "new~", false).unwrap();
        std::io::Write::write_all(&mut file, b"new").unwrap();
        assert!(std::fs::rename(tmp.path().join("new~"), tmp.path().join("x")).is_err());
        std::fs::write(tmp.path().join("target"), b"old").unwrap();
        let durability = OsFs
            .commit_file(&file, &root, "new~", &root, "target")
            .unwrap();
        assert_eq!(durability, Durability::Durable);
        drop(file);
        assert_eq!(std::fs::read(tmp.path().join("target")).unwrap(), b"new");
        assert!(!tmp.path().join("new~").exists());
    }

    #[test]
    fn only_ntfs_drives_are_used() {
        // #77, 8. Each fixed drive's file system, as Windows itself reports
        // it, decides: NTFS opens, anything else (ReFS, exFAT, FAT32) is
        // refused. The name check itself is unit-tested in `fs::windows`.
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-Volume | Where-Object { $_.DriveLetter -and $_.DriveType -eq 'Fixed' } \
                 | ForEach-Object { \"$($_.DriveLetter) $($_.FileSystem)\" }",
            ])
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut checked = 0;
        for line in listing.lines() {
            let Some((letter, fs)) = line.trim().split_once(' ') else {
                continue;
            };
            let root = format!("{letter}:\\");
            let opened = OsFs.open_path(Path::new(&root));
            if fs == "NTFS" {
                assert!(opened.is_ok(), "{root} ({fs}): {opened:?}");
            } else {
                assert!(
                    matches!(&opened, Err(FsError::Unsupported(n)) if n == fs),
                    "{root} ({fs}): {opened:?}"
                );
            }
            checked += 1;
        }
        assert!(checked > 0, "no fixed drives listed: {listing}");
    }

    #[test]
    fn an_abandoned_build_folder_is_removed_through_its_handle() {
        let tmp = TempDir::new("install-win-remove-open");
        let root = OsFs
            .open_path(&std::fs::canonicalize(tmp.path()).unwrap())
            .unwrap();
        let dir = OsFs.create_dir_pinned(&root, "~b").unwrap();
        let sub = OsFs.create_dir(&dir, "data").unwrap();
        drop(OsFs.create_new(&sub, "f", false).unwrap());
        drop(sub);
        OsFs.remove_open_dir(dir, &root, "~b").unwrap();
        assert!(!tmp.path().join("~b").exists());

        let file = OsFs.create_new(&root, "temp~", false).unwrap();
        OsFs.remove_open_file(file, &root, "temp~").unwrap();
        assert!(!tmp.path().join("temp~").exists());
    }

    #[test]
    fn a_unc_or_relative_library_path_is_refused() {
        for path in [
            r"\\server\share\Library",
            r"\\?\UNC\server\share\Library",
            r"relative\Library",
        ] {
            assert!(
                matches!(OsFs.open_path(Path::new(path)), Err(FsError::Unsafe)),
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn a_cancelled_download_is_discarded_through_the_seam() {
    let world = World::new("discard-staging");
    let published = v1();
    let (staged, _) = world.stage(&published, "2026.12.19-0001").await;
    assert!(staged.dir().exists());
    let machine = world.machine();
    let lock = machine.lock(&product()).unwrap();
    let digest = staged.record().descriptor().blake3();
    machine
        .discard_staging(&lock, &world.library, digest)
        .unwrap();
    assert!(!staged.dir().exists());
    assert!(world.product_dir().join("staging").exists());
    // Nothing left to discard, or no product folder at all, is fine.
    machine
        .discard_staging(&lock, &world.library, digest)
        .unwrap();
    let empty = world.root.join("Empty");
    std::fs::create_dir_all(&empty).unwrap();
    machine.discard_staging(&lock, &empty, digest).unwrap();
}

// ---- Detecting builds in use (#69) ----

#[tokio::test]
async fn build_in_use_checks_running_list_missing_builds_and_probed_files() {
    let world = World::new("install-inuse-probe");
    let plain = world.machine();
    // Missing product or missing build: not in use.
    assert!(
        !plain
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );
    activate_v1(&world, &plain).await;
    assert!(
        !plain
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );
    assert!(
        !plain
            .build_in_use(&world.library, &product(), &build("v9"), &[])
            .unwrap()
    );
    assert!(
        plain
            .build_in_use(&world.library, &product(), &build("v1"), &[build("v1")])
            .unwrap()
    );
    // The handle-level helper reports the same for an idle build folder.
    let v1_dir = OsFs.open_path(&world.build_dir("v1")).unwrap();
    assert!(!hub_engine::install::build_in_use(&OsFs, &v1_dir).unwrap());
    drop(v1_dir);

    // Simulate a file in v1 being open (runs on every OS).
    let faulty = Faulty::new(Faults {
        in_use_file: Some("greeting.txt".into()),
        ..Default::default()
    });
    let machine = world.machine_with(faulty);
    assert!(
        machine
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );

    // Activating v2 with `running = &[]` keeps v1 completely whole.
    let (staged_v2, accepted_v2) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged_v2, &accepted_v2, &[])
        .unwrap();
    assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
    assert_build(&world, "v1", &v1());

    // `collect_old_builds` also keeps v1 whole.
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
    assert_build(&world, "v1", &v1());
    drop(lock);

    // Re-activating v1 while probed in use returns BuildInUse and leaves v1 whole.
    let (staged_v1, accepted_v1) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged_v1, &accepted_v1, &[])
        .unwrap_err();
    assert!(
        matches!(err, InstallError::BuildInUse { ref build } if build.as_str() == "v1"),
        "{err:?}"
    );
    assert_build(&world, "v1", &v1());

    // Releasing the simulated handle allows collection to remove v1.
    machine.fs().0.lock().unwrap().in_use_file = None;
    assert!(
        !machine
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(collected.removed, ["v1"]);
    assert!(!world.build_dir("v1").exists());
    assert_build(&world, "v2", &v2());
}

#[tokio::test]
async fn a_sharing_violation_after_rename_restores_the_untouched_build() {
    let world = World::new("install-retire-busy");
    let machine = world.machine_with(Faulty::new(Faults {
        busy_after_rename: true,
        ..Default::default()
    }));
    activate_v1(&world, &machine).await;
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(done.collected.kept, [("v1".into(), KeptBecause::InUse)]);
    assert!(!world.build_dir("~trash-v1").exists());
    assert_build(&world, "v1", &v1());
    assert_build(&world, "v2", &v2());
}

#[tokio::test]
async fn collection_retries_leftover_trash_without_replacing_it() {
    let world = World::new("install-retire-retry");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let trash = world.build_dir("~trash-v1");
    std::fs::create_dir(&trash).unwrap();
    std::fs::write(trash.join("busy"), b"leftover").unwrap();
    machine.fs().0.lock().unwrap().in_use_file = Some("busy".into());
    let (staged, accepted) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert!(done.collected.removed.is_empty());
    assert!(
        done.collected
            .kept
            .contains(&("~trash-v1".into(), KeptBecause::InUse))
    );
    assert_eq!(std::fs::read(trash.join("busy")).unwrap(), b"leftover");
    assert_build(&world, "v1", &v1());
    machine.fs().0.lock().unwrap().in_use_file = None;
    let result = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert_eq!(result.removed, ["v1", "~trash-v1"]);
    assert_eq!(names(&world.product_dir().join("builds")), ["v2"]);
    assert_build(&world, "v2", &v2());
}

#[tokio::test]
async fn a_probed_subfolder_or_probe_error_keeps_the_old_build_whole() {
    let world = World::new("install-inuse-dir-err");
    let plain = world.machine();
    activate_v1(&world, &plain).await;
    let (staged_v2, accepted_v2) = world.stage(&v2(), "v2").await;

    // A subfolder reported in use keeps v1 whole with `KeptBecause::InUse`.
    let faulty = Faulty::new(Faults {
        in_use_dir: Some("data".into()),
        ..Default::default()
    });
    let machine = world.machine_with(faulty);
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged_v2, &accepted_v2, &[])
        .unwrap();
    assert_eq!(done.collected.kept, [("v1".to_owned(), KeptBecause::InUse)]);
    assert_build(&world, "v1", &v1());

    // A probe error fails closed: `collect_old_builds` keeps v1 whole with
    // `KeptBecause::Failed` (zero files deleted), and re-activating v1 fails
    // before removing anything.
    {
        let mut f = machine.fs().0.lock().unwrap();
        f.in_use_dir = None;
        f.fail_probe_file = Some("greeting.txt".into());
    }
    let collected = machine
        .collect_old_builds(&lock, &world.library, &[])
        .unwrap();
    assert!(
        matches!(collected.kept.as_slice(), [(b, KeptBecause::Failed(_))] if b == "v1"),
        "{collected:?}"
    );
    assert_build(&world, "v1", &v1());
    drop(lock);

    let (staged_v1, accepted_v1) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged_v1, &accepted_v1, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Io { .. }), "{err:?}");
    assert_build(&world, "v1", &v1());
}

#[cfg(unix)]
#[tokio::test]
async fn unix_build_in_use_relies_on_running_list_and_never_follows_symlinks() {
    use std::os::unix::fs::symlink;

    let world = World::new("install-unix-inuse");
    let machine = world.machine();
    activate_v1(&world, &machine).await;

    // On Unix, an open file does not block unlinking or report as in use via
    // the OS probe; callers pass `RunningBuilds`.
    let _held = std::fs::File::open(world.build_dir("v1").join("data/greeting.txt")).unwrap();
    assert!(
        !machine
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );
    assert!(
        machine
            .build_in_use(&world.library, &product(), &build("v1"), &[build("v1")])
            .unwrap()
    );

    // A symlink inside a build is skipped, never followed.
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, world.build_dir("v1").join("linked")).unwrap();
    assert!(
        !machine
            .build_in_use(&world.library, &product(), &build("v1"), &[])
            .unwrap()
    );

    // A symlink at the build folder itself is refused as unsafe.
    symlink(&outside, world.build_dir("v-link")).unwrap();
    let err = machine
        .build_in_use(&world.library, &product(), &build("v-link"), &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Unsafe { .. }), "{err:?}");
}

/// A folder source that remembers which objects were asked for.
struct Recording {
    inner: FolderSource,
    asked: Mutex<Vec<String>>,
}

impl Source for Recording {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        self.asked.lock().unwrap().push(key.as_str().to_owned());
        self.inner.fetch(key, buf, limit).await
    }
}

/// Installs `published` over the active build, reusing its chunks. Returns the
/// chunks it fetched, in key order, and the size it expected to download.
async fn update(world: &World, published: &Published, build_id: &str) -> (Vec<String>, u64) {
    let folder = world.root.join(format!("source-{build_id}"));
    published.write_to(&folder);
    let accepted = release(published, build_id);
    let machine = world.machine();
    let lock = machine.lock(&product()).unwrap();
    let staging = machine.prepare_staging(&lock, &world.library).unwrap();
    let source = Arc::new(Recording {
        inner: FolderSource::new(folder),
        asked: Mutex::default(),
    });
    let options = Options {
        reuse: machine.reusable(&world.library, &product()),
        ..Options::default()
    };
    let staged = stage(source.clone(), &accepted, &staging, &options, None)
        .await
        .unwrap();
    let expected = download_size(staged.descriptor(), options.reuse.as_ref());
    drop(options);
    machine
        .activate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    let mut asked = source.asked.lock().unwrap().clone();
    asked.retain(|key| key.starts_with("chunks/"));
    asked.sort();
    (asked, expected)
}

#[tokio::test]
async fn an_update_downloads_only_the_chunks_that_changed() {
    let world = World::new("update-reuse");
    activate_v1(&world, &world.machine()).await;
    let old = v1().chunk_keys();
    let new = v2();
    let mut changed = new.chunk_keys();
    changed.retain(|key| !old.contains(key));
    assert!(!changed.is_empty() && changed.len() < new.chunk_keys().len());

    let (asked, expected) = update(&world, &new, "v2").await;

    assert_eq!(asked, changed);
    let bytes: u64 = changed.iter().map(|k| new.objects[k].len() as u64).sum();
    assert_eq!(expected, bytes);
    // The whole build, and nothing else: the removed file is gone.
    assert_build(&world, "v2", &new);
    assert!(
        !world
            .build_dir("v2")
            .join("data/removed-in-v2.txt")
            .exists()
    );
}

#[tokio::test]
async fn a_damaged_installed_chunk_is_downloaded_instead() {
    let world = World::new("update-damaged");
    activate_v1(&world, &world.machine()).await;
    // Same length, other bytes; and a file that is gone altogether.
    let installed = world.build_dir("v1");
    std::fs::write(installed.join("app.exe"), vec![0; 40_000]).unwrap();
    std::fs::remove_file(installed.join("data/unchanged.txt")).unwrap();

    let new = v2();
    let (asked, _) = update(&world, &new, "v2").await;

    assert_eq!(asked, new.chunk_keys());
    assert_build(&world, "v2", &new);
}

#[tokio::test]
async fn old_staging_folders_go_and_a_resumable_one_stays() {
    let world = World::new("collect-staging");
    let (_, old) = world.stage(&v1(), "v1").await;
    let (kept, _) = world.stage(&v2(), "v2").await;
    let staging = world.product_dir().join("staging");
    std::fs::write(staging.join("stray.tmp"), "x").unwrap();
    let machine = world.machine();
    assert!(machine.has_staging(&world.library, &product()));

    let lock = machine.lock(&product()).unwrap();
    let keep = [kept.record().descriptor().blake3()];
    assert_ne!(keep[0], old.record().descriptor().blake3());
    let removed = machine
        .collect_staging(&lock, &world.library, &keep)
        .unwrap();

    assert_eq!(removed, 2);
    assert_eq!(names(&staging), [keep[0].to_string()]);
    machine.collect_staging(&lock, &world.library, &[]).unwrap();
    assert!(!machine.has_staging(&world.library, &product()));
}

#[test]
fn nothing_to_reuse_or_clear_before_a_first_install() {
    let world = World::new("nothing-to-reuse");
    let machine = world.machine();
    assert!(machine.reusable(&world.library, &product()).is_none());
    assert!(!machine.has_staging(&world.library, &product()));
    let lock = machine.lock(&product()).unwrap();
    assert_eq!(
        machine.collect_staging(&lock, &world.library, &[]).unwrap(),
        0
    );
}
