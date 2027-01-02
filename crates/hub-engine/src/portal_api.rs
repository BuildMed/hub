//! Requests to the portal's API for the signed-in account.

use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use reqwest::{Client, StatusCode, Url};

use crate::net::{self, http_client};
use crate::sign_in::{AccessToken, SignInError, origin};

/// The portal's API: its bare origin and publishable key, as
/// [`crate::sign_in::Supabase::new`] takes them.
pub(crate) struct Api {
    client: Client,
    origin: Url,
    key: HeaderValue,
}

/// The body is `None` if it was longer than the caller allows.
pub(crate) type Answer = (StatusCode, Option<Vec<u8>>);

/// What came back, with how long the portal asks to be left alone.
pub(crate) struct Reply {
    pub(crate) status: StatusCode,
    /// `None` if it was longer than the caller allows.
    pub(crate) body: Option<Vec<u8>>,
    /// Only the form in seconds (RFC 9110, section 10.2.3). A date would need
    /// this PC's clock to be right.
    pub(crate) retry_after: Option<Duration>,
}

impl Api {
    pub(crate) fn new(api: &str, key: &str) -> Result<Self, SignInError> {
        let origin = origin(api)?;
        if key.trim().is_empty() {
            return Err(SignInError::NotConfigured);
        }
        let mut key = HeaderValue::from_str(key).map_err(|_| SignInError::NotConfigured)?;
        key.set_sensitive(true);
        Ok(Self {
            client: http_client(&origin).map_err(|_| SignInError::Unavailable)?,
            origin,
            key,
        })
    }

    /// GETs `path` (with its query), or POSTs `body` to it as JSON.
    pub(crate) async fn send(
        &self,
        path: &str,
        body: Option<String>,
        token: &AccessToken,
        timeout: Duration,
        max_reply: usize,
    ) -> Result<Answer, net::Failure> {
        let reply = self.request(path, body, token, timeout, max_reply).await?;
        Ok((reply.status, reply.body))
    }

    pub(crate) async fn request(
        &self,
        path: &str,
        body: Option<String>,
        token: &AccessToken,
        timeout: Duration,
        max_reply: usize,
    ) -> Result<Reply, net::Failure> {
        let url = self.origin.join(path).expect("a constant path");
        let request = match body {
            None => self.client.get(url),
            Some(body) => self
                .client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .body(body),
        };
        let mut response = request
            .header("apikey", self.key.clone())
            // Marked sensitive by reqwest.
            .bearer_auth(token.expose())
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| net::failure(&e))?;
        let retry_after = response.headers().get(RETRY_AFTER);
        let mut reply = Reply {
            status: response.status(),
            body: None,
            retry_after: retry_after
                .and_then(|value| value.to_str().ok()?.parse().ok())
                .map(Duration::from_secs),
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| net::failure(&e))? {
            if bytes.len() + chunk.len() > max_reply {
                return Ok(reply);
            }
            bytes.extend_from_slice(&chunk);
        }
        reply.body = Some(bytes);
        Ok(reply)
    }
}

/// A signed-in account and a portal to test against.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::sign_in::{Account, AccountId, Saved, SessionStore, SignIn, Tokens, UserLock};

    #[derive(Clone)]
    pub(crate) struct Memory(Arc<Mutex<Option<Saved>>>);

    impl SessionStore for Memory {
        fn load(&self) -> Result<Option<Saved>, SignInError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn save(&self, session: &Saved) -> Result<(), SignInError> {
            *self.0.lock().unwrap() = Some(session.clone());
            Ok(())
        }
        fn delete(&self) -> Result<(), SignInError> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    pub(crate) fn who(name: &str) -> AccountId {
        AccountId::new("https://accounts.example", name)
    }

    /// Ana's, unless a test says otherwise.
    pub(crate) fn saved(refresh: &str) -> Saved {
        Saved {
            refresh: refresh.into(),
            email: None,
            account: Some(who("ana")),
        }
    }

    /// Gives `token-1`, then `token-2` and so on, or fails.
    #[derive(Default)]
    pub(crate) struct Provider {
        pub(crate) given: Mutex<usize>,
        pub(crate) fails: Mutex<Option<SignInError>>,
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
            match *self.fails.lock().unwrap() {
                Some(e) => Err(e),
                None => Ok(Tokens {
                    access_token: format!("token-{given}"),
                    refresh_token: format!("refresh-{given}"),
                    expires_in: 3600,
                    token_type: "bearer".into(),
                    email: None,
                    account: None,
                }),
            }
        }
    }

    pub(crate) fn account(provider: Provider, session: Option<&str>) -> Arc<Account<Provider>> {
        account_in(provider, session, None).0
    }

    /// The same, and where its session is kept.
    pub(crate) fn account_in(
        provider: Provider,
        session: Option<&str>,
        lock: Option<UserLock>,
    ) -> (Arc<Account<Provider>>, Memory) {
        let store = Memory(Arc::new(Mutex::new(session.map(saved))));
        let kept = Box::new(store.clone());
        let account = Account::new("http://localhost:5173", provider, kept, |_| ()).unwrap();
        let account = match lock {
            Some(lock) => account.with_lock(lock),
            None => account,
        };
        (Arc::new(account), store)
    }

    /// Gives `replies` (`status|body`) in turn and returns the requests.
    pub(crate) async fn serve(listener: &TcpListener, replies: &[&str]) -> Vec<String> {
        let mut seen = Vec::new();
        for reply in replies {
            seen.push(answer(listener, async { *reply }).await);
        }
        none_follows(listener).await;
        seen
    }

    /// Takes one request, gives the reply that `reply` comes to, and returns
    /// the request.
    pub(crate) async fn serve_after(
        listener: &TcpListener,
        reply: impl Future<Output = &str>,
    ) -> String {
        let seen = answer(listener, reply).await;
        none_follows(listener).await;
        seen
    }

    /// One request too many would find nobody, and be counted here.
    async fn none_follows(listener: &TcpListener) {
        let more = tokio::time::timeout(Duration::from_millis(1500), listener.accept());
        assert!(more.await.is_err(), "another request");
    }

    async fn answer(listener: &TcpListener, reply: impl Future<Output = &str>) -> String {
        let next = tokio::time::timeout(Duration::from_secs(10), listener.accept());
        let (mut stream, _) = next.await.expect("one more request").unwrap();
        let mut got = Vec::new();
        let mut buffer = [0; 4096];
        // A body is JSON, so its last byte is the closing brace.
        let whole = |got: &[u8]| {
            let end: &[u8] = if got.starts_with(b"GET") {
                b"\r\n\r\n"
            } else {
                b"}"
            };
            got.ends_with(end)
        };
        while !whole(&got) {
            let n = stream.read(&mut buffer).await.unwrap();
            got.extend_from_slice(&buffer[..n]);
        }
        let (status, body) = reply.await.split_once('|').unwrap();
        if status != "hang up" {
            let head = format!(
                "HTTP/1.1 {status}\r\nLocation: /elsewhere\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n",
                body.len()
            );
            stream.write_all((head + body).as_bytes()).await.unwrap();
        }
        String::from_utf8(got).unwrap()
    }
}
