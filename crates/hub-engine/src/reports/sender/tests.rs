use std::fs;
use std::path::PathBuf;

use serde_json::{Value as Json, json};
use tokio::net::TcpListener;

use super::super::Outbox;
use super::super::temp::TempDir;
use super::*;
use crate::portal_api::testing::{self, Memory, Provider, saved, who};
use crate::sign_in::{Handover, Held, Saved, SessionStore, UserLock};

const A: &str = "aaaaaaaa-d9cb-469f-a165-70867728950e";
const B: &str = "bbbbbbbb-d9cb-469f-a165-70867728950e";
const C: &str = "cccccccc-d9cb-469f-a165-70867728950e";

struct World {
    _temp: TempDir,
    folder: PathBuf,
    listener: TcpListener,
    reports: Arc<Reports>,
    account: Arc<Account<Provider>>,
    /// Where its session is kept: any hub of this user's can change it.
    vault: Memory,
    sender: Arc<Sender<Provider>>,
    /// As another hub of this user's has it.
    lock: UserLock,
}

fn alone() -> Held {
    Held::without_others()
}

/// Signed in, and said yes.
async fn world() -> World {
    world_for(Some("refresh-0")).await
}

async fn world_for(session: Option<&str>) -> World {
    let temp = TempDir::new("sender");
    let root = fs::canonicalize(temp.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let reports = Arc::new(Reports::new(Outbox::new(&root), root.join("reports.json")));
    reports.say(&alone(), &who("ana"), true).unwrap();
    let lock = UserLock::new(root.join("account.lock"));
    let (account, vault) = testing::account_in(Provider::default(), session, Some(lock.clone()));
    let sender = Sender::new(&api, "public-key", account.clone(), reports.clone()).unwrap();
    World {
        _temp: temp,
        folder: root.join("BuildMed/MedSim/development/reports"),
        listener,
        sender: Arc::new(sender),
        account,
        vault,
        reports,
        lock,
    }
}

/// Without its ticket.
fn report(id: &str, kind: &str) -> Json {
    let mut report = json!({
        "schema": 1, "id": id, "kind": kind, "product": "medsim", "version": "0.1.0",
        "commit": "0123456789abcdef0123456789abcdef01234567",
        "run": "22222222-2222-4222-8222-222222222222",
        "started_at": "2028-02-29T08:30:05Z", "made_at": "2028-02-29T08:31:00Z",
        "os": "windows", "arch": "x86_64",
    });
    if kind == "crash" {
        report["what"] = json!("unfinished");
        report["uptime_ms"] = json!(5);
        report["last"] = json!([]);
    }
    report
}

impl World {
    /// As MedSim writes it.
    fn write(&self, id: &str, kind: &str) {
        self.write_as("ana", id, kind);
    }

    fn write_as(&self, name: &str, id: &str, kind: &str) {
        let ticket = self.reports.ticket(&who(name)).unwrap().unwrap();
        let mut report = report(id, kind);
        report["ticket"] = json!(ticket);
        self.write_raw(id, &report.to_string());
    }

    fn write_raw(&self, id: &str, text: &str) {
        fs::write(self.folder.join(format!("{id}.json")), text).unwrap();
    }

    fn text(&self, id: &str) -> String {
        fs::read_to_string(self.folder.join(format!("{id}.json"))).unwrap()
    }

    fn age(&self, id: &str, days: u64) {
        let file = self.folder.join(format!("{id}.json"));
        let file = fs::File::options().write(true).open(file).unwrap();
        let age = Duration::from_secs(days * 24 * 60 * 60);
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }

    fn has(&self, id: &str) -> bool {
        self.folder.join(format!("{id}.json")).exists()
    }

    /// One round against a portal that gives `replies`, and what it got.
    async fn round(&self, replies: &[&str]) -> Vec<String> {
        let (seen, ()) = tokio::join!(testing::serve(&self.listener, replies), self.sender.round());
        seen
    }

    /// The hub's own wait after the last round, in seconds.
    fn wait(&self) -> u64 {
        let at = self.sender.pace().not_before;
        let left = at.map_or(Duration::ZERO, |at| at - Instant::now());
        // To the nearest ten: some time has passed since.
        (left.as_secs_f64() / 10.0).ceil() as u64 * 10
    }

    /// As if the last failure's wait were over.
    fn no_wait(&self) {
        self.sender.pace().not_before = Some(Instant::now());
    }
}

fn stored(id: &str) -> String {
    format!("200 OK|{{\"stored\":\"{id}\"}}")
}

fn sent(request: &str) -> Json {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn sent_id(request: &str) -> String {
    sent(request)["report"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_report_goes_out_as_the_signed_in_account_and_is_deleted() {
    let world = world().await;
    world.write(A, "computer");
    let seen = world.round(&[&stored(A)]).await;
    let (head, _) = seen[0].split_once("\r\n\r\n").unwrap();
    let head = head.to_ascii_lowercase();
    assert!(head.starts_with("post /functions/v1/development-report http/1.1\r\n"));
    assert!(head.contains("\r\napikey: public-key"));
    assert!(head.contains("\r\nauthorization: bearer token-1"));
    assert!(head.contains("\r\ncontent-type: application/json"));
    // Exactly this, so the ticket isn't in it.
    let whole = json!({ "wording": 1, "report": report(A, "computer") });
    assert_eq!(sent(&seen[0]), whole);
    assert!(!world.has(A));
    assert_eq!(world.wait(), 0);
    assert!(world.reports.ticket(&who("ana")).unwrap().is_some());
}

#[tokio::test]
async fn crashes_go_first() {
    let world = world().await;
    world.write(A, "computer");
    world.write(B, "crash");
    world.write(C, "crash");
    let replies = [stored(B), stored(C), stored(A)];
    let replies: Vec<&str> = replies.iter().map(String::as_str).collect();
    let seen = world.round(&replies).await;
    let order: Vec<_> = seen.iter().map(|request| sent_id(request)).collect();
    assert_eq!(order, [B, C, A]);
}

/// Everything but the three answers that say so keeps the file.
#[tokio::test]
async fn a_file_is_deleted_on_the_portals_own_word_only() {
    let other = stored(B);
    let extra = format!("200 OK|{{\"stored\":\"{A}\",\"more\":1}}");
    let long = format!("200 OK|{{\"stored\":\"{A}\"{}}}", " ".repeat(MAX_REPLY));
    let mine = stored(A);
    let cases = [
        (mine.as_str(), true, 0),
        ("400 Bad Request|{\"error\":\"malformed\"}", true, 0),
        ("413 Too Large|{\"error\":\"too_large\"}", true, 0),
        (&other, false, 60),
        (&extra, false, 60),
        (&long, false, 60),
        ("200 OK|{}", false, 60),
        ("200 OK|{\"error\":\"malformed\"}", false, 60),
        ("400 Bad Request|{\"error\":\"invalid_request\"}", false, 60),
        ("400 Bad Request|{\"message\":\"malformed\"}", false, 60),
        ("400 Bad Request|<html>}", false, 60),
        ("413 Too Large|{\"message\":\"too large\"}", false, 60),
        ("413 Too Large|{\"error\":\"malformed\"}", false, 60),
        ("403 Forbidden|{\"error\":\"no_licence\"}", false, 60),
        ("404 Not Found|{\"code\":\"NOT_FOUND\"}", false, 60),
        ("409 Conflict|{\"error\":\"unknown_schema\"}", false, 0),
        ("409 Conflict|{\"error\":\"else\"}", false, 60),
        ("307 Temporary Redirect|{}", false, 60),
        ("500 Oh|{}", false, 60),
        ("503 Off|{\"error\":\"switched_off\"}", false, 60),
        ("hang up|{}", false, 60),
        // What it asks for counts instead, and is kept apart. A date isn't read.
        ("429 Slow\r\nRetry-After: 600|{}", false, 0),
        ("503 Off\r\nRetry-After: 5|{}", false, 0),
        ("503 Off\r\nRetry-After: 999999|{}", false, 0),
        (
            "503 Off\r\nRetry-After: Wed, 21 Oct 2037 07:28:00 GMT|{}",
            false,
            60,
        ),
    ];
    // Each waits a moment to see that no other request follows.
    let all = cases.map(|(reply, deleted, wait)| {
        let reply = reply.to_owned();
        tokio::spawn(async move {
            let world = world().await;
            world.write(A, "crash");
            world.round(&[&reply]).await;
            assert_eq!(!world.has(A), deleted, "{reply}");
            assert_eq!(world.wait(), wait, "{reply}");
        })
    });
    for case in all {
        case.await.unwrap();
    }
}

/// The answers that the account service is tested with too.
#[tokio::test]
async fn the_shared_answers_do_to_the_file_what_was_agreed() {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Agreed {
        status: u16,
        body: String,
        hub: String,
    }
    const ID: &str = "00000000-0000-4000-8000-000000000001";
    let answers = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/vectors/development-reports/answers.json"
    ));
    let answers: Vec<Agreed> = serde_json::from_str(answers).unwrap();
    assert_eq!(answers.len(), 29);
    let all = answers.into_iter().map(|agreed| {
        tokio::spawn(async move {
            let world = world().await;
            world.write(ID, "crash");
            let reply = format!("{} Status|{}", agreed.status, agreed.body);
            // A refused token is renewed once.
            let times = if agreed.status == 401 { 2 } else { 1 };
            world.round(&vec![reply.as_str(); times]).await;
            let hub = if world.has(ID) { "keep" } else { "delete" };
            assert_eq!(hub, agreed.hub, "{reply}");
        })
    });
    for case in all.collect::<Vec<_>>() {
        case.await.unwrap();
    }
}

#[tokio::test]
async fn a_refused_token_is_renewed_once() {
    let world = world().await;
    world.write(A, "crash");
    let refused = "401 Unauthorized|{\"error\":\"sign_in_required\"}";
    let seen = world.round(&[refused, refused]).await;
    assert!(seen[0].contains("token-1") && seen[1].contains("token-2"));
    assert!(world.has(A));
    assert_eq!(world.wait(), 60);
}

/// The platform in front of the portal gives 401 too, for reasons of its own.
#[tokio::test]
async fn another_401_renews_nothing() {
    let world = world().await;
    world.write(A, "crash");
    world
        .round(&["401 Unauthorized|{\"message\":\"no\"}"])
        .await;
    assert!(world.has(A));
    assert_eq!(*world.account.provider_for_test().given.lock().unwrap(), 1);
}

#[tokio::test]
async fn each_failure_doubles_the_wait_and_a_success_ends_it() {
    let world = world().await;
    world.write(A, "crash");
    for wait in [60, 120, 240] {
        world.round(&["500 Oh|{}"]).await;
        assert_eq!(world.wait(), wait);
        // Before that, nothing is sent.
        assert!(world.round(&[]).await.is_empty());
        world.no_wait();
    }
    world.round(&[&stored(A)]).await;
    assert_eq!(world.wait(), 0);
    world.write(B, "crash");
    world.round(&["500 Oh|{}"]).await;
    assert_eq!(world.wait(), 60);
    // Another sign-in may be what was missing.
    world.sender.signed_in();
    assert_eq!(world.wait(), 0);

    let mut pace = Pace::default();
    for _ in 0..40 {
        pace.back_off(None);
    }
    assert_eq!(pace.wait, LONGEST_WAIT);
}

/// With nothing to send when a wait ends, it doesn't look again and again.
#[tokio::test(start_paused = true)]
async fn a_wait_that_is_over_isnt_waited_for_again() {
    let world = world().await;
    let who = who("ana");
    for asked in [None, Some((who.clone(), FIRST_WAIT))] {
        world.sender.pace().back_off(asked);
        assert!(!world.sender.pace().may_send(&who));
        let next = world.sender.pace().next();
        tokio::time::advance(next).await;
        assert_eq!(world.sender.pace().next(), EVERY);
        assert!(world.sender.pace().may_send(&who));
        world.sender.pace().go_on();
    }
}

#[tokio::test(start_paused = true)]
async fn what_the_portal_asks_for_binds_that_account_until_then() {
    let world = world().await;
    let (ana, ben) = (who("ana"), who("ben"));
    let day = Duration::from_secs(24 * 60 * 60);
    world.sender.pace().back_off(Some((ana.clone(), day * 9)));
    // A new sign-in ends the hub's own wait, and no other.
    world.sender.signed_in();
    assert!(!world.sender.pace().may_send(&ana));
    assert!(world.sender.pace().may_send(&ben));
    tokio::time::advance(day - FIRST_WAIT).await;
    assert!(!world.sender.pace().may_send(&ana));
    assert_eq!(world.sender.pace().next(), FIRST_WAIT);
    tokio::time::advance(FIRST_WAIT).await;
    assert!(world.sender.pace().may_send(&ana));
}

/// Two testers who take turns on one PC don't end each other's.
#[tokio::test(start_paused = true)]
async fn each_account_has_its_own_wait_from_the_portal() {
    let (ana, ben) = (who("ana"), who("ben"));
    let mut pace = Pace::default();
    for (account, hours) in [(&ana, 3), (&ben, 1), (&ana, 2)] {
        let time = Duration::from_secs(hours * 60 * 60);
        pace.back_off(Some((account.clone(), time)));
    }
    // None of these was a failure without a word about how long.
    assert_eq!((pace.wait, pace.not_before), (Duration::ZERO, None));
    pace.go_on();
    assert!(!pace.may_send(&ana) && !pace.may_send(&ben));
    tokio::time::advance(pace.next()).await;
    assert!(!pace.may_send(&ana) && !pace.may_send(&ben));
    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    assert!(!pace.may_send(&ana) && pace.may_send(&ben));
    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    assert!(pace.may_send(&ana));
}

#[tokio::test]
async fn a_wait_that_the_portal_asks_for_is_read() {
    let world = world().await;
    world.write(A, "crash");
    world.round(&["429 Slow\r\nRetry-After: 600|{}"]).await;
    let until = world.sender.pace().asked[&who("ana")];
    let left = until - Instant::now();
    assert!(left > Duration::from_secs(590) && left <= Duration::from_secs(600));
    world.sender.signed_in();
    assert!(world.round(&[]).await.is_empty());
}

#[tokio::test]
async fn a_crash_goes_first_until_it_has_failed_three_times() {
    let world = world().await;
    world.write(A, "crash");
    world.write(B, "computer");
    for _ in 0..3 {
        let seen = world.round(&["500 Oh|{}"]).await;
        assert_eq!(sent_id(&seen[0]), A);
        world.no_wait();
    }
    let seen = world.round(&[&stored(B), "500 Oh|{}"]).await;
    assert_eq!(sent_id(&seen[0]), B);
    assert_eq!(sent_id(&seen[1]), A);
    assert!(world.has(A) && !world.has(B));
}

#[tokio::test]
async fn a_form_that_the_portal_doesnt_know_waits_for_the_next_start() {
    let world = world().await;
    world.write(A, "crash");
    world.write(B, "computer");
    let newer = "409 Conflict|{\"error\":\"unknown_schema\"}";
    world.round(&[newer, &stored(B)]).await;
    assert!(world.has(A) && !world.has(B));
    assert!(world.round(&[]).await.is_empty());
    assert!(world.has(A));
    // But not for ever.
    world.age(A, 31);
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A));
}

