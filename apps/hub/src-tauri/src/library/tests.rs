//! The product commands' service, end to end: a build published with
//! throwaway keys (`hub_publish::dev`), served from a folder or a stub Worker
//! on 127.0.0.1, installed into a temp Library and launched with a recording
//! spawner. Nothing touches the internet or the real machine folders.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_engine::download::{Options, Track};
use hub_engine::elevation::Elevation;
use hub_engine::id::{Channel, ProductId};
use hub_engine::launch::pass::{
    LaunchPass, Limits, PassIssuer, PassRequest, Pipes, REFUSED_EXIT, Refusal,
};
use hub_engine::launch::{ExitCode, Launcher, Plan, Process, Spawn, Started};
use hub_engine::tester_key::{KeyStore, MemoryStore, TesterKeys};
use hub_engine::trust::Embedded;
use hub_publish::dev::DevKeys;
use hub_publish::{ContainerMode, Launch, Release, publish};

use super::*;
use crate::config::{Config, Setup, SourceConfig, plain};

mod passes;
mod updates;

const PRODUCT: &str = "hub-test-app";

// ---- A recording spawner ----

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Plan>>>);

struct Exits;

impl Process for Exits {
    fn wait(&mut self) -> std::io::Result<ExitCode> {
        std::thread::sleep(Duration::from_millis(50));
        Ok(ExitCode { code: Some(0) })
    }
    fn is_running(&mut self) -> std::io::Result<bool> {
        Ok(false)
    }
    fn stop(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Spawn for Recorder {
    fn spawn(&self, plan: &Plan) -> std::io::Result<Started> {
        self.0.lock().unwrap().push(plan.clone());
        Ok(Started::unchecked(Exits))
    }
}

// ---- A world: a published build and a machine in a temp folder ----

struct World {
    root: PathBuf,
    publish: PathBuf,
    library: PathBuf,
    setup: Setup,
    files_len: u64,
    keys: DevKeys,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn now() -> u64 {
    super::unix_now()
}

fn track() -> Track {
    Track {
        product: ProductId::parse(PRODUCT).unwrap(),
        channel: Channel::parse("stable").unwrap(),
        os: this_platform().unwrap().0,
        arch: this_platform().unwrap().1,
    }
}

fn release(version: Version, build_id: &str, label: &str) -> Release {
    let t = track();
    Release {
        product: PRODUCT.into(),
        channel: version.channel().to_string(),
        os: t.os,
        arch: t.arch,
        build_id: build_id.into(),
        version: label.into(),
        epoch: 1,
        sequence: 1,
        issued_at: now() - 60,
        expires_at: now() + 86_400,
        min_hub_version: "0.1.0".into(),
    }
}

fn launch() -> Launch {
    Launch {
        executable: "hub-test-app.exe".into(),
        arguments: Vec::new(),
        working_directory: None,
        container_mode: ContainerMode::FullHash,
    }
}

impl World {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let temp = crate::config::test_temp_dir().join(format!(
            "hub-library-test-{}-{n}-{label}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        let root = plain(&temp);
        let build = root.join("build");
        std::fs::create_dir_all(build.join("data")).unwrap();
        // Large enough to need several chunks; text, so zstd shrinks it.
        let exe: Vec<u8> = b"not really an exe "
            .iter()
            .cycle()
            .take(700_000)
            .copied()
            .collect();
        std::fs::write(build.join("hub-test-app.exe"), &exe).unwrap();
        std::fs::write(build.join("data").join("greeting.txt"), b"hello").unwrap();
        let files_len = exe.len() as u64 + 5;

        let publish_dir = root.join("publish");
        let keys = DevKeys::generate();
        let t = track();
        let release = release(Version::Release, "2026.12.19-0001", "1.0.0");
        publish(&build, &publish_dir, &release, &launch(), keys.release()).unwrap();
        let embedded = keys
            .write_trust(
                &publish_dir,
                &[Version::Release, Version::Development].map(|v| Track {
                    channel: v.channel(),
                    ..t.clone()
                }),
                now() - 60,
                now() + 86_400,
            )
            .unwrap();

        let state = root.join("state");
        std::fs::create_dir_all(state.join("index")).unwrap();
        std::fs::create_dir_all(state.join("locks")).unwrap();
        let library = root.join("Library");
        std::fs::create_dir_all(&library).unwrap();
        let trust = root.join("trust");
        std::fs::create_dir_all(&trust).unwrap();
        let setup = Setup {
            source: SourceConfig::Folder(publish_dir.clone()),
            library: library.clone(),
            state,
            embedded: Embedded::parse(&embedded).unwrap(),
            trust: crate::trust_store::HubTrustStore::development(trust),
            development: Vec::new(),
            launch_check: Vec::new(),
        };
        Self {
            root,
            publish: publish_dir,
            library,
            setup,
            files_len,
            keys,
        }
    }

    /// Publishes a Development version too, for a player who may have it. A
    /// new build ID gets a changed file; the released one is the same build.
    fn with_development(mut self, build_id: &str, version: &str) -> Self {
        let build = self.root.join("build");
        if build_id != "2026.12.19-0001" {
            std::fs::write(build.join("data").join("greeting.txt"), b"hello, dev").unwrap();
        }
        let release = release(Version::Development, build_id, version);
        publish(
            &build,
            &self.publish,
            &release,
            &launch(),
            self.keys.release(),
        )
        .unwrap();
        self.setup.development = vec![PRODUCT.into()];
        self
    }

    fn with_source(mut self, source: SourceConfig) -> Self {
        self.setup.source = source;
        self
    }

    fn staging(&self) -> PathBuf {
        self.library.join(PRODUCT).join("staging")
    }
}

type Views = Arc<Mutex<Vec<ProductView>>>;

fn library(world: &World, keys: MemoryStore) -> (Arc<Library<Recorder>>, Views, Recorder) {
    let views: Views = Arc::default();
    let seen = views.clone();
    let recorder = Recorder::default();
    let launcher =
        Launcher::with_spawner(recorder.clone()).with_elevation(|| Ok(Elevation::Standard));
    let store: Box<dyn KeyStore> = Box::new(keys);
    let mut lib = Library::with_launcher(
        Config {
            setup: Ok(world.setup.clone()),
        },
        Ok(TesterKeys::new(store)),
        Some(world.root.join("settings.json")),
        launcher,
        Box::new(move |view| seen.lock().unwrap().push(view.clone())),
    )
    .with_options(
        Options {
            retries: 0,
            backoff: Duration::from_millis(1),
            ..Options::default()
        },
        now,
    );
    // Whatever this machine has: a Mac's processor has neither.
    lib.avx2_fma = || true;
    (Arc::new(lib), views, recorder)
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn view(lib: &Library<Recorder>) -> ProductView {
    lib.products()
        .into_iter()
        .find(|v| v.product == PRODUCT)
        .unwrap()
}

fn state(lib: &Library<Recorder>) -> ProductState {
    view(lib).state
}

fn fake_key() -> String {
    let mut key = String::from("bmhub");
    key.push_str("_tk_");
    while key.len() < 52 {
        key.push_str("Qw3-rT_9zX");
    }
    key.truncate(52);
    key
}

fn keyed() -> MemoryStore {
    let store = MemoryStore::new();
    store
        .save(&hub_engine::tester_key::TesterKey::parse(fake_key()).unwrap())
        .unwrap();
    store
}

fn wait_for(lib: &Library<Recorder>, done: impl Fn(&ProductState) -> bool) -> ProductState {
    let start = Instant::now();
    loop {
        let s = state(lib);
        if done(&s) || start.elapsed() > Duration::from_secs(10) {
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---- A stub Worker on 127.0.0.1 ----

#[derive(Clone, Debug)]
enum Mode {
    /// Serve the publish folder, as the Worker serves R2.
    Serve,
    /// The same with a download pass, which covers no part that is gone.
    ServeMembers,
    /// Hand matching connections to the test to leave the response pending.
    Hold(&'static str, mpsc::UnboundedSender<std::net::TcpStream>),
    /// Answer every request with this Worker error.
    Refuse(u16, &'static str),
    /// Serve the evidence and descriptor, but answer chunks with Cloudflare's
    /// daily quota error (429, `error code: 1027`, no marker).
    QuotaOnChunks,
    /// Answer everything with Cloudflare's daily quota error.
    QuotaOnEverything,
}

struct Stub {
    origin: String,
    mode: Arc<Mutex<Mode>>,
    keys_seen: Arc<Mutex<Vec<String>>>,
    /// The objects asked for.
    paths: Arc<Mutex<Vec<String>>>,
}

fn stub(root: &Path, mode: Mode) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mode = Arc::new(Mutex::new(mode));
    let keys_seen = Arc::new(Mutex::new(Vec::new()));
    let paths = Arc::new(Mutex::new(Vec::new()));
    let (root, m, seen, asked) = (
        root.to_owned(),
        mode.clone(),
        keys_seen.clone(),
        paths.clone(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            // Cancellation can close a connection before any request is sent.
            if matches!(reader.read_line(&mut line), Ok(0) | Err(_)) {
                continue;
            }
            let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("authorization:") {
                    seen.lock().unwrap().push(value.trim().to_owned());
                }
            }
            let mode = m.lock().unwrap().clone();
            let key = path.trim_start_matches('/');
            asked.lock().unwrap().push(key.to_owned());
            let (status, marked, body): (u16, bool, Vec<u8>) = match mode {
                Mode::Hold(prefix, pending) if key.starts_with(prefix) => {
                    let _ = pending.send(stream);
                    continue;
                }
                Mode::Refuse(status, code) => (
                    status,
                    true,
                    format!(r#"{{"error":"{code}"}}"#).into_bytes(),
                ),
                Mode::QuotaOnChunks if key.starts_with("chunks/") => {
                    (429, false, b"error code: 1027".to_vec())
                }
                Mode::QuotaOnEverything => (429, false, b"error code: 1027".to_vec()),
                _ => match std::fs::File::open(root.join(key)) {
                    Ok(mut file) => {
                        let mut body = Vec::new();
                        file.read_to_end(&mut body).unwrap();
                        (200, true, body)
                    }
                    Err(_) if matches!(mode, Mode::ServeMembers) && !key.starts_with("roots/") => {
                        (403, true, br#"{"error":"pass_scope"}"#.to_vec())
                    }
                    Err(_) => (404, true, br#"{"error":"not_found"}"#.to_vec()),
                },
            };
            let mut head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            if marked {
                head.push_str("buildmed-hub-worker: 1\r\n");
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Stub {
        origin,
        mode,
        keys_seen,
        paths,
    }
}

// ---- Tests ----

#[test]
fn without_a_setup_nothing_installs() {
    let lib = Library::with_launcher(
        Config {
            setup: Err(crate::config::NOT_SET_UP.to_owned()),
        },
        Ok(TesterKeys::new(
            Box::new(MemoryStore::new()) as Box<dyn KeyStore>
        )),
        None,
        Launcher::with_spawner(Recorder::default()),
        Box::new(|_| {}),
    );
    let lib = Arc::new(lib);
    assert_eq!(
        state(&lib),
        ProductState::Unavailable {
            message: crate::config::NOT_SET_UP.to_owned()
        }
    );
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unavailable);
    assert_eq!(
        lib.start_install(PRODUCT, None, None, None)
            .unwrap_err()
            .kind,
        ErrorKind::Unavailable
    );
    assert_eq!(lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Unavailable);
}

#[test]
fn unknown_products_are_refused() {
    let world = World::new("unknown");
    let (lib, _, _) = library(&world, MemoryStore::new());
    for product in ["../hub-test-app", "med", ""] {
        assert!(rt().block_on(lib.offer(product, None, None)).is_err());
        assert!(lib.start_install(product, None, None, None).is_err());
        assert!(lib.play(product).is_err());
    }
}

// ---- Versions ----

fn installed(lib: &Library<Recorder>) -> Option<(Version, String)> {
    view(lib).installed.map(|i| (i.version, i.label))
}

fn install(lib: &Arc<Library<Recorder>>, version: Version) {
    let (target, run) = lib
        .start_install(PRODUCT, Some(version), None, None)
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let after = state(lib);
    assert!(matches!(after, ProductState::Installed { .. }), "{after:?}");
}

#[test]
fn a_version_the_player_cant_have_is_refused_whatever_the_webview_asks() {
    let world = World::new("versions-refused");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let views = lib.products();
    let versions = |product| {
        let view: &ProductView = views.iter().find(|v| v.product == product).unwrap();
        (view.versions.release, view.versions.development)
    };
    use Availability as A;
    // This library has no accounts, so nobody has a licence.
    assert_eq!(versions("medsim"), (A::NotYet, A::NoLicence));
    assert_eq!(versions(PRODUCT), (A::Available, A::NotIncluded));
    for (product, version, message) in [
        ("medsim", Some(Version::Release), NOT_YET),
        ("medsim", Some(Version::Development), NO_LICENCE),
        // Unasked, MedSim means Development until it has a Release.
        ("medsim", None, NO_LICENCE),
        (PRODUCT, Some(Version::Development), NOT_INCLUDED),
    ] {
        let kind = match message {
            NOT_YET => ErrorKind::Unavailable,
            NOT_INCLUDED => ErrorKind::NotIncluded,
            _ => ErrorKind::Licence,
        };
        let offer = rt()
            .block_on(lib.offer(product, version, None))
            .unwrap_err();
        let start = lib.start_install(product, version, None, None).unwrap_err();
        for error in [offer, start] {
            assert_eq!(error.kind, kind);
            assert_eq!(error.message, message);
        }
    }
    assert!(!world.library.join("medsim").exists());
}

/// What a product with the launch check offers follows the account's licences.
#[test]
fn a_licence_decides_what_can_be_installed() {
    use Availability as A;
    let world = World::new("licences");
    let c = checked(&world, &[], None);
    let versions = |product: &str| {
        let views = c.lib.products();
        let view = views.into_iter().find(|v| v.product == product).unwrap();
        (view.versions.release, view.versions.development)
    };
    let refused = |version| {
        let error = c.lib.start_install(PRODUCT, Some(version), None, None);
        error.err().map(|e| e.kind)
    };
    let licence = |product: &str, development, ends_at, revoked| Licence {
        product: product.into(),
        development,
        ends_at,
        revoked,
    };
    let now = unix_now() as i64;

    // Not read yet: nothing is promised, and trying again may help.
    assert_eq!(versions(PRODUCT), (A::Unchecked, A::Unchecked));
    assert_eq!(refused(Version::Release), Some(ErrorKind::LicenceCheck));
    for (licences, expected) in [
        (vec![], (A::NoLicence, A::NoLicence)),
        (
            vec![licence(PRODUCT, false, None, false)],
            (A::Available, A::NotIncluded),
        ),
        (
            vec![licence(PRODUCT, true, Some(now + 1000), false)],
            (A::Available, A::Available),
        ),
        // Over, taken back, or for something else.
        (
            vec![licence(PRODUCT, true, Some(now), false)],
            (A::NoLicence, A::NoLicence),
        ),
        (
            vec![licence(PRODUCT, true, None, true)],
            (A::NoLicence, A::NoLicence),
        ),
        (
            vec![licence("medsim", true, None, false)],
            (A::NoLicence, A::NoLicence),
        ),
    ] {
        c.shown();
        c.lib.set_licences(Some(licences));
        assert!(!c.views.lock().unwrap().is_empty(), "the webview hears it");
        assert_eq!(versions(PRODUCT), expected);
        for (version, availability) in [
            (Version::Release, expected.0),
            (Version::Development, expected.1),
        ] {
            let kind = match availability {
                A::Available => continue,
                A::NotIncluded => ErrorKind::NotIncluded,
                _ => ErrorKind::Licence,
            };
            assert_eq!(refused(version), Some(kind));
        }
    }
    // The webview knows one kind for both.
    let kind = serde_json::to_value(ErrorKind::NotIncluded).unwrap();
    assert_eq!(kind, "licence");
    // A licence for MedSim doesn't make its Release exist.
    assert_eq!(versions("medsim"), (A::NotYet, A::Available));
    // Signed out: nothing is known about whoever signs in next.
    c.lib.set_licences(None);
    assert_eq!(versions(PRODUCT), (A::Unchecked, A::Unchecked));
    assert_eq!(c.lib.licensed_products(), ["medsim", PRODUCT]);
}

#[test]
fn a_processor_that_cant_run_a_product_stops_it_before_any_download() {
    let mut world = World::new("cpu");
    world.setup.development = vec!["medsim".into(), PRODUCT.into()];
    let (lib, _, _) = library(&world, MemoryStore::new());
    let mut lib = Arc::into_inner(lib).unwrap();
    lib.avx2_fma = || false;
    let lib = Arc::new(lib);
    for view in lib.products() {
        assert_eq!(view.cpu_supported, view.product == PRODUCT);
    }
    let errors = [
        rt().block_on(lib.offer("medsim", None, None)).unwrap_err(),
        lib.start_install("medsim", None, None, None).unwrap_err(),
        lib.play("medsim").unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, CPU_UNSUPPORTED);
    }
    // Nor does a repair that would have to download it again.
    std::fs::create_dir_all(world.library.join("medsim")).unwrap();
    let (target, run) = lib.start_repair("medsim").unwrap();
    rt().block_on(lib.clone().run_repair("medsim".into(), target, run));
    let medsim = lib.products().into_iter().find(|v| v.product == "medsim");
    let Some(ProductState::Failed { error, .. }) = medsim.map(|v| v.state) else {
        panic!("the repair should have been refused");
    };
    assert_eq!(error.message, CPU_UNSUPPORTED);
    // The test app needs neither.
    install(&lib, Version::Release);
}

#[test]
fn switching_version_replaces_the_build_and_keeps_the_library() {
    let world = World::new("versions-switch").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, recorder) = library(&world, MemoryStore::new());
    let custom = world.root.join("Custom");
    let (target, run) = lib
        .start_install(
            PRODUCT,
            Some(Version::Release),
            Some(custom.display().to_string()),
            None,
        )
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(installed(&lib), Some((Version::Release, "1.0.0".into())));

    // No folder given: the switch stays where the product is.
    install(&lib, Version::Development);
    let development = Some((Version::Development, "2.0.0-dev".into()));
    assert_eq!(installed(&lib), development);
    let builds = custom.join(PRODUCT).join("builds");
    let names = || {
        std::fs::read_dir(&builds)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(), ["2026.12.30-dev"]);
    assert!(!world.library.join(PRODUCT).exists());
    lib.play(PRODUCT).unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert_eq!(recorder.0.lock().unwrap().len(), 1);

    // Another hub, another player's settings: the build itself says which it is.
    std::fs::remove_file(world.root.join("settings.json")).unwrap();
    let (other, _, _) = library(&world, MemoryStore::new());
    assert_eq!(installed(&other), development);

    // Never a second copy in another Library.
    let elsewhere = Some(world.root.join("Elsewhere").display().to_string());
    let refused = other
        .start_install(PRODUCT, Some(Version::Release), elsewhere, None)
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Folder);

    // And back, though Release is an older build on its own sequence.
    install(&other, Version::Release);
    assert_eq!(installed(&other), Some((Version::Release, "1.0.0".into())));
    assert_eq!(names(), ["2026.12.19-0001"]);
}

/// A Development build released as it is has the same build ID on both tracks.
#[test]
fn switching_between_versions_of_one_build_takes_the_new_record() {
    let world = World::new("versions-same").with_development("2026.12.19-0001", "1.0.0");
    let (lib, _, _) = library(&world, MemoryStore::new());
    for version in [Version::Release, Version::Development, Version::Release] {
        install(&lib, version);
        assert_eq!(installed(&lib), Some((version, "1.0.0".into())));
    }
    lib.play(PRODUCT).unwrap();
}

/// The installed record can't be read, so which version it is isn't known.
/// Leaving that build as active would report a switch that never happened.
#[test]
fn switching_replaces_a_build_whose_record_cant_be_read() {
    let world = World::new("versions-unread").with_development("2026.12.19-0001", "1.0.0");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    let record = world
        .library
        .join(PRODUCT)
        .join("builds")
        .join("2026.12.19-0001")
        .join(".hub")
        .join("release.json");
    std::fs::write(&record, b"damaged").unwrap();

    // A restarted hub reads the damaged record afresh.
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Development);
    assert_eq!(
        installed(&lib),
        Some((Version::Development, "1.0.0".into()))
    );
    lib.play(PRODUCT).unwrap();
}

#[test]
fn a_paused_download_keeps_its_version() {
    let world = World::new("versions-paused").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let (target, run) = lib
        .start_install(PRODUCT, Some(Version::Development), None, None)
        .unwrap();
    lib.pause(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Paused { .. }));

    let refused = lib
        .start_install(PRODUCT, Some(Version::Release), None, None)
        .unwrap_err();
    assert_eq!(refused.message, STOPPED_FIRST);
    assert!(matches!(state(&lib), ProductState::Paused { .. }));

    // Resume names no version.
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(
        installed(&lib).map(|(version, _)| version),
        Some(Version::Development)
    );
}

/// Starts a run and pauses it once everything is downloaded.
fn stop_after_download(lib: &Arc<Library<Recorder>>, (target, run): (PathBuf, u64), kind: JobKind) {
    let job = |lib: &Library<Recorder>| {
        let mut entries = lib.entries();
        let job = entries.get_mut(PRODUCT).unwrap().job.as_mut().unwrap();
        assert_eq!(job.kind, kind);
        job.stop = Stop::Pause;
    };
    job(lib);
    let lib = lib.clone();
    match kind {
        JobKind::Install => rt().block_on(lib.run_install(PRODUCT.into(), target, run)),
        JobKind::Repair => rt().block_on(lib.run_repair(PRODUCT.into(), target, run)),
    }
}

/// Release installed, and a stopped download of Development.
fn stopped_switch(world: &World) -> Arc<Library<Recorder>> {
    let (lib, _, _) = library(world, MemoryStore::new());
    install(&lib, Version::Release);
    let started = lib
        .start_install(PRODUCT, Some(Version::Development), None, None)
        .unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    assert_paused_switch(&lib);
    lib
}

fn assert_paused_switch(lib: &Library<Recorder>) {
    let ProductState::Paused {
        version,
        folder,
        repair,
        ..
    } = state(lib)
    else {
        panic!("{:?}", state(lib));
    };
    assert_eq!(version, Version::Development);
    assert!(folder.is_some(), "Release is still installed");
    assert!(!repair);
}

fn staged(world: &World) -> usize {
    std::fs::read_dir(world.staging()).map_or(0, |d| d.count())
}

#[test]
fn a_paused_switch_leaves_the_installed_version_playable() {
    let world = World::new("switch-paused").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    lib.play(PRODUCT).unwrap();
    // Once it has closed, the stopped download shows again.
    wait_for(&lib, |s| matches!(s, ProductState::Paused { .. }));
    assert_paused_switch(&lib);
    assert_eq!(installed(&lib), Some((Version::Release, "1.0.0".into())));

    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(
        installed(&lib),
        Some((Version::Development, "2.0.0-dev".into()))
    );
    assert_eq!(staged(&world), 0);
}

#[test]
fn a_cancelled_switch_keeps_the_installed_version_and_no_files() {
    let world = World::new("switch-cancelled").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    assert_eq!(staged(&world), 1);
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    assert_eq!(installed(&lib), Some((Version::Release, "1.0.0".into())));
    assert_eq!(staged(&world), 0);
    lib.play(PRODUCT).unwrap();
}

#[test]
fn a_failed_switch_can_be_played_past_and_cancelled_later() {
    let world = World::new("switch-failed").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    std::fs::remove_dir_all(world.publish.join("chunks")).unwrap();
    let (target, run) = lib
        .start_install(PRODUCT, Some(Version::Development), None, None)
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(
        state(&lib),
        ProductState::Failed {
            folder: Some(_),
            partial: Some(JobKind::Install),
            ..
        }
    ));
    assert_eq!(installed(&lib), Some((Version::Release, "1.0.0".into())));

    lib.play(PRODUCT).unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Paused { .. }));
    assert_paused_switch(&lib);
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    assert_eq!(staged(&world), 0);
}

#[test]
fn repair_leaves_a_stopped_switch_alone() {
    let world = World::new("switch-repair").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    let refused = lib.start_repair(PRODUCT).unwrap_err();
    assert_eq!(refused.message, STOPPED_FIRST);
    assert_paused_switch(&lib);
    assert_eq!(staged(&world), 1);
}

/// Damages one installed file and returns it.
fn damage(world: &World) -> PathBuf {
    let file = world
        .library
        .join(PRODUCT)
        .join("builds/2026.12.19-0001/data/greeting.txt");
    std::fs::write(&file, b"corrupted").unwrap();
    file
}

#[test]
fn a_stopped_repair_is_continued_as_a_repair_after_a_refused_play() {
    let world = World::new("repair-stopped");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    let file = damage(&world);
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    lib.pause(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));

    assert_eq!(lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Verification);
    let refused = state(&lib);
    let ProductState::Failed { partial, .. } = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(*partial, Some(JobKind::Repair), "what Resume continues");

    // An install would leave the damaged build as it is and call it done.
    for version in [None, Some(Version::Release)] {
        let error = lib.start_install(PRODUCT, version, None, None).unwrap_err();
        assert_eq!(error.message, STOPPED_FIRST);
    }
    assert_eq!(state(&lib), refused);

    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert!(matches!(
        state(&lib),
        ProductState::Installed { repaired: true, .. }
    ));
    assert_eq!(std::fs::read(&file).unwrap(), b"hello");
    assert_eq!(staged(&world), 0);
    lib.play(PRODUCT).unwrap();
}

#[test]
fn cancel_waits_until_the_product_is_closed() {
    let world = World::new("cancel-running").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    let set = |launching, state| {
        let mut entries = lib.entries();
        let entry = entries.get_mut(PRODUCT).unwrap();
        entry.launching = launching;
        entry.state = state;
    };
    let folder = display(&world.library.join(PRODUCT));
    let paused = state(&lib);
    for (launching, now) in [
        (true, paused.clone()),
        (false, ProductState::Running { folder }),
    ] {
        set(launching, Some(now.clone()));
        rt().block_on(lib.cancel(PRODUCT)).unwrap();
        assert_eq!(state(&lib), now);
        assert_eq!(staged(&world), 1);
    }
    set(false, Some(paused));
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(staged(&world), 0);
}

#[test]
fn installing_the_build_that_is_already_there_leaves_no_files() {
    let world = World::new("install-again");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    install(&lib, Version::Release);
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    assert_eq!(staged(&world), 0);
}

#[test]
fn a_stopped_first_install_says_which_version_it_is() {
    let world = World::new("first-stopped").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, _) = library(&world, MemoryStore::new());
    assert_eq!(lib.products()[0].target, None);
    let started = lib
        .start_install(PRODUCT, Some(Version::Development), None, None)
        .unwrap();
    assert_eq!(view(&lib).target, Some(Version::Development));
    stop_after_download(&lib, started, JobKind::Install);
    assert_eq!(view(&lib).target, Some(Version::Development));
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(view(&lib).target, None);
}

#[test]
fn a_folder_that_cant_be_made_leaves_nothing_to_resume() {
    let world = World::new("bad-folder");
    let (lib, _, _) = library(&world, MemoryStore::new());
    std::fs::write(world.root.join("file"), b"in the way").unwrap();
    let inside = world.root.join("file").join("Library");
    let (target, run) = lib
        .start_install(PRODUCT, None, Some(display(&inside)), None)
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(
        matches!(
            state(&lib),
            ProductState::Failed {
                folder: None,
                partial: None,
                ..
            }
        ),
        "{:?}",
        state(&lib)
    );
    // So another folder can be chosen.
    install(&lib, Version::Release);
}

#[test]
fn a_failed_uninstall_keeps_the_stopped_download() {
    let world = World::new("uninstall-failed").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    let product = world.library.join(PRODUCT);
    std::fs::remove_file(product.join("receipt.json")).unwrap();
    rt().block_on(lib.uninstall(PRODUCT)).unwrap_err();
    assert!(
        matches!(
            state(&lib),
            ProductState::Failed {
                partial: Some(JobKind::Install),
                ..
            }
        ),
        "{:?}",
        state(&lib)
    );
    assert_eq!(staged(&world), 1);
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(staged(&world), 0);
}

#[test]
fn uninstalling_deletes_a_stopped_download_in_another_library() {
    let world = World::new("uninstall-elsewhere").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    let other = world.root.join("Other Library");
    create_library(&other).unwrap();
    let staging = other.join(PRODUCT).join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    let digest = {
        let mut entries = lib.entries();
        let partial = entries.get_mut(PRODUCT).unwrap().partial.as_mut().unwrap();
        let digest = partial.places[0].1;
        partial.places.push((other.clone(), digest));
        digest
    };
    let left = staging.join(digest.to_string());
    std::fs::rename(world.staging().join(digest.to_string()), &left).unwrap();
    rt().block_on(lib.uninstall(PRODUCT)).unwrap();
    assert_eq!(state(&lib), ProductState::NotInstalled);
    assert!(!left.exists());
}

#[test]
fn a_repair_deletes_an_older_download_of_the_same_version() {
    let world = World::new("repair-leftover");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    // A newer Release, stopped once it was downloaded.
    let build = world.root.join("build");
    std::fs::write(build.join("data").join("greeting.txt"), b"hello again").unwrap();
    let newer = Release {
        sequence: 2,
        ..release(Version::Release, "2026.12.20-0002", "1.1.0")
    };
    publish(
        &build,
        &world.publish,
        &newer,
        &launch(),
        world.keys.release(),
    )
    .unwrap();
    let started = lib
        .start_install(PRODUCT, Some(Version::Release), None, None)
        .unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    assert_eq!(staged(&world), 1);

    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert!(matches!(
        state(&lib),
        ProductState::Installed { repaired: true, .. }
    ));
    assert_eq!(
        staged(&world),
        0,
        "nothing is left without a way to cancel it"
    );
}

/// The version to reinstall comes from files any local user can change.
#[test]
fn repair_never_installs_a_version_the_player_cant_have() {
    let mut world = World::new("repair-licence").with_development("2026.12.30-dev", "2.0.0-dev");
    world.setup.development.clear();
    std::fs::write(
        world.root.join("settings.json"),
        format!(r#"{{"versions":{{"{PRODUCT}":"development"}}}}"#),
    )
    .unwrap();
    std::fs::create_dir_all(world.library.join(PRODUCT)).unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    assert_eq!(lib.current_version(PRODUCT), Version::Development);
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    let ProductState::Failed { error, .. } = state(&lib) else {
        panic!("{:?}", state(&lib));
    };
    assert_eq!(error.message, NOT_INCLUDED);
    assert!(!world.library.join(PRODUCT).join("receipt.json").exists());
}

#[test]
fn repair_reinstalls_the_version_that_was_installed() {
    let world = World::new("repair-development").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Development);
    let hub = world
        .library
        .join(PRODUCT)
        .join("builds")
        .join("2026.12.30-dev")
        .join(".hub");
    std::fs::remove_file(hub.join("release.sig")).unwrap();
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert_eq!(
        installed(&lib),
        Some((Version::Development, "2.0.0-dev".into()))
    );
    lib.play(PRODUCT).unwrap();
}

#[test]
fn install_to_then_play() {
    let world = World::new("install");
    let (lib, views, recorder) = library(&world, MemoryStore::new());
    assert_eq!(state(&lib), ProductState::NotInstalled);

    let rt = rt();
    let offer = rt.block_on(lib.offer(PRODUCT, None, None)).unwrap();
    assert_eq!(offer.version, "1.0.0");
    assert_eq!(offer.installed_bytes, world.files_len);
    assert!(offer.download_bytes > 0 && offer.download_bytes < offer.installed_bytes);
    assert_eq!(offer.folder, display(&world.library.join(PRODUCT)));
    assert!(offer.free_bytes.is_some());
    assert!(offer.enough_space);
    assert!(
        offer.auto_update,
        "auto-update is on until the player turns it off"
    );

    let (target, run) = lib.start_install(PRODUCT, None, None, Some(false)).unwrap();
    assert_eq!(target, world.library);
    // A second Install while one runs is refused.
    assert_eq!(
        lib.start_install(PRODUCT, None, None, None)
            .unwrap_err()
            .kind,
        ErrorKind::Busy
    );
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let folder = display(&world.library.join(PRODUCT));
    assert_eq!(
        state(&lib),
        ProductState::Installed {
            folder: folder.clone(),
            repaired: false,
        }
    );
    let seen = views.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|v| matches!(v.state, ProductState::Preparing { repair: false }))
    );
    assert!(seen.iter().any(|v| matches!(
        v.state,
        ProductState::Installing {
            step: Step::Installing,
            ..
        }
    )));
    // MedSim's tile reports that it isn't installed, and nothing else.
    assert!(
        seen.iter()
            .all(|v| v.product == PRODUCT || v.state == ProductState::NotInstalled)
    );
    // The choice is stored for #20 and survives a restart.
    assert!(!view(&lib).auto_update);
    let settings = std::fs::read_to_string(world.root.join("settings.json")).unwrap();
    assert!(settings.contains("\"hub-test-app\": false"), "{settings}");

    // A fresh hub reads the install back from the index.
    let (again, _, _) = library(&world, MemoryStore::new());
    assert_eq!(
        state(&again),
        ProductState::Installed {
            folder,
            repaired: false,
        }
    );
    assert!(!view(&again).auto_update);

    lib.play(PRODUCT).unwrap();
    assert!(matches!(state(&lib), ProductState::Running { .. }));
    // Installing again while it runs is refused: close it first.
    assert_eq!(
        lib.start_install(PRODUCT, None, None, None)
            .unwrap_err()
            .kind,
        ErrorKind::InUse
    );
    let after = wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert!(matches!(after, ProductState::Installed { .. }), "{after:?}");
    let plans = recorder.0.lock().unwrap();
    assert_eq!(plans.len(), 1);
    assert!(plans[0].program.ends_with("hub-test-app.exe"));
}

#[test]
fn a_custom_library_is_used_and_remembered() {
    let world = World::new("custom");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let custom = world.root.join("Other Library");
    let raw = display(&custom);
    let rt = rt();
    let offer = rt
        .block_on(lib.offer(PRODUCT, None, Some(raw.clone())))
        .unwrap();
    assert_eq!(offer.folder, display(&custom.join(PRODUCT)));
    let (target, run) = lib.start_install(PRODUCT, None, Some(raw), None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let folder = display(&plain(&custom).join(PRODUCT));
    assert_eq!(
        state(&lib),
        ProductState::Installed {
            folder: folder.clone(),
            repaired: false,
        }
    );
    let (again, _, _) = library(&world, MemoryStore::new());
    assert_eq!(
        state(&again),
        ProductState::Installed {
            folder,
            repaired: false,
        }
    );
}

#[test]
fn bad_folders_are_refused_before_anything_starts() {
    let world = World::new("folders");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let state_dir = display(&world.setup.state.join("x"));
    for raw in [
        "",
        "   ",
        "relative\\path",
        "C:\\a\\..\\b",
        state_dir.as_str(),
    ] {
        let err = lib
            .start_install(PRODUCT, None, Some(raw.into()), None)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Folder, "{raw:?}");
    }
    assert_eq!(state(&lib), ProductState::NotInstalled);
}

#[test]
fn shutdown_interrupts_stalled_requests_and_leaves_staging_reusable() {
    for prefix in ["roots/", "chunks/"] {
        let world = World::new("shutdown-stalled");
        let (tx, mut rx) = mpsc::unbounded_channel();
        let stub = stub(&world.publish, Mode::Hold(prefix, tx));
        let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
        let (lib, _, _) = library(&world, keyed());
        let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
        rt().block_on(async {
            let install = tokio::spawn(lib.clone().run_install(PRODUCT.into(), target, run));
            let _pending = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_secs(3), lib.shutdown())
                    .await
                    .unwrap()
            );
            install.await.unwrap();
            assert!(matches!(state(&lib), ProductState::Paused { .. }));
            if prefix == "chunks/" {
                assert_eq!(std::fs::read_dir(world.staging()).unwrap().count(), 1);
            }
        });

