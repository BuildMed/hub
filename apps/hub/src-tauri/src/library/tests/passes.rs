//! Downloads with the account's licence instead of a tester key.

use hub_engine::download::{DownloadPass, NoPass, PassError, PassSource, Passes};
use hub_engine::licences::Asked;

use super::*;

/// The portal: a pass, or why not.
#[derive(Clone, Default)]
struct Portal {
    refuses: Arc<Mutex<Option<NoPass>>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Holds the next answer back until it is told to give it.
    gate: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

impl PassSource for Portal {
    fn issue<'a>(&'a self, track: &'a Track) -> Asked<'a, DownloadPass, PassError> {
        self.asked.lock().unwrap().push(track.name());
        let refuses = *self.refuses.lock().unwrap();
        let gate = self.gate.lock().unwrap().take();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            match refuses {
                Some(why) => Err(why.into()),
                None => Ok(DownloadPass::parse("down.load.pass").unwrap()),
            }
        })
    }
}

fn licence() -> Vec<Licence> {
    vec![Licence {
        product: PRODUCT.into(),
        development: false,
        ends_at: None,
        revoked: false,
    }]
}

/// The test app needing a licence, which this account has, from a Worker.
fn licensed(world: &World, keys: MemoryStore) -> (Arc<Library<Recorder>>, Portal) {
    let (lib, portal, _) = licensed_by(world, keys);
    (lib, portal)
}

fn licensed_by(world: &World, keys: MemoryStore) -> (Arc<Library<Recorder>>, Portal, Arc<Issuer>) {
    let issuer = Arc::new(Issuer {
        signed_in: AtomicBool::new(true),
        gate: Mutex::default(),
        answer: None,
        once: false,
        asked: Mutex::default(),
    });

    let portal = Portal::default();
    let (lib, _, _) = library(world, keys);
    let mut lib = Arc::into_inner(lib).unwrap();
    lib.launcher = Launcher::with_spawner(Recorder::default())
        .with_elevation(|| Ok(Elevation::Standard))
        .with_checked(vec![ProductId::parse(PRODUCT).unwrap()]);
    let lib = lib
        .with_issuer(Some(issuer.clone()))
        .with_passes(Some(Arc::new(Passes::new(portal.clone()))));
    lib.set_licences(Some(licence()));
    (Arc::new(lib), portal, issuer)
}

fn served(label: &str) -> (World, Stub) {
    let world = World::new(label);
    let server = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(server.origin.clone()));
    (world, server)
}

#[test]
fn a_licence_is_enough_to_install() {
    let (world, server) = served("pass-install");
    let (lib, portal) = licensed(&world, MemoryStore::new());
    install(&lib, Version::Release);
    let seen = server.keys_seen.lock().unwrap().clone();
    assert!(seen.len() > 3);
    assert!(
        seen.iter().all(|k| k.contains("down.load.pass")),
        "{seen:?}"
    );
    // One pass did for all of it, until the account signs out.
    let platform = track().name();
    assert_eq!(
        *portal.asked.lock().unwrap(),
        std::slice::from_ref(&platform)
    );
    lib.signed_out();
    rt().block_on(lib.offer(PRODUCT, None, None)).unwrap();
    assert_eq!(*portal.asked.lock().unwrap(), [platform.clone(), platform]);
}

