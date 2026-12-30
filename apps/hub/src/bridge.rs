//! The webview's side of the product commands (#18): Tauri's `invoke` and
//! `listen` through the global API (`app.withGlobalTauri`), and the replies
//! read into plain Rust types. The webview only ever receives state; the
//! engine in the Tauri process does the work (ADR 0001).

use wasm_bindgen::prelude::*;

use crate::account::{Code, Remote};
use crate::licences;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn tauri_invoke(command: &str, args: JsValue) -> Result<JsValue, JsValue>;

    // Not `async`: a panic hook can't wait, and this posts the message at once.
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    fn tauri_invoke_now(command: &str, args: &JsValue) -> Result<JsValue, JsValue>;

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

/// Tells the hub that the UI panicked, and where: the numbers from
/// `panic_place::find`, or `None` for a place outside our sources. It must
/// not panic, so every failure is ignored.
pub fn report_panic(place: Option<(u8, u16)>) {
    let place = place.map_or(JsValue::NULL, |(file, line)| {
        js_sys::Array::of2(&file.into(), &line.into()).into()
    });
    let args = js_sys::Object::new();
    if js_sys::Reflect::set(&args, &"place".into(), &place).is_ok() {
        let _ = tauri_invoke_now("ui_panicked", &args);
    }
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
    Preparing {
        repair: bool,
    },
    Installing {
        step: Step,
        done: u64,
        total: u64,
    },
    /// Checking an installed product's files and restoring damaged ones (#21).
    Repairing {
        step: Step,
        done: u64,
        total: u64,
    },
    /// Removing the installed files (#22).
    Uninstalling,
    Paused {
        /// What was being downloaded.
        version: Version,
        /// Set if a build is installed, so Play still works.
        folder: Option<String>,
        done: u64,
        total: u64,
        /// Set when the daily download quota paused it (Unix seconds).
        resume_at: Option<u64>,
        /// The stopped run is a repair, so Resume repairs (#117).
        repair: bool,
    },
    Installed {
        folder: String,
        /// A repair just finished (the hub says so; a cancelled one doesn't).
        repaired: bool,
    },
    /// Checking the files and the licence before the product may start.
    Starting {
        folder: String,
    },
    Running {
        folder: String,
    },
    Failed {
        error: HubError,
        folder: Option<String>,
        /// What was stopped, if its files are kept: Resume continues it and
        /// Cancel discards it.
        partial: Option<Job>,
    },
}

/// What a stopped job was doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Install,
    Repair,
}

/// The versions a product comes in (`docs/decisions.md`, 2026-12-30).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Release,
    Development,
}

impl Version {
    pub const ALL: [Self; 2] = [Self::Release, Self::Development];

    /// The hub's name for it.
    pub fn key(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Development => "development",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::Development => "Development",
        }
    }

    fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == key)
    }
}

/// Whether this player can install a version, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Available,
    NotYet,
    NotIncluded,
    /// No current licence for the product at all.
    NoLicence,
    /// The licences haven't been read yet.
    Unchecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Versions {
    pub release: Availability,
    pub development: Availability,
}

impl Versions {
    pub fn get(self, version: Version) -> Availability {
        match version {
            Version::Release => self.release,
            Version::Development => self.development,
        }
    }

    /// The one to offer first: Release once there is one.
    pub fn first(self) -> Version {
        if self.release == Availability::NotYet {
            Version::Development
        } else {
            Version::Release
        }
    }

    fn read(value: &JsValue) -> Option<Self> {
        let one = |name| match text(value, name)?.as_str() {
            "available" => Some(Availability::Available),
            "not_yet" => Some(Availability::NotYet),
            "not_included" => Some(Availability::NotIncluded),
            "no_licence" => Some(Availability::NoLicence),
            "unchecked" => Some(Availability::Unchecked),
            _ => None,
        };
        Some(Self {
            release: one("release")?,
            development: one("development")?,
        })
    }
}

/// The version installed, and its build's own version text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVersion {
    pub version: Version,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductView {
    pub product: String,
    pub status: Status,
    pub auto_update: bool,
    /// The version text of an update that can be installed.
    pub update: Option<String>,
    pub versions: Versions,
    pub installed: Option<InstalledVersion>,
    /// The version a running or stopped job is for.
    pub target: Option<Version>,
    pub cpu_supported: bool,
}

