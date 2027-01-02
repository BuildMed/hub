//! Account IPC (#87). No command accepts a URL or returns a bearer.
use std::sync::Arc;
use std::time::Duration;

use hub_engine::sign_in::{Account, SignInError, Status, Supabase, UserLock};
use tauri::{Emitter, Manager, State};

use crate::library::Library;
use crate::licences::Licences;
use crate::reports::{self, OfThisUser, ReportSender};
use crate::{config, shell};

pub type Login = Result<Arc<Account<Supabase>>, SignInError>;

pub fn login(app: &tauri::App, reports: OfThisUser) -> Login {
    let handle = app.handle().clone();
    let folder = app.path().app_local_data_dir();
    let folder = folder.map_err(|_| SignInError::Store)?;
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
            if let Some(reports) = handle.try_state::<OfThisUser>()
                && let Some(login) = handle.try_state::<Login>()
                && let Ok(account) = login.inner()
            {
                let (reports, account) = (reports.inner().clone(), account.clone());
                tauri::async_runtime::spawn_blocking(move || reports::follow(&reports, &account));
            }
            if status == Status::SignedIn
                && let Some(sender) = handle.try_state::<ReportSender>()
            {
                sender.signed_in();
            }
        })
        .map(|account| {
            let account = account.with_lock(UserLock::new(folder.join("account.lock")));
            account.with_handover(move |to, held| reports::hand_over(&reports, held, to))
        })
        .map(Arc::new)
    })
}

pub fn setup(app: &tauri::App, login: Login, licences: Arc<Licences>, reports: OfThisUser) {
    if let Ok(account) = &login {
        // Restore in the background. Transient failures keep the local
        // session and retry without ever holding up startup or Play.
        let weak = Arc::downgrade(account);
        let reports = reports.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(account) = weak.upgrade() {
                // First: the rest may take long.
                let (answers, of) = (reports.clone(), account.clone());
                let followed = move || reports::follow(&answers, &of);
                let _ = tauri::async_runtime::spawn_blocking(followed).await;
                let session = account.access_token().await.map(drop);
                drop(account);
                licences.keep(session).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
    app.manage(reports);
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
