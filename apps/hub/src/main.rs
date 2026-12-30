//! BuildMed Hub UI: the WebView2 showcase screen (ADR 0001, issue #2).
//!
//! An RSI-style layout in the BuildMed brand: a custom title bar, a left rail
//! of product tiles, full-bleed hero art, a big action button and news cards.
//! Each product's button installs, shows progress and plays (#18,
//! `install`); the engine does the work in the Tauri process.

mod account;
mod bridge;
mod confirm;
mod demo;
mod format;
mod install;
mod licences;
mod manage;
mod panic_place;
mod products;
mod settings;
mod tester_key;
mod window_controls;

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use account::{Account, AccountButton, SignInAnnouncer, SignInScreen};
use install::{ActionArea, DemoSwitcher, Hub, InstallDialog, Shell};
use products::{PRODUCTS, Product};
use settings::{SettingsGear, SettingsView};

fn main() {
    // The hub reports where the UI panicked, never the message
    // (`docs/crash-reports.md`); the console gets the whole panic.
    std::panic::set_hook(Box::new(|info| {
        bridge::report_panic(
            info.location()
                .and_then(|at| panic_place::find(at.file(), at.line())),
        );
        console_error_panic_hook::hook(info);
    }));
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    // MedSim is the flagship, so it is selected first.
    let selected = RwSignal::new(0usize);
    // The Settings view replaces the hero and news while open.
    let settings_open = RwSignal::new(false);
    let settings_section = RwSignal::new(0usize);
    let shell = Shell::new(settings_open, settings_section);
    let hubs = Hub::all(shell);
    let selected_name = Signal::derive(move || hero_name(shell, hubs[selected.get()].product));
    // Signed out, the whole window below the title bar is the sign-in
    // screen (#120). A build without accounts keeps the tester flow.
    let account = Account::new(shell);
    let licences = shell.licences;
    if shell.demo.get_untracked().is_some() {
        Effect::new(move |_| {
            if let Some((data, state)) = shell.demo.get() {
                licences.show_demo(data, &state);
            }
        });
    } else {
        licences.follow();
        let phase = Memo::new(move |_| account.phase());
        Effect::new(move |_| match phase.get() {
            account::Phase::SignedIn => licences.read_email(),
            _ => licences.email.set(None),
        });
    }
    let gate = Memo::new(move |_| match account.phase() {
        account::Phase::Checking => Gate::Checking,
        phase if phase.is_open() => Gate::Open,
        _ => Gate::SignIn,
    });
    // The Library's Settings and dialog close behind the sign-in screen.
    // When the gate changes (signed in, signed out, a session that ended),
    // the focused control has gone with the old screen: focus moves to
    // Sign in, or to the selected product's tile.
    Effect::new(move |before: Option<Gate>| {
        let now = gate.get();
        if now == Gate::SignIn {
            shell.dialog.set(false);
            settings_open.set(false);
        }
        if before.is_some_and(|b| b != Gate::Checking && b != now) {
            request_animation_frame(move || {
                let lost = document()
                    .active_element()
                    .is_none_or(|e| e.tag_name().eq_ignore_ascii_case("body"));
                if lost {
                    match now {
                        Gate::SignIn => focus_by_id(account::SIGN_IN_ID),
                        Gate::Open => focus_tile(selected.get_untracked()),
                        Gate::Checking => {}
                    }
                }
            });
        }
        now
    });
    // The demo can open Settings at a section (`?settings=library`).
    if shell.demo.get_untracked().is_some()
        && let Some(index) = demo::settings_section().and_then(|key| settings::section_index(&key))
    {
        settings_section.set(index);
        settings_open.set(true);
    }
    // The demo starts on the Hub Test App's tile, or `?product=medsim`.
    if shell.demo.get_untracked().is_some()
        && let Some(index) = PRODUCTS
            .iter()
            .position(|p| p.id == demo::initial_product())
    {
        selected.set(index);
    }

    view! {
        <div class="shell">
            // The title bar stays usable (minimise, close, drag) while the
            // dialog is open.
            <TitleBar shell=shell account=account />
            // Above the gate, so it outlives the screens it speaks for.
            <SignInAnnouncer account=account />
            {move || match gate.get() {
                // The status is read from this PC: a moment at most.
                Gate::Checking => view! { <div class="body body--gate"></div> }.into_any(),
                Gate::SignIn => {
                    view! {
                        <div class="body body--gate">
                            <SignInScreen account=account />
                        </div>
                    }
                        .into_any()
                }
                Gate::Open => {
                    view! {
                        // The rest of the window is inert while the dialog is
                        // open, so focus stays in it.
                        <div class="body" inert=move || shell.dialog.get()>
                            <Rail selected=selected settings_open=settings_open />
                            <main class="content" id="content">
                                // The product panel stays mounted while Settings
                                // is open, hidden, so the rail's tabs always
                                // control a real panel.
                                <div class="product-view" hidden=move || settings_open.get()>
                                    <Hero selected=selected shell=shell hubs=hubs />
                                    <News />
                                </div>
                                <Show when=move || settings_open.get()>
                                    <SettingsView
                                        open=settings_open
                                        current=settings_section
                                        shell=shell
                                        account=account
                                    />
                                </Show>
                            </main>
                        </div>
                    }
                        .into_any()
                }
            }}
            {move || {
                let hub = hubs[selected.get()];
                view! {
                    <InstallDialog hub=hub product_name=selected_name />
                    <DemoSwitcher hub=hub />
                }
            }}
        </div>
    }
}

