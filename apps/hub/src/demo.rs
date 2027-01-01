//! Demo data for `trunk serve`, outside the app (break-ui; #18 screenshots).
//!
//! In the BuildMed Hub app the product state comes from the engine. In a
//! plain browser there is no engine, so the page shows fixtures instead,
//! chosen with `?data=demo|worst&state=<state>` and a small switcher at the
//! bottom of the window. The switcher never renders inside the app.

use crate::account::{Code, Message, Model, Phase};
use crate::bridge::{
    Availability, DownloadPrefs, HubError, InstalledVersion, Job, Kept, KeptKind, LibraryInfo,
    Offer, Prefs, Status, Step, UninstallReport, Version, Versions,
};
use crate::install::{Action, Done};
use crate::licences;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Data {
    Demo,
    Worst,
}

impl Data {
    pub fn key(self) -> &'static str {
        match self {
            Data::Demo => "demo",
            Data::Worst => "worst",
        }
    }
}

/// The states the switcher offers, by URL key and label.
pub const STATES: [(&str, &str); 60] = [
    ("empty", "Empty library"),
    ("not-installed", "Not installed"),
    ("dialog", "Install to"),
    ("dialog-full", "Install to: no space"),
    ("preparing", "Preparing"),
    ("downloading", "Downloading"),
    ("installing", "Installing"),
    ("paused", "Paused"),
    ("quota", "Daily quota"),
    ("no-key", "No key"),
    ("key-revoked", "Key revoked"),
    ("offline", "Offline"),
    ("disk-full", "Disk full"),
    ("verification", "Verification"),
    ("installed", "Installed"),
    ("starting", "Starting"),
    ("licence-offline", "Play: licence not checked"),
    ("licence-needed", "Play: licence needed"),
    ("start-failed", "Play: didn't start"),
    ("running", "Running"),
    // Repair and Uninstall (#117).
    ("menu", "Manage menu"),
    ("running-menu", "Manage menu: running"),
    ("uninstall-confirm", "Uninstall: confirm"),
    ("repairing", "Repairing"),
    ("repair-paused", "Repair paused"),
    ("repaired", "Repaired"),
    ("repair-failed", "Repair: offline"),
    ("launch-failed", "Play: files damaged"),
    ("repair-stopped", "Play: repair stopped"),
    ("in-use", "Uninstall: in use"),
    ("needs-reinstall", "Needs reinstall"),
    ("uninstalling", "Uninstalling"),
    ("uninstalled", "Uninstalled"),
    // Updates (#20).
    ("update", "Update available"),
    ("updating", "Updating"),
    // Versions.
    ("not-included", "Development: not in licence"),
    ("no-licence", "No licence"),
    ("licence-ended", "Licence ended"),
    ("licence-unchecked", "Licence not checked"),
    ("development", "Development installed"),
    ("switch", "Switch version"),
    ("switch-paused", "Switch version: paused"),
    ("switch-failed", "Switch version: failed"),
    ("dialog-switch", "Switch version: dialog"),
    ("no-avx2", "Processor not supported"),
    ("hub-too-old", "Hub too old"),
    ("hub-too-old-stopped", "Hub too old: download stopped"),
    ("dialog-hub-too-old", "Install to: hub too old"),
    // Sign-in (#120): the product states above are all signed in.
    ("signed-out", "Sign-in: signed out"),
    ("signing-in", "Sign-in: waiting for browser"),
    ("sign-in-ports", "Sign-in: ports busy"),
    ("sign-in-browser", "Sign-in: no browser"),
    ("sign-in-timeout", "Sign-in: timed out"),
    ("sign-in-rejected", "Sign-in: rejected"),
    ("sign-in-offline", "Sign-in: offline"),
    ("sign-in-store", "Sign-in: store failed"),
    ("session-ended", "Sign-in: session ended"),
    ("signed-out-here", "Sign-in: after Sign out"),
    ("sign-out-failed", "Account: Sign out failed"),
    ("no-accounts", "Account: not set up"),
];

