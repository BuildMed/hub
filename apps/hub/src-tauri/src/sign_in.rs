//! Account IPC (#87). No command accepts a URL or returns a bearer.
use std::sync::Arc;
use std::time::Duration;

use hub_engine::sign_in::{Account, Error, Status, Supabase};
use tauri::{Emitter, Manager, State};

use crate::{config, shell};

pub type Login = Result<Arc<Account<Supabase>>, Error>;

pub fn setup(app: &tauri::App) {
    let handle = app.handle().clone();
    let login: Login = config::account_provider().and_then(|provider| {
        let store = provider.os_store()?;
        Ok(Arc::new(Account::new(provider, store, move |status| {
            let _ = handle.emit("hub://sign-in", status);
        })))
    });
    if let Ok(account) = &login {
        // Restore in the background. Transient failures keep the local
        // session and retry without ever holding up startup or Play.
        let weak = Arc::downgrade(account);
        tauri::async_runtime::spawn(async move {
            while let Some(account) = weak.upgrade() {
                let _ = account.access_token().await;
                drop(account);
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }
    app.manage(login);
}

#[tauri::command(async)]
pub fn sign_in_status(login: State<'_, Login>) -> Result<Status, Error> {
    login.inner().as_ref().map_err(|e| *e)?.status()
}

#[tauri::command]
pub async fn sign_in(login: State<'_, Login>) -> Result<(), Error> {
    let account = login.inner().as_ref().map_err(|e| *e)?;
    account
        .sign_in(|url| shell::open_browser(url).map_err(|_| Error::Browser))
        .await
}

#[tauri::command(async)]
pub fn sign_in_cancel(login: State<'_, Login>) -> Result<(), Error> {
    login.inner().as_ref().map_err(|e| *e)?.cancel();
    Ok(())
}

#[tauri::command(async)]
pub fn sign_out(login: State<'_, Login>) -> Result<(), Error> {
    login.inner().as_ref().map_err(|e| *e)?.sign_out()
}
