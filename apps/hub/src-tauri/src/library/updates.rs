//! Product updates (#20).
//!
//! A check fetches the installed version's release and accepts it like any
//! install would, so an older one is refused here too. A different build is an
//! update. It installs by itself if the player lets the product update
//! automatically and it isn't running, also not since before this hub
//! started, and the licence still covers it at the end; otherwise the view offers it.
//!
//! Such a run never shows an error: the installed build still plays, what was
//! downloaded stays for the next check, and Update is offered, which says what
//! is wrong if it fails too.
//!
//! A check also clears `staging\` of what nothing will use again, such as a
//! stopped download of a build that has been replaced.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hub_engine::digest::Blake3Digest;
use hub_engine::download::{DownloadError, SourceError, Track};
use hub_engine::id::ProductId;
use hub_engine::launch::{Spawn, installed_record};
use hub_engine::trust::AcceptedRelease;

use super::{
    Availability, Entry, Failure, INSTALLABLE, JobKind, Library, ProductState, Start, Stop,
    UiError, Version,
};
use crate::config::Setup;

/// How often a hub that stays open looks for updates.
const EVERY: u64 = 60 * 60;
/// How often it looks whether that is due: the PC may have slept. A check that
/// got no answer is repeated this soon.
const TICK: Duration = Duration::from_secs(5 * 60);

/// An update found for the installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Update {
    /// Its version text, such as `1.0.1`.
    pub label: String,
    descriptor: Blake3Digest,
}

/// The release of a version, or that it has none.
type Newest = Result<Option<AcceptedRelease>, Failure>;

impl Entry {
    /// The version whose build is installed, if known.
    fn on(&self) -> Option<Version> {
        self.installed_version.as_ref().map(|i| i.version)
    }

    /// Notes that the player cancelled an install of `version`: if that was an
    /// update, it doesn't start again by itself. `release` is the build it was
    /// downloading, which may not be the one that was offered.
    pub(super) fn cancelled(
        &mut self,
        kind: JobKind,
        version: Version,
        release: Option<Blake3Digest>,
    ) {
        if kind != JobKind::Install || self.on() != Some(version) {
            return;
        }
        let offered = self.update.as_ref().map(|u| u.descriptor);
        self.skipped = release.or(offered).or(self.skipped);
        // Until the next check says which of the two is the current one.
        if offered != self.skipped {
            self.update = None;
        }
    }

    /// Whether an update of `version` may start by itself now: not over a
    /// download the player stopped.
    pub(super) fn takes_update(&self, version: Option<Version>) -> bool {
        let idle = matches!(
            self.state,
            Some(
                ProductState::Installed { .. }
                    | ProductState::Paused { .. }
                    | ProductState::Failed { .. }
            )
        );
        let wanted = |u: &Update| self.skipped != Some(u.descriptor);
        idle && self.partial.is_none()
            && self.on() == version
            && self.update.as_ref().is_some_and(wanted)
    }
}

/// Whether it's time to check again, after one that got its answers at
/// `checked`. A clock set back counts as due.
pub(super) fn is_due(checked: Option<u64>, now: u64) -> bool {
    checked.is_none_or(|at| now.checked_sub(at).is_none_or(|passed| passed >= EVERY))
}

/// Whether `error` says that `track` has no release. Any other missing file,
/// such as the first root, means the service isn't as it should be.
fn has_no_release(error: &DownloadError, track: &Track) -> bool {
    let DownloadError::Source {
        key,
        error: SourceError::NotFound,
    } = error
    else {
        return false;
    };
    let name = key.as_str().strip_prefix(track.prefix().as_str());
    matches!(name, Some("/key-auth.json" | "/release.json"))
}

