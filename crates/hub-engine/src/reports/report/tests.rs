use serde_json::{Value as Json, json};

use super::super::MAX_REPORT;
use super::*;

const TICKET: &str = "11111111-1111-4111-8111-111111111111";
const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

fn id(text: &str) -> Uuid {
    Uuid::parse(text).unwrap()
}

/// A report of `kind` with `more` fields.
fn report(kind: &str, more: Json) -> Json {
    let mut all = json!({
        "schema": 1,
        "ticket": TICKET,
        "id": ID,
        "kind": kind,
        "product": "medsim",
        "version": "0.1.0",
        "commit": "0123456789abcdef0123456789abcdef01234567",
        "run": "22222222-2222-4222-8222-222222222222",
        "started_at": "2028-02-29T08:30:05Z",
        "made_at": "2028-02-29T23:59:59Z",
        "os": "windows",
        "arch": "x86_64",
    });
    let fields = all.as_object_mut().unwrap();
    fields.extend(more.as_object().unwrap().clone());
    all
}

fn computer() -> Json {
    report(
        "computer",
        json!({
            "card": {
                "name": "Made-up Graphics (TM) 100", "vendor": 1, "device": 2,
                "type": "discrete", "interface": "vulkan", "driver": "1.2.3.4",
                "memory_mib": 8192,
            },
            "processor": { "name": "Made-up(R) Processor v3 @ 3.50GHz", "cores": 8 },
            "memory_mib": 32768,
            "system_version": "10.0.26100",
            "screen": {
                "width": 2560, "height": 1440, "scale_percent": 125,
                "refresh_millihertz": 59940,
            },
        }),
    )
}

fn speed() -> Json {
    report(
        "speed",
        json!({
            "uptime_ms": 60000, "pictures": 3600, "median_ms": 16, "p95_ms": 18,
            "p99_ms": 30, "worst_us": 81234, "over_33": 12, "over_50": 3,
            "loads": [{ "name": "one.two_3", "ms": 1200 }],
        }),
    )
}

fn panicked(place: &str) -> Json {
    let mut all = crash("panic");
    all["place"] = json!(place);
    all
}

/// Without the field that most need.
fn crash(what: &str) -> Json {
    report(
        "crash",
        json!({
            "what": what, "uptime_ms": 5000,
            "last": [
                { "ms": 10, "event": "a.start", "n": [] },
                { "ms": 20, "event": "a.step", "n": [1, -2, 3, 4] },
            ],
        }),
    )
}

fn play() -> Json {
    report(
        "play",
        json!({
            "recording": true, "operation": "an_operation", "length_ms": 1000,
            "ended": "done",
            "milestones": [{ "ms": 5, "name": "first" }],
            "end": [{ "name": "count", "n": 2 }],
            "settings": [
                { "name": "one", "value": "high" }, { "name": "two", "value": 1 },
            ],
        }),
    )
}

fn look(bytes: &[u8]) -> Verdict {
    judge(bytes, &id(ID), &id(TICKET))
}

fn look_at(report: &Json) -> Verdict {
    look(report.to_string().as_bytes())
}

/// What the hub would send.
fn sent(report: &Json) -> Option<Json> {
    match look_at(report) {
        Verdict::Send(report) => Some(serde_json::to_value(report).unwrap()),
        _ => None,
    }
}

fn with(mut report: Json, at: &str, value: Json) -> Json {
    *report.pointer_mut(at).unwrap_or_else(|| panic!("no {at}")) = value;
    report
}

fn without(mut report: Json, field: &str) -> Json {
    assert!(report.as_object_mut().unwrap().remove(field).is_some());
    report
}

fn and(mut report: Json, field: &str, value: Json) -> Json {
    report[field] = value;
    report
}

fn refused(report: &Json) {
    assert_eq!(look_at(report), Verdict::Delete, "{report:#}");
}

#[test]
fn every_kind_is_sent_as_it_is_but_for_the_ticket() {
    let freeze = and(crash("freeze"), "frozen_ms", json!(5000));
    let stopped = and(crash("stopped"), "trouble", json!("card_lost"));
    let all = [
        computer(),
        // MedSim could tell nothing.
        report("computer", json!({})),
        speed(),
        panicked("crates/one/src/two/three_4.rs:12:5"),
        freeze,
        stopped,
        crash("unfinished"),
        play(),
    ];
    for report in all {
        assert_eq!(sent(&report), Some(without(report.clone(), "ticket")));
    }
}