#[tokio::test]
async fn what_cant_be_sent_is_deleted_or_kept_without_asking() {
    let world = world().await;
    world.write_raw(A, "{}");
    let ticket = world.reports.ticket(&who("ana")).unwrap().unwrap();
    world.write_raw(B, &format!("{{\"schema\":2,\"ticket\":\"{ticket}\"}}"));
    world.write_raw(C, &"x".repeat(super::super::MAX_REPORT + 1));
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A) && world.has(B) && !world.has(C));
}

#[tokio::test]
async fn without_a_yes_nothing_is_sent_and_nothing_is_kept() {
    let world = world().await;
    world.write(A, "crash");
    let text = world.text(A);
    world.reports.say(&alone(), &who("ana"), false).unwrap();
    // A game that was still open.
    world.write_raw(A, &text);
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A));
    // Nor under a later yes.
    world.reports.say(&alone(), &who("ana"), true).unwrap();
    world.write_raw(A, &text);
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A));
}

#[tokio::test]
async fn while_nobody_is_signed_in_everything_waits() {
    let world = world_for(None).await;
    world.write(A, "crash");
    assert!(world.round(&[]).await.is_empty());
    assert!(world.has(A));
    assert_eq!(world.wait(), 0);
}

/// Without that, the files would only wait for a yes that isn't theirs.
#[tokio::test]
async fn old_files_go_even_while_nobody_is_signed_in() {
    let world = world_for(None).await;
    world.write(A, "crash");
    world.age(A, 31);
    world.round(&[]).await;
    assert!(!world.has(A));
}

