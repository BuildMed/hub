//! Launching an installed product, offline (#13). Builds are published,
//! staged and activated for real (#11, #12); the product they launch is this
//! test binary itself, which `launch_child` turns into a small program that
//! reports its arguments, working directory and `PATH`. Refusals use a
//! spawner that records what it would start.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use common::publish::{Published, file, publish_entry, text};
use common::temp::TempDir;
use common::*;
use hub_engine::download::{FolderSource, Options, stage};
use hub_engine::elevation::Elevation;
use hub_engine::id::{BuildId, ProductId};
use hub_engine::install::{KeptBecause, Machine};
use hub_engine::launch::{ExitCode, LaunchError, Launcher, Plan, Process, Spawn, this_platform};
use hub_engine::trust::{Embedded, Evidence, Trust};
use serde_json::{Value, json};

const PRODUCT: &str = "hub-test-app";
/// The marker that makes this test binary act as the launched product.
const CHILD: &str = "buildmed-launch-child";
/// Where the executable sits in every test build.
const EXE: &str = "bin/app.exe";

// ---- The launched product ----

/// Does nothing in a normal test run. Launched with `CHILD`, it is the
/// product: `echo <out> <args…>` writes its arguments, working directory and
/// `PATH` to `<out>`; `parent <out>` starts `late <out>` and exits at once;
/// `late <out>` waits a moment, then writes `<out>`.
#[test]
fn launch_child() {
    let args: Vec<String> = std::env::args().collect();
    let Some(i) = args.iter().position(|a| a == CHILD) else {
        return;
    };
    let (mode, out) = (args[i + 1].as_str(), PathBuf::from(&args[i + 2]));
    match mode {
        "echo" => {
            let report = json!({
                "args": &args[i + 3..],
                "cwd": std::env::current_dir().unwrap(),
                "path": std::env::var_os("PATH").map(|p| p.to_string_lossy().into_owned()),
            });
            std::fs::write(out, serde_json::to_vec(&report).unwrap()).unwrap();
        }
        "parent" => {
            // Deliberately not waited for: the product exits before its child.
            #[allow(clippy::zombie_processes)]
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(child_args("late", &out, &[]))
                .spawn()
                .unwrap();
        }
        "late" => {
            std::thread::sleep(Duration::from_millis(1500));
            std::fs::write(out, b"done").unwrap();
        }
        other => panic!("unknown child mode {other}"),
    }
}

/// The arguments that make this binary run only `launch_child`, as `mode`.
/// None may start with `-` beyond libtest's own, which would read it as an option.
fn child_args(mode: &str, out: &Path, extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "launch_child".to_owned(),
        "--exact".to_owned(),
        CHILD.to_owned(),
        mode.to_owned(),
        out.to_str().unwrap().to_owned(),
    ];
    args.extend(extra.iter().map(|s| s.to_string()));
    args
}

// ---- A machine with an installed product ----

struct World {
    _tmp: TempDir,
    root: PathBuf,
    state: PathBuf,
    library: PathBuf,
}

