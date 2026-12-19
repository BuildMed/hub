//! BuildMed Hub UI: the WebView2 showcase screen (ADR 0001, issue #2).
//!
//! An RSI-style layout in the BuildMed brand: a custom title bar, a left rail
//! of product tiles, full-bleed hero art, a big action button and news cards.
//! Nothing here downloads or installs yet; that comes with milestone 1.

mod products;
mod settings;
mod tester_key;
mod window_controls;

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use products::{PRODUCTS, Product, Status};
use settings::{SettingsGear, SettingsView};

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    // MedSim is the flagship, so it is selected first.
    let selected = RwSignal::new(0usize);
    // The placeholder Settings view replaces the hero and news while open.
    let settings_open = RwSignal::new(false);

    view! {
        <div class="shell">
            <TitleBar />
            <div class="body">
                <Rail selected=selected settings_open=settings_open />
                <main class="content" id="content">
                    // The product panel stays mounted while Settings is open,
                    // hidden, so the rail's tabs always control a real panel.
                    <div class="product-view" hidden=move || settings_open.get()>
                        <Hero selected=selected />
                        <News />
                    </div>
                    <Show when=move || settings_open.get()>
                        <SettingsView open=settings_open />
                    </Show>
                </main>
            </div>
        </div>
    }
}

/// The custom dark title bar: brand, sign-in and window controls.
#[component]
fn TitleBar() -> impl IntoView {
    view! {
        <header class="titlebar" data-tauri-drag-region>
            <div class="titlebar__brand" data-tauri-drag-region>
                <img class="titlebar__logo" src="assets/logo.svg" alt="" width="20" height="20" />
                <span class="wordmark" data-tauri-drag-region>"BuildMed"</span>
                <span class="titlebar__app" data-tauri-drag-region>"Hub"</span>
            </div>
            <div class="titlebar__right">
                <button
                    class="signin"
                    type="button"
                    title="Sign-in arrives with the mock sign-in issue"
                >
                    <span class="avatar" aria-hidden="true">
                        <svg viewBox="0 0 24 24" width="16" height="16">
                            <circle cx="12" cy="8.5" r="4" fill="currentColor" />
                            <path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7" fill="currentColor" />
                        </svg>
                    </span>
                    <span>"Sign in"</span>
                </button>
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
fn Hero(selected: RwSignal<usize>) -> impl IntoView {
    // Feedback for the action button; downloads arrive in a later issue.
    let notice = RwSignal::new(None::<&'static str>);
    Effect::new(move |_| {
        selected.track();
        notice.set(None);
    });

    view! {
        <section
            id="hero"
            class="hero"
            role="tabpanel"
            aria-labelledby=move || tile_id(&PRODUCTS[selected.get()])
        >
            // Every product's art stays in the DOM so the switch can cross-fade.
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
                        <div class="hero__brand rise">
                            <img src="assets/logo.svg" alt="" width="44" height="44" />
                            <span class="wordmark wordmark--large">"BuildMed"</span>
                        </div>
                        <h1 class="hero__title rise rise--2">{product.name}</h1>
                        <p class="hero__tagline rise rise--3">{product.tagline}</p>
                        <div class="hero__actions rise rise--4">
                            <ActionButton product=product notice=notice />
                            <p class="hero__meta" aria-live="polite">
                                {move || notice.get().unwrap_or(product.meta)}
                            </p>
                        </div>
                    </div>
                }
            }}
        </section>
    }
}

#[component]
fn ActionButton(product: Product, notice: RwSignal<Option<&'static str>>) -> impl IntoView {
    match product.status {
        Status::ComingSoon => view! {
            <button class="action action--soon" type="button" disabled>
                "Coming soon"
            </button>
        }
        .into_any(),
        Status::Installable => view! {
            <button
                class="action"
                type="button"
                on:click=move |_| {
                    notice.set(Some("Downloads arrive with the milestone 1 download issue."))
                }
            >
                <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
                    <path
                        d="M12 3v12m0 0l-5-5m5 5l5-5M4 20h16"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="2.4"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                    />
                </svg>
                "Install"
            </button>
        }
        .into_any(),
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
