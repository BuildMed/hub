//! Engine repair tests (#21; ADR 0002, ADR 0004).

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::publish::{Published, TestFile, descriptor_ref, file, noise, publish, text};
use common::temp::TempDir;
use common::{NOW, Publisher, TestKey, key_auth_json, record_value};
use hub_engine::download::{
    self, Event, FolderSource, ObjectKey, Options, Phase, Source, SourceError, Track,
};
use hub_engine::id::{BuildId, Channel, ProductId};
use hub_engine::install::fs::{Fs, OsFs};
use hub_engine::install::{InstallError, Machine};
use hub_engine::launch::this_platform;
use hub_engine::repair::{self, RepairError};
use hub_engine::trust::{Embedded, Trust};
use serde_json::json;
use tokio::sync::mpsc;

/// Wraps a `FolderSource` and records every object key fetched.
struct CountingSource {
    inner: FolderSource,
    fetched: Mutex<Vec<String>>,
}

impl CountingSource {
    fn new(root: &Path) -> Self {
        Self {
            inner: FolderSource::new(root),
            fetched: Mutex::new(Vec::new()),
        }
    }

    fn fetched(&self) -> Vec<String> {
        self.fetched.lock().unwrap().clone()
    }
}

impl Source for CountingSource {
    async fn fetch(
        &self,
        key: &ObjectKey,
        buf: &mut Vec<u8>,
        limit: u64,
    ) -> Result<(), SourceError> {
        self.fetched.lock().unwrap().push(key.as_str().to_owned());
        self.inner.fetch(key, buf, limit).await
    }
}

struct World {
    _temp: TempDir,
    library: PathBuf,
    state: PathBuf,
    objects: PathBuf,
    pub_keys: Publisher,
    store: common::MemStore,
    published: Published,
    product: ProductId,
    build: BuildId,
}

impl World {
    async fn install(label: &str, files: Vec<TestFile>, chunk_len: usize) -> Self {
        let temp = TempDir::new(label);
        let root = std::fs::canonicalize(temp.path()).unwrap();
        #[cfg(windows)]
        let root = {
            let s = root.to_string_lossy();
            s.strip_prefix(r"\\?\")
                .filter(|r| !r.starts_with("UNC\\"))
                .map_or_else(|| root.clone(), PathBuf::from)
        };
        let library = root.join("Library");
        let state = root.join("state");
        let objects = root.join("objects");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(state.join("index")).unwrap();
        std::fs::create_dir_all(state.join("locks")).unwrap();
        std::fs::create_dir_all(&objects).unwrap();

        let published = publish(files, chunk_len);
        published.write_to(&objects);

        let pub_keys = Publisher::new();
        let store = common::MemStore::default();
        let (os, arch) = this_platform().unwrap();
        let release = TestKey::new("release-1");
        let mut record = record_value(&release, 1, 1);
        record["build_id"] = json!("v1");
        record["os"] = json!(match os {
            hub_engine::record::Os::Windows => "windows",
            hub_engine::record::Os::Macos => "macos",
            hub_engine::record::Os::Linux => "linux",
        });
        record["arch"] = json!(match arch {
            hub_engine::record::Arch::X86_64 => "x86_64",
            hub_engine::record::Arch::Aarch64 => "aarch64",
        });
        record["descriptor"] = descriptor_ref(&published);
        let evidence =
            pub_keys.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);

        let embedded = Embedded::parse(&pub_keys.embedded(1, &[], json!([]))).unwrap();
        let trust = Trust::new(embedded, &store);
        let product = ProductId::parse("hub-test-app").unwrap();
        let track = Track {
            product: product.clone(),
            channel: Channel::parse("stable").unwrap(),
            os,
            arch,
        };
        let accepted = trust.accept(&track, &evidence, NOW).unwrap();

        let build = BuildId::parse("v1").unwrap();
        let machine = Machine::new(&state, vec![library.clone()]);
        let lock = machine.lock(&product).unwrap();
        let staging = machine.prepare_staging(&lock, &library).unwrap();
        let staged = download::stage(
            Arc::new(FolderSource::new(&objects)),
            &accepted,
            &staging,
            &Options::default(),
            None,
        )
        .await
        .unwrap();
        machine
            .activate(&lock, &library, &staged, &accepted, &[])
            .unwrap();

        Self {
            _temp: temp,
            library,
            state,
            objects,
            pub_keys,
            store,
            published,
            product,
            build,
        }
    }