impl World {
    fn new(label: &str) -> Self {
        let tmp = TempDir::new(label);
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

    fn build_dir(&self, build: &str) -> PathBuf {
        self.library.join(PRODUCT).join("builds").join(build)
    }

    fn out(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Publishes, stages and activates `published` as `build_id`, with the
    /// running builds `running`.
    async fn install(&self, published: &Published, build_id: &str, running: &[BuildId]) {
        self.install_with(published, build_id, running, |_| {})
            .await;
    }

    async fn install_with(
        &self,
        published: &Published,
        build_id: &str,
        running: &[BuildId],
        edit_record: impl FnOnce(&mut Value),
    ) {
        let source = self.root.join(format!("source-{build_id}"));
        published.write_to(&source);
        let evidence = evidence(published, build_id, edit_record);
        let store = MemStore::default();
        let accepted = Trust::new(embedded(&[]), &store)
            .accept(&evidence, NOW)
            .unwrap();
        let machine = self.machine();
        let lock = machine.lock(&product()).unwrap();
        let staging = machine.prepare_staging(&lock, &self.library).unwrap();
        let staged = stage(
            Arc::new(FolderSource::new(source)),
            &accepted,
            &staging,
            &Options::default(),
            None,
        )
        .await
        .unwrap();
        machine
            .activate(&lock, &self.library, &staged, &evidence, running)
            .unwrap();
    }
}

fn embedded(revoked: &[u64]) -> Embedded {
    Embedded::parse(&Publisher::new().embedded(1, revoked, json!([]))).unwrap()
}

/// Signed evidence for `published` as build `build_id`, for this platform.
fn evidence(published: &Published, build_id: &str, edit: impl FnOnce(&mut Value)) -> Evidence {
    let key = TestKey::new("release-1");
    let mut record = record_value(&key, 1, 1);
    record["descriptor"] = json!({
        "blake3": published.descriptor_hex(),
        "size": published.descriptor.len(),
    });
    record["build_id"] = json!(build_id);
    let (os, arch) = this_platform().expect("a supported platform");
    record["os"] = serde_json::to_value(os).unwrap();
    record["arch"] = serde_json::to_value(arch).unwrap();
    edit(&mut record);
    Publisher::new().evidence_with(&key, key_auth_json(1, 1, &key), record, 1, 1)
}

fn product() -> ProductId {
    ProductId::parse(PRODUCT).unwrap()
}

fn build(id: &str) -> BuildId {
    BuildId::parse(id).unwrap()
}

/// A build whose executable is this test binary, started with `arguments`.
fn app(arguments: &[String], working_directory: Option<&str>, greeting: &str) -> Published {
    let mut exe = file(
        EXE,
        std::fs::read(std::env::current_exe().unwrap()).unwrap(),
    );
    exe.executable = true;
    let mut entry = json!({ "arguments": arguments });
    if let Some(dir) = working_directory {
        entry["working_directory"] = json!(dir);
    }
    publish_entry(
        vec![
            exe,
            file("data/greeting.txt", text(greeting, 100)),
            file("data/more/deep.txt", text("deep ", 100)),
        ],
        1024 * 1024,
        entry,
    )
}

fn standard() -> std::io::Result<Elevation> {
    Ok(Elevation::Standard)
}

// ---- A spawner that only records ----

#[derive(Clone, Default)]
struct Recorder {
    plans: Arc<Mutex<Vec<Plan>>>,
    /// Set to let every recorded process exit.
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl Recorder {
    fn plans(&self) -> Vec<Plan> {
        self.plans.lock().unwrap().clone()
    }

    fn finish(&self) {
        *self.done.0.lock().unwrap() = true;
        self.done.1.notify_all();
    }
}

struct Recorded(Arc<(Mutex<bool>, Condvar)>);

impl Process for Recorded {
    fn wait(&mut self) -> std::io::Result<ExitCode> {
        let mut done = self.0.0.lock().unwrap();
        while !*done {
            done = self.0.1.wait(done).unwrap();
        }
        Ok(ExitCode { code: Some(0) })
    }

    fn is_running(&mut self) -> std::io::Result<bool> {
        Ok(!*self.0.0.lock().unwrap())
    }
}

impl Spawn for Recorder {
    fn spawn(&self, plan: &Plan) -> std::io::Result<Box<dyn Process>> {
        self.plans.lock().unwrap().push(plan.clone());
        Ok(Box::new(Recorded(self.done.clone())))
    }
}

fn recorder() -> (Launcher<Recorder>, Recorder) {
    let r = Recorder::default();
    (
        Launcher::with_spawner(r.clone()).with_elevation(standard),
        r,
    )
}

fn launch_with<P: Spawn>(
    world: &World,
    launcher: &Launcher<P>,
    revoked: &[u64],
) -> Result<hub_engine::launch::Launched, LaunchError> {
    let store = MemStore::default();
    launcher.launch(
        &world.machine(),
        &Trust::new(embedded(revoked), &store),
        &world.library,
        &product(),
    )
}

async fn installed(label: &str) -> World {
    let world = World::new(label);
    world.install(&app(&[], None, "v1 "), "v1", &[]).await;
    world
}

// ---- Launching for real ----

#[tokio::test(flavor = "multi_thread")]
async fn launches_the_entry_point_with_its_arguments_and_the_build_root() {
    let world = World::new("launch-real");
    let out = world.out("echo.json");
    let awkward = [
        "plain",
        "with space",
        r#"say "hi""#,
        r"trailing\",
        r#"back\"slash"#,
        "é 中文",
    ];
    let arguments = child_args("echo", &out, &awkward);
    world
        .install(&app(&arguments, None, "v1 "), "v1", &[])
        .await;

    let launcher = Launcher::new().with_elevation(standard);
    let launched = launch_with(&world, &launcher, &[]).unwrap();
    assert_eq!(launcher.running().builds(&product()), [build("v1")]);
    let exited = tokio::task::spawn_blocking(move || launched.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exited.exit.code, Some(0));
    assert_eq!(exited.build, build("v1"));
    assert!(launcher.running().builds(&product()).is_empty());

    let report: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let got: Vec<&str> = report["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(got, awkward);
    let cwd = PathBuf::from(report["cwd"].as_str().unwrap());
    assert_eq!(
        std::fs::canonicalize(cwd).unwrap(),
        std::fs::canonicalize(world.build_dir("v1")).unwrap()
    );
    if let Some(path) = report["path"].as_str() {
        let library = world.library.to_str().unwrap().to_lowercase();
        assert!(!path.to_lowercase().contains(&library), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_runs_until_every_process_it_started_has_exited() {
    let world = World::new("launch-tree");
    let out = world.out("late.txt");
    let arguments = child_args("parent", &out, &[]);
    world
        .install(&app(&arguments, None, "v1 "), "v1", &[])
        .await;

    let launcher = Launcher::new().with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(launched.is_running().unwrap());
    let exited = tokio::task::spawn_blocking(move || launched.wait())
        .await
        .unwrap()
        .unwrap();
    // The first process exited at once; its child wrote this just before it exited.
    assert_eq!(std::fs::read(&out).unwrap(), b"done");
    assert_eq!(exited.exit.code, Some(0));
}

// ---- What is started ----

#[tokio::test]
async fn the_descriptors_working_directory_is_used_and_resolved_inside_the_build() {
    let world = World::new("launch-cwd");
    let arguments = vec!["--fullscreen".to_owned(), "x y".to_owned()];
    world
        .install(&app(&arguments, Some("data/more"), "v1 "), "v1", &[])
        .await;
    let (launcher, r) = recorder();
    launch_with(&world, &launcher, &[]).unwrap();
    let plan = &r.plans()[0];
    let build_dir = std::fs::canonicalize(world.build_dir("v1")).unwrap();
    assert_eq!(plan.arguments, arguments);
    assert_eq!(
        std::fs::canonicalize(&plan.working_directory).unwrap(),
        build_dir.join("data").join("more")
    );
    assert_eq!(
        std::fs::canonicalize(&plan.program).unwrap(),
        build_dir.join("bin").join("app.exe")
    );
    assert!(plan.program.is_absolute());
}

// ---- Refusals ----

#[tokio::test]
async fn an_elevated_hub_launches_nothing() {
    let world = installed("launch-elevated").await;
    let r = Recorder::default();
    let elevated = Launcher::with_spawner(r.clone()).with_elevation(|| Ok(Elevation::Elevated));
    assert!(matches!(
        launch_with(&world, &elevated, &[]),
        Err(LaunchError::Elevated)
    ));
    let failed = Launcher::with_spawner(r.clone())
        .with_elevation(|| Err(std::io::Error::from_raw_os_error(5)));
    assert!(matches!(
        launch_with(&world, &failed, &[]),
        Err(LaunchError::ElevationUnknown(_))
    ));
    // UAC off: the hub carries on after its warning (ADR 0004's third row).
    let always = Launcher::with_spawner(r.clone()).with_elevation(|| Ok(Elevation::AlwaysElevated));
    launch_with(&world, &always, &[]).unwrap();
    assert_eq!(r.plans().len(), 1);
}

#[tokio::test]
async fn a_product_being_updated_is_busy_and_one_not_installed_is_reported() {
    let world = installed("launch-busy").await;
    let (launcher, r) = recorder();
    let machine = world.machine();
    let lock = machine.lock(&product()).unwrap();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Busy)
    ));
    drop(lock);
    std::fs::remove_file(world.library.join(PRODUCT).join("receipt.json")).unwrap();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::NotInstalled)
    ));
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_revoked_epoch_doesnt_launch() {
    let world = installed("launch-revoked").await;
    let (launcher, r) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[1]),
        Err(LaunchError::Trust(_))
    ));
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_build_for_another_platform_doesnt_launch() {
    let world = World::new("launch-platform");
    let other = if cfg!(windows) { "linux" } else { "windows" };
    world
        .install_with(&app(&[], None, "v1 "), "v1", &[], |r| {
            r["os"] = json!(other)
        })
        .await;
    let (launcher, _) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::WrongPlatform { .. })
    ));
}