fn query() -> web_sys::UrlSearchParams {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    web_sys::UrlSearchParams::new_with_str(&search).expect("a query string")
}

/// The Settings section to open at load (`?settings=library`), for
/// screenshots of each section.
pub fn settings_section() -> Option<String> {
    query().get("settings")
}

pub fn initial() -> (Data, String) {
    let q = query();
    let data = match q.get("data").as_deref() {
        Some("worst") => Data::Worst,
        _ => Data::Demo,
    };
    let state = q
        .get("state")
        .filter(|s| STATES.iter().any(|(k, _)| k == s))
        .unwrap_or_else(|| "not-installed".to_owned());
    (data, state)
}

/// The product whose tile the demo starts on (`?product=medsim`).
pub fn initial_product() -> String {
    query()
        .get("product")
        .unwrap_or_else(|| "hub-test-app".to_owned())
}

/// Keeps the choice in the URL, so a reload shows the same state.
pub fn remember(data: Data, state: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let mut url = format!("?data={}&state={state}", data.key());
    if let Some(product) = query().get("product") {
        url.push_str(&format!("&product={product}"));
    }
    if let Some(section) = settings_section() {
        url.push_str(&format!("&settings={section}"));
    }
    if let Ok(history) = window.history() {
        let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url));
    }
}

/// The product name the hero shows: the worst case is the longest a release
/// record allows a product name to be plausibly.
pub fn product_name(data: Data) -> Option<&'static str> {
    match data {
        Data::Demo => None,
        Data::Worst => {
            Some("Laparoscopic Cholecystectomy Trainer: Advanced Suturing and Knot-Tying Module")
        }
    }
}

fn folder(product: &str, data: Data) -> String {
    match data {
        Data::Demo => format!(r"C:\Program Files\BuildMed\Library\{product}"),
        Data::Worst => format!(
            r"D:\Users\Aleksandra Wiśniewska-Kowalczyk\Documents\BuildMed Library on the external SSD (Samsung T7 Shield 4TB)\{product}"
        ),
    }
}

/// The versions on offer and the one installed. MedSim has no Release yet;
/// the test app has both.
pub fn versions(
    product: &str,
    data: Data,
    state: &str,
    status: &Status,
) -> (Versions, Option<InstalledVersion>) {
    let medsim = product == "medsim";
    let versions = Versions {
        release: match state {
            _ if medsim => Availability::NotYet,
            "no-licence" | "licence-ended" => Availability::NoLicence,
            "licence-unchecked" => Availability::Unchecked,
            _ => Availability::Available,
        },
        development: match state {
            "not-included" => Availability::NotIncluded,
            "no-licence" | "licence-ended" => Availability::NoLicence,
            "licence-unchecked" => Availability::Unchecked,
            _ => Availability::Available,
        },
    };
    let version = if medsim || state == "development" {
        Version::Development
    } else {
        Version::Release
    };
    let on_disk = matches!(
        status,
        Status::Installed { .. }
            | Status::Starting { .. }
            | Status::Running { .. }
            | Status::Repairing { .. }
            | Status::Paused {
                folder: Some(_),
                ..
            }
            | Status::Failed {
                folder: Some(_),
                ..
            }
    );
    let on_disk = on_disk || state == "updating";
    let installed = on_disk.then(|| InstalledVersion {
        version,
        label: label(version, data).to_owned(),
    });
    (versions, installed)
}

/// The version a job in the demo is for, where the status says.
pub fn target(status: &Status, installed: Option<Version>) -> Option<Version> {
    match status {
        Status::Installing { .. } => installed,
        Status::Paused { version, .. } => Some(*version),
        _ => None,
    }
}

fn label(version: Version, data: Data) -> &'static str {
    match (data, version) {
        (Data::Demo, Version::Release) => "1.0.0",
        (Data::Demo, Version::Development) => "2026.12.30",
        (Data::Worst, _) => "12.104.3-rc.17+build.2026.12.19-0001",
    }
}

const HUB_TOO_OLD: &str =
    "This version needs BuildMed Hub 0.3.0 or newer. Update BuildMed Hub first.";

