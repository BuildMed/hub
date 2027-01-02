use std::path::Path;

use super::super::temp::TempDir;
use super::*;
use crate::portal_api::testing::who;
use crate::sign_in::UserLock;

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

fn alone() -> Held {
    Held::without_others()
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
            .hand_over(&alone(), Handover::Arrives(Some(&to)))
            .unwrap();
    }

    /// Nothing can write or remove the answer's file: a folder is in its place.
    fn block_answer(&self) {
        let _ = fs::remove_file(self.file());
        fs::create_dir_all(self.file().join("x")).unwrap();
    }

    /// Nothing can remove the ticket until this is dropped.
    fn pin_ticket(&self) -> Pin {
        Pin::new(&self.folder().join("ticket.json"))
    }
}

#[cfg(unix)]
struct Pin(PathBuf);
#[cfg(windows)]
struct Pin(#[allow(dead_code)] fs::File);

impl Pin {
    /// Nothing can write or remove this file until this is dropped.
    fn new(file: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = file.parent().unwrap().to_owned();
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
            Pin(folder)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Others may read it and nothing else.
            let share_read = 1;
            let mut options = fs::File::options();
            let file = options.read(true).share_mode(share_read).open(file);
            Pin(file.unwrap())
        }
    }
}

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
    assert_eq!(world.reports.tidy(&alone(), Some(&ana())).unwrap(), None);
    world.arrives("ana");
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
    assert!(!world.folder().exists());
}

#[test]
fn a_yes_gives_a_ticket_and_a_no_takes_it_back() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let first = world.given().unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(true));
    assert_eq!(world.reports.ticket(&ana()).unwrap(), Some(first.clone()));

    // Saying yes again changes nothing, and neither does a restart.
    world.write_report();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let again = open(world.temp.path());
    assert_eq!(
        again.tidy(&alone(), Some(&ana())).unwrap(),
        Some(first.clone())
    );
    assert_eq!(world.given(), Some(first.clone()));
    assert!(world.has_report());

    // Here in one of two open hubs, and it holds for the other.
    again.say(&alone(), &ana(), false).unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));
    assert_eq!(world.reports.ticket(&ana()).unwrap(), None);
    assert_eq!(world.given(), None);
    assert!(!world.has_report());

    // A game that still ran writes one more. A later yes doesn't send it.
    world.write_report();
    world.reports.say(&alone(), &ana(), true).unwrap();
    assert!(!world.has_report());
    assert_ne!(world.given().unwrap(), first);
}

#[test]
fn without_a_yes_the_folder_is_emptied() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    world.reports.say(&alone(), &ana(), false).unwrap();
    world.write_report();
    assert_eq!(world.reports.tidy(&alone(), Some(&ana())).unwrap(), None);
    assert!(!world.has_report());
}

/// Whoever took the ticket away said no with it.
#[test]
fn a_ticket_that_is_gone_or_another_is_never_put_back() {
    for other in [None, Some("{}"), Some("same and more")] {
        let world = world();
        world.reports.say(&alone(), &ana(), true).unwrap();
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
        assert_eq!(world.reports.tidy(&alone(), Some(&ana())).unwrap(), None);
        assert!(!ticket.exists() && !world.has_report());
    }
}

#[test]
fn only_the_same_account_finds_its_answer_again() {
    let world = world();
    world.arrives("ana");
    world.reports.say(&alone(), &ana(), true).unwrap();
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
    world.reports.say(&alone(), &who("ben"), true).unwrap();
    world
        .reports
        .hand_over(&alone(), Handover::Arrives(None))
        .unwrap();
    assert_eq!(world.reports.answer(&who("ben")).unwrap(), None);
    assert_eq!(world.given(), None);
}

/// Two hubs that sign in at once can skip a handover.
#[test]
fn an_answer_counts_for_its_own_account_only() {
    for answer in [true, false] {
        let world = world();
        world.reports.say(&alone(), &ana(), answer).unwrap();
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
        world.reports.say(&alone(), &ana(), answer).unwrap();
        world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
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
        world.reports.say(&alone(), &ana(), true).unwrap();
        let kept = fs::read_to_string(world.file()).unwrap();
        let strange = strange(&kept);
        assert_ne!(strange, kept);
        fs::write(world.file(), &strange).unwrap();
        world.write_report();
        assert_eq!(world.reports.answer(&ana()).unwrap(), None, "{strange}");
        assert_eq!(world.reports.tidy(&alone(), Some(&ana())).unwrap(), None);
        assert!(!world.has_report());
        assert_eq!(world.given(), None);
    }
}

