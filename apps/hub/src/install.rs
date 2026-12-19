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
    /// Cancel asks once more before it discards a download.
    pub confirm_cancel: RwSignal<bool>,
    /// Set in a plain browser: the fixture data and state shown.
    pub demo: RwSignal<Option<(Data, String)>>,
    pub settings_open: RwSignal<bool>,
    pub settings_section: RwSignal<usize>,
}

/// The Account section's index in Settings, where the tester key lives.
const ACCOUNT_SECTION: usize = 3;

impl Hub {
    pub fn new(settings_open: RwSignal<bool>, settings_section: RwSignal<usize>) -> Self {
        let hub = Self {
            status: RwSignal::new(None),
            auto_update: RwSignal::new(true),
            dialog: RwSignal::new(false),
            notice: RwSignal::new(None),
            confirm_cancel: RwSignal::new(false),
            demo: RwSignal::new(None),
            settings_open,
            settings_section,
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
                self.confirm_cancel.set(false);
            }
            self.auto_update.set(view.auto_update);
            self.status.set(Some(view.status));
        }
    }

    pub fn show_demo(&self, data: Data, state: &str) {
        let (status, dialog) = demo::status(data, state);
        self.status.set(Some(status));
        self.dialog.set(dialog);
        self.notice.set(None);
        self.confirm_cancel.set(false);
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
        self.settings_section.set(ACCOUNT_SECTION);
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
        if let Some(data) = hub.demo_data() {
            hub.status.set(Some(demo::status(data, "paused").0));
            return;
        }
        spawn_local(async move { hub.report(bridge::pause(PRODUCT).await) });
    }

    pub fn cancel(&self) {
        let hub = *self;
        if !hub.confirm_cancel.get_untracked() {
            hub.confirm_cancel.set(true);
            return;
        }
        hub.confirm_cancel.set(false);
        if let Some(data) = hub.demo_data() {
            hub.status.set(Some(demo::status(data, "not-installed").0));
            return;
        }
        spawn_local(async move { hub.report(bridge::cancel(PRODUCT).await) });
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

/// The big button and what goes beside it, for the Hub Test App.
#[component]
pub fn ActionArea(hub: Hub) -> impl IntoView {
    let button = move || {
        match hub.status.get() {
        None => view! {
            <button id=ACTION_ID class="action" type="button" disabled>"Checking…"</button>
        }
        .into_any(),
        Some(Status::Unavailable(_)) => view! {
            <button id=ACTION_ID class="action action--soon" type="button" disabled>
                {icon(DOWNLOAD_ICON)}
                "Install"
            </button>
        }
        .into_any(),
        Some(Status::NotInstalled) | Some(Status::Failed { folder: None, .. }) => view! {
            <button id=ACTION_ID class="action" type="button" on:click=move |_| hub.dialog.set(true)>
                {icon(DOWNLOAD_ICON)}
                "Install"
            </button>
        }
        .into_any(),
        Some(Status::Preparing) => view! {
            <div id=ACTION_ID class="action action--progress is-indeterminate" role="progressbar" aria-label="Preparing the download">
                <span class="action__fill" aria-hidden="true"></span>
                <span class="action__label">"Preparing…"</span>
            </div>
        }
        .into_any(),
        Some(Status::Installing { done, total, .. }) => {
            let p = format::percent(done, total);
            view! {
                <div
                    id=ACTION_ID
                    class="action action--progress"
                    role="progressbar"
                    aria-label="Install progress"
                    aria-valuemin="0"
                    aria-valuemax="100"
                    aria-valuenow=p.to_string()
                    style=format!("--p: {p}%")
                >
                    <span class="action__fill" aria-hidden="true"></span>
                    <span class="action__label">{format!("{p}%")}</span>
                </div>
            }
            .into_any()
        }
        Some(Status::Paused { done, total, .. }) => {
            let p = format::percent(done, total);
            view! {
                <button
                    id=ACTION_ID
                    class="action action--progress action--resume"
                    type="button"
                    style=format!("--p: {p}%")
                    on:click=move |_| hub.install(None, None)
                >
                    <span class="action__fill" aria-hidden="true"></span>
                    <span class="action__label">{icon(RESUME_ICON)} "Resume"</span>
                </button>
            }
            .into_any()
        }
        Some(Status::Installed { .. }) | Some(Status::Failed { folder: Some(_), .. }) => view! {
            <button id=ACTION_ID class="action action--play" type="button" on:click=move |_| hub.play()>
                {icon(PLAY_ICON)}
                "Play"
            </button>
        }
        .into_any(),
        Some(Status::Running { .. }) => view! {
            <button id=ACTION_ID class="action action--soon" type="button" disabled>
                "Running"
            </button>
        }
        .into_any(),
    }
    };

    view! {
        {button}
        <div class="hero__status" aria-live="polite">
            <StatusDetail hub=hub />
            {move || hub.notice.get().map(|n| view! { <p class="status__notice">{n}</p> })}
        </div>
    }
}

/// The text and small controls beside the big button.
#[component]
fn StatusDetail(hub: Hub) -> impl IntoView {
    let controls = move |pausable: bool| {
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
                    type="button"
                    on:click=move |_| hub.cancel()
                    on:blur=move |_| hub.confirm_cancel.set(false)
                >
                    {move || if hub.confirm_cancel.get() { "Discard download" } else { "Cancel" }}
                </button>
            </div>
            <Show when=move || hub.confirm_cancel.get()>
                <p class="status__hint">"Press again to stop and delete what was downloaded."</p>
            </Show>
        }
    };
    move || match hub.status.get() {
        None => view! { <p class="hero__meta">"Windows · For testers"</p> }.into_any(),
        Some(Status::Unavailable(message)) => {
            view! { <p class="hero__meta">{message}</p> }.into_any()
        }
        Some(Status::NotInstalled) => {
            view! { <p class="hero__meta">"Windows · For testers"</p> }.into_any()
        }
        Some(Status::Preparing) => {
            view! { <p class="status__line">"Getting the release ready…"</p> }.into_any()
        }
        Some(Status::Installing { step, done, total }) => view! {
            <p class="status__line">{progress_line(step, done, total)}</p>
            // Activation is short and can't be stopped halfway, so it has no controls.
            {(step != Step::Installing).then(|| controls(true))}
        }
        .into_any(),
        Some(Status::Paused {
            done,
            total,
            resume_at,
        }) => {
            let line = match resume_at {
                None => format!(
                    "Paused · {} of {}",
                    format::bytes(done.min(total)),
                    format::bytes(total)
                ),
                Some(at) => format!(
                    "Today's download limit is used up. The download resumes {} by itself.",
                    format::resume_time(at)
                ),
            };
            view! {
                <p class="status__line" class:is-warning=resume_at.is_some()>{line}</p>
                {controls(false)}
            }
            .into_any()
        }
        Some(Status::Installed { folder }) => view! {
            <p class="hero__meta">"Installed in"</p>
            <p class="status__folder" title=folder.clone()>{folder.clone()}</p>
        }
        .into_any(),
        Some(Status::Running { .. }) => {
            view! { <p class="status__line">"Hub Test App is running."</p> }.into_any()
        }
        Some(Status::Failed { error, folder }) => {
            view! { <ErrorBox hub=hub error=error installed=folder.is_some() /> }.into_any()
        }
    }
}

