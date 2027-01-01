//! Install, progress and Play for each product (#18), its version (Release
//! or Development), and Repair and Uninstall from its Manage menu (#117,
//! `manage`).
//!
//! The big button follows the product's state: Install opens the "Install
//! to" dialog, a download or a repair shows as a filling bar with Pause and
//! Cancel, a paused one offers Resume, an installed one says Play. Errors say
//! what happened and what to do next. Everything shown comes from the hub
//! (`bridge`); in a plain browser it comes from `demo` instead.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge::{
    self, Availability, HubError, InstalledVersion, Job, Kept, KeptKind, Offer, Status, Step,
    UninstallReport, Version, Versions,
};
use crate::confirm::{self, TwoPress};
use crate::demo::{self, Data};
use crate::focus_by_id;
use crate::format;
use crate::licences::Licences;
use crate::manage::{self, ManageMenu};
use crate::products::{PRODUCTS, Product};

const DIALOG_INSTALL_ID: &str = "install-dialog-install";
const DIALOG_FOLDER_ID: &str = "install-dialog-folder";
const ACTION_ID: &str = "hero-action";
const DIALOG_ID: &str = "install-dialog";
const CANCEL_HINT_ID: &str = "cancel-hint";
/// How long the demo's uninstall takes, so its progress state shows.
const DEMO_UNINSTALL: std::time::Duration = std::time::Duration::from_millis(1200);

/// What the player last asked for, for an error's title and its Try again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Install,
    Play,
    Repair,
    Uninstall,
}

/// An uninstall that finished, said beside the button while the product
/// stays uninstalled. (A finished repair comes from the hub itself, as
/// `Installed { repaired }`, so a cancelled one never reads as repaired.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub report: UninstallReport,
    /// The product's folder, which kept paths are shown inside.
    pub folder: Option<String>,
}

impl Done {
    /// Whether this outcome still describes the product in `status`.
    fn fits(status: &Status) -> bool {
        matches!(status, Status::NotInstalled | Status::Uninstalling)
    }
}

/// What every product shares: which view is open, and the demo.
#[derive(Clone, Copy)]
pub struct Shell {
    /// The selected product's "Install to" dialog is open.
    pub dialog: RwSignal<bool>,
    /// Set in a plain browser: the fixture data and state shown.
    pub demo: RwSignal<Option<(Data, String)>>,
    pub settings_open: RwSignal<bool>,
    pub settings_section: RwSignal<usize>,
    pub licences: Licences,
}

impl Shell {
    pub fn new(settings_open: RwSignal<bool>, settings_section: RwSignal<usize>) -> Self {
        Self {
            dialog: RwSignal::new(false),
            demo: RwSignal::new((!bridge::in_tauri()).then(demo::initial)),
            settings_open,
            settings_section,
            licences: Licences::new(),
        }
    }

    pub fn open_account(&self) {
        // The Account section, where the tester key lives.
        self.settings_section
            .set(crate::settings::section_index("account").unwrap_or(0));
        self.settings_open.set(true);
    }
}

/// One product's state and the actions on it, shared by the hero, the
/// dialog and the demo switcher.
#[derive(Clone, Copy)]
pub struct Hub {
    pub product: &'static Product,
    pub shell: Shell,
    /// The versions the player can choose between, once the hub has said.
    pub versions: RwSignal<Option<Versions>>,
    pub installed: RwSignal<Option<InstalledVersion>>,
    /// The version a running or stopped job is for.
    target: RwSignal<Option<Version>>,
    /// Whether this PC's processor can run it.
    pub cpu_supported: RwSignal<bool>,
    /// The version picked but not installed yet. It is only a choice on
    /// screen: the hub learns it when Install or Switch is confirmed.
    pub picked: RwSignal<Option<Version>>,
    /// `None` until the hub has answered.
    pub status: RwSignal<Option<Status>>,
    pub auto_update: RwSignal<bool>,
    /// The version text of an update that can be installed.
    update: RwSignal<Option<String>>,
    /// A one-off message about the last action (a refused Pause, say).
    pub notice: RwSignal<Option<String>>,
    /// Cancel asks once more before it discards a download (#108). It
    /// disarms on Escape, after a while, or when the phase changes.
    pub confirm_cancel: TwoPress,
    /// The Manage menu (Repair, Uninstall) is open.
    pub menu_open: RwSignal<bool>,
    /// Uninstall asks once more before it removes anything, as Cancel does.
    pub confirm_uninstall: TwoPress,
    /// What the player last asked for, if anything since the hub started.
    pub action: RwSignal<Option<Action>>,
    /// Play was pressed and the hub hasn't answered: a download may have to
    /// stop first, which takes a moment.
    play_pressed: RwSignal<bool>,
    /// The last uninstall's outcome, while it still applies.
    pub done: RwSignal<Option<Done>>,
    /// The demo's progress ticker, so "Downloading" moves as a real one does.
    ticker: StoredValue<Option<IntervalHandle>>,
}

impl Hub {
    /// One for every product in the rail, in its order.
    pub fn all(shell: Shell) -> [Self; PRODUCTS.len()] {
        let hubs = std::array::from_fn(|i| Self::new(&PRODUCTS[i], shell));
        if bridge::in_tauri() {
            spawn_local(async move {
                let apply = move |view: bridge::ProductView| {
                    if let Some(hub) = hubs.iter().find(|h| h.product.id == view.product) {
                        hub.apply(view);
                    }
                };
                bridge::listen(apply).await;
                match bridge::products().await {
                    Ok(views) => views.into_iter().for_each(apply),
                    Err(e) => {
                        for hub in hubs {
                            hub.set_status(Status::Unavailable(e.message.clone()));
                        }
                    }
                }
            });
        } else if let Some((data, state)) = shell.demo.get_untracked() {
            for hub in hubs {
                hub.show_demo(data, &state);
            }
        }
        hubs
    }

    fn new(product: &'static Product, shell: Shell) -> Self {
        Self {
            product,
            shell,
            versions: RwSignal::new(None),
            installed: RwSignal::new(None),
            target: RwSignal::new(None),
            cpu_supported: RwSignal::new(true),
            picked: RwSignal::new(None),
            status: RwSignal::new(None),
            auto_update: RwSignal::new(true),
            update: RwSignal::new(None),
            notice: RwSignal::new(None),
            confirm_cancel: TwoPress::new(),
            menu_open: RwSignal::new(false),
            confirm_uninstall: TwoPress::new(),
            action: RwSignal::new(None),
            play_pressed: RwSignal::new(false),
            done: RwSignal::new(None),
            ticker: StoredValue::new(None),
        }
    }

    fn apply(&self, view: bridge::ProductView) {
        self.auto_update.set(view.auto_update);
        self.update.set(view.update);
        self.cpu_supported.set(view.cpu_supported);
        self.set_versions(view.versions, view.installed);
        self.target.set(view.target);
        self.set_status(view.status);
    }

    /// A new installed version settles the choice that led to it.
    fn set_versions(&self, versions: Versions, installed: Option<InstalledVersion>) {
        self.versions.set(Some(versions));
        if self.installed.with_untracked(|now| *now != installed) {
            self.installed.set(installed);
            self.picked.set(None);
        }
    }

    /// The version the big button is about: the player's pick, else the
    /// installed one, else the one being downloaded, else the first the
    /// product offers.
    pub fn version(&self) -> Version {
        self.picked
            .get()
            .or_else(|| self.installed.with(|i| i.as_ref().map(|i| i.version)))
            .or_else(|| self.target.get())
            .or_else(|| self.versions.get().map(Versions::first))
            .unwrap_or(Version::Release)
    }

    fn availability(&self) -> Availability {
        self.versions
            .get()
            .map_or(Availability::Available, |v| v.get(self.version()))
    }

    /// Whether the version shown can be installed on this PC.
    fn installable(&self) -> bool {
        self.cpu_supported.get() && self.availability() == Availability::Available
    }

    /// The version picked instead of the installed one, if it is another.
    fn switching_to(&self) -> Option<Version> {
        match self.installed.with(|i| i.as_ref().map(|i| i.version)) {
            Some(installed) => Some(self.version()).filter(|v| *v != installed),
            // Its record can't be read: any pick replaces it.
            None if self.status.with(has_build) => self.picked.get(),
            None => None,
        }
    }

