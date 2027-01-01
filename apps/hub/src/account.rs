//! Signing in with a BuildMed account (#87, #120).
//!
//! The launcher opens only to a signed-in player. Signing in happens in the
//! system browser; the webview never sees a password or a token, only the
//! engine's status (`signedOut`, `signingIn`, `signedIn`) and, when a
//! command is refused, one fixed code. The status is read from this PC, so
//! a remembered account opens the Library at once, offline too.
//!
//! [`Model`] holds the rules and is tested without a browser; [`Account`]
//! wires it to the hub (`bridge`), or to the demo in a plain browser.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::bridge;
use crate::confirm::{self, TwoPress};
use crate::demo;
use crate::focus_by_id;
use crate::install::Shell;

pub const SIGN_IN_ID: &str = "gate-sign-in";
const REOPEN_ID: &str = "gate-reopen";
const SIGN_OUT_ID: &str = "account-sign-out";
const SIGN_OUT_HINT_ID: &str = "account-sign-out-hint";

/// What the engine says (`hub://sign-in` and `sign_in_status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remote {
    SignedOut,
    SigningIn,
    SignedIn,
}

impl Remote {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "signedOut" => Some(Self::SignedOut),
            "signingIn" => Some(Self::SigningIn),
            "signedIn" => Some(Self::SignedIn),
            _ => None,
        }
    }
}

/// Why the engine refused a sign-in command. `Other` is anything else: an
/// answer this UI doesn't know, or no hub at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    PortsBusy,
    Browser,
    TimedOut,
    Cancelled,
    Busy,
    Rejected,
    Offline,
    ClockWrong,
    Unavailable,
    Store,
    SignedOut,
    NotConfigured,
    Other,
}

impl Code {
    pub fn parse(text: &str) -> Self {
        match text {
            "portsBusy" => Self::PortsBusy,
            "browser" => Self::Browser,
            "timedOut" => Self::TimedOut,
            "cancelled" => Self::Cancelled,
            "busy" => Self::Busy,
            "rejected" => Self::Rejected,
            "offline" => Self::Offline,
            "clockWrong" => Self::ClockWrong,
            "unavailable" => Self::Unavailable,
            "store" => Self::Store,
            "signedOut" => Self::SignedOut,
            "notConfigured" => Self::NotConfigured,
            _ => Self::Other,
        }
    }

    /// Whether this code is worth telling the player about. A cancelled
    /// attempt, a busy one and a session that's already gone aren't
    /// failures: the status that follows says all there is to say.
    fn is_failure(self) -> bool {
        !matches!(
            self,
            Self::Cancelled | Self::Busy | Self::SignedOut | Self::NotConfigured
        )
    }
}

/// Where sign-in stands, as the screen shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Before the first status: a local read, a moment at most.
    Checking,
    /// This build has no account settings: the tester flow, as before.
    NotConfigured,
    SignedOut,
    /// Waiting for the browser.
    SigningIn,
    SignedIn,
}

impl Phase {
    /// Whether the Library is shown: signed in, or a build without
    /// accounts, which keeps the tester flow.
    pub fn is_open(self) -> bool {
        matches!(self, Self::SignedIn | Self::NotConfigured)
    }
}

/// A line on the sign-in screen about what just happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// The last attempt failed.
    Failed(Code),
    /// The session ended without the player signing out (the account site
    /// turned down a refresh: a password change, Sign out everywhere).
    Ended,
    /// The player pressed Sign out.
    SignedOutHere,
}

/// What the screen does when a command answers or the engine speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A `hub://sign-in` event: always the newest word.
    Status(Remote),
    StatusFailed(Code),
    /// The answer to a status read begun at `generation` (see
    /// [`Model::begin_read`]). Dropped if anything happened since.
    StatusRead {
        generation: u32,
        result: Result<Remote, Code>,
    },
    SignInDone {
        attempt: u32,
        result: Result<(), Code>,
    },
    SignOutDone(Result<(), Code>),
}

/// What the caller must do after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// A command failed: ask the engine where things stand now.
    ReadStatus,
}

/// The sign-in state and its rules, apart from any browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub phase: Phase,
    pub message: Option<Message>,
    /// The `sign_in` call in flight, by number. Its answer settles the
    /// attempt; answers to older calls are ignored.
    attempt: Option<u32>,
    attempts: u32,
    /// "Open the page again" is cancelling the old attempt; its new one
    /// starts only after that, and a second press waits for it.
    restarting: Option<u32>,
    /// Bumped by every account action, answer and status, so a status
    /// read that began before one of them can't undo it when it lands
    /// (a fallback poll's `signedIn` after Sign out, say).
    generation: u32,
    /// Sign out was pressed and hasn't answered yet.
    pub signing_out: bool,
    /// Why the last Sign out failed, shown beside it.
    pub sign_out_error: Option<Code>,
}

impl Default for Model {
    fn default() -> Self {
        Self::new(Phase::Checking)
    }
}

