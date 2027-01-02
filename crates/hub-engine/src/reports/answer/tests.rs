use std::path::Path;

use super::super::temp::TempDir;
use super::*;
use crate::portal_api::testing::who;

const REPORT: &str = "0f8fad5b-d9cb-469f-a165-70867728950e.json";

struct World {
    temp: TempDir,
    reports: Reports,
}

fn world() -> World {
    let temp = TempDir::new("answer");
    let reports = open(temp.path());
    World { temp, reports }
}

/// As a hub that has just started, or a second one.
fn open(root: &Path) -> Reports {
    let root = fs::canonicalize(root).unwrap();
    Reports::new(Outbox::new(&root), root.join("hub").join("reports.json"))
}

fn ana() -> AccountId {
    who("ana")
}

impl World {
    fn folder(&self) -> PathBuf {
        self.temp.path().join("BuildMed/MedSim/development/reports")
    }

    fn file(&self) -> PathBuf {
        self.temp.path().join("hub").join("reports.json")
    }

    /// What MedSim reads at its start.
    fn given(&self) -> Option<Uuid> {
        let text = fs::read_to_string(self.folder().join("ticket.json")).ok()?;
        let ticket: serde_json::Value = serde_json::from_str(&text).unwrap();
        Uuid::parse(ticket["ticket"].as_str().unwrap())
    }

    /// Has MedSim leave a report.
    fn write_report(&self) {
        fs::write(self.folder().join(REPORT), "{}").unwrap();
    }

    fn has_report(&self) -> bool {
        self.folder().join(REPORT).exists()
    }

    fn arrives(&self, name: &str) {
        let to = who(name);
        self.reports
            .hand_over(Handover::Arrives(Some(&to)))
            .unwrap();
    }

    /// Nothing can write or remove the answer's file: a folder is in its place.
    fn block_answer(&self) {
        let _ = fs::remove_file(self.file());
        fs::create_dir_all(self.file().join("x")).unwrap();
    }

    /// Nothing can remove the ticket until this is dropped.
    fn pin_ticket(&self) -> Pin {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = self.folder();
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
            Pin(folder)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Others may read it and nothing else.
            let ticket = self.folder().join("ticket.json");
            let share_read = 1;
            let mut options = fs::File::options();
            let file = options.read(true).share_mode(share_read).open(ticket);
            Pin(file.unwrap())
        }
    }
}

#[cfg(unix)]
struct Pin(PathBuf);
#[cfg(windows)]
struct Pin(#[allow(dead_code)] fs::File);

#[cfg(unix)]
impl Drop for Pin {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn nothing_is_made_or_allowed_before_the_answer() {
    let world = world();
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
    assert_eq!(world.reports.tidy(&ana()).unwrap(), None);
    world.arrives("ana");
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
    assert!(!world.folder().exists());
}

#[test]
fn a_yes_gives_a_ticket_and_a_no_takes_it_back() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    let first = world.given().unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(true));
    assert_eq!(world.reports.ticket(&ana()).unwrap(), Some(first.clone()));

    // Saying yes again changes nothing, and neither does a restart.
    world.write_report();
    world.reports.say(&ana(), true).unwrap();
    let again = open(world.temp.path());
    assert_eq!(again.tidy(&ana()).unwrap(), Some(first.clone()));
    assert_eq!(world.given(), Some(first.clone()));
    assert!(world.has_report());

    // Here in one of two open hubs, and it holds for the other.
    again.say(&ana(), false).unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));
    assert_eq!(world.reports.ticket(&ana()).unwrap(), None);
    assert_eq!(world.given(), None);
    assert!(!world.has_report());

    // A game that still ran writes one more. A later yes doesn't send it.
    world.write_report();
    world.reports.say(&ana(), true).unwrap();
    assert!(!world.has_report());
    assert_ne!(world.given().unwrap(), first);
}