/// Why the "Install to" dialog has nothing to offer in `state`, if so.
pub fn refused_offer(product: &str, data: Data, state: &str) -> Option<HubError> {
    (state == "dialog-hub-too-old").then(|| error(product, "hub_too_old", HUB_TOO_OLD, data))
}

pub fn offer(product: &str, version: Version, data: Data, no_space: bool) -> Offer {
    let path = folder(product, data);
    let library = path
        .trim_end_matches(product)
        .trim_end_matches('\\')
        .to_owned();
    match data {
        Data::Demo => Offer {
            version: label(version, data).into(),
            library,
            folder: path,
            download_bytes: 2_412_544,
            installed_bytes: 6_815_744,
            free_bytes: Some(if no_space {
                41_943_040
            } else {
                412_316_860_416
            }),
            enough_space: !no_space,
            auto_update: true,
        },
        Data::Worst => Offer {
            version: label(version, data).into(),
            library,
            folder: path,
            // MedSim-sized and larger: a 180 GB download into a 1.2 TB install.
            download_bytes: 197_568_495_616,
            installed_bytes: 1_319_413_953_331,
            free_bytes: if no_space { Some(3_221_225_472) } else { None },
            enough_space: !no_space,
            auto_update: false,
        },
    }
}

fn error(product: &str, kind: &str, message: &str, data: Data) -> HubError {
    let mut e = HubError::new(kind, message);
    if data == Data::Worst {
        e.detail = Some(format!(
            r"chunks/9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 couldn't be fetched: the download service is unavailable: error sending request for url (https://buildmed-hub-worker.example.workers.dev/chunks/9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08) at {}",
            folder(product, data)
        ));
    }
    e
}