impl ProductView {
    fn read(value: &JsValue) -> Option<Self> {
        let n = |name| number(value, name).unwrap_or(0);
        let step = || match text(value, "step").as_deref() {
            Some("checking") => Step::Checking,
            Some("finishing") => Step::Finishing,
            Some("installing") => Step::Installing,
            _ => Step::Downloading,
        };
        let status = match text(value, "state")?.as_str() {
            "unavailable" => Status::Unavailable(text(value, "message").unwrap_or_default()),
            "not_installed" => Status::NotInstalled,
            "preparing" => Status::Preparing {
                repair: flag(value, "repair").unwrap_or(false),
            },
            "installing" => Status::Installing {
                step: step(),
                done: n("done_bytes"),
                total: n("total_bytes"),
            },
            "repairing" => Status::Repairing {
                step: step(),
                done: n("done_bytes"),
                total: n("total_bytes"),
            },
            "uninstalling" => Status::Uninstalling,
            "paused" => Status::Paused {
                version: text(value, "version")
                    .and_then(|v| Version::parse(&v))
                    .unwrap_or(Version::Release),
                folder: text(value, "folder"),
                done: n("done_bytes"),
                total: n("total_bytes"),
                resume_at: number(value, "resume_at"),
                repair: flag(value, "repair").unwrap_or(false),
            },
            "installed" => Status::Installed {
                folder: text(value, "folder").unwrap_or_default(),
                repaired: flag(value, "repaired").unwrap_or(false),
            },
            "starting" => Status::Starting {
                folder: text(value, "folder").unwrap_or_default(),
            },
            "running" => Status::Running {
                folder: text(value, "folder").unwrap_or_default(),
            },
            "failed" => Status::Failed {
                error: HubError::read(&field(value, "error")),
                folder: text(value, "folder"),
                partial: match text(value, "partial").as_deref() {
                    Some("install") => Some(Job::Install),
                    Some("repair") => Some(Job::Repair),
                    _ => None,
                },
            },
            _ => return None,
        };
        Some(Self {
            product: text(value, "product")?,
            status,
            auto_update: flag(value, "auto_update").unwrap_or(true),
            update: text(value, "update"),
            versions: Versions::read(&field(value, "versions"))?,
            cpu_supported: flag(value, "cpu_supported").unwrap_or(true),
            target: text(value, "target").and_then(|v| Version::parse(&v)),
            installed: {
                let installed = field(value, "installed");
                text(&installed, "version")
                    .and_then(|v| Version::parse(&v))
                    .map(|version| InstalledVersion {
                        version,
                        label: text(&installed, "label").unwrap_or_default(),
                    })
            },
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

pub async fn offer(
    product: &str,
    version: Version,
    folder: Option<String>,
) -> Result<Offer, HubError> {
    let value = call(
        "install_offer",
        &[
            ("product", product.into()),
            ("version", version.key().into()),
            ("folder", opt(folder)),
        ],
    )
    .await?;
    Offer::read(&value).ok_or_else(unexpected)
}

/// Starts an install or a switch of version. `version` and `folder` are
/// `None` to resume a stopped download.
pub async fn install(
    product: &str,
    version: Option<Version>,
    folder: Option<String>,
    auto_update: Option<bool>,
) -> Result<(), HubError> {
    call(
        "install_start",
        &[
            ("product", product.into()),
            ("version", opt(version.map(|v| v.key().to_owned()))),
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

/// Stops a start that still waits for its licence check.
pub async fn cancel_play(product: &str) -> Result<(), HubError> {
    call("product_play_cancel", &[("product", product.into())])
        .await
        .map(|_| ())
}

/// Turns updating by itself on or off for one product.
pub async fn set_auto_update(product: &str, on: bool) -> Result<(), HubError> {
    call(
        "product_auto_update",
        &[("product", product.into()), ("on", on.into())],
    )
    .await
    .map(|_| ())
}

/// Starts a repair (#21). Progress and the outcome arrive on `hub://product`.
pub async fn repair(product: &str) -> Result<(), HubError> {
    call("product_repair", &[("product", product.into())])
        .await
        .map(|_| ())
}

/// One entry uninstall kept: a file or folder the hub didn't install, or
/// one it couldn't remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub path: String,
    pub kind: KeptKind,
    /// The engine's own reason.
    pub reason: String,
}

/// Why uninstall kept an entry, as the hub classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptKind {
    /// The hub didn't install it (player data, say).
    Unmanaged,
    /// Something had it open.
    InUse,
    Other,
}

/// What an uninstall did (#22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallReport {
    /// The product's folder itself is gone.
    pub folder_removed: bool,
    pub kept: Vec<Kept>,
    pub warnings: Vec<String>,
}

impl UninstallReport {
    fn read(value: &JsValue) -> Option<Self> {
        let list = |name| {
            field(value, name)
                .dyn_into::<js_sys::Array>()
                .map(|a| a.iter().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        Some(Self {
            folder_removed: flag(value, "folder_removed")?,
            kept: list("left_behind")
                .iter()
                .filter_map(|v| {
                    Some(Kept {
                        path: text(v, "path")?,
                        kind: match text(v, "kind").as_deref() {
                            Some("unmanaged") => KeptKind::Unmanaged,
                            Some("in_use") => KeptKind::InUse,
                            _ => KeptKind::Other,
                        },
                        reason: text(v, "reason").unwrap_or_default(),
                    })
                })
                .collect(),
            warnings: list("warnings")
                .iter()
                .filter_map(JsValue::as_string)
                .collect(),
        })
    }
}

/// Uninstalls the product (#22). The state moves to `uninstalling`, then
/// `not_installed`, on `hub://product`; the answer says what was kept.
pub async fn uninstall(product: &str) -> Result<UninstallReport, HubError> {
    let value = call("product_uninstall", &[("product", product.into())]).await?;
    UninstallReport::read(&value).ok_or_else(unexpected)
}

// ---- Settings (#36) ----

/// One Library, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryInfo {
    pub path: String,
    pub is_default: bool,
    pub is_machine: bool,
    pub available: bool,
    pub free_bytes: Option<u64>,
    pub used_bytes: u64,
    pub products: Vec<String>,
}

impl LibraryInfo {
    fn read(value: &JsValue) -> Option<Self> {
        let products = field(value, "products")
            .dyn_into::<js_sys::Array>()
            .map(|list| list.iter().filter_map(|v| v.as_string()).collect())
            .unwrap_or_default();
        Some(Self {
            path: text(value, "path")?,
            is_default: flag(value, "is_default").unwrap_or(false),
            is_machine: flag(value, "is_machine").unwrap_or(false),
            available: flag(value, "available").unwrap_or(false),
            free_bytes: number(value, "free_bytes"),
            used_bytes: number(value, "used_bytes").unwrap_or(0),
            products,
        })
    }

    fn read_list(value: JsValue) -> Result<Vec<Self>, HubError> {
        let list: js_sys::Array = value.dyn_into().map_err(|_| unexpected())?;
        Ok(list.iter().filter_map(|v| Self::read(&v)).collect())
    }
}

/// Settings' Downloads choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadPrefs {
    pub auto_update: bool,
    /// Bytes per second, or `None` for no limit.
    pub limit: Option<u64>,
}

impl DownloadPrefs {
    fn read(value: &JsValue) -> Option<Self> {
        Some(Self {
            auto_update: flag(value, "auto_update")?,
            limit: number(value, "limit"),
        })
    }
}

/// What Settings shows besides the Libraries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    pub version: String,
    pub downloads: DownloadPrefs,
    pub starts_with_windows: bool,
}

pub async fn libraries() -> Result<Vec<LibraryInfo>, HubError> {
    LibraryInfo::read_list(call("library_folders", &[]).await?)
}

pub async fn add_library(folder: &str) -> Result<Vec<LibraryInfo>, HubError> {
    LibraryInfo::read_list(call("library_add", &[("folder", folder.into())]).await?)
}

pub async fn set_default_library(folder: &str) -> Result<Vec<LibraryInfo>, HubError> {
    LibraryInfo::read_list(call("library_set_default", &[("folder", folder.into())]).await?)
}

pub async fn open_library(folder: &str) -> Result<(), HubError> {
    call("library_open", &[("folder", folder.into())])
        .await
        .map(|_| ())
}

pub async fn prefs() -> Result<Prefs, HubError> {
    let value = call("settings_get", &[]).await?;
    let read = || {
        Some(Prefs {
            version: text(&value, "version")?,
            downloads: DownloadPrefs::read(&field(&value, "downloads"))?,
            starts_with_windows: flag(&value, "starts_with_windows")?,
        })
    };
    read().ok_or_else(unexpected)
}

pub async fn set_downloads(prefs: DownloadPrefs) -> Result<DownloadPrefs, HubError> {
    let value = call(
        "downloads_set",
        &[
            ("autoUpdate", prefs.auto_update.into()),
            (
                "limit",
                prefs
                    .limit
                    .map_or(JsValue::NULL, |n| JsValue::from_f64(n as f64)),
            ),
        ],
    )
    .await?;
    DownloadPrefs::read(&value).ok_or_else(unexpected)
}

pub async fn set_startup(on: bool) -> Result<bool, HubError> {
    call("startup_set", &[("on", on.into())])
        .await?
        .as_bool()
        .ok_or_else(unexpected)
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

// ---- Sign-in (#87, #120) ----
//
// The four commands take no arguments, and only `sign_in_status` returns
// data. A rejected command carries one code, a plain string such as
// `portsBusy`; never a URL, a token or an upstream message.

fn sign_in_code(error: &JsValue) -> Code {
    error
        .as_string()
        .map_or(Code::Other, |code| Code::parse(&code))
}

async fn sign_in_call(command: &str) -> Result<JsValue, Code> {
    tauri_invoke(command, args(&[]))
        .await
        .map_err(|e| sign_in_code(&e))
}

pub async fn sign_in_status() -> Result<Remote, Code> {
    let value = sign_in_call("sign_in_status").await?;
    value
        .as_string()
        .and_then(|s| Remote::parse(&s))
        .ok_or(Code::Other)
}

/// Opens the system browser and resolves once the handoff ends.
pub async fn sign_in() -> Result<(), Code> {
    sign_in_call("sign_in").await.map(|_| ())
}

pub async fn sign_in_cancel() -> Result<(), Code> {
    sign_in_call("sign_in_cancel").await.map(|_| ())
}

/// Forgets this PC's session. "Sign out everywhere" is on the account site.
pub async fn sign_out() -> Result<(), Code> {
    sign_in_call("sign_out").await.map(|_| ())
}

/// Calls `on_status` with every `hub://sign-in` event, for the page's
/// lifetime: sign-in, cancellation, sign-out and a session that ended.
/// Returns whether the listener was registered; if not, the caller reads
/// the status itself.
#[must_use]
pub async fn listen_sign_in(on_status: impl Fn(Remote) + 'static) -> bool {
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        if let Some(status) = field(&event, "payload")
            .as_string()
            .and_then(|s| Remote::parse(&s))
        {
            on_status(status);
        }
    });
    let registered = tauri_listen("hub://sign-in", &handler).await.is_ok();
    if registered {
        handler.forget();
    }
    registered
}

// ---- Licences and the account's email (#88, #128) ----

impl licences::View {
    fn read(value: &JsValue) -> Option<Self> {
        let list: js_sys::Array = field(value, "products").dyn_into().ok()?;
        let products = list.iter().map(|v| {
            Some(licences::ProductLicence {
                product: text(&v, "product")?,
                state: licences::State::parse(&text(&v, "state")?)?,
                development: flag(&v, "development")?,
                ends_at: field(&v, "ends_at").as_f64().map(|n| n as i64),
            })
        });
        Some(Self {
            checking: flag(value, "checking")?,
            error: text(value, "error").map(|code| Code::parse(&code)),
            products: products.collect::<Option<_>>()?,
        })
    }
}

pub async fn licences() -> Option<licences::View> {
    licences::View::read(&call("licences_get", &[]).await.ok()?)
}

/// Reads the list from the account service, and returns it when that's done.
pub async fn refresh_licences() -> Option<licences::View> {
    licences::View::read(&call("licences_refresh", &[]).await.ok()?)
}

/// Adds a key's licence. Returns the product, or the hub's code for why not.
pub async fn redeem_licence(key: &str) -> Result<String, String> {
    if !in_tauri() {
        return Err("unavailable".into());
    }
    match tauri_invoke("licence_redeem", args(&[("key", key.into())])).await {
        Ok(product) => Ok(product.as_string().unwrap_or_default()),
        Err(code) => Err(code.as_string().unwrap_or_default()),
    }
}

pub async fn account_email() -> Option<String> {
    call("account_email", &[]).await.ok()?.as_string()
}

pub async fn open_account_site() {
    if in_tauri() {
        let _ = call("account_site_open", &[]).await;
    }
}

/// Calls `on_view` with every `hub://licences` event, for the page's lifetime.
pub async fn listen_licences(on_view: impl Fn(licences::View) + 'static) {
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        if let Some(view) = licences::View::read(&field(&event, "payload")) {
            on_view(view);
        }
    });
    if tauri_listen("hub://licences", &handler).await.is_ok() {
        handler.forget();
    }
}