/// The answer is read after the file and before each request.
#[tokio::test]
async fn a_no_while_a_request_is_under_way_is_the_last_word() {
    let refused = "401 Unauthorized|{\"error\":\"sign_in_required\"}";
    for reply in [refused, &stored(A)] {
        let world = world().await;
        world.write(A, "crash");
        world.write(B, "crash");
        let texts = [A, B].map(|id| (id, world.text(id)));
        let answer = async {
            world.reports.say(&alone(), &who("ana"), false).unwrap();
            // A game that still runs, or a hub that couldn't delete them.
            for (id, text) in &texts {
                world.write_raw(id, text);
            }
            reply
        };
        let (seen, ()) = tokio::join!(
            testing::serve_after(&world.listener, answer),
            world.sender.round()
        );
        assert_eq!(sent_id(&seen), A);
    }
}

/// Another hub of this user's signs Ben in while Ana's report waits, without
/// the handover that would have deleted it: both signed in at once.
#[tokio::test]
async fn nobodys_report_goes_out_as_somebody_elses() {
    let ben = || Saved {
        account: Some(who("ben")),
        ..saved("refresh-of-ben")
    };
    let unknown = || Saved {
        account: None,
        ..saved("refresh-of-somebody")
    };
    // Before the round.
    for other in [ben(), unknown()] {
        let world = world().await;
        world.write(A, "crash");
        world.vault.save(&other).unwrap();
        assert!(world.round(&[]).await.is_empty());
    }

    // While a request is under way, whatever becomes of it.
    let refused = "401 Unauthorized|{\"error\":\"sign_in_required\"}";
    for other in [ben(), unknown()] {
        for reply in [refused, "500 Oh|{}", &stored(A)] {
            let world = world().await;
            world.write(A, "crash");
            world.write(B, "crash");
            let answer = async {
                world.vault.save(&other).unwrap();
                reply
            };
            let (seen, ()) = tokio::join!(
                testing::serve_after(&world.listener, answer),
                world.sender.round()
            );
            assert_eq!(sent_id(&seen), A);
            assert!(world.has(B));
        }
    }

    // And Ben's own, after his yes, as Ben.
    let world = world().await;
    world.write(A, "crash");
    world.vault.save(&ben()).unwrap();
    world.reports.say(&alone(), &who("ben"), true).unwrap();
    assert!(!world.has(A));
    world.write_as("ben", B, "crash");
    let seen = world.round(&[&stored(B)]).await;
    assert_eq!(sent_id(&seen[0]), B);
}

