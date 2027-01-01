use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::net::TcpListener;

use super::*;
use crate::id::{Channel, ProductId};
use crate::portal_api::testing::{self, Provider};
use crate::record::{Arch, Os};

fn track(channel: &str) -> Track {
    Track {
        product: ProductId::parse("medsim").unwrap(),
        channel: Channel::parse(channel).unwrap(),
        os: Os::Windows,
        arch: Arch::X86_64,
    }
}

/// What the portal at `replies` comes to, and the requests it saw.
async fn asked(
    provider: Provider,
    session: Option<&str>,
    replies: &[&str],
) -> (Result<String, PassError>, Vec<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let portal = Portal::new(&api, "public-key", testing::account(provider, session)).unwrap();
    let track = track("development");
    let (pass, seen) = tokio::join!(portal.issue(&track), testing::serve(&listener, replies));
    let header = pass.map(|DownloadPass(h)| h.to_str().unwrap().to_owned());
    (header, seen)
}

#[tokio::test]
async fn the_portal_is_asked_for_one_track() {
    let reply = r#"200 OK|{"pass":"aa.bb.cc","expires_at":1800000000}"#;
    let (pass, seen) = asked(Provider::default(), Some("refresh-0"), &[reply]).await;
    assert_eq!(pass.as_deref(), Ok("Bearer aa.bb.cc"));
    let (head, body) = seen[0].split_once("\r\n\r\n").unwrap();
    let head = head.to_ascii_lowercase();
    assert!(head.starts_with("post /functions/v1/licence-pass http/1.1\r\n"));
    assert!(head.contains("authorization: bearer token-1"));
    assert!(head.contains("apikey: public-key"));
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "product": "medsim", "track": "development/windows-x86_64" })
    );
}

#[tokio::test]
async fn an_old_access_token_is_replaced_once() {
    let refused = r#"401 Unauthorized|{"error":"sign_in_required"}"#;
    let issued = r#"200 OK|{"pass":"aa.bb.cc","expires_at":1800000000}"#;
    let (pass, seen) = asked(Provider::default(), Some("refresh-0"), &[refused, issued]).await;
    assert_eq!(pass.as_deref(), Ok("Bearer aa.bb.cc"));
    assert!(seen[1].contains("token-2"));
    let (pass, _) = asked(Provider::default(), Some("refresh-0"), &[refused, refused]).await;
    assert_eq!(pass, Err(NoPass::SignInRequired.into()));
}

#[tokio::test]
async fn refusals_are_final_and_outages_are_not() {
    let limited = r#"429 Too Many Requests|{"error":"rate_limited"}"#;
    let (pass, _) = asked(Provider::default(), Some("refresh-0"), &[limited]).await;
    assert_eq!(pass, Err(PassError::RateLimited));
    for (reply, expected) in [
        (
            r#"403 Forbidden|{"error":"no_licence"}"#,
            Some(NoPass::NoLicence),
        ),
        (
            r#"403 Forbidden|{"error":"development_not_included"}"#,
            Some(NoPass::DevelopmentNotIncluded),
        ),
        (r#"503 Service Unavailable|{"error":"unavailable"}"#, None),
        ("502 Bad Gateway|<html>", None),
        (r#"200 OK|{"pass":"a.b\r\nx: y.c","expires_at":1}"#, None),
        (r#"200 OK|{"expires_at":1}"#, None),
        ("hang up|", None),
    ] {
        let (pass, _) = asked(Provider::default(), Some("refresh-0"), &[reply]).await;
        match expected {
            Some(no_pass) => assert_eq!(pass, Err(no_pass.into()), "{reply}"),
            None => assert!(
                matches!(pass, Err(PassError::Unavailable(_))),
                "{reply}: {pass:?}"
            ),
        }
    }
    let (pass, _) = asked(Provider::default(), None, &[]).await;
    assert_eq!(pass, Err(NoPass::SignInRequired.into()));
}

/// Makes `n0.x.x`, `n1.x.x` and so on, after a while.
#[derive(Clone, Default)]
struct Counting(Arc<AtomicUsize>);

impl PassSource for Counting {
    fn issue<'a>(&'a self, _: &'a Track) -> Asked<'a, DownloadPass, PassError> {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Ok(DownloadPass::parse(&format!("n{n}.x.x")).unwrap())
        })
    }
}

#[tokio::test(start_paused = true)]
async fn one_pass_serves_every_request_until_it_is_old_refused_or_forgotten() {
    let counting = Counting::default();
    let passes = Passes::new(counting.clone());
    let (stable, development) = (track("stable"), track("development"));
    let get = async |track: &Track, refused: Option<&HeaderValue>| {
        passes
            .header(track, passes.holder(), refused)
            .await
            .unwrap()
    };
    let (a, b, c) = tokio::join!(
        get(&development, None),
        get(&development, None),
        get(&development, None)
    );
    assert_eq!(a, "Bearer n0.x.x");
    assert!(a == b && b == c && a.is_sensitive());
    assert_eq!(get(&stable, None).await, "Bearer n1.x.x");

    // Two requests refused with the same pass get one new one between them.
    let (d, e) = tokio::join!(get(&development, Some(&a)), get(&development, Some(&a)));
    assert_eq!(d, "Bearer n2.x.x");
    assert_eq!(d, e);

    tokio::time::advance(USED_FOR).await;
    assert_eq!(get(&development, None).await, "Bearer n3.x.x");
    passes.clear();
    assert_eq!(get(&development, None).await, "Bearer n4.x.x");
    assert_eq!(counting.0.load(Ordering::SeqCst), 5);
}

/// Refuses with `error` until `until`, and counts how often it was asked.
struct Failing {
    error: PassError,
    until: Instant,
    asked: Arc<AtomicUsize>,
}

impl PassSource for Failing {
    fn issue<'a>(&'a self, _: &'a Track) -> Asked<'a, DownloadPass, PassError> {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.asked.fetch_add(1, Ordering::SeqCst);
            if Instant::now() < self.until {
                return Err(self.error.clone());
            }
            Ok(DownloadPass::parse("a.b.c").unwrap())
        })
    }
}