        *stub.mode.lock().unwrap() = Mode::Serve;
        let (reopened, _, _) = library(&world, keyed());
        let (target, run) = reopened.start_install(PRODUCT, None, None, None).unwrap();
        rt().block_on(reopened.clone().run_install(PRODUCT.into(), target, run));
        assert!(matches!(state(&reopened), ProductState::Installed { .. }));
    }
}

#[test]
fn shutdown_exits_once_when_idle() {
    let world = World::new("shutdown-idle");
    let (lib, _, _) = library(&world, MemoryStore::new());
    rt().block_on(async {
        assert!(lib.shutdown().await);
        assert!(!lib.shutdown().await);
    });
}

#[test]
fn shutdown_waits_for_jobs_and_preserves_their_stop_policy() {
    for phase in ["downloading", "activating", "cancelling"] {
        let world = World::new(phase);
        let (lib, _, _) = library(&world, MemoryStore::new());
        let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
        rt().block_on(async {
            match phase {
                "activating" => {
                    let mut entries = lib.entries();
                    let entry = entries.get_mut(PRODUCT).unwrap();
                    entry.job.as_mut().unwrap().activating = true;
                }
                "cancelling" => lib.cancel(PRODUCT).await.unwrap(),
                _ => {}
            }
            let mut close = std::pin::pin!(lib.shutdown());
            // Poll close first, before allowing the claimed job to finish.
            tokio::select! {
                biased;
                _ = &mut close => panic!("exited while {phase}"),
                () = std::future::ready(()) => {}
            }
            assert!(
                !lib.shutdown().await,
                "a second close must not bypass the wait"
            );
            lib.clone().run_install(PRODUCT.into(), target, run).await;
            assert!(
                tokio::time::timeout(Duration::from_secs(2), close)
                    .await
                    .unwrap()
            );
            match phase {
                "activating" => assert!(matches!(state(&lib), ProductState::Installed { .. })),
                "cancelling" => assert_eq!(state(&lib), ProductState::NotInstalled),
                _ => assert!(matches!(state(&lib), ProductState::Paused { .. })),
            }
            assert_eq!(
                lib.start_install(PRODUCT, None, None, None)
                    .unwrap_err()
                    .kind,
                ErrorKind::Busy
            );
        });
    }
}