impl Model {
    pub fn new(phase: Phase) -> Self {
        Self {
            phase,
            message: None,
            attempt: None,
            attempts: 0,
            restarting: None,
            generation: 0,
            signing_out: false,
            sign_out_error: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.phase.is_open()
    }

    /// A status read is starting: its answer goes back with this number.
    pub fn begin_read(&self) -> u32 {
        self.generation
    }

    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Sign in was pressed. Returns the attempt's number when `sign_in`
    /// should be called, or `None` if an attempt is already going (a
    /// second press, a double-click), so one press makes one attempt.
    pub fn start(&mut self) -> Option<u32> {
        if self.phase != Phase::SignedOut || self.attempt.is_some() {
            return None;
        }
        self.bump();
        self.attempts += 1;
        self.attempt = Some(self.attempts);
        self.phase = Phase::SigningIn;
        self.message = None;
        Some(self.attempts)
    }

    /// Cancel was pressed while waiting. Returns whether to call
    /// `sign_in_cancel`. The screen goes back at once; the attempt's own
    /// answer (`cancelled`) arrives later and is ignored.
    pub fn cancel(&mut self) -> bool {
        if self.phase != Phase::SigningIn {
            return false;
        }
        self.bump();
        self.attempt = None;
        self.restarting = None;
        self.phase = Phase::SignedOut;
        self.message = None;
        true
    }

    /// "Open the page again": the engine never hands out the sign-in
    /// address, so this cancels the attempt and starts a fresh one, which
    /// opens a new tab. Returns the new attempt's number; the caller
    /// cancels the old one, then asks [`Model::restart_ready`] before it
    /// calls `sign_in`. One restart at a time: a second press while the
    /// first is cancelling does nothing.
    pub fn restart(&mut self) -> Option<u32> {
        if self.phase != Phase::SigningIn || self.restarting.is_some() {
            return None;
        }
        self.cancel();
        let attempt = self.start()?;
        self.restarting = Some(attempt);
        Some(attempt)
    }

    /// The old attempt is cancelled. Returns whether this restart is still
    /// wanted (no Cancel, no sign-in, no sign-out since), so `sign_in`
    /// should be called for it.
    pub fn restart_ready(&mut self, attempt: u32) -> bool {
        if self.restarting != Some(attempt) {
            return false;
        }
        self.restarting = None;
        self.attempt == Some(attempt)
    }

    /// Sign out was confirmed. Returns whether to call `sign_out`.
    pub fn sign_out(&mut self) -> bool {
        if self.phase != Phase::SignedIn || self.signing_out {
            return false;
        }
        self.bump();
        self.signing_out = true;
        self.sign_out_error = None;
        // Whatever attempt signed this session in is over: its late
        // answer must not reopen the Library after the sign-out.
        self.attempt = None;
        self.restarting = None;
        true
    }

    pub fn apply(&mut self, event: Event) -> Then {
        match event {
            Event::StatusRead { generation, result } => {
                if generation != self.generation {
                    return Then::Nothing;
                }
                self.apply(match result {
                    Ok(remote) => Event::Status(remote),
                    Err(code) => Event::StatusFailed(code),
                })
            }
            Event::Status(remote) => {
                self.bump();
                self.status(remote);
                Then::Nothing
            }
            Event::StatusFailed(Code::NotConfigured) => {
                self.phase = Phase::NotConfigured;
                self.message = None;
                Then::Nothing
            }
            Event::StatusFailed(code) => {
                // At startup the screen has nothing else to go on, so it
                // offers Sign in and says what went wrong. Later, a failed
                // read leaves the screen as it is.
                if self.phase == Phase::Checking {
                    self.phase = Phase::SignedOut;
                    self.message = Some(Message::Failed(code));
                }
                Then::Nothing
            }
            Event::SignInDone { attempt, result } => {
                if self.attempt != Some(attempt) {
                    return Then::Nothing;
                }
                self.bump();
                self.attempt = None;
                self.restarting = None;
                match result {
                    Ok(()) => {
                        // The same transition as the engine's "signed in".
                        self.status(Remote::SignedIn);
                        Then::Nothing
                    }
                    Err(Code::NotConfigured) => {
                        self.phase = Phase::NotConfigured;
                        self.message = None;
                        Then::Nothing
                    }
                    Err(code) => {
                        if code.is_failure() {
                            self.phase = Phase::SignedOut;
                            self.message = Some(Message::Failed(code));
                        }
                        Then::ReadStatus
                    }
                }
            }
            Event::SignOutDone(result) => {
                self.bump();
                self.signing_out = false;
                match result {
                    Ok(()) => {
                        self.phase = Phase::SignedOut;
                        self.message = Some(Message::SignedOutHere);
                        Then::Nothing
                    }
                    Err(code) => {
                        if code.is_failure() {
                            self.sign_out_error = Some(code);
                        }
                        Then::ReadStatus
                    }
                }
            }
        }
    }

    fn status(&mut self, remote: Remote) {
        match remote {
            Remote::SignedIn => {
                // The engine says so before `sign_in` returns (it still
                // has the browser tab to finish), so this, not the call's
                // answer, ends the attempt: a sign-out in between must not
                // be undone by that answer.
                self.attempt = None;
                self.restarting = None;
                if self.phase != Phase::SignedIn {
                    // A new session: an old Sign out error isn't about it.
                    self.sign_out_error = None;
                }
                self.phase = Phase::SignedIn;
                self.message = None;
            }
            Remote::SigningIn => {
                if self.phase != Phase::SigningIn {
                    self.phase = Phase::SigningIn;
                    self.message = None;
                }
            }
            Remote::SignedOut => {
                // While a `sign_in` call is out, its answer settles the
                // screen: the engine says "signed out" both when an
                // attempt fails and when "Open the page again" cancels
                // the old one, and neither should flash the first screen.
                if self.attempt.is_some() {
                    return;
                }
                match self.phase {
                    Phase::SignedIn => {
                        self.message = Some(if self.signing_out {
                            Message::SignedOutHere
                        } else {
                            Message::Ended
                        });
                        self.phase = Phase::SignedOut;
                    }
                    Phase::SignedOut => {}
                    Phase::Checking | Phase::SigningIn | Phase::NotConfigured => {
                        self.phase = Phase::SignedOut;
                    }
                }
            }
        }
    }
}

// ---- Words ----

/// The title and text of a failed attempt's message.
pub fn failure(code: Code) -> (&'static str, &'static str) {
    match code {
        Code::PortsBusy => (
            "BuildMed Hub couldn't listen for your browser",
            "Another app is using the ports BuildMed Hub signs in through (47621 to 47623). Close that app or restart your PC, then try again.",
        ),
        Code::Browser => (
            "Your browser didn't open",
            "BuildMed Hub couldn't open your default browser. Check that Windows has one set, then try again.",
        ),
        Code::TimedOut => (
            "Sign-in timed out",
            "BuildMed Hub stopped waiting for your browser after 30 minutes. Try again when you're ready.",
        ),
        Code::Rejected => (
            "Your account didn't accept this sign-in",
            "Try again. If it keeps happening, tell BuildMed.",
        ),
        Code::Offline => (
            "BuildMed Hub can't reach your account",
            "Check your internet connection, then try again.",
        ),
        Code::ClockWrong => (
            "BuildMed Hub couldn't connect securely",
            "Check that this PC's date and time are right, then try again.",
        ),
        Code::Unavailable => (
            "Your account can't be checked right now",
            "Try again in a few minutes. If it keeps happening, tell BuildMed.",
        ),
        Code::Store => (
            "Windows couldn't keep your sign-in",
            "BuildMed Hub keeps your sign-in in Windows Credential Manager, which didn't answer. Try again; if it keeps happening, restart your PC.",
        ),
        Code::Cancelled | Code::Busy | Code::SignedOut | Code::NotConfigured | Code::Other => (
            "Sign-in didn't work",
            "BuildMed Hub gave an unexpected answer. Try again; if it keeps happening, tell BuildMed.",
        ),
    }
}

fn sign_out_failure(code: Code) -> &'static str {
    match code {
        Code::Store => {
            "Windows Credential Manager didn't answer, so you're still signed in. Try again; if it keeps happening, restart your PC."
        }
        _ => "BuildMed Hub couldn't sign you out. Try again.",
    }
}