    fn machine(&self) -> Machine {
        Machine::new(&self.state, vec![self.library.clone()])
    }

    fn trust(&self) -> Trust<&common::MemStore> {
        let embedded = Embedded::parse(&self.pub_keys.embedded(1, &[], json!([]))).unwrap();
        Trust::new(embedded, &self.store)
    }

    fn build_dir(&self) -> PathBuf {
        self.library
            .join(self.product.as_str())
            .join("builds")
            .join(self.build.as_str())
    }
}

fn sample_files() -> Vec<TestFile> {
    let mut exe = file("app.exe", noise("exe", 4096));
    exe.executable = true;
    let big = file("data/big.bin", noise("big-file", 3 * 65_536));
    let greeting = file("data/greeting.txt", text("hello world\n", 1024));
    let mut media = file("media/intro.mp4", noise("intro-video", 8192));
    media.size_only = true;
    vec![exe, big, greeting, media]
}

#[tokio::test]
async fn corrupted_multi_chunk_file_refetches_only_the_bad_chunk() {
    let world = World::install("repair-chunk", sample_files(), 65_536).await;
    let big_path = world.build_dir().join("data").join("big.bin");
    let original = std::fs::read(&big_path).unwrap();

    // Flip one byte inside chunk 2 (offset 65_536 + 100); chunks 1 and 3 stay intact.
    let mut corrupted = original.clone();
    corrupted[65_536 + 100] ^= 0xFF;
    std::fs::write(&big_path, &corrupted).unwrap();

    let source = Arc::new(CountingSource::new(&world.objects));
    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        source.clone(),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        Some(tx),
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 1);
    assert_eq!(repaired.removed_extras, 0);
    assert!(repaired.downloaded_bytes > 0);
    assert_eq!(std::fs::read(&big_path).unwrap(), original);

    // Only the single corrupted chunk was fetched (chunks 1 and 3 were salvaged).
    let fetched = source.fetched();
    assert_eq!(
        fetched.len(),
        1,
        "expected only 1 chunk fetched: {fetched:?}"
    );
    let expected_chunk = blake3::hash(&original[65_536..2 * 65_536]).to_hex();
    assert_eq!(fetched[0], format!("chunks/{expected_chunk}"));

    let mut phases = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let Event::Progress(p) = ev {
            phases.push(p.phase);
        }
    }
    assert!(phases.contains(&Phase::Checking));
    assert!(phases.contains(&Phase::Downloading));
    assert!(phases.contains(&Phase::Done));
}

#[tokio::test]
async fn deleted_file_and_parent_folder_are_restored() {
    let world = World::install("repair-deleted", sample_files(), 65_536).await;
    let data_dir = world.build_dir().join("data");
    let original_greeting = std::fs::read(data_dir.join("greeting.txt")).unwrap();
    let original_big = std::fs::read(data_dir.join("big.bin")).unwrap();

    // Delete the entire `data/` subfolder.
    std::fs::remove_dir_all(&data_dir).unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 2);
    assert_eq!(
        std::fs::read(data_dir.join("greeting.txt")).unwrap(),
        original_greeting
    );
    assert_eq!(
        std::fs::read(data_dir.join("big.bin")).unwrap(),
        original_big
    );
}

