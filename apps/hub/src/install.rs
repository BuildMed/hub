//! Install, progress and Play for the Hub Test App (#18).
//!
//! The big button follows the product's state: Install opens the "Install
//! to" dialog, a download shows as a filling bar with Pause and Cancel, a
//! paused one offers Resume, an installed one says Play. Errors say what
//! happened and what to do next. Everything shown comes from the hub
//! (`bridge`); in a plain browser it comes from `demo` instead.

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge::{self, HubError, Offer, Status, Step};
use crate::demo::{self, Data};
use crate::focus_by_id;
use crate::format;

pub const PRODUCT: &str = "hub-test-app";
const DIALOG_INSTALL_ID: &str = "install-dialog-install";
const DIALOG_FOLDER_ID: &str = "install-dialog-folder";
const ACTION_ID: &str = "hero-action";
const DIALOG_ID: &str = "install-dialog";
const CANCEL_HINT_ID: &str = "cancel-hint";

/// How long an armed Cancel waits for its second press. Long enough for a
/// screen reader user to hear the hint and press again.
const DISARM_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
/// A second press sooner than this after arming is a double-click, ignored.
const DOUBLE_PRESS_MS: f64 = 400.0;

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
    /// Cancel asks once more before it discards a download (#108): armed
    /// by the first press, disarmed by Escape, a phase change or
    /// `DISARM_AFTER`, never by losing focus, so a press that doesn't move
    /// focus (UI Automation's Invoke, a screen reader) still completes it.
    pub confirm_cancel: RwSignal<bool>,
    /// When Cancel was armed (ms since the epoch), so a double-click can't
    /// arm and confirm in one slip.
    armed_at: StoredValue<f64>,
    disarm_timer: StoredValue<Option<TimeoutHandle>>,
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
            confirm_cancel: RwSignal::new(false),
            armed_at: StoredValue::new(0.0),
            disarm_timer: StoredValue::new(None),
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
                    Err(e) => hub.status.set(Some(Status::Unavailable(e.message))),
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
            if !matches!(
                view.status,
                Status::Installing { .. } | Status::Paused { .. }
            ) {
                self.disarm();
            }
            self.auto_update.set(view.auto_update);
            self.status.set(Some(view.status));
        }
    }

    pub fn show_demo(&self, data: Data, state: &str) {
        let (status, dialog) = demo::status(data, state);
        if let Some(handle) = self.ticker.get_value() {
            handle.clear();
        }
        self.ticker.set_value(None);
        if state == "downloading" {
            // A progress event every 250 ms, as the engine sends them.
            let hub = *self;
            let handle = set_interval_with_handle(
                move || {
                    hub.status.update(|s| {
                        if let Some(Status::Installing { done, total, .. }) = s {
                            *done = (*done + *total / 200).min(*total - 1);
                        }
                    })
                },
                std::time::Duration::from_millis(250),
            );
            self.ticker.set_value(handle.ok());
        }
        self.status.set(Some(status));
        self.dialog.set(dialog);
        self.notice.set(None);
        self.disarm();
        self.demo.set(Some((data, state.to_owned())));
        demo::remember(data, state);
    }

    fn demo_data(&self) -> Option<Data> {
        self.demo.get_untracked().map(|(data, _)| data)
    }

    fn report(&self, result: Result<(), HubError>) {
        self.notice.set(result.err().map(|e| e.message));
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
        if let Some(data) = hub.demo_data() {
            let (status, _) = demo::status(data, "downloading");
            hub.status.set(Some(status));
            return;
        }
        spawn_local(async move { hub.report(bridge::install(PRODUCT, folder, auto_update).await) });
    }

    pub fn pause(&self) {
        let hub = *self;
        hub.disarm();
        if let Some(data) = hub.demo_data() {
            hub.status.set(Some(demo::status(data, "paused").0));
            return;
        }
        spawn_local(async move { hub.report(bridge::pause(PRODUCT).await) });
    }

    /// The first press arms Cancel; a second, later press discards.
    pub fn cancel(&self) {
        let hub = *self;
        let now = js_sys::Date::now();
        if !hub.confirm_cancel.get_untracked() {
            hub.arm(now);
            return;
        }
        if now - hub.armed_at.get_value() < DOUBLE_PRESS_MS {
            // The second half of a double-click: one slip, not two presses.
            return;
        }
        hub.disarm();
        if let Some(data) = hub.demo_data() {
            hub.status.set(Some(demo::status(data, "not-installed").0));
            return;
        }
        spawn_local(async move { hub.report(bridge::cancel(PRODUCT).await) });
    }

    fn arm(&self, now: f64) {
        let hub = *self;
        hub.clear_disarm_timer();
        hub.armed_at.set_value(now);
        hub.confirm_cancel.set(true);
        let timer = set_timeout_with_handle(move || hub.disarm(), DISARM_AFTER);
        hub.disarm_timer.set_value(timer.ok());
    }

    /// Puts Cancel back to its first press.
    pub fn disarm(&self) {
        self.clear_disarm_timer();
        if self.confirm_cancel.get_untracked() {
            self.confirm_cancel.set(false);
        }
    }

    fn clear_disarm_timer(&self) {
        if let Some(handle) = self.disarm_timer.get_value() {
            handle.clear();
        }
        self.disarm_timer.set_value(None);
    }

    pub fn play(&self) {
        let hub = *self;
        hub.notice.set(None);
        if let Some(data) = hub.demo_data() {
            hub.status.set(Some(demo::status(data, "running").0));
            return;
        }
        spawn_local(async move { hub.report(bridge::play(PRODUCT).await) });
    }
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
    Paused {
        quota: Option<u64>,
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
        Some(Status::Paused { resume_at, .. }) => Phase::Paused { quota: resume_at },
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
        Phase::Paused { quota: None } => "Download paused.".into(),
        Phase::Paused { quota: Some(_) } => {
            "Today's download limit is used up. The download resumes by itself.".into()
        }
        Phase::Installed(_) => "Installed. Ready to play.".into(),
        Phase::Running => "Hub Test App is running.".into(),
        Phase::Failed { error, .. } => error.message.clone(),
    }
}

