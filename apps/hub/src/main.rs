//! BuildMed Hub UI: the WebView2 showcase screen (ADR 0001, issue #2).
//!
//! An RSI-style layout in the BuildMed brand: a custom title bar, a left rail
//! of product tiles, full-bleed hero art, a big action button and news cards.
//! The Hub Test App's button installs, shows progress and plays (#18,
//! `install`); the engine does the work in the Tauri process.

mod account;
mod bridge;
mod confirm;
mod demo;
mod format;
mod install;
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
use install::{ActionArea, DemoSwitcher, Hub, InstallDialog};
use products::{PRODUCTS, Product, Status};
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
    let hub = Hub::new(settings_open, settings_section);
    let test_app = PRODUCTS
        .iter()
        .find(|p| p.key == "test-app")
        .expect("the Hub Test App is in the catalog");
    let test_app_name = Signal::derive(move || hero_name(hub, test_app));
    // Signed out, the whole window below the title bar is the sign-in
    // screen (#120). A build without accounts keeps the tester flow.
    let account = Account::new(hub);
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
            hub.dialog.set(false);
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
    if hub.demo.get_untracked().is_some()
        && let Some(index) = demo::settings_section().and_then(|key| settings::section_index(&key))
    {
        settings_section.set(index);
        settings_open.set(true);
    }
    // The demo shows the Hub Test App's states, so it starts on its tile.
    if hub.demo.get_untracked().is_some()
        && let Some(index) = PRODUCTS.iter().position(|p| p.key == "test-app")
    {
        selected.set(index);
    }

    view! {
        <div class="shell">
            // The title bar stays usable (minimise, close, drag) while the
            // dialog is open.
            <TitleBar hub=hub account=account />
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
                        <div class="body" inert=move || hub.dialog.get()>
                            <Rail selected=selected settings_open=settings_open />
                            <main class="content" id="content">
                                // The product panel stays mounted while Settings
                                // is open, hidden, so the rail's tabs always
                                // control a real panel.
                                <div class="product-view" hidden=move || settings_open.get()>
                                    <Hero selected=selected hub=hub />
                                    <News />
                                </div>
                                <Show when=move || settings_open.get()>
                                    <SettingsView
                                        open=settings_open
                                        current=settings_section
                                        hub=hub
                                        account=account
                                    />
                                </Show>
                            </main>
                        </div>
                    }
                        .into_any()
                }
            }}
            <InstallDialog hub=hub product_name=test_app_name />
            <DemoSwitcher hub=hub />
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
fn hero_name(hub: Hub, product: &Product) -> String {
    match hub
        .demo
        .get()
        .and_then(|(data, _)| demo::product_name(data))
    {
        Some(long) if product.status == Status::Installable => long.to_owned(),
        _ => product.name.to_owned(),
    }
}

/// The custom dark title bar: brand, the account button and window controls.
#[component]
fn TitleBar(hub: Hub, account: Account) -> impl IntoView {
    view! {
        <header class="titlebar" data-tauri-drag-region>
            <div class="titlebar__brand" data-tauri-drag-region>
                <img class="titlebar__logo" src="assets/logo.svg" alt="" width="20" height="20" />
                <span class="wordmark" data-tauri-drag-region>"BuildMed"</span>
                <span class="titlebar__app" data-tauri-drag-region>"Hub"</span>
            </div>
            <div class="titlebar__right">
                <AccountButton account=account hub=hub />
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
                                aria-label=tile_label(product)
                                title=product.name
                                on:click=move |_| {
                                    selected.set(index);
                                    settings_open.set(false);
                                }
                            >
                                <span class="tile__art" aria-hidden="true"></span>
                                <span class="tile__name">{product.short_name}</span>
                                {(product.status == Status::ComingSoon)
                                    .then(|| view! { <span class="tile__badge">"Soon"</span> })}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <SettingsGear open=settings_open />
        </nav>
    }
}

fn tile_label(product: &Product) -> String {
    match product.status {
        Status::ComingSoon => format!("{}, coming soon", product.name),
        Status::Installable => product.name.to_string(),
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
fn Hero(selected: RwSignal<usize>, hub: Hub) -> impl IntoView {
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
                let product = PRODUCTS[selected.get()];
                view! {
                    <div class="hero__content">
                        <h1 class="hero__title" title=move || hero_name(hub, &product)>
                            {move || hero_name(hub, &product)}
                        </h1>
                        <p class="hero__tagline">{product.tagline}</p>
                        <div class="hero__actions">
                            {match product.status {
                                Status::ComingSoon => view! {
                                    <button class="action action--soon" type="button" disabled>
                                        "Coming soon"
                                    </button>
                                    <p class="hero__meta">{product.meta}</p>
                                }
                                .into_any(),
                                Status::Installable => {
                                    let name = Signal::derive(move || hero_name(hub, &product));
                                    view! { <ActionArea hub=hub name=name /> }.into_any()
                                }
                            }}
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
            "The first build of the hub: a one-click setup for Windows, with MedSim on the way.",
        ),
        (
            "MedSim",
            "Laparoscopic training at home",
            "MedSim, our laparoscopic surgery simulator, joins the hub after milestone 1.",
        ),
        (
            "Updates",
            "Small, verified updates",
            "Products update in signed chunks, so a new build only downloads what changed.",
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