#[tokio::test]
async fn size_only_file_is_fully_hashed_and_restored_on_repair() {
    let world = World::install("repair-size-only", sample_files(), 65_536).await;
    let mp4 = world.build_dir().join("media").join("intro.mp4");
    let original = std::fs::read(&mp4).unwrap();

    // Corrupt a byte while keeping the exact length (launch skips hashing
    // `size-only`, but ADR 0004 requires repair to hash it in full).
    let mut corrupted = original.clone();
    corrupted[42] ^= 0x55;
    std::fs::write(&mp4, &corrupted).unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 1);
    assert_eq!(std::fs::read(&mp4).unwrap(), original);
}

#[tokio::test]
async fn hard_linked_file_is_never_modified_in_place() {
    let world = World::install("repair-hardlink", sample_files(), 65_536).await;
    let greeting = world.build_dir().join("data").join("greeting.txt");
    let original = std::fs::read(&greeting).unwrap();

    // Create a hard link to the build file outside the build tree.
    let outside_link = world._temp.path().join("external-hardlink.txt");
    std::fs::hard_link(&greeting, &outside_link).unwrap();

    // Corrupt the shared inode via the build path (both links now see corrupted bytes).
    let mut corrupted = original.clone();
    corrupted[0] ^= 0xAA;
    std::fs::write(&greeting, &corrupted).unwrap();
    assert_eq!(std::fs::read(&outside_link).unwrap(), corrupted);

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 1);
    // The build file is restored byte-for-byte...
    assert_eq!(std::fs::read(&greeting).unwrap(), original);
    // ...while the external hard link keeps the old corrupted bytes untouched!
    assert_eq!(std::fs::read(&outside_link).unwrap(), corrupted);

    // And the repaired build file is a fresh inode with link count 1.
    let data_dir = OsFs.open_path(&world.build_dir().join("data")).unwrap();
    let (_, meta) = OsFs.open_read(&data_dir, "greeting.txt").unwrap();
    assert_eq!(meta.links, 1);
}

#[tokio::test]
async fn intact_build_fetches_nothing() {
    let world = World::install("repair-intact", sample_files(), 65_536).await;
    let source = Arc::new(CountingSource::new(&world.objects));
    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();

    let repaired = repair::repair(
        &machine,
        &world.trust(),
        source.clone(),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.verified_files, 4);
    assert_eq!(repaired.repaired_files, 0);
    assert_eq!(repaired.removed_extras, 0);
    assert_eq!(repaired.downloaded_bytes, 0);
    assert!(source.fetched().is_empty());
}

#[tokio::test]
async fn extra_files_and_folders_are_removed() {
    let world = World::install("repair-extras", sample_files(), 65_536).await;
    let extra_file = world.build_dir().join("planted.dll");
    let extra_dir = world.build_dir().join("data").join("stray");
    std::fs::write(&extra_file, b"MZ").unwrap();
    std::fs::create_dir_all(&extra_dir).unwrap();
    std::fs::write(extra_dir.join("junk.txt"), b"junk").unwrap();

    let source = Arc::new(CountingSource::new(&world.objects));
    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        source.clone(),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 0);
    assert_eq!(repaired.removed_extras, 2);
    assert!(source.fetched().is_empty());
    assert!(!extra_file.exists());
    assert!(!extra_dir.exists());
}

#[tokio::test]
async fn running_build_refuses_repair() {
    let world = World::install("repair-running", sample_files(), 65_536).await;
    let greeting = world.build_dir().join("data").join("greeting.txt");
    std::fs::write(&greeting, b"corrupt").unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let err = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        std::slice::from_ref(&world.build),
        &Options::default(),
        None,
    )
    .await
    .unwrap_err();

    assert!(matches!(err, RepairError::BuildInUse { .. }), "{err:?}");
    assert_eq!(std::fs::read(&greeting).unwrap(), b"corrupt");
}