#[test]
fn pause_then_resume() {
    let world = World::new("pause");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    lib.pause(PRODUCT).unwrap();
    assert!(matches!(
        state(&lib),
        ProductState::Paused {
            resume_at: None,
            repair: false,
            ..
        }
    ));
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(
        state(&lib),
        ProductState::Paused {
            resume_at: None,
            ..
        }
    ));
    // Resume goes on in the same Library.
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    assert_eq!(target, world.library);
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
}

#[test]
fn a_tampered_chunk_fails_verification_and_nothing_is_installed() {
    let world = World::new("tampered");
    let chunks = world.publish.join("chunks");
    let first = std::fs::read_dir(&chunks)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut bytes = std::fs::read(&first).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x55;
    std::fs::write(&first, bytes).unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Failed { error, folder, .. } = state(&lib) else {
        panic!("{:?}", state(&lib))
    };
    assert_eq!(error.kind, ErrorKind::Verification);
    assert_eq!(folder, None);
    assert!(!world.library.join(PRODUCT).join("receipt.json").exists());
}

#[test]
fn a_tampered_record_fails_verification() {
    let world = World::new("tampered-record");
    let record = world
        .publish
        .join(track().prefix().replace('/', std::path::MAIN_SEPARATOR_STR))
        .join("release.json");
    let text = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, text.replace("1.0.0", "9.0.0")).unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Verification);
}

