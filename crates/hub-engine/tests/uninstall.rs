//! Engine uninstall tests (#22; ADR 0004, "Uninstall").

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::publish::{Published, descriptor_ref, file, noise, publish, text};
use common::temp::TempDir;
use common::{NOW, Publisher, TestKey, key_auth_json, record_value};
use hub_engine::download::{self, FolderSource, Options, Track};
use hub_engine::id::{BuildId, Channel, ProductId};
#[cfg(windows)]
use hub_engine::install::InstallError;
use hub_engine::install::Machine;
use hub_engine::launch::{RunningBuilds, this_platform};
use hub_engine::trust::{Embedded, Trust};
use hub_engine::uninstall::{self, UninstallError};
use serde_json::json;

struct World {
    _temp: TempDir,
    root: PathBuf,
    library: PathBuf,
    state: PathBuf,
    objects: PathBuf,
    player_data: PathBuf,
    pub_keys: Publisher,
    store: common::MemStore,
}

impl World {
    fn new(label: &str) -> Self {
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
        let player_data = root.join("PlayerData");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(state.join("index")).unwrap();
        std::fs::create_dir_all(state.join("locks")).unwrap();
        std::fs::create_dir_all(&objects).unwrap();
        std::fs::create_dir_all(&player_data).unwrap();
        std::fs::write(player_data.join("save1.sav"), b"player progress").unwrap();

        Self {
            _temp: temp,
            root,
            library,
            state,
            objects,
            player_data,
            pub_keys: Publisher::new(),
            store: common::MemStore::default(),
        }
    }

    async fn install_in(
        &self,
        library: &Path,
        product_name: &str,
        build_id: &str,
        seq: u64,
    ) -> Published {
        let mut exe = file(
            "app.exe",
            noise(&format!("{product_name}-{build_id}-exe"), 2048),
        );
        exe.executable = true;
        let data = file(
            "data/greeting.txt",
            text(&format!("hello {build_id}\n"), 512),
        );
        let published = publish(vec![exe, data], 65_536);
        published.write_to(&self.objects);

        let (os, arch) = this_platform().unwrap();
        let release = TestKey::new("release-1");
        let mut record = record_value(&release, 1, seq);
        record["product"] = json!(product_name);
        record["build_id"] = json!(build_id);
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
        let mut auth = key_auth_json(1, 1, &release);
        auth["products"] = json!(["hub-test-app", "medsim"]);
        let evidence = self.pub_keys.evidence_with(&release, auth, record, 1, 1);

        let product = ProductId::parse(product_name).unwrap();
        let track = Track {
            product: product.clone(),
            channel: Channel::parse("stable").unwrap(),
            os,
            arch,
        };
        let accepted = self.trust().accept(&track, &evidence, NOW).unwrap();
        let machine = self.machine();
        let lock = machine.lock(&product).unwrap();
        let staging = machine.prepare_staging(&lock, library).unwrap();
        let staged = download::stage(
            Arc::new(FolderSource::new(&self.objects)),
            &accepted,
            &staging,
            &Options::default(),
            None,
        )
        .await
        .unwrap();
        machine
            .activate(&lock, library, &staged, &accepted, &[])
            .unwrap();
        published
    }

    fn machine(&self) -> Machine {
        Machine::new(&self.state, vec![self.library.clone()])
    }

    fn trust(&self) -> Trust<&common::MemStore> {
        let embedded = Embedded::parse(&self.pub_keys.embedded(1, &[], json!([]))).unwrap();
        Trust::new(embedded, &self.store)
    }
}

#[tokio::test]
async fn clean_uninstall_removes_managed_folder_keeps_player_data_and_updates_index() {
    let world = World::new("uninstall-clean");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let product = ProductId::parse("hub-test-app").unwrap();
    let product_dir = world.library.join("hub-test-app");
    assert!(product_dir.is_dir());

    let machine = world.machine();
    assert!(machine.index().unwrap().index.product(&product).is_some());

    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[]).unwrap();
    drop(lock);

    assert!(uninstalled.folder_removed);
    assert!(uninstalled.left_behind.is_empty());
    assert!(uninstalled.warnings.is_empty());
    assert!(!product_dir.exists());
    // Player data outside the product folder is completely untouched.
    assert_eq!(
        std::fs::read(world.player_data.join("save1.sav")).unwrap(),
        b"player progress"
    );
    // Hub index no longer lists the product.
    assert!(machine.index().unwrap().index.product(&product).is_none());
}