#[tokio::test]
async fn damaged_evidence_and_revoked_epoch_request_reinstall() {
    // 1. Damaged `.hub/release.sig` -> NeedsReinstall.
    let world = World::install("repair-bad-sig", sample_files(), 65_536).await;
    std::fs::write(world.build_dir().join(".hub").join("release.sig"), b"bad").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let err = repair::verify_active_build(&machine, &world.trust(), &lock, &world.library, &[])
        .unwrap_err();
    assert!(matches!(err, RepairError::NeedsReinstall(_)), "{err:?}");

    // 2. Revoked epoch in newer root -> NeedsReinstall.
    let mut world2 = World::install("repair-revoked", sample_files(), 65_536).await;
    world2
        .pub_keys
        .push_root("root-2", &[(1, "release-1", "revoked")]);
    let embedded = Embedded::parse(&world2.pub_keys.embedded(2, &[], json!([]))).unwrap();
    let trust = Trust::new(embedded, &world2.store);
    let machine2 = world2.machine();
    let lock2 = machine2.lock(&world2.product).unwrap();
    let err =
        repair::verify_active_build(&machine2, &trust, &lock2, &world2.library, &[]).unwrap_err();
    assert!(matches!(err, RepairError::NeedsReinstall(_)), "{err:?}");
}

#[tokio::test]
async fn reactivate_replaces_same_build_id_and_refuses_when_running() {
    let world = World::install("repair-reactivate", sample_files(), 65_536).await;
    // Damage `.hub/release.sig` so normal repair needs reinstall of the same build ID.
    let sig_path = world.build_dir().join(".hub").join("release.sig");
    std::fs::write(&sig_path, b"corrupt").unwrap();

    let (os, arch) = this_platform().unwrap();
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 1);
    record["build_id"] = json!("v1");
    record["os"] = json!(match os {
        hub_engine::record::Os::Windows => "windows",
        hub_engine::record::Os::Macos => "macos",
        hub_engine::record::Os::Linux => "linux",
    });
    record["arch"] = json!(match arch {
        hub_engine::record::Arch::X86_64 => "x86_64",
        hub_engine::record::Arch::Aarch64 => "aarch64",
    });
    record["descriptor"] = descriptor_ref(&world.published);
    let evidence =
        world
            .pub_keys
            .evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    let track = Track {
        product: world.product.clone(),
        channel: Channel::parse("stable").unwrap(),
        os,
        arch,
    };
    let accepted = world.trust().accept(&track, &evidence, NOW).unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let staging = machine.prepare_staging(&lock, &world.library).unwrap();
    let staged = download::stage(
        Arc::new(FolderSource::new(&world.objects)),
        &accepted,
        &staging,
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    // Refuses while running.
    let err = machine
        .reactivate(
            &lock,
            &world.library,
            &staged,
            &accepted,
            std::slice::from_ref(&world.build),
        )
        .unwrap_err();
    assert!(matches!(err, InstallError::BuildInUse { .. }), "{err:?}");

    // Succeeds when not running and restores `.hub/release.sig`.
    let activated = machine
        .reactivate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
    assert_eq!(activated.build, world.build);
    assert_ne!(std::fs::read(&sig_path).unwrap(), b"corrupt");
    assert!(
        repair::verify_active_build(&machine, &world.trust(), &lock, &world.library, &[]).is_ok()
    );
}

