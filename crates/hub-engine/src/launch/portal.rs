//! Launch passes from the portal, for the signed-in account.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use tokio::time::Instant;

use super::pass::{LaunchPass, PassIssuer, PassRequest, Refusal};
use crate::net::{self, http_client};
use crate::sign_in::{AccessToken, Account, SignIn, SignInError, Status, origin};

const PATH: &str = "/functions/v1/launch-pass";
/// The longest one request may take, so that a second try still fits.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The wait before the one retry.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// More than any reply that makes sense.
const MAX_REPLY: usize = 4096;

/// Asks the portal, with the account's access token.
pub struct Portal<P> {
    account: Arc<Account<P>>,
    client: Client,
    endpoint: Url,
    key: HeaderValue,
}

/// What one request came to, short of a pass.
enum Attempt {
    Refused(Refusal),
    /// The access token wasn't accepted.
    TokenRefused,
    /// Nothing wrong with the request: a second try may work.
    TryAgain(Refusal),
}

/// Exactly one of the two fields.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reply {
    Pass(String),
    Error(String),
}

impl From<SignInError> for Refusal {
    fn from(e: SignInError) -> Self {
        match e {
            SignInError::SignedOut | SignInError::Rejected => Self::SignInRequired,
            SignInError::Offline => Self::Offline,
            SignInError::ClockWrong => Self::ClockWrong,
            _ => Self::Unavailable,
        }
    }
}

impl From<net::Failure> for Refusal {
    fn from(e: net::Failure) -> Self {
        match e {
            net::Failure::Offline => Self::Offline,
            net::Failure::ClockWrong => Self::ClockWrong,
        }
    }
}

impl<P: SignIn> Portal<P> {
    /// `api` is the bare origin of the portal's API and `key` its publishable
    /// key, as [`crate::sign_in::Supabase::new`] takes them.
    pub fn new(api: &str, key: &str, account: Arc<Account<P>>) -> Result<Self, SignInError> {
        let mut endpoint = origin(api)?;
        if key.trim().is_empty() {
            return Err(SignInError::NotConfigured);
        }
        endpoint.set_path(PATH);
        let mut key = HeaderValue::from_str(key).map_err(|_| SignInError::NotConfigured)?;
        key.set_sensitive(true);
        Ok(Self {
            account,
            client: http_client(&endpoint).map_err(|_| SignInError::Unavailable)?,
            endpoint,
            key,
        })
    }

    async fn pass(&self, request: &PassRequest, deadline: Instant) -> Result<LaunchPass, Refusal> {
        let mut refused: Option<AccessToken> = None;
        let mut retried = false;
        loop {
            let token = match &refused {
                None => self.account.access_token().await,
                Some(old) => self.account.access_token_after(old).await,
            };
            let attempt = match token {
                Ok(token) => match self.request(request, &token, deadline).await {
                    Ok(pass) => return Ok(pass),
                    // One new token. A second refusal means the session is over.
                    Err(Attempt::TokenRefused) if refused.is_none() => {
                        refused = Some(token);
                        continue;
                    }
                    Err(attempt) => attempt,
                },
                Err(e @ SignInError::Offline) => Attempt::TryAgain(e.into()),
                Err(e) => return Err(e.into()),
            };
            match attempt {
                Attempt::Refused(refusal) => return Err(refusal),
                Attempt::TokenRefused => return Err(Refusal::SignInRequired),
                Attempt::TryAgain(refusal) => {
                    if retried || Instant::now() + RETRY_AFTER >= deadline {
                        return Err(refusal);
                    }
                    retried = true;
                    tokio::time::sleep(RETRY_AFTER).await;
                }
            }
        }
    }

