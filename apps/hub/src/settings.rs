//! The settings gear at the bottom of the rail, and a placeholder Settings view.
//!
//! The view lists the sections; wiring them up is issue #36. Account already
//! holds the tester key field (#14).

use leptos::ev;
use leptos::prelude::*;

use crate::focus_by_id;
use crate::tester_key::TesterKeyField;

const GEAR_ID: &str = "settings-gear";
const BACK_ID: &str = "settings-back";

struct Section {
    key: &'static str,
    name: &'static str,
    summary: &'static str,
}

const SECTIONS: [Section; 5] = [
    Section {
        key: "library",
        name: "Library",
        summary: "Where products install, and the library folders the hub looks in.",
    },
    Section {
        key: "downloads",
        name: "Downloads",
        summary: "Download speed limits, and when updates download.",
    },
    Section {
        key: "launcher",
        name: "Launcher",
        summary: "Start with Windows, language, and updates to the hub itself.",
    },
    Section {
        key: "account",
        name: "Account",
        summary: "Sign-in and tester access.",
    },
    Section {
        key: "about",
        name: "About",
        summary: "Version, licence and third-party notices.",
    },
];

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

/// The placeholder Settings view: a back button, the section list and a panel.
/// Esc or Back closes it and returns focus to the gear.
#[component]
pub fn SettingsView(open: RwSignal<bool>) -> impl IntoView {
    let current = RwSignal::new(0usize);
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
                                        <span class=format!(
                                            "settings__icon settings__icon--{}",
                                            section.key,
                                        )></span>
                                        {section.name}
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
                <div class="settings__panel" aria-live="polite">
                    {move || {
                        let section = &SECTIONS[current.get()];
                        view! {
                            <h2 class="settings__panel-title">{section.name}</h2>
                            <p class="settings__panel-summary">{section.summary}</p>
                            {if section.key == "account" {
                                view! { <TesterKeyField /> }.into_any()
                            } else {
                                view! {
                                    <p class="settings__placeholder">
                                        "These settings arrive in a later update."
                                    </p>
                                }
                                    .into_any()
                            }}
                        }
                    }}
                </div>
            </div>
        </section>
    }
}