#[tokio::test]
async fn the_receipt_must_name_the_signed_build() {
    let world = installed("launch-receipt").await;
    let receipt = world.library.join(PRODUCT).join("receipt.json");
    let mut value: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    value["descriptor"] = json!("0".repeat(64));
    std::fs::write(&receipt, serde_json::to_vec(&value).unwrap()).unwrap();
    let (launcher, _) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::WrongBuild(_))
    ));
}

#[tokio::test]
async fn anything_the_descriptor_doesnt_list_blocks_the_launch() {
    let (launcher, r) = recorder();
    let cases: [(&str, &str); 4] = [
        ("planted.dll", "extra at the root"),
        ("bin/version.dll", "extra beside the exe"),
        (".hub/notes.txt", "extra evidence"),
        (".hub/roots/3.json", "a root after a gap"),
    ];
    for (planted, why) in cases {
        let world = installed("launch-extra").await;
        std::fs::write(world.build_dir("v1").join(planted), b"x").unwrap();
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        assert!(
            matches!(
                err,
                LaunchError::ExtraFile { .. } | LaunchError::Evidence { .. }
            ),
            "{why}: {err:?}"
        );
    }
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_missing_file_or_evidence_blocks_the_launch() {
    let (launcher, _) = recorder();
    for (gone, dir) in [
        ("data/greeting.txt", false),
        ("data/more", true),
        (".hub/key-auth.sig", false),
        (".hub/roots", true),
    ] {
        let world = installed("launch-missing").await;
        let path = world.build_dir("v1").join(gone);
        if dir {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        assert!(
            matches!(
                err,
                LaunchError::MissingFile { .. } | LaunchError::Evidence { .. }
            ),
            "{gone}: {err:?}"
        );
    }
}

#[tokio::test]
async fn a_changed_executable_blocks_the_launch() {
    let world = installed("launch-tampered").await;
    let exe = world.build_dir("v1").join(EXE);
    let mut bytes = std::fs::read(&exe).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    // A new file at the same name, as an attacker without the old handle would.
    std::fs::remove_file(&exe).unwrap();
    std::fs::write(&exe, &bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (launcher, r) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Tampered { .. })
    ));
    assert!(r.plans().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn links_in_the_build_are_refused() {
    use std::os::unix::fs::symlink;
    let (launcher, _) = recorder();
    // The executable's folder, swapped for a link to a copy of itself.
    let world = installed("launch-link").await;
    let bin = world.build_dir("v1").join("bin");
    let elsewhere = world.out("bin-copy");
    std::fs::rename(&bin, &elsewhere).unwrap();
    symlink(&elsewhere, &bin).unwrap();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Unsafe { .. })
    ));
    // The build folder itself.
    let world = installed("launch-link-build").await;
    let build_dir = world.build_dir("v1");
    let moved = world.out("v1-moved");
    std::fs::rename(&build_dir, &moved).unwrap();
    symlink(&moved, &build_dir).unwrap();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Unsafe { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn an_executable_without_its_mode_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let world = installed("launch-mode").await;
    let exe = world.build_dir("v1").join(EXE);
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o775)).unwrap();
    let (launcher, _) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Tampered { .. })
    ));
}