#[test]
fn crashes_are_told_from_the_rest() {
    for (report, is_crash) in [(crash("unfinished"), true), (speed(), false)] {
        let Verdict::Send(report) = look_at(&report) else {
            panic!()
        };
        assert_eq!(report.is_crash(), is_crash);
        assert_eq!(report.id(), &id(ID));
    }
}

#[test]
fn only_the_ticket_of_now_counts_whatever_else_the_file_holds() {
    let other = json!("33333333-3333-4333-8333-333333333333");
    for schema in [1, 2] {
        let report = with(speed(), "/schema", json!(schema));
        refused(&with(report.clone(), "/ticket", other.clone()));
        refused(&without(report, "ticket"));
    }
    refused(&with(speed(), "/ticket", json!(TICKET.replace('1', "A"))));
}

#[test]
fn a_newer_form_waits_for_a_newer_hub() {
    for report in [
        with(speed(), "/schema", json!(2)),
        json!({ "schema": MAX_NUMBER, "ticket": TICKET, "anything": [null, 1.5] }),
    ] {
        assert_eq!(look_at(&report), Verdict::Keep);
    }
    for schema in [
        json!(0),
        json!("1"),
        json!(1.0),
        json!(-1),
        json!(null),
        json!(MAX_NUMBER + 1),
    ] {
        refused(&with(speed(), "/schema", schema));
    }
}

#[test]
fn a_field_too_many_or_too_few_is_malformed() {
    for whole in [computer(), speed(), crash("unfinished"), play()] {
        refused(&and(whole.clone(), "note", json!("x")));
        let fields = whole.as_object().unwrap().keys().cloned();
        for field in fields {
            // Only what MedSim may not know about the PC can be left out.
            let report = without(whole.clone(), &field);
            let optional = whole["kind"] == "computer" && computer_only(&field);
            assert_eq!(sent(&report).is_some(), optional, "{field}");
            refused(&with(whole.clone(), &format!("/{field}"), json!(null)));
        }
    }
    for inside in ["/card", "/screen"] {
        let mut report = computer();
        report.pointer_mut(inside).unwrap()["serial"] = json!(1);
        refused(&report);
    }
    let mut report = crash("unfinished");
    report["last"][0]["text"] = json!("x");
    refused(&report);
}

fn computer_only(field: &str) -> bool {
    report("computer", json!({})).get(field).is_none()
}

#[test]
fn a_crash_has_the_field_of_its_own_sort_only() {
    let fields = [
        ("panic", "place", json!("other")),
        ("freeze", "frozen_ms", json!(1)),
        ("stopped", "trouble", json!("files")),
    ];
    for what in ["panic", "freeze", "stopped", "unfinished"] {
        for (of, field, value) in &fields {
            let report = and(crash(what), field, value.clone());
            assert_eq!(sent(&report).is_some(), *of == what, "{what} with {field}");
        }
        assert_eq!(sent(&crash(what)).is_some(), what == "unfinished", "{what}");
    }
}

#[test]
fn numbers_are_whole_and_within_bounds() {
    let largest = 9_007_199_254_740_991_i64;
    for good in [0, largest] {
        assert!(sent(&with(speed(), "/uptime_ms", json!(good))).is_some());
    }
    for bad in [json!(largest + 1), json!(-1), json!(1.5), json!("1")] {
        refused(&with(speed(), "/uptime_ms", bad));
    }
    for good in [-largest, largest] {
        let report = with(crash("unfinished"), "/last/1/n/0", json!(good));
        assert!(sent(&report).is_some());
    }
    for bad in [json!(-largest - 1), json!(i64::MIN), json!(u64::MAX)] {
        refused(&with(crash("unfinished"), "/last/1/n/0", bad));
    }
}

#[test]
fn lists_end_somewhere() {
    let times = |n: usize, one: Json| Json::Array(vec![one; n]);
    let line = json!({ "ms": 1, "event": "a", "n": [] });
    let load = json!({ "name": "a", "ms": 1 });
    let count = json!({ "name": "a", "n": 1 });
    let setting = json!({ "name": "a", "value": "b" });
    for (whole, list, one, most) in [
        (crash("unfinished"), "/last", line, 100),
        (crash("unfinished"), "/last/0/n", json!(1), 4),
        (speed(), "/loads", load.clone(), 32),
        (play(), "/milestones", load, 64),
        (play(), "/end", count, 64),
        (play(), "/settings", setting, 32),
    ] {
        for n in [0, most] {
            let report = with(whole.clone(), list, times(n, one.clone()));
            assert!(sent(&report).is_some(), "{list} with {n}");
        }
        refused(&with(whole, list, times(most + 1, one)));
    }
}