    /// Whether the player could go back to the version they have now.
    fn can_switch_back(&self) -> bool {
        let installed = self.installed.with(|i| i.as_ref().map(|i| i.version));
        self.versions
            .get()
            .zip(installed)
            .is_some_and(|(v, installed)| v.get(installed) == Availability::Available)
    }

    /// Every new status goes through here. A change of phase (Downloading
    /// to Paused, say) disarms Cancel; a progress event, which only moves
    /// the byte counts, doesn't.
    fn set_status(&self, next: Status) {
        let moved_on = self
            .status
            .with_untracked(|now| phase_of(now.clone()) != phase_of(Some(next.clone())));
        if moved_on {
            self.confirm_cancel.disarm();
            self.confirm_uninstall.disarm();
            if !offers_menu(&phase_of(Some(next.clone()))) {
                self.menu_open.set(false);
            }
            if !Done::fits(&next) {
                self.done.set(None);
            }
            // The pick went into the stopped download, which Resume continues.
            // Play is about the version that is installed.
            if matches!(
                next,
                Status::Paused { .. }
                    | Status::Failed {
                        partial: Some(_),
                        ..
                    }
            ) {
                self.picked.set(None);
            }
        }
        self.status.set(Some(next));
    }

    pub fn show_demo(&self, data: Data, state: &str) {
        let (status, dialog) = demo::status(self.product.id, data, state);
        let (versions, installed) = demo::versions(self.product.id, data, state, &status);
        if let Some(handle) = self.ticker.get_value() {
            handle.clear();
        }
        self.ticker.set_value(None);
        if matches!(state, "downloading" | "updating" | "repairing") {
            // A progress event every 250 ms, as the engine sends them.
            let hub = *self;
            let handle = set_interval_with_handle(
                move || {
                    hub.status.update(|s| {
                        if let Some(
                            Status::Installing { done, total, .. }
                            | Status::Repairing { done, total, .. },
                        ) = s
                        {
                            *done = (*done + *total / 200).min(*total - 1);
                        }
                    })
                },
                std::time::Duration::from_millis(250),
            );
            self.ticker.set_value(handle.ok());
        }
        let scene = demo::scene(self.product.id, data, state);
        self.cpu_supported
            .set(state != "no-avx2" || self.product.needs.is_empty());
        self.target
            .set(demo::target(&status, installed.as_ref().map(|i| i.version)));
        self.set_versions(versions, installed);
        self.picked.set(scene.picked);
        self.update.set(scene.update);
        self.set_status(status);
        self.shell.dialog.set(dialog);
        self.notice.set(None);
        self.confirm_cancel.disarm();
        self.confirm_uninstall.disarm();
        self.action.set(scene.action);
        self.done.set(scene.done);
        self.menu_open.set(scene.menu);
        if scene.armed {
            self.confirm_uninstall.press();
        }
        self.shell.demo.set(Some((data, state.to_owned())));
        demo::remember(data, state);
    }

    fn demo_state(&self) -> String {
        let demo = self.shell.demo.get_untracked();
        demo.map(|(_, state)| state).unwrap_or_default()
    }

    fn demo_data(&self) -> Option<Data> {
        self.shell.demo.get_untracked().map(|(data, _)| data)
    }

    /// Shows a refused action's reason beside the button, unless the hub
    /// already shows the same error as the product's state.
    fn report(&self, result: Result<(), HubError>) {
        let shown = |e: &HubError| {
            self.status.with_untracked(
                |s| matches!(s, Some(Status::Failed { error, .. }) if error.message == e.message),
            )
        };
        self.notice
            .set(result.err().filter(|e| !shown(e)).map(|e| e.message));
    }

    /// Whether the product's current run is a repair.
    fn repairing_untracked(&self) -> bool {
        self.status.with_untracked(|s| {
            matches!(
                s,
                Some(
                    Status::Repairing { .. }
                        | Status::Paused { repair: true, .. }
                        | Status::Failed {
                            partial: Some(Job::Repair),
                            ..
                        }
                )
            )
        })
    }

    /// Installs or switches to `version`; `None` resumes a stopped download.
    pub fn install(
        &self,
        version: Option<Version>,
        folder: Option<String>,
        auto_update: Option<bool>,
    ) {
        let hub = *self;
        hub.shell.dialog.set(false);
        hub.notice.set(None);
        hub.action.set(Some(Action::Install));
        if let Some(data) = hub.demo_data() {
            let (status, _) = demo::status(hub.product.id, data, "downloading");
            hub.set_status(status);
            return;
        }
        spawn_local(async move {
            hub.report(bridge::install(hub.product.id, version, folder, auto_update).await)
        });
    }

    pub fn pause(&self) {
        let hub = *self;
        hub.confirm_cancel.disarm();
        if let Some(data) = hub.demo_data() {
            let state = if hub.repairing_untracked() {
                "repair-paused"
            } else {
                "paused"
            };
            hub.set_status(demo::status(hub.product.id, data, state).0);
            return;
        }
        spawn_local(async move { hub.report(bridge::pause(hub.product.id).await) });
    }

    /// The first press arms Cancel; a second, later press discards.
    pub fn cancel(&self) {
        let hub = *self;
        if !hub.confirm_cancel.press() {
            return;
        }
        if let Some(data) = hub.demo_data() {
            // A stopped repair leaves the product installed as it was.
            let state = if hub.repairing_untracked() {
                "installed"
            } else {
                "not-installed"
            };
            hub.set_status(demo::status(hub.product.id, data, state).0);
            return;
        }
        spawn_local(async move { hub.report(bridge::cancel(hub.product.id).await) });
    }

    pub fn play(&self) {
        let hub = *self;
        if hub.play_pressed.get_untracked() {
            return;
        }
        hub.notice.set(None);
        hub.action.set(Some(Action::Play));
        if let Some(data) = hub.demo_data() {
            hub.set_status(demo::status(hub.product.id, data, "running").0);
            return;
        }
        hub.play_pressed.set(true);
        spawn_local(async move {
            let result = bridge::play(hub.product.id).await;
            hub.play_pressed.set(false);
            hub.report(result);
        });
    }

    /// Stops a start before the product has its licence check. Nothing is
    /// lost, so it doesn't ask first.
    fn cancel_play(&self) {
        let hub = *self;
        if let Some(data) = hub.demo_data() {
            hub.set_status(demo::status(hub.product.id, data, "installed").0);
            return;
        }
        spawn_local(async move { hub.report(bridge::cancel_play(hub.product.id).await) });
    }

    /// Whether the product updates by itself.
    pub fn set_auto_update(&self, on: bool) {
        let hub = *self;
        hub.auto_update.set(on);
        if hub.demo_data().is_some() {
            return;
        }
        spawn_local(async move {
            let result = bridge::set_auto_update(hub.product.id, on).await;
            if result.is_err() {
                hub.auto_update.set(!on);
            }
            hub.report(result);
        });
    }

    /// Continues what was stopped.
    fn resume(&self, job: Job) {
        match job {
            Job::Install => self.install(None, None, None),
            Job::Repair => self.repair(),
        }
    }

    /// Checks every installed file and restores damaged ones (#21).
    pub fn repair(&self) {
        let hub = *self;
        hub.menu_open.set(false);
        hub.confirm_uninstall.disarm();
        hub.notice.set(None);
        hub.action.set(Some(Action::Repair));
        if let Some(data) = hub.demo_data() {
            hub.set_status(demo::status(hub.product.id, data, "repairing").0);
            return;
        }
        spawn_local(async move { hub.report(bridge::repair(hub.product.id).await) });
    }

