//! Updates (#20): found, installed when they may be, and never in the way.

use super::*;

impl World {
    /// Publishes a newer Release, with one small file changed.
    fn publish_update(&self, sequence: u64, label: &str) {
        let build = self.root.join("build");
        std::fs::write(build.join("data").join("greeting.txt"), label).unwrap();
        let release = Release {
            sequence,
            ..release(Version::Release, &format!("build-{label}"), label)
        };
        publish(
            &build,
            &self.publish,
            &release,
            &launch(),
            self.keys.release(),
        )
        .unwrap();
    }

    fn copy_publish(&self, to: &Path) {
        copy(&self.publish, to);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn label(lib: &Library<Recorder>) -> Option<String> {
    installed(lib).map(|(_, label)| label)
}

fn check(lib: &Arc<Library<Recorder>>) -> bool {
    rt().block_on(lib.check_update(PRODUCT))
}

fn wait_for_label(lib: &Library<Recorder>, wanted: &str) {
    wait_for(lib, |s| {
        matches!(s, ProductState::Installed { .. }) && label(lib).as_deref() == Some(wanted)
    });
    assert_eq!(label(lib).as_deref(), Some(wanted), "{:?}", state(lib));
}

/// 1.0.0 installed, and 1.0.1 published since.
fn outdated(world: &World) -> (Arc<Library<Recorder>>, Recorder) {
    let (lib, _, recorder) = library(world, MemoryStore::new());
    install(&lib, Version::Release);
    world.publish_update(2, "1.0.1");
    (lib, recorder)
}

#[test]
fn an_update_installs_by_itself() {
    let world = World::new("update-auto");
    let (lib, _) = outdated(&world);
    assert!(check(&lib));
    wait_for_label(&lib, "1.0.1");
    assert_eq!(view(&lib).update, None);
    assert_eq!(staged(&world), 0);

    // Nothing new: nothing starts.
    assert!(check(&lib));
    assert!(lib.entries()[PRODUCT].job.is_none());
}

#[test]
fn an_update_says_how_little_it_downloads() {
    let world = World::new("update-size");
    let (lib, _, _) = library(&world, MemoryStore::new());
    let first = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap();
    install(&lib, Version::Release);
    world.publish_update(2, "1.0.1");
    let update = rt().block_on(lib.offer(PRODUCT, None, None)).unwrap();
    assert_eq!(update.version, "1.0.1");
    assert!(update.download_bytes < 100, "{}", update.download_bytes);
    assert!(first.download_bytes > update.download_bytes);
}

#[test]
fn an_update_downloads_only_what_changed() {
    let world = World::new("update-reuse");
    let server = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(server.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    install(&lib, Version::Release);
    world.publish_update(2, "1.0.1");
    server.paths.lock().unwrap().clear();
    check(&lib);
    wait_for_label(&lib, "1.0.1");
    let paths = server.paths.lock().unwrap();
    let chunks = paths.iter().filter(|p| p.starts_with("chunks/")).count();
    assert_eq!(chunks, 1, "{paths:?}");
}

#[test]
fn checks_are_an_hour_apart_but_a_failed_one_is_repeated() {
    let at = 1_800_000_000;
    assert!(crate::library::updates::is_due(None, at));
    assert!(!crate::library::updates::is_due(Some(at), at + 3599));
    assert!(crate::library::updates::is_due(Some(at), at + 3600));
    assert!(crate::library::updates::is_due(Some(at), at - 1));
}

#[test]
fn without_automatic_updates_the_player_decides() {
    let world = World::new("update-manual");
    let (lib, _) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    assert!(check(&lib));
    assert!(lib.entries()[PRODUCT].job.is_none());
    assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));
    assert!(!view(&lib).auto_update);

    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
    assert_eq!(label(&lib).as_deref(), Some("1.0.1"));
    assert_eq!(view(&lib).update, None);
}

#[test]
fn turning_automatic_updates_on_installs_the_one_waiting() {
    let world = World::new("update-turned-on");
    let (lib, _) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    check(&lib);
    lib.set_auto_update(PRODUCT, true).unwrap();
    wait_for_label(&lib, "1.0.1");
}

#[test]
fn an_update_waits_until_the_product_is_closed() {
    let world = World::new("update-running");
    let (lib, recorder) = outdated(&world);
    let folder = display(&world.library.join(PRODUCT));
    lib.entries().get_mut(PRODUCT).unwrap().state = Some(ProductState::Running { folder });
    assert!(check(&lib));
    assert!(lib.entries()[PRODUCT].job.is_none());
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));

    lib.entries().get_mut(PRODUCT).unwrap().state = None;
    lib.products();
    // It plays what is installed, and the update goes in once it exits.
    lib.play(PRODUCT).unwrap();
    wait_for_label(&lib, "1.0.1");
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
}