#[cfg(windows)]
#[tokio::test]
async fn windows_readonly_hard_linked_file_is_repaired_without_touching_other_link() {
    let world = World::install("repair-win-ro", sample_files(), 65_536).await;
    let greeting = world.build_dir().join("data").join("greeting.txt");
    let original = std::fs::read(&greeting).unwrap();
    let outside = world._temp.path().join("ro-link.txt");
    std::fs::hard_link(&greeting, &outside).unwrap();

    let mut corrupted = original.clone();
    corrupted[0] ^= 0xCC;
    std::fs::write(&greeting, &corrupted).unwrap();
    let mut perms = std::fs::metadata(&greeting).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&greeting, perms).unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 1);
    assert_eq!(std::fs::read(&greeting).unwrap(), original);
    assert_eq!(std::fs::read(&outside).unwrap(), corrupted);

    // Clear readonly on outside so TempDir cleanup succeeds.
    #[allow(clippy::permissions_set_readonly_false)]
    {
        let mut p = std::fs::metadata(&outside).unwrap().permissions();
        p.set_readonly(false);
        std::fs::set_permissions(&outside, p).unwrap();
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_junction_in_build_is_removed_without_touching_target() {
    let world = World::install("repair-win-junction", sample_files(), 65_536).await;
    let target = world._temp.path().join("victim-target");
    std::fs::create_dir_all(&target).unwrap();
    let sentinel = target.join("precious.txt");
    std::fs::write(&sentinel, b"do not touch").unwrap();

    // 1. Replace `data/` subfolder with a junction to `target`.
    let data_dir = world.build_dir().join("data");
    let original_greeting = std::fs::read(data_dir.join("greeting.txt")).unwrap();
    std::fs::remove_dir_all(&data_dir).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&data_dir)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    // 2. Also plant an extra junction beside the build files.
    let extra_junction = world.build_dir().join("extra-link");
    let made2 = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&extra_junction)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made2.status.success(), "{made2:?}");

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();
    let repaired = repair::repair(
        &machine,
        &world.trust(),
        Arc::new(FolderSource::new(&world.objects)),
        &lock,
        &world.library,
        &[],
        &Options::default(),
        None,
    )
    .await
    .unwrap();

    assert_eq!(repaired.repaired_files, 2);
    assert_eq!(repaired.removed_extras, 1);
    assert!(!extra_junction.exists());
    assert_eq!(
        std::fs::read(data_dir.join("greeting.txt")).unwrap(),
        original_greeting
    );
    // Victim target and its sentinel file are completely untouched!
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not touch");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_open_file_blocks_repair_and_reactivate_even_with_empty_running() {
    use std::os::windows::fs::OpenOptionsExt;

    let world = World::install("repair-win-in-use", sample_files(), 65_536).await;
    let greeting = world.build_dir().join("data").join("greeting.txt");
    // Hold a file open with FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    // (simulating another user or a process that survived a hub restart, #69).
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(&greeting)
        .unwrap();

    let machine = world.machine();
    let lock = machine.lock(&world.product).unwrap();

    // 1. `verify_active_build` refuses with `RepairError::BuildInUse` even
    //    when `running` is empty.
    let err = repair::verify_active_build(&machine, &world.trust(), &lock, &world.library, &[])
        .unwrap_err();
    assert!(matches!(err, RepairError::BuildInUse { .. }), "{err:?}");

    // 2. `Machine::reactivate` also refuses with `InstallError::BuildInUse`.
    let (os, arch) = this_platform().unwrap();
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 1);
    record["build_id"] = json!("v1");
    record["os"] = json!(match os {
        hub_engine::record::Os::Windows => "windows",
        hub_engine::record::Os::Macos => "macos",
        hub_engine::record::Os::Linux => "linux",
    });
    record["arch"] = json!(match arch {
        hub_engine::record::Arch::X86_64 => "x86_64",
        hub_engine::record::Arch::Aarch64 => "aarch64",
    });
    record["descriptor"] = descriptor_ref(&world.published);
    let evidence =
        world
            .pub_keys
            .evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    let track = Track {
        product: world.product.clone(),
        channel: Channel::parse("stable").unwrap(),
        os,
        arch,
    };
    let accepted = world.trust().accept(&track, &evidence, NOW).unwrap();
    let staging = machine.prepare_staging(&lock, &world.library).unwrap();
    let staged = download::stage(
        Arc::new(FolderSource::new(&world.objects)),
        &accepted,
        &staging,
        &Options::default(),
        None,
    )
    .await
    .unwrap();
    let err = machine
        .reactivate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap_err();
    assert!(matches!(err, InstallError::BuildInUse { .. }), "{err:?}");

    // Once the external handle closes, both repair and reactivate succeed.
    drop(held);
    assert!(
        repair::verify_active_build(&machine, &world.trust(), &lock, &world.library, &[]).is_ok()
    );
    machine
        .reactivate(&lock, &world.library, &staged, &accepted, &[])
        .unwrap();
}
