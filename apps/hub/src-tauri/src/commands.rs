//! The product commands the webview may call (#18). Each wraps
//! [`Library`]; the webview sends product IDs, a Library path and the
//! auto-update choice, and gets back [`ProductView`]s, an [`InstallOffer`] or
//! a [`UiError`]. Changes go out on the `hub://product` event. The Settings
//! commands (#36) list and add Libraries and store the player's choices.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::library::{
    DownloadPrefs, ErrorKind, InstallOffer, Library, LibraryInfo, ProductView, UiError,
    UninstallOutcome, Version,
};
use crate::shell;

pub type Lib = Arc<Library>;

/// Every installable product's state.
#[tauri::command(async)]
pub fn library_products(library: State<'_, Lib>) -> Vec<ProductView> {
    library.products()
}

/// The "Install to" dialog's figures, for the default Library or `library`.
#[tauri::command]
pub async fn install_offer(
    library: State<'_, Lib>,
    product: String,
    version: Option<Version>,
    folder: Option<String>,
) -> Result<InstallOffer, UiError> {
    let library = Arc::clone(&library);
    library.offer(&product, version, folder).await
}

/// Starts (or resumes) an install. Progress and the outcome arrive as events.
#[tauri::command(async)]
pub fn install_start(
    library: State<'_, Lib>,
    product: String,
    version: Option<Version>,
    folder: Option<String>,
    auto_update: Option<bool>,
) -> Result<(), UiError> {
    let (target, run) = library.start_install(&product, version, folder, auto_update)?;
    let library = Arc::clone(&library);
    tauri::async_runtime::spawn(library.run_install(product, target, run));
    Ok(())
}

#[tauri::command(async)]
pub fn install_pause(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    library.pause(&product)
}

#[tauri::command]
pub async fn install_cancel(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    let library = Arc::clone(&library);
    library.cancel(&product).await
}

#[tauri::command]
pub async fn product_play(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    let library = Arc::clone(&library);
    library.play_now(&product).await
}

/// Stops a start that is still waiting for its licence check.
#[tauri::command(async)]
pub fn product_play_cancel(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    library.cancel_play(&product)
}

/// Turns updating by itself on or off for one product.
#[tauri::command(async)]
pub fn product_auto_update(
    library: State<'_, Lib>,
    product: String,
    on: bool,
) -> Result<(), UiError> {
    library.set_auto_update(&product, on)
}

/// Repairs an installed product's active build (#21). Progress and the
/// outcome arrive as `hub://product` events, consistent with install.
#[tauri::command(async)]
pub fn product_repair(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    let (target, run) = library.start_repair(&product)?;
    let library = Arc::clone(&library);
    tauri::async_runtime::spawn(library.run_repair(product, target, run));
    Ok(())
}

/// Uninstalls an installed product (#22): removes only verified, managed
/// files, keeps player data, updates the Hub index, and emits `hub://product`
/// state changes (`uninstalling` -> `not_installed`).
#[tauri::command(async)]
pub async fn product_uninstall(
    library: State<'_, Lib>,
    product: String,
) -> Result<UninstallOutcome, UiError> {
    let library = Arc::clone(&library);
    library.uninstall(&product).await
}

// ---- Settings (#36) ----

/// Settings' Library list: every Library in the Hub index, with its space.
#[tauri::command(async)]
pub fn library_folders(library: State<'_, Lib>) -> Result<Vec<LibraryInfo>, UiError> {
    library.library_folders()
}

/// Adds a Library the player typed, and returns the new list.
#[tauri::command(async)]
pub fn library_add(library: State<'_, Lib>, folder: String) -> Result<Vec<LibraryInfo>, UiError> {
    library.add_library(&folder)
}

/// Makes a listed Library the default for new installs.
#[tauri::command(async)]
pub fn library_set_default(
    library: State<'_, Lib>,
    folder: String,
) -> Result<Vec<LibraryInfo>, UiError> {
    library.set_default_library(&folder)
}

/// Shows a listed Library in File Explorer.
#[tauri::command(async)]
pub fn library_open(library: State<'_, Lib>, folder: String) -> Result<(), UiError> {
    let path = library.library_to_open(&folder)?;
    shell::explore(&path).map_err(|e| {
        UiError::new(ErrorKind::Other, "File Explorer couldn't open this folder.").with(e)
    })
}

/// What Settings shows besides the Libraries.
#[derive(Serialize)]
pub struct Prefs {
    pub version: String,
    pub downloads: DownloadPrefs,
    pub starts_with_windows: bool,
}

#[tauri::command(async)]
pub fn settings_get(app: AppHandle, library: State<'_, Lib>) -> Prefs {
    Prefs {
        version: app.package_info().version.to_string(),
        downloads: library.download_prefs(),
        starts_with_windows: shell::starts_with_windows(),
    }
}

/// Stores the Downloads section's choices.
#[tauri::command(async)]
pub fn downloads_set(
    library: State<'_, Lib>,
    auto_update: bool,
    limit: Option<u64>,
) -> Result<DownloadPrefs, UiError> {
    library.set_download_prefs(DownloadPrefs { auto_update, limit })
}

/// Turns starting with Windows on or off; returns the new state.
#[tauri::command(async)]
pub fn startup_set(on: bool) -> Result<bool, UiError> {
    shell::set_starts_with_windows(on).map_err(|e| {
        UiError::new(
            ErrorKind::Other,
            "BuildMed Hub couldn't change whether it starts with Windows.",
        )
        .with(e)
    })
}
