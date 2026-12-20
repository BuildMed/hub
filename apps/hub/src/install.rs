//! Install, progress and Play for the Hub Test App (#18), with Repair and
//! Uninstall from its Manage menu (#117, `manage`).
//!
//! The big button follows the product's state: Install opens the "Install
//! to" dialog, a download or a repair shows as a filling bar with Pause and
//! Cancel, a paused one offers Resume, an installed one says Play. Errors say
//! what happened and what to do next. Everything shown comes from the hub
//! (`bridge`); in a plain browser it comes from `demo` instead.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge::{self, HubError, Kept, Offer, Status, Step, UninstallReport};
use crate::confirm::{self, TwoPress};
use crate::demo::{self, Data};
use crate::focus_by_id;
use crate::format;
use crate::manage::{self, ManageMenu};
use crate::products::PRODUCTS;

pub const PRODUCT: &str = "hub-test-app";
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

/// A repair or uninstall that finished, said beside the button until the
/// product moves on from the state it left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Done {
    Repaired,
    /// `folder`: the product's folder, which kept paths are shown inside.
    Uninstalled {
        report: UninstallReport,
        folder: Option<String>,
    },
}

impl Done {
    /// Whether this outcome still describes the product in `status`.
    fn fits(&self, status: &Status) -> bool {
        match self {
            Done::Repaired => matches!(status, Status::Installed { .. }),
            Done::Uninstalled { .. } => {
                matches!(status, Status::NotInstalled | Status::Uninstalling)
            }
        }
    }
}

/// The Hub Test App's state and the actions on it, shared by the hero, the
/// dialog and the demo switcher.
#[derive(Clone, Copy)]
pub struct Hub {
    /// `None` until the hub has answered.
    pub status: RwSignal<Option<Status>>,
    pub auto_update: RwSignal<bool>,
    pub dialog: RwSignal<bool>,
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
    /// The last repair or uninstall's outcome, while it still applies.
    pub done: RwSignal<Option<Done>>,
    /// Set in a plain browser: the fixture data and state shown.
    pub demo: RwSignal<Option<(Data, String)>>,
    pub settings_open: RwSignal<bool>,
    pub settings_section: RwSignal<usize>,
    /// The demo's progress ticker, so "Downloading" moves as a real one does.
    ticker: StoredValue<Option<IntervalHandle>>,
}

impl Hub {
    pub fn new(settings_open: RwSignal<bool>, settings_section: RwSignal<usize>) -> Self {
        let hub = Self {
            status: RwSignal::new(None),
            auto_update: RwSignal::new(true),
            dialog: RwSignal::new(false),
            notice: RwSignal::new(None),
            confirm_cancel: TwoPress::new(),
            menu_open: RwSignal::new(false),
            confirm_uninstall: TwoPress::new(),
            action: RwSignal::new(None),
            done: RwSignal::new(None),
            demo: RwSignal::new(None),
            settings_open,
            settings_section,
            ticker: StoredValue::new(None),
        };
        if bridge::in_tauri() {
            spawn_local(async move {
                bridge::listen(move |view| hub.apply(view)).await;
                match bridge::products().await {
                    Ok(views) => views.into_iter().for_each(|v| hub.apply(v)),
                    Err(e) => hub.set_status(Status::Unavailable(e.message)),
                }
            });
        } else {
            let (data, state) = demo::initial();
            hub.show_demo(data, &state);
        }
        hub
    }

    fn apply(&self, view: bridge::ProductView) {
        if view.product == PRODUCT {
            self.auto_update.set(view.auto_update);
            self.set_status(view.status);
        }
    }

    /// Every new status goes through here. A change of phase (Downloading
    /// to Paused, say) disarms Cancel; a progress event, which only moves
    /// the byte counts, doesn't.
    fn set_status(&self, next: Status) {
        let repairing = self.action.get_untracked() == Some(Action::Repair);
        let (moved_on, repaired) = self.status.with_untracked(|now| {
            let was_repairing = match now {
                Some(Status::Repairing { .. }) => true,
                Some(Status::Preparing) => repairing,
                _ => false,
            };
            (
                phase_of(now.clone()) != phase_of(Some(next.clone())),
                was_repairing && matches!(next, Status::Installed { .. }),
            )
        });
        if moved_on {
            self.confirm_cancel.disarm();
            self.confirm_uninstall.disarm();
            if !offers_menu(&phase_of(Some(next.clone()))) {
                self.menu_open.set(false);
            }
            if !self
                .done
                .with_untracked(|d| d.as_ref().is_some_and(|d| d.fits(&next)))
            {
                self.done.set(None);
            }
        }
        if repaired {
            self.done.set(Some(Done::Repaired));
        }
        self.status.set(Some(next));
    }

