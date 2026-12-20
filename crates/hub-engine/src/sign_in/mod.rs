//! Browser sign-in and the per-player session (#87). Product launch never
//! waits for a refresh. Only online requests need an access token.
mod browser;
mod provider;
mod store;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::oneshot;

pub use provider::{SignIn, Supabase, Tokens};
pub use store::SessionStore;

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
pub enum Error {
    NotConfigured,
    PortsBusy,
    Browser,
    TimedOut,
    Cancelled,
    Busy,
    Rejected,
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

struct Cached {
    access: AccessToken,
    refresh_at: Instant,
    credential: blake3::Hash,
}

#[derive(Default)]
struct State {
    pending: Option<oneshot::Sender<()>>,
    cached: Option<Cached>,
}

pub struct Account<P> {
    provider: P,
    store: Box<dyn SessionStore>,
    changed: Box<dyn Fn(Status) + Send + Sync>,
    state: Mutex<State>,
    // Only one caller can spend a rotating refresh token. This lock never
    // blocks status or sign-out, even when the network is down.
    refresh: tokio::sync::Mutex<()>,
}

impl<P: SignIn> Account<P> {
    pub fn new(
        provider: P,
        store: Box<dyn SessionStore>,
        changed: impl Fn(Status) + Send + Sync + 'static,
    ) -> Self {
        Self {
            provider,
            store,
            changed: Box::new(changed),
            state: Mutex::default(),
            refresh: tokio::sync::Mutex::default(),
        }
    }

    pub fn status(&self) -> Result<Status, Error> {
        let state = self.state.lock().unwrap();
        if state.pending.as_ref().is_some_and(|tx| !tx.is_closed()) {
            Ok(Status::SigningIn)
        } else if self.store.load()?.is_some() {
            Ok(Status::SignedIn)
        } else {
            Ok(Status::SignedOut)
        }
    }

    pub async fn sign_in(&self, open: impl FnOnce(&str) -> Result<(), Error>) -> Result<(), Error> {
        let (tx, mut cancel) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap();
            if state.pending.as_ref().is_some_and(|tx| !tx.is_closed())
                || self.store.load()?.is_some()
            {
                return Err(Error::Busy);
            }
            state.pending = Some(tx);
            (self.changed)(Status::SigningIn);
        }

        let mut tab = None;
        let result = tokio::select! {
            biased;
            _ = &mut cancel => None,
            result = async {
                let callback = browser::authorize(self.provider.client_id(), open).await?;
                tab = Some(callback.stream);
                self.provider.exchange(&callback.code?, &callback.verifier, &callback.redirect).await
            } => Some(result),
        };
        let outcome = {
            let mut state = self.state.lock().unwrap();
            // Cancellation may have won the lock after the exchange finished.
            // Leave any newer attempt alone.
            if let Some(result) = result
                && cancel.try_recv().is_err()
            {
                state.pending = None;
                let saved = result.and_then(|tokens| self.save(&mut state, tokens).map(drop));
                (self.changed)(if saved.is_ok() {
                    Status::SignedIn
                } else {
                    Status::SignedOut
                });
                saved
            } else {
                Err(Error::Cancelled)
            }
        };
        if let Some(stream) = tab {
            browser::finish(stream, &outcome).await;
        }
        outcome
    }

    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(tx) = state.pending.take() {
            let _ = tx.send(());
            (self.changed)(Status::SignedOut);
        }
    }

    /// Local only. Server revocation is "Sign out everywhere" on the account site.
    pub fn sign_out(&self) -> Result<(), Error> {
        let mut state = self.state.lock().unwrap();
        self.store.delete()?;
        if let Some(tx) = state.pending.take() {
            let _ = tx.send(());
        }
        state.cached = None;
        (self.changed)(Status::SignedOut);
        Ok(())
    }

    /// Reuse the in-memory bearer until one minute before expiry. A temporary
    /// failure leaves the last session intact for offline play and later retry.
    pub async fn access_token(&self) -> Result<AccessToken, Error> {
        let _refresh = self.refresh.lock().await;
        let credential = {
            let state = self.state.lock().unwrap();
            let credential = self.store.load()?.ok_or(Error::SignedOut)?;
            if let Some(cached) = &state.cached
                && cached.credential == blake3::hash(credential.as_bytes())
                && Instant::now() < cached.refresh_at
            {
                return Ok(cached.access.clone());
            }
            credential
        };
        let result = self.provider.refresh(&credential).await;
        let mut state = self.state.lock().unwrap();
        if self.store.load()?.as_ref() != Some(&credential) {
            return Err(Error::SignedOut);
        }
        match result {
            Ok(tokens) => self.save(&mut state, tokens),
            Err(Error::Rejected) => {
                state.cached = None;
                self.store.delete()?;
                (self.changed)(Status::SignedOut);
                Err(Error::SignedOut)
            }
            Err(error) => Err(error),
        }
    }

    fn save(&self, state: &mut State, tokens: Tokens) -> Result<AccessToken, Error> {
        if tokens.access_token.trim().is_empty()
            || tokens.refresh_token.trim().is_empty()
            || !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.expires_in == 0
        {
            return Err(Error::Unavailable);
        }
        let refresh_at = Instant::now()
            .checked_add(Duration::from_secs(tokens.expires_in.saturating_sub(60)))
            .ok_or(Error::Unavailable)?;
        self.store.save(&tokens.refresh_token)?;
        let access = AccessToken(tokens.access_token);
        state.cached = Some(Cached {
            access: access.clone(),
            credential: blake3::hash(tokens.refresh_token.as_bytes()),
            refresh_at,
        });
        Ok(access)
    }
}

#[cfg(test)]
mod tests;