#[test]
fn without_a_yes_the_folder_is_emptied() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    world.reports.say(&ana(), false).unwrap();
    world.write_report();
    assert_eq!(world.reports.tidy(&ana()).unwrap(), None);
    assert!(!world.has_report());
}

/// Whoever took the ticket away said no with it.
#[test]
fn a_ticket_that_is_gone_or_another_is_never_put_back() {
    for other in [None, Some("{}"), Some("same and more")] {
        let world = world();
        world.reports.say(&ana(), true).unwrap();
        let ticket = world.folder().join("ticket.json");
        let same = fs::read_to_string(&ticket).unwrap();
        fs::remove_file(&ticket).unwrap();
        match other {
            Some("same and more") => fs::write(&ticket, same + "x").unwrap(),
            Some(text) => fs::write(&ticket, text).unwrap(),
            None => {}
        }
        world.write_report();
        assert_eq!(world.reports.answer(&ana()).unwrap(), None);
        assert_eq!(world.reports.tidy(&ana()).unwrap(), None);
        assert!(!ticket.exists() && !world.has_report());
    }
}

#[test]
fn only_the_same_account_finds_its_answer_again() {
    let world = world();
    world.arrives("ana");
    world.reports.say(&ana(), true).unwrap();
    let ticket = world.given();
    world.write_report();
    // Ana's session ended by itself: that isn't a handover.
    world.arrives("ana");
    assert_eq!(world.reports.ticket(&ana()).unwrap(), ticket);
    assert!(world.has_report());

    world.arrives("ben");
    for name in ["ana", "ben"] {
        assert_eq!(world.reports.answer(&who(name)).unwrap(), None);
    }
    assert_eq!(world.given(), None);
    assert!(!world.has_report());

    // And one that the service doesn't name is another one.
    world.reports.say(&who("ben"), true).unwrap();
    world.reports.hand_over(Handover::Arrives(None)).unwrap();
    assert_eq!(world.reports.answer(&who("ben")).unwrap(), None);
    assert_eq!(world.given(), None);
}

/// Two hubs that sign in at once can skip a handover.
#[test]
fn an_answer_counts_for_its_own_account_only() {
    for answer in [true, false] {
        let world = world();
        world.reports.say(&ana(), answer).unwrap();
        assert_eq!(world.reports.answer(&who("ben")).unwrap(), None);
        assert_eq!(world.reports.ticket(&who("ben")).unwrap(), None);
        assert_eq!(world.reports.answer(&ana()).unwrap(), Some(answer));
    }
}

#[test]
fn a_sign_out_forgets_the_answer_whichever_it_was() {
    for answer in [true, false] {
        let world = world();
        world.arrives("ana");
        world.reports.say(&ana(), answer).unwrap();
        world.reports.hand_over(Handover::Leaves).unwrap();
        world.arrives("ana");
        assert_eq!(world.reports.answer(&ana()).unwrap(), None);
        assert_eq!(world.given(), None);
    }
}

#[test]
fn an_answer_to_other_words_or_in_a_strange_file_is_none() {
    for strange in [
        |kept: &str| kept.replace("\"wording\":1", "\"wording\":2"),
        |kept: &str| kept.replace("\"schema\":1", "\"schema\":2"),
        |kept: &str| kept.replacen('{', "{\"more\":1,", 1),
        |kept: &str| kept[..kept.len() / 2].to_owned(),
        |_: &str| String::new(),
    ] {
        let world = world();
        world.reports.say(&ana(), true).unwrap();
        let kept = fs::read_to_string(world.file()).unwrap();
        let strange = strange(&kept);
        assert_ne!(strange, kept);
        fs::write(world.file(), &strange).unwrap();
        world.write_report();
        assert_eq!(world.reports.answer(&ana()).unwrap(), None, "{strange}");
        assert_eq!(world.reports.tidy(&ana()).unwrap(), None);
        assert!(!world.has_report());
        assert_eq!(world.given(), None);
    }
}

