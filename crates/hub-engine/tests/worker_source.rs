//! The Worker's HTTP source (ADR 0003; `worker/README.md`, "What a client
//! sees"; #42) against a small server on 127.0.0.1, never the internet.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::accepted_release;
use common::publish::{descriptor_ref, file, noise, publish, text};
use common::server::{Response, Server, fake_key, serve, worker};
use common::temp::TempDir;
use hub_engine::download::{
    DownloadPass, NoPass, ObjectKey, Options, PassError, PassSource, Passes, Source, SourceError,
    TesterKey, Track, WorkerSource, stage,
};
use hub_engine::licences::Asked;

const KIB: usize = 1024;

fn key() -> TesterKey {
    TesterKey::parse(fake_key('Q')).unwrap()
}

fn source(server: &Server) -> WorkerSource {
    WorkerSource::new(&server.origin, key()).unwrap()
}

fn object(name: &str) -> ObjectKey {
    ObjectKey::parse(name).unwrap()
}

async fn fetch(server: &Server, name: &str) -> (Result<(), SourceError>, Vec<u8>) {
    let mut buf = Vec::new();
    let result = source(server).fetch(&object(name), &mut buf, 1 << 20).await;
    (result, buf)
}

fn fast() -> Options {
    Options {
        backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(2),
        ..Options::default()
    }
}

// ---- End to end ----

#[tokio::test]
async fn stages_a_build_through_the_worker() {
    let mut exe = file("Windows/App.exe", text("MZ ", 90 * KIB));
    exe.executable = true;
    let p = publish(vec![exe, file("data.pak", noise("d", 100 * KIB))], 32 * KIB);
    let server = Server::start(worker(p.objects.clone(), fake_key('Q')));
    let staging = TempDir::new("worker-staging");
    let release = accepted_release(descriptor_ref(&p));
    let staged = stage(
        Arc::new(source(&server)),
        &release,
        staging.path(),
        &fast(),
        None,
    )
    .await
    .unwrap();
    for f in &p.files {
        assert_eq!(
            std::fs::read(staged.build_root().join(&f.path)).unwrap(),
            f.bytes
        );
    }
    let requests = server.requests();
    assert_eq!(requests.len(), p.objects.len());
    for r in &requests {
        assert_eq!(r.method, "GET");
        assert_eq!(
            r.header("authorization"),
            Some(format!("Bearer {}", fake_key('Q')).as_str())
        );
    }
}

// ---- The tester key ----

#[test]
fn the_origin_must_be_https_or_loopback() {
    for bad in [
        "http://example.com",
        "http://10.0.0.1:8787",
        "https://example.com/base",
        "https://example.com/?a=b",
        "https://example.com/#x",
        "https://user:pass@example.com",
        "ftp://example.com",
        "example.com",
        // A name could resolve anywhere: plain HTTP needs a literal loopback IP.
        "http://localhost:8799",
    ] {
        assert!(WorkerSource::new(bad, key()).is_err(), "{bad}");
    }
    for good in [
        "https://buildmed-hub-worker.example.workers.dev",
        "https://buildmed-hub-worker.example.workers.dev/",
        "http://127.0.0.1:8799",
        "http://[::1]:8799",
    ] {
        assert!(WorkerSource::new(good, key()).is_ok(), "{good}");
    }
}

#[tokio::test]
async fn the_key_is_never_sent_anywhere_but_the_origin() {
    let elsewhere = Server::start(|_| Response::new(200, "stolen").marked());
    let location = format!("{}/chunks/x", elsewhere.origin);
    let server = Server::start(move |_| {
        Response::new(302, "")
            .header("location", &location)
            .marked()
    });
    let (result, _) = fetch(&server, "chunks/x").await;
    assert!(result.is_err());
    assert!(elsewhere.requests().is_empty());
}

#[test]
fn the_key_is_redacted() {
    let secret = fake_key('Z');
    let key = TesterKey::parse(secret.clone()).unwrap();
    assert!(!format!("{key:?}").contains(&secret[9..]));
    let source = WorkerSource::new("https://w.example", key).unwrap();
    assert!(!format!("{source:?}").contains(&secret[9..]));

    let mut wrong = secret.clone();
    wrong.push('!');
    let err = TesterKey::parse(wrong).unwrap_err();
    assert!(!format!("{err} {err:?}").contains(&secret[9..]));
}