/// A download's four parallel requests, each trying again five times with the
/// engine's default waits: how many got a pass, and how often the portal was
/// asked.
async fn download(error: PassError, lasts: Duration) -> (usize, usize) {
    let asked = Arc::new(AtomicUsize::new(0));
    let passes = Passes::new(Failing {
        error,
        until: Instant::now() + lasts,
        asked: asked.clone(),
    });
    let track = track("development");
    let job = async || {
        for wait in [1, 2, 4, 8, 16, 0] {
            if passes.header(&track, passes.holder(), None).await.is_ok() {
                return 1;
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
        0
    };
    let (a, b, c, d) = tokio::join!(job(), job(), job(), job());
    (a + b + c + d, asked.load(Ordering::SeqCst))
}

#[tokio::test(start_paused = true)]
async fn parallel_requests_share_a_rate_limit_and_outlast_it() {
    let limited = PassError::RateLimited;
    assert_eq!(download(limited, Duration::from_secs(59)).await, (4, 2));
}

#[tokio::test(start_paused = true)]
async fn an_outage_costs_a_few_requests_and_no_burst() {
    let down = || PassError::Unavailable("down".into());
    assert_eq!(download(down(), Duration::from_secs(9)).await, (4, 3));
    let (got, asked) = download(down(), Duration::from_secs(3600)).await;
    assert_eq!(got, 0);
    assert!(asked <= 5, "{asked}");
}

/// A refusal ends a download, so its parallel requests needn't each hear it
/// from the portal. Whoever tries again later asks anew.
#[tokio::test(start_paused = true)]
async fn a_refusal_answers_those_that_wait_and_nobody_later() {
    let asked = Arc::new(AtomicUsize::new(0));
    let passes = Passes::new(Failing {
        error: NoPass::NoLicence.into(),
        until: Instant::now() + Duration::from_millis(150),
        asked: asked.clone(),
    });
    let track = track("development");
    let get = || passes.header(&track, passes.holder(), None);
    let (a, b, c, d) = tokio::join!(get(), get(), get(), get());
    for answer in [a, b, c, d] {
        assert_eq!(answer, Err(NoPass::NoLicence.into()));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(get().await.is_ok(), "the player got a licence meanwhile");
}

/// Wherever a request waits, a sign-out ends it: with the next account signed
/// in, the source would hand out that account's pass.
#[tokio::test(start_paused = true)]
async fn a_sign_out_ends_every_request_that_waits() {
    let asked = Arc::new(AtomicUsize::new(0));
    let failing = |lasts| Failing {
        error: PassError::RateLimited,
        until: Instant::now() + lasts,
        asked: asked.clone(),
    };
    let track = track("development");
    let ended = Err(NoPass::SignInRequired.into());

    // One asks the portal, and one waits for its answer.
    let passes = Passes::new(failing(Duration::ZERO));
    let (a, b, ()) = tokio::join!(
        passes.header(&track, passes.holder(), None),
        passes.header(&track, passes.holder(), None),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            passes.clear();
        }
    );
    assert_eq!((&a, &b), (&ended, &ended));
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // Nor does a download go on with the next account's passes.
    let last = passes.holder();
    passes.clear();
    assert!(passes.header(&track, passes.holder(), None).await.is_ok());
    assert_eq!(passes.header(&track, last, None).await, ended);

    // One waits for the portal's rate limit to pass.
    let passes = Passes::new(failing(Duration::from_secs(10)));
    assert!(passes.header(&track, passes.holder(), None).await.is_err());
    let before = asked.load(Ordering::SeqCst);
    let (a, ()) = tokio::join!(passes.header(&track, passes.holder(), None), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        passes.clear();
    });
    assert_eq!(a, ended);
    assert_eq!(asked.load(Ordering::SeqCst), before, "nothing was asked");
}
