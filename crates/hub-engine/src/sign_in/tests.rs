use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

use super::*;

const SITE: &str = "http://localhost:5173";

#[derive(Default, Clone)]
struct Memory(Arc<Mutex<Option<Session>>>);

/// The refresh token and the email beside it.
type Session = (String, Option<String>);

impl SessionStore for Memory {
    fn load(&self) -> Result<Option<String>, SignInError> {
        Ok(self.0.lock().unwrap().clone().map(|(refresh, _)| refresh))
    }
    fn save(&self, refresh: &str, email: Option<&str>) -> Result<(), SignInError> {
        *self.0.lock().unwrap() = Some((refresh.into(), email.map(str::to_owned)));
        Ok(())
    }
    fn email(&self) -> Result<Option<String>, SignInError> {
        Ok(self.0.lock().unwrap().clone().and_then(|(_, email)| email))
    }
    fn delete(&self) -> Result<(), SignInError> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

#[derive(Default)]
struct Fake {
    expected: Mutex<Option<(String, String)>>,
    refreshes: AtomicUsize,
    failure: Mutex<Option<SignInError>>,
}

fn pair(n: usize) -> Tokens {
    Tokens {
        access_token: format!("access-{n}"),
        refresh_token: format!("refresh-{n}"),
        expires_in: 3600,
        token_type: "bearer".into(),
        // Only a sign-in names the account.
        email: (n == 0).then(|| "ana@example.org".into()),
    }
}

impl SignIn for Fake {
    fn client_id(&self) -> &str {
        "hub"
    }
    async fn exchange(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> Result<Tokens, SignInError> {
        assert_eq!(code, "accepted");
        assert_eq!(verifier.len(), 43);
        assert_eq!(
            self.expected.lock().unwrap().take(),
            Some((browser::challenge(verifier), redirect.into()))
        );
        Ok(pair(0))
    }
    async fn refresh(&self, token: &str) -> Result<Tokens, SignInError> {
        tokio::task::yield_now().await;
        if let Some(err) = *self.failure.lock().unwrap() {
            return Err(err);
        }
        let n = self.refreshes.fetch_add(1, Ordering::SeqCst);
        assert_eq!(token, pair(n).refresh_token);
        Ok(pair(n + 1))
    }
}

async fn callback(port: u16, state: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET /callback?code=accepted&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

// Only this test uses the three real ports. No browser, account or vault.
#[tokio::test]
async fn browser_handoff_cancel_retry_and_local_sign_out() {
    let memory = Memory::default();
    let events = Arc::new(Mutex::new(Vec::new()));
    let record = events.clone();
    let account = Arc::new_cyclic(|weak: &std::sync::Weak<Account<Fake>>| {
        let weak = weak.clone();
        Account::new(SITE, Fake::default(), Box::new(memory.clone()), move |s| {
            let account = weak.upgrade().unwrap();
            assert!(account.state.try_lock().is_ok());
            assert_eq!(account.status(), Ok(s));
            record.lock().unwrap().push(s)
        })
        .unwrap()
    });
    assert_eq!(account.status(), Ok(Status::SignedOut));
    assert_eq!(
        account.sign_in(|_| Err(SignInError::Browser)).await,
        Err(SignInError::Browser)
    );
    let cancel = account.sign_in(|_| {
        assert_eq!(account.status(), Ok(Status::SigningIn));
        account.cancel();
        Ok(())
    });
    assert_eq!(cancel.await, Err(SignInError::Cancelled));
    let (send, recv) = oneshot::channel();
    let sign_in = account.sign_in(|url| {
        let url = Url::parse(url).unwrap();
        assert_eq!(url.origin().ascii_serialization(), SITE);
        assert_eq!(url.path(), "/hub/sign-in");
        let fields: HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(fields.len(), 7);
        assert_eq!(fields["client_id"], "hub");
        assert_eq!(fields["response_type"], "code");
        assert_eq!(fields["code_challenge_method"], "S256");
        assert_eq!(fields["scope"], "openid email profile");
        assert_eq!(fields["state"].len(), 43);
        let redirect = Url::parse(&fields["redirect_uri"]).unwrap();
        let port = redirect.port().unwrap();
        assert!((47621..=47623).contains(&port));
        assert_eq!(
            redirect.as_str(),
            format!("http://127.0.0.1:{port}/callback")
        );
        *account.provider.expected.lock().unwrap() =
            Some((fields["code_challenge"].to_string(), redirect.to_string()));
        send.send((port, fields["state"].to_string())).unwrap();
        Ok(())
    });
    let browser = async {
        let (port, state) = recv.await.unwrap();
        assert_eq!(account.sign_in(|_| panic!()).await, Err(SignInError::Busy));
        assert!(callback(port, "wrong").await.starts_with("HTTP/1.1 400"));
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let response = tokio::time::timeout(Duration::from_secs(2), callback(port, &state))
            .await
            .unwrap();
        assert!(response.starts_with(&format!(
            "HTTP/1.1 302 Found\r\nLocation: {SITE}/hub/done?result=signed-in\r\n"
        )));
        assert!(!response.contains(&state));
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(sign_in, browser)
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(memory.load().unwrap(), Some(pair(0).refresh_token));
    assert_eq!(
        account.access_token().await.unwrap().expose(),
        pair(0).access_token
    );
    // A refresh doesn't name the account, so the hub keeps what it knew.
    let old = account.access_token().await.unwrap();
    let session = account.session();
    account.access_token_in(session, Some(&old)).await.unwrap();
    assert_eq!(memory.load().unwrap(), Some(pair(1).refresh_token));
    assert_eq!(account.email().unwrap().as_deref(), Some("ana@example.org"));
    account.sign_out().await.unwrap();
    assert_eq!(account.email(), Ok(None));
    assert!(memory.load().unwrap().is_none());
    assert!(matches!(
        account.access_token().await,
        Err(SignInError::SignedOut)
    ));
    assert_eq!(
        *events.lock().unwrap(),
        [
            Status::SigningIn,
            Status::SignedOut,
            Status::SigningIn,
            Status::SignedOut,
            Status::SigningIn,
            Status::SignedIn,
            Status::SignedOut
        ]
    );

    // Leaving the browser open must eventually release the listener.
    tokio::time::pause();
    assert_eq!(
        account.sign_in(|_| Ok(())).await,
        Err(SignInError::TimedOut)
    );
    assert_eq!(account.status(), Ok(Status::SignedOut));
}

#[tokio::test]
async fn restored_session_survives_offline_rotates_once_then_obeys_revocation() {
    let memory = Memory::default();
    memory.save(&pair(0).refresh_token, None).unwrap();
    let account = Account::new(SITE, Fake::default(), Box::new(memory.clone()), |_| {}).unwrap();
    *account.provider.failure.lock().unwrap() = Some(SignInError::Unavailable);
    assert!(matches!(
        account.access_token().await,
        Err(SignInError::Unavailable)
    ));
    assert_eq!(account.status(), Ok(Status::SignedIn));
    *account.provider.failure.lock().unwrap() = None;
    let (a, b) = tokio::join!(account.access_token(), account.access_token());
    assert_eq!(a.unwrap().expose(), b.unwrap().expose());
    assert_eq!(memory.load().unwrap(), Some(pair(1).refresh_token));
    account
        .state
        .lock()
        .unwrap()
        .cached
        .as_mut()
        .unwrap()
        .refresh_at = Instant::now();
    assert_eq!(
        account.access_token().await.unwrap().expose(),
        pair(2).access_token
    );
    let restored = Account::new(SITE, Fake::default(), Box::new(memory.clone()), |_| {}).unwrap();
    *restored.provider.failure.lock().unwrap() = Some(SignInError::Rejected);
    assert!(matches!(
        restored.access_token().await,
        Err(SignInError::SignedOut)
    ));
    assert_eq!(restored.status(), Ok(Status::SignedOut));
    assert!(memory.load().unwrap().is_none());
}

#[tokio::test]
async fn late_refresh_cannot_restore_a_forgotten_session() {
    let memory = Memory::default();
    memory.save(&pair(0).refresh_token, None).unwrap();
    let account = Account::new(SITE, Fake::default(), Box::new(memory), |_| {}).unwrap();
    let (refresh, _) =
        tokio::join!(biased; account.access_token(), async { account.sign_out().await.unwrap() });
    assert!(matches!(refresh, Err(SignInError::SignedOut)));
    assert_eq!(account.provider.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(account.status(), Ok(Status::SignedOut));
}

/// The next account's token is no answer to work begun for the last one.
#[tokio::test]
async fn a_session_gets_no_token_of_the_next_one() {
    let memory = Memory::default();
    memory.save(&pair(0).refresh_token, None).unwrap();
    let account = Account::new(SITE, Fake::default(), Box::new(memory.clone()), |_| {}).unwrap();
    let first = account.session();
    let old = account.access_token_in(first, None).await.unwrap();
    account.sign_out().await.unwrap();
    // As a new sign-in saves it.
    account.save(pair(1)).unwrap();
    for refused in [None, Some(&old)] {
        let token = account.access_token_in(first, refused).await;
        assert!(matches!(token, Err(SignInError::SignedOut)));
    }
    assert_eq!(account.provider.refreshes.load(Ordering::SeqCst), 1);
    let second = account.session();
    let token = account.access_token_in(second, None).await.unwrap();
    assert_eq!(token.expose(), pair(1).access_token);

    // A session that the service ended is over in the same way.
    *account.provider.failure.lock().unwrap() = Some(SignInError::Rejected);
    let ended = account.access_token_in(second, Some(&token)).await;
    assert!(matches!(ended, Err(SignInError::SignedOut)));
    account.save(pair(2)).unwrap();
    let token = account.access_token_in(second, None).await;
    assert!(matches!(token, Err(SignInError::SignedOut)));
}

#[tokio::test]
async fn vault_calls_never_hold_the_account_state_mutex() {
    struct Probe {
        owner: std::sync::Weak<Account<Fake>>,
        memory: Memory,
    }

    impl Probe {
        fn vault(&self) -> &Memory {
            assert!(self.owner.upgrade().unwrap().state.try_lock().is_ok());
            &self.memory
        }
    }

    impl SessionStore for Probe {
        fn load(&self) -> Result<Option<String>, SignInError> {
            self.vault().load()
        }
        fn save(&self, refresh: &str, email: Option<&str>) -> Result<(), SignInError> {
            self.vault().save(refresh, email)
        }
        fn email(&self) -> Result<Option<String>, SignInError> {
            self.vault().email()
        }
        fn delete(&self) -> Result<(), SignInError> {
            self.vault().delete()
        }
    }

    let memory = Memory::default();
    memory.save(&pair(0).refresh_token, None).unwrap();
    let account = Arc::new_cyclic(|owner| {
        let store = Probe {
            owner: owner.clone(),
            memory,
        };
        Account::new(SITE, Fake::default(), Box::new(store), |_| {}).unwrap()
    });
    assert_eq!(account.status(), Ok(Status::SignedIn));
    account.access_token().await.unwrap();
    account.sign_out().await.unwrap();
    assert_eq!(account.status(), Ok(Status::SignedOut));
}