    /// Uninstalls the product (#22). Call it only once the player has
    /// confirmed (`confirm_uninstall`).
    pub fn uninstall(&self) {
        let hub = *self;
        hub.menu_open.set(false);
        hub.confirm_uninstall.disarm();
        hub.notice.set(None);
        hub.action.set(Some(Action::Uninstall));
        // The folder goes with the state, so remember it for the outcome.
        let folder = hub.status.with_untracked(|s| match s {
            Some(
                Status::Installed { folder, .. }
                | Status::Running { folder }
                | Status::Failed {
                    folder: Some(folder),
                    ..
                },
            ) => Some(folder.clone()),
            _ => None,
        });
        if let Some(data) = hub.demo_data() {
            hub.set_status(Status::Uninstalling);
            set_timeout(
                move || {
                    hub.set_status(Status::NotInstalled);
                    hub.done.set(Some(Done {
                        report: demo::uninstall_report(hub.product.id, data),
                        folder,
                    }));
                },
                DEMO_UNINSTALL,
            );
            return;
        }
        spawn_local(async move {
            match bridge::uninstall(hub.product.id).await {
                Ok(report) => hub.done.set(Some(Done { report, folder })),
                Err(e) => hub.report(Err(e)),
            }
        });
    }
}

/// Whether a build is installed, whatever else is going on.
fn has_build(status: &Option<Status>) -> bool {
    matches!(
        status,
        Some(
            Status::Installed { .. }
                | Status::Starting { .. }
                | Status::Running { .. }
                | Status::Paused {
                    folder: Some(_),
                    ..
                }
                | Status::Failed {
                    folder: Some(_),
                    ..
                }
        )
    )
}

// ---- The action area under the hero title ----

fn progress_line(step: Step, done: u64, total: u64) -> String {
    let what = match step {
        Step::Checking => "Checking files",
        Step::Downloading => "Downloading",
        Step::Finishing => "Checking downloaded files",
        Step::Installing => "Installing",
    };
    if total == 0 {
        format!("{what}…")
    } else {
        format!(
            "{what} · {} of {}",
            format::bytes(done.min(total)),
            format::bytes(total)
        )
    }
}

/// A repair's line: the same figures as an install's, in a repair's words.
fn repair_line(step: Step, done: u64, total: u64) -> String {
    let what = match step {
        Step::Checking => "Checking installed files",
        Step::Downloading => "Downloading damaged files",
        Step::Finishing => "Checking repaired files",
        Step::Installing => "Putting repaired files in place",
    };
    if total == 0 {
        format!("{what}…")
    } else {
        format!(
            "{what} · {} of {}",
            format::bytes(done.min(total)),
            format::bytes(total)
        )
    }
}

/// The bar's fill as the stylesheet scales it: a fraction from 0 to 1.
fn fill(percent: u32) -> String {
    format!("--p: {}", f64::from(percent.min(100)) / 100.0)
}

