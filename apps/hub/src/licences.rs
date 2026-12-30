//! The account's licences in Settings, Account, and entering a key (#88).
//!
//! The hub reads the list from the account service and says so on
//! `hub://licences`. A key goes straight to the hub and is never kept here.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::account::Code;
use crate::demo;
use crate::focus_by_id;
use crate::{bridge, format, products};

const INPUT_ID: &str = "licence-key-input";
const MESSAGE_ID: &str = "licence-key-message";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub checking: bool,
    /// Why the last check failed. What was known before still shows.
    pub error: Option<Code>,
    pub products: Vec<ProductLicence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductLicence {
    pub product: String,
    pub state: State,
    pub development: bool,
    /// Unix seconds. `None` has no end.
    pub ends_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Unknown,
    None,
    Current,
    Ended,
}

impl State {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "unknown" => Some(Self::Unknown),
            "none" => Some(Self::None),
            "current" => Some(Self::Current),
            "ended" => Some(Self::Ended),
            _ => None,
        }
    }
}

/// What a licence covers and until when. `date` writes the last day out.
fn line(licence: &ProductLicence, checking: bool, date: impl Fn(i64) -> String) -> String {
    let covers = if licence.development {
        "Release and Development"
    } else {
        "Release only"
    };
    match (licence.state, licence.ends_at) {
        (State::Unknown, _) if checking => "Checking…".into(),
        (State::Unknown, _) => "Not checked yet".into(),
        (State::None, _) => "No licence".into(),
        (State::Current, Some(end)) => format!("{covers}, until {}", date(end)),
        (State::Current, None) => format!("{covers}, with no end date"),
        (State::Ended, Some(end)) => format!("Ended (it ran until {})", date(end)),
        (State::Ended, None) => "Ended".into(),
    }
}

/// `known` is whether an earlier list still shows.
fn check_failed(code: Code, known: bool) -> String {
    let why = match code {
        Code::Offline => "BuildMed can't be reached. Check your internet connection.",
        Code::ClockWrong => {
            "The secure connection failed. Check that this PC's date and time are right."
        }
        _ => "BuildMed can't check licences right now. Try again in a few minutes.",
    };
    if known {
        format!("{why} What you see here may be out of date.")
    } else {
        why.to_owned()
    }
}

/// Why a key added no licence, by the hub's code.
fn key_refused(code: &str) -> &'static str {
    match code {
        "notAKey" => {
            "That isn't a whole licence key. It starts with bm_lic_ and has 64 letters and digits after that. Copy all of it."
        }
        "refused" => {
            "This key can't be used. It may have been used already, or be too old. Ask BuildMed for a new one."
        }
        "activeLicence" => {
            "Your account already has a licence for this product, so the key wasn't used. To change your licence, ask BuildMed."
        }
        "rateLimited" => "Too many keys were tried. Wait 15 minutes, then try again.",
        "signedOut" => "Your sign-in has ended. Sign in again, then add the key.",
        "offline" => {
            "BuildMed can't be reached. Check your internet connection, and look above whether the licence was added before you try again."
        }
        "clockWrong" => {
            "The secure connection failed. Check that this PC's date and time are right, then try again."
        }
        _ => "BuildMed can't add licences right now. Try again in a few minutes.",
    }
}

/// The licences and the account's email, shared by Settings and the hero.
#[derive(Clone, Copy)]
pub struct Licences {
    pub view: RwSignal<Option<View>>,
    pub email: RwSignal<Option<String>>,
    /// Counts reads of the email, so a slow one can't bring back the address
    /// of an account that has signed out since.
    email_read: RwSignal<u32>,
}

impl Licences {
    pub fn new() -> Self {
        Self {
            view: RwSignal::new(None),
            email: RwSignal::new(None),
            email_read: RwSignal::new(0),
        }
    }

    /// Follows the hub, for the page's lifetime.
    pub fn follow(self) {
        spawn_local(async move {
            bridge::listen_licences(move |view| self.view.set(Some(view))).await;
            if let Some(view) = bridge::licences().await {
                self.view.set(Some(view));
            }
        });
    }

    pub fn read_email(self) {
        self.forget_email();
        let read = self.email_read.get_untracked();
        spawn_local(async move {
            let email = bridge::account_email().await;
            if self.email_read.get_untracked() == read {
                self.email.set(email);
            }
        });
    }

    pub fn forget_email(self) {
        self.email_read.update_untracked(|n| *n += 1);
        self.email.set(None);
    }

    pub fn show_demo(self, data: demo::Data, state: &str) {
        self.view.set(Some(demo::licences(state)));
        self.email.set(Some(demo::email(data).to_owned()));
    }

    /// Whether the list is being read, or is about to be.
    pub fn checking(self) -> bool {
        self.view
            .with(|v| v.as_ref().is_none_or(|v| v.checking || v.error.is_none()))
    }