/// What a screen reader hears when sign-in moves from `before` to `now`.
/// Nothing at startup: a remembered account opening isn't news. A failed
/// attempt's message is its own alert.
pub fn announcement(before: Phase, now: (Phase, Option<Message>)) -> &'static str {
    if before == Phase::Checking || before == now.0 {
        return "";
    }
    match now {
        (Phase::SigningIn, _) => "Waiting for your browser.",
        (Phase::SignedIn, _) => "Signed in.",
        (Phase::SignedOut, Some(Message::Ended)) => "Your sign-in has ended.",
        (Phase::SignedOut, Some(Message::SignedOutHere)) => "Signed out.",
        (Phase::SignedOut, None) => "Sign-in cancelled.",
        _ => "",
    }
}

// ---- The account, wired to the hub ----

/// The account's state and actions, shared by the sign-in screen, the
/// header and Settings.
#[derive(Clone, Copy)]
pub struct Account {
    model: RwSignal<Model>,
    /// Sign out asks once more: signed out, the launcher needs the browser
    /// and the internet to open again.
    pub confirm_sign_out: TwoPress,
    /// The demo's pending "browser finished" timer.
    demo_timer: StoredValue<Option<TimeoutHandle>>,
    shell: Shell,
}

impl Account {
    pub fn new(shell: Shell) -> Self {
        let account = Self {
            model: RwSignal::new(Model::default()),
            confirm_sign_out: TwoPress::new(),
            demo_timer: StoredValue::new(None),
            shell,
        };
        if let Some((_, state)) = shell.demo.get_untracked() {
            // The demo's state picker sets the account too.
            account.show_demo(&state);
            Effect::new(move |_| {
                if let Some((_, state)) = shell.demo.get() {
                    account.show_demo(&state);
                }
            });
        } else {
            spawn_local(async move {
                let listening =
                    bridge::listen_sign_in(move |remote| account.apply(Event::Status(remote)))
                        .await;
                account.read_status();
                if !listening {
                    // Without the event, read the status (a local read,
                    // never the network) every few seconds, so an ended
                    // session or a finished sign-in still shows.
                    let _ = set_interval_with_handle(
                        move || account.read_status(),
                        std::time::Duration::from_secs(3),
                    );
                }
            });
        }
        account
    }

    fn is_demo(&self) -> bool {
        self.shell.demo.get_untracked().is_some()
    }

    fn show_demo(&self, state: &str) {
        self.clear_demo_timer();
        self.confirm_sign_out.disarm();
        self.model.set(demo::account(state));
        if state == "sign-out-failed" {
            self.shell.open_account();
        }
    }

    fn clear_demo_timer(&self) {
        if let Some(handle) = self.demo_timer.get_value() {
            handle.clear();
        }
        self.demo_timer.set_value(None);
    }

    pub fn get(&self) -> Model {
        self.model.get()
    }

    pub fn phase(&self) -> Phase {
        self.model.with(|m| m.phase)
    }

    fn apply(&self, event: Event) {
        let mut then = Then::Nothing;
        self.model.update(|m| then = m.apply(event));
        if then == Then::ReadStatus && !self.is_demo() {
            self.read_status();
        }
    }