#[test]
fn an_answer_that_cant_be_read_changes_nothing() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    world.write_report();
    let ticket = world.given();
    world.block_answer();
    assert!(world.reports.tidy(&alone(), Some(&ana())).is_err());
    assert_eq!(world.given(), ticket);
    assert!(world.has_report());
}

/// Each half that can be taken away is enough, also for a second hub and
/// after a restart.
#[test]
fn a_no_lasts_if_either_half_goes() {
    // The answer can't be written, and the yes of before comes back.
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let yes = fs::read(world.file()).unwrap();
    world.write_report();
    world.block_answer();
    assert!(world.reports.say(&alone(), &ana(), false).is_err());
    assert!(!world.has_report());
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.file(), yes).unwrap();
    for hub in [&world.reports, &open(world.temp.path())] {
        assert_eq!(hub.tidy(&alone(), Some(&ana())).unwrap(), None);
        assert_eq!(hub.answer(&ana()).unwrap(), None);
    }
    assert_eq!(world.given(), None);

    // The ticket can't be removed.
    world.reports.say(&alone(), &ana(), true).unwrap();
    let pin = world.pin_ticket();
    world.reports.say(&alone(), &ana(), false).unwrap();
    assert!(world.given().is_some());
    for hub in [&world.reports, &open(world.temp.path())] {
        assert_eq!(hub.tidy(&alone(), Some(&ana())).unwrap(), None);
        assert_eq!(hub.answer(&ana()).unwrap(), Some(false));
    }
    drop(pin);
    world.reports.tidy(&alone(), Some(&ana())).unwrap();
    assert_eq!(world.given(), None);
}

#[test]
fn a_no_that_changes_nothing_holds_while_the_hub_is_open() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let yes = fs::read(world.file()).unwrap();
    let pin = world.pin_ticket();
    world.block_answer();
    assert!(world.reports.say(&alone(), &ana(), false).is_err());
    drop(pin);
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.file(), yes).unwrap();
    assert_eq!(world.reports.ticket(&ana()).unwrap(), None);
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));
    world.reports.say(&alone(), &ana(), true).unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(true));
}

#[test]
fn a_yes_that_cant_be_kept_isnt_one() {
    let world = world();
    world.block_answer();
    assert!(world.reports.say(&alone(), &ana(), true).is_err());
    assert_eq!(world.given(), None);

    // Or can't be given to MedSim.
    fs::remove_dir_all(world.file()).unwrap();
    fs::write(world.temp.path().join("BuildMed"), "").unwrap();
    assert!(world.reports.say(&alone(), &ana(), true).is_err());
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
}

/// The sign-in or sign-out fails then.
#[test]
fn nobody_takes_over_while_the_ticket_stays() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let pin = world.pin_ticket();
    let ben = who("ben");
    let arrives = || {
        world
            .reports
            .hand_over(&alone(), Handover::Arrives(Some(&ben)))
    };
    assert!(arrives().is_err());
    assert!(world.reports.hand_over(&alone(), Handover::Leaves).is_err());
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
    world.reports.say(&alone(), &ana(), true).unwrap();
    fs::create_dir_all(world.folder().join("ticket.part/x")).unwrap();
    world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
    assert_eq!(world.given(), None);
}

/// What was ended is that yes, and no later one of another hub's.
#[test]
fn a_no_that_changed_nothing_ends_no_later_yes() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let pins = [world.pin_ticket(), Pin::new(&world.file())];
    assert!(world.reports.say(&alone(), &ana(), false).is_err());
    drop(pins);
    assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));
    let other = open(world.temp.path());
    other.say(&alone(), &ana(), false).unwrap();
    other.say(&alone(), &ana(), true).unwrap();
    assert_eq!(world.reports.ticket(&ana()).unwrap(), world.given());
    assert!(world.given().is_some());
}

