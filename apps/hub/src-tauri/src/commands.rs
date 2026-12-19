//! The product commands the webview may call (#18). Each wraps
//! [`Library`]; the webview sends product IDs, a Library path and the
//! auto-update choice, and gets back [`ProductView`]s, an [`InstallOffer`] or
//! a [`UiError`]. Changes go out on the `hub://product` event.

use std::sync::Arc;

use tauri::State;

use crate::library::{InstallOffer, Library, ProductView, UiError};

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
    folder: Option<String>,
) -> Result<InstallOffer, UiError> {
    let library = Arc::clone(&library);
    library.offer(&product, folder).await
}

/// Starts (or resumes) an install. Progress and the outcome arrive as events.
#[tauri::command(async)]
pub fn install_start(
    library: State<'_, Lib>,
    product: String,
    folder: Option<String>,
    auto_update: Option<bool>,
) -> Result<(), UiError> {
    let (target, run) = library.start_install(&product, folder, auto_update)?;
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

#[tauri::command(async)]
pub fn product_play(library: State<'_, Lib>, product: String) -> Result<(), UiError> {
    library.play(&product)
}