#[test]
fn an_answer_that_cant_be_read_changes_nothing() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    world.write_report();
    let ticket = world.given();
    world.block_answer();
    assert!(world.reports.tidy(&ana()).is_err());
    assert_eq!(world.given(), ticket);
    assert!(world.has_report());
}

/// Each half that can be taken away is enough, also for a second hub and
/// after a restart.
#[test]
fn a_no_lasts_if_either_half_goes() {
    // The answer can't be written, and the yes of before comes back.
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    let yes = fs::read(world.file()).unwrap();
    world.write_report();
    world.block_answer();
    assert!(world.reports.say(&ana(), false).is_err());
    assert!(!world.has_report());
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.file(), yes).unwrap();
    for hub in [&world.reports, &open(world.temp.path())] {
        assert_eq!(hub.tidy(&ana()).unwrap(), None);
        assert_eq!(hub.answer(&ana()).unwrap(), None);
    }
    assert_eq!(world.given(), None);

    // The ticket can't be removed.
    world.reports.say(&ana(), true).unwrap();
    let pin = world.pin_ticket();
    world.reports.say(&ana(), false).unwrap();
    assert!(world.given().is_some());
    for hub in [&world.reports, &open(world.temp.path())] {
        assert_eq!(hub.tidy(&ana()).unwrap(), None);
        assert_eq!(hub.answer(&ana()).unwrap(), Some(false));
    }
    drop(pin);
    world.reports.tidy(&ana()).unwrap();
    assert_eq!(world.given(), None);
}

#[test]
fn a_no_that_changes_nothing_holds_while_the_hub_is_open() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    let yes = fs::read(world.file()).unwrap();
    let pin = world.pin_ticket();
    world.block_answer();
    assert!(world.reports.say(&ana(), false).is_err());
    drop(pin);
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.file(), yes).unwrap();
    assert_eq!(world.reports.ticket(&ana()).unwrap(), None);
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));
    world.reports.say(&ana(), true).unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(true));
}

#[test]
fn a_yes_that_cant_be_kept_isnt_one() {
    let world = world();
    world.block_answer();
    assert!(world.reports.say(&ana(), true).is_err());
    assert_eq!(world.given(), None);

    // Or can't be given to MedSim.
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.temp.path().join("BuildMed"), "").unwrap();
    assert!(world.reports.say(&ana(), true).is_err());
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
}

/// The sign-in or sign-out fails then.
#[test]
fn nobody_takes_over_while_the_ticket_stays() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    let pin = world.pin_ticket();
    let ben = who("ben");
    let arrives = || world.reports.hand_over(Handover::Arrives(Some(&ben)));
    assert!(arrives().is_err());
    assert!(world.reports.hand_over(Handover::Leaves).is_err());
    drop(pin);
    // The answer's file alone holds nobody up.
    world.block_answer();
    arrives().unwrap();
    assert_eq!(world.given(), None);
}

/// A folder in the unfinished ticket's place can't be removed like a file.
#[test]
fn an_unfinished_ticket_keeps_no_finished_one() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    fs::create_dir_all(world.folder().join("ticket.part/x")).unwrap();
    world.reports.hand_over(Handover::Leaves).unwrap();
    assert_eq!(world.given(), None);
}

/// Otherwise one could put back, or empty, what the other has just changed.
#[test]
fn changes_wait_for_each_other_also_between_two_hubs() {
    let world = world();
    world.reports.say(&ana(), true).unwrap();
    let other = open(world.temp.path());
    let change = world.reports.change().unwrap();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            other.say(&ana(), false).unwrap();
            done.send(()).unwrap();
        });
        let moment = std::time::Duration::from_millis(200);
        assert!(wait.recv_timeout(moment).is_err());
        assert!(world.given().is_some());
        drop(change);
        wait.recv().unwrap();
    });
    assert_eq!(world.given(), None);
}