fn icon(path: &'static str) -> impl IntoView {
    view! {
        <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
            <path
                d=path
                fill="none"
                stroke="currentColor"
                stroke-width="2.4"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

const DOWNLOAD_ICON: &str = "M12 3v12m0 0l-5-5m5 5l5-5M4 20h16";
const PLAY_ICON: &str = "M7 4.5v15l12-7.5z";
const RESUME_ICON: &str = "M7 4.5v15l12-7.5z";

/// The product's state without its byte counts: what decides which
/// elements are on screen. Progress changes only text and the bar's width,
/// so buttons, focus and a half-done click survive every progress event.
#[derive(Clone, PartialEq)]
enum Phase {
    Loading,
    Unavailable(String),
    NotInstalled,
    /// `repair`: getting ready to repair, not to install.
    Preparing {
        repair: bool,
    },
    /// `activating`: the files are being put in place; nothing can stop it.
    Installing {
        activating: bool,
    },
    Repairing {
        activating: bool,
    },
    Uninstalling,
    Paused {
        quota: Option<u64>,
        repair: bool,
        /// A build is installed, so Play is offered beside Resume.
        installed: bool,
    },
    /// `repaired`: a repair just finished.
    Installed {
        folder: String,
        repaired: bool,
    },
    /// The files and the licence are being checked.
    Starting,
    Running,
    Failed {
        error: HubError,
        folder: Option<String>,
        partial: Option<Job>,
    },
}

fn phase_of(status: Option<Status>) -> Phase {
    match status {
        None => Phase::Loading,
        Some(Status::Unavailable(message)) => Phase::Unavailable(message),
        Some(Status::NotInstalled) => Phase::NotInstalled,
        Some(Status::Preparing { repair }) => Phase::Preparing { repair },
        Some(Status::Installing { step, .. }) => Phase::Installing {
            activating: step == Step::Installing,
        },
        Some(Status::Repairing { step, .. }) => Phase::Repairing {
            activating: step == Step::Installing,
        },
        Some(Status::Uninstalling) => Phase::Uninstalling,
        Some(Status::Paused {
            resume_at,
            repair,
            folder,
            ..
        }) => Phase::Paused {
            quota: resume_at,
            repair,
            installed: folder.is_some(),
        },
        Some(Status::Installed { folder, repaired }) => Phase::Installed { folder, repaired },
        Some(Status::Starting { .. }) => Phase::Starting,
        Some(Status::Running { .. }) => Phase::Running,
        Some(Status::Failed {
            error,
            folder,
            partial,
        }) => Phase::Failed {
            error,
            folder,
            partial,
        },
    }
}

/// What a screen reader hears when the phase changes (never per byte).
fn announcement(phase: &Phase, name: &str) -> String {
    match phase {
        Phase::Loading | Phase::NotInstalled => String::new(),
        Phase::Unavailable(message) => message.clone(),
        Phase::Preparing { repair: false } => "Preparing the download.".into(),
        Phase::Preparing { repair: true } => "Preparing the repair.".into(),
        Phase::Installing { activating: false } => "Downloading.".into(),
        Phase::Installing { activating: true } => "Installing.".into(),
        Phase::Repairing { activating: false } => "Repairing.".into(),
        Phase::Repairing { activating: true } => "Putting the repaired files in place.".into(),
        Phase::Uninstalling => "Uninstalling.".into(),
        Phase::Paused {
            quota: None,
            repair: false,
            ..
        } => "Download paused.".into(),
        Phase::Paused {
            quota: None,
            repair: true,
            ..
        } => "Repair paused.".into(),
        Phase::Paused { quota: Some(_), .. } => {
            "Today's download limit is used up. It resumes by itself.".into()
        }
        Phase::Installed { repaired: true, .. } => "Repaired. Ready to play.".into(),
        Phase::Installed { .. } => "Installed. Ready to play.".into(),
        Phase::Starting => format!("Starting {name}. Checking your licence."),
        Phase::Running => format!("{name} is running."),
        Phase::Failed { error, .. } => error.message.clone(),
    }
}

/// Whether the product is installed, so its Manage menu (Repair,
/// Uninstall) sits beside the button.
fn offers_menu(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Installed { .. }
            | Phase::Running
            | Phase::Failed {
                folder: Some(_),
                ..
            }
    )
}

/// The version picker, the big button and what goes beside it.
#[component]
pub fn ActionArea(hub: Hub, name: Signal<String>) -> impl IntoView {
    let phase = Memo::new(move |_| phase_of(hub.status.get()));
    let switching = Memo::new(move |_| hub.switching_to());
    let has_update = Memo::new(move |_| hub.update.with(Option::is_some));
    let has_menu = Memo::new(move |_| offers_menu(&phase.get()));
    let running = Signal::derive(move || phase.get() == Phase::Running);
    // A notice is about one moment: it goes when the phase moves on.
    Effect::new(move |previous: Option<Phase>| {
        let now = phase.get();
        if previous.is_some_and(|p| p != now) {
            hub.notice.set(None);
            // A control that vanished with the old phase (Pause, Discard)
            // hands focus to the big button rather than to the page.
            request_animation_frame(|| {
                let lost = document()
                    .active_element()
                    .is_none_or(|e| e.tag_name().eq_ignore_ascii_case("body"));
                if lost {
                    focus_by_id(ACTION_ID);
                }
            });
        }
        now
    });
    // Esc puts an armed Cancel back, unless a dialog or Settings is open
    // and Esc is theirs.
    let handle = window_event_listener(ev::keydown, move |ev| {
        if ev.key() == "Escape"
            && hub.confirm_cancel.armed_untracked()
            && !hub.shell.dialog.get_untracked()
            && !hub.shell.settings_open.get_untracked()
        {
            ev.prevent_default();
            hub.confirm_cancel.disarm();
        }
    });
    on_cleanup(move || handle.remove());
    let percent = move || match hub.status.get() {
        Some(
            Status::Installing { done, total, .. }
            | Status::Repairing { done, total, .. }
            | Status::Paused { done, total, .. },
        ) => format::percent(done, total),
        _ => 0,
    };

    let button =
        move || {
            match phase.get() {
        Phase::Loading => view! {
            <button id=ACTION_ID class="action" type="button" disabled>"Checking…"</button>
        }
        .into_any(),
        Phase::Unavailable(_) => view! {
            <button id=ACTION_ID class="action action--soon" type="button" disabled>
                {icon(DOWNLOAD_ICON)}
                "Install"
            </button>
        }
        .into_any(),
        Phase::Failed {
            folder: None,
            partial: Some(job),
            error,
        } => view! {
            <button
                id=ACTION_ID
                class="action action--resume"
                type="button"
                disabled=!can_retry(&error.kind)
                on:click=move |_| hub.resume(job)
            >
                {icon(RESUME_ICON)}
                "Resume"
            </button>
        }
        .into_any(),
        Phase::NotInstalled | Phase::Failed { folder: None, .. } => view! {
            <button
                id=ACTION_ID
                class="action"
                type="button"
                disabled=move || !hub.installable()
                on:click=move |_| hub.shell.dialog.set(true)
            >
                {icon(DOWNLOAD_ICON)}
                "Install"
            </button>
        }
        .into_any(),
        Phase::Preparing { repair } => view! {
            <div
                id=ACTION_ID
                class="action action--progress is-indeterminate"
                role="progressbar"
                aria-label=if repair { "Preparing the repair" } else { "Preparing the download" }
                tabindex="-1"
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">"Preparing…"</span>
            </div>
            {(!repair).then(|| play_meanwhile(hub))}
        }
        .into_any(),
        Phase::Starting => view! {
            <div
                id=ACTION_ID
                class="action action--progress is-indeterminate"
                role="progressbar"
                aria-label="Starting"
                tabindex="-1"
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">"Starting…"</span>
            </div>
        }
        .into_any(),
        Phase::Uninstalling => view! {
            <div
                id=ACTION_ID
                class="action action--progress is-indeterminate"
                role="progressbar"
                aria-label="Uninstalling"
                tabindex="-1"
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">"Uninstalling…"</span>
            </div>
        }
        .into_any(),
        phase @ (Phase::Installing { .. } | Phase::Repairing { .. }) => {
            let downloading = phase == Phase::Installing { activating: false };
            view! {
            <div
                id=ACTION_ID
                class="action action--progress"
                role="progressbar"
                aria-label=if matches!(phase, Phase::Repairing { .. }) {
                    "Repair progress"
                } else {
                    "Install progress"
                }
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuenow=move || percent().to_string()
                tabindex="-1"
                style=move || fill(percent())
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">{move || format!("{}%", percent())}</span>
            </div>
            {downloading.then(|| play_meanwhile(hub))}
        }
        .into_any()
        }
        Phase::Paused { repair, installed, .. } => view! {
            <button
                id=ACTION_ID
                class="action action--progress action--resume"
                type="button"
                style=move || fill(percent())
                on:click=move |_| hub.resume(if repair { Job::Repair } else { Job::Install })
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">{icon(RESUME_ICON)} "Resume"</span>
            </button>
            {installed.then(|| play_button(hub, None))}
        }
        .into_any(),
        Phase::Installed { .. } | Phase::Failed { folder: Some(_), partial: None, .. }
            if switching.get().is_some() =>
        {
            let to = switching.get_untracked().map_or("", Version::label);
            view! {
                <button
                    id=ACTION_ID
                    class="action"
                    type="button"
                    disabled=move || !hub.installable()
                    on:click=move |_| hub.shell.dialog.set(true)
                >
                    {icon(DOWNLOAD_ICON)}
                    {format!("Switch to {to}")}
                </button>
            }
            .into_any()
        }
        phase @ (Phase::Installed { .. } | Phase::Failed { folder: Some(_), partial: None, .. })
            if has_update.get() && retriable(&phase) =>
        {
            view! {
                <button
                    id=ACTION_ID
                    class="action"
                    type="button"
                    on:click=move |_| hub.install(None, None, None)
                >
                    {icon(DOWNLOAD_ICON)}
                    "Update"
                </button>
                {play_button(hub, None)}
            }
            .into_any()
        }
        Phase::Installed { .. } | Phase::Failed { folder: Some(_), .. } => {
            play_button(hub, Some(ACTION_ID)).into_any()
        }
        Phase::Running => view! {
            <button id=ACTION_ID class="action action--soon" type="button" disabled>
                "Running"
            </button>
        }
        .into_any(),
    }
        };

    view! {
        <VersionPicker hub=hub phase=phase />
        <div class="action-row">
            {button}
            <Show when=move || has_menu.get()>
                <ManageMenu hub=hub running=running name=name />
            </Show>
        </div>
        <div class="hero__status">
            <Show when=move || !hub.cpu_supported.get()>
                <p class="status__line is-warning" role="status">
                    {move || format!("This PC can't run {}. {CPU_REASON}", name.get())}
                </p>
            </Show>
            <StatusDetail hub=hub phase=phase name=name />
            {move || hub.notice.get().map(|n| view! { <p class="status__notice" role="status">{n}</p> })}
        </div>
        <span class="visually-hidden" aria-live="polite">{move || announcement(&phase.get(), &name.get())}</span>
    }
}

/// Whether Update could work now: not if the last try needs a newer hub.
fn retriable(phase: &Phase) -> bool {
    !matches!(phase, Phase::Failed { error, .. } if !can_retry(&error.kind))
}

/// Play during a download, if a build is installed. The download stops for it
/// and goes on afterwards.
fn play_meanwhile(hub: Hub) -> impl IntoView {
    move || {
        hub.installed
            .with(Option::is_some)
            .then(|| play_button(hub, None))
    }
}

/// Without an ID it is the second button, beside Resume or Update.
fn play_button(hub: Hub, id: Option<&'static str>) -> impl IntoView {
    view! {
        <button
            id=id
            class="action"
            class:action--second=id.is_none()
            type="button"
            disabled=move || !hub.cpu_supported.get()
            aria-disabled=move || hub.play_pressed.get().to_string()
            on:click=move |_| hub.play()
        >
            {icon(PLAY_ICON)}
            {move || if hub.play_pressed.get() { "Starting…" } else { "Play" }}
        </button>
    }
}

/// Whether the version can be changed now: not while files are moving, the
/// product is running, or a stopped download still holds its place.
fn can_pick(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::NotInstalled | Phase::Installed { .. } | Phase::Failed { partial: None, .. }
    )
}

/// What a version is, or why it can't be chosen.
fn version_note(version: Version, availability: Availability) -> &'static str {
    match (availability, version) {
        (Availability::NotYet, _) => "Not available yet",
        (Availability::NotIncluded, _) => "Not in your licence",
        (Availability::NoLicence, _) => "Needs a licence",
        (Availability::Unchecked, _) => "Licence not checked yet",
        (Availability::Available, Version::Release) => "Finished and tested",
        (Availability::Available, Version::Development) => "Unfinished, changes often",
    }
}

/// Release or Development, as a pair of radio buttons. A version the player
/// can't have stays visible and says why.
#[component]
fn VersionPicker(hub: Hub, phase: Memo<Phase>) -> impl IntoView {
    let shown = Memo::new(move |_| {
        hub.versions
            .get()
            .filter(|_| !matches!(phase.get(), Phase::Loading | Phase::Unavailable(_)))
    });
    move || {
        shown.get().map(|versions| {
            view! {
                <fieldset class="versions">
                    <legend class="visually-hidden">"Version"</legend>
                    {Version::ALL
                        .map(|version| {
                            let availability = versions.get(version);
                            let chosen = move || hub.version() == version;
                            let off = move || {
                                availability != Availability::Available
                                    || (!can_pick(&phase.get()) && !chosen())
                            };
                            view! {
                                <label
                                    class="versions__option"
                                    class:is-chosen=move || {
                                        chosen() && availability == Availability::Available
                                    }
                                    class:is-off=off
                                >
                                    <input
                                        class="versions__input"
                                        type="radio"
                                        name="version"
                                        value=version.key()
                                        prop:checked=chosen
                                        disabled=off
                                        on:change=move |_| hub.picked.set(Some(version))
                                    />
                                    <span class="versions__name">{version.label()}</span>
                                    <span class="versions__note">
                                        {version_note(version, availability)}
                                    </span>
                                </label>
                            }
                        })
                        .collect_view()}
                </fieldset>
            }
        })
    }
}