#[tokio::test]
async fn unmanaged_files_inside_product_folder_are_kept_and_reported() {
    let world = World::new("uninstall-unmanaged-inside");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let product = ProductId::parse("hub-test-app").unwrap();
    let product_dir = world.library.join("hub-test-app");
    let notes = product_dir.join("my-notes.txt");
    let custom_mod = product_dir.join("builds").join("v1").join("custom.txt");
    std::fs::write(&notes, b"keep me").unwrap();
    std::fs::write(&custom_mod, b"keep mod").unwrap();

    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[]).unwrap();
    drop(lock);

    assert!(!uninstalled.folder_removed);
    assert_eq!(uninstalled.left_behind.len(), 2);
    // Both unmanaged files survived untouched.
    assert_eq!(std::fs::read(&notes).unwrap(), b"keep me");
    assert_eq!(std::fs::read(&custom_mod).unwrap(), b"keep mod");
    // Managed files, receipt and `.hub/` are gone, and index is updated.
    assert!(!product_dir.join("receipt.json").exists());
    assert!(
        !product_dir
            .join("builds")
            .join("v1")
            .join("app.exe")
            .exists()
    );
    assert!(!product_dir.join("builds").join("v1").join(".hub").exists());
    assert!(machine.index().unwrap().index.product(&product).is_none());
}

#[tokio::test]
async fn refuses_unmanaged_and_unverified_folders_without_deleting_anything() {
    let world = World::new("uninstall-refuse-unverified");
    let machine = world.machine();
    let product = ProductId::parse("hub-test-app").unwrap();
    let product_dir = world.library.join("hub-test-app");

    // 1. Plain unmanaged folder with no receipt.
    std::fs::create_dir_all(&product_dir).unwrap();
    let personal = product_dir.join("important.txt");
    std::fs::write(&personal, b"user file").unwrap();
    {
        let lock = machine.lock(&product).unwrap();
        let err =
            uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[])
                .unwrap_err();
        assert!(matches!(err, UninstallError::Unverified { .. }), "{err:?}");
    }
    assert_eq!(std::fs::read(&personal).unwrap(), b"user file");

    // 2. Folder with garbage receipt.
    std::fs::write(product_dir.join("receipt.json"), b"not json").unwrap();
    {
        let lock = machine.lock(&product).unwrap();
        let err =
            uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[])
                .unwrap_err();
        assert!(matches!(err, UninstallError::Unverified { .. }), "{err:?}");
    }
    assert_eq!(std::fs::read(&personal).unwrap(), b"user file");
    std::fs::remove_dir_all(&product_dir).unwrap();

    // 3. Valid install whose `.hub/release.sig` was forged/tampered.
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;
    std::fs::write(
        product_dir
            .join("builds")
            .join("v1")
            .join(".hub")
            .join("release.sig"),
        b"forged",
    )
    .unwrap();
    {
        let lock = machine.lock(&product).unwrap();
        let err =
            uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[])
                .unwrap_err();
        assert!(matches!(err, UninstallError::Unverified { .. }), "{err:?}");
    }
    assert!(
        product_dir
            .join("builds")
            .join("v1")
            .join("app.exe")
            .exists()
    );

    // 4. Valid install copied to another folder (receipt path mismatch).
    let other_lib = world.root.join("CopiedLibrary");
    let copied = other_lib.join("hub-test-app");
    copy_dir_all(&product_dir, &copied);
    {
        let lock = machine.lock(&product).unwrap();
        let err = uninstall::uninstall_product(&machine, &world.trust(), &lock, &other_lib, &[])
            .unwrap_err();
        assert!(matches!(err, UninstallError::Unverified { .. }), "{err:?}");
    }
    assert!(copied.join("builds").join("v1").join("app.exe").exists());
}

#[tokio::test]
async fn revoked_epoch_build_can_still_be_uninstalled() {
    let mut world = World::new("uninstall-revoked");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    // Advance trust to root v2 revoking epoch 1.
    world
        .pub_keys
        .push_root("root-2", &[(1, "release-1", "revoked")]);
    let embedded = Embedded::parse(&world.pub_keys.embedded(2, &[], json!([]))).unwrap();
    let trust = Trust::new(embedded, &world.store);

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &trust, &lock, &world.library, &[]).unwrap();
    assert!(uninstalled.folder_removed);
    assert!(!world.library.join("hub-test-app").exists());
}