/// What fills the window under the title bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gate {
    Checking,
    SignIn,
    Open,
}

/// The product's name as the hero shows it: the demo's worst case may
/// replace it with a long one.
fn hero_name(shell: Shell, product: &Product) -> String {
    match shell
        .demo
        .get()
        .and_then(|(data, _)| demo::product_name(data))
    {
        Some(long) => long.to_owned(),
        _ => product.name.to_owned(),
    }
}

/// The custom dark title bar: brand, the account button and window controls.
#[component]
fn TitleBar(shell: Shell, account: Account) -> impl IntoView {
    view! {
        <header class="titlebar" data-tauri-drag-region>
            <div class="titlebar__brand" data-tauri-drag-region>
                <img class="titlebar__logo" src="assets/logo.svg" alt="" width="20" height="20" />
                <span class="wordmark" data-tauri-drag-region>"BuildMed"</span>
                <span class="titlebar__app" data-tauri-drag-region>"Hub"</span>
            </div>
            <div class="titlebar__right">
                <AccountButton account=account shell=shell />
                <div class="winctl" role="group" aria-label="Window">
                    <button
                        class="winctl__btn"
                        type="button"
                        aria-label="Minimize window"
                        on:click=|_| window_controls::minimize()
                    >
                        <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                            <path d="M0 5h10" stroke="currentColor" stroke-width="1" />
                        </svg>
                    </button>
                    <button
                        class="winctl__btn"
                        type="button"
                        aria-label="Maximize or restore window"
                        on:click=|_| window_controls::toggle_maximize()
                    >
                        <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                            <rect
                                x="0.5"
                                y="0.5"
                                width="9"
                                height="9"
                                fill="none"
                                stroke="currentColor"
                                stroke-width="1"
                            />
                        </svg>
                    </button>
                    <button
                        class="winctl__btn winctl__btn--close"
                        type="button"
                        aria-label="Close window"
                        on:click=|_| window_controls::close()
                    >
                        <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                            <path d="M0 0l10 10M10 0L0 10" stroke="currentColor" stroke-width="1" />
                        </svg>
                    </button>
                </div>
            </div>
        </header>
    }
}