    fn read_status(&self) {
        let account = *self;
        let generation = self.model.with_untracked(Model::begin_read);
        spawn_local(async move {
            let result = bridge::sign_in_status().await;
            account.apply(Event::StatusRead { generation, result });
        });
    }

    fn run(&self, attempt: u32) {
        let account = *self;
        if self.is_demo() {
            // The demo's browser "finishes" a few seconds later.
            self.clear_demo_timer();
            let handle = set_timeout_with_handle(
                move || {
                    account.apply(Event::SignInDone {
                        attempt,
                        result: Ok(()),
                    })
                },
                std::time::Duration::from_secs(4),
            );
            self.demo_timer.set_value(handle.ok());
            return;
        }
        spawn_local(async move {
            let result = bridge::sign_in().await;
            account.apply(Event::SignInDone { attempt, result });
        });
    }

    pub fn sign_in(&self) {
        let mut attempt = None;
        self.model.update(|m| attempt = m.start());
        if let Some(attempt) = attempt {
            self.run(attempt);
        }
    }

    pub fn cancel(&self) {
        let mut go = false;
        self.model.update(|m| go = m.cancel());
        if !go {
            return;
        }
        self.clear_demo_timer();
        if !self.is_demo() {
            let account = *self;
            spawn_local(async move {
                if bridge::sign_in_cancel().await.is_err() {
                    account.read_status();
                }
            });
        }
    }

    /// Cancels the attempt and starts a new one, which opens a new tab.
    pub fn reopen(&self) {
        let mut attempt = None;
        self.model.update(|m| attempt = m.restart());
        let Some(attempt) = attempt else {
            return;
        };
        if self.is_demo() {
            if self.restart_ready(attempt) {
                self.run(attempt);
            }
            return;
        }
        let account = *self;
        spawn_local(async move {
            // The old attempt must let go before the new one starts, or
            // the engine answers `busy`.
            if let Err(code) = bridge::sign_in_cancel().await {
                account.apply(Event::SignInDone {
                    attempt,
                    result: Err(code),
                });
                return;
            }
            // Cancel, a sign-in in the old tab or a sign-out may have come
            // in meanwhile; then this restart is no longer wanted.
            if !account.restart_ready(attempt) {
                return;
            }
            let result = bridge::sign_in().await;
            account.apply(Event::SignInDone { attempt, result });
        });
    }

    fn restart_ready(&self, attempt: u32) -> bool {
        let mut ready = false;
        self.model.update(|m| ready = m.restart_ready(attempt));
        ready
    }

    /// The first press arms Sign out; a second, later press signs out.
    pub fn sign_out(&self) {
        if !self.confirm_sign_out.press() {
            return;
        }
        let mut go = false;
        self.model.update(|m| go = m.sign_out());
        if !go {
            return;
        }
        if self.is_demo() {
            self.apply(Event::SignOutDone(Ok(())));
            return;
        }
        let account = *self;
        spawn_local(async move {
            let result = bridge::sign_out().await;
            account.apply(Event::SignOutDone(result));
        });
    }
}

// ---- The sign-in screen ----