impl<P: Spawn + 'static> Library<P> {
    /// Looks for updates for as long as the hub runs.
    pub async fn keep_updated(self: Arc<Self>) {
        let mut checked = None;
        loop {
            let now = (self.now)();
            if is_due(checked, now) {
                checked = self.check_updates().await.then_some(now);
            }
            tokio::time::sleep(TICK).await;
        }
    }

    /// Checks every product. `false` if one got no answer.
    pub async fn check_updates(self: &Arc<Self>) -> bool {
        let mut answered = true;
        for product in INSTALLABLE {
            answered &= self.check_update(product).await;
        }
        answered
    }

    /// The product has exited: the download of theirs that Play stopped goes
    /// on, or else an update that waited goes in, if it still may.
    pub(super) fn after_play(self: &Arc<Self>, product: String) {
        let stopped = {
            let entries = self.entries();
            let partial = entries.get(&product).and_then(|e| e.partial.as_ref());
            partial.filter(|p| p.for_play).map(|p| p.version)
        };
        let resumed = stopped.is_some_and(|version| {
            let claimed = self.claim(
                &product,
                Some(version),
                None,
                JobKind::Install,
                Start::AfterPlay,
            );
            claimed.is_ok_and(|(library, run)| {
                let install = Arc::clone(self).run_install(product.clone(), library, run);
                tauri::async_runtime::spawn(install);
                true
            })
        });
        if !resumed {
            let this = Arc::clone(self);
            tauri::async_runtime::spawn(async move { this.check_update(&product).await });
        }
    }

    /// Stores whether `product` updates by itself, and starts at once if so.
    /// If not, an update that started by itself stops, unless it is already
    /// being put in place.
    pub fn set_auto_update(self: &Arc<Self>, product: &str, on: bool) -> Result<(), UiError> {
        self.product(product)?;
        self.save_settings(|s| {
            s.auto_update.insert(product.to_owned(), on);
        });
        let mut entries = self.entries();
        if let Some(entry) = entries.get_mut(product) {
            if on {
                entry.skipped = None;
            } else if let Some(job) = entry.job.as_mut().filter(|j| j.quiet) {
                let _ = job.request_stop(Stop::Yield);
            }
        }
        self.emit(product, &entries);
        drop(entries);
        if on {
            let (this, product) = (Arc::clone(self), product.to_owned());
            tauri::async_runtime::spawn(async move { this.check_update(&product).await });
        }
        Ok(())
    }

    /// Checks `product`, clears its staging and starts its update if it may.
    /// `false` if the source couldn't be asked.
    pub(super) async fn check_update(self: &Arc<Self>, product: &str) -> bool {
        let _one = self.checking.lock().await;
        let (Ok(setup), Ok(id)) = (self.setup().cloned(), self.product(product)) else {
            return true;
        };
        self.refresh(product, false);
        let (on, generation) = {
            let entries = self.entries();
            let entry = entries.get(product);
            (entry.and_then(Entry::on), entry.map_or(0, |e| e.generation))
        };
        let newest = match on {
            Some(version) if self.check_version(product, version).is_ok() => {
                Some((version, self.newest(&setup, &id, version).await))
            }
            _ => None,
        };
        let answered = !matches!(newest, Some((_, Err(Failure::Download(_)))));
        let found = newest.as_ref().and_then(|(version, newest)| {
            let release = newest.as_ref().ok()?;
            Some((*version, self.update_in(&setup, &id, release.as_ref())))
        });
        self.clear_staging(&setup, &id, newest).await;

        let mut changed = false;
        if let Some(entry) = self.entries().get_mut(product) {
            let before = entry.update.clone();
            match found {
                // Something else started meanwhile, so this answer may be
                // about another build.
                Some((version, _))
                    if entry.generation != generation || entry.on() != Some(version) => {}
                Some((_, update)) => entry.update = update,
                // Not theirs to update any more. A failed check changes nothing.
                None if answered && entry.job.is_none() => entry.update = None,
                None => {}
            }
            changed = entry.update != before;
        }
        if !self.start_update(&setup, &id).await && changed {
            self.emit(product, &self.entries());
        }
        answered
    }

    /// Starts the update found for `id`, if it may start by itself. `false` if
    /// anything else has started, or the installed build is open, which the
    /// update would have to wait for anyway.
    async fn start_update(self: &Arc<Self>, setup: &Setup, id: &ProductId) -> bool {
        let product = id.as_str();
        let (version, library) = {
            let entries = self.entries();
            let Some(entry) = entries.get(product) else {
                return false;
            };
            match (entry.on(), &entry.installed) {
                (Some(version), Some(library))
                    if entry.takes_update(Some(version)) && self.auto_update(product) =>
                {
                    (version, library.clone())
                }
                _ => return false,
            }
        };
        if self.in_use(setup, &library, id).await != Some(false) {
            return false;
        }
        let claimed = self.claim(
            product,
            Some(version),
            None,
            JobKind::Install,
            Start::Update,
        );
        let Ok((library, run)) = claimed else {
            return false;
        };
        let this = Arc::clone(self);
        tauri::async_runtime::spawn(this.run_install(product.to_owned(), library, run));
        true
    }

    /// The release of `version` now, accepted, or `None` if it has none.
    async fn newest(&self, setup: &Setup, id: &ProductId, version: Version) -> Newest {
        let track = Self::track(id, version)?;
        let source = self.source(setup, &track)?;
        match self.release(setup, &source, &track, &self.options).await {
            Ok(release) => Ok(Some(release)),
            Err(Failure::Download(e)) if has_no_release(&e, &track) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `release` as an update, if it is another build than the installed one,
    /// and a later one: this user's hub may not know of it yet that an older
    /// release was replaced.
    fn update_in(
        &self,
        setup: &Setup,
        id: &ProductId,
        release: Option<&AcceptedRelease>,
    ) -> Option<Update> {
        let library = self.entries().get(id.as_str())?.installed.clone()?;
        let installed = installed_record(&self.machine(setup), &library, id)?;
        let newest = release?.record();
        let descriptor = newest.descriptor().blake3();
        let later = installed.channel() == newest.channel()
            && installed.position() < newest.position()
            && installed.descriptor().blake3() != descriptor;
        later.then(|| Update {
            label: newest.version().to_owned(),
            descriptor,
        })
    }

    /// Removes the downloads that nothing will use again from `id`'s staging
    /// folders. What the current release of a version left stays, so it can
    /// go on after a restart. If one can't be asked for, everything stays: it
    /// may be another Windows user's, whose licence covers more.
    /// `known` is a release already fetched.
    async fn clear_staging(&self, setup: &Setup, id: &ProductId, known: Option<(Version, Newest)>) {
        let product = id.as_str();
        let machine = self.machine(setup);
        let mut libraries = self.libraries(setup);
        libraries.retain(|library| machine.has_staging(library, id));
        if libraries.is_empty() {
            return;
        }
        let mut keep = Vec::new();
        let mut known = known;
        for version in [Version::Release, Version::Development] {
            match self.versions(product).get(version) {
                Availability::Available => {}
                // Nobody can have downloaded it.
                Availability::NotYet => continue,
                Availability::NotIncluded if !self.needs_licence(product) => continue,
                Availability::NotIncluded | Availability::NoLicence | Availability::Unchecked => {
                    return;
                }
            }
            let newest = match known.take_if(|(of, _)| *of == version) {
                Some((_, newest)) => newest,
                None => self.newest(setup, id, version).await,
            };
            match newest {
                Ok(Some(release)) => keep.push(release.record().descriptor().blake3()),
                Ok(None) => {}
                Err(_) => return,
            }
        }
        {
            let mut entries = self.entries();
            let entry = entries.entry(product.to_owned()).or_default();
            if self.is_closing()
                || entry.job.is_some()
                || entry.launching
                || entry.discarding
                || entry.uninstalling
            {
                return;
            }
            entry.clearing = true;
            keep.extend(
                entry
                    .partial
                    .iter()
                    .flat_map(|p| p.places.iter().map(|(_, digest)| *digest)),
            );
        }
        let id = id.clone();
        // What can't be removed now is tried again at the next check.
        let _ = tokio::task::spawn_blocking(move || {
            let lock = machine.lock(&id)?;
            // A repair of the installed build, which may be another hub's.
            let installed = |library: &PathBuf| installed_record(&machine, library, &id);
            let records: Vec<_> = libraries.iter().filter_map(installed).collect();
            keep.extend(records.iter().map(|r| r.descriptor().blake3()));
            libraries
                .iter()
                .try_for_each(|library| machine.collect_staging(&lock, library, &keep).map(drop))
        })
        .await;
        if let Some(entry) = self.entries().get_mut(product) {
            entry.clearing = false;
        }
        self.job_finished.notify_one();
    }
}