const CPU_REASON: &str =
    "Its processor doesn't have the AVX2 and FMA instructions the program needs to start.";

/// What the product needs from the PC. The hub checks the processor; the
/// graphics card is for the player to judge.
fn needs(hub: Hub) -> impl IntoView {
    (!hub.product.needs.is_empty()).then(|| {
        view! {
            <div class="dialog__needs">
                <p class="dialog__label">"Your PC needs"</p>
                <ul>
                    {hub
                        .product
                        .needs
                        .iter()
                        .map(|need| {
                            view! {
                                <li>
                                    {need.text}
                                    {need
                                        .checked
                                        .then(|| {
                                            view! { <span class="dialog__checked">" · This PC has it"</span> }
                                        })}
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            </div>
        }
    })
}

/// Shown wherever Development is about to be installed.
const DEVELOPMENT_WARNING: &str =
    "Development is unfinished. Expect bugs and missing parts, and a new build often.";

/// Pause (when it can) and Cancel, which asks once more before it discards.
/// `repair`: the run is a repair, which leaves the installed files as they
/// were when it stops.
fn controls(hub: Hub, pausable: bool, repair: bool) -> impl IntoView {
    let (armed_label, hint) = if repair {
        (
            "Stop repair",
            "Press again to stop repairing and delete what it downloaded. Esc keeps it.",
        )
    } else {
        (
            "Discard download",
            "Press again to stop and delete what was downloaded. Esc keeps it.",
        )
    };
    view! {
        <div class="status__controls">
            {pausable
                .then(|| {
                    view! {
                        <button class="status__button" type="button" on:click=move |_| hub.pause()>
                            "Pause"
                        </button>
                    }
                })}
            <button
                class="status__button status__button--cancel"
                class:is-armed=move || hub.confirm_cancel.armed()
                type="button"
                aria-describedby=CANCEL_HINT_ID
                on:keydown=confirm::ignore_key_repeat
                on:click=move |_| hub.cancel()
            >
                {move || if hub.confirm_cancel.armed() { armed_label } else { "Cancel" }}
            </button>
        </div>
        <Show when=move || hub.confirm_cancel.armed()>
            <p id=CANCEL_HINT_ID class="status__hint" role="status">
                {hint}
            </p>
        </Show>
    }
}

/// The text and small controls beside the big button. Rebuilt only when the
/// phase changes; the byte counts update in place.
#[component]
fn StatusDetail(hub: Hub, phase: Memo<Phase>, name: Signal<String>) -> impl IntoView {
    let line = move || match hub.status.get() {
        Some(Status::Installing { step, done, total }) => progress_line(step, done, total),
        Some(Status::Repairing { step, done, total }) => repair_line(step, done, total),
        Some(Status::Paused {
            done,
            total,
            resume_at: None,
            repair,
            version,
            ..
        }) => {
            let what = if repair {
                "Repair paused".to_owned()
            } else {
                format!("{} download paused", version.label())
            };
            if total == 0 {
                what
            } else {
                format!(
                    "{what} · {} of {}",
                    format::bytes(done.min(total)),
                    format::bytes(total)
                )
            }
        }
        _ => String::new(),
    };
    move || match phase.get() {
        Phase::NotInstalled if hub.done.with(Option::is_some) => match hub.done.get() {
            Some(Done { report, folder }) => {
                view! { <Uninstalled report=report folder=folder /> }.into_any()
            }
            None => ().into_any(),
        },
        Phase::Loading | Phase::NotInstalled => {
            let meta = hub.product.meta;
            let licences = hub.shell.licences;
            view! {
                <p class="hero__meta">
                    {move || match hub.availability() {
                        Availability::Available => meta.to_owned(),
                        Availability::NotYet => format!("{} has no Release version yet.", name.get()),
                        Availability::NotIncluded => {
                            "You need a licence that includes Development.".to_owned()
                        }
                        Availability::NoLicence => {
                            format!("You need a licence to install {}.", name.get())
                        }
                        Availability::Unchecked if licences.checking() => {
                            "Checking your licence…".to_owned()
                        }
                        Availability::Unchecked => {
                            "BuildMed Hub couldn't check your licence. Check your internet connection."
                                .to_owned()
                        }
                    }}
                </p>
                {move || match hub.availability() {
                    Availability::NotIncluded | Availability::NoLicence => {
                        let open = move |_| hub.shell.open_account();
                        Some(("Open Account", Callback::new(open)))
                    }
                    Availability::Unchecked if !licences.checking() => {
                        let again = move |_| licences.check_again();
                        Some(("Check again", Callback::new(again)))
                    }
                    _ => None,
                }
                    .map(|(label, act)| {
                        view! {
                            <button
                                class="status__button hero__licence"
                                type="button"
                                on:click=move |_| act.run(())
                            >
                                {label}
                            </button>
                        }
                    })}
            }
            .into_any()
        }
        Phase::Unavailable(message) => view! { <p class="hero__meta">{message}</p> }.into_any(),
        Phase::Preparing { repair } => view! {
            <p class="status__line">
                {if repair { "Getting the repair ready…" } else { "Getting the release ready…" }}
            </p>
            {controls(hub, true, repair)}
        }
        .into_any(),
        // Activation is short and can't be stopped halfway, so it has no controls.
        Phase::Installing { activating } => view! {
            <p class="status__line">{line}</p>
            {(!activating).then(|| controls(hub, true, false))}
        }
        .into_any(),
        Phase::Repairing { activating } => view! {
            <p class="status__line">{line}</p>
            {(!activating).then(|| controls(hub, true, true))}
        }
        .into_any(),
        Phase::Uninstalling => view! {
            <p class="status__line">"Removing the installed files…"</p>
        }
        .into_any(),
        Phase::Paused {
            quota: None,
            repair,
            ..
        } => view! {
            <p class="status__line">{line}</p>
            {controls(hub, false, repair)}
        }
        .into_any(),
        Phase::Paused {
            quota: Some(at),
            repair,
            ..
        } => view! {
            <p class="status__line is-warning">
                {format!(
                    "Today's download limit is used up. The {} resumes {} by itself.",
                    if repair { "repair" } else { "download" },
                    format::resume_time(at),
                )}
            </p>
            {controls(hub, false, repair)}
        }
        .into_any(),
        Phase::Installed { folder, repaired } => view! {
            {repaired
                .then(|| {
                    view! {
                        <p class="status__done-line" role="status">
                            "Repaired. Every file matches its signed release."
                        </p>
                    }
                })}
            {move || {
                let label = hub.update.get().filter(|_| hub.switching_to().is_none())?;
                Some(view! {
                    <p class="status__line">
                        {format!("{} {label} is available.", hub.version().label())}
                    </p>
                })
            }}
            <p class="hero__meta">
                {move || match hub.installed.get() {
                    Some(i) => format!("{} {}, installed in", i.version.label(), i.label),
                    None => "Installed in".to_owned(),
                }}
            </p>
            <p class="status__folder" title=folder.clone()>{folder.clone()}</p>
        }
        .into_any(),
        Phase::Starting => view! {
            <p class="status__line">"Checking the files and your licence…"</p>
            <div class="status__controls">
                <button class="status__button" type="button" on:click=move |_| hub.cancel_play()>
                    "Cancel"
                </button>
            </div>
        }
        .into_any(),
        Phase::Running => {
            view! { <p class="status__line">{move || format!("{} is running.", name.get())}</p> }
                .into_any()
        }
        Phase::Failed {
            error,
            folder,
            partial,
        } => view! { <ErrorBox hub=hub error=error installed=folder.is_some() partial=partial /> }
            .into_any(),
    }
}

fn error_title(kind: &str, installed: bool, action: Option<Action>) -> &'static str {
    match kind {
        "in_use" => "Still in use",
        "needs_reinstall" => "Needs reinstalling",
        "no_key" => "Tester key needed",
        "key_revoked" => "Tester key revoked",
        "offline" => "Can't reach the download service",
        "quota" => "Download limit reached",
        "disk_full" => "Not enough space",
        "verification" => "Security check failed",
        "not_found" => "Not available",
        "busy" => "Busy",
        "folder" => "Can't use this folder",
        "setup" => "Setup needs repairing",
        "hub_too_old" => "Update BuildMed Hub",
        "sign_in" => "Sign in again",
        "licence" => "Licence needed",
        "licence_check" => "Couldn't check your licence",
        _ => match action {
            Some(Action::Repair) => "Couldn't repair",
            Some(Action::Uninstall) => "Couldn't uninstall",
            Some(Action::Install) => "Couldn't install",
            _ if installed => "Couldn't start",
            _ => "Couldn't install",
        },
    }
}

/// What a failed repair or uninstall can do next from its error box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Nothing here: the error says what to do.
    Nothing,
    /// The installed files failed a check: offer Repair.
    Repair,
    /// Run the same action again (after closing the product, say).
    Retry(Action),
    /// The build can't be repaired: open the menu at Uninstall.
    Uninstall,
}

/// Whether the same request could work now. Until the hub is updated, a build
/// that needs a newer one is refused every time: no Try again, no Resume.
fn can_retry(kind: &str) -> bool {
    kind != "hub_too_old"
}

/// The next step an installed product's error offers.
fn next_step(kind: &str, action: Option<Action>) -> Next {
    match (kind, action) {
        ("needs_reinstall", _) => Next::Uninstall,
        // Fixed in Settings, or by updating the hub, not by trying again.
        ("no_key" | "key_revoked" | "hub_too_old" | "sign_in" | "licence", _) => Next::Nothing,
        ("licence_check", Some(Action::Play) | None) => Next::Retry(Action::Play),
        ("verification", Some(Action::Repair)) => Next::Retry(Action::Repair),
        ("verification", Some(Action::Play) | None) => Next::Repair,
        (_, Some(Action::Repair)) => Next::Retry(Action::Repair),
        ("in_use" | "busy" | "other", Some(Action::Uninstall)) => Next::Retry(Action::Uninstall),
        _ => Next::Nothing,
    }
}

/// The error's sentence; a quota error gets its resume time in local time.
fn error_text(error: &HubError) -> String {
    match (error.kind.as_str(), error.resume_at) {
        ("quota", Some(at)) => format!(
            "Today's download limit is used up. Downloads resume {}.",
            format::resume_time(at)
        ),
        _ => error.message.clone(),
    }
}

fn details(detail: Option<String>) -> impl IntoView {
    detail.map(|detail| {
        view! {
            <details class="status__details">
                <summary>"Details"</summary>
                <p>{detail}</p>
            </details>
        }
    })
}

/// Opens where the player can fix it: the key, the sign-in or the licence.
fn settings_button(kind: &str) -> Option<&'static str> {
    match kind {
        "no_key" | "key_revoked" => Some("Open Settings"),
        "sign_in" | "licence" => Some("Open Account"),
        _ => None,
    }
}

#[component]
fn ErrorBox(hub: Hub, error: HubError, installed: bool, partial: Option<Job>) -> impl IntoView {
    let settings = settings_button(&error.kind);
    let action = hub.action.get_untracked();
    let next = if installed {
        next_step(&error.kind, action)
    } else {
        Next::Nothing
    };
    let can_retry = can_retry(&error.kind);
    let next_button = match next {
        Next::Nothing => None,
        Next::Repair => Some(
            view! {
                <button class="status__button status__button--primary" type="button" on:click=move |_| hub.repair()>
                    "Repair"
                </button>
            }
            .into_any(),
        ),
        Next::Retry(again) => Some(
            view! {
                <button
                    class="status__button"
                    type="button"
                    on:click=move |_| match again {
                        Action::Uninstall => hub.uninstall(),
                        Action::Play => hub.play(),
                        _ => hub.repair(),
                    }
                >
                    "Try again"
                </button>
            }
            .into_any(),
        ),
        Next::Uninstall => Some(
            view! {
                <button
                    class="status__button"
                    type="button"
                    aria-haspopup="menu"
                    on:click=move |_| manage::open_at(hub, manage::UNINSTALL_ID)
                >
                    "Uninstall…"
                </button>
            }
            .into_any(),
        ),
    };
    view! {
        <div class="status__error" role="alert">
            <p class="status__error-title">{error_title(&error.kind, installed, action)}</p>
            <p class="status__error-text">{error_text(&error)}</p>
            <div class="status__controls">
                {settings
                    .map(|label| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.shell.open_account()>
                                {label}
                            </button>
                        }
                    })}
                {(!installed && partial.is_none() && can_retry)
                    .then(|| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.shell.dialog.set(true)>
                                "Try again"
                            </button>
                        }
                    })}
                {next_button}
            </div>
            {partial
                .map(|job| {
                    // Without a build, Resume is the big button; "Repair" and
                    // "Try again" already continue a stopped repair.
                    let offered = matches!(next, Next::Repair | Next::Retry(Action::Repair));
                    let resume = match job {
                        Job::Install => installed.then_some("Resume download"),
                        Job::Repair => (installed && !offered).then_some("Resume repair"),
                    };
                    view! {
                        {resume
                            .filter(|_| can_retry)
                            .map(|label| {
                                view! {
                                    <button
                                        class="status__button"
                                        type="button"
                                        on:click=move |_| hub.resume(job)
                                    >
                                        {label}
                                    </button>
                                }
                            })}
                        {controls(hub, false, job == Job::Repair)}
                    }
                })}
            {details(error.detail.clone())}
        </div>
    }
}