/// The same with each step taken in the hub that sends.
#[tokio::test]
async fn a_handover_ends_what_waited() {
    let world = world().await;
    world.write(A, "crash");
    let text = world.text(A);
    let ben = who("ben");
    let to = Handover::Arrives(Some(&ben));
    world.reports.hand_over(&alone(), to).unwrap();
    assert!(!world.has(A));
    world.write_raw(A, &text);
    world.reports.say(&alone(), &ben, true).unwrap();
    world.write_raw(A, &text);
    let session = Saved {
        account: Some(ben),
        ..saved("refresh-of-ben")
    };
    world.vault.save(&session).unwrap();
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A));
}

/// Another hub changes who is signed in just as this one clears up.
#[tokio::test]
async fn it_clears_up_for_whoever_is_signed_in_then() {
    let world = world().await;
    world.write(A, "crash");
    let (ben, moment) = (who("ben"), Duration::from_millis(200));
    let other = async {
        let held = world.lock.hold();
        // Ana's round has begun, and waits.
        tokio::time::sleep(moment).await;
        assert!(world.has(A));
        let to = Handover::Arrives(Some(&ben));
        world.reports.hand_over(&held, to).unwrap();
        let session = Saved {
            account: Some(ben.clone()),
            ..saved("refresh-of-ben")
        };
        world.vault.save(&session).unwrap();
        world.reports.say(&held, &ben, true).unwrap();
        world.write_as("ben", B, "crash");
        drop(held);
    };
    tokio::join!(biased; other, world.sender.round());
    assert!(world.has(B) && !world.has(A));
    assert!(world.reports.ticket(&ben).unwrap().is_some());
    let seen = world.round(&[&stored(B)]).await;
    assert_eq!(sent_id(&seen[0]), B);
}

