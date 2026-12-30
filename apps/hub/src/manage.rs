//! The product's Manage menu (#117): Repair and Uninstall, beside Play.
//!
//! A menu button in the WAI-ARIA pattern: the trigger opens a `role="menu"`
//! of two items, focus moves into it, the arrow keys, Home and End move
//! between the items, Esc closes it and hands focus back to the trigger, and
//! a press outside closes it. Uninstall can't be undone, so it uses the same
//! two-press confirmation as Cancel (#108): its first press arms it, a
//! second, later press uninstalls. That works with UI Automation's Invoke
//! and screen readers, which a hold-to-confirm wouldn't.

use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::confirm;
use crate::focus_by_id;
use crate::install::Hub;

pub const TRIGGER_ID: &str = "manage-trigger";
const MENU_ID: &str = "manage-menu";
const REPAIR_ID: &str = "manage-repair";
pub const UNINSTALL_ID: &str = "manage-uninstall";
const UNINSTALL_HINT_ID: &str = "manage-uninstall-hint";
const RUNNING_NOTE_ID: &str = "manage-running";
/// The menu's items, top to bottom, for the arrow keys.
const ITEMS: [&str; 2] = [REPAIR_ID, UNINSTALL_ID];

const DOTS_ICON: &str = "M5.5 12h.01M12 12h.01M18.5 12h.01";
const REPAIR_ICON: &str =
    "M12 3.5l7 2.8v5.2c0 4.2-2.9 7.6-7 9-4.1-1.4-7-4.8-7-9V6.3zM9 12l2.2 2.2L15.5 10";
const UNINSTALL_ICON: &str = "M4.5 7h15M9.5 7V4.5h5V7M6.5 7l.9 12.5h9.2L17.5 7M10 11v5M14 11v5";

