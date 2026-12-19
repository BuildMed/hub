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
use hub_engine::download::{FolderSource, Options, StagedBuild, stage};
use hub_engine::id::{BuildId, ProductId};
use hub_engine::install::fs::{DirEntry, FileMeta, Fs, FsError, OsFs};
use hub_engine::install::{
    Activated, HubIndex, InstallError, KeptBecause, Machine, Receipt, SkipReason,
};
use hub_engine::trust::{Embedded, Evidence, Trust};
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
    async fn stage(&self, published: &Published, build_id: &str) -> (StagedBuild, Evidence) {
        let source = self
            .root
            .join(format!("source-{build_id}-{}", published.descriptor_hex()));
        published.write_to(&source);
        let (accepted, evidence) = release(published, build_id);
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
        (staged, evidence)
    }
}

/// Signed evidence for `published` as build `build_id`, accepted by `Trust`.
fn release(
    published: &Published,
    build_id: &str,
) -> (hub_engine::trust::AcceptedRelease, Evidence) {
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
    let accepted = Trust::new(embedded, &store).accept(&evidence, NOW).unwrap();
    (accepted, evidence)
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    // v1 is still running, so it stays and its links can be counted.
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[build("v1")])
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
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine
        .activate(&lock, &world.library, &staged, &evidence, &[build("v1")])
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
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
    let machine = world.machine();
    let short = || {
        publish(
            vec![file("x", noise("x", 2_000)), file("d/y", text("y ", 1_000))],
            16 * 1024,
        )
    };
    let (staged, evidence) = world.stage(&short(), "1").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
        .unwrap();
    assert_eq!(done.copied, 0, "linked from staging, not copied");
    assert_eq!(world.receipt().build(), &build("1"));
    assert_build(&world, "1", &short());
}

#[tokio::test]
async fn the_active_build_cant_be_activated_again() {
    let world = World::new("install-again");
    let machine = world.machine();
    activate_v1(&world, &machine).await;
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::AlreadyActive), "{err:?}");
    assert_build(&world, "v1", &v1());
}

#[tokio::test]
async fn evidence_for_another_release_is_refused() {
    let world = World::new("install-evidence");
    let machine = world.machine();
    let (staged, _) = world.stage(&v1(), "v1").await;
    let (_, other) = release(&v2(), "v2");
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    let other = world.root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &other, &staged, &evidence, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::StagingElsewhere), "{err:?}");
}

// ---- The per-product lock ----

#[tokio::test]
async fn one_product_operation_at_a_time() {
    let world = World::new("install-lock");
    let machine = world.machine();
    let (staged, evidence) = world.stage(&v1(), "v1").await;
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
        .activate(&medsim, &world.library, &staged, &evidence, &[])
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
    free_space: Option<u64>,
    /// Fails a rename whose target has this name.
    fail_rename_to: Option<String>,
    renames: Vec<String>,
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
        OsFs.list_strict(dir)
    }
    fn open_dir_pinned(&self, parent: &Self::Dir, name: &str) -> Result<Self::Dir, FsError> {
        OsFs.open_dir_pinned(parent, name)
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
        OsFs.hard_link(from, from_name, to, to_name)
    }
    fn rename(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        let mut f = self.0.lock().unwrap();
        f.renames.push(to_name.to_owned());
        if f.fail_rename_to.as_deref() == Some(to_name) {
            return Err(FsError::Io(std::io::Error::other("power cut")));
        }
        OsFs.rename(from, from_name, to, to_name)
    }
    fn remove(&self, dir: &Self::Dir, name: &str) -> Result<(), FsError> {
        OsFs.remove(dir, name)
    }
    fn sync_dir(&self, dir: &Self::Dir) -> Result<(), FsError> {
        OsFs.sync_dir(dir)
    }
    fn free_space(&self, dir: &Self::Dir) -> Result<u64, FsError> {
        match self.0.lock().unwrap().free_space {
            Some(n) => Ok(n),
            None => OsFs.free_space(dir),
        }
    }
    fn volume_id(&self, dir: &Self::Dir) -> Result<String, FsError> {
        OsFs.volume_id(dir)
    }
    fn path_of(&self, dir: &Self::Dir) -> Result<PathBuf, FsError> {
        OsFs.path_of(dir)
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
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[build("v1")])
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
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    // As a delta update will (#20): staging holds only what changed.
    let staged_unchanged = staged.build_root().join("data/unchanged.txt");
    std::fs::remove_file(&staged_unchanged).unwrap();
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().links_fail = true;

    // Not enough room for the copy: refused before anything is switched.
    machine.fs().0.lock().unwrap().free_space = Some(1024);
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[build("v1")])
        .unwrap_err();
    assert!(
        matches!(err, InstallError::NoSpace { needed, .. } if needed >= 30_000),
        "{err:?}"
    );
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_build(&world, "v1", &v1());
    assert_eq!(names(&world.product_dir().join("builds")), ["v1"]);

    // With room, the unchanged file is copied from v1.
    machine.fs().0.lock().unwrap().free_space = None;
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[build("v1")])
        .unwrap();
    assert_eq!(done.copied, 1);
    assert_build(&world, "v2", &v2());
    assert_build(&world, "v1", &v1());
}

