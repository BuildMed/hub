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
) -> (Result<String, SourceError>, Vec<String>) {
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
    for (reply, expected) in [
        (
            r#"403 Forbidden|{"error":"no_licence"}"#,
            Some(NoPass::NoLicence),
        ),
        (
            r#"403 Forbidden|{"error":"development_not_included"}"#,
            Some(NoPass::DevelopmentNotIncluded),
        ),
        (r#"429 Too Many Requests|{"error":"rate_limited"}"#, None),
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
                matches!(pass, Err(SourceError::Unavailable(_))),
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
    fn issue<'a>(&'a self, _: &'a Track) -> Asked<'a, DownloadPass, SourceError> {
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
        passes.header(track, refused).await.unwrap()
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