    pub fn show_demo(&self, data: Data, state: &str) {
        let (status, dialog) = demo::status(data, state);
        if let Some(handle) = self.ticker.get_value() {
            handle.clear();
        }
        self.ticker.set_value(None);
        if matches!(state, "downloading" | "repairing") {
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
        let scene = demo::scene(data, state);
        self.set_status(status);
        self.dialog.set(dialog);
        self.notice.set(None);
        self.confirm_cancel.disarm();
        self.confirm_uninstall.disarm();
        self.action.set(scene.action);
        self.done.set(scene.done);
        self.menu_open.set(scene.menu);
        if scene.armed {
            self.confirm_uninstall.press();
        }
        self.demo.set(Some((data, state.to_owned())));
        demo::remember(data, state);
    }

    fn demo_data(&self) -> Option<Data> {
        self.demo.get_untracked().map(|(data, _)| data)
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
                Some(Status::Repairing { .. } | Status::Paused { repair: true, .. })
            )
        })
    }

    pub fn open_account(&self) {
        // The Account section, where the tester key lives.
        self.settings_section
            .set(crate::settings::section_index("account").unwrap_or(0));
        self.settings_open.set(true);
    }

    pub fn install(&self, folder: Option<String>, auto_update: Option<bool>) {
        let hub = *self;
        hub.dialog.set(false);
        hub.notice.set(None);
        hub.action.set(Some(Action::Install));
        if let Some(data) = hub.demo_data() {
            let (status, _) = demo::status(data, "downloading");
            hub.set_status(status);
            return;
        }
        spawn_local(async move { hub.report(bridge::install(PRODUCT, folder, auto_update).await) });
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
            hub.set_status(demo::status(data, state).0);
            return;
        }
        spawn_local(async move { hub.report(bridge::pause(PRODUCT).await) });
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
            hub.set_status(demo::status(data, state).0);
            return;
        }
        spawn_local(async move { hub.report(bridge::cancel(PRODUCT).await) });
    }

    pub fn play(&self) {
        let hub = *self;
        hub.notice.set(None);
        hub.action.set(Some(Action::Play));
        if let Some(data) = hub.demo_data() {
            hub.set_status(demo::status(data, "running").0);
            return;
        }
        spawn_local(async move { hub.report(bridge::play(PRODUCT).await) });
    }

    /// Checks every installed file and restores damaged ones (#21).
    pub fn repair(&self) {
        let hub = *self;
        hub.menu_open.set(false);
        hub.notice.set(None);
        hub.action.set(Some(Action::Repair));
        if let Some(data) = hub.demo_data() {
            hub.set_status(demo::status(data, "repairing").0);
            return;
        }
        spawn_local(async move { hub.report(bridge::repair(PRODUCT).await) });
    }

    /// Uninstalls the product (#22). Call it only once the player has
    /// confirmed (`confirm_uninstall`).
    pub fn uninstall(&self) {
        let hub = *self;
        hub.menu_open.set(false);
        hub.notice.set(None);
        hub.action.set(Some(Action::Uninstall));
        // The folder goes with the state, so remember it for the outcome.
        let folder = hub.status.with_untracked(|s| match s {
            Some(
                Status::Installed { folder }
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
                    hub.done.set(Some(Done::Uninstalled {
                        report: demo::uninstall_report(data),
                        folder,
                    }));
                },
                DEMO_UNINSTALL,
            );
            return;
        }
        spawn_local(async move {
            match bridge::uninstall(PRODUCT).await {
                Ok(report) => hub.done.set(Some(Done::Uninstalled { report, folder })),
                Err(e) => hub.report(Err(e)),
            }
        });
    }

    /// The product's name, as the hero shows it.
    fn name(&self) -> String {
        self.demo
            .get()
            .and_then(|(data, _)| demo::product_name(data))
            .map_or_else(|| product_name().to_owned(), str::to_owned)
    }
}