/// The product's status for a switcher state, and whether the dialog opens.
pub fn status(product: &str, data: Data, state: &str) -> (Status, bool) {
    let total = match data {
        Data::Demo => 6_815_744,
        Data::Worst => 1_319_413_953_331,
    };
    let done = total / 100 * 37 + 1;
    let failed = |kind, message| Status::Failed {
        error: error(product, kind, message, data),
        folder: None,
        partial: None,
    };
    // An installed product's failure: Play still works.
    let failed_installed = |kind, message| Status::Failed {
        error: error(product, kind, message, data),
        folder: Some(folder(product, data)),
        partial: None,
    };
    let resume_at = {
        let now = (js_sys::Date::now() / 1000.0) as u64;
        now - now % 86_400 + 86_400 + 60
    };
    let status = match state {
        "empty" => Status::Unavailable(
            "Product downloads aren't set up in this build of BuildMed Hub yet.".into(),
        ),
        "preparing" => Status::Preparing { repair: false },
        "downloading" | "updating" => Status::Installing {
            step: Step::Downloading,
            done,
            total,
        },
        "installing" => Status::Installing {
            step: Step::Installing,
            done: total,
            total,
        },
        "paused" => Status::Paused {
            version: Version::Development,
            folder: None,
            done,
            total,
            resume_at: None,
            repair: false,
        },
        "switch-paused" => Status::Paused {
            version: Version::Development,
            folder: Some(folder(product, data)),
            done,
            total,
            resume_at: None,
            repair: false,
        },
        "switch-failed" => Status::Failed {
            error: error(
                product,
                "offline",
                "BuildMed Hub can't reach the download service. Check your internet connection, then try again.",
                data,
            ),
            folder: Some(folder(product, data)),
            partial: Some(Job::Install),
        },
        "quota" => Status::Paused {
            version: Version::Development,
            folder: None,
            done,
            total,
            resume_at: Some(resume_at),
            repair: false,
        },
        "repairing" => Status::Repairing {
            step: Step::Downloading,
            done,
            total,
        },
        "repair-paused" => Status::Paused {
            version: Version::Release,
            folder: Some(folder(product, data)),
            done,
            total,
            resume_at: None,
            repair: true,
        },
        "repair-failed" => failed_installed(
            "offline",
            "BuildMed Hub can't reach the download service. Check your internet connection, then try again.",
        ),
        "launch-failed" => failed_installed(
            "verification",
            "The installed files failed their security check, so the product wasn't started. Repair it to restore them.",
        ),
        "repair-stopped" => Status::Failed {
            error: error(
                product,
                "verification",
                "The installed files failed their security check, so the product wasn't started. Repair it to restore them.",
                data,
            ),
            folder: Some(folder(product, data)),
            partial: Some(Job::Repair),
        },
        "hub-too-old" => failed_installed("hub_too_old", HUB_TOO_OLD),
        "hub-too-old-stopped" => Status::Failed {
            error: error(product, "hub_too_old", HUB_TOO_OLD, data),
            folder: None,
            partial: Some(Job::Install),
        },
        "starting" => Status::Starting {
            folder: folder(product, data),
        },
        "licence-offline" => failed_installed(
            "licence_check",
            "Your licence is checked online each time this product starts, and BuildMed can't be reached. Check your internet connection, then try again.",
        ),
        "licence-needed" => failed_installed(
            "licence",
            "You need a licence that includes Development to play this version.",
        ),
        "start-failed" => failed_installed(
            "other",
            "The product didn't start as it should, so BuildMed Hub closed it. Try again; if it keeps happening, repair it.",
        ),
        "in-use" => failed_installed(
            "in_use",
            "The product is still running, or something it started still has its files open. Close it, then try again.",
        ),
        "needs-reinstall" => failed_installed(
            "needs_reinstall",
            "The installed files can't be checked against their signed record, so they can't be repaired. Uninstall the product, then install it again.",
        ),
        "uninstalling" => Status::Uninstalling,
        "uninstalled" => Status::NotInstalled,
        "menu" | "uninstall-confirm" | "repaired" => Status::Installed {
            folder: folder(product, data),
            repaired: state == "repaired",
        },
        "running-menu" => Status::Running {
            folder: folder(product, data),
        },
        "no-key" => failed(
            "no_key",
            "A tester key is needed to download products. Paste the key you were given in Settings, Account.",
        ),
        "key-revoked" => failed(
            "key_revoked",
            "Your tester key was revoked. Ask BuildMed for a new one, then paste it in Settings, Account.",
        ),
        "offline" => failed(
            "offline",
            "BuildMed Hub can't reach the download service. Check your internet connection, then try again.",
        ),
        "disk-full" => failed(
            "disk_full",
            "There isn't enough free space in this Library. Free some space or choose another folder.",
        ),
        "verification" => failed(
            "verification",
            "A download failed its security check, so nothing was installed. Try again; if it keeps happening, tell BuildMed.",
        ),
        "installed" | "update" | "development" | "switch" | "dialog-switch" | "sign-out-failed"
        | "no-accounts" => Status::Installed {
            folder: folder(product, data),
            repaired: false,
        },
        "running" => Status::Running {
            folder: folder(product, data),
        },
        _ => Status::NotInstalled,
    };
    (status, state.starts_with("dialog"))
}

/// What else a switcher state shows besides the product's status (#117).
pub struct Scene {
    /// The Manage menu is open.
    pub menu: bool,
    /// Uninstall is armed for its second press.
    pub armed: bool,
    pub done: Option<Done>,
    /// What the player last asked for, which titles the error.
    pub action: Option<Action>,
    /// The version picked but not installed.
    pub picked: Option<Version>,
    /// The version text of an update.
    pub update: Option<String>,
}

pub fn scene(product: &str, data: Data, state: &str) -> Scene {
    let action = match state {
        "repairing" | "repair-paused" | "repaired" | "repair-failed" | "needs-reinstall" => {
            Some(Action::Repair)
        }
        "in-use" | "uninstalling" | "uninstalled" => Some(Action::Uninstall),
        "launch-failed" | "repair-stopped" | "licence-offline" | "licence-needed"
        | "start-failed" => Some(Action::Play),
        "switch-failed" => Some(Action::Install),
        _ => None,
    };
    let done = match state {
        "uninstalled" => Some(Done {
            report: uninstall_report(product, data),
            folder: Some(folder(product, data)),
        }),
        _ => None,
    };
    Scene {
        menu: matches!(state, "menu" | "running-menu" | "uninstall-confirm"),
        armed: state == "uninstall-confirm",
        done,
        action,
        picked: (state.ends_with("switch") && product != "medsim").then_some(Version::Development),
        update: (state == "update").then(|| match data {
            Data::Demo => "1.0.1".to_owned(),
            Data::Worst => "12.104.3-rc.18+build.2026.12.30-0002".to_owned(),
        }),
    }
}

