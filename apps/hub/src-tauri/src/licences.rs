//! What the hub knows about this account's licences (#88), and its commands.
//!
//! The list is read from the portal at sign-in, then every
//! [`EVERY`], after a key is entered and when the player asks. It decides what
//! the hub offers to install. Whether a product starts is decided anew at each
//! start (`hub_engine::launch::pass`), so nothing here is kept on disk.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hub_engine::licences::{Licence, LicenceKey, LicenceSource, RedeemError};
use hub_engine::sign_in::{SignInError, Status};
use serde::Serialize;
use tauri::State;

use crate::library::unix_now;
use crate::sign_in::Login;
use crate::{config, shell};

pub const EVENT: &str = "hub://licences";
const EVERY: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LicencesView {
    pub checking: bool,
    /// Why the last check failed. What was known before still stands.
    pub error: Option<SignInError>,
    pub products: Vec<ProductLicence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductLicence {
    pub product: String,
    pub state: LicenceState,
    /// Whether it covers Development. Release always is.
    pub development: bool,
    /// Unix seconds. `None` has no end, or ended otherwise than by its date.
    pub ends_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenceState {
    /// Not read since the hub started or this account signed in.
    Unknown,
    None,
    Current,
    /// Past its last day, or taken back.
    Ended,
}

#[derive(Default)]
struct Known {
    list: Option<Vec<Licence>>,
    checked: Option<Instant>,
    checking: bool,
    error: Option<SignInError>,
}

type Applied = (Option<Vec<Licence>>, Vec<ProductLicence>);

/// Passes the list on whenever it, or what it says today, changes; `None` is
/// "not known".
pub type Apply = Box<dyn Fn(Option<Vec<Licence>>) + Send + Sync>;
pub type Emit = Box<dyn Fn(&LicencesView) + Send + Sync>;

pub struct Licences {
    /// `None` in a build without accounts.
    source: Option<Arc<dyn LicenceSource>>,
    /// The products that need one.
    products: Vec<String>,
    known: Mutex<Known>,
    /// What was passed on last. Held through each change, so that changes are
    /// passed on in the order they were made.
    applied: Mutex<Applied>,
    /// Counts sessions, so an answer for one account never shows for the next.
    session: AtomicU64,
    /// One check at a time.
    check: tokio::sync::Mutex<()>,
    apply: Apply,
    emit: Emit,
}

impl Licences {
    pub fn new(
        source: Option<Arc<dyn LicenceSource>>,
        products: Vec<String>,
        apply: Apply,
        emit: Emit,
    ) -> Self {
        let this = Self {
            source,
            products,
            known: Mutex::default(),
            applied: Mutex::default(),
            session: AtomicU64::new(0),
            check: tokio::sync::Mutex::default(),
            apply,
            emit,
        };
        *this.applied.lock().expect("just made") = (None, this.view().products);
        this
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn view(&self) -> LicencesView {
        self.view_at(unix_now() as i64)
    }

    fn view_at(&self, now: i64) -> LicencesView {
        let known = self.known();
        let products = self.products.iter().map(|product| {
            let licence = known
                .list
                .as_ref()
                .map(|list| list.iter().find(|l| l.product == *product));
            ProductLicence {
                product: product.clone(),
                state: match licence {
                    None => LicenceState::Unknown,
                    Some(None) => LicenceState::None,
                    Some(Some(l)) if l.is_current(now) => LicenceState::Current,
                    Some(Some(_)) => LicenceState::Ended,
                },
                development: licence.flatten().is_some_and(|l| l.development),
                ends_at: licence
                    .flatten()
                    .filter(|l| !l.revoked)
                    .and_then(|l| l.ends_at),
            }
        });
        LicencesView {
            checking: known.checking,
            error: known.error,
            products: products.collect(),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Known)) {
        self.update_at(unix_now() as i64, change);
    }

    fn update_at(&self, now: i64, change: impl FnOnce(&mut Known)) {
        self.pass_on(now, true, change);
    }

    /// Says so if a licence has ended since the last change.
    fn pass_time(&self, now: i64) {
        self.pass_on(now, false, |_| {});
    }

    /// Passes a change on. `said`: to the webview even if the products are
    /// what they were.
    fn pass_on(&self, now: i64, said: bool, change: impl FnOnce(&mut Known)) {
        let mut applied = self.applied.lock().unwrap_or_else(|e| e.into_inner());
        let list = {
            let mut known = self.known();
            change(&mut known);
            known.list.clone()
        };
        let view = self.view_at(now);
        // The same list says something else once a licence has ended.
        let changed = applied.0 != list || applied.1 != view.products;
        if changed {
            *applied = (list.clone(), view.products.clone());
            (self.apply)(list);
        }
        if changed || said {
            (self.emit)(&view);
        }
    }

    /// Keeps the list up to date; called every now and then while the hub is
    /// open. `session` is how asking for the account's access token went.
    pub async fn keep(&self, session: Result<(), SignInError>) {
        self.pass_time(unix_now() as i64);
        // After any other failure, the check fails too and says why.
        if session != Err(SignInError::SignedOut) && self.is_due() {
            self.refresh().await;
        }
    }

    /// Whether it's time to look again.
    fn is_due(&self) -> bool {
        let known = self.known();
        known.error.is_some() || known.checked.is_none_or(|at| at.elapsed() >= EVERY)
    }

    /// Reads the list from the portal. A failure keeps what was known.
    pub async fn refresh(&self) {
        let Some(source) = &self.source else {
            return;
        };
        let _one = self.check.lock().await;
        let session = self.session.load(Ordering::SeqCst);
        self.update(|known| known.checking = true);
        let answer = source.list().await;
        self.update(|known| {
            known.checking = false;
            if self.session.load(Ordering::SeqCst) != session {
                return;
            }
            match answer {
                Ok(list) => {
                    known.list = Some(list);
                    known.error = None;
                    known.checked = Some(Instant::now());
                }
                Err(SignInError::SignedOut) => {}
                Err(error) => known.error = Some(error),
            }
        });
    }

    /// Adds the licence of the key the player typed, and returns its product.
    pub async fn redeem(&self, key: &str) -> Result<String, RedeemError> {
        let source = self.source.as_ref().ok_or(RedeemError::Unavailable)?;
        let key = LicenceKey::parse(key).ok_or(RedeemError::NotAKey)?;
        let outcome = source.redeem(&key).await;
        // Even after a failure: the answer may be all that got lost.
        if !matches!(
            outcome,
            Err(RedeemError::Refused | RedeemError::RateLimited)
        ) {
            self.refresh().await;
        }
        outcome
    }

    /// Follows the account: a new session's licences are read at once, and
    /// an ended one's forgotten.
    pub fn follow(self: &Arc<Self>, status: Status) {
        match status {
            Status::SignedIn => {
                let this = Arc::clone(self);
                tauri::async_runtime::spawn(async move { this.refresh().await });
            }
            Status::SignedOut => {
                self.session.fetch_add(1, Ordering::SeqCst);
                self.update(|known| {
                    *known = Known {
                        checking: known.checking,
                        ..Known::default()
                    }
                });
            }
            Status::SigningIn => {}
        }
    }
}

// ---- Commands. None takes an address or returns a key or a token. ----

type Kept<'a> = State<'a, Arc<Licences>>;

#[tauri::command(async)]
pub fn licences_get(licences: Kept<'_>) -> LicencesView {
    licences.view()
}

#[tauri::command]
pub async fn licences_refresh(licences: Kept<'_>) -> Result<LicencesView, ()> {
    licences.refresh().await;
    Ok(licences.view())
}

#[tauri::command]
pub async fn licence_redeem(licences: Kept<'_>, key: String) -> Result<String, RedeemError> {
    licences.redeem(&key).await
}

/// The signed-in account's address, if this PC's session knows it (#128).
#[tauri::command(async)]
pub fn account_email(login: State<'_, Login>) -> Result<Option<String>, SignInError> {
    login.inner().as_ref().map_err(|e| *e)?.email()
}

/// Opens the account site, where access is requested and passwords are changed.
#[tauri::command(async)]
pub fn account_site_open() -> Result<(), SignInError> {
    shell::open_browser(config::ACCOUNT_SITE).map_err(|_| SignInError::Browser)
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;

    use super::*;

    const KEY: &str = "bm_lic_0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";
    const NOW: i64 = 1_800_000_000;

    type Asked<'a, T, E> = Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'a>>;

    #[derive(Default)]
    struct Fake {
        lists: Mutex<Vec<Result<Vec<Licence>, SignInError>>>,
        redeems: Mutex<Vec<Result<String, RedeemError>>>,
        gate: Option<Arc<tokio::sync::Notify>>,
    }

    impl LicenceSource for Fake {
        fn list(&self) -> Asked<'_, Vec<Licence>, SignInError> {
            Box::pin(async {
                if let Some(gate) = &self.gate {
                    gate.notified().await;
                }
                self.lists.lock().unwrap().remove(0)
            })
        }
        fn redeem<'a>(&'a self, _: &'a LicenceKey) -> Asked<'a, String, RedeemError> {
            Box::pin(async { self.redeems.lock().unwrap().remove(0) })
        }
    }

    fn licence(development: bool, ends_at: Option<i64>) -> Licence {
        Licence {
            product: "medsim".into(),
            development,
            ends_at,
            revoked: false,
        }
    }

    type Passed = Arc<Mutex<Vec<Option<Vec<Licence>>>>>;

    fn kept(fake: Fake) -> (Arc<Licences>, Passed) {
        let applied = Passed::default();
        let record = applied.clone();
        let licences = Licences::new(
            Some(Arc::new(fake)),
            vec!["medsim".into()],
            Box::new(move |list| record.lock().unwrap().push(list)),
            Box::new(|_| {}),
        );
        (Arc::new(licences), applied)
    }

    fn state(licences: &Licences) -> LicenceState {
        licences.view_at(NOW).products[0].state
    }

    #[tokio::test]
    async fn the_view_says_what_the_account_has() {
        for (list, state, development) in [
            (vec![], LicenceState::None, false),
            (vec![licence(true, None)], LicenceState::Current, true),
            (
                vec![licence(false, Some(NOW + 1))],
                LicenceState::Current,
                false,
            ),
            (vec![licence(true, Some(NOW))], LicenceState::Ended, true),
        ] {
            let (licences, _) = kept(Fake {
                lists: Mutex::new(vec![Ok(list)]),
                ..Fake::default()
            });
            assert_eq!(
                licences.view_at(NOW).products[0].state,
                LicenceState::Unknown
            );
            assert!(licences.is_due());
            licences.refresh().await;
            assert!(!licences.is_due());
            let view = licences.view_at(NOW);
            assert_eq!(
                (view.products[0].state, view.products[0].development),
                (state, development)
            );
            assert!(!view.checking);
        }
    }

    #[tokio::test]
    async fn a_failed_check_keeps_what_was_known_and_is_due_again() {
        let (licences, applied) = kept(Fake {
            lists: Mutex::new(vec![
                Ok(vec![licence(true, None)]),
                Err(SignInError::Offline),
            ]),
            ..Fake::default()
        });
        licences.refresh().await;
        licences.refresh().await;
        assert_eq!(state(&licences), LicenceState::Current);
        assert_eq!(licences.view().error, Some(SignInError::Offline));
        assert!(licences.is_due());
        assert_eq!(
            applied.lock().unwrap().len(),
            1,
            "only changes are passed on"
        );
    }

    #[tokio::test]
    async fn one_accounts_licences_never_show_for_the_next() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let (licences, applied) = kept(Fake {
            lists: Mutex::new(vec![Ok(vec![licence(true, None)])]),
            gate: Some(gate.clone()),
            ..Fake::default()
        });
        // Signed out while the answer is on its way.
        tokio::join!(licences.refresh(), async {
            licences.follow(Status::SignedOut);
            gate.notify_one();
        });
        assert_eq!(state(&licences), LicenceState::Unknown);
        assert!(applied.lock().unwrap().is_empty());
        assert!(!licences.view().checking);

        licences.update(|known| known.list = Some(vec![licence(true, None)]));
        licences.follow(Status::SignedOut);
        assert_eq!(state(&licences), LicenceState::Unknown);
        assert_eq!(applied.lock().unwrap().last(), Some(&None));
    }

    /// Started without a connection: "Checking…" alone would stay for ever.
    #[tokio::test]
    async fn a_start_without_a_connection_says_so() {
        let (licences, _) = kept(Fake {
            lists: Mutex::new(vec![Err(SignInError::Offline), Ok(vec![])]),
            ..Fake::default()
        });
        licences.keep(Err(SignInError::SignedOut)).await;
        assert_eq!(licences.view().error, None, "nobody's list was asked for");
        licences.keep(Err(SignInError::Offline)).await;
        assert_eq!(licences.view().error, Some(SignInError::Offline));
        // And it goes on by itself.
        licences.keep(Ok(())).await;
        assert_eq!(licences.view().error, None);
        assert_eq!(state(&licences), LicenceState::None);
    }

    #[test]
    fn a_licence_that_was_taken_back_has_no_last_day() {
        let (licences, _) = kept(Fake::default());
        let taken_back = Licence {
            revoked: true,
            ..licence(true, Some(NOW + 1000))
        };
        licences.update(|known| known.list = Some(vec![taken_back]));
        let product = &licences.view_at(NOW).products[0];
        assert_eq!(
            (product.state, product.ends_at),
            (LicenceState::Ended, None)
        );
    }

    /// Signed out while the list of the account is just being passed on.
    #[test]
    fn a_sign_out_is_passed_on_last() {
        let (reached, at_apply) = std::sync::mpsc::channel();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let passed = Passed::default();
        let record = passed.clone();
        let licences = Arc::new(Licences::new(
            None,
            vec!["medsim".into()],
            Box::new(move |list| {
                if list.is_some() {
                    reached.send(()).unwrap();
                    wait.lock().unwrap().recv().unwrap();
                }
                record.lock().unwrap().push(list);
            }),
            Box::new(|_| {}),
        ));
        std::thread::scope(|s| {
            s.spawn(|| licences.update(|known| known.list = Some(vec![licence(true, None)])));
            at_apply.recv().unwrap();
            let out = s.spawn(|| licences.follow(Status::SignedOut));
            // Long enough for a sign-out that doesn't wait to overtake.
            std::thread::sleep(Duration::from_millis(100));
            go.send(()).unwrap();
            out.join().unwrap();
        });
        assert_eq!(state(&licences), LicenceState::Unknown);
        assert_eq!(passed.lock().unwrap().last(), Some(&None));
    }

    #[test]
    fn a_licence_that_ends_while_the_hub_is_open_is_passed_on() {
        let (licences, passed) = kept(Fake::default());
        let said = Arc::new(AtomicU64::new(0));
        let mut licences = Arc::into_inner(licences).unwrap();
        let count = said.clone();
        licences.emit = Box::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        licences.update_at(NOW, |known| {
            known.list = Some(vec![licence(true, Some(NOW + 10))]);
        });
        said.store(0, Ordering::SeqCst);
        licences.pass_time(NOW + 9);
        assert_eq!(passed.lock().unwrap().len(), 1);
        assert_eq!(said.load(Ordering::SeqCst), 0, "nothing new to say");
        licences.pass_time(NOW + 10);
        assert_eq!(passed.lock().unwrap().len(), 2);
        assert_eq!(said.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_new_key_shows_at_once() {
        let (licences, _) = kept(Fake {
            lists: Mutex::new(vec![Ok(vec![licence(true, None)])]),
            redeems: Mutex::new(vec![Err(RedeemError::Refused), Ok("medsim".into())]),
            ..Fake::default()
        });
        assert_eq!(licences.redeem("hello").await, Err(RedeemError::NotAKey));
        assert_eq!(licences.redeem(KEY).await, Err(RedeemError::Refused));
        assert_eq!(state(&licences), LicenceState::Unknown);
        assert_eq!(licences.redeem(KEY).await.as_deref(), Ok("medsim"));
        assert_eq!(state(&licences), LicenceState::Current);
    }

    /// The portal took the key, and the answer got lost on the way.
    #[tokio::test]
    async fn a_lost_answer_still_shows_the_licence() {
        let (licences, _) = kept(Fake {
            lists: Mutex::new(vec![Ok(vec![licence(true, None)])]),
            redeems: Mutex::new(vec![Err(RedeemError::Offline)]),
            ..Fake::default()
        });
        assert_eq!(licences.redeem(KEY).await, Err(RedeemError::Offline));
        assert_eq!(state(&licences), LicenceState::Current);
    }
}
