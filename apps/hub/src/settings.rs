//! The settings gear at the bottom of the rail, and the Settings view (#36).
//!
//! - **Library:** every Library in the Hub index, with its free space, the
//!   space BuildMed products use in it and its products; Add, Make default
//!   and Open folder.
//! - **Downloads:** auto-update for new installs, and a speed limit.
//! - **Launcher:** the version, updates to the hub itself (#24, a stub), and
//!   starting with Windows (off until the player turns it on).
//! - **Account:** the signed-in account and Sign out (#120), and the tester
//!   key field (#14) until #90.
//! - **About:** version and licence; the third-party notices are #26.
//!
//! In the app everything comes from the hub (`bridge`); in a plain browser
//! it comes from `demo`, so `?data=worst` shows the worst case (break-ui).

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::account::{Account, AccountSettings, Phase};
use crate::bridge::{self, DownloadPrefs, HubError, LibraryInfo, Prefs};
use crate::demo::{self, Data};
use crate::focus_by_id;
use crate::format;
use crate::install::Shell;
use crate::licences::{LicenceSettings, Licences};
use crate::products;
use crate::tester_key::{self, TesterKeyField};

const GEAR_ID: &str = "settings-gear";
const BACK_ID: &str = "settings-back";
const ADD_INPUT_ID: &str = "library-add-input";
const LIMIT_INPUT_ID: &str = "downloads-limit-input";

/// A megabyte in the speed field: decimal, as network speeds are counted
/// (#106). 1 MB/s is 1,000,000 bytes a second.
const MB: f64 = 1_000_000.0;

pub struct Section {
    pub key: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
}

pub const SECTIONS: [Section; 5] = [
    Section {
        key: "library",
        name: "Library",
        summary: "The folders BuildMed products install into, and the one new installs use.",
    },
    Section {
        key: "downloads",
        name: "Downloads",
        summary: "How new products update, and how fast downloads may go.",
    },
    Section {
        key: "launcher",
        name: "Launcher",
        summary: "BuildMed Hub itself: its version, its updates, and starting with Windows.",
    },
    Section {
        key: "account",
        name: "Account",
        summary: "Your BuildMed account and your licences.",
    },
    Section {
        key: "about",
        name: "About",
        summary: "Version, licence and third-party notices.",
    },
];

/// The index of the section with this key, if there is one.
pub fn section_index(key: &str) -> Option<usize> {
    SECTIONS.iter().position(|s| s.key == key)
}

/// The gear pinned to the bottom of the rail. It toggles the Settings view.
#[component]
pub fn SettingsGear(open: RwSignal<bool>) -> impl IntoView {
    view! {
        <button
            id=GEAR_ID
            class="rail__gear"
            class:is-selected=move || open.get()
            type="button"
            aria-label="Settings"
            aria-current=move || if open.get() { "page" } else { "false" }
            title="Settings"
            on:click=move |_| open.update(|open| *open = !*open)
        >
            <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
                <path
                    fill="currentColor"
                    fill-rule="evenodd"
                    d="M10.3 2h3.4l.5 2.6 1.9.8 2.2-1.5 2.4 2.4-1.5 2.2.8 1.9 2.6.5v3.4l-2.6.5-.8 1.9 1.5 2.2-2.4 2.4-2.2-1.5-1.9.8-.5 2.6h-3.4l-.5-2.6-1.9-.8-2.2 1.5-2.4-2.4 1.5-2.2-.8-1.9L2 13.7v-3.4l2.6-.5.8-1.9-1.5-2.2 2.4-2.4 2.2 1.5 1.9-.8z M12 8.4a3.6 3.6 0 1 0 0 7.2a3.6 3.6 0 1 0 0-7.2z"
                />
            </svg>
        </button>
    }
}

/// Something loaded from the hub.
#[derive(Clone, Debug, PartialEq)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(HubError),
}

/// A one-line result under a control: what happened, or what went wrong.
#[derive(Clone, Debug, PartialEq)]
enum Note {
    Done(String),
    Error(String),
}

fn note_view(note: RwSignal<Option<Note>>) -> impl IntoView {
    view! {
        <p class="settings__note" role="status">
            {move || match note.get() {
                Some(Note::Done(text)) => view! { <span>{text}</span> }.into_any(),
                Some(Note::Error(text)) => {
                    view! { <span class="is-error">{text}</span> }.into_any()
                }
                None => ().into_any(),
            }}
        </p>
    }
}