#[component]
fn ErrorBox(hub: Hub, error: HubError, installed: bool) -> impl IntoView {
    let needs_key = matches!(error.kind.as_str(), "no_key" | "key_revoked");
    let title = match error.kind.as_str() {
        "no_key" => "Tester key needed",
        "key_revoked" => "Tester key revoked",
        "offline" => "Can't reach the download service",
        "disk_full" => "Not enough space",
        "verification" => "Security check failed",
        "not_found" => "Not available",
        "busy" => "Busy",
        "folder" => "Can't use this folder",
        "setup" => "Setup needs repairing",
        _ => {
            if installed {
                "Couldn't start"
            } else {
                "Couldn't install"
            }
        }
    };
    view! {
        <div class="status__error" role="alert">
            <p class="status__error-title">{title}</p>
            <p class="status__error-text">{error.message.clone()}</p>
            <div class="status__controls">
                {needs_key
                    .then(|| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.open_account()>
                                "Open Settings"
                            </button>
                        }
                    })}
                {(!installed)
                    .then(|| {
                        view! {
                            <button class="status__button" type="button" on:click=move |_| hub.dialog.set(true)>
                                "Try again"
                            </button>
                        }
                    })}
            </div>
            {error
                .detail
                .clone()
                .map(|detail| {
                    view! {
                        <details class="status__details">
                            <summary>"Details"</summary>
                            <p>{detail}</p>
                        </details>
                    }
                })}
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

    let load = move |folder: Option<String>| {
        offer.set(OfferState::Loading);
        if let Some(data) = hub.demo_data() {
            let no_space = hub
                .demo
                .get_untracked()
                .is_some_and(|(_, state)| state == "dialog-full");
            let o = demo::offer(data, no_space);
            auto_update.set(o.auto_update);
            offer.set(OfferState::Ready(o));
            return;
        }
        spawn_local(async move {
            match bridge::offer(PRODUCT, folder).await {
                Ok(o) => {
                    auto_update.set(o.auto_update);
                    offer.set(OfferState::Ready(o));
                    editing.set(false);
                    request_animation_frame(|| focus_by_id(DIALOG_INSTALL_ID));
                }
                Err(e) => offer.set(OfferState::Failed(e)),
            }
        });
    };

    let close = move || {
        hub.dialog.set(false);
        request_animation_frame(|| focus_by_id(ACTION_ID));
    };

    // Opening loads the figures for the default Library.
    Effect::new(move |_| {
        if hub.dialog.get() {
            editing.set(false);
            load(None);
            request_animation_frame(|| focus_by_id(DIALOG_INSTALL_ID));
        }
    });

    let handle = window_event_listener(ev::keydown, move |ev| {
        if hub.dialog.get_untracked() && ev.key() == "Escape" {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());

    let check_folder = move || {
        let folder = typed.get_untracked();
        load(Some(folder));
    };

    let confirm = move |_| {
        if let OfferState::Ready(o) = offer.get_untracked()
            && o.enough_space
        {
            hub.install(Some(o.library), Some(auto_update.get_untracked()));
        }
    };

    view! {
        <Show when=move || hub.dialog.get()>
            <div class="dialog-backdrop" on:click=move |_| close()>
                <div
                    class="dialog"
                    role="dialog"
                    aria-modal="true"
                    aria-labelledby="install-dialog-title"
                    on:click=|ev| ev.stop_propagation()
                >
                    <h2 id="install-dialog-title" class="dialog__title">
                        "Install "
                        <span class="dialog__product">{move || product_name.get()}</span>
                    </h2>
                    {move || match offer.get() {
                        OfferState::Loading => {
                            view! { <p class="dialog__loading">"Checking the release…"</p> }.into_any()
                        }
                        OfferState::Failed(error) => view! {
                            <div class="status__error dialog__error" role="alert">
                                <p class="status__error-text">{error.message.clone()}</p>
                                {error.detail.clone().map(|d| view! {
                                    <details class="status__details">
                                        <summary>"Details"</summary>
                                        <p>{d}</p>
                                    </details>
                                })}
                            </div>
                        }
                        .into_any(),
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
                                                on:input=move |ev| typed.set(event_target_value(&ev))
                                            />
                                            <button class="status__button" type="submit">"Use folder"</button>
                                        </form>
                                        <p class="dialog__hint">
                                            "A Library folder on a local drive. The product goes in a hub-test-app folder inside it."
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
                                        on:change=move |ev| auto_update.set(event_target_checked(&ev))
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
                                    on:click=move |_| load(None)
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
                                        disabled=!ready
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
