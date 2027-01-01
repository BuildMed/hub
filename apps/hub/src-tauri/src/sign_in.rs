//! Account IPC (#87). No command accepts a URL or returns a bearer.
use std::sync::Arc;
use std::time::Duration;

use hub_engine::sign_in::{Account, SignInError, Status, Supabase};
use tauri::{Emitter, Manager, State};

use crate::library::Library;
use crate::licences::Licences;
use crate::{config, shell};

pub type Login = Result<Arc<Account<Supabase>>, SignInError>;

pub fn login(app: &tauri::App) -> Login {
    let handle = app.handle().clone();
    config::account_provider().and_then(|provider| {
        let store = provider.os_store()?;
        Account::new(config::ACCOUNT_SITE, provider, store, move |status| {
            let _ = handle.emit("hub://sign-in", status);
            if let Some(library) = handle.try_state::<Arc<Library>>() {
                match status {
                    Status::SignedOut => library.signed_out(),
                    Status::SignedIn => library.signed_in(),
                    Status::SigningIn => {}
                }
            }
            if let Some(licences) = handle.try_state::<Arc<Licences>>() {
                licences.follow(status);
            }
        })
        .map(Arc::new)
    })
}

pub fn setup(app: &tauri::App, login: Login, licences: Arc<Licences>) {
    if let Ok(account) = &login {
        // Restore in the background. Transient failures keep the local
        // session and retry without ever holding up startup or Play.
        let weak = Arc::downgrade(account);
        tauri::async_runtime::spawn(async move {
            while let Some(account) = weak.upgrade() {
                let session = account.access_token().await.map(drop);
                drop(account);
                licences.keep(session).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
    app.manage(login);
}

#[tauri::command(async)]
pub fn sign_in_status(login: State<'_, Login>) -> Result<Status, SignInError> {
    login.inner().as_ref().map_err(|e| *e)?.status()
}

#[tauri::command]
pub async fn sign_in(login: State<'_, Login>) -> Result<(), SignInError> {
    let account = login.inner().as_ref().map_err(|e| *e)?;
    account
        .sign_in(|url| shell::open_browser(url).map_err(|_| SignInError::Browser))
        .await
}

#[tauri::command(async)]
pub fn sign_in_cancel(login: State<'_, Login>) -> Result<(), SignInError> {
    login.inner().as_ref().map_err(|e| *e)?.cancel();
    Ok(())
}

#[tauri::command]
pub async fn sign_out(login: State<'_, Login>) -> Result<(), SignInError> {
    login.inner().as_ref().map_err(|e| *e)?.sign_out().await
}