/// The left rail: one tile per product, a vertical tab list with arrow keys,
/// and the settings gear pinned to the bottom.
#[component]
fn Rail(selected: RwSignal<usize>, settings_open: RwSignal<bool>) -> impl IntoView {
    let on_keydown = move |ev: ev::KeyboardEvent| {
        let count = PRODUCTS.len();
        let current = selected.get_untracked();
        let next = match ev.key().as_str() {
            "ArrowDown" | "ArrowRight" => (current + 1) % count,
            "ArrowUp" | "ArrowLeft" => (current + count - 1) % count,
            "Home" => 0,
            "End" => count - 1,
            _ => return,
        };
        ev.prevent_default();
        selected.set(next);
        settings_open.set(false);
        focus_tile(next);
    };

    view! {
        <nav class="rail" aria-label="Products">
            <div
                class="rail__tiles"
                role="tablist"
                aria-orientation="vertical"
                on:keydown=on_keydown
            >
                {PRODUCTS
                    .iter()
                    .enumerate()
                    .map(|(index, product)| {
                        let is_selected = move || selected.get() == index;
                        view! {
                            <button
                                type="button"
                                role="tab"
                                id=tile_id(product)
                                class=format!("tile tile--{}", product.key)
                                class:is-selected=move || is_selected() && !settings_open.get()
                                aria-selected=move || is_selected().to_string()
                                aria-controls="hero"
                                tabindex=move || if is_selected() { "0" } else { "-1" }
                                aria-label=product.name
                                title=product.name
                                on:click=move |_| {
                                    selected.set(index);
                                    settings_open.set(false);
                                }
                            >
                                <span class="tile__art" aria-hidden="true"></span>
                                <span class="tile__name">{product.short_name}</span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <SettingsGear open=settings_open />
        </nav>
    }
}

fn tile_id(product: &Product) -> String {
    format!("tile-{}", product.key)
}

fn focus_tile(index: usize) {
    focus_by_id(&tile_id(&PRODUCTS[index]));
}

/// Moves keyboard focus to the element with this ID, if there is one.
pub(crate) fn focus_by_id(id: &str) {
    let Some(element) = document().get_element_by_id(id) else {
        return;
    };
    if let Ok(element) = element.dyn_into::<web_sys::HtmlElement>() {
        let _ = element.focus();
    }
}

/// Full-bleed hero art with the logo, product name and the big action button.
#[component]
fn Hero(selected: RwSignal<usize>, shell: Shell, hubs: [Hub; PRODUCTS.len()]) -> impl IntoView {
    view! {
        <section
            id="hero"
            class="hero"
            role="tabpanel"
            aria-labelledby=move || tile_id(&PRODUCTS[selected.get()])
        >
            // Every product's art stays in the DOM, loaded, so switching
            // products shows the new art at once, with no flash.
            {PRODUCTS
                .iter()
                .enumerate()
                .map(|(index, product)| {
                    view! {
                        <div
                            class=format!("hero__art hero__art--{}", product.key)
                            class:is-active=move || selected.get() == index
                            aria-hidden="true"
                        ></div>
                    }
                })
                .collect_view()}
            <div class="hero__scrim" aria-hidden="true"></div>
            {move || {
                let hub = hubs[selected.get()];
                let product = hub.product;
                let name = Signal::derive(move || hero_name(shell, product));
                view! {
                    <div class="hero__content">
                        <h1 class="hero__title" title=move || name.get()>
                            {move || name.get()}
                        </h1>
                        <p class="hero__tagline">{product.tagline}</p>
                        <div class="hero__actions">
                            <ActionArea hub=hub name=name />
                        </div>
                    </div>
                }
            }}
        </section>
    }
}

/// News cards under the hero. Static, first-party text for now.
#[component]
fn News() -> impl IntoView {
    const CARDS: [(&str, &str, &str); 3] = [
        (
            "Launcher",
            "BuildMed Hub preview",
            "The first build of the hub: a one-click setup for Windows, and one place for every BuildMed product.",
        ),
        (
            "MedSim",
            "Laparoscopic training at home",
            "MedSim, our laparoscopic surgery simulator, starts with a Development version. It is unfinished and changes often; Release comes later.",
        ),
        (
            "Updates",
            "Every build is checked",
            "Each build is signed. BuildMed Hub checks its files when it installs them, and again before the product starts.",
        ),
    ];

    view! {
        <section class="news" aria-labelledby="news-heading">
            <h2 id="news-heading" class="news__heading">"News"</h2>
            <ul class="news__grid">
                {CARDS
                    .iter()
                    .enumerate()
                    .map(|(index, (tag, title, body))| {
                        view! {
                            <li class=format!("card card--{index}")>
                                <div class="card__inner">
                                    <span class="card__art" aria-hidden="true"></span>
                                    <span class="card__tag">{*tag}</span>
                                    <span class="card__title">{*title}</span>
                                    <span class="card__body">{*body}</span>
                                </div>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </section>
    }
}