/// What another hub does while this one waits to take its last look. The
/// token is there already, and the file and the ticket were fine before.
#[tokio::test]
async fn the_last_look_sees_what_has_just_ended() {
    let changes: [fn(&World, &Held); 4] = [
        |world, held| world.reports.say(held, &who("ana"), false).unwrap(),
        |world, held| {
            world.reports.hand_over(held, Handover::Leaves).unwrap();
            world.vault.delete().unwrap();
        },
        // The service ended the session, so the yes and the file stay.
        |world, _| world.vault.delete().unwrap(),
        // Ben's own report, which mustn't go out with Ana's token.
        |world, held| {
            let ben = who("ben");
            let to = Handover::Arrives(Some(&ben));
            world.reports.hand_over(held, to).unwrap();
            let session = Saved {
                account: Some(ben.clone()),
                ..saved("refresh-of-ben")
            };
            world.vault.save(&session).unwrap();
            world.reports.say(held, &ben, true).unwrap();
            world.write_as("ben", A, "crash");
        },
    ];
    for (n, change) in changes.iter().enumerate() {
        let world = world().await;
        world.write(A, "crash");
        world.account.access_token().await.unwrap();
        let id = Uuid::parse(A).unwrap();
        let other = async {
            let held = world.lock.hold();
            tokio::time::sleep(Duration::from_millis(200)).await;
            change(&world, &held);
            drop(held);
        };
        let ((), sent, seen) = tokio::join!(
            biased;
            other,
            world.sender.send(&id),
            testing::serve(&world.listener, &[])
        );
        assert!(matches!(sent, Err(Stop::Quiet)), "{n}");
        assert!(seen.is_empty());
        assert_eq!(world.has(A), n >= 2);
    }
}