#[test]
fn a_build_that_needs_a_newer_hub_asks_for_an_update() {
    let world = World::new("hub-too-old");
    let newer = Release {
        sequence: 2,
        min_hub_version: "999.0.0".into(),
        ..release(Version::Release, "2026.12.19-0001", "1.0.0")
    };
    let build = world.root.join("build");
    publish(
        &build,
        &world.publish,
        &newer,
        &launch(),
        world.keys.release(),
    )
    .unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::HubTooOld);
    assert!(err.message.contains("999.0.0"), "{}", err.message);
    // Starting an install without the offer is refused too.
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Failed { error, .. } = state(&lib) else {
        panic!("{:?}", state(&lib));
    };
    assert_eq!(error.kind, ErrorKind::HubTooOld);
    assert!(!world.library.join(PRODUCT).join("builds").exists());
}

/// The engine compares against its own version, so it must be the hub's.
#[test]
fn the_engine_and_the_hub_share_a_version() {
    assert_eq!(
        hub_engine::record::HubVersion::current().to_string(),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn a_missing_source_folder_is_not_found() {
    let world = World::new("offline-folder");
    std::fs::remove_dir_all(&world.publish).unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotFound);
}

#[test]
fn a_worker_source_needs_a_key_and_never_shows_it() {
    let world = World::new("no-key");
    let stub = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));

    // No key: asked for one, and nothing is sent.
    let (lib, _, _) = library(&world, MemoryStore::new());
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NoKey);
    assert!(stub.keys_seen.lock().unwrap().is_empty());

    // With a key, the Worker gets it and the webview never does.
    let (lib, views, _) = library(&world, keyed());
    let rt = rt();
    let offer = rt.block_on(lib.offer(PRODUCT, None, None)).unwrap();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    let key = fake_key();
    assert!(!stub.keys_seen.lock().unwrap().is_empty());
    assert!(
        stub.keys_seen
            .lock()
            .unwrap()
            .iter()
            .all(|k| k.ends_with(&key.to_ascii_lowercase()))
    );
    let wire = serde_json::to_string(&*views.lock().unwrap()).unwrap()
        + &serde_json::to_string(&offer).unwrap();
    assert!(!wire.contains(&key[9..40]));
}

#[test]
fn worker_refusals_become_clear_errors() {
    let world = World::new("refusals");
    let stub = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let rt = rt();
    for (status, code, kind) in [
        (401, "key_unknown", ErrorKind::NoKey),
        (401, "key_missing", ErrorKind::NoKey),
        (403, "key_revoked", ErrorKind::KeyRevoked),
        (404, "not_found", ErrorKind::NotFound),
        (502, "storage_unavailable", ErrorKind::Offline),
    ] {
        *stub.mode.lock().unwrap() = Mode::Refuse(status, code);
        let err = rt.block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
        assert_eq!(err.kind, kind, "{status} {code}: {err:?}");
        assert!(!err.message.is_empty());
        // And the same through Install: the failure shows on the product.
        let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
        rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
        let ProductState::Failed { error, .. } = state(&lib) else {
            panic!("{status} {code}: {:?}", state(&lib))
        };
        assert_eq!(error.kind, kind);
    }
}

#[test]
fn an_unreachable_worker_is_offline() {
    let world = World::new("unreachable");
    // A port nothing listens on: bind one, then free it.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let world = world.with_source(SourceConfig::Worker(format!("http://127.0.0.1:{port}")));
    let (lib, _, _) = library(&world, keyed());
    let err = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Offline);
}

#[test]
fn the_daily_quota_pauses_until_midnight_and_cancel_discards() {
    let world = World::new("quota");
    let stub = stub(&world.publish, Mode::QuotaOnChunks);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Paused {
        resume_at: Some(resume_at),
        total_bytes,
        ..
    } = state(&lib)
    else {
        panic!("{:?}", state(&lib))
    };
    assert_eq!(resume_at % 86_400, 60, "one minute after 00:00 UTC");
    assert!(resume_at > now());
    assert_eq!(total_bytes, world.files_len);
    // Staging holds the descriptor already.
    let staged: Vec<_> = std::fs::read_dir(world.staging()).unwrap().collect();
    assert_eq!(staged.len(), 1);

    rt.block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(state(&lib), ProductState::NotInstalled);
    assert_eq!(std::fs::read_dir(world.staging()).unwrap().count(), 0);

    // Once the quota is back, Install works.
    *stub.mode.lock().unwrap() = Mode::Serve;
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
}

#[test]
fn errors_map_to_the_kinds_the_ui_shows() {
    use hub_engine::download::SourceError as S;
    let key = ObjectKey::parse("chunks/x").unwrap();
    let source = |error| DownloadError::Source {
        key: key.clone(),
        error,
    };
    assert_eq!(
        download_error(&source(S::KeyRejected)).kind,
        ErrorKind::NoKey
    );
    assert_eq!(
        download_error(&source(S::KeyRevoked)).kind,
        ErrorKind::KeyRevoked
    );
    assert_eq!(
        download_error(&DownloadError::Corrupt { key: key.clone() }).kind,
        ErrorKind::Verification
    );
    assert_eq!(
        download_error(&DownloadError::Io {
            path: "x".into(),
            message: "There is not enough space on the disk. (os error 112)".into()
        })
        .kind,
        ErrorKind::DiskFull
    );
    assert_eq!(
        install_error(&InstallError::NoSpace {
            needed: 10,
            available: 1
        })
        .kind,
        ErrorKind::DiskFull
    );
    assert_eq!(install_error(&InstallError::Busy).kind, ErrorKind::Busy);
    assert_eq!(
        trust_error(&TrustError::Expired("release record")).kind,
        ErrorKind::Verification
    );
    assert_eq!(
        launch_error(&LaunchError::Moved).kind,
        ErrorKind::Verification
    );
    let in_use = launch_error(&LaunchError::InUse { path: "x".into() });
    assert_eq!(in_use.kind, ErrorKind::Busy);
    assert!(in_use.message.contains("Try again"), "{}", in_use.message);
    let missing_lib = launch_error(&LaunchError::LibraryMissing { path: "x".into() });
    assert_eq!(missing_lib.kind, ErrorKind::Folder);
    assert!(
        missing_lib.message.contains("drive"),
        "{}",
        missing_lib.message
    );
    // What the webview gets, as Tauri serialises it.
    let wire = serde_json::to_value(download_error(&source(S::KeyRevoked))).unwrap();
    assert_eq!(wire["kind"], "key_revoked");
    let view = ProductView {
        product: PRODUCT.into(),
        state: ProductState::Paused {
            version: Version::Release,
            folder: None,
            done_bytes: 1,
            total_bytes: 2,
            resume_at: Some(3),
            repair: false,
        },
        auto_update: true,
        update: Some("1.0.1".into()),
        versions: Versions {
            release: Availability::NotYet,
            development: Availability::NotIncluded,
        },
        installed: Some(InstalledVersion {
            version: Version::Development,
            label: "1.0.0".into(),
        }),
        target: Some(Version::Release),
        cpu_supported: true,
    };
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::json!({
            "product": PRODUCT, "state": "paused", "version": "release", "folder": null, "done_bytes": 1, "total_bytes": 2,
            "resume_at": 3, "repair": false, "auto_update": true, "update": "1.0.1",
            "versions": { "release": "not_yet", "development": "not_included" },
            "target": "release",
            "installed": { "version": "development", "label": "1.0.0" },
            "cpu_supported": true
        })
    );
}