#[test]
fn tester_keys_have_the_workers_format() {
    let good = fake_key('a');
    assert!(TesterKey::parse(good.clone()).is_ok());
    let mut short = good.clone();
    short.pop();
    let mut long = good.clone();
    long.push('a');
    let mut slash = good.clone();
    slash.replace_range(20..21, "/");
    let prefix = good.replacen("bmhub_tk_", "bmhub_xx_", 1);
    for bad in [short, long, slash, prefix, String::new()] {
        assert!(TesterKey::parse(bad.clone()).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn errors_dont_carry_the_key_even_when_a_reply_echoes_it() {
    let secret = fake_key('Q');
    for (status, marked) in [
        (400, true),
        (403, true),
        (405, true),
        (502, true),
        (500, false),
    ] {
        let echo = secret.clone();
        let server = Server::start(move |_| {
            let r = Response::new(
                status,
                format!(r#"{{"error":"{echo}","message":"{echo}"}}"#),
            );
            if marked { r.marked() } else { r }
        });
        let (result, _) = fetch(&server, "chunks/x").await;
        let err = result.unwrap_err();
        assert!(!format!("{err} {err:?}").contains(&secret[9..]), "{status}");
    }
}

// ---- Download passes ----

/// Gives `n1.pass.x`, then `n2.pass.x` and so on.
#[derive(Clone, Default)]
struct Portal(Arc<AtomicUsize>);

impl PassSource for Portal {
    fn issue<'a>(&'a self, _: &'a Track) -> Asked<'a, DownloadPass, PassError> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(DownloadPass::parse(&format!("n{n}.pass.x")).unwrap()) })
    }
}

fn with_passes(server: &Server, portal: &Portal) -> WorkerSource {
    let passes = Arc::new(Passes::new(portal.clone()));
    WorkerSource::with_passes(&server.origin, passes, common::test_track()).unwrap()
}

#[tokio::test]
async fn a_build_downloads_with_the_accounts_licence() {
    let p = publish(vec![file("data.pak", noise("d", 300 * KIB))], 32 * KIB);
    let objects = p.objects.clone();
    // The first pass ends after three objects.
    let served = AtomicUsize::new(0);
    let server = Server::start(move |request| {
        let first = request.header("authorization") == Some("Bearer n1.pass.x");
        if first && served.fetch_add(1, Ordering::SeqCst) >= 3 {
            return Response::new(401, r#"{"error":"pass_invalid"}"#).marked();
        }
        Response::new(200, objects[request.path.trim_start_matches('/')].clone()).marked()
    });
    let portal = Portal::default();
    let staging = TempDir::new("worker-pass");
    let release = accepted_release(descriptor_ref(&p));
    let staged = stage(
        Arc::new(with_passes(&server, &portal)),
        &release,
        staging.path(),
        &fast(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(staged.build_root().join("data.pak")).unwrap(),
        p.files[0].bytes
    );
    assert_eq!(portal.0.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_worker_that_takes_no_passes_is_asked_twice_and_no_more() {
    let server = Server::start(|_| Response::new(401, r#"{"error":"pass_invalid"}"#).marked());
    let portal = Portal::default();
    let source = with_passes(&server, &portal);
    let result = source.fetch(&object("chunks/x"), &mut Vec::new(), 10).await;
    assert_eq!(result, Err(SourceError::NoPass(NoPass::NotAccepted)));
    assert_eq!(server.requests().len(), 2);
    let shown = format!("{source:?} {}", result.unwrap_err());
    assert!(!shown.contains("pass.x"), "{shown}");
}

/// Neither another host nor another port of this one, whichever way it's asked.
#[tokio::test]
async fn a_pass_is_never_sent_anywhere_but_the_origin() {
    for status in [301, 302, 303, 307, 308] {
        for marked in [true, false] {
            let elsewhere = Server::start(|_| Response::new(200, "stolen").marked());
            let location = format!("{}/chunks/x", elsewhere.origin);
            let server = Server::start(move |_| {
                let r = Response::new(status, "").header("location", &location);
                if marked { r.marked() } else { r }
            });
            let mut buf = Vec::new();
            let source = with_passes(&server, &Portal::default());
            let result = source.fetch(&object("chunks/x"), &mut buf, 10).await;
            assert!(result.is_err() && buf.is_empty(), "{status}: {result:?}");
            assert!(elsewhere.requests().is_empty(), "{status}");
            let sent = server.requests();
            assert_eq!(sent.len(), 1, "{status}");
            assert_eq!(sent[0].header("authorization"), Some("Bearer n1.pass.x"));
            // Nowhere in the address either, which proxies and logs keep.
            assert_eq!(sent[0].path, "/chunks/x");
        }
    }
}

#[tokio::test]
async fn an_object_outside_the_pass_is_no_tester_key_problem() {
    let server = Server::start(|_| Response::worker_error(403, "pass_scope"));
    let portal = Portal::default();
    let source = with_passes(&server, &portal);
    let result = source.fetch(&object("chunks/x"), &mut Vec::new(), 10).await;
    assert_eq!(result, Err(SourceError::NoPass(NoPass::NotCovered)));
    // Another pass would cover no more.
    assert_eq!(server.requests().len(), 1);
    assert_eq!(portal.0.load(Ordering::SeqCst), 1);
}

/// An answer from Cloudflare's edge says nothing about the pass.
#[tokio::test]
async fn an_unmarked_refusal_doesnt_cost_a_pass() {
    let server = Server::start(|_| Response::new(401, "no"));
    let portal = Portal::default();
    let source = with_passes(&server, &portal);
    let result = source.fetch(&object("chunks/x"), &mut Vec::new(), 10).await;
    assert!(matches!(result, Err(SourceError::Unavailable(_))));
    assert_eq!(portal.0.load(Ordering::SeqCst), 1);
}

// ---- Marker header and daily quota ----

#[tokio::test]
async fn a_429_without_the_marker_is_the_daily_quota() {
    let server = Server::start(|_| Response::new(429, "error code: 1027"));
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (result, _) = fetch(&server, "chunks/x").await;
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    match result {
        Err(SourceError::DailyQuota { resume_at }) => {
            // Just after the next 00:00 UTC.
            assert_eq!(resume_at % 86_400, 60);
            assert!(resume_at > before && resume_at <= after + 86_400 + 60);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_quota_resumes_just_after_midnight_utc() {
    use hub_engine::download::quota_resume_at;
    assert_eq!(quota_resume_at(1_000), 86_460);
    assert_eq!(quota_resume_at(86_399), 86_460);
    // A 429 in the first minute after midnight is the reset lagging, not a
    // new day's quota: wait for 00:01, not for tomorrow.
    assert_eq!(quota_resume_at(86_400), 86_460);
    assert_eq!(quota_resume_at(86_459), 86_460);
    assert_eq!(quota_resume_at(86_460), 2 * 86_400 + 60);
}

#[tokio::test]
async fn a_reply_without_the_marker_is_never_used() {
    let body = noise("edge", 500);
    let b = body.clone();
    let server = Server::start(move |_| Response::new(200, b.clone()));
    let (result, buf) = fetch(&server, "chunks/x").await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
    assert!(buf.is_empty());
    // A 429 that does carry the marker isn't Cloudflare's quota: retry it.
    let server = Server::start(|_| Response::new(429, "busy").marked());
    let (result, _) = fetch(&server, "chunks/x").await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn worker_errors_map_to_states() {
    type Case = (u16, &'static str, fn(&SourceError) -> bool);
    let cases: [Case; 7] = [
        (401, "key_missing", |e| {
            matches!(e, SourceError::KeyRejected)
        }),
        (401, "key_unknown", |e| {
            matches!(e, SourceError::KeyRejected)
        }),
        (403, "key_revoked", |e| matches!(e, SourceError::KeyRevoked)),
        (403, "key_entry_unreadable", |e| {
            matches!(e, SourceError::KeyRevoked)
        }),
        (404, "not_found", |e| matches!(e, SourceError::NotFound)),
        (416, "range_not_satisfiable", |e| {
            matches!(e, SourceError::RangeNotSatisfiable)
        }),
        (502, "storage_unavailable", |e| {
            matches!(e, SourceError::Unavailable(_))
        }),
    ];
    for (status, code, expected) in cases {
        let server = Server::start(move |_| Response::worker_error(status, code));
        let (result, _) = fetch(&server, "chunks/x").await;
        let err = result.unwrap_err();
        assert!(expected(&err), "{status} {code}: {err:?}");
    }
    for (status, code) in [(400, "bad_object_key"), (405, "method_not_allowed")] {
        let server = Server::start(move |_| Response::worker_error(status, code));
        let (result, _) = fetch(&server, "chunks/x").await;
        assert!(
            matches!(&result, Err(SourceError::Refused { status: s, code: Some(c) }) if *s == status && c == code),
            "{result:?}"
        );
    }
}

// ---- Ranges ----

#[tokio::test]
async fn a_cut_download_resumes_with_a_range() {
    let p = publish(vec![file("big.bin", noise("big", 64 * KIB))], 64 * KIB);
    let objects = p.objects.clone();
    let chunk = p.chunk_keys()[0].clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let chunk_path = format!("/{chunk}");
    let server = Server::start(move |req| {
        let body = &objects[req.path.trim_start_matches('/')];
        if req.path == chunk_path && c.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut r = serve(body, req);
            r.cut_after = Some(1000);
            return r;
        }
        serve(body, req)
    });
    let staging = TempDir::new("range-staging");
    let release = accepted_release(descriptor_ref(&p));
    let staged = stage(
        Arc::new(source(&server)),
        &release,
        staging.path(),
        &fast(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(staged.build_root().join("big.bin")).unwrap(),
        p.files[0].bytes
    );
    let tries: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path == format!("/{chunk}"))
        .collect();
    assert_eq!(tries.len(), 2);
    assert_eq!(tries[0].header("range"), None);
    assert_eq!(tries[1].header("range"), Some("bytes=1000-"));
}

#[tokio::test]
async fn a_partial_object_survives_a_pause_and_resumes_next_run() {
    let p = publish(vec![file("big.bin", noise("pause", 64 * KIB))], 64 * KIB);
    let objects = p.objects.clone();
    let chunk_path = format!("/{}", p.chunk_keys()[0]);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let server = Server::start(move |req| {
        let body = &objects[req.path.trim_start_matches('/')];
        if req.path != chunk_path {
            return serve(body, req);
        }
        match c.fetch_add(1, Ordering::SeqCst) {
            // Cut after 1000 bytes, then Cloudflare's quota (no marker).
            0 => Response {
                cut_after: Some(1000),
                ..serve(body, req)
            },
            1 => Response::new(429, "error code: 1027"),
            _ => serve(body, req),
        }
    });
    let staging = TempDir::new("pause-staging");
    let release = accepted_release(descriptor_ref(&p));
    let src = Arc::new(source(&server));
    let err = stage(src.clone(), &release, staging.path(), &fast(), None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, hub_engine::download::DownloadError::DailyQuota { .. }),
        "{err:?}"
    );
    // The next run (after midnight) picks up from byte 1000.
    let staged = stage(src, &release, staging.path(), &fast(), None)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(staged.build_root().join("big.bin")).unwrap(),
        p.files[0].bytes
    );
    let chunk_path = format!("/{}", p.chunk_keys()[0]);
    let ranges: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path == chunk_path)
        .map(|r| r.header("range").map(str::to_owned))
        .collect();
    assert_eq!(
        ranges,
        vec![None, Some("bytes=1000-".into()), Some("bytes=1000-".into())]
    );
}

#[tokio::test]
async fn a_range_reply_must_start_where_asked() {
    let body = noise("range", 4000);
    let b = body.clone();
    let server = Server::start(move |_| {
        Response::new(206, b.clone())
            .header("content-range", "bytes 0-3999/4000")
            .marked()
    });
    let mut buf = body[..10].to_vec();
    let result = source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
    assert!(buf.is_empty(), "nothing is spliced onto a mismatched range");
}

#[tokio::test]
async fn a_range_reply_longer_than_its_content_range_is_dropped() {
    let body = noise("over", 3000);
    let b = body.clone();
    let server = Server::start(move |_| {
        Response::new(206, b.clone())
            .header("content-range", "bytes 1000-1999/2000")
            .marked()
    });
    let mut buf = vec![0u8; 1000];
    let result = source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
    assert!(buf.is_empty());
}

#[tokio::test]
async fn an_edge_error_keeps_the_bytes_already_held() {
    let server = Server::start(|_| Response::new(520, "edge"));
    let mut buf = b"prefix".to_vec();
    let result = source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
    assert_eq!(buf, b"prefix");
}

#[tokio::test]
async fn a_whole_reply_to_a_range_replaces_the_partial() {
    let body = noise("whole", 4000);
    let b = body.clone();
    let server = Server::start(move |_| Response::new(200, b.clone()).marked());
    let mut buf = b"junk".to_vec();
    source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await
        .unwrap();
    assert_eq!(buf, body);
}

#[tokio::test]
async fn an_object_longer_than_expected_is_refused() {
    let server = Server::start(|req| serve(&[1u8; 5000], req));
    let mut buf = Vec::new();
    let result = source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await;
    assert!(
        matches!(result, Err(SourceError::TooLong { limit: 4000 })),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_cut_reply_keeps_what_arrived() {
    let body = noise("cut", 4000);
    let b = body.clone();
    let server = Server::start(move |req| {
        let mut r = serve(&b, req);
        r.cut_after = Some(1500);
        r
    });
    let mut buf = Vec::new();
    let result = source(&server)
        .fetch(&object("chunks/x"), &mut buf, 4000)
        .await;
    assert!(
        matches!(result, Err(SourceError::Unavailable(_))),
        "{result:?}"
    );
    assert_eq!(buf, body[..1500]);
}

#[test]
fn object_keys_are_checked() {
    for good in ["chunks/ab", "descriptors/x.json", "a/b-c_d.e"] {
        assert!(ObjectKey::parse(good).is_ok(), "{good}");
    }
    for bad in [
        "", "/a", "a/", "a//b", "a/../b", "./a", "a b", "a?b", "a%2fb", "a\\b",
    ] {
        assert!(ObjectKey::parse(bad).is_err(), "{bad}");
    }
}