#[tokio::test]
async fn running_build_refuses_uninstall() {
    let world = World::new("uninstall-running");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let product = ProductId::parse("hub-test-app").unwrap();
    let build = BuildId::parse("v1").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let err = uninstall::uninstall_product(
        &machine,
        &world.trust(),
        &lock,
        &world.library,
        std::slice::from_ref(&build),
    )
    .unwrap_err();

    assert!(matches!(err, UninstallError::BuildInUse { .. }), "{err:?}");
    assert!(
        world
            .library
            .join("hub-test-app")
            .join("receipt.json")
            .exists()
    );
    assert!(machine.index().unwrap().index.product(&product).is_some());
}

#[tokio::test]
async fn uninstall_cleans_verified_reactivate_aside_and_trash_folders() {
    let world = World::new("uninstall-aside-trash");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let builds_dir = world.library.join("hub-test-app").join("builds");
    let verified_aside = builds_dir.join("~old-v1-1234-0");
    let verified_trash = builds_dir.join("~trash-v1");
    copy_dir_all(&builds_dir.join("v1"), &verified_aside);
    copy_dir_all(&builds_dir.join("v1"), &verified_trash);

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[]).unwrap();
    drop(lock);

    assert!(uninstalled.folder_removed);
    assert!(
        uninstalled.left_behind.is_empty(),
        "{:?}",
        uninstalled.left_behind
    );
    assert!(!verified_aside.exists());
    assert!(!verified_trash.exists());
    assert!(!world.library.join("hub-test-app").exists());
}

