//! A two-press confirmation, for an action that can't be undone (#108):
//! Cancel's first press arms it, a second, later press carries it out.
//!
//! It disarms after `DISARM_AFTER`, on Escape, or when the caller says the
//! state it guarded has moved on; never when focus leaves the button. So a
//! press that doesn't move focus (UI Automation's Invoke, a screen reader)
//! still completes it, while one slip can't:
//! - a second press sooner than `DOUBLE_PRESS_MS` after arming is the other
//!   half of a double-click, and is ignored;
//! - a held key's auto-repeat never counts (the button drops repeated
//!   keydowns; see `ignore_key_repeat`).

use std::time::Duration;

use leptos::ev;
use leptos::prelude::*;

/// How long an armed confirmation waits for its second press. Long enough
/// for a screen reader user to hear the hint and press again.
pub const DISARM_AFTER: Duration = Duration::from_secs(10);
/// A second press sooner than this after arming is a double-click.
pub const DOUBLE_PRESS_MS: f64 = 400.0;

/// What a press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The first press: ask again.
    Arm,
    /// Too soon after arming to be a second, deliberate press.
    Ignore,
    /// The second press: carry the action out.
    Confirm,
}

/// What a press at `now` does, given when the confirmation was armed (both
/// in milliseconds), or `None` if it isn't armed.
pub fn decide(armed_at: Option<f64>, now: f64) -> Press {
    match armed_at {
        None => Press::Arm,
        Some(at) if now - at < DOUBLE_PRESS_MS => Press::Ignore,
        Some(_) => Press::Confirm,
    }
}

/// The armed state, its time and its timer, in one place.
#[derive(Clone, Copy)]
pub struct TwoPress {
    armed_at: RwSignal<Option<f64>>,
    timer: StoredValue<Option<TimeoutHandle>>,
}

impl TwoPress {
    pub fn new() -> Self {
        Self {
            armed_at: RwSignal::new(None),
            timer: StoredValue::new(None),
        }
    }

    /// Whether the next press confirms (tracked, for the view).
    pub fn armed(&self) -> bool {
        self.armed_at.with(Option::is_some)
    }

    pub fn armed_untracked(&self) -> bool {
        self.armed_at.with_untracked(Option::is_some)
    }

    /// A press, at the browser's clock. Arms, ignores, or returns `true`
    /// when the caller should carry the action out (and disarms).
    pub fn press(&self) -> bool {
        match decide(self.armed_at.get_untracked(), js_sys::Date::now()) {
            Press::Arm => {
                self.arm();
                false
            }
            Press::Ignore => false,
            Press::Confirm => {
                self.disarm();
                true
            }
        }
    }

    fn arm(&self) {
        let this = *self;
        this.clear_timer();
        this.armed_at.set(Some(js_sys::Date::now()));
        let timer = set_timeout_with_handle(move || this.disarm(), DISARM_AFTER);
        this.timer.set_value(timer.ok());
    }

    /// Back to the first press.
    pub fn disarm(&self) {
        self.clear_timer();
        if self.armed_untracked() {
            self.armed_at.set(None);
        }
    }

    fn clear_timer(&self) {
        if let Some(handle) = self.timer.get_value() {
            handle.clear();
        }
        self.timer.set_value(None);
    }
}

/// For a confirming button's `keydown`: a held Enter repeats keydowns, and
/// each would click; only the first press of a key counts.
pub fn ignore_key_repeat(ev: ev::KeyboardEvent) {
    if ev.repeat() {
        ev.prevent_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_press_arms_and_a_later_one_confirms() {
        assert_eq!(decide(None, 1_000.0), Press::Arm);
        assert_eq!(
            decide(Some(1_000.0), 1_000.0 + DOUBLE_PRESS_MS),
            Press::Confirm
        );
        // Long after arming still confirms; the timer disarms, not this.
        assert_eq!(decide(Some(1_000.0), 9_000.0), Press::Confirm);
    }

    #[test]
    fn a_double_click_never_confirms() {
        for gap in [0.0, 1.0, 120.0, DOUBLE_PRESS_MS - 1.0] {
            assert_eq!(decide(Some(5_000.0), 5_000.0 + gap), Press::Ignore, "{gap}");
        }
    }
}