/// Else a no could come between the look and the request.
#[tokio::test]
async fn the_last_look_is_taken_in_the_hold() {
    /// Notes at each look at the session whether the lock is held.
    struct Watched(Memory, PathBuf, Arc<Mutex<Vec<bool>>>);
    impl SessionStore for Watched {
        fn load(&self) -> Result<Option<Saved>, SignInError> {
            let lock = fs::File::options().write(true).open(&self.1).unwrap();
            self.2.lock().unwrap().push(lock.try_lock().is_err());
            self.0.load()
        }
        fn save(&self, session: &Saved) -> Result<(), SignInError> {
            self.0.save(session)
        }
        fn delete(&self) -> Result<(), SignInError> {
            self.0.delete()
        }
    }
    let world = world().await;
    world.write(A, "crash");
    let token = world.account.access_token().await.unwrap();
    let held = Arc::new(Mutex::new(Vec::new()));
    let file = world._temp.path().join("account.lock");
    let store = Box::new(Watched(world.vault.clone(), file, held.clone()));
    let account = Account::new("http://localhost:5173", Provider::default(), store, |_| ());
    let account = Arc::new(account.unwrap().with_lock(world.lock.clone()));
    let api = format!("http://{}", world.listener.local_addr().unwrap());
    let sender = Sender::new(&api, "public-key", account, world.reports.clone());
    let (sender, id) = (Arc::new(sender.unwrap()), Uuid::parse(A).unwrap());
    let begun =
        tokio::task::spawn_blocking(move || sender.begin(&sender.account.hold(), &id, &token));
    assert!(matches!(begun.await.unwrap(), Ok(Some(_))));
    assert_eq!(*held.lock().unwrap(), [true]);
}

