//! The webview's side of the product commands (#18): Tauri's `invoke` and
//! `listen` through the global API (`app.withGlobalTauri`), and the replies
//! read into plain Rust types. The webview only ever receives state; the
//! engine in the Tauri process does the work (ADR 0001).

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn tauri_invoke(command: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "event"], js_name = listen)]
    async fn tauri_listen(
        event: &str,
        handler: &Closure<dyn FnMut(JsValue)>,
    ) -> Result<JsValue, JsValue>;
}

/// Whether the page runs inside the BuildMed Hub app (not `trunk serve`).
pub fn in_tauri() -> bool {
    web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"__TAURI__".into()).ok())
        .is_some_and(|v| !v.is_undefined() && !v.is_null())
}

// ---- Reading JS values ----

pub fn field(value: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(value, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

pub fn text(value: &JsValue, name: &str) -> Option<String> {
    field(value, name).as_string()
}

pub fn number(value: &JsValue, name: &str) -> Option<u64> {
    field(value, name)
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u64)
}

pub fn flag(value: &JsValue, name: &str) -> Option<bool> {
    field(value, name).as_bool()
}

// ---- What the hub sends ----

/// An error the hub reports: `kind` matches the Tauri side's `ErrorKind`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubError {
    pub kind: String,
    pub message: String,
    pub detail: Option<String>,
    /// For a `quota` error: when downloads resume (Unix seconds).
    pub resume_at: Option<u64>,
}

impl HubError {
    pub fn new(kind: &str, message: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            message: message.to_owned(),
            detail: None,
            resume_at: None,
        }
    }

    fn read(value: &JsValue) -> Self {
        match (text(value, "kind"), text(value, "message")) {
            (Some(kind), Some(message)) => Self {
                kind,
                message,
                detail: text(value, "detail"),
                resume_at: number(value, "resume_at"),
            },
            _ => Self::new(
                "unavailable",
                "Installing works only in the BuildMed Hub app.",
            ),
        }
    }
}

/// What a product's install is doing now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Checking,
    Downloading,
    Finishing,
    Installing,
}

/// One product's state, as `hub://product` and `library_products` send it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Unavailable(String),
    NotInstalled,
    Preparing,
    Installing {
        step: Step,
        done: u64,
        total: u64,
    },
    Paused {
        done: u64,
        total: u64,
        /// Set when the daily download quota paused it (Unix seconds).
        resume_at: Option<u64>,
    },
    Installed {
        folder: String,
    },
    Running {
        folder: String,
    },
    Failed {
        error: HubError,
        folder: Option<String>,
        /// A partial download is kept; Cancel discards it.
        partial: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductView {
    pub product: String,
    pub status: Status,
    pub auto_update: bool,
}

impl ProductView {
    fn read(value: &JsValue) -> Option<Self> {
        let n = |name| number(value, name).unwrap_or(0);
        let status = match text(value, "state")?.as_str() {
            "unavailable" => Status::Unavailable(text(value, "message").unwrap_or_default()),
            "not_installed" => Status::NotInstalled,
            "preparing" => Status::Preparing,
            "installing" => Status::Installing {
                step: match text(value, "step").as_deref() {
                    Some("checking") => Step::Checking,
                    Some("finishing") => Step::Finishing,
                    Some("installing") => Step::Installing,
                    _ => Step::Downloading,
                },
                done: n("done_bytes"),
                total: n("total_bytes"),
            },
            "paused" => Status::Paused {
                done: n("done_bytes"),
                total: n("total_bytes"),
                resume_at: number(value, "resume_at"),
            },
            "installed" => Status::Installed {
                folder: text(value, "folder").unwrap_or_default(),
            },
            "running" => Status::Running {
                folder: text(value, "folder").unwrap_or_default(),
            },
            "failed" => Status::Failed {
                error: HubError::read(&field(value, "error")),
                folder: text(value, "folder"),
                partial: flag(value, "partial").unwrap_or(false),
            },
            _ => return None,
        };
        Some(Self {
            product: text(value, "product")?,
            status,
            auto_update: flag(value, "auto_update").unwrap_or(true),
        })
    }
}

/// The "Install to" dialog's figures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub library: String,
    pub folder: String,
    pub download_bytes: u64,
    pub installed_bytes: u64,
    pub free_bytes: Option<u64>,
    pub enough_space: bool,
    pub auto_update: bool,
}

impl Offer {
    fn read(value: &JsValue) -> Option<Self> {
        Some(Self {
            version: text(value, "version")?,
            library: text(value, "library")?,
            folder: text(value, "folder")?,
            download_bytes: number(value, "download_bytes")?,
            installed_bytes: number(value, "installed_bytes")?,
            free_bytes: number(value, "free_bytes"),
            enough_space: flag(value, "enough_space").unwrap_or(true),
            auto_update: flag(value, "auto_update").unwrap_or(true),
        })
    }
}

// ---- Commands ----

fn args(pairs: &[(&str, JsValue)]) -> JsValue {
    let object = js_sys::Object::new();
    for (name, value) in pairs {
        let _ = js_sys::Reflect::set(&object, &(*name).into(), value);
    }
    object.into()
}

async fn call(command: &str, pairs: &[(&str, JsValue)]) -> Result<JsValue, HubError> {
    tauri_invoke(command, args(pairs))
        .await
        .map_err(|e| HubError::read(&e))
}

fn unexpected() -> HubError {
    HubError::new("other", "BuildMed Hub gave an unexpected answer.")
}

fn opt(value: Option<String>) -> JsValue {
    value.map_or(JsValue::NULL, JsValue::from)
}

pub async fn products() -> Result<Vec<ProductView>, HubError> {
    let list = call("library_products", &[]).await?;
    let list: js_sys::Array = list.dyn_into().map_err(|_| unexpected())?;
    Ok(list.iter().filter_map(|v| ProductView::read(&v)).collect())
}

pub async fn offer(product: &str, folder: Option<String>) -> Result<Offer, HubError> {
    let value = call(
        "install_offer",
        &[("product", product.into()), ("folder", opt(folder))],
    )
    .await?;
    Offer::read(&value).ok_or_else(unexpected)
}

pub async fn install(
    product: &str,
    folder: Option<String>,
    auto_update: Option<bool>,
) -> Result<(), HubError> {
    call(
        "install_start",
        &[
            ("product", product.into()),
            ("folder", opt(folder)),
            (
                "autoUpdate",
                auto_update.map_or(JsValue::NULL, JsValue::from),
            ),
        ],
    )
    .await
    .map(|_| ())
}

pub async fn pause(product: &str) -> Result<(), HubError> {
    call("install_pause", &[("product", product.into())])
        .await
        .map(|_| ())
}

pub async fn cancel(product: &str) -> Result<(), HubError> {
    call("install_cancel", &[("product", product.into())])
        .await
        .map(|_| ())
}

pub async fn play(product: &str) -> Result<(), HubError> {
    call("product_play", &[("product", product.into())])
        .await
        .map(|_| ())
}

/// Calls `on_view` with every `hub://product` event, for the page's lifetime.
pub async fn listen(on_view: impl Fn(ProductView) + 'static) {
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        if let Some(view) = ProductView::read(&field(&event, "payload")) {
            on_view(view);
        }
    });
    if tauri_listen("hub://product", &handler).await.is_ok() {
        // The listener lives as long as the page.
        handler.forget();
    }
}