#[tokio::test]
async fn uninstall_all_clears_state_when_all_removed_and_keeps_it_when_blocked() {
    // 1. Two products across two Libraries -> both removed, state\index\ and state\locks\ emptied.
    let world = World::new("uninstall-all-clean");
    let second_lib = world.root.join("SecondLibrary");
    std::fs::create_dir_all(&second_lib).unwrap();
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;
    world.install_in(&second_lib, "medsim", "v1", 1).await;

    let machine = world.machine();
    let running = RunningBuilds::default();
    let report = uninstall::uninstall_all_products(&machine, &world.trust(), &running).unwrap();

    assert_eq!(report.removed.len(), 2);
    assert!(report.left_behind.is_empty(), "{:?}", report.left_behind);
    assert!(report.state_cleared);
    assert!(!world.library.join("hub-test-app").exists());
    assert!(!second_lib.join("medsim").exists());
    // Folders state\index\ and state\locks\ stay, with no files inside them.
    assert!(world.state.join("index").is_dir());
    assert!(world.state.join("locks").is_dir());
    assert_eq!(
        std::fs::read_dir(world.state.join("index"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        std::fs::read_dir(world.state.join("locks"))
            .unwrap()
            .count(),
        0
    );

    // 2. When one product folder is unverified (blocker), the valid one is still
    //    removed while state\index\ stays intact so nothing is lost.
    let world2 = World::new("uninstall-all-blocked");
    world2
        .install_in(&world2.library, "hub-test-app", "v1", 1)
        .await;
    let fake_medsim = world2.library.join("medsim");
    std::fs::create_dir_all(&fake_medsim).unwrap();
    std::fs::write(fake_medsim.join("notes.txt"), b"unmanaged").unwrap();

    let machine2 = world2.machine();
    let report2 = uninstall::uninstall_all_products(&machine2, &world2.trust(), &running).unwrap();
    assert_eq!(report2.removed.len(), 1);
    assert!(!report2.state_cleared);
    assert_eq!(report2.left_behind.len(), 1);
    assert!(fake_medsim.join("notes.txt").exists());
    assert!(!world2.library.join("hub-test-app").exists());
    assert!(world2.state.join("index").join("index.json").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn windows_junction_inside_build_is_never_followed() {
    let world = World::new("uninstall-win-junction");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let target = world.root.join("victim-target");
    std::fs::create_dir_all(&target).unwrap();
    let sentinel = target.join("keep.txt");
    std::fs::write(&sentinel, b"must survive").unwrap();

    let junction = world
        .library
        .join("hub-test-app")
        .join("builds")
        .join("v1")
        .join("planted-junction");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[]).unwrap();
    drop(lock);

    assert!(!uninstalled.folder_removed);
    assert!(
        uninstalled
            .left_behind
            .iter()
            .any(|l| l.path.ends_with("planted-junction")),
        "{:?}",
        uninstalled.left_behind
    );
    // Victim target and its sentinel file are completely untouched!
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"must survive");
    // Managed build files are gone.
    assert!(
        !world
            .library
            .join("hub-test-app")
            .join("receipt.json")
            .exists()
    );
    std::fs::remove_dir(&junction).unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_readonly_managed_file_is_removed() {
    let world = World::new("uninstall-win-ro");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;
    let greeting = world
        .library
        .join("hub-test-app")
        .join("builds")
        .join("v1")
        .join("data")
        .join("greeting.txt");
    let mut perms = std::fs::metadata(&greeting).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&greeting, perms).unwrap();

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let uninstalled =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[]).unwrap();
    assert!(uninstalled.folder_removed);
    assert!(!world.library.join("hub-test-app").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn windows_library_junction_is_refused() {
    let world = World::new("uninstall-win-lib-junction");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let link_lib = world.root.join("LinkLibrary");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link_lib)
        .arg(&world.library)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let lock = machine.lock(&product).unwrap();
    let err =
        uninstall::uninstall_product(&machine, &world.trust(), &lock, &link_lib, &[]).unwrap_err();
    assert!(
        matches!(err, UninstallError::Install(InstallError::Unsafe { .. })),
        "{err:?}"
    );
    // Real product folder is untouched.
    assert!(
        world
            .library
            .join("hub-test-app")
            .join("receipt.json")
            .exists()
    );
    std::fs::remove_dir(&link_lib).unwrap();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_open_file_in_active_or_trash_build_blocks_uninstall_and_headless() {
    use std::os::windows::fs::OpenOptionsExt;

    let world = World::new("uninstall-win-in-use");
    world
        .install_in(&world.library, "hub-test-app", "v1", 1)
        .await;

    let builds_dir = world.library.join("hub-test-app").join("builds");
    let trash_dir = builds_dir.join("~trash-v1");
    copy_dir_all(&builds_dir.join("v1"), &trash_dir);

    let product = ProductId::parse("hub-test-app").unwrap();
    let machine = world.machine();
    let running = RunningBuilds::default();

    // 1. Holding a file open in the active build blocks both `uninstall_product`
    //    and `uninstall_all_products` (with empty `RunningBuilds`, #69).
    let held_active = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(builds_dir.join("v1").join("data").join("greeting.txt"))
        .unwrap();
    {
        let lock = machine.lock(&product).unwrap();
        let err =
            uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[])
                .unwrap_err();
        assert!(matches!(err, UninstallError::BuildInUse { .. }), "{err:?}");
    }
    let report = uninstall::uninstall_all_products(&machine, &world.trust(), &running).unwrap();
    assert!(report.removed.is_empty());
    assert!(!report.state_cleared);
    assert_eq!(report.left_behind.len(), 1);
    assert!(
        world
            .library
            .join("hub-test-app")
            .join("receipt.json")
            .exists()
    );
    drop(held_active);

    // 2. Holding a file open in a sibling `~trash-v1` build also blocks
    //    uninstalling the product whole before anything is deleted.
    let held_trash = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2 | 0x4)
        .open(trash_dir.join("data").join("greeting.txt"))
        .unwrap();
    {
        let lock = machine.lock(&product).unwrap();
        let err =
            uninstall::uninstall_product(&machine, &world.trust(), &lock, &world.library, &[])
                .unwrap_err();
        assert!(matches!(err, UninstallError::BuildInUse { .. }), "{err:?}");
    }
    assert!(
        world
            .library
            .join("hub-test-app")
            .join("receipt.json")
            .exists()
    );
    drop(held_trash);

    // 3. Once no file is open, `uninstall_all_products` removes both builds
    //    and clears machine state.
    let report = uninstall::uninstall_all_products(&machine, &world.trust(), &running).unwrap();
    assert_eq!(report.removed.len(), 1);
    assert!(report.left_behind.is_empty(), "{:?}", report.left_behind);
    assert!(report.state_cleared);
    assert!(!world.library.join("hub-test-app").exists());
}

fn copy_dir_all(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}
