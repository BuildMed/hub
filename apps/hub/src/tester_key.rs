//! The tester key field in Settings, Account (#14).
//!
//! Pasting a key sends it straight to the engine (`tester_key_set`); the
//! field never shows it and nothing here keeps it. The engine checks its
//! format, keeps it in Windows Credential Manager, and answers only whether
//! a key is set (ADR 0003). Typing a key and pressing Save does the same.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::focus_by_id;

const INPUT_ID: &str = "tester-key-input";
const RETRY_ID: &str = "tester-key-retry";

#[wasm_bindgen]
extern "C" {
    /// Tauri's `invoke` (`app.withGlobalTauri`). Throws in a plain browser.
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn tauri_invoke(command: &str, args: JsValue) -> Result<JsValue, JsValue>;
}

/// What the engine says about the key.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Checking,
    Set(bool),
    /// No store to ask: not in the app, or not on this OS yet.
    Unavailable(String),
    /// The first check failed (the store didn't answer); offer to retry.
    Failed(String),
}

/// Calls a tester key command. `Ok` is whether a key is set now; `Err` is
/// the engine's message (its `kind` and `message`, never the key).
async fn call(command: &str, key: Option<String>) -> Result<bool, (String, String)> {
    // In a plain browser (the demo) there's no hub to ask; calling the
    // missing `invoke` would throw past `catch` and stall the section.
    if !crate::bridge::in_tauri() {
        return Err((
            "unavailable".to_owned(),
            "Tester access works only in the BuildMed Hub app.".to_owned(),
        ));
    }
    let args = js_sys::Object::new();
    if let Some(key) = key {
        let _ = js_sys::Reflect::set(&args, &"key".into(), &key.into());
    }
    match tauri_invoke(command, args.into()).await {
        Ok(value) => value.as_bool().ok_or_else(|| {
            (
                "store".to_owned(),
                "The hub gave an unexpected answer.".to_owned(),
            )
        }),
        Err(error) => {
            let field = |name: &str| {
                js_sys::Reflect::get(&error, &name.into())
                    .ok()
                    .and_then(|v| v.as_string())
            };
            match (field("kind"), field("message")) {
                (Some(kind), Some(message)) => Err((kind, message)),
                _ => Err((
                    "unavailable".to_owned(),
                    "Tester access works only in the BuildMed Hub app.".to_owned(),
                )),
            }
        }
    }
}

/// Whether this PC has a tester key.
pub async fn is_saved() -> bool {
    call("tester_key_status", None).await == Ok(true)
}

fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let mut text: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !text.ends_with('.') {
        text.push('.');
    }
    text
}