#[test]
fn a_failed_check_or_update_leaves_the_product_playable() {
    let world = World::new("update-offline");
    let server = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(server.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    install(&lib, Version::Release);
    world.publish_update(2, "1.0.1");

    *server.mode.lock().unwrap() = Mode::Refuse(503, "unavailable");
    assert!(!check(&lib), "it asks again soon");
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    assert_eq!(view(&lib).update, None);

    // The evidence arrives, the chunks don't.
    *server.mode.lock().unwrap() = Mode::QuotaOnChunks;
    assert!(check(&lib));
    let after = wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert!(matches!(after, ProductState::Installed { .. }), "{after:?}");
    assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));
    lib.play(PRODUCT).unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));

    *server.mode.lock().unwrap() = Mode::Serve;
    check(&lib);
    wait_for_label(&lib, "1.0.1");
}

#[test]
fn an_older_release_is_never_an_update() {
    let world = World::new("update-rollback");
    let old = world.root.join("old");
    world.copy_publish(&old);
    let (lib, _) = outdated(&world);
    check(&lib);
    wait_for_label(&lib, "1.0.1");

    std::fs::remove_dir_all(&world.publish).unwrap();
    copy(&old, &world.publish);
    check(&lib);
    assert!(lib.entries()[PRODUCT].job.is_none());
    assert_eq!(view(&lib).update, None);
    assert_eq!(label(&lib).as_deref(), Some("1.0.1"));

    // Pulling a bad build back: the earlier one under a higher sequence.
    std::fs::remove_dir_all(&world.publish).unwrap();
    copy(&old, &world.publish);
    world.publish_update(3, "1.0.0");
    check(&lib);
    wait_for_label(&lib, "1.0.0");
}

#[test]
fn a_cancelled_update_waits_for_the_player() {
    let world = World::new("update-cancelled");
    let (lib, _) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    check(&lib);
    lib.save_settings(|s| s.auto_update.clear());
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(lib.cancel(PRODUCT)).unwrap();
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));

    check(&lib);
    assert!(lib.entries()[PRODUCT].job.is_none());
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));
    // The next one is another matter.
    world.publish_update(3, "1.0.2");
    check(&lib);
    wait_for_label(&lib, "1.0.2");
}

/// Notes a download that Play has just stopped, the product running.
fn stopped_by_play(lib: &Arc<Library<Recorder>>, version: Version, quiet: bool) {
    let (target, run) = lib
        .start_install(PRODUCT, Some(version), None, None)
        .unwrap();
    {
        let mut entries = lib.entries();
        let job = entries.get_mut(PRODUCT).unwrap().job.as_mut().unwrap();
        job.quiet = quiet;
        job.request_stop(Stop::Play).unwrap();
    }
    rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
}

/// Presses Play while `version` is being downloaded.
fn play_during_download(lib: &Arc<Library<Recorder>>, version: Version) {
    let (target, run) = lib
        .start_install(PRODUCT, Some(version), None, None)
        .unwrap();
    let download = lib.clone().run_install(PRODUCT.into(), target, run);
    let (played, ()) = rt().block_on(async { tokio::join!(lib.play_now(PRODUCT), download) });
    played.unwrap();
}

