//! Browser sign-in and the per-player session (#87). Product launch never
//! waits for a refresh. Only online requests need an access token.
mod browser;
mod provider;
mod store;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{Semaphore, oneshot};
use url::Url;

pub use provider::{SignIn, Supabase, Tokens};
pub use store::SessionStore;

/// Require a bare origin for both halves of the flow. Only the local
/// development stack may use cleartext HTTP.
pub(crate) fn origin(raw: &str) -> Result<Url, SignInError> {
    let url = Url::parse(raw).map_err(|_| SignInError::NotConfigured)?;
    let safe = url.scheme() == "https" || (url.scheme() == "http" && crate::net::is_loopback(&url));
    if !safe || url.origin().ascii_serialization() != raw.strip_suffix('/').unwrap_or(raw) {
        return Err(SignInError::NotConfigured);
    }
    Ok(url)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    SignedOut,
    SigningIn,
    SignedIn,
}

/// Closed set of IPC errors. No URLs, credentials or upstream messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SignInError {
    NotConfigured,
    PortsBusy,
    Browser,
    TimedOut,
    Cancelled,
    Busy,
    Rejected,
    /// The account service can't be reached.
    Offline,
    /// It can, but its certificate's dates don't fit this PC's clock.
    ClockWrong,
    /// It gave no usable answer.
    Unavailable,
    Store,
    SignedOut,
}

/// For the account API only. Never pass this to the webview or the download Worker.
#[derive(Clone)]
pub struct AccessToken(String);

impl AccessToken {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// One account's time on this PC, from its sign-in to its sign-out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session(u64);

struct Cached {
    access: AccessToken,
    refresh_at: Instant,
    credential: blake3::Hash,
}

#[derive(Default)]
struct State {
    pending: Option<oneshot::Sender<()>>,
    cached: Option<Cached>,
    /// How many sessions have ended.
    ended: u64,
}

impl State {
    fn end_session(&mut self) {
        self.cached = None;
        self.ended += 1;
    }