// ---- Running builds and old builds ----

#[tokio::test]
async fn a_running_build_is_kept_by_an_update_and_collected_after_exit() {
    let world = installed("launch-running").await;
    let (launcher, r) = recorder();
    let launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(launcher.running().is_running(&product()));

    // An update while v1 runs: v1 is kept.
    world
        .install(
            &app(&[], None, "v2 "),
            "v2",
            &launcher.running().builds(&product()),
        )
        .await;
    assert!(world.build_dir("v1").exists());
    let machine = world.machine();
    let lock = machine.lock(&product()).unwrap();
    let kept = machine
        .collect_old_builds(
            &lock,
            &world.library,
            &launcher.running().builds(&product()),
        )
        .unwrap();
    assert_eq!(kept.kept, [("v1".to_owned(), KeptBecause::Running)]);
    drop(lock);

    // v1 exits: it is collected.
    r.finish();
    let exited = launched.wait().unwrap();
    assert!(!launcher.running().is_running(&product()));
    let collected = launcher.collect_after_exit(&machine, &exited).unwrap();
    assert_eq!(collected.removed, ["v1"]);
    assert!(!world.build_dir("v1").exists());
    assert!(world.build_dir("v2").exists());
}

#[tokio::test]
async fn a_failed_start_isnt_counted_as_running() {
    struct Fails;
    impl Spawn for Fails {
        fn spawn(&self, _: &Plan) -> std::io::Result<Box<dyn Process>> {
            Err(std::io::Error::other("no"))
        }
    }
    let world = installed("launch-fails").await;
    let launcher = Launcher::with_spawner(Fails).with_elevation(standard);
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Spawn(_))
    ));
    assert!(!launcher.running().is_running(&product()));
    // The lock was released.
    world.machine().lock(&product()).unwrap();
}

// ---- Windows: the pinned executable ----

/// While the entry executable is pinned, nobody can write, rename or delete
/// it, nor rename a folder above it; reading (and so starting it) still works.
#[cfg(windows)]
#[test]
fn a_pinned_file_cant_be_changed_or_moved_away() {
    use hub_engine::install::fs::{Fs, OsFs};
    let tmp = TempDir::new("launch-pinned");
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let folder = root.join("a").join("b");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("x.exe");
    std::fs::write(&file, b"bytes").unwrap();

    let dir = OsFs.open_path(&folder).unwrap();
    let pinned = OsFs.open_pinned(&dir, "x.exe").unwrap();
    assert!(std::fs::OpenOptions::new().write(true).open(&file).is_err());
    assert!(std::fs::rename(&file, folder.join("y.exe")).is_err());
    assert!(std::fs::remove_file(&file).is_err());
    assert!(std::fs::rename(root.join("a"), root.join("moved")).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"bytes");
    drop(pinned);
    drop(dir);
    std::fs::rename(root.join("a"), root.join("moved")).unwrap();
}