#[test]
fn play_works_during_an_update_which_goes_on_afterwards() {
    let world = World::new("update-play");
    let (lib, recorder) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    play_during_download(&lib, Version::Release);
    let program = recorder.0.lock().unwrap()[0].program.clone();
    assert!(display(&program).contains("2026.12.19-0001"), "{program:?}");
    wait_for_label(&lib, "1.0.1");
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
}

#[test]
fn a_switch_goes_on_after_a_play_too() {
    let world = World::new("switch-play").with_development("2026.12.30-dev", "2.0.0-dev");
    let (lib, _, _) = library(&world, MemoryStore::new());
    install(&lib, Version::Release);
    play_during_download(&lib, Version::Development);
    wait_for_label(&lib, "2.0.0-dev");
}

#[test]
fn a_download_the_player_paused_stays_paused() {
    let world = World::new("update-paused");
    let (lib, recorder) = outdated(&world);
    let started = lib.start_install(PRODUCT, None, None, None).unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    check(&lib);
    assert!(matches!(state(&lib), ProductState::Paused { .. }));
    rt().block_on(lib.play_now(PRODUCT)).unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Paused { .. }));
    check(&lib);
    assert!(matches!(state(&lib), ProductState::Paused { .. }));
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
}

#[test]
fn a_restarted_hub_clears_replaced_downloads_and_keeps_the_rest() {
    let world = World::new("update-staging");
    let (lib, _, _) = library(&world, MemoryStore::new());
    // Stopped before anything was installed, then the hub closed.
    let started = lib
        .start_install(PRODUCT, Some(Version::Release), None, None)
        .unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    check(&lib);
    assert_eq!(staged(&world), 1, "it can be resumed");
    drop(lib);

    let (lib, _, _) = library(&world, MemoryStore::new());
    check(&lib);
    assert_eq!(staged(&world), 1, "it is still the current release");
    drop(lib);

    world.publish_update(2, "1.0.1");
    let (lib, _, _) = library(&world, MemoryStore::new());
    check(&lib);
    assert_eq!(staged(&world), 0);
    assert!(matches!(state(&lib), ProductState::NotInstalled));
}