#[test]
fn texts_fit_their_pattern() {
    let long = |n| "a".repeat(n);
    for (whole, at, good, bad) in [
        (
            crash("unfinished"),
            "/last/0/event",
            vec!["a", "load.one_2", &long(48)],
            vec!["", "Load", "a b", "a/b", "ü", "a\n", &long(49)],
        ),
        (
            speed(),
            "/version",
            vec!["0.1.0", "12345.0.99999"],
            vec!["0.1", "0.1.0.0", "0.1.0-x", "123456.0.0", "0..1", "v0.1.0"],
        ),
        (
            speed(),
            "/commit",
            vec!["abcdef0123456789abcdef0123456789abcdef01"],
            vec!["abcdef0", "ABCDEF0123456789abcdef0123456789abcdef01"],
        ),
        (
            speed(),
            "/made_at",
            vec!["1970-01-01T00:00:00Z", "2999-12-31T23:59:59Z"],
            vec![
                "1969-12-31T23:59:59Z",
                "3000-01-01T00:00:00Z",
                "2027-02-29T00:00:00Z",
                "2027-13-01T00:00:00Z",
                "2027-00-01T00:00:00Z",
                "2027-01-01T24:00:00Z",
                "2027-01-01T00:60:00Z",
                "2027-01-01T00:00:60Z",
                "2027-01-01T00:00:00.5Z",
                "2027-01-01T00:00:00+00:00",
                "2027-01-01 00:00:00Z",
                "+027-01-01T00:00:00Z",
                "2027-01-01T00:00:00ä",
            ],
        ),
        (
            computer(),
            "/card/driver",
            vec!["1", "1.2.3.4.5", "1234567890.1"],
            vec!["", "1.", "1.2.3.4.5.6", "12345678901", "1.2 beta"],
        ),
        (
            computer(),
            "/card/name",
            vec![
                "other",
                "A(R) B-1, C_2+ 3.0",
                "A 5 @ 3.5GHz",
                "A @ 12.34GHz",
            ],
            vec![
                "",
                " A",
                "A ",
                "A  B",
                "A/B",
                "C:\\A",
                "http://a",
                "a@example.org",
                "A @",
                "@",
                "@ A",
                "1234 (5)",
                "1 @ 3.50GHz",
                "A @ 3GHz",
                "A @ 3.50 GHz",
                "A @ 3.500GHz",
                "A @ 3.50GHz B",
                "A @ 3.50GHz @ 3.50GHz",
                "A @ home",
                "\"A\"",
                "A\tB",
                "Ä",
                &long(81),
            ],
        ),
        (
            panicked("other"),
            "/place",
            vec![
                "other",
                "crates/a.rs:1:1",
                "crates/a/src/b_c-d/e.rs:123456:999999",
                "some-library-1.20.3/src/lib.rs:7",
                "lib2-0.1.0/src/a/b.rs:7",
            ],
            vec![
                "",
                "Other",
                "a.rs:1:1",
                "crates/a.rs",
                "crates/a.rs:1",
                "crates/a.rs:1:1:1",
                "crates/a.rs:1234567:1",
                "crates/a.rs:x:1",
                "crates/a.txt:1:1",
                "crates/.rs:1:1",
                "crates//a.rs:1:1",
                "crates/../home/ana/a.rs:1:1",
                "crates/A.rs:1:1",
                "/home/ana/crates/a.rs:1:1",
                "C:\\Users\\ana\\a.rs:1:1",
                "lib/src/a.rs:1",
                "lib-1.0/src/a.rs:1",
                "lib-1.0.0/src/a.rs:1:1",
                "lib-1.0.0/a.rs:1",
                "-1.0.0/src/a.rs:1",
                "home/lib-1.0.0/src/a.rs:1",
                &format!("crates/{}.rs:1:1", long(150)),
            ],
        ),
    ] {
        for text in good {
            let report = with(whole.clone(), at, json!(text));
            assert!(sent(&report).is_some(), "{at}: {text:?}");
        }
        for text in bad {
            refused(&with(whole.clone(), at, json!(text)));
        }
    }
}