#[test]
fn a_stop_after_the_last_engine_check_still_wins_over_activation() {
    // A Pause that lands while staging finishes (after the engine's last
    // cancel check) must not be acknowledged and then ignored.
    let world = World::new("late-stop");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    // As if Pause arrived after the engine stopped looking at its token.
    lib.entries()
        .get_mut(PRODUCT)
        .unwrap()
        .job
        .as_mut()
        .unwrap()
        .stop = Stop::Pause;
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(
        matches!(state(&lib), ProductState::Paused { .. }),
        "{:?}",
        state(&lib)
    );
    assert!(!world.library.join(PRODUCT).join("receipt.json").exists());
    // Resume installs.
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
}

#[test]
fn activation_cant_be_paused_or_cancelled() {
    let world = World::new("activating");
    let (lib, _, _) = library(&world, MemoryStore::new());
    lib.start_install(PRODUCT, None, None, None).unwrap();
    lib.entries()
        .get_mut(PRODUCT)
        .unwrap()
        .job
        .as_mut()
        .unwrap()
        .activating = true;
    assert_eq!(lib.pause(PRODUCT).unwrap_err().kind, ErrorKind::Busy);
    assert_eq!(
        rt().block_on(lib.cancel(PRODUCT)).unwrap_err().kind,
        ErrorKind::Busy
    );
    assert!(matches!(state(&lib), ProductState::Preparing { .. }));
}

#[test]
fn a_superseded_run_publishes_nothing() {
    let world = World::new("superseded");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    // Another run owns the product by the time this one ends.
    lib.entries()
        .get_mut(PRODUCT)
        .unwrap()
        .job
        .as_mut()
        .unwrap()
        .generation = run + 1;
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Preparing { .. }));
}

#[test]
fn a_quota_timer_cant_resume_after_cancel_or_a_newer_run() {
    let world = World::new("quota-timer");
    let stub = stub(&world.publish, Mode::QuotaOnChunks);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(
        state(&lib),
        ProductState::Paused {
            resume_at: Some(_),
            ..
        }
    ));
    // The timer's claim works while its quota pause stands...
    let (target, resumed) = lib
        .claim(PRODUCT, None, None, JobKind::Install, Start::Quota(run))
        .unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, resumed));
    // ...an older timer's doesn't...
    assert_eq!(
        lib.claim(PRODUCT, None, None, JobKind::Install, Start::Quota(run))
            .unwrap_err()
            .kind,
        ErrorKind::Busy
    );
    // ...and after Cancel, not even the current one's.
    rt.block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(state(&lib), ProductState::NotInstalled);
    assert_eq!(
        lib.claim(PRODUCT, None, None, JobKind::Install, Start::Quota(resumed))
            .unwrap_err()
            .kind,
        ErrorKind::Busy
    );
}

/// A pause that will never end by itself doesn't say that it will.
#[test]
fn a_quota_pause_that_cant_resume_waits_for_the_player() {
    let world = World::new("quota-refused");
    let stub = stub(&world.publish, Mode::QuotaOnChunks);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let resumes = || match state(&lib) {
        ProductState::Paused { resume_at, .. } => resume_at.is_some(),
        other => panic!("{other:?}"),
    };
    lib.stop_waiting(PRODUCT, run + 1);
    assert!(resumes(), "another run's");
    lib.stop_waiting(PRODUCT, run);
    assert!(!resumes());
    let waits = Library::<Recorder>::waits_for_quota(&lib.entries()[PRODUCT], run);
    assert!(!waits, "nor is it shown so after a Play");
}

#[test]
fn a_quota_pause_still_resumes_by_itself_after_a_play() {
    let world = World::new("quota-play").with_development("2026.12.30-dev", "2.0.0-dev");
    let stub = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    install(&lib, Version::Release);
    *stub.mode.lock().unwrap() = Mode::QuotaOnChunks;
    let (target, run) = lib
        .start_install(PRODUCT, Some(Version::Development), None, None)
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let waits = |s: &ProductState| {
        matches!(
            s,
            ProductState::Paused {
                resume_at: Some(_),
                ..
            }
        )
    };
    assert!(waits(&state(&lib)), "{:?}", state(&lib));

    lib.play(PRODUCT).unwrap();
    let after = wait_for(&lib, waits);
    assert!(waits(&after), "{after:?}");
    *stub.mode.lock().unwrap() = Mode::Serve;
    let (target, resumed) = lib
        .claim(PRODUCT, None, None, JobKind::Install, Start::Quota(run))
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, resumed));
    assert_eq!(
        installed(&lib).map(|(version, _)| version),
        Some(Version::Development)
    );
}

#[test]
fn a_failed_resume_keeps_the_partial_download_for_cancel() {
    let world = World::new("failed-resume");
    let stub = stub(&world.publish, Mode::QuotaOnChunks);
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(std::fs::read_dir(world.staging()).unwrap().count(), 1);
    // Resume while the service is down: it fails, and the partial stays.
    *stub.mode.lock().unwrap() = Mode::Refuse(502, "storage_unavailable");
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Failed { partial, .. } = state(&lib) else {
        panic!("{:?}", state(&lib))
    };
    assert_eq!(partial, Some(JobKind::Install));
    assert_eq!(std::fs::read_dir(world.staging()).unwrap().count(), 1);
    rt.block_on(lib.cancel(PRODUCT)).unwrap();
    assert_eq!(state(&lib), ProductState::NotInstalled);
    assert_eq!(std::fs::read_dir(world.staging()).unwrap().count(), 0);
}

#[test]
fn play_twice_starts_one_instance() {
    let world = World::new("play-twice");
    let (mut lib, _, recorder) = library(&world, MemoryStore::new());
    let exits = Arc::new(AtomicU64::new(0));
    let count = exits.clone();
    Arc::get_mut(&mut lib).unwrap().exited = Box::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    lib.play(PRODUCT).unwrap();
    assert_eq!(lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Busy);
    assert_eq!(exits.load(Ordering::SeqCst), 0);
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
    assert_eq!(exits.load(Ordering::SeqCst), 1);
}

#[test]
fn library_paths_are_checked_as_text_without_case() {
    let world = World::new("paths");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let state_dir = display(&world.setup.state.join("x"));
    let nested = display(&world.root.join("Other").join(PRODUCT).join("builds"));
    let inside_default = display(&world.library.join("Sub"));
    let mut bad = vec![state_dir.clone(), nested, inside_default];
    // NTFS ignores case, so the checks do too; other filesystems don't.
    if cfg!(windows) {
        bad.push(state_dir.to_uppercase());
    }
    for raw in &bad {
        let err = lib
            .start_install(PRODUCT, None, Some(raw.clone()), None)
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Folder, "{raw:?}");
    }
    // A name with two dots is a name, not a parent step.
    let dotted = display(&world.root.join("Old..Library"));
    assert!(lib.start_install(PRODUCT, None, Some(dotted), None).is_ok());
}

#[cfg(windows)]
#[test]
fn a_library_through_a_junction_is_refused_and_nothing_is_written() {
    let world = World::new("junction");
    let target = world.root.join("real");
    std::fs::create_dir_all(&target).unwrap();
    let link = world.root.join("link");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let through = display(&link.join("Library"));
    let err = rt()
        .block_on(lib.offer(PRODUCT, None, Some(through.clone())))
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Folder, "{err:?}");
    let (path, run) = lib
        .start_install(PRODUCT, None, Some(through), None)
        .unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), path, run));
    let ProductState::Failed { error, .. } = state(&lib) else {
        panic!("{:?}", state(&lib))
    };
    assert_eq!(error.kind, ErrorKind::Folder);
    assert_eq!(
        std::fs::read_dir(&target).unwrap().count(),
        0,
        "nothing is written through the link"
    );
    std::fs::remove_dir(&link).unwrap();
}

#[test]
fn a_pause_before_the_release_is_known_resumes_in_the_chosen_library() {
    let world = World::new("pause-custom");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let custom = world.root.join("Chosen Library");
    let rt = rt();
    let (target, run) = lib
        .start_install(PRODUCT, None, Some(display(&custom)), None)
        .unwrap();
    // Paused before any evidence arrived: no staging exists yet.
    lib.pause(PRODUCT).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Paused { .. }));
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    assert_eq!(target, custom, "Resume goes back to the chosen Library");
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(
        state(&lib),
        ProductState::Installed {
            folder: display(&custom.join(PRODUCT)),
            repaired: false,
        }
    );
    assert!(!world.library.join(PRODUCT).exists());
}

#[test]
fn a_quota_stop_before_the_release_is_known_keeps_the_chosen_library() {
    let world = World::new("quota-custom");
    let stub = stub(&world.publish, Mode::Refuse(429, "unused"));
    // Cloudflare's own 1027 page, before any evidence: no marker header.
    *stub.mode.lock().unwrap() = Mode::QuotaOnEverything;
    let world = world.with_source(SourceConfig::Worker(stub.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let custom = world.root.join("Chosen Library");
    let rt = rt();
    let (target, run) = lib
        .start_install(PRODUCT, None, Some(display(&custom)), None)
        .unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Paused {
        resume_at: Some(_), ..
    } = state(&lib)
    else {
        panic!("{:?}", state(&lib))
    };
    // The timer's resume claims the chosen Library.
    let (target, _) = lib
        .claim(PRODUCT, None, None, JobKind::Install, Start::Quota(run))
        .unwrap();
    assert_eq!(target, custom);
}

// ---- Settings: Libraries and Downloads (#36) ----

#[test]
fn settings_lists_the_libraries_from_the_hub_index_with_their_space() {
    let world = World::new("settings-list");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let before = lib.library_folders().unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].path, display(&world.library));
    assert!(before[0].is_default && before[0].is_machine && before[0].available);
    assert!(before[0].free_bytes.is_some());
    assert_eq!(before[0].used_bytes, 0);
    assert!(before[0].products.is_empty());

    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let after = lib.library_folders().unwrap();
    assert_eq!(after[0].products, [PRODUCT]);
    // The build's files, plus its signed evidence in `.hub\`.
    assert!(after[0].used_bytes >= world.files_len, "{after:?}");

    // A Library only the index knows (another Windows user's) is listed too,
    // and one whose drive is gone shows as unavailable.
    let other = world.root.join("Theirs");
    std::fs::create_dir_all(&other).unwrap();
    Machine::new(&world.setup.state, vec![])
        .add_library(&other)
        .unwrap();
    let gone = world.root.join("Gone");
    std::fs::create_dir_all(&gone).unwrap();
    Machine::new(&world.setup.state, vec![])
        .add_library(&gone)
        .unwrap();
    std::fs::remove_dir(&gone).unwrap();
    let listed = lib.library_folders().unwrap();
    let paths: Vec<&str> = listed.iter().map(|l| l.path.as_str()).collect();
    assert_eq!(
        paths,
        [display(&world.library), display(&other), display(&gone)]
    );
    assert!(listed[1].available && !listed[1].is_default);
    assert!(!listed[2].available);
    assert_eq!(listed[2].free_bytes, None);
}

#[test]
fn a_library_added_in_settings_is_created_indexed_and_remembered() {
    let world = World::new("settings-add");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let added = world.root.join("Added Library");
    let list = lib.add_library(&display(&added)).unwrap();
    assert!(added.is_dir());
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].path, display(&added));
    let index = Machine::new(&world.setup.state, vec![]).index().unwrap();
    assert!(
        index
            .index
            .libraries()
            .iter()
            .any(|l| same_path(&plain_text(l), &added))
    );
    let settings = std::fs::read_to_string(world.root.join("settings.json")).unwrap();
    assert!(settings.contains("Added Library"), "{settings}");

    // The same folder again, one inside it, the hub's own, or a bad path: refused.
    let inside = display(&added.join("Inner"));
    let state_dir = display(&world.setup.state);
    let mut refused = vec![
        display(&added),
        inside,
        state_dir,
        "relative".into(),
        String::new(),
    ];
    // Paths compare without case on Windows, as NTFS does (`same_path`).
    if cfg!(windows) {
        refused.push(display(&added).to_uppercase());
    }
    for raw in refused {
        let err = lib.add_library(&raw).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Folder, "{raw:?}");
    }
    assert_eq!(lib.library_folders().unwrap().len(), 2);
}