/// The most kept entries listed before the rest are counted.
const KEPT_SHOWN: usize = 50;

/// A kept path as the player reads it: inside the product's folder, the
/// part after it; anywhere else, the whole path. Windows paths compare
/// without regard to case (`c:\` is `C:\`), and `\\?\` is ignored.
fn kept_path(path: &str, folder: Option<&str>) -> String {
    let plain = |p: &str| p.strip_prefix(r"\\?\").unwrap_or(p).to_owned();
    let path = plain(path);
    folder
        .map(plain)
        .and_then(|f| {
            let head = path.get(..f.len())?;
            head.eq_ignore_ascii_case(&f).then(|| &path[f.len()..])
        })
        .and_then(|rest| rest.strip_prefix(['\\', '/']))
        .filter(|rest| !rest.is_empty())
        .map_or_else(|| path.clone(), str::to_owned)
}

/// Why an entry was kept, in the player's words. The engine's own reason
/// stays in the entry's tooltip.
fn kept_reason(kind: KeptKind) -> &'static str {
    match kind {
        KeptKind::Unmanaged => "Not installed by BuildMed Hub",
        KeptKind::InUse => "In use, so it couldn't be removed",
        KeptKind::Other => "Couldn't be removed",
    }
}

/// What an uninstall did: done, or done but with files it kept (player data,
/// files it didn't install, or ones it couldn't remove).
#[component]
fn Uninstalled(report: UninstallReport, folder: Option<String>) -> impl IntoView {
    let kept = report.kept.len();
    let text = match (kept, report.folder_removed) {
        (0, true) => "The installed files and the product's folder were removed.".to_owned(),
        (0, false) => "The installed files were removed.".to_owned(),
        (1, _) => "The installed files were removed. One item BuildMed Hub didn't install, or couldn't remove, was kept.".to_owned(),
        (n, _) => format!(
            "The installed files were removed. {} items BuildMed Hub didn't install, or couldn't remove, were kept.",
            format::count(n as u64)
        ),
    };
    let inside = folder.clone().filter(|f| {
        report
            .kept
            .iter()
            .any(|k| kept_path(&k.path, Some(f)) != k.path)
    });
    let more = kept.saturating_sub(KEPT_SHOWN);
    let warnings = (!report.warnings.is_empty()).then(|| report.warnings.join("\n"));
    view! {
        <div class="status__done" role="status">
            <p class="status__done-title">"Uninstalled"</p>
            <p class="status__done-text">{text}</p>
            {inside
                .map(|f| {
                    view! {
                        <p class="status__kept-folder" title=f.clone()>
                            "In " <span>{f.clone()}</span>
                        </p>
                    }
                })}
            {(kept > 0)
                .then(|| {
                    view! {
                        <ul class="status__kept">
                            {report
                                .kept
                                .iter()
                                .take(KEPT_SHOWN)
                                .map(|Kept { path, kind, reason }| {
                                    view! {
                                        <li title=format!("{path}\n{reason}")>
                                            <span class="status__kept-path">
                                                {kept_path(path, folder.as_deref())}
                                            </span>
                                            <span class="status__kept-reason">{kept_reason(*kind)}</span>
                                        </li>
                                    }
                                })
                                .collect_view()}
                            {(more > 0)
                                .then(|| {
                                    view! {
                                        <li class="status__kept-reason">
                                            {format!("and {} more", format::count(more as u64))}
                                        </li>
                                    }
                                })}
                        </ul>
                    }
                })}
            {details(warnings)}
        </div>
    }
}