/// It ends with the account it was for, and the next one isn't told that its
/// sign-in has ended.
#[test]
fn a_download_that_ends_late_says_nothing_to_the_next_account() {
    let (world, _server) = served("pass-late");
    let (lib, portal) = licensed(&world, MemoryStore::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    *portal.gate.lock().unwrap() = Some(gate.clone());
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(async {
        let install = lib.clone().run_install(PRODUCT.into(), target, run);
        tokio::join!(install, async {
            while portal.asked.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            lib.signed_out();
            lib.set_licences(None);
            lib.set_licences(Some(licence()));
            gate.notify_one();
        });
    });
    assert_eq!(state(&lib), ProductState::NotInstalled);
    install(&lib, Version::Release);
}

/// It ends before anybody else signs in, and then somebody does, without a
/// connection to read their licences.
#[test]
fn a_sign_in_ends_what_a_download_asked_for() {
    let (world, _server) = served("pass-signs-in");
    let (lib, portal, issuer) = licensed_by(&world, MemoryStore::new());
    *portal.refuses.lock().unwrap() = Some(NoPass::SignInRequired);
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    issuer.signed_in.store(false, Ordering::SeqCst);
    lib.signed_out();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    let ProductState::Failed { error, .. } = state(&lib) else {
        panic!("{:?}", state(&lib));
    };
    assert_eq!(error.kind, ErrorKind::SignIn);
    issuer.signed_in.store(true, Ordering::SeqCst);
    lib.signed_in();
    assert_eq!(state(&lib), ProductState::NotInstalled);
}

#[test]
fn a_saved_tester_key_still_goes_first() {
    let (world, server) = served("pass-key");
    let (lib, portal) = licensed(&world, keyed());
    install(&lib, Version::Release);
    assert!(portal.asked.lock().unwrap().is_empty());
    let seen = server.keys_seen.lock().unwrap().clone();
    let key = fake_key().to_ascii_lowercase();
    assert!(seen.iter().all(|k| k.contains(&key)), "{seen:?}");
}

#[test]
fn an_account_without_a_pass_is_told_why() {
    let (world, server) = served("pass-refused");
    let (lib, portal) = licensed(&world, MemoryStore::new());
    for (why, kind) in [
        (NoPass::NoLicence, ErrorKind::Licence),
        (NoPass::DevelopmentNotIncluded, ErrorKind::NotIncluded),
        (NoPass::SignInRequired, ErrorKind::SignIn),
        (NoPass::ClockWrong, ErrorKind::LicenceCheck),
        (NoPass::NotAccepted, ErrorKind::LicenceCheck),
    ] {
        *portal.refuses.lock().unwrap() = Some(why);
        let error = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
        assert_eq!(error.kind, kind, "{why:?}");
        assert!(!error.message.contains("key"), "{}", error.message);
    }
    assert!(server.keys_seen.lock().unwrap().is_empty());
}

/// This account has no tester key, so nothing may speak of one.
#[test]
fn a_pass_the_service_refuses_is_about_the_licence() {
    let (world, server) = served("pass-not-taken");
    let (lib, _) = licensed(&world, MemoryStore::new());
    for (status, code) in [(401, "pass_invalid"), (403, "pass_scope")] {
        *server.mode.lock().unwrap() = Mode::Refuse(status, code);
        let error = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::LicenceCheck, "{code}");
        assert!(error.message.contains("licence"), "{}", error.message);
        assert!(!error.message.contains("key"), "{}", error.message);
    }
}

#[test]
fn repair_installs_the_current_release_once_the_old_one_is_deleted() {
    repair_after_withdrawal("pass-repair-deleted", Mode::Serve);
}

#[test]
fn repair_installs_the_current_release_once_the_old_one_is_outside_the_pass() {
    repair_after_withdrawal("pass-repair-scope", Mode::ServeMembers);
}

fn repair_after_withdrawal(label: &str, mode: Mode) {
    let (world, server) = served(label);
    *server.mode.lock().unwrap() = mode;
    let (lib, _) = licensed(&world, MemoryStore::new());
    install(&lib, Version::Release);
    std::fs::remove_dir_all(world.publish.join("chunks")).unwrap();
    let build = world.root.join("build");
    std::fs::write(build.join("hub-test-app.exe"), b"another program").unwrap();
    std::fs::write(build.join("data").join("greeting.txt"), b"new").unwrap();
    let newer = Release {
        sequence: 2,
        ..release(Version::Release, "2027.01.02-0001", "1.1.0")
    };
    publish(
        &build,
        &world.publish,
        &newer,
        &launch(),
        world.keys.release(),
    )
    .unwrap();

    damage(&world);
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert_eq!(installed(&lib), Some((Version::Release, "1.1.0".into())));
    assert_eq!(staged(&world), 0);
}