/// The big button and what goes beside it, for the Hub Test App.
#[component]
pub fn ActionArea(hub: Hub) -> impl IntoView {
    let phase = Memo::new(move |_| phase_of(hub.status.get()));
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
            && hub.confirm_cancel.get_untracked()
            && !hub.dialog.get_untracked()
            && !hub.settings_open.get_untracked()
        {
            ev.prevent_default();
            hub.disarm();
        }
    });
    on_cleanup(move || handle.remove());
    let percent = move || match hub.status.get() {
        Some(Status::Installing { done, total, .. }) | Some(Status::Paused { done, total, .. }) => {
            format::percent(done, total)
        }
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
        Phase::Installing { .. } => view! {
            <div
                id=ACTION_ID
                class="action action--progress"
                role="progressbar"
                aria-label="Install progress"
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
        Phase::Paused { .. } => view! {
            <button
                id=ACTION_ID
                class="action action--progress action--resume"
                type="button"
                style=move || fill(percent())
                on:click=move |_| hub.install(None, None)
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
        {button}
        <div class="hero__status">
            <StatusDetail hub=hub phase=phase />
            {move || hub.notice.get().map(|n| view! { <p class="status__notice" role="status">{n}</p> })}
        </div>
        <span class="visually-hidden" aria-live="polite">{move || announcement(&phase.get())}</span>
    }
}

/// Pause (when it can) and Cancel, which asks once more before it discards.
fn controls(hub: Hub, pausable: bool) -> impl IntoView {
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
                class:is-armed=move || hub.confirm_cancel.get()
                type="button"
                aria-describedby=CANCEL_HINT_ID
                on:click=move |_| hub.cancel()
            >
                {move || if hub.confirm_cancel.get() { "Discard download" } else { "Cancel" }}
            </button>
        </div>
        <Show when=move || hub.confirm_cancel.get()>
            <p id=CANCEL_HINT_ID class="status__hint" role="status">
                "Press again to stop and delete what was downloaded. Esc keeps it."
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
        Some(Status::Paused {
            total: 0,
            resume_at: None,
            ..
        }) => "Paused".to_owned(),
        Some(Status::Paused {
            done,
            total,
            resume_at: None,
        }) => format!(
            "Paused · {} of {}",
            format::bytes(done.min(total)),
            format::bytes(total)
        ),
        _ => String::new(),
    };
    move || match phase.get() {
        Phase::Loading | Phase::NotInstalled => {
            view! { <p class="hero__meta">"Windows · For testers"</p> }.into_any()
        }
        Phase::Unavailable(message) => view! { <p class="hero__meta">{message}</p> }.into_any(),
        Phase::Preparing => view! {
            <p class="status__line">"Getting the release ready…"</p>
            {controls(hub, true)}
        }
        .into_any(),
        // Activation is short and can't be stopped halfway, so it has no controls.
        Phase::Installing { activating } => view! {
            <p class="status__line">{line}</p>
            {(!activating).then(|| controls(hub, true))}
        }
        .into_any(),
        Phase::Paused { quota: None } => view! {
            <p class="status__line">{line}</p>
            {controls(hub, false)}
        }
        .into_any(),
        Phase::Paused { quota: Some(at) } => view! {
            <p class="status__line is-warning">
                {format!(
                    "Today's download limit is used up. The download resumes {} by itself.",
                    format::resume_time(at),
                )}
            </p>
            {controls(hub, false)}
        }
        .into_any(),
        Phase::Installed(folder) => view! {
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

fn error_title(kind: &str, installed: bool) -> &'static str {
    match kind {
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
        _ if installed => "Couldn't start",
        _ => "Couldn't install",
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
    view! {
        <div class="status__error" role="alert">
            <p class="status__error-title">{error_title(&error.kind, installed)}</p>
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
            </div>
            {partial.then(|| controls(hub, false))}
            {details(error.detail.clone())}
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
                                    <p class="status__error-title">{error_title(&error.kind, false)}</p>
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