fn product_name() -> &'static str {
    PRODUCTS
        .iter()
        .find(|p| p.key == "test-app")
        .map_or("Hub Test App", |p| p.name)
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
    Preparing,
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
    },
    Installed(String),
    Running,
    Failed {
        error: HubError,
        folder: Option<String>,
        partial: bool,
    },
}

fn phase_of(status: Option<Status>) -> Phase {
    match status {
        None => Phase::Loading,
        Some(Status::Unavailable(message)) => Phase::Unavailable(message),
        Some(Status::NotInstalled) => Phase::NotInstalled,
        Some(Status::Preparing) => Phase::Preparing,
        Some(Status::Installing { step, .. }) => Phase::Installing {
            activating: step == Step::Installing,
        },
        Some(Status::Repairing { step, .. }) => Phase::Repairing {
            activating: step == Step::Installing,
        },
        Some(Status::Uninstalling) => Phase::Uninstalling,
        Some(Status::Paused {
            resume_at, repair, ..
        }) => Phase::Paused {
            quota: resume_at,
            repair,
        },
        Some(Status::Installed { folder }) => Phase::Installed(folder),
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
fn announcement(phase: &Phase) -> String {
    match phase {
        Phase::Loading | Phase::NotInstalled => String::new(),
        Phase::Unavailable(message) => message.clone(),
        Phase::Preparing => "Preparing the download.".into(),
        Phase::Installing { activating: false } => "Downloading.".into(),
        Phase::Installing { activating: true } => "Installing.".into(),
        Phase::Repairing { activating: false } => "Repairing.".into(),
        Phase::Repairing { activating: true } => "Putting the repaired files in place.".into(),
        Phase::Uninstalling => "Uninstalling.".into(),
        Phase::Paused {
            quota: None,
            repair: false,
        } => "Download paused.".into(),
        Phase::Paused {
            quota: None,
            repair: true,
        } => "Repair paused.".into(),
        Phase::Paused { quota: Some(_), .. } => {
            "Today's download limit is used up. It resumes by itself.".into()
        }
        Phase::Installed(_) => "Installed. Ready to play.".into(),
        Phase::Running => "Hub Test App is running.".into(),
        Phase::Failed { error, .. } => error.message.clone(),
    }
}

/// Whether the product is installed, so its Manage menu (Repair,
/// Uninstall) sits beside the button.
fn offers_menu(phase: &Phase) -> bool {
    matches!(
        phase,
        Phase::Installed(_)
            | Phase::Running
            | Phase::Failed {
                folder: Some(_),
                ..
            }
    )
}

/// The big button and what goes beside it, for the Hub Test App.
#[component]
pub fn ActionArea(hub: Hub) -> impl IntoView {
    let phase = Memo::new(move |_| phase_of(hub.status.get()));
    let has_menu = Memo::new(move |_| offers_menu(&phase.get()));
    let running = Signal::derive(move || phase.get() == Phase::Running);
    let name = Signal::derive(move || hub.name());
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
            && !hub.dialog.get_untracked()
            && !hub.settings_open.get_untracked()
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

    let button = move || {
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
            partial: true,
            ..
        } => view! {
            <button id=ACTION_ID class="action action--resume" type="button" on:click=move |_| hub.install(None, None)>
                {icon(RESUME_ICON)}
                "Resume"
            </button>
        }
        .into_any(),
        Phase::NotInstalled | Phase::Failed { folder: None, .. } => view! {
            <button id=ACTION_ID class="action" type="button" on:click=move |_| hub.dialog.set(true)>
                {icon(DOWNLOAD_ICON)}
                "Install"
            </button>
        }
        .into_any(),
        Phase::Preparing => view! {
            <div
                id=ACTION_ID
                class="action action--progress is-indeterminate"
                role="progressbar"
                aria-label="Preparing the download"
                tabindex="-1"
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">"Preparing…"</span>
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
        phase @ (Phase::Installing { .. } | Phase::Repairing { .. }) => view! {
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
        }
        .into_any(),
        Phase::Paused { repair, .. } => view! {
            <button
                id=ACTION_ID
                class="action action--progress action--resume"
                type="button"
                style=move || fill(percent())
                on:click=move |_| if repair { hub.repair() } else { hub.install(None, None) }
            >
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">{icon(RESUME_ICON)} "Resume"</span>
            </button>
        }
        .into_any(),
        Phase::Installed(_) | Phase::Failed { folder: Some(_), .. } => view! {
            <button id=ACTION_ID class="action action--play" type="button" on:click=move |_| hub.play()>
                {icon(PLAY_ICON)}
                "Play"
            </button>
        }
        .into_any(),
        Phase::Running => view! {
            <button id=ACTION_ID class="action action--soon" type="button" disabled>
                "Running"
            </button>
        }
        .into_any(),
    }
    };

    view! {
        <div class="action-row">
            {button}
            <Show when=move || has_menu.get()>
                <ManageMenu hub=hub running=running name=name />
            </Show>
        </div>
        <div class="hero__status">
            <StatusDetail hub=hub phase=phase />
            {move || hub.notice.get().map(|n| view! { <p class="status__notice" role="status">{n}</p> })}
        </div>
        <span class="visually-hidden" aria-live="polite">{move || announcement(&phase.get())}</span>
    }
}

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
fn StatusDetail(hub: Hub, phase: Memo<Phase>) -> impl IntoView {
    let line = move || match hub.status.get() {
        Some(Status::Installing { step, done, total }) => progress_line(step, done, total),
        Some(Status::Repairing { step, done, total }) => repair_line(step, done, total),
        Some(Status::Paused {
            done,
            total,
            resume_at: None,
            repair,
        }) => {
            let what = if repair { "Repair paused" } else { "Paused" };
            if total == 0 {
                what.to_owned()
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
        Phase::NotInstalled
            if hub
                .done
                .with(|d| matches!(d, Some(Done::Uninstalled { .. }))) =>
        {
            match hub.done.get() {
                Some(Done::Uninstalled { report, folder }) => {
                    view! { <Uninstalled report=report folder=folder /> }.into_any()
                }
                _ => ().into_any(),
            }
        }
        Phase::Loading | Phase::NotInstalled => {
            view! { <p class="hero__meta">"Windows · For testers"</p> }.into_any()
        }
        Phase::Unavailable(message) => view! { <p class="hero__meta">{message}</p> }.into_any(),
        Phase::Preparing => view! {
            <p class="status__line">"Getting the release ready…"</p>
            {controls(hub, true, hub.action.get_untracked() == Some(Action::Repair))}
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
        } => view! {
            <p class="status__line">{line}</p>
            {controls(hub, false, repair)}
        }
        .into_any(),
        Phase::Paused {
            quota: Some(at),
            repair,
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
        Phase::Installed(folder) => view! {
            {move || {
                hub.done
                    .with(|d| matches!(d, Some(Done::Repaired)))
                    .then(|| {
                        view! {
                            <p class="status__done-line" role="status">
                                "Repaired. Every file matches its signed release."
                            </p>
                        }
                    })
            }}
            <p class="hero__meta">"Installed in"</p>
            <p class="status__folder" title=folder.clone()>{folder.clone()}</p>
        }
        .into_any(),
        Phase::Running => {
            view! { <p class="status__line">"Hub Test App is running."</p> }.into_any()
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
        _ => match action {
            Some(Action::Repair) => "Couldn't repair",
            Some(Action::Uninstall) => "Couldn't uninstall",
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

/// The next step an installed product's error offers.
fn next_step(kind: &str, action: Option<Action>) -> Next {
    match (kind, action) {
        ("needs_reinstall", _) => Next::Uninstall,
        // A key problem is fixed in Settings, not by trying again.
        ("no_key" | "key_revoked", _) => Next::Nothing,
        ("verification", Some(Action::Repair)) => Next::Retry(Action::Repair),
        ("verification", _) => Next::Repair,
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

#[component]
fn ErrorBox(hub: Hub, error: HubError, installed: bool, partial: bool) -> impl IntoView {
    let needs_key = matches!(error.kind.as_str(), "no_key" | "key_revoked");
    let action = hub.action.get_untracked();
    let next = if installed {
        next_step(&error.kind, action)
    } else {
        Next::Nothing
    };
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
                {needs_key
                    .then(|| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.open_account()>
                                "Open Settings"
                            </button>
                        }
                    })}
                {(!installed && !partial)
                    .then(|| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.dialog.set(true)>
                                "Try again"
                            </button>
                        }
                    })}
                {next_button}
            </div>
            {partial.then(|| controls(hub, false, false))}
            {details(error.detail.clone())}
        </div>
    }
}

/// The most kept entries listed before the rest are counted.
const KEPT_SHOWN: usize = 50;

/// A kept path as the player reads it: inside the product's folder, the
/// part after it; anywhere else, the whole path.
fn kept_path(path: &str, folder: Option<&str>) -> String {
    folder
        .and_then(|f| path.strip_prefix(f))
        .and_then(|rest| rest.strip_prefix(['\\', '/']))
        .filter(|rest| !rest.is_empty())
        .map_or_else(|| path.to_owned(), str::to_owned)
}

/// Why an entry was kept, in the player's words. The engine's own reason
/// stays in the entry's tooltip.
fn kept_reason(reason: &str) -> &'static str {
    if reason.contains("unmanaged") || reason.contains("not a managed") {
        "Not installed by BuildMed Hub"
    } else if ["os error 32", "os error 33", "being used"]
        .iter()
        .any(|s| reason.contains(s))
    {
        "In use, so it couldn't be removed"
    } else {
        "Couldn't be removed"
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
                                .map(|Kept { path, reason }| {
                                    view! {
                                        <li title=format!("{path}\n{reason}")>
                                            <span class="status__kept-path">
                                                {kept_path(path, folder.as_deref())}
                                            </span>
                                            <span class="status__kept-reason">{kept_reason(reason)}</span>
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

    let load = move |folder: Option<String>| {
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
                .demo
                .get_untracked()
                .is_some_and(|(_, state)| state == "dialog-full");
            show(demo::offer(data, no_space));
            return;
        }
        spawn_local(async move {
            let answer = bridge::offer(PRODUCT, folder).await;
            // A closed dialog, or a newer request, ignores this answer.
            if request.get_value() != this || !hub.dialog.get_untracked() {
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
        hub.dialog.set(false);
        request.set_value(request.get_value() + 1);
        request_animation_frame(|| focus_by_id(ACTION_ID));
    };

    // Opening loads the figures for the default Library.
    Effect::new(move |_| {
        if hub.dialog.get() {
            editing.set(false);
            touched.set(false);
            last_ready.set_value(None);
            folder_error.set(None);
            load(None);
            focus_first();
        }
    });

    let handle = window_event_listener(ev::keydown, move |ev| {
        if hub.dialog.get_untracked() && ev.key() == "Escape" {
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
            hub.install(Some(o.library), Some(auto_update.get_untracked()));
            request_animation_frame(|| focus_by_id(ACTION_ID));
        }
    };

    view! {
        <Show when=move || hub.dialog.get()>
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
                        "Install "
                        <span class="dialog__product">{move || product_name.get()}</span>
                    </h2>
                    {move || match offer.get() {
                        OfferState::Loading => {
                            view! { <p class="dialog__loading" role="status">"Checking the release…"</p> }.into_any()
                        }
                        OfferState::Failed(error) => {
                            let needs_key = matches!(error.kind.as_str(), "no_key" | "key_revoked");
                            view! {
                                <div class="status__error dialog__error" role="alert">
                                    <p class="status__error-title">{error_title(&error.kind, false, None)}</p>
                                    <p class="status__error-text">{error_text(&error)}</p>
                                    {needs_key.then(|| view! {
                                        <div class="status__controls">
                                            <button
                                                class="status__button"
                                                type="button"
                                                on:click=move |_| {
                                                    close();
                                                    hub.open_account();
                                                }
                                            >
                                                "Open Settings"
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
                                            "A Library folder on a local drive. The product goes in a hub-test-app folder inside it. Press Use folder to check it."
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
                                        "Install"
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
        hub.demo.get().map(|(data, state)| {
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
    }

    #[test]
    fn kept_reasons_are_in_the_players_words() {
        assert_eq!(
            kept_reason("unmanaged entry in product folder"),
            "Not installed by BuildMed Hub"
        );
        assert_eq!(
            kept_reason(
                "The process cannot access the file because it is being used by another process. (os error 32)"
            ),
            "In use, so it couldn't be removed"
        );
        assert_eq!(
            kept_reason("Access is denied. (os error 5)"),
            "Couldn't be removed"
        );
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
        assert_eq!(next_step("in_use", Some(Action::Play)), Next::Nothing);
    }
}