/// What an uninstall reports: the demo keeps a saves folder the player
/// made; the worst case keeps many entries with long, non-Latin paths and a
/// warning.
pub fn uninstall_report(product: &str, data: Data) -> UninstallReport {
    // The kind as the hub classifies the engine's reason.
    let kept = |path: String, reason: &str| Kept {
        path,
        kind: if reason.contains("unmanaged") {
            KeptKind::Unmanaged
        } else if reason.contains("in use") {
            KeptKind::InUse
        } else {
            KeptKind::Other
        },
        reason: reason.to_owned(),
    };
    let root = folder(product, data);
    match data {
        Data::Demo => UninstallReport {
            folder_removed: false,
            kept: vec![kept(
                format!(r"{root}\Saved"),
                "unmanaged entry in product folder",
            )],
            warnings: Vec::new(),
        },
        Data::Worst => {
            let mut list = vec![
                kept(
                    format!(
                        r"{root}\Saved\Profiles\Aleksandra Wiśniewska-Kowalczyk\Laparoscopic Cholecystectomy Trainer – session recordings (do not delete)"
                    ),
                    "unmanaged entry in product folder",
                ),
                kept(
                    format!(
                        r"{root}\builds\2026.12.19-0001\Binaries\Win64\MedSim-Win64-Shipping.exe"
                    ),
                    "file or folder in use",
                ),
                kept(
                    format!(r"{root}\医学シミュレーション\🩺 メモ.txt"),
                    "unmanaged entry in product folder",
                ),
                kept(
                    format!(
                        r"{root}\ScreenshotsFromTheTrainingSessionWithNoSpacesAnywhereSoItCannotWrapAtAWordBoundary"
                    ),
                    "unmanaged folder in builds",
                ),
            ];
            list.push(kept(
                format!(r"{root}\Saved\Config\Windows\GameUserSettings.ini"),
                "Access is denied. (os error 5)",
            ));
            for n in 1..=60 {
                list.push(kept(
                    format!(r"{root}\Saved\Logs\MedSim-backup-2026.12.{n:02}-04.17.52.log"),
                    "unmanaged entry in product folder",
                ));
            }
            UninstallReport {
                folder_removed: false,
                kept: list,
                warnings: vec![
                    r"updating the Hub index: C:\ProgramData\BuildMed\Hub\state\index\index.json: Access is denied. (os error 5)".to_owned(),
                ],
            }
        }
    }
}

// ---- Sign-in (#120) ----

/// The account for a switcher state: signed in unless the state is about
/// signing in. Sign-in has no player data to stretch (the engine sends only
/// a status and a fixed code), so the worst case is the window: its
/// smallest size and 200% zoom.
pub fn account(state: &str) -> Model {
    let with = |phase, message| {
        let mut model = Model::new(phase);
        model.message = message;
        model
    };
    let failed = |code| with(Phase::SignedOut, Some(Message::Failed(code)));
    match state {
        "signed-out" => Model::new(Phase::SignedOut),
        "signing-in" => Model::new(Phase::SigningIn),
        "sign-in-ports" => failed(Code::PortsBusy),
        "sign-in-browser" => failed(Code::Browser),
        "sign-in-timeout" => failed(Code::TimedOut),
        "sign-in-rejected" => failed(Code::Rejected),
        "sign-in-offline" => failed(Code::Unavailable),
        "sign-in-store" => failed(Code::Store),
        "session-ended" => with(Phase::SignedOut, Some(Message::Ended)),
        "signed-out-here" => with(Phase::SignedOut, Some(Message::SignedOutHere)),
        "sign-out-failed" => {
            let mut model = Model::new(Phase::SignedIn);
            model.sign_out_error = Some(Code::Store);
            model
        }
        "no-accounts" => Model::new(Phase::NotConfigured),
        _ => Model::new(Phase::SignedIn),
    }
}

