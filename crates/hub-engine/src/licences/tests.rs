use tokio::net::TcpListener;

use super::*;
use crate::portal_api::testing::{self, Provider};
use crate::sign_in::SessionStore;

const NOW: i64 = 1_800_000_000; // 2027-01-15T08:00:00Z

async fn portal(session: Option<&str>) -> (TcpListener, Portal<Provider>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let account = testing::account(Provider::default(), session);
    (listener, Portal::new(&api, "public-key", account).unwrap())
}

async fn list(replies: &[&str]) -> (Result<Vec<Licence>, SignInError>, Vec<String>) {
    let (listener, portal) = portal(Some("refresh-0")).await;
    tokio::join!(portal.list(), testing::serve(&listener, replies))
}

fn key() -> LicenceKey {
    LicenceKey::parse(&format!("bm_lic_{}", "0f".repeat(32))).unwrap()
}

async fn redeem(replies: &[&str]) -> (Result<String, RedeemError>, Vec<String>) {
    let (listener, portal) = portal(Some("refresh-0")).await;
    let key = key();
    tokio::join!(portal.redeem(&key), testing::serve(&listener, replies))
}

#[tokio::test]
async fn it_reads_the_portals_list() {
    let row = r#"200 OK|[
        {"product_id":"medsim","expires_at":"2027-01-15T08:00:00.5+00:00","revoked_at":null,"includes_development":true},
        {"product_id":"other","expires_at":null,"revoked_at":"2026-12-30T10:00:00+00:00","includes_development":false}]"#;
    let (licences, seen) = list(&[row]).await;
    let licences = licences.unwrap();
    assert_eq!(
        licences,
        [
            Licence {
                product: "medsim".into(),
                development: true,
                ends_at: Some(NOW),
                revoked: false,
            },
            Licence {
                product: "other".into(),
                development: false,
                ends_at: None,
                revoked: true,
            },
        ]
    );
    assert!(licences[0].is_current(NOW - 1));
    assert!(!licences[0].is_current(NOW));
    assert!(!licences[1].is_current(NOW));
    let request = seen[0].to_ascii_lowercase();
    assert!(request.starts_with(
        "get /rest/v1/my_licences?select=product_id,expires_at,revoked_at,includes_development http/1.1\r\n"
    ));
    assert!(request.contains("apikey: public-key\r\n"));
    assert!(request.contains("authorization: bearer token-1\r\n"));
}

/// An ended session sees an empty list, so "no licence" takes a second
/// answer with a new token.
#[tokio::test]
async fn no_licence_is_believed_only_from_a_live_session() {
    let row = r#"200 OK|[{"product_id":"medsim","expires_at":null,"revoked_at":null,"includes_development":false}]"#;
    let (licences, seen) = list(&["200 OK|[]", row]).await;
    assert_eq!(licences.unwrap().len(), 1);
    assert!(seen[0].contains("token-1") && seen[1].contains("token-2"));
    assert_eq!(list(&["200 OK|[]", "200 OK|[]"]).await.0, Ok(Vec::new()));

    let (listener, _) = portal(None).await;
    let api = format!("http://{}", listener.local_addr().unwrap());
    let account = testing::account(Provider::default(), Some("refresh-0"));
    account.access_token().await.unwrap();
    // The next refresh is refused: the player signed out everywhere.
    account
        .provider_for_test()
        .fails
        .lock()
        .unwrap()
        .replace(SignInError::Rejected);
    let portal = Portal::new(&api, "public-key", account.clone()).unwrap();
    let (licences, _) = tokio::join!(portal.list(), testing::serve(&listener, &["200 OK|[]"]));
    assert_eq!(licences, Err(SignInError::SignedOut));
    assert_eq!(
        account.status(),
        Ok(crate::sign_in::Status::SignedOut),
        "and the hub says so"
    );
}