    async fn request(
        &self,
        request: &PassRequest,
        token: &AccessToken,
        deadline: Instant,
    ) -> Result<LaunchPass, Attempt> {
        let body = serde_json::json!({
            "product": request.product.as_str(),
            "track": request.track,
            "nonce": request.nonce.as_str(),
        })
        .to_string();
        let left = deadline.saturating_duration_since(Instant::now());
        let failed = |e: reqwest::Error| match net::failure(&e) {
            // A second try finds the same certificate and the same clock.
            net::Failure::ClockWrong => Attempt::Refused(Refusal::ClockWrong),
            e => Attempt::TryAgain(e.into()),
        };
        let mut response = self
            .client
            .post(self.endpoint.clone())
            .header("apikey", self.key.clone())
            .header(CONTENT_TYPE, "application/json")
            // Marked sensitive by reqwest.
            .bearer_auth(token.expose())
            .timeout(REQUEST_TIMEOUT.min(left))
            .body(body)
            .send()
            .await
            .map_err(failed)?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if bytes.len() + chunk.len() > MAX_REPLY {
                return Err(Attempt::Refused(Refusal::Unavailable));
            }
            bytes.extend_from_slice(&chunk);
        }
        let reply = serde_json::from_slice(&bytes).ok();
        match (status, reply) {
            (StatusCode::OK, Some(Reply::Pass(pass))) => {
                LaunchPass::parse(pass).ok_or(Attempt::Refused(Refusal::Unavailable))
            }
            (StatusCode::OK, _) => Err(Attempt::Refused(Refusal::Unavailable)),
            (StatusCode::UNAUTHORIZED, _) => Err(Attempt::TokenRefused),
            (StatusCode::SERVICE_UNAVAILABLE, _) => Err(Attempt::TryAgain(Refusal::Unavailable)),
            // The platform in front of the portal can answer too, without
            // the JSON: then the status alone says what it is.
            (status, reply) => Err(Attempt::Refused(
                match reply {
                    Some(Reply::Error(error)) => Refusal::from_portal(&error),
                    _ => None,
                }
                .unwrap_or(match status {
                    StatusCode::TOO_MANY_REQUESTS => Refusal::RateLimited,
                    _ => Refusal::Unavailable,
                }),
            )),
        }
    }
}

impl<P: SignIn> PassIssuer for Portal<P> {
    fn signed_in(&self) -> bool {
        // A vault that can't be read is for the request to report.
        !matches!(
            self.account.status(),
            Ok(Status::SignedOut | Status::SigningIn)
        )
    }