#[test]
fn fixed_words_are_the_only_ones() {
    for (whole, at) in [
        (speed(), "/kind"),
        (speed(), "/product"),
        (speed(), "/os"),
        (speed(), "/arch"),
        (computer(), "/card/type"),
        (computer(), "/card/interface"),
        (crash("unfinished"), "/what"),
        (and(crash("stopped"), "trouble", json!("files")), "/trouble"),
    ] {
        refused(&with(whole.clone(), at, json!("else")));
        refused(&with(whole, at, json!(1)));
    }
    refused(&with(play(), "/recording", json!(false)));
    refused(&with(play(), "/settings/0/value", json!("Two words")));
    refused(&with(play(), "/settings/0/value", json!([1])));
}

/// What a JSON value can't show.
#[test]
fn the_file_itself_is_one_clean_object() {
    let good = speed().to_string();
    assert!(matches!(look(good.as_bytes()), Verdict::Send(_)));
    assert!(matches!(
        look(format!(" {good}\r\n").as_bytes()),
        Verdict::Send(_)
    ));
    let twice = |field: &str| good.replacen('{', &format!("{{{field},"), 1);
    let mut not_utf8 = good.clone().into_bytes();
    let at = good.find("one.two_3").unwrap();
    not_utf8[at] = 0xff;
    // In a newer form too, where the hub reads only two fields.
    let newer = format!("{{\"schema\":2,\"ticket\":\"{TICKET}\",\"a\":\"\u{fc}\"}}");
    let mut newer = newer.into_bytes();
    let at = newer.iter().position(|b| *b == 0xc3).unwrap();
    newer.remove(at);
    for bytes in [
        Vec::new(),
        b"null".to_vec(),
        format!("[{good}]").into_bytes(),
        good.as_bytes()[..good.len() - 1].to_vec(),
        format!("{good}{good}").into_bytes(),
        format!("\u{feff}{good}").into_bytes(),
        twice("\"schema\":1").into_bytes(),
        twice("\"pictures\":1").into_bytes(),
        twice(&format!("\"ticket\":\"{TICKET}\"")).into_bytes(),
        not_utf8,
        newer,
    ] {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert_eq!(look(&bytes), Verdict::Delete, "{text}");
    }
}

#[test]
fn a_file_is_named_after_its_report() {
    let bytes = speed().to_string();
    let other = id("7c9e6679-7425-40de-944b-e07fc1f90ae7");
    assert_eq!(
        judge(bytes.as_bytes(), &other, &id(TICKET)),
        Verdict::Delete
    );
}

/// The examples that MedSim and the account service are tested with too. What
/// each malformed one breaks is in its name.
#[test]
fn the_shared_examples_come_out_as_agreed() {
    let root = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/vectors/development-reports"
    );
    let examples = |folder: &str| -> Vec<_> {
        let entries = std::fs::read_dir(format!("{root}/{folder}")).unwrap();
        let read = |entry: std::io::Result<std::fs::DirEntry>| {
            let path = entry.unwrap().path();
            (path.display().to_string(), std::fs::read(&path).unwrap())
        };
        entries.map(read).collect()
    };
    // A real file is named after the ID in it.
    let look = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let named = text.split("\"id\": \"").nth(1).and_then(|t| t.get(..36));
        let named = named.and_then(Uuid::parse).unwrap_or(id(ID));
        judge(bytes, &named, &id(TICKET))
    };
    let (good, malformed) = (examples("good"), examples("malformed"));
    let (newer, too_large) = (examples("unknown-schema"), examples("too-large"));
    let count = [&good, &malformed, &newer, &too_large].map(Vec::len);
    assert_eq!(count, [20, 50, 2, 1]);
    for (name, bytes) in good {
        assert!(bytes.len() <= MAX_REPORT, "{name}");
        let Verdict::Send(report) = look(&bytes) else {
            panic!("{name}")
        };
        let whole: Json = serde_json::from_slice(&bytes).unwrap();
        let sent = serde_json::to_value(report).unwrap();
        assert_eq!(sent, without(whole, "ticket"), "{name}");
    }
    for (name, bytes) in malformed {
        assert_eq!(look(&bytes), Verdict::Delete, "{name}");
    }
    for (name, bytes) in newer {
        assert_eq!(look(&bytes), Verdict::Keep, "{name}");
    }
    for (name, bytes) in too_large {
        assert!(bytes.len() > MAX_REPORT, "{name}");
        assert_eq!(look(&bytes), Verdict::Delete, "{name}");
        // Nothing else is wrong with it.
        let text = String::from_utf8(bytes).unwrap();
        let short = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let short = look(short.as_bytes());
        assert!(matches!(short, Verdict::Send(_)), "{name}: {short:?}");
    }
}