#[tokio::test]
async fn an_answer_that_isnt_a_list_changes_nothing() {
    for reply in [
        "500 Internal Server Error|",
        "307 Temporary Redirect|",
        "200 OK|{}",
        r#"200 OK|[{"product_id":"medsim"}]"#,
        r#"200 OK|[{"product_id":"medsim","expires_at":"soon","revoked_at":null,"includes_development":true}]"#,
    ] {
        assert_eq!(list(&[reply]).await.0, Err(SignInError::Unavailable));
    }
    assert_eq!(list(&["hang up|"]).await.0, Err(SignInError::Offline));
}

#[test]
fn a_key_is_checked_before_it_is_sent() {
    let hex = "0123456789abcdef".repeat(4);
    for good in [
        format!("bm_lic_{hex}"),
        format!("  BM_LIC_{}\r\n", hex.to_uppercase()),
    ] {
        assert_eq!(LicenceKey::parse(&good).unwrap().0, format!("bm_lic_{hex}"));
    }
    for bad in [
        String::new(),
        hex.clone(),
        format!("bm_lic_{}", &hex[1..]),
        format!("bm_lic_{hex}0"),
        format!("bm_lic_{}g", &hex[1..]),
        format!("bmhub_tk_{hex}"),
    ] {
        assert!(LicenceKey::parse(&bad).is_none(), "{bad}");
    }
}

#[tokio::test]
async fn a_key_adds_its_licence_or_says_why_not() {
    let (product, seen) = redeem(&[r#"200 OK|{"product_id":"medsim"}"#]).await;
    assert_eq!(product.unwrap(), "medsim");
    let (head, body) = seen[0].split_once("\r\n\r\n").unwrap();
    // In the body only: addresses end up in logs.
    assert!(head.starts_with("POST /rest/v1/rpc/redeem_licence_key HTTP/1.1\r\n"));
    assert!(!head.contains("bm_lic_"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(body).unwrap(),
        serde_json::json!({ "licence_key": key().0 })
    );
    for (reply, error) in [
        (
            r#"200 OK|{"error":"invalid_or_unavailable"}"#,
            RedeemError::Refused,
        ),
        (
            r#"200 OK|{"error":"active_licence"}"#,
            RedeemError::ActiveLicence,
        ),
        (
            r#"200 OK|{"error":"rate_limited"}"#,
            RedeemError::RateLimited,
        ),
        (r#"200 OK|{"error":"new"}"#, RedeemError::Unavailable),
        ("200 OK|", RedeemError::Unavailable),
        ("429 Too Many Requests|", RedeemError::RateLimited),
        ("500 Internal Server Error|", RedeemError::Unavailable),
        // Never sent again: the portal may have taken the key.
        ("hang up|", RedeemError::Offline),
    ] {
        let (outcome, seen) = redeem(&[reply]).await;
        assert_eq!(outcome, Err(error), "{reply}");
        assert_eq!(seen.len(), 1);
    }
    let refused = r#"403 Forbidden|{"code":"42501","message":"Sign in required"}"#;
    let (outcome, seen) = redeem(&[refused, r#"200 OK|{"product_id":"medsim"}"#]).await;
    assert!(outcome.is_ok());
    assert!(seen[1].contains("token-2"));
}

/// The player signs out and someone else signs in while the key is on its way.
/// Sent again, it would add the licence to the wrong account.
#[tokio::test]
async fn a_key_is_never_sent_again_for_another_account() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let (account, store) = testing::account_in(Provider::default(), Some("refresh-0"), None);
    let portal = Portal::new(&api, "public-key", account.clone()).unwrap();
    let key = key();
    let (outcome, seen) = tokio::join!(portal.redeem(&key), async {
        let reply = async {
            account.sign_out().await.unwrap();
            store.save(&testing::saved("refresh-of-another")).unwrap();
            "401 Unauthorized|{}"
        };
        testing::serve_after(&listener, reply).await
    });
    assert_eq!(outcome, Err(RedeemError::SignedOut));
    // `serve_after` also saw that nothing else was sent.
    assert!(seen.contains("token-1"));
    let given = *account.provider_for_test().given.lock().unwrap();
    assert_eq!(given, 1, "no token was even asked for");
}