    fn issue<'a>(
        &'a self,
        request: &'a PassRequest,
        deadline: Instant,
    ) -> Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>> {
        Box::pin(self.pass(request, deadline))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::id::ProductId;
    use crate::launch::pass::Nonce;
    use crate::sign_in::{SessionStore, Tokens};

    const NONCE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    struct Memory(Mutex<Option<String>>);

    impl SessionStore for Memory {
        fn load(&self) -> Result<Option<String>, SignInError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, refresh: &str) -> Result<(), SignInError> {
            *self.0.lock().unwrap() = Some(refresh.into());
            Ok(())
        }
        fn delete(&self) -> Result<(), SignInError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    /// Gives `token-1`, then `token-2` and so on, or fails.
    #[derive(Default)]
    struct Provider {
        given: Mutex<usize>,
        fails: Option<SignInError>,
    }

    impl SignIn for Provider {
        fn client_id(&self) -> &str {
            "hub"
        }
        async fn exchange(&self, _: &str, _: &str, _: &str) -> Result<Tokens, SignInError> {
            unreachable!()
        }
        async fn refresh(&self, _: &str) -> Result<Tokens, SignInError> {
            let mut given = self.given.lock().unwrap();
            *given += 1;
            match self.fails {
                Some(e) => Err(e),
                None => Ok(Tokens {
                    access_token: format!("token-{given}"),
                    refresh_token: format!("refresh-{given}"),
                    expires_in: 3600,
                    token_type: "bearer".into(),
                }),
            }
        }
    }

    fn portal(api: &str, provider: Provider, session: Option<&str>) -> Portal<Provider> {
        let store = Memory(Mutex::new(session.map(str::to_owned)));
        let account =
            Account::new("http://localhost:5173", provider, Box::new(store), |_| ()).unwrap();
        Portal::new(api, "public-key", Arc::new(account)).unwrap()
    }

    fn request() -> PassRequest {
        PassRequest {
            product: ProductId::parse("medsim").unwrap(),
            track: "development/windows-x86_64".into(),
            nonce: Nonce::parse(NONCE).unwrap(),
        }
    }

    /// Asks a portal that gives `replies` in turn, and returns the outcome
    /// with the requests it got.
    async fn ask_with(
        provider: Provider,
        replies: &[&str],
    ) -> (Result<String, Refusal>, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let portal = portal(&api, provider, Some("refresh-0"));
        let seen = Mutex::new(Vec::new());
        let serve = async {
            for reply in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut got = Vec::new();
                let mut buffer = [0; 4096];
                // The body is JSON, so the last byte is its closing brace.
                while !got.ends_with(b"}") {
                    let n = stream.read(&mut buffer).await.unwrap();
                    got.extend_from_slice(&buffer[..n]);
                }
                seen.lock().unwrap().push(String::from_utf8(got).unwrap());
                let (status, body) = reply.split_once('|').unwrap();
                if status != "hang up" {
                    let head = format!(
                        "HTTP/1.1 {status}\r\nLocation: /elsewhere\r\nConnection: close\r\n\
                         Content-Length: {}\r\n\r\n",
                        body.len()
                    );
                    stream.write_all((head + body).as_bytes()).await.unwrap();
                }
            }
            // One request too many would find nobody, and be counted here.
            let more = tokio::time::timeout(Duration::from_millis(1500), listener.accept());
            assert!(more.await.is_err(), "another request");
        };
        let request = request();
        let deadline = Instant::now() + Duration::from_secs(30);
        let (outcome, ()) = tokio::join!(portal.issue(&request, deadline), serve);
        (
            outcome.map(|pass| pass.expose_for_test().to_owned()),
            seen.into_inner().unwrap(),
        )
    }

    async fn ask(replies: &[&str]) -> (Result<String, Refusal>, Vec<String>) {
        ask_with(Provider::default(), replies).await
    }

    #[tokio::test]
    async fn it_sends_exactly_what_the_portal_expects() {
        let (outcome, seen) = ask(&[r#"200 OK|{"pass":"aa.bb.cc"}"#]).await;
        assert_eq!(outcome.unwrap(), "aa.bb.cc");
        let (head, body) = seen[0].split_once("\r\n\r\n").unwrap();
        let head = head.to_ascii_lowercase();
        assert!(head.starts_with("post /functions/v1/launch-pass http/1.1\r\n"));
        for header in [
            "apikey: public-key",
            "authorization: bearer token-1",
            "content-type: application/json",
        ] {
            assert!(head.lines().any(|l| l == header), "{header} in {head}");
        }
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({
                "product": "medsim", "track": "development/windows-x86_64", "nonce": NONCE,
            })
        );
        assert!(body.len() <= 512);
    }

    #[tokio::test]
    async fn refusals_are_final_and_keep_the_portals_reason() {
        for (reply, refusal) in [
            (
                r#"403 Forbidden|{"error":"no_licence"}"#,
                Refusal::NoLicence,
            ),
            (
                r#"403 Forbidden|{"error":"development_not_included"}"#,
                Refusal::DevelopmentNotIncluded,
            ),
            (
                r#"429 Too Many Requests|{"error":"rate_limited"}"#,
                Refusal::RateLimited,
            ),
            ("429 Too Many Requests|slow down", Refusal::RateLimited),
            (
                r#"400 Bad Request|{"error":"invalid_request"}"#,
                Refusal::Other("invalid_request".into()),
            ),
            // Not the portal's own answers.
            ("403 Forbidden|<html>", Refusal::Unavailable),
            ("500 Internal Server Error|", Refusal::Unavailable),
            ("307 Temporary Redirect|", Refusal::Unavailable),
            (
                r#"403 Forbidden|{"error":"No Licence\n"}"#,
                Refusal::Unavailable,
            ),
            ("200 OK|", Refusal::Unavailable),
            (
                r#"200 OK|{"pass":"aa.bb.cc\nrefused x"}"#,
                Refusal::Unavailable,
            ),
            (
                r#"200 OK|{"pass":"aa.bb.cc","error":"no_licence"}"#,
                Refusal::Unavailable,
            ),
            (r#"200 OK|{"error":"no_licence"}"#, Refusal::Unavailable),
            (r#"403 Forbidden|{"pass":"aa.bb.cc"}"#, Refusal::Unavailable),
        ] {
            let (outcome, seen) = ask(&[reply]).await;
            assert_eq!(outcome, Err(refusal), "{reply}");
            assert_eq!(seen.len(), 1);
        }
        let long = format!(r#"200 OK|{{"pass":"{}"}}"#, "a".repeat(2 * MAX_REPLY));
        assert_eq!(ask(&[&long]).await.0, Err(Refusal::Unavailable));
    }

    #[tokio::test]
    async fn a_dropped_connection_or_a_503_is_tried_once_more() {
        let good = r#"200 OK|{"pass":"aa.bb.cc"}"#;
        let busy = r#"503 Service Unavailable|{"error":"unavailable"}"#;
        for first in ["hang up|", busy] {
            let (outcome, seen) = ask(&[first, good]).await;
            assert_eq!(outcome.unwrap(), "aa.bb.cc");
            assert_eq!(seen[0], seen[1], "the same nonce");
        }
        assert_eq!(ask(&[busy, busy]).await.0, Err(Refusal::Unavailable));
        assert_eq!(
            ask(&["hang up|", "hang up|"]).await.0,
            Err(Refusal::Offline)
        );
        // One retry in all, whatever went wrong.
        assert_eq!(ask(&[busy, "hang up|"]).await.0, Err(Refusal::Offline));
    }

    #[tokio::test]
    async fn a_refused_token_is_refreshed_once() {
        let refused = r#"401 Unauthorized|{"error":"sign_in_required"}"#;
        let (outcome, seen) = ask(&[refused, r#"200 OK|{"pass":"aa.bb.cc"}"#]).await;
        assert_eq!(outcome.unwrap(), "aa.bb.cc");
        assert!(seen[0].contains("token-1") && seen[1].contains("token-2"));
        let (outcome, seen) = ask(&[refused, refused]).await;
        assert_eq!(outcome, Err(Refusal::SignInRequired));
        assert_eq!(seen.len(), 2);
    }

    #[tokio::test]
    async fn a_session_that_cant_be_refreshed_asks_the_portal_nothing() {
        for (fails, refusal, tries) in [
            (SignInError::Rejected, Refusal::SignInRequired, 1),
            (SignInError::ClockWrong, Refusal::ClockWrong, 1),
            (SignInError::Unavailable, Refusal::Unavailable, 1),
            (SignInError::Offline, Refusal::Offline, 2),
        ] {
            let portal = portal(
                "http://127.0.0.1:9",
                Provider {
                    fails: Some(fails),
                    ..Provider::default()
                },
                Some("refresh-0"),
            );
            let deadline = Instant::now() + Duration::from_secs(30);
            let outcome = portal.issue(&request(), deadline).await;
            assert_eq!(outcome.err(), Some(refusal));
            assert_eq!(
                *portal.account.provider_for_test().given.lock().unwrap(),
                tries
            );
        }
    }

    #[tokio::test]
    async fn no_retry_starts_after_the_deadline() {
        let portal = portal("http://127.0.0.1:9", Provider::default(), Some("refresh-0"));
        let started = Instant::now();
        let deadline = started + Duration::from_millis(500);
        let outcome = portal.issue(&request(), deadline).await;
        assert_eq!(outcome.err(), Some(Refusal::Offline));
        assert!(started.elapsed() < RETRY_AFTER);
    }

    #[tokio::test]
    async fn it_says_whether_anybody_is_signed_in() {
        let api = "https://example.org";
        assert!(portal(api, Provider::default(), Some("refresh-0")).signed_in());
        assert!(!portal(api, Provider::default(), None).signed_in());
    }
}
