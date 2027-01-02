//! The reports folder on a real disk (`hub_engine::reports`).

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use common::temp::TempDir;
use hub_engine::reports::{MAX_REPORT, Outbox, Uuid};

const A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const B: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

struct World {
    _temp: TempDir,
    outbox: Outbox,
    /// Where the reports go, whether it exists or not.
    folder: PathBuf,
}

fn world() -> World {
    let temp = TempDir::new("reports");
    let base = fs::canonicalize(temp.path()).unwrap();
    World {
        outbox: Outbox::new(&base),
        folder: base.join("BuildMed/MedSim/development/reports"),
        _temp: temp,
    }
}

fn id(text: &str) -> Uuid {
    Uuid::parse(text).unwrap()
}

impl World {
    fn write(&self, name: &str, text: &str) {
        fs::write(self.folder.join(name), text).unwrap();
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Less than nothing is in the future.
    fn age(&self, name: &str, days: i64) {
        let span = Duration::from_secs(days.unsigned_abs() * 24 * 60 * 60);
        let at = match days {
            0.. => SystemTime::now() - span,
            _ => SystemTime::now() + span,
        };
        let file = fs::File::options()
            .write(true)
            .open(self.folder.join(name))
            .unwrap();
        file.set_modified(at).unwrap();
    }
}

#[test]
fn the_folder_comes_with_the_ticket_and_holds_nothing_else() {
    let world = world();
    // Nothing is made by looking or by clearing up.
    assert!(world.outbox.waiting().unwrap().is_empty());
    assert!(world.outbox.read(&id(A)).unwrap().is_none());
    world.outbox.delete(&id(A)).unwrap();
    world.outbox.clear().unwrap();
    assert!(!world.folder.exists());

    world.outbox.give(&id(A)).unwrap();
    assert_eq!(world.names(), ["ticket.json"]);
    let ticket = world.folder.join("ticket.json");
    assert_eq!(
        fs::read_to_string(&ticket).unwrap(),
        format!("{{\"schema\": 1, \"ticket\": \"{A}\"}}")
    );
}

#[test]
fn a_ticket_is_written_only_when_it_changes() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    world.age("ticket.json", 3);
    let written = || {
        let ticket = fs::metadata(world.folder.join("ticket.json")).unwrap();
        ticket.modified().unwrap()
    };
    let before = written();
    world.outbox.give(&id(A)).unwrap();
    assert_eq!(written(), before);

    // Another one, a damaged one, one with more behind it, and what a hub
    // left that was ended while it wrote.
    for held in [
        format!("{{\"schema\": 1, \"ticket\": \"{B}\"}}"),
        String::new(),
        format!("{{\"schema\": 1, \"ticket\": \"{A}\"}} "),
    ] {
        world.write("ticket.json", &held);
        world.write("ticket.part", "half");
        world.outbox.give(&id(A)).unwrap();
        assert_eq!(world.names(), ["ticket.json"]);
        let now = fs::read_to_string(world.folder.join("ticket.json")).unwrap();
        assert_eq!(now, format!("{{\"schema\": 1, \"ticket\": \"{A}\"}}"));
    }
}

#[test]
fn only_finished_reports_are_waiting() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    for name in [
        format!("{A}.json"),
        format!("{B}.part"),
        format!("{B}.checkpoint"),
        format!("{}.json", B.to_uppercase()),
        format!("{B}.json.txt"),
        "notes.json".into(),
    ] {
        world.write(&name, "{}");
    }
    fs::create_dir(
        world
            .folder
            .join("11111111-7425-40de-944b-e07fc1f90ae7.json"),
    )
    .unwrap();
    assert_eq!(world.outbox.waiting().unwrap(), [id(A)]);
}

#[test]
fn a_report_is_read_up_to_its_limit_and_then_deleted() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    let full = "x".repeat(MAX_REPORT);
    world.write(&format!("{A}.json"), &full);
    assert_eq!(
        world.outbox.read(&id(A)).unwrap(),
        Some(full.clone().into_bytes())
    );
    world.write(&format!("{A}.json"), &(full + "x"));
    let read = world.outbox.read(&id(A)).unwrap().unwrap();
    assert_eq!(read.len(), MAX_REPORT + 1);
    world.outbox.delete(&id(A)).unwrap();
    // MedSim may have been first.
    world.outbox.delete(&id(A)).unwrap();
    assert_eq!(world.outbox.read(&id(A)).unwrap(), None);
    assert_eq!(world.names(), ["ticket.json"]);
}