    // Removing the sender and signalling its receiver must be atomic with
    // respect to the completion check, even if a new attempt starts at once.
    fn cancel_pending(&mut self) -> bool {
        let Some(tx) = self.pending.take() else {
            return false;
        };
        let _ = tx.send(());
        true
    }
}

pub struct Account<P> {
    site: Url,
    provider: P,
    store: Box<dyn SessionStore>,
    changed: Box<dyn Fn(Status) + Send + Sync>,
    // Never call the vault or the event sink while holding this mutex.
    state: Mutex<State>,
    // One writer may commit a session change at a time. Status reads
    // don't queue behind a writer. Network calls never occupy this slot.
    writer: Semaphore,
    // Only one caller can spend a rotating refresh token. This lock never
    // blocks status or sign-out, even when the network is down.
    refresh: tokio::sync::Mutex<()>,
}

impl<P: SignIn> Account<P> {
    pub fn new(
        site: &str,
        provider: P,
        store: Box<dyn SessionStore>,
        changed: impl Fn(Status) + Send + Sync + 'static,
    ) -> Result<Self, SignInError> {
        Ok(Self {
            site: origin(site)?,
            provider,
            store,
            changed: Box::new(changed),
            state: Mutex::default(),
            writer: Semaphore::new(1),
            refresh: tokio::sync::Mutex::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn provider_for_test(&self) -> &P {
        &self.provider
    }

    pub fn status(&self) -> Result<Status, SignInError> {
        let pending = self
            .state
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .is_some_and(|tx| !tx.is_closed());
        if pending {
            Ok(Status::SigningIn)
        } else if self.store.load()?.is_some() {
            Ok(Status::SignedIn)
        } else {
            Ok(Status::SignedOut)
        }
    }

    /// The signed-in account's address, for display. `None` if this PC's
    /// session is older than the hub's keeping of it.
    pub fn email(&self) -> Result<Option<String>, SignInError> {
        self.store.email()
    }

    pub async fn sign_in(
        &self,
        open: impl FnOnce(&str) -> Result<(), SignInError>,
    ) -> Result<(), SignInError> {
        let (tx, mut cancel) = oneshot::channel();
        {
            let _writer = self.writer.acquire().await.unwrap();
            if self.status()? != Status::SignedOut {
                return Err(SignInError::Busy);
            }
            self.state.lock().unwrap().pending = Some(tx);
        }
        (self.changed)(Status::SigningIn);

        let mut tab = None;
        let result = tokio::select! {
            biased;
            _ = &mut cancel => None,
            result = async {
                let callback = browser::authorize(&self.site, self.provider.client_id(), open).await?;
                tab = Some(callback.stream);
                self.provider.exchange(&callback.code?, &callback.verifier, &callback.redirect).await
            } => Some(result),
        };
        let outcome = if let Some(result) = result {
            let writer = self.writer.acquire().await.unwrap();
            // Claim only this attempt. A cancellation or sign-out during
            // the exchange may have already made room for a newer one.
            let cancelled = {
                let mut state = self.state.lock().unwrap();
                if cancel.try_recv().is_ok() {
                    true
                } else {
                    state.pending = None;
                    false
                }
            };
            if cancelled {
                Err(SignInError::Cancelled)
            } else {
                let saved = result.and_then(|tokens| self.save(tokens).map(drop));
                drop(writer);
                (self.changed)(if saved.is_ok() {
                    Status::SignedIn
                } else {
                    Status::SignedOut
                });
                saved
            }
        } else {
            Err(SignInError::Cancelled)
        };
        if let Some(stream) = tab {
            browser::finish(&self.site, stream, &outcome).await;
        }
        outcome
    }

    pub fn cancel(&self) {
        let cancelled = self.state.lock().unwrap().cancel_pending();
        if cancelled {
            (self.changed)(Status::SignedOut);
        }
    }

    /// Local only. Server revocation is "Sign out everywhere" on the account site.
    pub async fn sign_out(&self) -> Result<(), SignInError> {
        {
            let _writer = self.writer.acquire().await.unwrap();
            self.store.delete()?;
            let mut state = self.state.lock().unwrap();
            state.end_session();
            state.cancel_pending();
        }
        (self.changed)(Status::SignedOut);
        Ok(())
    }

    /// Reuse the in-memory bearer until one minute before expiry. A temporary
    /// failure leaves the last session intact for offline play and later retry.
    pub async fn access_token(&self) -> Result<AccessToken, SignInError> {
        self.access_token_in(self.session(), None).await
    }

    /// The session to ask for with [`Self::access_token_in`].
    pub fn session(&self) -> Session {
        Session(self.state.lock().unwrap().ended)
    }

    /// A token for `session` only, so that work begun for one account never
    /// goes on as the next one. `refused` is a token that a service has
    /// refused: never that one again. One another caller has fetched since is
    /// used.
    pub async fn access_token_in(
        &self,
        session: Session,
        refused: Option<&AccessToken>,
    ) -> Result<AccessToken, SignInError> {
        let refresh = self.refresh.lock().await;
        let credential = self.store.load()?.ok_or(SignInError::SignedOut)?;
        {
            // After the credential is read: a later one comes only after this
            // session has ended.
            let state = self.state.lock().unwrap();
            if state.ended != session.0 {
                return Err(SignInError::SignedOut);
            }
            if let Some(cached) = &state.cached
                && cached.credential == blake3::hash(credential.as_bytes())
                && Instant::now() < cached.refresh_at
                && refused.is_none_or(|r| r.0 != cached.access.0)
            {
                return Ok(cached.access.clone());
            }
        }
        let result = self.provider.refresh(&credential).await;
        let writer = self.writer.acquire().await.unwrap();
        if self.store.load()?.as_ref() != Some(&credential) {
            return Err(SignInError::SignedOut);
        }
        match result {
            Ok(tokens) => self.save(tokens),
            Err(SignInError::Rejected) => {
                self.store.delete()?;
                self.state.lock().unwrap().end_session();
                drop(writer);
                drop(refresh);
                (self.changed)(Status::SignedOut);
                Err(SignInError::SignedOut)
            }
            Err(error) => Err(error),
        }
    }

    fn save(&self, tokens: Tokens) -> Result<AccessToken, SignInError> {
        if tokens.access_token.trim().is_empty()
            || tokens.refresh_token.trim().is_empty()
            || !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.expires_in == 0
        {
            return Err(SignInError::Unavailable);
        }
        let refresh_at = Instant::now()
            .checked_add(Duration::from_secs(tokens.expires_in.saturating_sub(60)))
            .ok_or(SignInError::Unavailable)?;
        // A refresh usually doesn't name the account again. A new sign-in
        // starts from an empty store, so this never keeps someone else's.
        let email = match tokens.email {
            Some(email) => Some(email),
            None => self.store.email()?,
        };
        self.store.save(&tokens.refresh_token, email.as_deref())?;
        let access = AccessToken(tokens.access_token);
        self.state.lock().unwrap().cached = Some(Cached {
            access: access.clone(),
            credential: blake3::hash(tokens.refresh_token.as_bytes()),
            refresh_at,
        });
        Ok(access)
    }
}

#[cfg(test)]
mod tests;