/// The demo's data set, if the page runs in a plain browser.
fn demo_data(shell: Shell) -> Option<Data> {
    shell.demo.get_untracked().map(|(data, _)| data)
}

/// The Settings view: a back button, the section list and the panel.
/// Esc or Back closes it and returns focus to the gear.
#[component]
pub fn SettingsView(
    open: RwSignal<bool>,
    current: RwSignal<usize>,
    shell: Shell,
    account: Account,
) -> impl IntoView {
    let close = move || {
        open.set(false);
        request_animation_frame(|| focus_by_id(GEAR_ID));
    };

    let handle = window_event_listener(ev::keydown, move |ev| {
        if ev.key() == "Escape" {
            ev.prevent_default();
            close();
        }
    });
    on_cleanup(move || handle.remove());

    // Focus the back button when the view opens, so keyboard users land in it.
    request_animation_frame(|| focus_by_id(BACK_ID));

    // Loaded once per opening, shared by Downloads, Launcher and About.
    let prefs = RwSignal::new(Load::<Prefs>::Loading);
    match demo_data(shell) {
        Some(data) => prefs.set(Load::Ready(demo::prefs(data))),
        None => spawn_local(async move {
            prefs.set(match bridge::prefs().await {
                Ok(p) => Load::Ready(p),
                Err(e) => Load::Failed(e),
            });
        }),
    }

    view! {
        <section class="settings" aria-labelledby="settings-heading">
            <header class="settings__header">
                <button
                    id=BACK_ID
                    class="settings__back"
                    type="button"
                    aria-label="Back"
                    on:click=move |_| close()
                >
                    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
                        <path
                            d="M15 5l-7 7 7 7"
                            fill="none"
                            stroke="currentColor"
                            stroke-width="2.4"
                            stroke-linecap="round"
                            stroke-linejoin="round"
                        />
                    </svg>
                    <span>"Back"</span>
                </button>
                <h1 id="settings-heading" class="settings__title">"Settings"</h1>
                <span class="settings__hint">"Esc to close"</span>
            </header>
            <div class="settings__body">
                <ul class="settings__nav" aria-label="Settings sections">
                    {SECTIONS
                        .iter()
                        .enumerate()
                        .map(|(index, section)| {
                            view! {
                                <li>
                                    <button
                                        type="button"
                                        class="settings__item"
                                        class:is-current=move || current.get() == index
                                        aria-current=move || {
                                            if current.get() == index { "true" } else { "false" }
                                        }
                                        on:click=move |_| current.set(index)
                                    >
                                        {section.name}
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
                <div class="settings__panel">
                    {move || {
                        let section = &SECTIONS[current.get()];
                        let body = match section.key {
                            "library" => view! { <LibrarySection shell=shell /> }.into_any(),
                            "downloads" => {
                                view! { <DownloadsSection shell=shell prefs=prefs /> }.into_any()
                            }
                            "launcher" => {
                                view! { <LauncherSection shell=shell prefs=prefs /> }.into_any()
                            }
                            "account" => view! { <AccountSection account=account licences=shell.licences /> }.into_any(),
                            _ => view! { <AboutSection prefs=prefs /> }.into_any(),
                        };
                        view! {
                            <h2 class="settings__panel-title">{section.name}</h2>
                            <p class="settings__panel-summary">{section.summary}</p>
                            {body}
                        }
                    }}
                </div>
            </div>
        </section>
    }
}

/// An on/off switch with its label and an optional line under it.
#[component]
fn Toggle(
    id: &'static str,
    label: &'static str,
    #[prop(optional)] detail: Option<&'static str>,
    on: Signal<bool>,
    #[prop(into)] disabled: Signal<bool>,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoView {
    let detail_id = format!("{id}-detail");
    view! {
        <div class="toggle">
            <button
                id=id
                type="button"
                role="switch"
                class="toggle__switch"
                aria-checked=move || on.get().to_string()
                aria-disabled=move || disabled.get().to_string()
                aria-describedby=detail.map(|_| detail_id.clone())
                on:click=move |_| {
                    if !disabled.get_untracked() {
                        on_change(!on.get_untracked());
                    }
                }
            >
                <span class="toggle__thumb" aria-hidden="true"></span>
            </button>
            <label class="toggle__text" for=id>
                <span class="toggle__label">{label}</span>
                {detail
                    .map(|d| view! { <span id=format!("{id}-detail") class="toggle__detail">{d}</span> })}
            </label>
        </div>
    }
}

// ---- Library ----

fn products_line(products: &[String]) -> String {
    match products.len() {
        0 => "No products yet".to_owned(),
        1 => format!("1 product: {}", products::name(&products[0])),
        n => format!(
            "{n} products: {}",
            products
                .iter()
                .map(|p| products::name(p))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// "6.50 MB used by BuildMed · 384 GB free", Epic and Steam style.
fn space_line(library: &LibraryInfo) -> String {
    if !library.available {
        return "This folder's drive isn't connected, or the folder is gone.".to_owned();
    }
    let used = format!("{} used by BuildMed", format::bytes(library.used_bytes));
    match library.free_bytes {
        Some(free) => format!("{used} · {} free", format::bytes(free)),
        None => format!("{used} · free space unknown"),
    }
}

/// How much of the bar BuildMed's share fills, in percent: used against
/// used plus free, so a full drive shows full.
fn used_share(library: &LibraryInfo) -> Option<f64> {
    let free = library.free_bytes?;
    let total = library.used_bytes as f64 + free as f64;
    // A sliver stays visible for a tiny share; nothing used shows empty.
    (library.available && total > 0.0).then(|| match library.used_bytes {
        0 => 0.0,
        used => (used as f64 / total * 100.0).max(0.5),
    })
}

#[component]
fn LibrarySection(shell: Shell) -> impl IntoView {
    let libraries = RwSignal::new(Load::<Vec<LibraryInfo>>::Loading);
    let busy = RwSignal::new(false);
    let note = RwSignal::new(None::<Note>);
    let typed = RwSignal::new(String::new());
    let add_error = RwSignal::new(None::<String>);
    let demo = demo_data(shell);

    match demo {
        Some(data) => libraries.set(Load::Ready(demo::libraries(data))),
        None => spawn_local(async move {
            libraries.set(match bridge::libraries().await {
                Ok(list) => Load::Ready(list),
                Err(e) => Load::Failed(e),
            });
        }),
    }

    let make_default = move |path: String| {
        if busy.get_untracked() {
            return;
        }
        note.set(None);
        if demo.is_some() {
            libraries.update(|l| {
                if let Load::Ready(list) = l {
                    for library in list.iter_mut() {
                        library.is_default = library.path == path;
                    }
                }
            });
            note.set(Some(Note::Done(
                "New installs go to this Library now.".into(),
            )));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match bridge::set_default_library(&path).await {
                Ok(list) => {
                    libraries.set(Load::Ready(list));
                    note.set(Some(Note::Done(
                        "New installs go to this Library now.".into(),
                    )));
                }
                Err(e) => note.set(Some(Note::Error(e.message))),
            }
            busy.set(false);
        });
    };

    let open_folder = move |path: String| {
        note.set(None);
        if demo.is_some() {
            note.set(Some(Note::Done(
                "In the app, this opens the folder in File Explorer.".into(),
            )));
            return;
        }
        spawn_local(async move {
            if let Err(e) = bridge::open_library(&path).await {
                note.set(Some(Note::Error(e.message)));
            }
        });
    };

    let add = move || {
        if busy.get_untracked() {
            return;
        }
        let folder = typed.get_untracked().trim().to_owned();
        add_error.set(None);
        note.set(None);
        if folder.is_empty() {
            add_error.set(Some(
                "Type the full path of a folder, such as C:\\BuildMed Library.".into(),
            ));
            request_animation_frame(|| focus_by_id(ADD_INPUT_ID));
            return;
        }
        if demo.is_some() {
            libraries.update(|l| {
                if let Load::Ready(list) = l {
                    list.push(LibraryInfo {
                        path: folder.clone(),
                        is_default: false,
                        is_machine: false,
                        available: true,
                        free_bytes: Some(1_099_511_627_776),
                        used_bytes: 0,
                        products: Vec::new(),
                    });
                }
            });
            typed.set(String::new());
            note.set(Some(Note::Done("Library added.".into())));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match bridge::add_library(&folder).await {
                Ok(list) => {
                    libraries.set(Load::Ready(list));
                    typed.set(String::new());
                    note.set(Some(Note::Done("Library added.".into())));
                }
                Err(e) => {
                    add_error.set(Some(e.message));
                    request_animation_frame(|| focus_by_id(ADD_INPUT_ID));
                }
            }
            busy.set(false);
        });
    };

    view! {
        <div class="libraries">
            {move || match libraries.get() {
                Load::Loading => {
                    view! { <p class="settings__muted">"Reading your Libraries…"</p> }.into_any()
                }
                Load::Failed(e) => {
                    view! { <p class="settings__error" role="alert">{e.message}</p> }.into_any()
                }
                Load::Ready(list) => {
                    view! {
                        <ul class="libraries__list" aria-label="Libraries">
                            {list
                                .into_iter()
                                .map(|library| {
                                    let share = used_share(&library);
                                    let path = library.path.clone();
                                    let path_open = library.path.clone();
                                    let is_default = library.is_default;
                                    let available = library.available;
                                    view! {
                                        <li
                                            class="library"
                                            class:is-default=is_default
                                            class:is-unavailable=!available
                                        >
                                            <div class="library__head">
                                                <svg
                                                    class="library__icon"
                                                    viewBox="0 0 24 24"
                                                    width="22"
                                                    height="22"
                                                    aria-hidden="true"
                                                >
                                                    <path
                                                        fill="currentColor"
                                                        d="M3 6.5A2.5 2.5 0 0 1 5.5 4h4l2 2h7A2.5 2.5 0 0 1 21 8.5v9a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5z"
                                                    />
                                                </svg>
                                                <span class="library__path" title=library.path.clone()>
                                                    {library.path.clone()}
                                                </span>
                                                <span class="library__badges">
                                                    {is_default
                                                        .then(|| {
                                                            view! {
                                                                <span class="badge badge--default">"Default"</span>
                                                            }
                                                        })}
                                                    {(!available)
                                                        .then(|| {
                                                            view! {
                                                                <span class="badge badge--warn">"Unavailable"</span>
                                                            }
                                                        })}
                                                </span>
                                            </div>
                                            {share
                                                .map(|share| {
                                                    view! {
                                                        <div class="library__meter" aria-hidden="true">
                                                            <span style=format!("width: {share:.1}%")></span>
                                                        </div>
                                                    }
                                                })}
                                            <p class="library__space">{space_line(&library)}</p>
                                            <p class="library__products">
                                                {products_line(&library.products)}
                                            </p>
                                            <div class="library__actions">
                                                {(!is_default)
                                                    .then(|| {
                                                        let path = path.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="settings__button"
                                                                aria-disabled=move || {
                                                                    (busy.get() || !available).to_string()
                                                                }
                                                                on:click=move |_| {
                                                                    if available {
                                                                        make_default(path.clone());
                                                                    }
                                                                }
                                                            >
                                                                "Make default"
                                                            </button>
                                                        }
                                                    })}
                                                <button
                                                    type="button"
                                                    class="settings__button"
                                                    aria-disabled=(!available).to_string()
                                                    on:click=move |_| {
                                                        if available {
                                                            open_folder(path_open.clone());
                                                        }
                                                    }
                                                >
                                                    "Open folder"
                                                </button>
                                            </div>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                        .into_any()
                }
            }}
            {note_view(note)}
            <form
                class="library-add"
                on:submit=move |ev: ev::SubmitEvent| {
                    ev.prevent_default();
                    add();
                }
            >
                <label class="settings__label" for=ADD_INPUT_ID>
                    "Add a Library"
                </label>
                <p id="library-add-hint" class="settings__muted">
                    "Any folder on a local NTFS drive. BuildMed Hub creates it if it's missing."
                </p>
                <div class="settings__row">
                    <input
                        id=ADD_INPUT_ID
                        class="settings__input"
                        type="text"
                        spellcheck="false"
                        autocomplete="off"
                        placeholder="C:\\BuildMed Library"
                        aria-describedby="library-add-hint library-add-error"
                        aria-invalid=move || add_error.get().is_some().to_string()
                        prop:value=move || typed.get()
                        on:input=move |ev| typed.set(event_target_value(&ev))
                    />
                    <button
                        type="submit"
                        class="settings__button settings__button--primary"
                        aria-disabled=move || busy.get().to_string()
                    >
                        "Add"
                    </button>
                </div>
                <p id="library-add-error" class="settings__field-error" role="alert">
                    {move || add_error.get()}
                </p>
            </form>
        </div>
    }
}

// ---- Downloads ----

/// The lowest and highest limits the field takes, in MB/s. Both sit inside
/// what the hub accepts (64 KB/s to 10 GB/s, binary).
const LIMIT_MIN: f64 = 0.1;
const LIMIT_MAX: f64 = 10_000.0;
/// The field's value before the player has set a limit.
const LIMIT_DEFAULT: u64 = 10_000_000;

/// A limit in bytes per second as the field shows it, in MB/s to two
/// places. A limit saved before this range (as low as 64 KB/s) shows at
/// the nearest end of it, so the field never holds a value it refuses; the
/// saved limit stays in force until the player applies another.
fn limit_text(limit: u64) -> String {
    let mb = (limit as f64 / MB).clamp(LIMIT_MIN, LIMIT_MAX);
    let text = format!("{mb:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The field's MB/s as bytes per second, if it is a number in range.
fn parse_limit(text: &str) -> Result<u64, String> {
    let range = format!("Type a speed from {LIMIT_MIN} to {LIMIT_MAX} MB/s.");
    let value: f64 = text
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| range.clone())?;
    if !(LIMIT_MIN..=LIMIT_MAX).contains(&value) {
        return Err(range);
    }
    Ok((value * MB).round() as u64)
}

#[component]
fn DownloadsSection(shell: Shell, prefs: RwSignal<Load<Prefs>>) -> impl IntoView {
    let note = RwSignal::new(None::<Note>);
    let limit_typed = RwSignal::new(String::new());
    let limit_error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let demo = demo_data(shell);

    let current = move || match prefs.get() {
        Load::Ready(p) => Some(p.downloads),
        _ => None,
    };
    // The field starts at the stored limit, or 10 MB/s.
    Effect::new(move |_| {
        if let Some(d) = current() {
            limit_typed.set(limit_text(d.limit.unwrap_or(LIMIT_DEFAULT)));
        }
    });

    let save = move |next: DownloadPrefs, done: &'static str| {
        note.set(None);
        if demo.is_some() {
            prefs.update(|p| {
                if let Load::Ready(p) = p {
                    p.downloads = next;
                }
            });
            note.set(Some(Note::Done(done.into())));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match bridge::set_downloads(next).await {
                Ok(saved) => {
                    prefs.update(|p| {
                        if let Load::Ready(p) = p {
                            p.downloads = saved;
                        }
                    });
                    note.set(Some(Note::Done(done.into())));
                }
                Err(e) => note.set(Some(Note::Error(e.message))),
            }
            busy.set(false);
        });
    };

    let apply_limit = move || {
        let Some(d) = current() else { return };
        match parse_limit(&limit_typed.get_untracked()) {
            Ok(limit) => {
                limit_error.set(None);
                save(
                    DownloadPrefs {
                        limit: Some(limit),
                        ..d
                    },
                    "Speed limit saved. It applies to downloads straight away.",
                );
            }
            Err(e) => {
                limit_error.set(Some(e));
                request_animation_frame(|| focus_by_id(LIMIT_INPUT_ID));
            }
        }
    };

    view! {
        {move || match prefs.get() {
            Load::Loading => view! { <p class="settings__muted">"Loading…"</p> }.into_any(),
            Load::Failed(e) => {
                view! { <p class="settings__error" role="alert">{e.message}</p> }.into_any()
            }
            Load::Ready(_) => ().into_any(),
        }}
        <div class="settings__group" hidden=move || current().is_none()>
            <Toggle
                id="downloads-auto-update"
                label="Update new products automatically"
                detail="You can still choose for each product when you install it."
                on=Signal::derive(move || current().is_some_and(|d| d.auto_update))
                disabled=busy
                on_change=move |on| {
                    if let Some(d) = current() {
                        save(
                            DownloadPrefs { auto_update: on, ..d },
                            if on {
                                "New products will update automatically."
                            } else {
                                "New products won't update automatically."
                            },
                        );
                    }
                }
            />
            <Toggle
                id="downloads-limit"
                label="Limit download speed"
                detail="Leaves room on your connection for other things while BuildMed products download."
                on=Signal::derive(move || current().is_some_and(|d| d.limit.is_some()))
                disabled=busy
                on_change=move |on| {
                    if let Some(d) = current() {
                        if on {
                            match parse_limit(&limit_typed.get_untracked()) {
                                Ok(limit) => {
                                    save(
                                        DownloadPrefs { limit: Some(limit), ..d },
                                        "Speed limit on.",
                                    )
                                }
                                Err(e) => limit_error.set(Some(e)),
                            }
                        } else {
                            limit_error.set(None);
                            save(DownloadPrefs { limit: None, ..d }, "Speed limit off.");
                        }
                    }
                }
            />
            <form
                class="limit"
                hidden=move || !current().is_some_and(|d| d.limit.is_some())
                on:submit=move |ev: ev::SubmitEvent| {
                    ev.prevent_default();
                    apply_limit();
                }
            >
                <label class="settings__label" for=LIMIT_INPUT_ID>
                    "Maximum speed"
                </label>
                <div class="settings__row">
                    <div class="limit__field">
                        <input
                            id=LIMIT_INPUT_ID
                            class="settings__input limit__input"
                            type="text"
                            inputmode="decimal"
                            autocomplete="off"
                            aria-describedby="downloads-limit-error"
                            aria-invalid=move || limit_error.get().is_some().to_string()
                            prop:value=move || limit_typed.get()
                            on:input=move |ev| limit_typed.set(event_target_value(&ev))
                        />
                        <span class="limit__unit" aria-hidden="true">"MB/s"</span>
                    </div>
                    <button
                        type="submit"
                        class="settings__button"
                        aria-disabled=move || busy.get().to_string()
                    >
                        "Apply"
                    </button>
                </div>
                <p id="downloads-limit-error" class="settings__field-error" role="alert">
                    {move || limit_error.get()}
                </p>
            </form>
            {note_view(note)}
        </div>
    }
}

// ---- Launcher ----

#[component]
fn LauncherSection(shell: Shell, prefs: RwSignal<Load<Prefs>>) -> impl IntoView {
    let note = RwSignal::new(None::<Note>);
    let busy = RwSignal::new(false);
    let demo = demo_data(shell);
    let version = move || match prefs.get() {
        Load::Ready(p) => p.version,
        _ => env!("CARGO_PKG_VERSION").to_owned(),
    };
    let starts = move || matches!(prefs.get(), Load::Ready(p) if p.starts_with_windows);

    let set_startup = move |on: bool| {
        note.set(None);
        let apply = move |on: bool| {
            prefs.update(|p| {
                if let Load::Ready(p) = p {
                    p.starts_with_windows = on;
                }
            });
        };
        let said = |on: bool| {
            if on {
                "BuildMed Hub will start when you sign in to Windows."
            } else {
                "BuildMed Hub won't start with Windows."
            }
        };
        if demo.is_some() {
            apply(on);
            note.set(Some(Note::Done(said(on).into())));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            match bridge::set_startup(on).await {
                Ok(now) => {
                    apply(now);
                    note.set(Some(Note::Done(said(now).into())));
                }
                Err(e) => note.set(Some(Note::Error(e.message))),
            }
            busy.set(false);
        });
    };

    view! {
        <div class="settings__group">
            <div class="settings__fact">
                <span class="settings__fact-label">"Version"</span>
                <span class="settings__fact-value" title=version>
                    {version}
                </span>
            </div>
            <div class="settings__fact">
                <span class="settings__fact-label">"Updates"</span>
                <div class="settings__fact-value">
                    <button
                        type="button"
                        class="settings__button"
                        aria-disabled="true"
                        aria-describedby="launcher-updates-detail"
                    >
                        "Check for updates"
                    </button>
                    <p id="launcher-updates-detail" class="settings__muted">
                        "BuildMed Hub will update itself in a later version. For now, install new versions from BuildMed's releases page."
                    </p>
                </div>
            </div>
            <Toggle
                id="launcher-startup"
                label="Start BuildMed Hub when I sign in to Windows"
                detail="Off unless you turn it on. It applies to your Windows account only."
                on=Signal::derive(starts)
                disabled=Signal::derive(move || {
                    busy.get() || !matches!(prefs.get(), Load::Ready(_))
                })
                on_change=set_startup
            />
            {note_view(note)}
        </div>
    }
}

// ---- Account ----

#[component]
fn AccountSection(account: Account, licences: Licences) -> impl IntoView {
    let signed_in = Memo::new(move |_| account.phase() == Phase::SignedIn);
    // A key that is saved is used before the licence, so it isn't hidden.
    let has_key = RwSignal::new(false);
    spawn_local(async move { has_key.set(tester_key::is_saved().await) });
    view! {
        <div class="settings__group">
            <AccountSettings account=account email=licences.email />
            <Show
                when=move || signed_in.get()
                fallback=|| view! { <TesterKeyField /> }
            >
                <LicenceSettings licences=licences />
                // Folded away: a player's licence key goes in the field above.
                <details class="settings__more" prop:open=move || has_key.get()>
                    <summary>"For BuildMed's own tests"</summary>
                    <TesterKeyField />
                </details>
            </Show>
        </div>
    }
}

// ---- About ----

#[component]
fn AboutSection(prefs: RwSignal<Load<Prefs>>) -> impl IntoView {
    let version = move || match prefs.get() {
        Load::Ready(p) => p.version,
        _ => env!("CARGO_PKG_VERSION").to_owned(),
    };
    view! {
        <div class="settings__group">
            <div class="about__brand">
                <img src="assets/logo.svg" alt="" width="40" height="40" />
                <div class="about__name">
                    <span>
                        <span class="wordmark">"BuildMed"</span>
                        " Hub"
                    </span>
                    <span class="about__version" title=version>
                        "Version "
                        {version}
                    </span>
                </div>
            </div>
            <p class="about__text">"Copyright © 2026 BuildMed. All rights reserved."</p>
            <p class="about__text settings__muted">
                "BuildMed Hub's source can be read on GitHub, but no licence is granted to copy, change or reuse it. The installer comes with its own end-user licence."
            </p>
            <div class="settings__stub">
                <span class="settings__stub-title">"Third-party notices"</span>
                <p>
                    "BuildMed Hub is built with open-source software. The full list, with each licence, appears here in a later version."
                </p>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_limit_reads_back_as_itself() {
        // The slowest and fastest limits the field takes, and common ones.
        for limit in [100_000, 1_000_000, 2_500_000, LIMIT_DEFAULT, 10_000_000_000] {
            assert_eq!(parse_limit(&limit_text(limit)), Ok(limit), "{limit}");
        }
        assert_eq!(limit_text(LIMIT_DEFAULT), "10");
        assert_eq!(parse_limit(" 2,5 "), Ok(2_500_000));
        // Both ends sit inside what the hub accepts (folders.rs).
        assert!(parse_limit("0.1").unwrap() >= 64 * 1024);
        assert!(parse_limit("10000").unwrap() <= 10 * 1024 * 1024 * 1024);
    }

    #[test]
    fn limits_saved_before_this_range_still_show_a_valid_value() {
        // The old binary field's floor, default and ceiling.
        for (saved, shown) in [
            (64 * 1024, "0.1"),
            (10 * 1024 * 1024, "10.49"),
            (10 * 1024 * 1024 * 1024, "10000"),
        ] {
            assert_eq!(limit_text(saved), shown, "{saved}");
            assert!(parse_limit(&limit_text(saved)).is_ok(), "{saved}");
        }
    }

    #[test]
    fn the_range_message_names_the_range() {
        assert_eq!(
            parse_limit("0"),
            Err("Type a speed from 0.1 to 10000 MB/s.".to_owned())
        );
    }

    #[test]
    fn limits_out_of_range_or_not_numbers_are_refused() {
        for text in [
            "", "abc", "0", "0.0625", "0.09", "-1", "10001", "NaN", "inf",
        ] {
            assert!(parse_limit(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn library_lines_read_well_at_the_edges() {
        let mut library = LibraryInfo {
            path: r"D:\BuildMed Library".into(),
            is_default: false,
            is_machine: false,
            available: true,
            free_bytes: Some(0),
            used_bytes: 0,
            products: Vec::new(),
        };
        assert_eq!(products_line(&library.products), "No products yet");
        assert_eq!(
            space_line(&library),
            "0 bytes used by BuildMed · 0 bytes free"
        );
        // An empty drive: nothing to fill, and no division by zero.
        assert_eq!(used_share(&library), None);
        library.free_bytes = Some(1000);
        assert_eq!(used_share(&library), Some(0.0));
        library.used_bytes = 1;
        library.free_bytes = Some(u64::MAX);
        assert_eq!(used_share(&library), Some(0.5));
        library.free_bytes = None;
        assert_eq!(used_share(&library), None);
        assert!(space_line(&library).ends_with("free space unknown"));
        library.available = false;
        assert_eq!(used_share(&library), None);
        library.products = vec!["hub-test-app".into(), "medsim".into()];
        assert_eq!(
            products_line(&library.products),
            "2 products: Hub Test App, MedSim"
        );
    }
}