#[test]
fn what_waited_for_over_30_days_is_too_old() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    let (report, part) = (format!("{A}.json"), format!("{B}.part"));
    for name in [&report, &part] {
        world.write(name, "{}");
        world.age(name, 29);
    }
    assert_eq!(world.outbox.waiting().unwrap(), [id(A)]);
    assert!(world.folder.join(&part).exists());

    // The clock may be set back a little. Far ahead, a file would stay for ever.
    for (days, stays) in [(0, true), (-2, false), (31, false)] {
        for name in [&report, &part] {
            world.write(name, "{}");
            world.age(name, days);
        }
        // It may become too old between the two.
        assert_eq!(world.outbox.read(&id(A)).unwrap().is_some(), stays);
        assert_eq!(world.outbox.waiting().unwrap().len(), usize::from(stays));
        for name in [&report, &part] {
            assert_eq!(world.folder.join(name).exists(), stays, "{name}: {days}");
        }
    }
}

#[test]
fn clearing_takes_the_ticket_and_all_that_waits_but_no_strange_file() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    for name in [
        format!("{A}.json"),
        format!("{A}.part"),
        format!("{A}.checkpoint"),
        format!("{B}.checkpoint"),
        "ticket.part".into(),
        "notes.txt".into(),
    ] {
        world.write(&name, "{}");
    }
    // B's run still goes on.
    let running = world.folder.join(format!("{B}.checkpoint"));
    // Opened for reading alone, only the lock tells.
    for write in [true, false] {
        let held = fs::File::options()
            .read(true)
            .write(write)
            .open(&running)
            .unwrap();
        held.try_lock().unwrap();
        world.outbox.clear().unwrap();
        assert_eq!(
            world.names(),
            [format!("{B}.checkpoint"), "notes.txt".into()]
        );
    }

    world.outbox.clear().unwrap();
    assert_eq!(world.names(), ["notes.txt"]);
}

/// A file that has another name elsewhere isn't read, and losing the name here
/// leaves it there.
#[test]
fn a_file_with_a_second_name_is_refused() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    let outside = world.folder.join("../secret.json");
    fs::write(&outside, "{}").unwrap();
    fs::hard_link(&outside, world.folder.join(format!("{A}.json"))).unwrap();
    assert!(world.outbox.read(&id(A)).is_err());
    assert!(world.outbox.waiting().unwrap().is_empty());

    // The ticket itself: replaced, even if it says the same.
    let ticket = world.folder.join("ticket.json");
    let same = world.folder.join("../ticket.json");
    fs::rename(&ticket, &same).unwrap();
    fs::hard_link(&same, &ticket).unwrap();
    world.outbox.give(&id(A)).unwrap();
    fs::write(&same, "other").unwrap();
    assert!(fs::read_to_string(&ticket).unwrap().contains(A));

    world.outbox.clear().unwrap();
    assert!(world.names().is_empty());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "{}");
}

/// A link could have the hub read or delete something else.
#[cfg(unix)]
#[test]
fn links_are_never_followed() {
    use std::os::unix::fs::symlink;

    let world = world();
    world.outbox.give(&id(A)).unwrap();
    let outside = world.folder.join("../secret.json");
    fs::write(&outside, "secret").unwrap();
    symlink(&outside, world.folder.join(format!("{A}.json"))).unwrap();
    assert!(world.outbox.waiting().unwrap().is_empty());
    assert!(world.outbox.read(&id(A)).is_err());
    assert!(world.outbox.delete(&id(A)).is_err());

    // The ticket itself: replaced, and its target left alone.
    fs::remove_file(world.folder.join("ticket.json")).unwrap();
    symlink(&outside, world.folder.join("ticket.json")).unwrap();
    world.outbox.give(&id(B)).unwrap();
    assert!(!world.folder.join("ticket.json").is_symlink());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");

    // And the folder.
    let real = world.folder.with_file_name("elsewhere");
    fs::rename(&world.folder, &real).unwrap();
    symlink(&real, &world.folder).unwrap();
    assert!(world.outbox.waiting().is_err());
    assert!(world.outbox.give(&id(A)).is_err());
    assert!(world.outbox.clear().is_err());
    assert!(real.join("ticket.json").exists());
}

#[cfg(windows)]
#[test]
fn a_folder_behind_a_junction_is_refused() {
    let world = world();
    world.outbox.give(&id(A)).unwrap();
    let real = world.folder.with_file_name("elsewhere");
    fs::rename(&world.folder, &real).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(
            world
                .folder
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\")
                .replace('/', r"\"),
        )
        .arg(
            real.to_str()
                .unwrap()
                .trim_start_matches(r"\\?\")
                .replace('/', r"\"),
        )
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert!(world.outbox.waiting().is_err());
    assert!(world.outbox.give(&id(B)).is_err());
    assert!(world.outbox.clear().is_err());
    let kept = fs::read_to_string(real.join("ticket.json")).unwrap();
    assert!(kept.contains(A));
    fs::remove_dir(&world.folder).unwrap();
}

#[cfg(windows)]
#[test]
fn this_users_folder_is_asked_of_windows() {
    assert!(Outbox::of_this_user().is_some());
}