fn icon(path: &'static str, size: u32, stroke: &'static str) -> impl IntoView {
    view! {
        <svg viewBox="0 0 24 24" width=size height=size aria-hidden="true">
            <path
                d=path
                fill="none"
                stroke="currentColor"
                stroke-width=stroke
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Which item the arrow keys move to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    First,
    Last,
    Next,
    Previous,
}

/// The item a key moves to, from the focused item's index (`None` if focus
/// isn't on an item). Next and Previous wrap round, as menus do.
pub fn step(current: Option<usize>, how: Move, count: usize) -> usize {
    match (how, current) {
        (Move::First, _) | (Move::Next, None) => 0,
        (Move::Last, _) | (Move::Previous, None) => count - 1,
        (Move::Next, Some(i)) => (i + 1) % count,
        (Move::Previous, Some(i)) => (i + count - 1) % count,
    }
}

fn focused_item() -> Option<usize> {
    let id = document().active_element()?.id();
    ITEMS.iter().position(|item| *item == id)
}

fn focus_item(how: Move) {
    focus_by_id(ITEMS[step(focused_item(), how, ITEMS.len())]);
}

/// Opens the menu with focus on one of its items: the first, or Uninstall
/// when an error says to uninstall.
pub fn open_at(hub: Hub, item: &'static str) {
    hub.menu_open.set(true);
    request_animation_frame(move || focus_by_id(item));
}

/// The Manage button and its menu. `running`: the product is running, so
/// both items are unavailable and the menu says why.
#[component]
pub fn ManageMenu(hub: Hub, running: Signal<bool>, name: Signal<String>) -> impl IntoView {
    let open = hub.menu_open;
    let root = NodeRef::<leptos::html::Div>::new();
    let close = move |refocus: bool| {
        open.set(false);
        hub.confirm_uninstall.disarm();
        if refocus {
            request_animation_frame(|| focus_by_id(TRIGGER_ID));
        }
    };

    // A press anywhere outside closes the menu and leaves focus where the
    // press put it.
    let outside = window_event_listener(ev::pointerdown, move |ev| {
        if !open.get_untracked() {
            return;
        }
        let inside = root
            .get_untracked()
            .zip(ev.target())
            .is_some_and(|(root, target)| {
                target
                    .dyn_into::<web_sys::Node>()
                    .is_ok_and(|node| root.contains(Some(&node)))
            });
        if !inside {
            close(false);
        }
    });
    // However the menu closes (a choice, a press outside, Esc, Tab, a
    // phase change), an armed Uninstall goes back to its first press, so
    // reopening the menu never uninstalls on one press.
    Effect::new(move |_| {
        if !open.get() {
            hub.confirm_uninstall.disarm();
        }
    });
    // Esc closes it from anywhere, and puts an armed Uninstall back, unless
    // the Install dialog or Settings is open and Esc is theirs.
    let escape = window_event_listener(ev::keydown, move |ev| {
        if open.get_untracked()
            && ev.key() == "Escape"
            && !hub.shell.dialog.get_untracked()
            && !hub.shell.settings_open.get_untracked()
        {
            ev.prevent_default();
            close(true);
        }
    });
    on_cleanup(move || {
        outside.remove();
        escape.remove();
    });

    let on_trigger_key = move |ev: ev::KeyboardEvent| {
        let how = match ev.key().as_str() {
            "ArrowDown" => Move::First,
            "ArrowUp" => Move::Last,
            _ => return,
        };
        ev.prevent_default();
        open.set(true);
        request_animation_frame(move || focus_item(how));
    };
    let on_menu_key = move |ev: ev::KeyboardEvent| {
        let how = match ev.key().as_str() {
            "ArrowDown" => Move::Next,
            "ArrowUp" => Move::Previous,
            "Home" => Move::First,
            "End" => Move::Last,
            // Tab leaves the menu, and closes it on the way. Focus goes back
            // to the trigger first, so Tab moves on from there instead of
            // from a removed item (which would drop focus to the page).
            "Tab" => {
                focus_by_id(TRIGGER_ID);
                close(false);
                return;
            }
            _ => return,
        };
        ev.prevent_default();
        focus_item(how);
    };

    let armed = move || hub.confirm_uninstall.armed();
    let disabled = move || running.get().to_string();

    view! {
        <div class="manage" node_ref=root>
            <button
                id=TRIGGER_ID
                class="manage__trigger"
                type="button"
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                // Only while the menu exists, so it never names a missing element.
                aria-controls=move || open.get().then_some(MENU_ID)
                aria-label=move || format!("Manage {}", name.get())
                title="Repair or uninstall"
                on:keydown=on_trigger_key
                on:click=move |_| {
                    if open.get_untracked() {
                        close(false);
                    } else {
                        open_at(hub, REPAIR_ID);
                    }
                }
            >
                {icon(DOTS_ICON, 20, "3")}
            </button>
            <Show when=move || open.get()>
                <div class="manage__popover">
                    <Show when=move || running.get()>
                        <p id=RUNNING_NOTE_ID class="manage__note">
                            {move || format!("Close {} to repair or uninstall it.", name.get())}
                        </p>
                    </Show>
                    <div
                        id=MENU_ID
                        class="manage__menu"
                        role="menu"
                        aria-labelledby=TRIGGER_ID
                        aria-describedby=move || running.get().then_some(RUNNING_NOTE_ID)
                        on:keydown=on_menu_key
                    >
                        <button
                            id=REPAIR_ID
                            class="manage__item"
                            type="button"
                            role="menuitem"
                            tabindex="-1"
                            aria-disabled=disabled
                            on:click=move |_| {
                                if !running.get_untracked() {
                                    hub.repair();
                                }
                            }
                        >
                            {icon(REPAIR_ICON, 18, "2")}
                            <span class="manage__text">
                                <span class="manage__label">"Repair"</span>
                                <span class="manage__detail">
                                    "Check the files and fix damaged ones"
                                </span>
                            </span>
                        </button>
                        <div class="manage__separator" role="separator"></div>
                        <button
                            id=UNINSTALL_ID
                            class="manage__item manage__item--danger"
                            class:is-armed=armed
                            type="button"
                            role="menuitem"
                            tabindex="-1"
                            aria-disabled=disabled
                            aria-describedby=UNINSTALL_HINT_ID
                            on:keydown=confirm::ignore_key_repeat
                            on:click=move |_| {
                                if !running.get_untracked() && hub.confirm_uninstall.press() {
                                    hub.uninstall();
                                }
                            }
                        >
                            {icon(UNINSTALL_ICON, 18, "2")}
                            <span class="manage__text">
                                <span class="manage__label">
                                    {move || if armed() { "Uninstall now" } else { "Uninstall" }}
                                </span>
                                <span class="manage__detail">
                                    "Remove the installed files. Files you added stay."
                                </span>
                            </span>
                        </button>
                    </div>
                    <Show when=armed>
                        <p id=UNINSTALL_HINT_ID class="manage__hint" role="status">
                            {move || format!("Press again to remove {} from this PC. Esc keeps it.", name.get())}
                        </p>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrow_keys_wrap_round_the_items() {
        assert_eq!(step(Some(0), Move::Next, 2), 1);
        assert_eq!(step(Some(1), Move::Next, 2), 0);
        assert_eq!(step(Some(0), Move::Previous, 2), 1);
        assert_eq!(step(Some(1), Move::Previous, 2), 0);
    }

    #[test]
    fn home_end_and_a_lost_focus_land_on_an_edge() {
        assert_eq!(step(Some(1), Move::First, 2), 0);
        assert_eq!(step(Some(0), Move::Last, 2), 1);
        assert_eq!(step(None, Move::Next, 2), 0);
        assert_eq!(step(None, Move::Previous, 2), 1);
    }
}