#[tokio::test]
async fn a_crash_before_the_receipt_switch_leaves_the_old_build_active() {
    let world = World::new("install-crash");
    let machine = world.machine_with(Faulty::new(Faults::default()));
    activate_v1(&world, &machine).await;
    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    machine.fs().0.lock().unwrap().fail_rename_to = Some("receipt.json".into());
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::Io { .. }), "{err:?}");
    assert_eq!(world.receipt().build(), &build("v1"));
    assert_build(&world, "v1", &v1());
    // Nothing was written into the old build, and its files weren't moved.
    assert_eq!(links(&world.build_dir("v1").join("data/greeting.txt")), 1);

    // The next try finishes the job.
    machine.fs().0.lock().unwrap().fail_rename_to = None;
    machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    std::fs::write(staged.build_root().join("data/greeting.txt"), b"tampered").unwrap();
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
        .unwrap_err();
    assert!(
        matches!(&err, InstallError::Missing { path } if path == "data/greeting.txt"),
        "{err:?}"
    );
    assert!(!world.product_dir().join("receipt.json").exists());
    assert!(names(&world.product_dir().join("builds")).is_empty());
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    let outside = world.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    dir_link(&outside, &world.product_dir().join("builds"));
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    let alias = world.root.join("alias");
    dir_link(&world.library, &alias);
    let machine = Machine::new(&world.state, vec![alias.clone()]);
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &alias, &staged, &evidence, &[])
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

    let (staged, evidence) = world.stage(&v2(), "v2").await;
    let lock = machine.lock(&product()).unwrap();
    let done = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
    let (staged, evidence) = world.stage(&v1(), "v1").await;
    std::fs::rename(world.product_dir(), outside.join(PRODUCT)).unwrap();
    dir_link(&outside.join(PRODUCT), &world.product_dir());
    let lock = machine.lock(&product()).unwrap();
    let err = machine
        .activate(&lock, &world.library, &staged, &evidence, &[])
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
        let (staged, evidence) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        // #13 didn't report it running, but Windows still won't delete it.
        let done = machine
            .activate(&lock, &world.library, &staged, &evidence, &[])
            .unwrap();
        assert_eq!(world.receipt().build(), &build("v2"));
        assert!(
            matches!(done.collected.kept.as_slice(), [(b, KeptBecause::Failed(_))] if b == "v1"),
            "{:?}",
            done.collected
        );
        assert!(world.build_dir("v1").join("data/greeting.txt").exists());
        drop(held);
        let collected = machine
            .collect_old_builds(&lock, &world.library, &[])
            .unwrap();
        assert_eq!(collected.removed, ["v1"]);
        assert_build(&world, "v2", &v2());
    }

    #[tokio::test]
    async fn the_receipt_is_switched_while_a_reader_has_it_open() {
        let world = World::new("install-win-reader");
        let machine = world.machine();
        activate_v1(&world, &machine).await;
        // std opens with FILE_SHARE_READ | WRITE | DELETE, as a reader should.
        let reader = std::fs::File::open(world.product_dir().join("receipt.json")).unwrap();
        let (staged, evidence) = world.stage(&v2(), "v2").await;
        let lock = machine.lock(&product()).unwrap();
        machine
            .activate(&lock, &world.library, &staged, &evidence, &[])
            .unwrap();
        drop(reader);
        assert_eq!(world.receipt().build(), &build("v2"));
    }

    #[tokio::test]
    async fn a_junction_inside_staging_is_refused() {
        let world = World::new("install-win-staging");
        let machine = world.machine();
        let (staged, evidence) = world.stage(&v1(), "v1").await;
        let outside = world.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let data = staged.build_root().join("data");
        std::fs::rename(&data, outside.join("data")).unwrap();
        dir_link(&outside.join("data"), &data);
        let lock = machine.lock(&product()).unwrap();
        let err = machine
            .activate(&lock, &world.library, &staged, &evidence, &[])
            .unwrap_err();
        assert!(matches!(err, InstallError::Missing { .. }), "{err:?}");
        assert!(!world.product_dir().join("receipt.json").exists());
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