    pub fn check_again(self) {
        if !bridge::in_tauri() {
            return;
        }
        spawn_local(async move {
            if let Some(view) = bridge::refresh_licences().await {
                self.view.set(Some(view));
            }
        });
    }
}

#[component]
pub fn LicenceSettings(licences: Licences) -> impl IntoView {
    let error = RwSignal::new(None::<&'static str>);
    let notice = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let input: NodeRef<html::Input> = NodeRef::new();
    let checking = move || {
        licences
            .view
            .with(|v| v.as_ref().is_some_and(|v| v.checking))
    };

    let submit = move |ev: ev::SubmitEvent| {
        ev.prevent_default();
        let Some(field) = input.get_untracked() else {
            return;
        };
        if busy.get_untracked() || field.value().trim().is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        notice.set(None);
        let key = field.value();
        spawn_local(async move {
            match bridge::redeem_licence(&key).await {
                Ok(product) => {
                    field.set_value("");
                    notice.set(Some(format!(
                        "Licence added for {}.",
                        products::name(&product)
                    )));
                }
                // The key stays, to compare or correct.
                Err(code) => error.set(Some(key_refused(&code))),
            }
            busy.set(false);
            request_animation_frame(|| focus_by_id(INPUT_ID));
        });
    };

    view! {
        <div class="settings__fact">
            <span class="settings__fact-label">"Licences"</span>
            <div class="settings__fact-value">
                <ul class="licences">
                    {move || {
                        let view = licences.view.get();
                        let checking = view.as_ref().is_none_or(|v| v.checking);
                        view.map(|v| v.products)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|licence| {
                                view! {
                                    <li>
                                        <span>{products::name(&licence.product)}</span>
                                        <span class="licences__line">
                                            {line(&licence, checking, format::date)}
                                        </span>
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ul>
                <p class="settings__note" role="status">
                    {move || {
                        let view = licences.view.get()?;
                        let known = view.products.iter().any(|p| p.state != State::Unknown);
                        let text = check_failed(view.error?, known);
                        Some(view! { <span class="is-error">{text}</span> })
                    }}
                </p>
                <div class="account__actions">
                    <button
                        type="button"
                        class="settings__button"
                        aria-disabled=move || checking().to_string()
                        on:click=move |_| {
                            if !checking() {
                                licences.check_again();
                            }
                        }
                    >
                        {move || if checking() { "Checking…" } else { "Check again" }}
                    </button>
                    <button
                        type="button"
                        class="settings__button"
                        on:click=move |_| spawn_local(async {
                            bridge::open_account_site().await;
                        })
                    >
                        "Request access on the account site"
                    </button>
                </div>
            </div>
        </div>
        <form class="tester-key" on:submit=submit>
            <h3 class="tester-key__title">"Add a licence"</h3>
            <label class="tester-key__label" for=INPUT_ID>
                "Paste the licence key you were given. It adds the licence to this account, and works once."
            </label>
            <div class="tester-key__row">
                <input
                    id=INPUT_ID
                    class="tester-key__input"
                    type="text"
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck="false"
                    placeholder="bm_lic_…"
                    aria-describedby=MESSAGE_ID
                    aria-invalid=move || error.get().is_some().to_string()
                    aria-busy=move || busy.get().to_string()
                    node_ref=input
                />
                <button
                    class="tester-key__button"
                    type="submit"
                    aria-disabled=move || busy.get().to_string()
                >
                    {move || if busy.get() { "Adding…" } else { "Add licence" }}
                </button>
            </div>
            <p id=MESSAGE_ID class="tester-key__message" role="status" aria-live="polite">
                {move || error.get().map(|text| view! { <span class="is-error">{text}</span> })}
                {move || {
                    notice.get().map(|text| view! { <span class="tester-key__notice">{text}</span> })
                }}
            </p>
        </form>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_licence_says_what_it_covers_and_until_when() {
        let of = |state, development, ends_at| {
            let licence = ProductLicence {
                product: "medsim".into(),
                state,
                development,
                ends_at,
            };
            line(&licence, false, |end| format!("day {end}"))
        };
        assert_eq!(
            of(State::Current, true, Some(9)),
            "Release and Development, until day 9"
        );
        assert_eq!(
            of(State::Current, false, None),
            "Release only, with no end date"
        );
        assert_eq!(
            of(State::Ended, true, Some(9)),
            "Ended (it ran until day 9)"
        );
        assert_eq!(of(State::None, false, None), "No licence");
        assert_eq!(of(State::Unknown, false, None), "Not checked yet");
    }

    #[test]
    fn a_used_key_isnt_blamed_on_the_connection() {
        assert!(key_refused("refused").contains("used already"));
        // After a lost answer the key may have worked.
        assert!(key_refused("offline").contains("look above"));
        assert!(key_refused("something new").contains("right now"));
    }
}