/// What the window shows instead of the Library until the player signs in.
#[component]
pub fn SignInScreen(account: Account) -> impl IntoView {
    let phase = Memo::new(move |_| account.phase());
    let message = Memo::new(move |_| account.get().message);
    let waiting = move || phase.get() == Phase::SigningIn;

    // A button that vanished with the old phase hands focus to the new
    // screen's first button rather than to the page.
    Effect::new(move |previous: Option<Phase>| {
        let now = phase.get();
        if previous.is_some_and(|p| p != now) {
            request_animation_frame(move || {
                let lost = document()
                    .active_element()
                    .is_none_or(|e| e.tag_name().eq_ignore_ascii_case("body"));
                if lost {
                    focus_by_id(if now == Phase::SigningIn {
                        REOPEN_ID
                    } else {
                        SIGN_IN_ID
                    });
                }
            });
        }
        now
    });

    view! {
        <section class="gate" aria-labelledby="gate-title">
            <div class="gate__card">
                <img class="gate__logo" src="assets/logo.svg" alt="" width="40" height="40" />
                <h1 id="gate-title" class="gate__title">
                    {move || {
                        if waiting() {
                            "Finish signing in in your browser"
                        } else {
                            "Sign in to BuildMed Hub"
                        }
                    }}
                </h1>
                <p class="gate__text">
                    {move || {
                        if waiting() {
                            "BuildMed Hub opened the BuildMed sign-in page in your browser. When the page says you're signed in, come back here: the launcher opens by itself."
                        } else {
                            "The sign-in page opens in your browser. You type your password there, never in BuildMed Hub, and you stay signed in on this PC until you sign out."
                        }
                    }}
                </p>
                {move || {
                    match message.get() {
                        Some(Message::Failed(code)) => {
                            let (title, text) = failure(code);
                            view! {
                                <div class="status__error gate__message" role="alert">
                                    <p class="status__error-title">{title}</p>
                                    <p class="status__error-text">{text}</p>
                                </div>
                            }
                                .into_any()
                        }
                        Some(Message::Ended) => {
                            view! {
                                <p class="status__notice gate__message">
                                    "Your sign-in on this PC has ended. Sign in again to carry on."
                                </p>
                            }
                                .into_any()
                        }
                        Some(Message::SignedOutHere) => {
                            view! {
                                <p class="status__hint gate__message">
                                    "You've signed out of BuildMed Hub on this PC."
                                </p>
                            }
                                .into_any()
                        }
                        None => ().into_any(),
                    }
                }}
                {move || {
                    if waiting() {
                        view! {
                            <p class="gate__waiting">
                                <span class="gate__pulse" aria-hidden="true"></span>
                                "Waiting for your browser"
                            </p>
                            <div class="gate__actions">
                                <button
                                    id=REOPEN_ID
                                    class="status__button"
                                    type="button"
                                    aria-describedby="gate-reopen-hint"
                                    on:keydown=confirm::ignore_key_repeat
                                    on:click=move |_| account.reopen()
                                >
                                    "Open the page again"
                                </button>
                                <button
                                    class="status__button"
                                    type="button"
                                    on:keydown=confirm::ignore_key_repeat
                                    on:click=move |_| account.cancel()
                                >
                                    "Cancel"
                                </button>
                            </div>
                            <p id="gate-reopen-hint" class="gate__foot">
                                "Opening the page again starts a new sign-in, so close any older sign-in tab."
                            </p>
                        }
                            .into_any()
                    } else {
                        view! {
                            <div class="gate__actions">
                                <button
                                    id=SIGN_IN_ID
                                    class="action gate__primary"
                                    type="button"
                                    // Checking: a moment, before the status.
                                    disabled=move || phase.get() != Phase::SignedOut
                                    on:keydown=confirm::ignore_key_repeat
                                    on:click=move |_| account.sign_in()
                                >
                                    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
                                        <path
                                            d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"
                                            fill="none"
                                            stroke="currentColor"
                                            stroke-width="2.2"
                                            stroke-linecap="round"
                                            stroke-linejoin="round"
                                        />
                                    </svg>
                                    "Sign in with your browser"
                                </button>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </div>
        </section>
    }
}

// ---- Announcements and focus across the gate ----

/// One live region for sign-in, mounted above the gate, so what happens as
/// the sign-in screen comes and goes is still heard. It starts empty.
#[component]
pub fn SignInAnnouncer(account: Account) -> impl IntoView {
    let state = Memo::new(move |_| {
        let m = account.get();
        (m.phase, m.message)
    });
    let said = RwSignal::new("");
    Effect::new(move |before: Option<Phase>| {
        let now = state.get();
        if let Some(before) = before {
            said.set(announcement(before, now));
        }
        now.0
    });
    view! {
        <span class="visually-hidden" aria-live="polite">
            {move || said.get()}
        </span>
    }
}

// ---- The header control ----

/// The title bar's account button: it opens Settings, Account. Hidden
/// while signed out, where the whole window is the sign-in screen.
#[component]
pub fn AccountButton(account: Account, shell: Shell) -> impl IntoView {
    let phase = Memo::new(move |_| account.phase());
    move || {
        let title = match phase.get() {
            Phase::SignedIn => match shell.licences.email.get() {
                Some(email) => format!("Signed in as {email}"),
                None => "Your BuildMed account, in Settings".to_owned(),
            },
            Phase::NotConfigured => {
                "Signing in isn't set up in this build. Your tester key is in Settings, Account."
                    .to_owned()
            }
            _ => return None,
        };
        Some(view! {
            <button
                class="signin"
                type="button"
                title=title
                on:click=move |_| {
                    if !shell.dialog.get_untracked() {
                        shell.open_account();
                    }
                }
            >
                <span class="avatar" aria-hidden="true">
                    <svg viewBox="0 0 24 24" width="16" height="16">
                        <circle cx="12" cy="8.5" r="4" fill="currentColor" />
                        <path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7" fill="currentColor" />
                    </svg>
                </span>
                <span>"Account"</span>
            </button>
        })
    }
}

// ---- Settings, Account ----

/// The account part of Settings, Account: who is signed in here and Sign
/// out, or, in a build without accounts, a line saying so.
#[component]
pub fn AccountSettings(account: Account, email: RwSignal<Option<String>>) -> impl IntoView {
    let phase = Memo::new(move |_| account.phase());
    // Leaving the section (Esc closes Settings) puts an armed Sign out back.
    on_cleanup(move || account.confirm_sign_out.disarm());

    move || {
        match phase.get() {
        Phase::NotConfigured => view! {
            <div class="settings__stub">
                <span class="settings__stub-title">"BuildMed account"</span>
                <p>
                    "Signing in isn't set up in this build of BuildMed Hub. The tester key below gives you access to downloads."
                </p>
            </div>
        }
        .into_any(),
        _ => {
            let armed = move || account.confirm_sign_out.armed();
            let busy = move || account.get().signing_out;
            view! {
                <div class="settings__fact">
                    <span class="settings__fact-label">"BuildMed account"</span>
                    <div class="settings__fact-value">
                        <span>{move || email.get().unwrap_or_else(|| "Signed in on this PC".into())}</span>
                        <p class="settings__muted">
                            "This PC stays signed in until you sign out, offline too. Sign out forgets this PC's sign-in; to sign out on every PC, use Sign out everywhere on the BuildMed account site."
                        </p>
                        <div class="account__actions">
                            <button
                                id=SIGN_OUT_ID
                                type="button"
                                class="settings__button account__sign-out"
                                class:is-armed=armed
                                aria-disabled=move || busy().to_string()
                                aria-describedby=move || armed().then_some(SIGN_OUT_HINT_ID)
                                on:keydown=confirm::ignore_key_repeat
                                on:click=move |_| {
                                    if !busy() {
                                        account.sign_out();
                                    }
                                }
                            >
                                {move || if armed() { "Sign out now" } else { "Sign out" }}
                            </button>
                            <p id=SIGN_OUT_HINT_ID class="settings__note" role="status">
                                {move || {
                                    // Armed, the hint about the next press comes
                                    // first; the last failure shows otherwise.
                                    if armed() {
                                        view! {
                                            <span>
                                                "Press again to sign out. To open BuildMed Hub again you'll sign in with your browser, which needs the internet."
                                            </span>
                                        }
                                            .into_any()
                                    } else if let Some(code) = account.get().sign_out_error {
                                        view! {
                                            <span class="is-error">{sign_out_failure(code)}</span>
                                        }
                                            .into_any()
                                    } else {
                                        ().into_any()
                                    }
                                }}
                            </p>
                        </div>
                    </div>
                </div>
            }
            .into_any()
        }
    }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_out() -> Model {
        let mut m = Model::default();
        m.apply(Event::Status(Remote::SignedOut));
        m
    }

    fn signed_in() -> Model {
        let mut m = Model::default();
        m.apply(Event::Status(Remote::SignedIn));
        m
    }

    #[test]
    fn startup_shows_the_library_to_a_remembered_account_and_sign_in_otherwise() {
        let m = Model::default();
        assert_eq!(m.phase, Phase::Checking);
        assert!(!m.is_open());

        // Offline reopen: the status is read from this PC, so a remembered
        // account opens at once, and nothing else is awaited.
        let m = signed_in();
        assert!(m.is_open());
        assert_eq!(m.message, None);

        let m = signed_out();
        assert_eq!(m.phase, Phase::SignedOut);
        assert!(!m.is_open());
        assert_eq!(m.message, None);
    }

    #[test]
    fn a_build_without_accounts_keeps_the_tester_flow() {
        let mut m = Model::default();
        m.apply(Event::StatusFailed(Code::NotConfigured));
        assert_eq!(m.phase, Phase::NotConfigured);
        assert!(m.is_open());
        assert_eq!(m.start(), None, "nothing to sign in to");
    }

    #[test]
    fn a_failed_first_read_offers_sign_in_and_says_why() {
        let mut m = Model::default();
        m.apply(Event::StatusFailed(Code::Store));
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, Some(Message::Failed(Code::Store)));

        // A later failed read leaves a signed-in player where they are.
        let mut m = signed_in();
        m.apply(Event::StatusFailed(Code::Store));
        assert!(m.is_open());
    }

    #[test]
    fn one_press_makes_one_attempt_and_it_signs_in() {
        let mut m = signed_out();
        let attempt = m.start().expect("an attempt");
        assert_eq!(m.phase, Phase::SigningIn);
        assert_eq!(m.start(), None, "a second press waits");
        m.apply(Event::Status(Remote::SigningIn));
        m.apply(Event::Status(Remote::SignedIn));
        assert!(m.is_open());
        assert_eq!(
            m.apply(Event::SignInDone {
                attempt,
                result: Ok(())
            }),
            Then::Nothing
        );
        assert!(m.is_open());
    }

    #[test]
    fn cancelling_goes_back_quietly() {
        let mut m = signed_out();
        let attempt = m.start().unwrap();
        assert!(m.cancel());
        assert_eq!(m.phase, Phase::SignedOut);
        // The engine's event and the call's `cancelled` answer follow.
        m.apply(Event::Status(Remote::SignedOut));
        m.apply(Event::SignInDone {
            attempt,
            result: Err(Code::Cancelled),
        });
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, None, "no error for a cancel");
        assert!(!m.cancel(), "nothing left to cancel");
    }

    #[test]
    fn a_cancel_from_elsewhere_has_no_banner_either() {
        let mut m = signed_out();
        let attempt = m.start().unwrap();
        m.apply(Event::Status(Remote::SigningIn));
        let then = m.apply(Event::SignInDone {
            attempt,
            result: Err(Code::Cancelled),
        });
        assert_eq!(then, Then::ReadStatus);
        assert_eq!(m.message, None);
        m.apply(Event::Status(Remote::SignedOut));
        assert_eq!(m.phase, Phase::SignedOut);
    }

    #[test]
    fn a_failure_says_why_and_a_retry_clears_it() {
        let mut m = signed_out();
        let attempt = m.start().unwrap();
        m.apply(Event::Status(Remote::SigningIn));
        // The engine says "signed out" before the call answers; the
        // screen waits for the answer rather than flashing back.
        m.apply(Event::Status(Remote::SignedOut));
        assert_eq!(m.phase, Phase::SigningIn);
        let then = m.apply(Event::SignInDone {
            attempt,
            result: Err(Code::PortsBusy),
        });
        assert_eq!(then, Then::ReadStatus, "re-read after a failure");
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, Some(Message::Failed(Code::PortsBusy)));

        // Retry.
        let again = m.start().expect("Sign in works again");
        assert_ne!(again, attempt);
        assert_eq!(m.message, None);
        m.apply(Event::Status(Remote::SignedIn));
        assert!(m.is_open());
    }

    #[test]
    fn every_failure_code_has_words() {
        for code in [
            Code::PortsBusy,
            Code::Browser,
            Code::TimedOut,
            Code::Rejected,
            Code::Offline,
            Code::ClockWrong,
            Code::Unavailable,
            Code::Store,
            Code::Other,
        ] {
            let mut m = signed_out();
            let attempt = m.start().unwrap();
            m.apply(Event::SignInDone {
                attempt,
                result: Err(code),
            });
            assert_eq!(m.message, Some(Message::Failed(code)), "{code:?}");
            let (title, text) = failure(code);
            assert!(!title.is_empty() && text.ends_with('.'), "{code:?}");
        }
    }

    #[test]
    fn busy_means_another_attempt_and_the_status_decides() {
        let mut m = signed_out();
        let attempt = m.start().unwrap();
        let then = m.apply(Event::SignInDone {
            attempt,
            result: Err(Code::Busy),
        });
        assert_eq!(then, Then::ReadStatus);
        assert_eq!(m.message, None);
        m.apply(Event::Status(Remote::SigningIn));
        assert_eq!(m.phase, Phase::SigningIn);
    }

    #[test]
    fn opening_the_page_again_restarts_without_flashing_back() {
        let mut m = signed_out();
        let first = m.start().unwrap();
        m.apply(Event::Status(Remote::SigningIn));
        let second = m.restart().expect("a new attempt");
        assert_ne!(first, second);
        assert_eq!(m.phase, Phase::SigningIn);
        // The old attempt's cancellation and its answer arrive.
        m.apply(Event::Status(Remote::SignedOut));
        m.apply(Event::SignInDone {
            attempt: first,
            result: Err(Code::Cancelled),
        });
        assert_eq!(m.phase, Phase::SigningIn, "still waiting on the new tab");
        assert_eq!(m.message, None);
        m.apply(Event::Status(Remote::SigningIn));
        m.apply(Event::Status(Remote::SignedIn));
        m.apply(Event::SignInDone {
            attempt: second,
            result: Ok(()),
        });
        assert!(m.is_open());
    }

    #[test]
    fn signing_out_says_so_and_needs_sign_in_again() {
        let mut m = signed_in();
        assert!(m.sign_out());
        assert!(!m.sign_out(), "one sign-out at a time");
        m.apply(Event::Status(Remote::SignedOut));
        m.apply(Event::SignOutDone(Ok(())));
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, Some(Message::SignedOutHere));
        assert!(!m.signing_out);

        // The answer may beat the event.
        let mut m = signed_in();
        m.sign_out();
        m.apply(Event::SignOutDone(Ok(())));
        m.apply(Event::Status(Remote::SignedOut));
        assert_eq!(m.message, Some(Message::SignedOutHere));
    }

    #[test]
    fn a_failed_sign_out_stays_signed_in_and_says_why() {
        let mut m = signed_in();
        m.sign_out();
        let then = m.apply(Event::SignOutDone(Err(Code::Store)));
        assert_eq!(then, Then::ReadStatus);
        assert!(m.is_open());
        assert_eq!(m.sign_out_error, Some(Code::Store));
        assert!(m.sign_out(), "it can be tried again");
        assert_eq!(m.sign_out_error, None);
    }

    #[test]
    fn an_ended_session_returns_to_sign_in_with_a_note() {
        let mut m = signed_in();
        m.apply(Event::Status(Remote::SignedOut));
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, Some(Message::Ended));
        assert!(!m.is_open());
        // Signing in again clears it.
        m.start().unwrap();
        assert_eq!(m.message, None);
    }

    #[test]
    fn a_late_answer_to_the_attempt_never_undoes_a_sign_out() {
        // The engine reports "signed in" before `sign_in` returns: it still
        // finishes the browser tab. The player signs out in between.
        let mut m = signed_out();
        let attempt = m.start().unwrap();
        m.apply(Event::Status(Remote::SigningIn));
        m.apply(Event::Status(Remote::SignedIn));
        assert!(m.is_open());
        assert!(m.sign_out());
        m.apply(Event::Status(Remote::SignedOut));
        m.apply(Event::SignOutDone(Ok(())));
        assert_eq!(m.phase, Phase::SignedOut);
        // The original command completes last.
        let then = m.apply(Event::SignInDone {
            attempt,
            result: Ok(()),
        });
        assert_eq!(then, Then::Nothing);
        assert_eq!(m.phase, Phase::SignedOut, "the Library stays closed");
        assert_eq!(m.message, Some(Message::SignedOutHere));
    }

    #[test]
    fn a_sign_out_error_survives_the_status_read_back() {
        let mut m = signed_in();
        m.sign_out();
        assert_eq!(
            m.apply(Event::SignOutDone(Err(Code::Store))),
            Then::ReadStatus
        );
        // The read-back: still signed in, the same session.
        m.apply(Event::Status(Remote::SignedIn));
        assert_eq!(m.sign_out_error, Some(Code::Store));
        assert!(m.is_open());
        // A retry clears it.
        assert!(m.sign_out());
        assert_eq!(m.sign_out_error, None);
        // So does a real session change: ended, then a new sign-in.
        m.apply(Event::SignOutDone(Err(Code::Store)));
        m.apply(Event::Status(Remote::SignedOut));
        let attempt = m.start().unwrap();
        m.apply(Event::Status(Remote::SignedIn));
        m.apply(Event::SignInDone {
            attempt,
            result: Ok(()),
        });
        assert_eq!(m.sign_out_error, None);
    }

    #[test]
    fn cancel_during_a_restart_wins() {
        let mut m = signed_out();
        m.start().unwrap();
        let again = m.restart().unwrap();
        // Cancel is pressed while the old attempt is still being cancelled.
        assert!(m.cancel());
        assert!(!m.restart_ready(again), "no new attempt after Cancel");
        assert_eq!(m.phase, Phase::SignedOut);
        m.apply(Event::SignInDone {
            attempt: again,
            result: Err(Code::Cancelled),
        });
        assert_eq!(m.phase, Phase::SignedOut);
        assert_eq!(m.message, None);
    }

    #[test]
    fn rapid_reopens_make_one_new_attempt() {
        let mut m = signed_out();
        m.start().unwrap();
        let again = m.restart().unwrap();
        assert_eq!(m.restart(), None, "the second press waits");
        assert!(m.restart_ready(again));
        assert!(!m.restart_ready(again), "and only once");
        // Once it's under way, a later press may restart again.
        let third = m.restart().unwrap();
        assert_ne!(third, again);
        m.apply(Event::SignInDone {
            attempt: again,
            result: Err(Code::Cancelled),
        });
        assert_eq!(m.phase, Phase::SigningIn, "the old answer is ignored");
        assert!(m.restart_ready(third));
    }

    #[test]
    fn a_failed_cancel_during_a_restart_is_reported_and_re_read() {
        let mut m = signed_out();
        m.start().unwrap();
        let again = m.restart().unwrap();
        let then = m.apply(Event::SignInDone {
            attempt: again,
            result: Err(Code::Store),
        });
        assert_eq!(then, Then::ReadStatus);
        assert_eq!(m.message, Some(Message::Failed(Code::Store)));
        assert!(!m.restart_ready(again));
    }

    #[test]
    fn announcements_follow_changes_but_not_startup() {
        let signed_in = (Phase::SignedIn, None);
        assert_eq!(announcement(Phase::Checking, signed_in), "");
        assert_eq!(announcement(Phase::SigningIn, signed_in), "Signed in.");
        assert_eq!(
            announcement(Phase::SignedIn, (Phase::SignedOut, Some(Message::Ended))),
            "Your sign-in has ended."
        );
        assert_eq!(
            announcement(
                Phase::SignedIn,
                (Phase::SignedOut, Some(Message::SignedOutHere))
            ),
            "Signed out."
        );
        assert_eq!(
            announcement(Phase::SigningIn, (Phase::SignedOut, None)),
            "Sign-in cancelled."
        );
    }

    #[test]
    fn a_stale_status_read_never_undoes_a_sign_out() {
        // A fallback poll starts while signed in, and Sign out finishes
        // before its answer lands.
        let mut m = signed_in();
        let poll = m.begin_read();
        assert!(m.sign_out());
        m.apply(Event::SignOutDone(Ok(())));
        let then = m.apply(Event::StatusRead {
            generation: poll,
            result: Ok(Remote::SignedIn),
        });
        assert_eq!(then, Then::Nothing);
        assert_eq!(m.phase, Phase::SignedOut, "the Library stays closed");
        assert_eq!(m.message, Some(Message::SignedOutHere));

        // A read begun after that is current and applies.
        let poll = m.begin_read();
        m.apply(Event::StatusRead {
            generation: poll,
            result: Ok(Remote::SignedOut),
        });
        assert_eq!(m.phase, Phase::SignedOut);
    }

    #[test]
    fn newer_statuses_and_actions_supersede_a_read() {
        let mut m = signed_out();
        let poll = m.begin_read();
        m.apply(Event::Status(Remote::SigningIn));
        m.apply(Event::StatusRead {
            generation: poll,
            result: Ok(Remote::SignedOut),
        });
        assert_eq!(m.phase, Phase::SigningIn, "the event is newer");

        let mut m = signed_out();
        let poll = m.begin_read();
        m.start().unwrap();
        m.apply(Event::StatusRead {
            generation: poll,
            result: Err(Code::Store),
        });
        assert_eq!(m.phase, Phase::SigningIn);
        assert_eq!(m.message, None);

        // An unsuperseded read still settles startup.
        let mut m = Model::default();
        let first = m.begin_read();
        m.apply(Event::StatusRead {
            generation: first,
            result: Ok(Remote::SignedIn),
        });
        assert!(m.is_open());
    }

    #[test]
    fn a_new_sign_in_clears_an_old_sign_out_error_even_when_the_answer_comes_first() {
        let mut m = signed_in();
        m.sign_out();
        m.apply(Event::SignOutDone(Err(Code::Store)));
        // The session then ends, and the player signs in again; the
        // command answers before the engine's event.
        m.apply(Event::Status(Remote::SignedOut));
        let attempt = m.start().unwrap();
        m.apply(Event::SignInDone {
            attempt,
            result: Ok(()),
        });
        assert!(m.is_open());
        assert_eq!(m.sign_out_error, None);
        assert_eq!(m.message, None);
    }

    #[test]
    fn status_and_codes_parse_and_unknown_codes_are_other() {
        assert_eq!(Remote::parse("signedIn"), Some(Remote::SignedIn));
        assert_eq!(Remote::parse("signingIn"), Some(Remote::SigningIn));
        assert_eq!(Remote::parse("signedOut"), Some(Remote::SignedOut));
        assert_eq!(Remote::parse("SignedIn"), None);
        for (text, code) in [
            ("portsBusy", Code::PortsBusy),
            ("browser", Code::Browser),
            ("timedOut", Code::TimedOut),
            ("cancelled", Code::Cancelled),
            ("busy", Code::Busy),
            ("rejected", Code::Rejected),
            ("offline", Code::Offline),
            ("clockWrong", Code::ClockWrong),
            ("unavailable", Code::Unavailable),
            ("store", Code::Store),
            ("signedOut", Code::SignedOut),
            ("notConfigured", Code::NotConfigured),
            ("somethingNew", Code::Other),
        ] {
            assert_eq!(Code::parse(text), code, "{text}");
        }
    }
}