#[test]
fn staging_stays_when_the_current_release_isnt_known() {
    let world = World::new("update-staging-offline");
    let server = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(server.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    let started = lib
        .start_install(PRODUCT, Some(Version::Release), None, None)
        .unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    drop(lib);
    world.publish_update(2, "1.0.1");
    *server.mode.lock().unwrap() = Mode::Refuse(503, "unavailable");
    let (lib, _, _) = library(&world, keyed());
    check(&lib);
    assert_eq!(staged(&world), 1);
}

#[test]
fn updates_need_a_licence_too() {
    let world = World::new("update-licence");
    let c = checked(&world, &[], None);
    world.publish_update(2, "1.0.1");
    let update = || {
        rt().block_on(c.lib.check_update(PRODUCT));
        let views = c.lib.products();
        let view = views.into_iter().find(|v| v.product == PRODUCT).unwrap();
        (view.update, view.installed.map(|i| i.label))
    };
    // Unread, then none.
    assert_eq!(update(), (None, Some("1.0.0".into())));
    c.lib.set_licences(Some(Vec::new()));
    assert_eq!(update(), (None, Some("1.0.0".into())));
    c.lib.set_licences(Some(vec![Licence {
        product: PRODUCT.into(),
        development: false,
        ends_at: None,
        revoked: false,
    }]));
    update();
    let until = Instant::now() + Duration::from_secs(10);
    while update().1.as_deref() != Some("1.0.1") {
        assert!(Instant::now() < until, "{:?}", c.state());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An update check can start a download while Play waits for another.
#[test]
fn play_stops_a_download_that_starts_while_it_waits() {
    let world = World::new("update-play-twice");
    let (lib, recorder) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    let first = lib.start_install(PRODUCT, None, None, None).unwrap();
    rt().block_on(async {
        let play = tokio::spawn({
            let lib = Arc::clone(&lib);
            async move { lib.play_now(PRODUCT).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The first ends and the next begins between two looks.
        let second = {
            let (target, run) = first;
            lib.clone().run_install(PRODUCT.into(), target, run).await;
            lib.start_install(PRODUCT, None, None, None)
        };
        if let Ok((target, run)) = second {
            tokio::time::sleep(Duration::from_millis(50)).await;
            lib.clone().run_install(PRODUCT.into(), target, run).await;
        }
        play.await.unwrap().unwrap();
    });
    let program = recorder.0.lock().unwrap()[0].program.clone();
    assert!(display(&program).contains("2026.12.19-0001"), "{program:?}");
    wait_for_label(&lib, "1.0.1");
}

#[test]
fn a_repair_leaves_the_update_waiting() {
    let world = World::new("update-repair");
    let (lib, _) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    check(&lib);
    damage(&world);
    let (target, run) = lib.start_repair(PRODUCT).unwrap();
    rt().block_on(lib.clone().run_repair(PRODUCT.into(), target, run));
    assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));
}

/// The player asked for it, so it says what became of it.
#[test]
fn a_switch_that_fails_after_a_play_is_still_there() {
    let world = World::new("switch-play-quota").with_development("2026.12.30-dev", "2.0.0-dev");
    let server = stub(&world.publish, Mode::Serve);
    let world = world.with_source(SourceConfig::Worker(server.origin.clone()));
    let (lib, _, _) = library(&world, keyed());
    install(&lib, Version::Release);
    stopped_by_play(&lib, Version::Development, false);
    *server.mode.lock().unwrap() = Mode::QuotaOnChunks;
    lib.after_play(PRODUCT.into());
    let after = wait_for(&lib, |s| {
        matches!(
            s,
            ProductState::Paused {
                resume_at: Some(_),
                ..
            }
        )
    });
    let ProductState::Paused {
        version, resume_at, ..
    } = after
    else {
        panic!("{after:?}");
    };
    assert_eq!(version, Version::Development);
    assert!(resume_at.is_some());
}

/// Pause and Play in either order: the pause is what the player wants.
#[test]
fn a_pause_beside_a_play_stays_a_pause() {
    for order in [[Stop::Pause, Stop::Play], [Stop::Play, Stop::Pause]] {
        let world = World::new("update-pause-play");
        let (lib, _) = outdated(&world);
        let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
        for stop in order {
            let mut entries = lib.entries();
            let job = entries.get_mut(PRODUCT).unwrap().job.as_mut().unwrap();
            job.request_stop(stop).unwrap();
        }
        rt().block_on(lib.clone().run_install(PRODUCT.into(), target, run));
        rt().block_on(lib.play_now(PRODUCT)).unwrap();
        wait_for(&lib, |s| matches!(s, ProductState::Paused { .. }));
        std::thread::sleep(Duration::from_millis(200));
        assert!(matches!(state(&lib), ProductState::Paused { .. }));
        assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    }
}

#[test]
fn automatic_updates_turned_off_while_playing_stay_off() {
    let world = World::new("update-off-playing");
    let (lib, _) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    check(&lib);
    stopped_by_play(&lib, Version::Release, true);
    // As it was before the update started, with Update there to press.
    assert!(matches!(state(&lib), ProductState::Installed { .. }));
    lib.play(PRODUCT).unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));

    // Left on, it goes in after all.
    lib.save_settings(|s| s.auto_update.clear());
    lib.play(PRODUCT).unwrap();
    wait_for_label(&lib, "1.0.1");
}

#[test]
fn an_update_leaves_the_other_versions_download() {
    let world = World::new("update-other").with_development("2026.12.30-dev", "2.0.0-dev");
    let lib = stopped_switch(&world);
    drop(lib);
    world.publish_update(2, "1.0.1");
    // The hub starts again and doesn't know of the stopped switch.
    let (lib, _, _) = library(&world, MemoryStore::new());
    check(&lib);
    wait_for_label(&lib, "1.0.1");
    assert_eq!(staged(&world), 1);
    check(&lib);
    assert_eq!(staged(&world), 1);
}

#[test]
fn a_stopped_download_outlives_its_release() {
    let world = World::new("update-stopped-old");
    let (lib, _) = outdated(&world);
    let started = lib.start_install(PRODUCT, None, None, None).unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    world.publish_update(3, "1.0.2");
    check(&lib);
    assert_eq!(staged(&world), 1);
    assert!(matches!(state(&lib), ProductState::Paused { .. }));
}

/// A service with nothing on it isn't one whose releases were withdrawn.
#[test]
fn staging_stays_when_the_service_is_empty() {
    let world = World::new("update-staging-empty");
    let (lib, _) = outdated(&world);
    let started = lib.start_install(PRODUCT, None, None, None).unwrap();
    stop_after_download(&lib, started, JobKind::Install);
    drop(lib);
    std::fs::remove_dir_all(&world.publish).unwrap();
    std::fs::create_dir_all(&world.publish).unwrap();
    let (lib, _, _) = library(&world, MemoryStore::new());
    assert!(!check(&lib));
    assert_eq!(staged(&world), 1);
}

/// Holds the product as a check does that is clearing out old downloads, for
/// longer than taking its lock is tried, and lets go.
async fn clear_for_a_while(lib: &Arc<Library<Recorder>>) {
    let setup = lib.setup().unwrap();
    let id = ProductId::parse(PRODUCT).unwrap();
    let lock = lib.machine(setup).lock(&id).unwrap();
    lib.entries().get_mut(PRODUCT).unwrap().clearing = true;
    tokio::time::sleep(Duration::from_millis(800)).await;
    drop(lock);
    lib.entries().get_mut(PRODUCT).unwrap().clearing = false;
}

#[test]
fn a_check_clearing_old_downloads_only_delays_play() {
    let world = World::new("update-clearing");
    let (lib, recorder) = outdated(&world);
    lib.set_auto_update(PRODUCT, false).unwrap();
    let (played, ()) = rt().block_on(async {
        tokio::join!(biased; async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            lib.play_now(PRODUCT).await
        }, clear_for_a_while(&lib))
    });
    played.unwrap();
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert_eq!(recorder.0.lock().unwrap().len(), 1);
    // An install waits for it too.
    let (target, run) = lib.start_install(PRODUCT, None, None, None).unwrap();
    let run = lib.clone().run_install(PRODUCT.into(), target, run);
    rt().block_on(async { tokio::join!(biased; clear_for_a_while(&lib), run) });
    assert_eq!(label(&lib).as_deref(), Some("1.0.1"));
}

#[test]
fn a_closing_hub_starts_nothing() {
    let world = World::new("update-closing");
    let (lib, recorder) = outdated(&world);
    rt().block_on(lib.shutdown());
    assert_eq!(lib.play(PRODUCT).unwrap_err().kind, ErrorKind::Busy);
    assert!(recorder.0.lock().unwrap().is_empty());
}

/// The product was started before this hub was, so only its open files tell.
#[cfg(windows)]
#[test]
fn an_update_waits_for_a_product_this_hub_didnt_start() {
    let world = World::new("update-open");
    let (lib, _) = outdated(&world);
    let builds = world.library.join(PRODUCT).join("builds");
    let build = std::fs::read_dir(builds).unwrap().next().unwrap().unwrap();
    let open = std::fs::File::open(build.path().join("data").join("greeting.txt")).unwrap();
    check(&lib);
    wait_for(&lib, |s| matches!(s, ProductState::Installed { .. }));
    assert_eq!(label(&lib).as_deref(), Some("1.0.0"));
    assert_eq!(view(&lib).update.as_deref(), Some("1.0.1"));
    drop(open);
    check(&lib);
    wait_for_label(&lib, "1.0.1");
}