// ---- Licences (#88, #128) ----

pub fn email(data: Data) -> &'static str {
    match data {
        Data::Demo => "ana.silva@example.com",
        Data::Worst => {
            "bartholomew.fitzgerald-vandenberghe@northwind-industries-holdings.example.com"
        }
    }
}

pub fn licences(state: &str) -> licences::View {
    use licences::State;
    let (known, development, ends_at) = match state {
        "no-licence" => (State::None, false, None),
        "licence-ended" => (State::Ended, true, Some(1_798_675_200)),
        "licence-unchecked" => (State::Unknown, false, None),
        "not-included" => (State::Current, false, None),
        _ => (State::Current, true, Some(1_806_364_800)),
    };
    licences::View {
        checking: false,
        error: (state == "licence-unchecked").then_some(Code::Offline),
        products: vec![licences::ProductLicence {
            product: "medsim".into(),
            state: known,
            development,
            ends_at,
        }],
    }
}

// ---- Settings (#36) ----

fn library(path: &str, used: u64, free: Option<u64>, products: &[&str]) -> LibraryInfo {
    LibraryInfo {
        path: path.to_owned(),
        is_default: false,
        is_machine: false,
        available: true,
        free_bytes: free,
        used_bytes: used,
        products: products.iter().map(|p| (*p).to_owned()).collect(),
    }
}

/// Settings' Library list.
pub fn libraries(data: Data) -> Vec<LibraryInfo> {
    match data {
        Data::Demo => vec![
            LibraryInfo {
                is_default: true,
                is_machine: true,
                ..library(
                    r"C:\Program Files\BuildMed\Library",
                    6_815_744,
                    Some(412_316_860_416),
                    &["hub-test-app"],
                )
            },
            library(r"D:\BuildMed Library", 0, Some(1_717_986_918_400), &[]),
        ],
        Data::Worst => vec![
            LibraryInfo {
                is_machine: true,
                ..library(
                    r"C:\Program Files\BuildMed\Library",
                    1_319_413_953_331,
                    Some(0),
                    &["medsim", "hub-test-app"],
                )
            },
            LibraryInfo {
                is_default: true,
                ..library(
                    r"D:\Users\Aleksandra Wiśniewska-Kowalczyk\Documents\BuildMed Library on the external SSD (Samsung T7 Shield 4TB)",
                    18_446_744_073_709,
                    Some(18_446_744_073_709_551),
                    &[
                        "medsim",
                        "laparoscopic-cholecystectomy-trainer-advanced-suturing-module",
                        "hub-test-app",
                    ],
                )
            },
            library(
                r"E:\BuildMedLibraryWithAnExtremelyLongFolderNameThatHasNoSpacesAnywhereSoItCannotWrapAtAWordBoundaryAndMustBreakSomewhereElse",
                1,
                Some(1023),
                &["x"],
            ),
            library(r"F:\医学シミュレーション\🩺 ライブラリ", 0, None, &[]),
            library(r"Z:\", 0, Some(512), &[]),
            LibraryInfo {
                available: false,
                ..library(r"G:\Removable drive\BuildMed Library", 0, None, &["medsim"])
            },
        ],
    }
}

/// The Settings choices and version.
pub fn prefs(data: Data) -> Prefs {
    match data {
        Data::Demo => Prefs {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            downloads: DownloadPrefs {
                auto_update: true,
                limit: None,
            },
            starts_with_windows: false,
        },
        Data::Worst => Prefs {
            version: "12.104.3-rc.17+build.2026.12.19-0001".to_owned(),
            downloads: DownloadPrefs {
                auto_update: false,
                limit: Some(64 * 1024),
            },
            starts_with_windows: true,
        },
    }
}