#[component]
pub fn TesterKeyField() -> impl IntoView {
    let state = RwSignal::new(State::Checking);
    let error = RwSignal::new(None::<String>);
    let notice = RwSignal::new(None::<&'static str>);
    let busy = RwSignal::new(false);
    // Remove asks once more before it deletes the key.
    let confirming = RwSignal::new(false);
    let input: NodeRef<html::Input> = NodeRef::new();

    // Rebuilding the form only when the state really changes keeps focus.
    let show = move |next: State| {
        if state.get_untracked() != next {
            state.set(next);
        }
    };
    let apply = move |result: Result<bool, (String, String)>, done: Option<&'static str>| {
        confirming.set(false);
        match result {
            Ok(set) => {
                show(State::Set(set));
                error.set(None);
                notice.set(done);
            }
            Err((kind, message)) if kind == "unsupported" || kind == "unavailable" => {
                show(State::Unavailable(sentence(&message)));
            }
            Err((kind, message)) => {
                if kind == "corrupt" {
                    // Something is stored but unreadable: offer Remove.
                    show(State::Set(true));
                } else if matches!(state.get_untracked(), State::Checking | State::Failed(_)) {
                    show(State::Failed(sentence(&message)));
                    return;
                }
                error.set(Some(sentence(&message)));
                notice.set(None);
            }
        }
    };

    // `refocus` only after "Try again": on first load, focus stays where
    // the user is (the section list).
    let check = move |refocus: bool| {
        show(State::Checking);
        spawn_local(async move {
            apply(call("tester_key_status", None).await, None);
            if refocus {
                request_animation_frame(|| {
                    focus_by_id(INPUT_ID);
                    focus_by_id(RETRY_ID);
                });
            }
        });
    };
    check(false);

    // Back to the field once an operation ends, for keyboard users.
    let finish = move || {
        busy.set(false);
        request_animation_frame(|| focus_by_id(INPUT_ID));
    };

    // Sends `key` to the engine and clears the field, whatever the answer.
    let submit = move |key: String| {
        if busy.get_untracked() {
            notice.set(Some(
                "Still working on the last change. Try again in a moment.",
            ));
            return;
        }
        if let Some(field) = input.get_untracked() {
            field.set_value("");
        }
        if key.trim().is_empty() {
            return;
        }
        let replacing = state.get_untracked() == State::Set(true);
        busy.set(true);
        spawn_local(async move {
            let done = if replacing {
                "Tester key replaced."
            } else {
                "Tester key saved."
            };
            apply(call("tester_key_set", Some(key)).await, Some(done));
            finish();
        });
    };

    let on_paste = move |ev: ev::ClipboardEvent| {
        let Some(text) = ev
            .clipboard_data()
            .and_then(|data| data.get_data("text").ok())
        else {
            return;
        };
        // The pasted text goes to the engine, never into the field.
        ev.prevent_default();
        submit(text);
    };

    let on_submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        if let Some(field) = input.get_untracked() {
            submit(field.value());
        }
    };

    let remove = move |_| {
        if busy.get_untracked() {
            return;
        }
        if !confirming.get_untracked() {
            confirming.set(true);
            notice.set(Some("Press Remove again to remove the tester key."));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            apply(
                call("tester_key_remove", None).await,
                Some("Tester key removed."),
            );
            finish();
        });
    };

    view! {
        <div class="tester-key">
            <h3 class="tester-key__title" id="tester-key-heading">"Tester access key"</h3>
            {move || match state.get() {
                State::Checking => view! { <p class="tester-key__status">"Checking…"</p> }.into_any(),
                State::Unavailable(message) => {
                    view! { <p class="tester-key__status">{message}</p> }.into_any()
                }
                State::Failed(message) => {
                    view! {
                        <p class="tester-key__status">{message}</p>
                        <button id=RETRY_ID class="tester-key__button" type="button" on:click=move |_| check(true)>
                            "Try again"
                        </button>
                    }
                        .into_any()
                }
                State::Set(set) => {
                    view! {
                        <p class="tester-key__status" class:is-set=set>
                            {if set {
                                "A tester key is set. The hub keeps it in Windows Credential Manager, for your Windows account only."
                            } else {
                                "No tester key is set. Paste the key you were given to download products."
                            }}
                        </p>
                        <form class="tester-key__form" on:submit=on_submit>
                            <label class="tester-key__label" for=INPUT_ID>
                                {if set { "Replace the key" } else { "Paste your key" }}
                            </label>
                            <div class="tester-key__row">
                                <input
                                    id=INPUT_ID
                                    class="tester-key__input"
                                    type="password"
                                    autocomplete="off"
                                    spellcheck="false"
                                    placeholder="bmhub_tk_…"
                                    aria-describedby="tester-key-message"
                                    aria-invalid=move || if error.get().is_some() { "true" } else { "false" }
                                    node_ref=input
                                    on:paste=on_paste
                                    aria-busy=move || if busy.get() { "true" } else { "false" }
                                />
                                <button class="tester-key__button" type="submit" aria-disabled=move || if busy.get() { "true" } else { "false" }>
                                    {if set { "Replace" } else { "Save" }}
                                </button>
                                <Show when=move || set>
                                    <button
                                        class="tester-key__button tester-key__button--remove"
                                        type="button"
                                        aria-disabled=move || if busy.get() { "true" } else { "false" }
                                        on:click=remove
                                        on:blur=move |_| {
                                            if confirming.get_untracked() {
                                                confirming.set(false);
                                                notice.set(None);
                                            }
                                        }
                                    >
                                        {move || if confirming.get() { "Confirm remove" } else { "Remove" }}
                                    </button>
                                </Show>
                            </div>
                        </form>
                    }
                        .into_any()
                }
            }}
            <p id="tester-key-message" class="tester-key__message" role="status" aria-live="polite">
                // An error and a notice can both stand (a damaged key, then
                // "press Remove again"), so neither hides the other.
                {move || error.get().map(|message| view! { <span class="is-error">{message}</span> })}
                {move || {
                    notice.get().map(|done| view! { <span class="tester-key__notice">{done}</span> })
                }}
            </p>
        </div>
    }
}