// ---- The "Install to" dialog ----

#[derive(Clone, PartialEq)]
enum OfferState {
    Loading,
    Ready(Offer),
    Failed(HubError),
}

/// The GOG-style "Install to" dialog: the folder, the download and
/// installed sizes, free space, and the auto-update choice.
#[component]
pub fn InstallDialog(hub: Hub, product_name: Signal<String>) -> impl IntoView {
    let offer = RwSignal::new(OfferState::Loading);
    let editing = RwSignal::new(false);
    let typed = RwSignal::new(String::new());
    let auto_update = RwSignal::new(true);
    // The player's own choice stands once made, whatever the next answer says.
    let touched = RwSignal::new(false);
    // The folder last asked about, for Try again.
    let asked = RwSignal::new(None::<String>);
    // Only the newest request's answer is shown.
    let request = StoredValue::new(0u64);
    // The last good figures, kept while a typed folder is refused, so the
    // editor stays open with the error under it.
    let last_ready = StoredValue::new(None::<Offer>);
    let folder_error = RwSignal::new(None::<String>);

    let focus_first = move || {
        request_animation_frame(move || {
            let install_ready =
                matches!(offer.get_untracked(), OfferState::Ready(o) if o.enough_space);
            if install_ready && !editing.get_untracked() {
                focus_by_id(DIALOG_INSTALL_ID);
            } else {
                focus_by_id(DIALOG_ID);
            }
        });
    };

    let version = Memo::new(move |_| hub.version());
    let switching = Memo::new(move |_| hub.switching_to());
    let load = move |folder: Option<String>| {
        let version = version.get_untracked();
        offer.set(OfferState::Loading);
        asked.set(folder.clone());
        let this = request.get_value() + 1;
        request.set_value(this);
        let show = move |o: Offer| {
            if !touched.get_untracked() {
                auto_update.set(o.auto_update);
            }
            last_ready.set_value(Some(o.clone()));
            folder_error.set(None);
            offer.set(OfferState::Ready(o));
            editing.set(false);
            focus_first();
        };
        if let Some(data) = hub.demo_data() {
            let no_space = hub
                .shell
                .demo
                .get_untracked()
                .is_some_and(|(_, state)| state == "dialog-full");
            match demo::refused_offer(hub.product.id, data, &hub.demo_state()) {
                Some(error) => offer.set(OfferState::Failed(error)),
                None => show(demo::offer(hub.product.id, version, data, no_space)),
            }
            return;
        }
        spawn_local(async move {
            let answer = bridge::offer(hub.product.id, version, folder).await;
            // A closed dialog, or a newer request, ignores this answer.
            if request.get_value() != this || !hub.shell.dialog.get_untracked() {
                return;
            }
            match answer {
                Ok(o) => show(o),
                // A refused folder: back to the editor, with the reason under it.
                Err(e) if e.kind == "folder" && asked.get_untracked().is_some() => {
                    match last_ready.get_value() {
                        Some(previous) => {
                            folder_error.set(Some(e.message));
                            offer.set(OfferState::Ready(previous));
                            editing.set(true);
                            request_animation_frame(|| focus_by_id(DIALOG_FOLDER_ID));
                        }
                        None => offer.set(OfferState::Failed(e)),
                    }
                }
                Err(e) => {
                    offer.set(OfferState::Failed(e));
                    focus_first();
                }
            }
        });
    };

    let close = move || {
        hub.shell.dialog.set(false);
        request.set_value(request.get_value() + 1);
        request_animation_frame(|| focus_by_id(ACTION_ID));
    };

    // Opening loads the figures for the default Library.
    Effect::new(move |_| {
        if hub.shell.dialog.get() {
            editing.set(false);
            touched.set(false);
            last_ready.set_value(None);
            folder_error.set(None);
            load(None);
            focus_first();
        }
    });

    let handle = window_event_listener(ev::keydown, move |ev| {
        if hub.shell.dialog.get_untracked() && ev.key() == "Escape" {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());

    let check_folder = move || load(Some(typed.get_untracked()));

    let confirm = move |_| {
        if editing.get_untracked() {
            return;
        }
        if let OfferState::Ready(o) = offer.get_untracked()
            && o.enough_space
        {
            hub.install(
                Some(version.get_untracked()),
                Some(o.library),
                Some(auto_update.get_untracked()),
            );
            request_animation_frame(|| focus_by_id(ACTION_ID));
        }
    };

    view! {
        <Show when=move || hub.shell.dialog.get()>
            <div class="dialog-backdrop" on:click=move |_| close()>
                <div
                    id=DIALOG_ID
                    class="dialog"
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby="install-dialog-title"
                    tabindex="-1"
                    on:click=|ev| ev.stop_propagation()
                >
                    <h2 id="install-dialog-title" class="dialog__title">
                        {move || if switching.get().is_some() { "Switch " } else { "Install " }}
                        <span class="dialog__product">{move || product_name.get()}</span>
                        {move || switching.get().map(|to| format!(" to {}", to.label()))}
                    </h2>
                    <Show when=move || version.get() == Version::Development>
                        <p class="dialog__caution">{DEVELOPMENT_WARNING}</p>
                    </Show>
                    <Show when=move || switching.get().is_some()>
                        <p class="dialog__hint">
                            {move || if hub.can_switch_back() {
                                "This replaces the version you have now. You can switch back."
                            } else {
                                "This replaces the version you have now."
                            }}
                        </p>
                    </Show>
                    {move || match offer.get() {
                        OfferState::Loading => {
                            view! { <p class="dialog__loading" role="status">"Checking the release…"</p> }.into_any()
                        }
                        OfferState::Failed(error) => {
                            let settings = settings_button(&error.kind);
                            view! {
                                <div class="status__error dialog__error" role="alert">
                                    <p class="status__error-title">{error_title(&error.kind, false, None)}</p>
                                    <p class="status__error-text">{error_text(&error)}</p>
                                    {settings.map(|label| view! {
                                        <div class="status__controls">
                                            <button
                                                class="status__button"
                                                type="button"
                                                on:click=move |_| {
                                                    close();
                                                    hub.shell.open_account();
                                                }
                                            >
                                                {label}
                                            </button>
                                        </div>
                                    })}
                                    {details(error.detail.clone())}
                                </div>
                            }
                            .into_any()
                        }
                        OfferState::Ready(o) => {
                            let library = o.library.clone();
                            view! {
                                <div class="dialog__field">
                                    <span class="dialog__label">"Install to"</span>
                                    <Show
                                        when=move || editing.get()
                                        fallback={
                                            let folder = o.folder.clone();
                                            let library = library.clone();
                                            move || {
                                                let library = library.clone();
                                                view! {
                                                    <div class="dialog__folder-row">
                                                        <p class="dialog__folder" title=folder.clone()>{folder.clone()}</p>
                                                        <button
                                                            class="status__button"
                                                            type="button"
                                                            // A switch stays in the folder the product is in.
                                                            hidden=move || switching.get().is_some()
                                                            on:click=move |_| {
                                                                typed.set(library.clone());
                                                                editing.set(true);
                                                                request_animation_frame(|| focus_by_id(DIALOG_FOLDER_ID));
                                                            }
                                                        >
                                                            "Change"
                                                        </button>
                                                    </div>
                                                }
                                            }
                                        }
                                    >
                                        <form
                                            class="dialog__folder-row"
                                            on:submit=move |ev| {
                                                ev.prevent_default();
                                                check_folder();
                                            }
                                        >
                                            <input
                                                id=DIALOG_FOLDER_ID
                                                class="tester-key__input dialog__input"
                                                type="text"
                                                spellcheck="false"
                                                autocomplete="off"
                                                aria-label="Library folder"
                                                prop:value=move || typed.get()
                                                aria-invalid=move || if folder_error.get().is_some() { "true" } else { "false" }
                                                aria-describedby="install-dialog-folder-error"
                                                on:input=move |ev| {
                                                    folder_error.set(None);
                                                    typed.set(event_target_value(&ev));
                                                }
                                            />
                                            <button class="status__button" type="submit">"Use folder"</button>
                                        </form>
                                        <p id="install-dialog-folder-error" class="dialog__warning" role="alert">
                                            {move || folder_error.get()}
                                        </p>
                                        <p class="dialog__hint">
                                            {format!(
                                                "A Library folder on a local drive. The product goes in a {} folder inside it. Press Use folder to check it.",
                                                hub.product.id,
                                            )}
                                        </p>
                                    </Show>
                                </div>
                                <dl class="dialog__sizes">
                                    <div>
                                        <dt>"Download size"</dt>
                                        <dd>{format::bytes(o.download_bytes)}</dd>
                                    </div>
                                    <div>
                                        <dt>"Installed size"</dt>
                                        <dd>{format::bytes(o.installed_bytes)}</dd>
                                    </div>
                                    <div class:is-short=!o.enough_space>
                                        <dt>"Free space"</dt>
                                        <dd>{o.free_bytes.map_or("Unknown".to_owned(), format::bytes)}</dd>
                                    </div>
                                    <div>
                                        <dt>"Version"</dt>
                                        <dd class="dialog__version" title=o.version.clone()>{o.version.clone()}</dd>
                                    </div>
                                </dl>
                                {(!o.enough_space)
                                    .then(|| view! {
                                        <p class="dialog__warning" role="alert">
                                            "There isn't enough free space on this drive. Free some space or choose another folder."
                                        </p>
                                    })}
                                {needs(hub)}
                                <label class="dialog__check">
                                    <input
                                        type="checkbox"
                                        prop:checked=move || auto_update.get()
                                        on:change=move |ev| {
                                            touched.set(true);
                                            auto_update.set(event_target_checked(&ev));
                                        }
                                    />
                                    <span>"Keep it up to date automatically"</span>
                                </label>
                            }
                            .into_any()
                        }
                    }}
                    <div class="dialog__actions">
                        <button class="status__button" type="button" on:click=move |_| close()>
                            "Cancel"
                        </button>
                        {move || match offer.get() {
                            OfferState::Failed(e) if !can_retry(&e.kind) => ().into_any(),
                            OfferState::Failed(_) => view! {
                                <button
                                    id=DIALOG_INSTALL_ID
                                    class="dialog__primary"
                                    type="button"
                                    on:click=move |_| load(asked.get_untracked())
                                >
                                    "Try again"
                                </button>
                            }
                            .into_any(),
                            state => {
                                let ready = matches!(&state, OfferState::Ready(o) if o.enough_space);
                                view! {
                                    <button
                                        id=DIALOG_INSTALL_ID
                                        class="dialog__primary"
                                        type="button"
                                        // While a new folder is typed, Install waits for it to be checked.
                                        disabled=move || !ready || editing.get()
                                        on:click=confirm
                                    >
                                        {move || if switching.get().is_some() { "Switch" } else { "Install" }}
                                    </button>
                                }
                                .into_any()
                            }
                        }}
                    </div>
                </div>
            </div>
        </Show>
    }
}

// ---- The demo switcher (plain browser only) ----

/// The break-ui switcher: data set and state, fixed at the bottom of the
/// window. It renders only outside the app.
#[component]
pub fn DemoSwitcher(hub: Hub) -> impl IntoView {
    move || {
        hub.shell.demo.get().map(|(data, state)| {
            let current = state.clone();
            let segment = move |d: Data, label: &'static str| {
                let state = state.clone();
                view! {
                    <button
                        type="button"
                        class="demo__segment"
                        class:is-active=data == d
                        on:click=move |_| hub.show_demo(d, &state)
                    >
                        {label}
                    </button>
                }
            };
            view! {
                <div class="demo" role="group" aria-label="Demo data">
                    {segment(Data::Demo, "Demo data")}
                    {segment(Data::Worst, "Worst case")}
                    <select
                        class="demo__select"
                        aria-label="State"
                        on:change=move |ev| hub.show_demo(data, &event_target_value(&ev))
                    >
                        {demo::STATES
                            .iter()
                            .map(|(key, label)| {
                                view! { <option value=*key selected=*key == current>{*label}</option> }
                            })
                            .collect_view()}
                    </select>
                </div>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_paths_read_from_inside_the_product_folder() {
        let folder = Some(r"D:\Library\hub-test-app");
        assert_eq!(
            kept_path(r"D:\Library\hub-test-app\Saved\a.sav", folder),
            r"Saved\a.sav"
        );
        // Outside the folder, or the folder itself, the whole path shows.
        assert_eq!(kept_path(r"E:\other\x", folder), r"E:\other\x");
        assert_eq!(
            kept_path(r"D:\Library\hub-test-app", folder),
            r"D:\Library\hub-test-app"
        );
        assert_eq!(
            kept_path(r"D:\Library\hub-test-app-old\x", folder),
            r"D:\Library\hub-test-app-old\x"
        );
        assert_eq!(kept_path(r"D:\x", None), r"D:\x");
        // Case and the `\\?\` prefix don't matter on Windows.
        assert_eq!(
            kept_path(r"\\?\d:\library\HUB-TEST-APP\Saved", folder),
            r"Saved"
        );
    }

    #[test]
    fn kept_reasons_are_in_the_players_words() {
        assert_eq!(
            kept_reason(KeptKind::Unmanaged),
            "Not installed by BuildMed Hub"
        );
        assert_eq!(
            kept_reason(KeptKind::InUse),
            "In use, so it couldn't be removed"
        );
        assert_eq!(kept_reason(KeptKind::Other), "Couldn't be removed");
    }

    #[test]
    fn an_installed_products_error_offers_the_right_next_step() {
        // Play refused damaged files: Repair restores them (#117).
        assert_eq!(next_step("verification", Some(Action::Play)), Next::Repair);
        assert_eq!(next_step("verification", None), Next::Repair);
        assert_eq!(
            next_step("verification", Some(Action::Repair)),
            Next::Retry(Action::Repair)
        );
        assert_eq!(
            next_step("offline", Some(Action::Repair)),
            Next::Retry(Action::Repair)
        );
        assert_eq!(
            next_step("in_use", Some(Action::Uninstall)),
            Next::Retry(Action::Uninstall)
        );
        assert_eq!(
            next_step("needs_reinstall", Some(Action::Repair)),
            Next::Uninstall
        );
        assert_eq!(next_step("no_key", Some(Action::Repair)), Next::Nothing);
        assert_eq!(next_step("licence", Some(Action::Play)), Next::Nothing);
        assert_eq!(
            next_step("licence_check", Some(Action::Install)),
            Next::Nothing
        );
        assert_eq!(
            next_step("licence_check", Some(Action::Play)),
            Next::Retry(Action::Play)
        );
        for action in [None, Some(Action::Play), Some(Action::Repair)] {
            assert_eq!(next_step("hub_too_old", action), Next::Nothing);
        }
        assert!(!can_retry("hub_too_old"));
        assert!(can_retry("offline"));
        // An uninstall refused as unverified isn't a Repair offer.
        assert_eq!(
            next_step("verification", Some(Action::Uninstall)),
            Next::Nothing
        );
        assert_eq!(next_step("in_use", Some(Action::Play)), Next::Nothing);
    }
}