#[test]
fn the_default_library_chosen_in_settings_takes_new_installs() {
    let world = World::new("settings-default");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let added = world.root.join("Fast Drive");
    lib.add_library(&display(&added)).unwrap();
    let list = lib.set_default_library(&display(&added)).unwrap();
    assert!(!list[0].is_default && list[1].is_default);

    let rt = rt();
    let offer = rt.block_on(lib.offer(PRODUCT, None, None)).unwrap();
    assert_eq!(offer.folder, display(&added.join(PRODUCT)));
    let (target, _) = lib.start_install(PRODUCT, None, None, None).unwrap();
    assert!(same_path(&target, &added));

    // It survives a restart, and the machine Library can be the default again.
    let (again, _, _) = library(&world, MemoryStore::new());
    assert!(again.library_folders().unwrap()[1].is_default);
    let list = again.set_default_library(&display(&world.library)).unwrap();
    assert!(list[0].is_default);

    // Only a listed Library can be the default or be opened.
    let elsewhere = display(&world.root.join("Elsewhere"));
    assert_eq!(
        lib.set_default_library(&elsewhere).unwrap_err().kind,
        ErrorKind::Folder
    );
    assert_eq!(
        lib.library_to_open(&elsewhere).unwrap_err().kind,
        ErrorKind::Folder
    );
    assert!(same_path(
        &lib.library_to_open(&display(&added)).unwrap(),
        &added
    ));
}

#[cfg(windows)]
#[test]
fn a_listed_library_behind_a_junction_is_not_opened() {
    let world = World::new("settings-junction");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let added = world.root.join("Added");
    lib.add_library(&display(&added)).unwrap();
    // Swapped for a junction after it was added.
    std::fs::remove_dir(&added).unwrap();
    let target = world.root.join("target");
    std::fs::create_dir_all(&target).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&added)
        .arg(&target)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let err = lib.library_to_open(&display(&added)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Folder);
    assert!(err.message.contains("link"), "{err:?}");
    assert_eq!(
        lib.set_default_library(&display(&added)).unwrap_err().kind,
        ErrorKind::Folder
    );
    let listed = lib.library_folders().unwrap();
    assert!(!listed[1].available);
    std::fs::remove_dir(&added).unwrap();
}

#[test]
fn download_choices_are_stored_and_apply_to_new_installs() {
    let world = World::new("settings-downloads");
    let (lib, _, _) = library(&world, MemoryStore::new());
    assert_eq!(
        lib.download_prefs(),
        DownloadPrefs {
            auto_update: true,
            limit: None
        }
    );
    let prefs = DownloadPrefs {
        auto_update: false,
        limit: Some(5 * 1024 * 1024),
    };
    assert_eq!(lib.set_download_prefs(prefs).unwrap(), prefs);
    assert_eq!(
        lib.limit.load(std::sync::atomic::Ordering::Relaxed),
        5 * 1024 * 1024
    );
    // A product with no choice of its own follows the default.
    assert!(!view(&lib).auto_update);
    let rt = rt();
    assert!(
        !rt.block_on(lib.offer(PRODUCT, None, None))
            .unwrap()
            .auto_update
    );

    // Out of range is refused and changes nothing.
    for limit in [0, folders::MIN_LIMIT - 1, folders::MAX_LIMIT + 1] {
        assert!(
            lib.set_download_prefs(DownloadPrefs {
                auto_update: true,
                limit: Some(limit)
            })
            .is_err()
        );
    }
    let (again, _, _) = library(&world, MemoryStore::new());
    assert_eq!(again.download_prefs(), prefs);
    assert_eq!(
        again.limit.load(std::sync::atomic::Ordering::Relaxed),
        5 * 1024 * 1024
    );
    // Turning the limit off.
    let off = DownloadPrefs {
        auto_update: true,
        limit: None,
    };
    again.set_download_prefs(off).unwrap();
    assert_eq!(again.limit.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn a_speed_limit_still_installs() {
    let world = World::new("settings-limit");
    let (lib, _, _) = library(&world, MemoryStore::new());
    // Fast enough for the test, so it only proves the wrapper is in the path.
    lib.set_download_prefs(DownloadPrefs {
        auto_update: true,
        limit: Some(folders::MAX_LIMIT),
    })
    .unwrap();
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
}

#[test]
fn repair_restores_corrupted_file_emits_progress_and_launches() {
    let world = World::new("tauri-repair");
    let (lib, views, _recorder) = library(&world, MemoryStore::new());
    let rt = rt();

    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));

    // Corrupt a build file and verify Play fails until Repair fixes it.
    let greeting = world
        .library
        .join(PRODUCT)
        .join("builds")
        .join("2026.12.19-0001")
        .join("data")
        .join("greeting.txt");
    std::fs::write(&greeting, b"corrupted").unwrap();
    views.lock().unwrap().clear();
    assert_eq!(lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Verification);
    // The refusal is the product's state, with its folder, so the webview
    // shows the error and its Repair beside Play (#117).
    let folder = display(&world.library.join(PRODUCT));
    let ProductState::Failed {
        error,
        folder: Some(failed_in),
        partial: None,
    } = state(&lib)
    else {
        panic!("{:?}", state(&lib));
    };
    assert_eq!(error.kind, ErrorKind::Verification);
    assert!(error.message.contains("Repair"), "{}", error.message);
    assert_eq!(failed_in, folder);
    assert!(
        views
            .lock()
            .unwrap()
            .iter()
            .any(|v| matches!(v.state, ProductState::Failed { .. })),
        "the refusal is emitted"
    );

    views.lock().unwrap().clear();
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt.block_on(lib.clone().run_repair(PRODUCT.into(), target, run));

    // A finished repair says so.
    assert_eq!(
        state(&lib),
        ProductState::Installed {
            folder,
            repaired: true,
        }
    );
    assert_eq!(std::fs::read(&greeting).unwrap(), b"hello");

    let emitted: Vec<ProductState> = views
        .lock()
        .unwrap()
        .iter()
        .map(|v| v.state.clone())
        .collect();
    assert!(
        emitted
            .iter()
            .any(|s| matches!(s, ProductState::Preparing { repair: true }))
    );
    assert!(
        emitted
            .iter()
            .any(|s| matches!(s, ProductState::Repairing { .. })),
        "{emitted:?}"
    );
    assert!(matches!(
        emitted.last(),
        Some(ProductState::Installed { .. })
    ));

    // Play succeeds again after repair.
    lib.play(PRODUCT).unwrap();
}

#[test]
fn a_paused_repair_says_it_is_a_repair_and_resumes_as_one() {
    // The webview's Resume must call `product_repair`, not `install_start`,
    // so a paused repair says what it was (#117).
    let world = World::new("tauri-repair-pause");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));

    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    lib.pause(PRODUCT).unwrap();
    assert!(matches!(
        state(&lib),
        ProductState::Paused { repair: true, .. }
    ));
    rt.block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert!(
        matches!(state(&lib), ProductState::Paused { repair: true, .. }),
        "{:?}",
        state(&lib)
    );

    // Resume is a repair again, and finishes installed.
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt.block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
}

#[test]
fn a_cancelled_repair_leaves_the_product_installed_but_not_repaired() {
    // Repairing -> Cancel -> Installed must not read as a finished repair.
    let world = World::new("tauri-repair-cancel");
    let (lib, views, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));

    views.lock().unwrap().clear();
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt.block_on(lib.cancel(PRODUCT)).unwrap();
    rt.block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert_eq!(
        state(&lib),
        ProductState::Installed {
            folder: display(&world.library.join(PRODUCT)),
            repaired: false,
        }
    );
    assert!(
        views
            .lock()
            .unwrap()
            .iter()
            .all(|v| !matches!(v.state, ProductState::Installed { repaired: true, .. })),
        "nothing said it was repaired"
    );
    // On the wire, `repaired` appears only when it's true.
    let wire = serde_json::to_value(ProductState::Installed {
        folder: "x".into(),
        repaired: false,
    })
    .unwrap();
    assert!(wire.get("repaired").is_none(), "{wire}");
}

#[test]
fn kept_entries_say_why_in_a_kind_the_webview_reads() {
    assert_eq!(
        KeptKind::of("unmanaged entry in product folder"),
        KeptKind::Unmanaged
    );
    assert_eq!(
        KeptKind::of("not a managed product folder"),
        KeptKind::Unmanaged
    );
    // The engine's own `FsError::InUse` text, whatever it says.
    assert_eq!(
        KeptKind::of(&hub_engine::install::fs::FsError::InUse.to_string()),
        KeptKind::InUse
    );
    assert_eq!(
        KeptKind::of("Access is denied. (os error 5)"),
        KeptKind::Other
    );
    let wire = serde_json::to_value(LeftBehindView {
        path: r"C:\x".into(),
        kind: KeptKind::InUse,
        reason: "r".into(),
    })
    .unwrap();
    assert_eq!(wire["kind"], "in_use");
}

#[test]
fn only_refusals_the_build_is_to_blame_for_offer_repair() {
    // A damaged receipt is the build's: Repair.
    let receipt = launch_error(&LaunchError::Install(InstallError::BadReceipt {
        path: "receipt.json".into(),
        message: "x".into(),
    }));
    assert_eq!(receipt.kind, ErrorKind::Verification);
    // The hub's own trust state isn't: no Repair, and not worded as a download.
    let ui = launch_error(&LaunchError::Trust(TrustError::CheckpointLimit));
    assert_ne!(ui.kind, ErrorKind::Verification, "{}", ui.message);
    assert!(!ui.message.contains("Repair"), "{}", ui.message);
    // Nor is a hub that is too old for the build: only updating it helps.
    let version = hub_engine::record::HubVersion::current();
    let old = launch_error(&LaunchError::Trust(TrustError::HubTooOld {
        needed: version,
        hub: version,
    }));
    assert_eq!(old.kind, ErrorKind::HubTooOld);
    assert_eq!(
        launch_error(&LaunchError::Moved).kind,
        ErrorKind::Verification
    );
}

#[test]
fn repair_reinstalls_when_hub_evidence_is_damaged() {
    let world = World::new("tauri-repair-reinstall");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();

    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));

    // Delete `.hub/release.sig`: repair must fall back to reinstalling the
    // channel's current release (same build ID via `reactivate`).
    let sig = world
        .library
        .join(PRODUCT)
        .join("builds")
        .join("2026.12.19-0001")
        .join(".hub")
        .join("release.sig");
    std::fs::remove_file(&sig).unwrap();

    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt.block_on(lib.clone().run_repair(PRODUCT.into(), target, run));

    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    assert!(sig.is_file());
    lib.play(PRODUCT).unwrap();
}

#[test]
fn uninstall_removes_product_updates_index_and_emits_events() {
    let world = World::new("tauri-uninstall");
    let (lib, views, _) = library(&world, MemoryStore::new());
    let rt = rt();

    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(matches!(state(&lib), ProductState::Installed { .. }));

    views.lock().unwrap().clear();
    let outcome = rt.block_on(lib.uninstall(PRODUCT)).unwrap();
    assert!(outcome.folder_removed);
    assert!(outcome.left_behind.is_empty());
    assert!(outcome.warnings.is_empty());
    assert!(!world.library.join(PRODUCT).exists());

    let emitted: Vec<ProductState> = views
        .lock()
        .unwrap()
        .iter()
        .map(|v| v.state.clone())
        .collect();
    assert_eq!(
        emitted,
        vec![ProductState::Uninstalling, ProductState::NotInstalled]
    );
    assert_eq!(state(&lib), ProductState::NotInstalled);
    assert!(
        Machine::new(&world.setup.state, vec![world.library.clone()])
            .index()
            .unwrap()
            .index
            .products()
            .is_empty()
    );
}