/// So a no that comes after the hold comes after the request's start.
#[tokio::test]
async fn a_request_has_begun_when_the_hold_ends() {
    let world = world().await;
    world.write(A, "crash");
    let token = world.account.access_token().await.unwrap();
    let (sender, id) = (world.sender.clone(), Uuid::parse(A).unwrap());
    let begun =
        tokio::task::spawn_blocking(move || sender.begin(&sender.account.hold(), &id, &token));
    let begun = begun.await.unwrap();
    assert!(matches!(begun, Ok(Some(_))));
    // Nobody waits for the request yet, and it is at the portal's door.
    let came = tokio::time::timeout(Duration::from_secs(5), world.listener.accept());
    came.await.unwrap().unwrap();
}

/// Another hub could be taking a no or a sign-out just then.
#[tokio::test]
async fn without_the_lock_nothing_is_sent_or_cleared_up() {
    let world = world().await;
    world.write(A, "crash");
    world.account.access_token().await.unwrap();
    let file = world._temp.path().join("account.lock");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    // Not even one that can never be sent.
    world.write_raw(B, "{}");
    assert!(world.round(&[]).await.is_empty());
    assert!(world.has(A) && world.has(B));
    fs::remove_dir(&file).unwrap();
    let seen = world.round(&[&stored(A)]).await;
    assert_eq!(sent_id(&seen[0]), A);
    assert!(!world.has(B));
}

/// A game that is still open writes one more.
#[tokio::test]
async fn what_comes_after_a_sign_out_is_deleted() {
    let world = world().await;
    world.write(A, "crash");
    let text = world.text(A);
    world.reports.hand_over(&alone(), Handover::Leaves).unwrap();
    world.vault.delete().unwrap();
    world.write_raw(A, &text);
    assert!(world.round(&[]).await.is_empty());
    assert!(!world.has(A));
}

#[tokio::test]
async fn it_looks_when_it_starts_and_when_it_is_told() {
    let world = world().await;
    world.write(A, "crash");
    let running = tokio::spawn(world.sender.clone().run());
    testing::serve(&world.listener, &[&stored(A)]).await;
    world.write(B, "crash");
    world.sender.look();
    testing::serve(&world.listener, &[&stored(B)]).await;
    assert!(!world.has(A) && !world.has(B));
    running.abort();
}
