//! Launching an installed product, offline (#13). Builds are published,
//! staged and activated for real (#11, #12); the product they launch is this
//! test binary itself, which `launch_child` turns into a small program that
//! reports its arguments, working directory and `PATH`. Refusals use a
//! spawner that records what it would start.

mod common;

use std::io::{PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use common::publish::{Published, TestFile, file, noise, publish_entry, text};
use common::temp::TempDir;
use common::*;
use hub_engine::download::{Cancel, FolderSource, Options, stage};
use hub_engine::elevation::Elevation;
use hub_engine::id::{BuildId, ProductId};
use hub_engine::install::fs::{DirEntry, FileMeta, Fs, FsError, OsFs};
use hub_engine::install::{KeptBecause, Machine};
use hub_engine::launch::pass::{
    Answered, LaunchPass, Limits, PassIssuer, PassRequest, Pipes, Refusal,
};
use hub_engine::launch::{
    ExitCode, LaunchError, Launcher, Plan, Process, RunningBuilds, Spawn, Started, this_platform,
};
use hub_engine::trust::{Embedded, Evidence, Trust, TrustError};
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
        "quick-parent" => {
            #[allow(clippy::zombie_processes)]
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(child_args("quick-late", &out, &[]))
                .spawn()
                .unwrap();
        }
        "quick-late" => {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::write(out, b"quick").unwrap();
        }
        "tree" => {
            #[allow(clippy::zombie_processes)]
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(child_args("tree-child", &out, &[]))
                .spawn()
                .unwrap();
            std::thread::sleep(Duration::from_secs(60));
        }
        "tree-child" => {
            std::fs::write(out.with_extension("begun"), b"").unwrap();
            std::thread::sleep(Duration::from_secs(1));
            std::fs::write(out, b"still here").unwrap();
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

    /// Publishes, stages and activates `published` as `build_id`, keeping
    /// the builds `running` holds (read under the product's lock).
    async fn install(
        &self,
        published: &Published,
        build_id: &str,
        running: Option<&RunningBuilds>,
    ) {
        self.install_with(published, build_id, running, |_| {})
            .await;
    }

    async fn install_with(
        &self,
        published: &Published,
        build_id: &str,
        running: Option<&RunningBuilds>,
        edit_record: impl FnOnce(&mut Value),
    ) {
        let source = self.root.join(format!("source-{build_id}"));
        published.write_to(&source);
        let evidence = evidence(published, build_id, edit_record);
        let store = MemStore::default();
        // Some launch fixtures deliberately install for a different platform.
        let record = hub_engine::record::ReleaseRecord::parse(&evidence.record.bytes).unwrap();
        let requested = hub_engine::trust::Track {
            os: record.os(),
            arch: record.arch(),
            ..common::test_track()
        };
        let accepted = Trust::new(embedded(&[]), &store)
            .accept(&requested, &evidence, NOW)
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
            .activate(
                &lock,
                &self.library,
                &staged,
                &accepted,
                &running.map(|r| r.builds(&lock)).unwrap_or_default(),
            )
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
    app_with(arguments, working_directory, greeting, Vec::new())
}

/// [`app`], with `more` files besides.
fn app_with(
    arguments: &[String],
    working_directory: Option<&str>,
    greeting: &str,
    more: Vec<TestFile>,
) -> Published {
    let mut exe = file(
        EXE,
        std::fs::read(std::env::current_exe().unwrap()).unwrap(),
    );
    exe.executable = true;
    let mut entry = json!({ "arguments": arguments });
    if let Some(dir) = working_directory {
        entry["working_directory"] = json!(dir);
    }
    let mut files = vec![
        exe,
        file("data/greeting.txt", text(greeting, 100)),
        file("data/more/deep.txt", text("deep ", 100)),
    ];
    files.extend(more);
    publish_entry(files, 1024 * 1024, entry)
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
    /// The products' ends of the launch check's pipes.
    theirs: Arc<Mutex<Vec<(PipeReader, PipeWriter)>>>,
    stopped: Arc<AtomicBool>,
    /// Starts everything without pipes, whatever the plan says.
    forgets_pipes: bool,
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

struct Recorded(Arc<(Mutex<bool>, Condvar)>, Arc<AtomicBool>);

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

    fn stop(&mut self) -> std::io::Result<()> {
        self.1.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Spawn for Recorder {
    fn spawn(&self, plan: &Plan) -> std::io::Result<Started> {
        self.plans.lock().unwrap().push(plan.clone());
        let mut started = Started::unchecked(Recorded(self.done.clone(), self.stopped.clone()));
        if plan.check && !self.forgets_pipes {
            let (their_input, input) = std::io::pipe()?;
            let (output, their_output) = std::io::pipe()?;
            self.theirs
                .lock()
                .unwrap()
                .push((their_input, their_output));
            started.pipes = Some(Pipes { output, input });
        }
        Ok(started)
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
    world.install(&app(&[], None, "v1 "), "v1", None).await;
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
        .install(&app(&arguments, None, "v1 "), "v1", None)
        .await;

    let launcher = Launcher::new().with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(launcher.running().is_running(&product()));
    let exited = tokio::task::spawn_blocking(move || launched.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exited.exit.code, Some(0));
    assert_eq!(exited.build, build("v1"));
    assert!(!launcher.running().is_running(&product()));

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
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_runs_until_every_process_it_started_has_exited() {
    let world = World::new("launch-tree");
    let out = world.out("late.txt");
    let arguments = child_args("parent", &out, &[]);
    world
        .install(&app(&arguments, None, "v1 "), "v1", None)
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

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_product_stops_what_it_started_too() {
    let world = World::new("launch-stop-tree");
    let out = world.out("tree.txt");
    let arguments = child_args("tree", &out, &[]);
    world
        .install(&app(&arguments, None, "v1 "), "v1", None)
        .await;
    let launcher = Launcher::new().with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    let begun = std::time::Instant::now();
    while !out.with_extension("begun").exists() {
        assert!(begun.elapsed() < Duration::from_secs(30), "no child began");
        std::thread::sleep(Duration::from_millis(5));
    }
    launched.stop().unwrap();
    tokio::task::spawn_blocking(move || launched.wait())
        .await
        .unwrap()
        .unwrap();
    // The child would have written this a second after it began.
    std::thread::sleep(Duration::from_secs(2));
    assert!(!out.exists());
}

// ---- What is started ----

#[tokio::test]
async fn the_descriptors_working_directory_is_used_and_resolved_inside_the_build() {
    let world = World::new("launch-cwd");
    let arguments = vec!["--fullscreen".to_owned(), "x y".to_owned()];
    world
        .install(&app(&arguments, Some("data/more"), "v1 "), "v1", None)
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
    let got = launch_with(&world, &launcher, &[1]);
    assert!(matches!(got, Err(LaunchError::Trust(_))), "{got:?}");
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_build_for_another_platform_doesnt_launch() {
    let world = World::new("launch-platform");
    let other = if cfg!(windows) { "linux" } else { "windows" };
    world
        .install_with(&app(&[], None, "v1 "), "v1", None, |r| {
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
    for (planted, extra) in [
        ("planted.dll", true),
        ("bin/version.dll", true),
        ("data/more/deeper.pak", true),
        (".hub/notes.txt", false),
        (".hub/roots/3.json", false),
    ] {
        let world = installed("launch-extra").await;
        let path = world.build_dir("v1").join(planted);
        std::fs::write(&path, b"x").unwrap();
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        let ok = match &err {
            LaunchError::ExtraFile { path: p } => extra && *p == path,
            LaunchError::Evidence { .. } => !extra,
            _ => false,
        };
        assert!(ok, "{planted}: {err:?}");
    }
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_missing_file_or_evidence_blocks_the_launch() {
    let (launcher, _) = recorder();
    for (gone, dir, in_build) in [
        ("data/greeting.txt", false, true),
        ("data/more", true, true),
        (".hub/key-auth.sig", false, false),
        (".hub/roots", true, false),
    ] {
        let world = installed("launch-missing").await;
        let path = world.build_dir("v1").join(gone);
        if dir {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        let ok = match &err {
            LaunchError::MissingFile { path: p } => in_build && *p == path,
            LaunchError::Evidence { path: p, .. } => !in_build && *p == path,
            _ => false,
        };
        assert!(ok, "{gone}: {err:?}");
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

// ---- Integrity before launch (#35; ADR 0004, "Before every launch") ----

/// Replaces `rel` in build v1 with `bytes` as a new file, keeping its Unix
/// mode, as an attacker without the engine's handles would.
fn replace(world: &World, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = world.build_dir("v1").join(rel);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(&path).unwrap().permissions().mode()
    };
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    path
}

#[tokio::test]
async fn every_changed_file_blocks_the_launch_and_needs_repair() {
    let (launcher, r) = recorder();
    let same_length = {
        let mut b = text("v1 ", 100);
        b[50] ^= 1;
        b
    };
    for (rel, bytes) in [
        ("data/greeting.txt", same_length),
        ("data/more/deep.txt", text("deep ", 99)),
        ("data/more/deep.txt", text("deep ", 101)),
    ] {
        let world = installed("launch-content").await;
        let path = replace(&world, rel, &bytes);
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        assert!(
            matches!(&err, LaunchError::Tampered { path: p } if *p == path),
            "{rel}: {err:?}"
        );
        assert!(err.needs_repair(), "{err:?}");
    }
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn size_only_media_is_checked_by_its_length_only() {
    let media = || {
        let mut f = file("media/intro.bk2", noise("intro", 3000));
        f.size_only = true;
        f
    };
    let (launcher, r) = recorder();

    // The same length with other bytes: only a full hash would see it, and
    // `size-only` files are hashed on repair, after updates and weekly.
    let world = World::new("launch-size-only");
    world
        .install(&app_with(&[], None, "v1 ", vec![media()]), "v1", None)
        .await;
    replace(&world, "media/intro.bk2", &noise("other", 3000));
    launch_with(&world, &launcher, &[]).unwrap();
    assert_eq!(r.plans().len(), 1);

    // Another length is a mismatch.
    let world = World::new("launch-size-only-length");
    world
        .install(&app_with(&[], None, "v1 ", vec![media()]), "v1", None)
        .await;
    let path = replace(&world, "media/intro.bk2", &noise("intro", 2999));
    let err = launch_with(&world, &launcher, &[]).unwrap_err();
    assert!(
        matches!(&err, LaunchError::Tampered { path: p } if *p == path),
        "{err:?}"
    );
    assert_eq!(r.plans().len(), 1);
}

#[tokio::test]
async fn a_media_file_not_marked_size_only_is_fully_hashed() {
    let world = World::new("launch-media-hashed");
    let media = file("media/intro.bk2", noise("intro", 3000));
    world
        .install(&app_with(&[], None, "v1 ", vec![media]), "v1", None)
        .await;
    let path = replace(&world, "media/intro.bk2", &noise("other", 3000));
    let (launcher, r) = recorder();
    let err = launch_with(&world, &launcher, &[]).unwrap_err();
    assert!(
        matches!(&err, LaunchError::Tampered { path: p } if *p == path),
        "{err:?}"
    );
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_build_with_many_files_launches_when_all_match() {
    let world = World::new("launch-many");
    let more: Vec<TestFile> = (0..200)
        .map(|i| {
            file(
                &format!("Content/Paks/p{}/f{i}.pak", i % 7),
                noise(&format!("f{i}"), 1 + i * 997),
            )
        })
        .collect();
    world
        .install(&app_with(&[], None, "v1 ", more), "v1", None)
        .await;
    let (launcher, r) = recorder();
    launch_with(&world, &launcher, &[]).unwrap();
    assert_eq!(r.plans().len(), 1);

    // The smallest file, checked last, is still found.
    let path = replace(&world, "Content/Paks/p0/f0.pak", &noise("x", 1));
    let err = launch_with(&world, &launcher, &[]).unwrap_err();
    assert!(
        matches!(&err, LaunchError::Tampered { path: p } if *p == path),
        "{err:?}"
    );
    // With two changed files, the one first in the descriptor is reported,
    // though the larger one, later in it, is read first.
    let first = replace(&world, "data/greeting.txt", &text("v2 ", 100));
    replace(
        &world,
        "Content/Paks/p3/f199.pak",
        &noise("x", 1 + 199 * 997),
    );
    for _ in 0..5 {
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        assert!(
            matches!(&err, LaunchError::Tampered { path: p } if *p == first),
            "{err:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_data_file_made_executable_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let world = installed("launch-data-mode").await;
    let path = world.build_dir("v1").join("data/greeting.txt");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (launcher, _) = recorder();
    let err = launch_with(&world, &launcher, &[]).unwrap_err();
    assert!(
        matches!(&err, LaunchError::Tampered { path: p } if *p == path),
        "{err:?}"
    );
}

/// The real filesystem, except that opening `trigger` for the check also
/// plants a DLL at `plant` (a file added while the build is being hashed),
/// or, with `remove`, deletes the file at `plant` first, or, with `cancel`,
/// only cancels that.
struct Planting {
    trigger: &'static str,
    plant: PathBuf,
    remove: bool,
    cancel: Option<Cancel>,
}

impl Fs for Planting {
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
        OsFs.rename_open_dir(dir, parent, name, to, to_name)
    }
    fn commit_file(
        &self,
        file: &std::fs::File,
        parent: &Self::Dir,
        name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<hub_engine::install::fs::Durability, FsError> {
        OsFs.commit_file(file, parent, name, to, to_name)
    }
    fn open_read(&self, dir: &Self::Dir, name: &str) -> Result<(std::fs::File, FileMeta), FsError> {
        OsFs.open_read(dir, name)
    }
    fn open_pinned(
        &self,
        dir: &Self::Dir,
        name: &str,
    ) -> Result<(std::fs::File, FileMeta), FsError> {
        if name == self.trigger
            && let Some(cancel) = &self.cancel
        {
            cancel.cancel();
        } else if name == self.trigger {
            if self.remove {
                let _ = std::fs::remove_file(&self.plant);
            } else if !self.plant.exists() {
                std::fs::write(&self.plant, b"MZ").unwrap();
            }
        }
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
        OsFs.hard_link(from, from_name, to, to_name)
    }
    fn rename(
        &self,
        from: &Self::Dir,
        from_name: &str,
        to: &Self::Dir,
        to_name: &str,
    ) -> Result<(), FsError> {
        OsFs.rename(from, from_name, to, to_name)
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
        OsFs.sync_dir(dir)
    }
    fn free_space(&self, dir: &Self::Dir) -> Result<u64, FsError> {
        OsFs.free_space(dir)
    }
    fn volume_id(&self, dir: &Self::Dir) -> Result<String, FsError> {
        OsFs.volume_id(dir)
    }
    fn path_of(&self, dir: &Self::Dir) -> Result<PathBuf, FsError> {
        OsFs.path_of(dir)
    }
    fn file_in_use(&self, dir: &Self::Dir, name: &str) -> Result<bool, FsError> {
        OsFs.file_in_use(dir, name)
    }
    fn dir_in_use(&self, dir: &Self::Dir) -> Result<bool, FsError> {
        OsFs.dir_in_use(dir)
    }
}

#[tokio::test]
async fn a_start_cancelled_while_the_build_is_checked_starts_nothing() {
    let world = installed("launch-cancelled").await;
    let cancel = Cancel::default();
    let machine = Machine::with_fs(
        Planting {
            trigger: "deep.txt",
            plant: PathBuf::new(),
            remove: false,
            cancel: Some(cancel.clone()),
        },
        &world.state,
        vec![world.library.clone()],
    );
    let (launcher, r) = recorder();
    let store = MemStore::default();
    let trust = Trust::new(embedded(&[]), &store);
    let err = launcher
        .launch_unless(&cancel, &machine, &trust, &world.library, &product())
        .unwrap_err();
    assert!(matches!(err, LaunchError::Cancelled), "{err}");
    assert!(!err.needs_repair());
    assert!(r.plans().is_empty());
    assert!(!launcher.running().is_running(&product()));
    launch_with(&world, &launcher, &[]).unwrap();
}

#[tokio::test]
async fn a_file_planted_while_the_build_is_hashed_blocks_the_launch() {
    let world = installed("launch-planted-late").await;
    let plant = world.build_dir("v1").join("bin").join("version.dll");
    let machine = Machine::with_fs(
        Planting {
            trigger: "deep.txt",
            plant: plant.clone(),
            remove: false,
            cancel: None,
        },
        &world.state,
        vec![world.library.clone()],
    );
    let (launcher, r) = recorder();
    let store = MemStore::default();
    let err = launcher
        .launch(
            &machine,
            &Trust::new(embedded(&[]), &store),
            &world.library,
            &product(),
        )
        .unwrap_err();
    assert!(
        matches!(&err, LaunchError::ExtraFile { path } if *path == plant),
        "{err:?}"
    );
    assert!(err.needs_repair());
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_file_removed_while_the_build_is_checked_blocks_the_launch() {
    let world = installed("launch-removed-late").await;
    let gone = world.build_dir("v1").join("data/more/deep.txt");
    let machine = Machine::with_fs(
        Planting {
            trigger: "deep.txt",
            plant: gone.clone(),
            remove: true,
            cancel: None,
        },
        &world.state,
        vec![world.library.clone()],
    );
    let (launcher, r) = recorder();
    let store = MemStore::default();
    let err = launcher
        .launch(
            &machine,
            &Trust::new(embedded(&[]), &store),
            &world.library,
            &product(),
        )
        .unwrap_err();
    assert!(
        matches!(&err, LaunchError::MissingFile { path } if *path == gone),
        "{err:?}"
    );
    assert!(err.needs_repair());
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_file_planted_in_hub_while_hashing_blocks_the_launch() {
    for rel in [".hub/planted.txt", ".hub/roots/2.json"] {
        let world = installed("launch-planted-hub").await;
        let plant = world.build_dir("v1").join(rel);
        let machine = Machine::with_fs(
            Planting {
                trigger: "deep.txt",
                plant: plant.clone(),
                remove: false,
                cancel: None,
            },
            &world.state,
            vec![world.library.clone()],
        );
        let (launcher, r) = recorder();
        let store = MemStore::default();
        let err = launcher
            .launch(
                &machine,
                &Trust::new(embedded(&[]), &store),
                &world.library,
                &product(),
            )
            .unwrap_err();
        assert!(
            matches!(&err, LaunchError::Evidence { path, .. } if *path == plant),
            "{rel}: {err:?}"
        );
        assert!(err.needs_repair(), "{rel}: {err:?}");
        assert!(r.plans().is_empty());
    }
}

#[tokio::test]
async fn a_missing_library_reports_library_missing() {
    let world = installed("launch-missing-lib").await;
    let missing = world.root.join("disconnected-library");
    let (launcher, r) = recorder();
    let store = MemStore::default();
    let err = launcher
        .launch(
            &world.machine(),
            &Trust::new(embedded(&[]), &store),
            &missing,
            &product(),
        )
        .unwrap_err();
    assert!(
        matches!(&err, LaunchError::LibraryMissing { path } if *path == missing),
        "{err:?}"
    );
    assert!(!err.needs_repair());
    assert!(r.plans().is_empty());
}

/// On Windows, another program (such as antivirus or backup software) holding
/// a build folder with `DELETE` access conflicts with `open_dir_pinned`,
/// returning `LaunchError::InUse` ("try again") rather than a generic I/O
/// error, and `needs_repair()` is false.
#[cfg(windows)]
#[tokio::test]
async fn a_sharing_violation_on_a_build_folder_reports_in_use() {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let world = installed("launch-sharing").await;
    let held_dir = world.build_dir("v1");
    let wide: Vec<u16> = held_dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: NUL-terminated UTF-16 path; the returned handle is checked before wrapping.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(raw, INVALID_HANDLE_VALUE);
    // SAFETY: CreateFileW succeeded, so we own the handle.
    let holder = unsafe { OwnedHandle::from_raw_handle(raw as _) };

    let (launcher, r) = recorder();
    let err = launch_with(&world, &launcher, &[]).unwrap_err();
    assert!(
        matches!(&err, LaunchError::InUse { path } if *path == held_dir),
        "{err:?}"
    );
    assert!(!err.needs_repair());
    assert!(r.plans().is_empty());

    // Once the other program releases its handle, launching works again.
    drop(holder);
    r.finish();
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    launched.wait().unwrap();
}

/// On Windows, the job wait must cover a short-lived child even if its
/// parent exits first.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn job_completion_port_waits_for_short_lived_child() {
    let world = World::new("launch-iocp");
    let out = world.out("quick.txt");
    let arguments = child_args("quick-parent", &out, &[]);
    world
        .install(&app(&arguments, None, "v1 "), "v1", None)
        .await;

    let launcher = Launcher::new().with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    let exited = tokio::task::spawn_blocking(move || launched.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), b"quick");
    assert_eq!(exited.exit.code, Some(0));
    assert!(!launcher.running().is_running(&product()));
}

/// While the product starts, every file of the build that was checked is
/// still pinned (nobody can write, replace or rename it), and so is every
/// folder of the build (nobody can rename it and put another in its place).
/// Once it has started, file pins are released so the running product isn't
/// blocked from opening its own files, while folder pins stay in [`Launched`]
/// until the product exits.
#[cfg(windows)]
#[tokio::test]
async fn every_checked_file_and_folder_stays_pinned_until_the_process_has_started() {
    /// `ERROR_SHARING_VIOLATION`.
    const SHARING: i32 = 32;
    /// (path, write refused with, rename refused with)
    type Probed = (PathBuf, Option<i32>, Option<i32>);
    struct Probe {
        files: Vec<PathBuf>,
        folders: Vec<PathBuf>,
        held: Arc<Mutex<Vec<Probed>>>,
        done: Arc<(Mutex<bool>, Condvar)>,
    }
    fn try_rename(from: &Path) -> Option<i32> {
        let to = from.with_extension("moved");
        match std::fs::rename(from, &to) {
            Ok(()) => {
                std::fs::rename(&to, from).unwrap();
                None
            }
            Err(e) => e.raw_os_error(),
        }
    }
    impl Spawn for Probe {
        fn spawn(&self, _plan: &Plan) -> std::io::Result<Started> {
            let mut held = self.held.lock().unwrap();
            for f in &self.files {
                let write = std::fs::OpenOptions::new()
                    .write(true)
                    .open(f)
                    .err()
                    .and_then(|e| e.raw_os_error());
                held.push((f.clone(), write, try_rename(f)));
            }
            for d in &self.folders {
                held.push((d.clone(), None, try_rename(d)));
            }
            Ok(Started::unchecked(Recorded(
                self.done.clone(),
                Default::default(),
            )))
        }
    }
    let world = World::new("launch-pins");
    let mut media = file("media/intro.bk2", noise("intro", 3000));
    media.size_only = true;
    world
        .install(&app_with(&[], None, "v1 ", vec![media]), "v1", None)
        .await;
    let build = world.build_dir("v1");
    let files: Vec<PathBuf> = [
        EXE,
        "data/greeting.txt",
        "data/more/deep.txt",
        "media/intro.bk2",
    ]
    .iter()
    .map(|f| build.join(f))
    .collect();
    // `media` holds one pinned file; `data` holds only a pinned folder and
    // a file, so it is refused both ways; `build` itself is also pinned.
    let folders: Vec<PathBuf> = ["data/more", "data", "media", "bin"]
        .iter()
        .map(|f| build.join(f))
        .chain(std::iter::once(build.clone()))
        .collect();
    let held = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let launcher = Launcher::with_spawner(Probe {
        files: files.clone(),
        folders: folders.clone(),
        held: held.clone(),
        done: done.clone(),
    })
    .with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    let held_during_spawn = held.lock().unwrap().clone();
    assert_eq!(held_during_spawn.len(), files.len() + folders.len());
    for (path, write, rename) in &held_during_spawn {
        if files.contains(path) {
            assert_eq!(*write, Some(SHARING), "{path:?} could be written");
        }
        // A folder's own pin gives a sharing violation; a folder held only
        // by pinned files below it would give access denied.
        assert_eq!(*rename, Some(SHARING), "{path:?} could be renamed");
    }

    // While the product runs: file pins are gone, but folder pins stay held in
    // `Launched` until it exits, and a second launch of the same build works.
    for f in &files {
        std::fs::OpenOptions::new().write(true).open(f).unwrap();
    }
    for d in &folders {
        assert_eq!(
            try_rename(d),
            Some(SHARING),
            "{d:?} should stay pinned while running"
        );
    }
    let mut second = launch_with(&world, &launcher, &[]).unwrap();

    // Signal exit and wait on both launches: the folder pins are released.
    *done.0.lock().unwrap() = true;
    done.1.notify_all();
    launched.wait().unwrap();
    second.wait().unwrap();
    drop((launched, second));
    for d in &folders {
        assert_eq!(try_rename(d), None, "{d:?} should be unpinned after exit");
    }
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
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(launcher.running().is_running(&product()));

    // An update while v1 runs: v1 is kept.
    world
        .install(&app(&[], None, "v2 "), "v2", Some(launcher.running()))
        .await;
    assert!(world.build_dir("v1").exists());
    let machine = world.machine();
    let lock = machine.lock(&product()).unwrap();
    let kept = machine
        .collect_old_builds(&lock, &world.library, &launcher.running().builds(&lock))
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

// ---- The launch check ----

/// Gives a pass and keeps what it was asked.
#[derive(Default)]
struct Issuer(Mutex<Vec<PassRequest>>);

impl PassIssuer for Issuer {
    fn signed_in(&self) -> bool {
        true
    }
    fn issue<'a>(
        &'a self,
        request: &'a PassRequest,
        _: tokio::time::Instant,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>> {
        self.0.lock().unwrap().push(request.clone());
        Box::pin(async { Ok(LaunchPass::parse("aa.bb.cc".into()).unwrap()) })
    }
}

/// What the portal is asked comes from the signed record, and the build still
/// counts as running while it waits.
#[tokio::test]
async fn a_checked_product_waits_for_a_pass_for_its_signed_track() {
    let world = World::new("launch-checked");
    world
        .install_with(&app(&[], None, "v1 "), "v1", None, |record| {
            record["channel"] = json!("stable");
        })
        .await;
    let (launcher, r) = recorder();
    let launcher = launcher.with_checked(vec![product()]);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(r.plans()[0].check && launched.is_waiting());
    assert!(launcher.running().is_running(&product()));

    let (mut input, mut output) = r.theirs.lock().unwrap().pop().unwrap();
    let nonce = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    writeln!(output, "buildmed-launch 1 {nonce}").unwrap();
    let issuer = Issuer::default();
    let (cancel, limits) = (Default::default(), Limits::default());
    let answered = launched.answer(&issuer, &cancel, &limits).await;
    assert_eq!(answered, Some(Answered::Pass));
    let mut heard = String::new();
    input.read_to_string(&mut heard).unwrap();
    assert_eq!(heard, "pass aa.bb.cc\n");
    let asked = issuer.0.lock().unwrap().pop().unwrap();
    assert_eq!(asked.product, product());
    let (os, arch) = this_platform().unwrap();
    let platform = json!([os, arch]);
    let platform = [&platform[0], &platform[1]].map(|v| v.as_str().unwrap().to_owned());
    assert_eq!(asked.track, format!("stable/{}", platform.join("-")));
    assert_eq!(asked.nonce.as_str(), nonce);
    // One start, one answer.
    assert!(!launched.is_waiting());
    assert_eq!(launched.answer(&issuer, &cancel, &limits).await, None);
    r.finish();
}

#[tokio::test]
async fn only_a_checked_product_gets_pipes() {
    let world = installed("launch-unchecked").await;
    let (launcher, r) = recorder();
    let launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(!r.plans()[0].check && !launched.is_waiting());
    r.finish();
}

/// Dropping the launch, or a spawner that forgets the pipes, can't leave a
/// product running that thinks it may start.
#[tokio::test]
async fn an_unanswered_product_is_refused() {
    let world = installed("launch-unanswered").await;
    let (launcher, r) = recorder();
    let launcher = launcher.with_checked(vec![product()]);
    let launched = launch_with(&world, &launcher, &[]).unwrap();
    let (mut input, _output) = r.theirs.lock().unwrap().pop().unwrap();
    drop(launched);
    let mut heard = String::new();
    input.read_to_string(&mut heard).unwrap();
    assert_eq!(heard, "", "the pipe closed without an answer");
    r.finish();

    let forgets = Recorder {
        forgets_pipes: true,
        ..Recorder::default()
    };
    let launcher = Launcher::with_spawner(forgets.clone())
        .with_elevation(standard)
        .with_checked(vec![product()]);
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Spawn(_))
    ));
    assert!(forgets.stopped.load(Ordering::SeqCst));
    assert!(!launcher.running().is_running(&product()));
}

#[tokio::test]
async fn a_failed_start_isnt_counted_as_running() {
    struct Fails;
    impl Spawn for Fails {
        fn spawn(&self, _: &Plan) -> std::io::Result<Started> {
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

#[tokio::test]
async fn a_revocation_in_damaged_evidence_is_still_learnt() {
    let world = installed("launch-learn").await;
    let hub = world.build_dir("v1").join(".hub");
    // The build also carries root 2, which revokes epoch 1, but its key
    // authorisation's signature is gone.
    let mut p = Publisher::new();
    let root2 = p
        .push_root("root-2", &[(1, "release-1", "revoked")])
        .clone();
    std::fs::write(hub.join("roots/2.json"), &root2.bytes).unwrap();
    std::fs::write(hub.join("roots/2.sig"), &root2.signature).unwrap();
    let key_auth_sig = std::fs::read(hub.join("key-auth.sig")).unwrap();
    std::fs::remove_file(hub.join("key-auth.sig")).unwrap();

    let store = MemStore::default();
    let trust = Trust::new(embedded(&[]), &store);
    let (launcher, r) = recorder();
    let launch = || launcher.launch(&world.machine(), &trust, &world.library, &product());
    let got = launch();
    assert!(matches!(got, Err(LaunchError::Evidence { .. })), "{got:?}");

    // Repaired back to only root 1: the revocation was kept.
    std::fs::write(hub.join("key-auth.sig"), key_auth_sig).unwrap();
    std::fs::remove_file(hub.join("roots/2.json")).unwrap();
    std::fs::remove_file(hub.join("roots/2.sig")).unwrap();
    let got = launch();
    assert!(
        matches!(got, Err(LaunchError::Trust(TrustError::EpochRevoked))),
        "{got:?}"
    );
    assert!(r.plans().is_empty());
}

/// A revocation is learnt from the readable roots even when a later root
/// in `roots\` is malformed or follows a gap.
#[tokio::test]
async fn a_revocation_before_a_damaged_root_is_still_learnt() {
    let mut p = Publisher::new();
    let root2 = p
        .push_root("root-2", &[(1, "release-1", "revoked")])
        .clone();
    for damage in ["malformed", "gap"] {
        let world = installed("launch-learn-prefix").await;
        let roots = world.build_dir("v1").join(".hub").join("roots");
        std::fs::write(roots.join("2.json"), &root2.bytes).unwrap();
        std::fs::write(roots.join("2.sig"), &root2.signature).unwrap();
        let next = if damage == "gap" { "4" } else { "3" };
        std::fs::write(roots.join(format!("{next}.json")), b"{ not json").unwrap();
        std::fs::write(roots.join(format!("{next}.sig")), b"x").unwrap();

        let store = MemStore::default();
        let trust = Trust::new(embedded(&[]), &store);
        let (launcher, _) = recorder();
        let launch = || launcher.launch(&world.machine(), &trust, &world.library, &product());
        let first = launch().unwrap_err();
        assert!(
            matches!(first, LaunchError::Evidence { .. } | LaunchError::Trust(_)),
            "{damage}: {first:?}"
        );
        for name in [
            "2.json",
            "2.sig",
            &format!("{next}.json"),
            &format!("{next}.sig"),
        ] {
            std::fs::remove_file(roots.join(name)).unwrap();
        }
        assert!(
            matches!(launch(), Err(LaunchError::Trust(TrustError::EpochRevoked))),
            "{damage}"
        );
    }
}

/// Without the index's list of Libraries, `PATH` can't be cleaned, so the
/// product gets none.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_index_leaves_the_product_without_path() {
    use std::os::unix::fs::PermissionsExt;
    let world = installed("launch-no-index").await;
    let index = world.state.join("index");
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (launcher, r) = recorder();
    let launched = launch_with(&world, &launcher, &[]);
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o755)).unwrap();
    launched.unwrap();
    assert_eq!(r.plans()[0].path, None);
}

/// A name that isn't valid Unicode can't hide from the tree check.
#[tokio::test]
async fn an_entry_whose_name_isnt_unicode_blocks_the_launch() {
    #[cfg(unix)]
    let name: std::ffi::OsString = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"planted\xff.pak".to_vec())
    };
    #[cfg(windows)]
    let name: std::ffi::OsString = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0x70, 0xD800, 0x2E, 0x70, 0x61, 0x6B])
    };
    let (launcher, r) = recorder();
    for folder in ["", "data", ".hub"] {
        let world = installed("launch-unicode").await;
        let dir = world.build_dir("v1").join(folder);
        if std::fs::write(dir.join(&name), b"x").is_err() {
            // The file system refuses such names itself (some macOS ones do).
            return;
        }
        let err = launch_with(&world, &launcher, &[]).unwrap_err();
        assert!(
            matches!(err, LaunchError::Unsafe { .. }),
            "{folder}: {err:?}"
        );
    }
    assert!(r.plans().is_empty());
}

#[tokio::test]
async fn a_copied_or_moved_product_isnt_launched() {
    let world = installed("launch-moved").await;
    let receipt = world.library.join(PRODUCT).join("receipt.json");
    let mut value: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    value["path"] = json!(world.root.join("elsewhere").join(PRODUCT));
    std::fs::write(&receipt, serde_json::to_vec(&value).unwrap()).unwrap();
    let (launcher, _) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::Moved)
    ));
}

/// A process whose exit can't be confirmed keeps its build counted.
#[tokio::test]
async fn a_build_stays_running_until_its_exit_is_confirmed() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    struct Unknown {
        waits: Arc<AtomicUsize>,
        dropped: mpsc::Sender<()>,
    }
    impl Process for Unknown {
        fn wait(&mut self) -> std::io::Result<ExitCode> {
            self.waits.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("the job can't be queried"))
        }
        fn is_running(&mut self) -> std::io::Result<bool> {
            Err(std::io::Error::other("the job can't be queried"))
        }
        fn stop(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Drop for Unknown {
        fn drop(&mut self) {
            let _ = self.dropped.send(());
        }
    }
    struct Spawns {
        waits: Arc<AtomicUsize>,
        dropped: Mutex<Option<mpsc::Sender<()>>>,
    }
    impl Spawn for Spawns {
        fn spawn(&self, _: &Plan) -> std::io::Result<Started> {
            Ok(Started::unchecked(Unknown {
                waits: Arc::clone(&self.waits),
                dropped: self.dropped.lock().unwrap().take().unwrap(),
            }))
        }
    }
    let world = installed("launch-unknown").await;
    let waits = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel();
    let launcher = Launcher::with_spawner(Spawns {
        waits: Arc::clone(&waits),
        dropped: Mutex::new(Some(tx)),
    })
    .with_elevation(standard);
    let mut launched = launch_with(&world, &launcher, &[]).unwrap();
    assert!(launched.wait().is_err());
    assert_eq!(waits.load(Ordering::SeqCst), 1);
    assert!(launcher.running().is_running(&product()));
    // Dropped unconfirmed: the background waiter calls `wait`, forgets the
    // guard, and only then drops `Unknown`, signalling `rx` with no sleep.
    drop(launched);
    rx.recv_timeout(Duration::from_secs(5))
        .expect("the background exit thread finished");
    assert_eq!(waits.load(Ordering::SeqCst), 2);
    assert!(launcher.running().is_running(&product()));
}

/// Dropping a launched product without waiting keeps its build counted
/// until it really exits.
#[tokio::test]
async fn a_dropped_launch_is_counted_until_the_product_exits() {
    let world = installed("launch-dropped").await;
    let (launcher, r) = recorder();
    drop(launch_with(&world, &launcher, &[]).unwrap());
    std::thread::sleep(Duration::from_millis(100));
    assert!(launcher.running().is_running(&product()));
    r.finish();
    for _ in 0..100 {
        if !launcher.running().is_running(&product()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the build is still counted after the product exited");
}

#[cfg(windows)]
#[tokio::test]
async fn on_windows_the_entry_point_must_be_an_exe() {
    let world = World::new("launch-bat");
    let mut bat = file("bin/app.bat", b"@echo off".to_vec());
    bat.executable = true;
    let published = publish_entry(
        vec![bat, file("data/greeting.txt", text("v1 ", 100))],
        1024 * 1024,
        json!({}),
    );
    world.install(&published, "v1", None).await;
    let (launcher, r) = recorder();
    assert!(matches!(
        launch_with(&world, &launcher, &[]),
        Err(LaunchError::NotAnExe(_))
    ));
    assert!(r.plans().is_empty());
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

    // A pinned folder, such as the working directory, can't be renamed or
    // replaced, nor can a folder above it.
    let parent = OsFs.open_path(&root.join("a")).unwrap();
    let pinned_dir = OsFs.open_dir_pinned(&parent, "b").unwrap();
    assert!(std::fs::rename(&folder, root.join("a").join("c")).is_err());
    assert!(std::fs::rename(root.join("a"), root.join("moved")).is_err());
    drop(pinned_dir);
    drop(parent);
    std::fs::rename(root.join("a"), root.join("moved")).unwrap();
}