#[test]
fn repair_and_uninstall_refuse_while_product_is_running() {
    struct Held(Arc<std::sync::Barrier>);
    struct HeldProc(Arc<std::sync::Barrier>);
    impl Process for HeldProc {
        fn wait(&mut self) -> std::io::Result<ExitCode> {
            self.0.wait();
            Ok(ExitCode { code: Some(0) })
        }
        fn is_running(&mut self) -> std::io::Result<bool> {
            Ok(true)
        }
        fn stop(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Spawn for Held {
        fn spawn(&self, _: &Plan) -> std::io::Result<Started> {
            Ok(Started::unchecked(HeldProc(self.0.clone())))
        }
    }

    let world = World::new("tauri-running-refuse");
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let launcher =
        Launcher::with_spawner(Held(barrier.clone())).with_elevation(|| Ok(Elevation::Standard));
    let store: Box<dyn KeyStore> = Box::new(MemoryStore::new());
    let lib = Arc::new(
        Library::with_launcher(
            Config {
                setup: Ok(world.setup.clone()),
            },
            Ok(TesterKeys::new(store)),
            Some(world.root.join("settings.json")),
            launcher,
            Box::new(|_| {}),
        )
        .with_options(
            Options {
                retries: 0,
                backoff: Duration::from_millis(1),
                ..Options::default()
            },
            now,
        ),
    );
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));

    lib.play(PRODUCT).unwrap();
    // A running product is "close it first" (#117), not "the hub is busy".
    assert_eq!(
        lib.start_repair(PRODUCT).unwrap_err().kind,
        ErrorKind::InUse
    );
    assert_eq!(
        rt.block_on(lib.uninstall(PRODUCT)).unwrap_err().kind,
        ErrorKind::InUse
    );

    // Release the running product so the waiter thread exits cleanly.
    barrier.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !lib
            .launcher
            .running()
            .is_running(&ProductId::parse(PRODUCT).unwrap())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn headless_remove_products_obeys_elevation_table_and_clears_state() {
    use crate::headless::{HeadlessError, ReadOnlyTrustStore, run_remove_products_with};
    use crate::trust_store::HubTrustStore;
    use hub_engine::launch::RunningBuilds;
    use hub_engine::trust::Trust;

    let world = World::new("headless-remove");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let rt = rt();
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt.block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert!(world.library.join(PRODUCT).is_dir());

    let machine = Machine::new(&world.setup.state, vec![world.library.clone()]);
    let running = RunningBuilds::default();
    let ro_dir = world.root.join("no-trust-dir");
    let make_trust = || {
        Trust::new(
            world.setup.embedded.clone(),
            ReadOnlyTrustStore::new(HubTrustStore::development(ro_dir.clone())),
        )
    };

    // ADR 0004: Elevated, AlwaysElevated and failed query all refuse and delete nothing.
    for reading in [
        Ok(Elevation::Elevated),
        Ok(Elevation::AlwaysElevated),
        Err(std::io::Error::from_raw_os_error(5)),
    ] {
        let err =
            run_remove_products_with(|| reading, &machine, &make_trust(), &running).unwrap_err();
        assert!(matches!(err, HeadlessError::Elevated(_)), "{err:?}");
        assert!(world.library.join(PRODUCT).join("receipt.json").exists());
    }

    // Standard (unelevated) removes the product, clears state\index\ and
    // state\locks\, and creates no per-user checkpoint folder.
    let report = run_remove_products_with(
        || Ok(Elevation::Standard),
        &machine,
        &make_trust(),
        &running,
    )
    .unwrap();
    assert_eq!(report.removed.len(), 1);
    assert!(report.left_behind.is_empty(), "{:?}", report.left_behind);
    assert!(report.state_cleared);
    assert!(!world.library.join(PRODUCT).exists());
    assert!(!ro_dir.exists(), "uninstall must not write per-user trust");
    assert_eq!(
        std::fs::read_dir(world.setup.state.join("index"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        std::fs::read_dir(world.setup.state.join("locks"))
            .unwrap()
            .count(),
        0
    );
}

// ---- The launch check ----

/// A product with the check, played by a thread: it asks, and exits with 77
/// unless it likes the answer. Each start plays the next act.
#[derive(Clone, Default)]
struct Game {
    acts: Arc<Mutex<Vec<Act>>>,
    starts: Arc<AtomicUsize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// Starts with a pass and exits when told to close.
    Plays,
    /// Never accepts a pass.
    Refuses,
    /// Ignores a refusal and stays.
    Stays,
    /// The same, and can't be stopped.
    Clings,
    /// Says something else first.
    Banner,
}

struct GameProcess {
    code: Arc<Mutex<Option<i32>>>,
    playing: Arc<AtomicBool>,
    clings: bool,
}

impl Process for GameProcess {
    fn wait(&mut self) -> std::io::Result<ExitCode> {
        loop {
            if let Some(code) = *self.code.lock().unwrap() {
                return Ok(ExitCode { code: Some(code) });
            }
            // The test closes a game that is playing by looking at it twice.
            if self.playing.swap(false, Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(300));
                *self.code.lock().unwrap() = Some(0);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn is_running(&mut self) -> std::io::Result<bool> {
        Ok(self.code.lock().unwrap().is_none())
    }
    fn stop(&mut self) -> std::io::Result<()> {
        if self.clings {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        self.code.lock().unwrap().get_or_insert(1);
        Ok(())
    }
}

impl Spawn for Game {
    fn spawn(&self, plan: &Plan) -> std::io::Result<Started> {
        assert!(plan.check);
        let act = self.acts.lock().unwrap().remove(0);
        self.starts.fetch_add(1, Ordering::SeqCst);
        let (their_input, input) = std::io::pipe()?;
        let (output, mut their_output) = std::io::pipe()?;
        let process = GameProcess {
            code: Arc::default(),
            playing: Arc::default(),
            clings: act == Act::Clings,
        };
        let (code, playing) = (process.code.clone(), process.playing.clone());
        std::thread::spawn(move || {
            if act == Act::Banner {
                let _ = writeln!(their_output, "loading");
            }
            let nonce = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
            let _ = writeln!(their_output, "buildmed-launch 1 {nonce}");
            let mut line = String::new();
            let _ = BufReader::new(their_input).read_line(&mut line);
            match act {
                Act::Plays if line == "pass aa.bb.cc\n" => playing.store(true, Ordering::SeqCst),
                Act::Stays | Act::Clings => {}
                _ => {
                    code.lock().unwrap().get_or_insert(REFUSED_EXIT);
                }
            }
        });
        Ok(Started {
            process: Box::new(process),
            pipes: Some(Pipes { output, input }),
        })
    }
}

/// `None` never answers.
struct Issuer {
    signed_in: AtomicBool,
    /// Holds the answer back until something arrives.
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    answer: Option<Result<(), Refusal>>,
    /// Answers only the first request.
    once: bool,
    asked: Mutex<Vec<PassRequest>>,
}

impl PassIssuer for Issuer {
    fn signed_in(&self) -> bool {
        self.signed_in.load(Ordering::SeqCst)
    }
    fn issue<'a>(
        &'a self,
        request: &'a PassRequest,
        _: tokio::time::Instant,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>> {
        let mut asked = self.asked.lock().unwrap();
        asked.push(request.clone());
        let silent = self.once && asked.len() > 1;
        let gate = self.gate.lock().unwrap().take();
        Box::pin(async move {
            while gate
                .as_ref()
                .is_some_and(|gate| gate.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            match self.answer.clone().filter(|_| !silent) {
                Some(answer) => answer.map(|()| LaunchPass::parse("aa.bb.cc".into()).unwrap()),
                None => std::future::pending().await,
            }
        })
    }
}

struct Checked {
    lib: Arc<Library<Game>>,
    views: Views,
    game: Game,
    issuer: Arc<Issuer>,
}

/// The test app installed, with the launch check on.
fn checked(world: &World, acts: &[Act], answer: Option<Result<(), Refusal>>) -> Checked {
    checked_with(world, acts, answer, true, false)
}

fn checked_with(
    world: &World,
    acts: &[Act],
    answer: Option<Result<(), Refusal>>,
    signed_in: bool,
    once: bool,
) -> Checked {
    let (plain, _, _) = library(world, MemoryStore::new());
    if world.setup.development.is_empty() {
        install(&plain, Version::Release);
    } else {
        install(&plain, Version::Development);
    }
    let views: Views = Arc::default();
    let seen = views.clone();
    let game = Game {
        acts: Arc::new(Mutex::new(acts.to_vec())),
        ..Game::default()
    };
    let issuer = Arc::new(Issuer {
        signed_in: AtomicBool::new(signed_in),
        gate: Mutex::default(),
        answer,
        once,
        asked: Mutex::default(),
    });
    let launcher = Launcher::with_spawner(game.clone())
        .with_elevation(|| Ok(Elevation::Standard))
        .with_checked(vec![ProductId::parse(PRODUCT).unwrap()]);
    let store: Box<dyn KeyStore> = Box::new(MemoryStore::new());
    let mut lib = Library::with_launcher(
        Config {
            setup: Ok(world.setup.clone()),
        },
        Ok(TesterKeys::new(store)),
        Some(world.root.join("settings.json")),
        launcher,
        Box::new(move |view| seen.lock().unwrap().push(view.clone())),
    )
    .with_issuer(Some(issuer.clone()));
    lib.limits = Limits {
        challenge: Duration::from_secs(5),
        answer: Duration::from_secs(5),
    };
    let lib = Arc::new(lib);
    lib.products();
    Checked {
        lib,
        views,
        game,
        issuer,
    }
}

impl Checked {
    fn state(&self) -> ProductState {
        let views = self.lib.products();
        views
            .into_iter()
            .find(|v| v.product == PRODUCT)
            .unwrap()
            .state
    }

    /// Waits until nothing is starting or running any more.
    fn settle(&self) -> ProductState {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let state = self.state();
            if !matches!(
                state,
                ProductState::Starting { .. } | ProductState::Running { .. }
            ) {
                return state;
            }
            assert!(Instant::now() < until, "still {state:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The states shown since the last call, by name, repeats left out.
    fn shown(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = std::mem::take(&mut *self.views.lock().unwrap())
            .iter()
            .filter(|v| v.product == PRODUCT)
            .map(|v| match v.state {
                ProductState::Starting { .. } => "starting",
                ProductState::Running { .. } => "running",
                ProductState::Installed { .. } => "installed",
                ProductState::Failed { .. } => "failed",
                _ => "other",
            })
            .collect();
        names.dedup();
        names
    }

    /// Waits until a pass has been asked for `times` times.
    fn wait_asked(&self, times: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.issuer.asked.lock().unwrap().len() < times {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn starts(&self) -> usize {
        self.game.starts.load(Ordering::SeqCst)
    }
}

fn failed_kind(state: &ProductState) -> ErrorKind {
    match state {
        ProductState::Failed {
            error,
            folder: Some(_),
            ..
        } => error.kind,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_checked_product_plays_with_a_pass_for_what_is_installed() {
    let world = World::new("check-plays").with_development("2026.12.30-dev", "2.0.0-dev");
    let c = checked(&world, &[Act::Plays], Some(Ok(())));
    c.shown();
    c.lib.play(PRODUCT).unwrap();
    assert!(matches!(c.settle(), ProductState::Installed { .. }));
    assert_eq!(c.shown(), ["starting", "running", "installed"]);
    let asked = c.issuer.asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].product.as_str(), PRODUCT);
    assert!(
        asked[0].track.starts_with("development/"),
        "{}",
        asked[0].track
    );
}

#[test]
fn every_refusal_is_explained_and_play_stays() {
    for (refusal, kind, says) in [
        (Refusal::NoLicence, ErrorKind::Licence, "no current licence"),
        (
            Refusal::DevelopmentNotIncluded,
            ErrorKind::NotIncluded,
            "includes Development",
        ),
        (Refusal::SignInRequired, ErrorKind::SignIn, "Sign in again"),
        (
            Refusal::Offline,
            ErrorKind::LicenceCheck,
            "internet connection",
        ),
        (
            Refusal::ClockWrong,
            ErrorKind::LicenceCheck,
            "date and time",
        ),
        (
            Refusal::RateLimited,
            ErrorKind::LicenceCheck,
            "Wait a minute",
        ),
        (Refusal::Unavailable, ErrorKind::LicenceCheck, "right now"),
    ] {
        let world = World::new("check-refused");
        let c = checked(&world, &[Act::Refuses], Some(Err(refusal.clone())));
        c.lib.play(PRODUCT).unwrap();
        let state = c.settle();
        assert_eq!(failed_kind(&state), kind, "{refusal:?}");
        let ProductState::Failed { error, .. } = state else {
            unreachable!()
        };
        assert!(error.message.contains(says), "{}", error.message);
        // Refused is refused: it isn't started again by itself.
        assert_eq!(c.starts(), 1);
        assert!(!c.shown().contains(&"running"));
        // The player can try again.
        c.game.acts.lock().unwrap().push(Act::Refuses);
        c.lib.play(PRODUCT).unwrap();
        c.settle();
        assert_eq!(c.starts(), 2);
    }
}

fn release_licence() -> Licence {
    Licence {
        product: PRODUCT.into(),
        development: false,
        ends_at: None,
        revoked: false,
    }
}

/// What was said about the licences from before doesn't outlast them.
#[test]
fn a_refusal_goes_once_the_licences_change() {
    for (refusal, kind) in [
        (Refusal::NoLicence, ErrorKind::Licence),
        (Refusal::SignInRequired, ErrorKind::SignIn),
        (Refusal::Offline, ErrorKind::LicenceCheck),
    ] {
        let world = World::new("check-changes");
        let c = checked(&world, &[Act::Refuses], Some(Err(refusal)));
        c.lib.play(PRODUCT).unwrap();
        assert_eq!(failed_kind(&c.settle()), kind);
        // It still holds while there is no licence.
        c.lib.set_licences(Some(vec![]));
        let still = matches!(c.state(), ProductState::Failed { .. });
        assert_eq!(still, kind == ErrorKind::Licence);
        c.lib.set_licences(Some(vec![release_licence()]));
        assert!(matches!(c.state(), ProductState::Installed { .. }));
    }
    // "No licence" isn't the reason any more once there is one for Release.
    let world = World::new("check-reason").with_development("2026.12.30-dev", "2.0.0-dev");
    let mut c = checked(&world, &[Act::Refuses], Some(Err(Refusal::NoLicence)));
    // The test setup gives Development to everyone.
    let setup = Arc::get_mut(&mut c.lib).unwrap().setup.as_mut().unwrap();
    setup.development.clear();
    c.lib.play(PRODUCT).unwrap();
    assert_eq!(failed_kind(&c.settle()), ErrorKind::Licence);
    c.lib.set_licences(Some(vec![release_licence()]));
    let development = c.lib.versions(PRODUCT).development;
    assert_eq!(development, Availability::NotIncluded);
    assert!(matches!(c.state(), ProductState::Installed { .. }));
    // Any other failure stays.
    let world = World::new("check-stays");
    let c = checked(&world, &[Act::Refuses, Act::Refuses], Some(Ok(())));
    c.lib.play(PRODUCT).unwrap();
    let kind = failed_kind(&c.settle());
    assert!(!matches!(kind, ErrorKind::Licence | ErrorKind::SignIn));
    c.lib.set_licences(Some(vec![release_licence()]));
    assert_eq!(failed_kind(&c.state()), kind);
}

/// The account that pressed Play signs out while the portal is being asked,
/// and the next one's licences are there before the answer.
#[test]
fn a_late_refusal_isnt_said_to_the_next_account() {
    for (refusal, next, shows) in [
        (Refusal::NoLicence, Some(vec![release_licence()]), None),
        (Refusal::SignInRequired, Some(vec![release_licence()]), None),
        (Refusal::Offline, Some(vec![release_licence()]), None),
        (Refusal::SignInRequired, Some(vec![]), None),
        // It holds for the next one as well.
        (Refusal::NoLicence, Some(vec![]), Some(ErrorKind::Licence)),
        // Nobody has signed in since.
        (Refusal::SignInRequired, None, Some(ErrorKind::SignIn)),
    ] {
        let world = World::new("check-late");
        let c = checked(&world, &[Act::Refuses], Some(Err(refusal.clone())));
        let (answer, wait) = std::sync::mpsc::channel();
        *c.issuer.gate.lock().unwrap() = Some(wait);
        c.lib.play(PRODUCT).unwrap();
        c.wait_asked(1);
        c.lib.signed_out();
        c.lib.set_licences(None);
        c.issuer.signed_in.store(next.is_some(), Ordering::SeqCst);
        c.lib.set_licences(next);
        answer.send(()).unwrap();
        let state = c.settle();
        match shows {
            Some(kind) => assert_eq!(failed_kind(&state), kind, "{refusal:?}"),
            None => assert!(
                matches!(state, ProductState::Installed { .. }),
                "{refusal:?}: {state:?}"
            ),
        }
    }
}

/// The next account signs in without a connection, so nothing is known of its
/// licences. "Sign in again" is done all the same.
#[test]
fn a_sign_in_ends_what_asked_for_it() {
    let world = World::new("check-signs-in");
    let c = checked(&world, &[Act::Refuses], Some(Err(Refusal::SignInRequired)));
    c.issuer.signed_in.store(true, Ordering::SeqCst);
    c.lib.play(PRODUCT).unwrap();
    c.wait_asked(1);
    c.issuer.signed_in.store(false, Ordering::SeqCst);
    c.lib.signed_out();
    assert_eq!(failed_kind(&c.settle()), ErrorKind::SignIn);
    c.shown();
    c.issuer.signed_in.store(true, Ordering::SeqCst);
    c.lib.signed_in();
    assert_eq!(c.shown(), ["installed"]);
}

#[test]
fn a_pass_that_isnt_taken_is_tried_once_more() {
    let world = World::new("check-again");
    let c = checked(&world, &[Act::Refuses, Act::Plays], Some(Ok(())));
    c.lib.play(PRODUCT).unwrap();
    assert!(matches!(c.settle(), ProductState::Installed { .. }));
    assert_eq!((c.starts(), c.issuer.asked.lock().unwrap().len()), (2, 2));

    let world = World::new("check-twice");
    let c = checked(&world, &[Act::Refuses, Act::Refuses], Some(Ok(())));
    c.lib.play(PRODUCT).unwrap();
    let state = c.settle();
    assert_eq!(failed_kind(&state), ErrorKind::Other);
    assert!(format!("{state:?}").contains("didn't accept"));
    assert_eq!(c.starts(), 2);
}

#[test]
fn a_program_that_asks_wrongly_is_closed_and_said_so() {
    let world = World::new("check-banner");
    let c = checked(&world, &[Act::Banner], Some(Ok(())));
    c.lib.play(PRODUCT).unwrap();
    let state = c.settle();
    assert_eq!(failed_kind(&state), ErrorKind::Other);
    assert!(format!("{state:?}").contains("didn't start as it should"));
    assert!(c.issuer.asked.lock().unwrap().is_empty());
    assert_eq!(c.starts(), 1);
}

#[test]
fn cancel_ends_a_start_and_leaves_the_product_as_it_was() {
    let world = World::new("check-cancel");
    let c = checked(&world, &[Act::Refuses, Act::Plays], None);
    // Nothing to cancel yet.
    c.lib.cancel_play(PRODUCT).unwrap();
    c.lib.play(PRODUCT).unwrap();
    c.wait_asked(1);
    assert!(matches!(c.state(), ProductState::Starting { .. }));
    // While it starts, nothing else touches the product.
    assert_eq!(c.lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Busy);
    assert_eq!(
        c.lib.start_repair(PRODUCT).unwrap_err().kind,
        ErrorKind::Busy
    );
    let install = c.lib.start_install(PRODUCT, None, None, None);
    assert_eq!(install.unwrap_err().kind, ErrorKind::Busy);
    let uninstall = rt().block_on(c.lib.uninstall(PRODUCT));
    assert_eq!(uninstall.unwrap_err().kind, ErrorKind::Busy);
    let begun = Instant::now();
    c.lib.cancel_play(PRODUCT).unwrap();
    assert!(matches!(c.settle(), ProductState::Installed { .. }));
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "not the time limit"
    );
    assert!(!c.shown().contains(&"failed"));
}

#[test]
fn a_start_cancelled_before_the_product_runs_starts_nothing() {
    let world = World::new("check-cancel-early");
    let c = checked(&world, &[], None);
    // The check of the build waits for this.
    let held = c.lib.trust_guard();
    std::thread::scope(|scope| {
        let play = scope.spawn(|| c.lib.play(PRODUCT));
        while !matches!(c.state(), ProductState::Starting { .. }) {
            std::thread::sleep(Duration::from_millis(5));
        }
        c.lib.cancel_play(PRODUCT).unwrap();
        drop(held);
        play.join().unwrap().unwrap();
    });
    assert!(matches!(c.state(), ProductState::Installed { .. }));
    assert_eq!(c.starts(), 0);
    assert!(!c.shown().contains(&"failed"));
}

#[test]
fn the_second_try_can_be_cancelled_too() {
    let world = World::new("check-cancel-again");
    let acts = [Act::Refuses, Act::Refuses];
    let c = checked_with(&world, &acts, Some(Ok(())), true, true);
    c.lib.play(PRODUCT).unwrap();
    c.wait_asked(2);
    assert!(matches!(c.state(), ProductState::Starting { .. }));
    let begun = Instant::now();
    c.lib.cancel_play(PRODUCT).unwrap();
    assert!(matches!(c.settle(), ProductState::Installed { .. }));
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "not the time limit"
    );
}

/// A refused product that doesn't exit is closed, so it can't keep the build
/// in use.
#[test]
fn a_refused_product_that_stays_is_closed() {
    let world = World::new("check-stays");
    let c = checked(&world, &[Act::Stays], Some(Err(Refusal::NoLicence)));
    c.lib.play(PRODUCT).unwrap();
    assert_eq!(failed_kind(&c.settle()), ErrorKind::Licence);
    let id = ProductId::parse(PRODUCT).unwrap();
    assert!(!c.lib.launcher.running().is_running(&id));
}

/// It has no pass, so it can't be used, but its files still are.
#[test]
fn a_refused_product_that_cant_be_stopped_is_reported_and_still_counted() {
    let world = World::new("check-clings");
    let c = checked(&world, &[Act::Clings], Some(Err(Refusal::NoLicence)));
    c.lib.play(PRODUCT).unwrap();
    assert_eq!(failed_kind(&c.settle()), ErrorKind::Licence);
    let id = ProductId::parse(PRODUCT).unwrap();
    assert!(c.lib.launcher.running().is_running(&id));
}

#[test]
fn nothing_starts_without_an_account_to_check() {
    let world = World::new("check-signed-out");
    let c = checked_with(&world, &[], None, false, false);
    let error = c.lib.play(PRODUCT).unwrap_err();
    assert_eq!(error.kind, ErrorKind::SignIn);
    assert!(matches!(c.state(), ProductState::Installed { .. }));
    // A build without accounts, the product's folder untouched.
    let mut lib = Arc::into_inner(c.lib).unwrap();
    lib.issuer = None;
    let error = Arc::new(lib).play(PRODUCT).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(c.game.starts.load(Ordering::SeqCst), 0);
}

/// MedSim has the check whatever the configuration says.
#[test]
fn medsim_doesnt_start_without_the_check() {
    let mut world = World::new("check-medsim");
    world.setup.development = vec!["medsim".into()];
    let (lib, _, recorder) = library(&world, MemoryStore::new());
    let error = lib.play("medsim").unwrap_err();
    assert_eq!(error.message, NO_LICENCE_CHECK);
    assert!(recorder.0.lock().unwrap().is_empty());
}