/// Not even the old ticket could be read. So what is there later may be a new
/// yes, and this hub neither goes by it nor deletes it.
#[cfg(unix)]
#[test]
fn a_no_that_read_nothing_deletes_no_later_yes() {
    use std::os::unix::fs::PermissionsExt;
    for answer_is_readable in [true, false] {
        let world = world();
        world.reports.say(&alone(), &ana(), true).unwrap();
        let ticket = world.folder().join("ticket.json");
        let pins = [world.pin_ticket(), Pin::new(&world.file())];
        let lock_away = |file: &Path, mode| {
            fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
        };
        lock_away(&ticket, 0o000);
        if !answer_is_readable {
            lock_away(&world.file(), 0o000);
        }
        assert!(world.reports.say(&alone(), &ana(), false).is_err());
        lock_away(&ticket, 0o600);
        lock_away(&world.file(), 0o600);
        drop(pins);
        assert_eq!(world.reports.answer(&ana()).unwrap(), Some(false));

        let (ben, other) = (who("ben"), open(world.temp.path()));
        let arrives = Handover::Arrives(Some(&ben));
        other.hand_over(&alone(), arrives).unwrap();
        other.say(&alone(), &ben, true).unwrap();
        world.write_report();
        let counts = world.reports.tidy(&alone(), Some(&ben)).unwrap();
        assert_eq!(counts.is_some(), answer_is_readable);
        assert!(world.has_report());
        assert_eq!(other.ticket(&ben).unwrap(), world.given());
    }
}

/// MedSim finds no ticket there either.
#[test]
fn a_folder_in_the_tickets_place_holds_nobody_up() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    let ticket = world.folder().join("ticket.json");
    fs::remove_file(&ticket).unwrap();
    fs::create_dir_all(ticket.join("x")).unwrap();
    world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
    assert_eq!(world.reports.answer(&ana()).unwrap(), None);
}

/// A session that ended by itself leaves its yes, and a sign-out doesn't.
#[test]
fn while_nobody_is_signed_in_only_a_yes_keeps_what_waits() {
    let world = world();
    world.reports.say(&alone(), &ana(), true).unwrap();
    world.write_report();
    let ticket = world.given();
    assert_eq!(world.reports.tidy(&alone(), None).unwrap(), ticket);
    assert!(world.has_report() && ticket.is_some());

    world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
    // A game that was still open.
    world.write_report();
    assert_eq!(world.reports.tidy(&alone(), None).unwrap(), None);
    assert!(!world.has_report());
}

/// Without the lock, another hub may be changing the same.
#[test]
fn without_the_lock_an_answer_only_ends() {
    let world = world();
    fs::write(world.temp.path().join("file"), "").unwrap();
    let held = UserLock::new(world.temp.path().join("file").join("lock")).hold();
    assert!(!held.is_alone());
    assert!(world.reports.say(&held, &ana(), true).is_err());
    assert_eq!(world.given(), None);

    world.reports.say(&alone(), &ana(), true).unwrap();
    world.write_report();
    assert_eq!(world.reports.tidy(&held, Some(&who("ben"))).unwrap(), None);
    assert!(world.has_report() && world.given().is_some());
    world.reports.say(&held, &ana(), false).unwrap();
    assert!(!world.has_report());
    assert_eq!(world.given(), None);

    world.reports.say(&alone(), &ana(), true).unwrap();
    world.reports.hand_over(&held, Handover::Leaves).unwrap();
    assert_eq!(world.given(), None);
}

/// It holds the account and the ticket.
#[test]
fn an_answer_left_half_written_goes_with_the_next_change() {
    for signs_out in [true, false] {
        let world = world();
        world.reports.say(&alone(), &ana(), true).unwrap();
        let left = world.file().with_extension("json.new");
        fs::write(&left, "{").unwrap();
        if signs_out {
            world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
        } else {
            world.reports.say(&alone(), &ana(), false).unwrap();
        }
        let answer = world.reports.answer(&ana()).unwrap();
        assert_eq!(answer, (!signs_out).then_some(false));
        assert!(!left.exists());
    }
}
