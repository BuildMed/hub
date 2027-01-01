//! Publishing Development by hand: one named build, each time after the
//! owner's yes to it. There is no scheduler, and nothing here starts by
//! itself (owner, 2026-12-30).
//!
//! The Development key's permission lapses after 90 days
//! (`docs/adr/0006-key-custody.md`). This warns from [`WARN_DAYS`] before, and
//! refuses once it has: hubs would refuse the build anyway.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use hub_engine::record::{Arch, Os, Position, ReleaseRecord};
use hub_engine::trust::EpochStatus;
use hub_engine::trust::sig::PublicKey;
use hub_keys::{KeyStore, Role, Snapshot, utc_date};
use hub_publish::budget::{Budget, UsageSource};
use hub_publish::output::{Published, Track, last_sequence, read_history};
use hub_publish::store::ObjectStore;
use hub_publish::upload::{self, UploadError, UploadReport, UploadRequest, track_prefix};
use hub_publish::{ContainerMode, Launch, Release, With, make_current, publish_with, republish};

use crate::package::{LaunchKeys, Package, sha256};
use crate::{Error, refuse};

const DAY: u64 = 86_400;
/// From how long before the key's permission ends each publish says so.
pub const WARN_DAYS: u64 = 21;
/// How long hubs accept a published build as the newest, unless the key's
/// permission or the root ends sooner. After that nobody can install it until
/// it is published again; installed builds keep starting.
pub const VALID_DAYS: u64 = 30;
/// The first hub with the launch check, which every packaged build needs.
pub const MIN_HUB_VERSION: &str = "0.2.0";
const PLATFORM: &str = "windows-x86_64";
/// A release record is far smaller.
const MAX_RECORD: u64 = 64 * 1024;

/// What to do.
#[derive(Debug, Clone)]
pub enum What {
    /// Publish the package in this folder.
    Package {
        folder: PathBuf,
        launch_keys: Option<LaunchKeys>,
        min_hub_version: String,
    },
    /// Publish a build that was published before again: the previous one, to
    /// pull back a bad build, or the current one, to sign it with a new key
    /// or before it expires.
    Again { product: String, build: String },
    /// Finish the upload of a build that is signed already.
    Finish { product: String },
}

#[derive(Debug, Clone)]
pub struct Request {
    pub what: What,
    /// `hub-publish`'s output folder, the same one each time.
    pub out: PathBuf,
    /// The public keys: the repo's `keys/` folder.
    pub public: PathBuf,
    /// What the owner said yes to, as [`Outcome::Checked`] gave it: the build
    /// ID and a digest of everything that was checked. Without it nothing is
    /// signed or uploaded.
    pub yes: Option<String>,
}

/// What publishing needs from outside.
pub struct Services<'a> {
    pub store: &'a dyn ObjectStore,
    pub usage: &'a dyn UsageSource,
    /// Opens 1Password. Called only once everything else has been checked.
    pub keys: &'a dyn Fn() -> Result<Box<dyn KeyStore>, hub_keys::Error>,
    /// The time in Unix seconds. Read again before signing and before
    /// uploading: what comes before each can take a while.
    pub clock: &'a dyn Fn() -> u64,
}

/// What came of it.
#[derive(Debug)]
pub enum Outcome {
    /// Nothing was signed or uploaded: `yes` wasn't given. What to give with
    /// it.
    Checked(String),
    Published(UploadReport),
}

/// An epoch's key: one that signed on any channel until now.
#[derive(Clone)]
struct Epoch {
    epoch: u64,
    key: PublicKey,
    leaked: bool,
}

/// Who may sign Development now, and until when.
#[derive(Clone)]
struct Permission {
    epoch: u64,
    key: PublicKey,
    until: u64,
    /// Every epoch so far, this one included, to verify what was published
    /// before.
    epochs: Vec<Epoch>,
}

/// Whether what ends at `until` ends too soon to upload it now. The uploader's
/// own rule: what it would refuse must not count as an upload to finish.
fn too_late(until: u64, now: u64) -> bool {
    now.saturating_add(upload::TO_SPARE) >= until
}

fn permission(keys: &Snapshot, product: &str, now: u64) -> Result<Permission, Error> {
    let renew = "The owner renews it with `hub-keys authorise --role development` (docs/keys.md)";
    let (epoch, key) = keys
        .live(Role::Development)
        .ok_or_else(|| refuse!("no Development key may sign now. {renew}"))?;
    let auth = keys
        .authorisation(Role::Development)
        .ok_or_else(|| refuse!("the Development key has no permission to sign. {renew}"))?;
    if !auth.products().iter().any(|p| p.as_str() == product) {
        return Err(refuse!("the Development key may not sign {product}"));
    }
    let root = keys.root();
    // The root first: no permission outlasts it, so renewing only the
    // permission wouldn't help then.
    for (what, from, until, renew) in [
        (
            "The root",
            root.issued_at(),
            root.expires_at(),
            "The owner renews it with `hub-keys renew` (docs/keys.md)",
        ),
        (
            "The Development key's permission",
            auth.issued_at(),
            auth.expires_at(),
            renew,
        ),
    ] {
        if now < from {
            return Err(refuse!(
                "{what} starts on {}. Check this PC's clock",
                utc_date(from)
            ));
        }
        // The uploader refuses it from then on, so nothing is asked or signed.
        if too_late(until, now) {
            let ends = if now >= until {
                format!("ended on {}", utc_date(until))
            } else {
                "ends within the hour".to_owned()
            };
            return Err(refuse!(
                "{what} {ends}, so hubs would refuse this build. Nothing was published. {renew}"
            ));
        }
    }
    Ok(Permission {
        epoch,
        key: key.clone(),
        until: auth.expires_at().min(root.expires_at()),
        epochs: root
            .epochs()
            .iter()
            .map(|e| Epoch {
                epoch: e.epoch,
                key: e.key.clone(),
                leaked: e.status == EpochStatus::Revoked,
            })
            .collect(),
    })
}

/// Checks the request, says what it will do, and does it if `req.yes` names
/// the build.
pub fn run(
    req: &Request,
    services: &Services<'_>,
    say: &mut dyn FnMut(String),
) -> Result<Outcome, Error> {
    let public = Snapshot::read(&req.public)?;
    let package = match &req.what {
        What::Package {
            folder,
            launch_keys,
            ..
        } => Some(Package::open(folder, launch_keys.as_ref())?),
        _ => None,
    };
    let product = match (&req.what, &package) {
        (What::Again { product, .. } | What::Finish { product }, _) => product.clone(),
        (_, Some(package)) => package.facts.product.clone(),
        (_, None) => unreachable!("a package was opened above"),
    };
    let track = Track {
        product,
        channel: "development".into(),
        os: Os::Windows,
        arch: Arch::X86_64,
    };
    if let Some(package) = &package {
        let ours = format!("{}/{PLATFORM}", track.channel);
        if package.facts.track != ours {
            return Err(refuse!(
                "the program is built for {}, and this publishes {ours}",
                package.facts.track
            ));
        }
    }
    let now = (services.clock)();
    let allowed = permission(&public, &track.product, now)?;
    let left = allowed.until - now;
    if left <= WARN_DAYS * DAY {
        say(format!(
            "WARNING: Development can be published until {} ({} days). Ask the owner to renew \
             the key's permission before then (docs/keys.md).",
            utc_date(allowed.until),
            left / DAY
        ));
    }

    let current = Current::read(req, services.store, &track, &allowed)?;
    if let What::Finish { .. } = &req.what {
        return finish(req, services, say, &track, &current, &allowed);
    }
    if let Some((last, state)) = current.waiting(&allowed, now) {
        let id = last.record.build_id();
        match state {
            Ok(()) => {
                return Err(refuse!(
                    "{id} is signed but not uploaded yet, so finish that first with --finish {}",
                    track.product
                ));
            }
            Err(why) => say(format!(
                "{id} was signed but never reached players, and can't any more: {why}. This \
                 takes its place."
            )),
        }
    }
    let position = current.next(allowed.epoch)?;
    let expires = |now: u64, until: u64| until.min(now + VALID_DAYS * DAY);
    let mut old = None;
    let (build, version) = match (&req.what, &package) {
        (What::Again { build, .. }, _) => {
            let found = current.to_repeat(build, services.store, &allowed)?;
            upload::check_content(&req.out, &found.record)
                .map_err(|e| refuse!("{build} isn't all in the publish folder any more: {e}"))?;
            old = Some(found);
            (build.clone(), found.record.version().to_owned())
        }
        (_, Some(package)) => {
            let id = package.id();
            // One that never wholly reached the bucket can still be published.
            let there = |p: &Published| current.in_bucket.contains(&p.record.position());
            if current.records_of(&id).any(there) {
                return Err(refuse!(
                    "{id} is published already. To publish it again, use --again {id}"
                ));
            }
            (id.clone(), id)
        }
        (_, None) => unreachable!("a package was opened above"),
    };

    say(format!(
        "{} {build} (version {version}) becomes Development, as epoch {} sequence {}.",
        track.product, position.epoch, position.sequence
    ));
    if let Some(package) = &package {
        let (files, bytes) = package.size();
        say(format!(
            "Commit {}, {files} files, {bytes} bytes, all as packaged.",
            package.facts.commit
        ));
    }
    let players_have = |p: &&Published| current.remote.as_ref() == Some(&p.json);
    match current.history.iter().find(players_have) {
        Some(now) => say(format!("It replaces {}.", now.record.build_id())),
        None => say("It is the first Development build.".into()),
    }
    say(format!(
        "It can be installed until {}, unless another is published first.",
        utc_date(expires(now, allowed.until))
    ));
    let source = match (&package, old) {
        (Some(package), _) => package.digest().to_owned(),
        (_, Some(old)) => sha256(&old.json),
        (None, None) => unreachable!("it is one or the other"),
    };
    let code = approval(
        req,
        services.store.bucket(),
        &track,
        &build,
        &source,
        &current,
    );
    if !agreed(req, &code)? {
        return Ok(Outcome::Checked(code));
    }
    // Refused here rather than after signing.
    Budget::default().check(services.usage, Default::default(), now)?;

    let id = allowed.key.key_id().to_string();
    let key = (services.keys)()?
        .load(Role::Development, &id)?
        .prove(&allowed.key)?;
    // Opening 1Password waits for a person.
    let now = (services.clock)();
    let until = permission(&public, &track.product, now)?.until;
    let expires = expires(now, until);
    let still = Current::read(req, services.store, &track, &allowed)?;
    if (&still.remote, still.next(allowed.epoch)?) != (&current.remote, position) {
        return Err(refuse!(
            "another build was published meanwhile. Nothing was signed; start again"
        ));
    }
    upload::reserve(services.store, &track, position, now)?;
    // That can take a while too, if the bucket doesn't answer at once.
    permission(&public, &track.product, (services.clock)())?;
    let earlier = &keys_of(&allowed)[..];
    match (&req.what, &package) {
        (
            What::Package {
                min_hub_version, ..
            },
            Some(package),
        ) => {
            publish_with(
                &package.folder,
                &req.out,
                &Release {
                    product: track.product.clone(),
                    channel: track.channel.clone(),
                    os: track.os,
                    arch: track.arch,
                    build_id: build.clone(),
                    version,
                    epoch: position.epoch,
                    sequence: position.sequence,
                    issued_at: now,
                    expires_at: expires,
                    min_hub_version: min_hub_version.clone(),
                },
                &Launch {
                    executable: package.facts.program.path.clone(),
                    arguments: Vec::new(),
                    working_directory: None,
                    container_mode: ContainerMode::FullHash,
                },
                &key,
                With {
                    remote: Some(services.store),
                    listed: Some(&package.files),
                    earlier,
                },
            )?;
        }
        _ => {
            let old = old.expect("`--again` found it above");
            let times = (now, expires);
            republish(&req.out, &track, &old.json, position, times, &key, earlier)?;
        }
    }
    drop(key);
    say(format!("Signed {build}. Uploading it."));
    let signed = history(&current.folder, &track, &allowed)?;
    let record = signed
        .get(&position)
        .ok_or_else(|| refuse!("the build was signed, but its record is gone"))?;
    send(req, services, &track, record)
}

/// What a yes to this very publish is given with: the build ID, which a person
/// can read, and a digest of everything it depends on. That is what to do with
/// which package or signed record (`source`), in which bucket, the oldest hub
/// that may take it, and what players have now. So a yes is used up once the build is published.
fn approval(
    req: &Request,
    bucket: &str,
    track: &Track,
    build: &str,
    source: &str,
    current: &Current,
) -> String {
    let (what, min_hub_version) = match &req.what {
        What::Package {
            min_hub_version, ..
        } => ("package", min_hub_version.as_str()),
        What::Again { .. } => ("again", ""),
        What::Finish { .. } => ("finish", ""),
    };
    let all = serde_json::json!([
        what,
        bucket,
        track_prefix(track),
        build,
        min_hub_version,
        source,
        current.remote.as_deref().map(sha256),
    ]);
    let digest = sha256(all.to_string().as_bytes());
    format!("{build}@{}", &digest[..16])
}

fn keys_of(allowed: &Permission) -> Vec<PublicKey> {
    allowed.epochs.iter().map(|e| e.key.clone()).collect()
}

/// Whether the owner's yes is for this build.
fn agreed(req: &Request, build: &str) -> Result<bool, Error> {
    match &req.yes {
        None => Ok(false),
        Some(yes) if yes == build => Ok(true),
        Some(yes) => Err(refuse!(
            "--yes names {yes}, but this is {build}. Nothing was published"
        )),
    }
}

fn finish(
    req: &Request,
    services: &Services<'_>,
    say: &mut dyn FnMut(String),
    track: &Track,
    current: &Current,
    allowed: &Permission,
) -> Result<Outcome, Error> {
    let Some((last, state)) = current.waiting(allowed, (services.clock)()) else {
        return Err(refuse!(
            "nothing signed for {} waits for its upload; there is nothing to finish.{}",
            track.product,
            match current.history.last() {
                Some(last) => format!(" {} is the current build", last.record.build_id()),
                None => String::new(),
            }
        ));
    };
    let build = last.record.build_id().as_str().to_owned();
    state.map_err(|why| {
        refuse!(
            "{build} can't be finished: {why}. Nothing was uploaded. Publish it again with \
             --package, or another build with --package or --again"
        )
    })?;
    say(format!("{build} is signed but not uploaded yet."));
    let source = sha256(&last.json);
    let code = approval(
        req,
        services.store.bucket(),
        track,
        &build,
        &source,
        current,
    );
    if !agreed(req, &code)? {
        return Ok(Outcome::Checked(code));
    }
    // It may have stopped before the publish folder named it as current.
    make_current(&req.out, track, &last.json, &keys_of(allowed))?;
    send(req, services, track, last)
}

/// Uploads `record`, and nothing if the publish folder's current one is
/// another.
fn send(
    req: &Request,
    services: &Services<'_>,
    track: &Track,
    record: &Published,
) -> Result<Outcome, Error> {
    let request = UploadRequest {
        out: req.out.clone(),
        track: track.clone(),
        evidence: Some(req.public.clone()),
        record: Some(record.json.clone()),
        now: (services.clock)(),
    };
    let budget = Budget::default();
    upload::upload_at(
        services.store,
        services.usage,
        &budget,
        &request,
        services.clock,
    )
    .map(Outcome::Published)
    .map_err(|e| match e {
        // Trying again can't help with these.
        UploadError::Expired { .. } | UploadError::OtherFolder { .. } => e.into(),
        e => refuse!(
            "{e}\nThe build is signed, but not all of it is uploaded. Finish it soon with \
                 --finish {} instead of --package or --again: if only the last file is missing, \
                 nobody can install or update until then (#103). Installed builds keep starting. \
                 If only the bucket's last answer was lost, the build is published already, and \
                 --finish says that nothing waits",
            track.product
        ),
    })
}

/// Every record in the track's `folder` here, by position.
fn history(
    folder: &Path,
    track: &Track,
    allowed: &Permission,
) -> Result<BTreeMap<Position, Published>, Error> {
    if !folder.join("history").exists() {
        return Ok(BTreeMap::new());
    }
    let history = read_history(folder, track, &keys_of(allowed))
        .map_err(|e| refuse!("{}: {e}", folder.display()))?;
    // Reading it verified every record whose key it was given.
    for (at, published) in &history {
        let known = |e: &Epoch| (e.epoch, e.key.key_id()) == (at.epoch, published.record.key_id());
        if !allowed.epochs.iter().any(known) {
            return Err(refuse!(
                "{} holds a release at epoch {} sequence {} that none of these public keys signed. \
                 Use the publish folder and the bucket that belong to these keys",
                folder.display(),
                at.epoch,
                at.sequence
            ));
        }
    }
    Ok(history)
}

/// What was published on the track before, here and in the bucket.
struct Current {
    /// By position, lowest first.
    history: Vec<Published>,
    remote: Option<Vec<u8>>,
    /// The positions the bucket has a whole release for: the record arrives
    /// after its signature.
    in_bucket: BTreeSet<Position>,
    /// The highest sequence that the bucket says is taken.
    taken: Option<u64>,
    /// The publish folder, the track's folder in it, and its prefix in the
    /// bucket.
    out: PathBuf,
    folder: PathBuf,
    prefix: String,
}

impl Current {
    fn read(
        req: &Request,
        store: &dyn ObjectStore,
        track: &Track,
        permission: &Permission,
    ) -> Result<Self, Error> {
        let prefix = track_prefix(track);
        let folder = req.out.join(Path::new(&prefix));
        let history = history(&folder, track, permission)?;
        let (mut in_bucket, mut begun) = (BTreeSet::new(), BTreeSet::new());
        for object in store.list(&format!("{prefix}/history/"))? {
            let name = object.key.rsplit('/').next().unwrap_or_default();
            let (stem, _) = name.rsplit_once('.').unwrap_or((name, ""));
            let position = stem.split_once('-').and_then(|(epoch, sequence)| {
                Some(Position {
                    epoch: epoch.parse().ok()?,
                    sequence: sequence.parse().ok()?,
                })
            });
            let position = position.ok_or_else(|| {
                refuse!("the bucket holds {:?}, which isn't a release", object.key)
            })?;
            begun.insert(position);
            if name.ends_with(".json") {
                in_bucket.insert(position);
            }
        }
        let current = Self {
            history: history.into_values().collect(),
            remote: store.get(&format!("{prefix}/release.json"), MAX_RECORD)?,
            in_bucket,
            taken: upload::last_taken(store, track, permission.epoch)?,
            out: req.out.clone(),
            folder,
            prefix,
        };
        // Positions only go up and are never used twice, so this folder has to
        // know every one the bucket has, also of an upload that stopped.
        let known: BTreeSet<Position> = current
            .history
            .iter()
            .map(|p| p.record.position())
            .collect();
        let other = |what: String| {
            refuse!(
                "the bucket holds {what}, which was not published from {}. Use the folder it was \
                 published from",
                req.out.display()
            )
        };
        if let Some(remote) = &current.remote
            && !current.history.iter().any(|p| p.json == *remote)
        {
            return Err(other(
                ReleaseRecord::parse(remote).map_or("another current build".into(), |r| {
                    format!("{} as its current build", r.build_id())
                }),
            ));
        }
        if let Some(p) = begun.difference(&known).next() {
            return Err(other(format!(
                "a release at epoch {} sequence {}",
                p.epoch, p.sequence
            )));
        }
        Ok(current)
    }

    /// The newest build here if the bucket doesn't name it as its current one
    /// yet, and why its upload can't be finished any more if so.
    fn waiting(&self, allowed: &Permission, now: u64) -> Option<(&Published, Result<(), String>)> {
        let last = self.history.last()?;
        if self.remote.as_ref() == Some(&last.json) {
            return None;
        }
        let record = &last.record;
        let state = if (record.position().epoch, record.key_id())
            != (allowed.epoch, allowed.key.key_id())
        {
            Err("the key that signed it was replaced".to_owned())
        } else if record.expires_at() <= now {
            Err(format!("it expired on {}", utc_date(record.expires_at())))
        } else if too_late(record.expires_at(), now) {
            Err("it expires within the hour".to_owned())
        } else if let Err(e) = upload::check_content(&self.out, record) {
            Err(format!("it isn't all in the publish folder any more: {e}"))
        } else {
            Ok(())
        };
        Some((last, state))
    }

    fn next(&self, epoch: u64) -> Result<Position, Error> {
        let here = last_sequence(&self.folder, epoch)
            .map_err(|e| refuse!("{}: {e}", self.folder.display()))?;
        let sequence = here
            .max(self.taken)
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| refuse!("epoch {epoch} has no position left"))?;
        Ok(Position { epoch, sequence })
    }

    /// The records of `build` here, newest first.
    fn records_of(&self, build: &str) -> impl Iterator<Item = &Published> {
        let of_build = move |p: &&Published| p.record.build_id().as_str() == build;
        self.history.iter().rev().filter(of_build)
    }

    /// The newest record of `build` that proves what was published. Its
    /// signature was verified with its own epoch's key. That says nothing once
    /// that key has leaked, so then the bucket must have the same record too.
    fn to_repeat(
        &self,
        build: &str,
        store: &dyn ObjectStore,
        allowed: &Permission,
    ) -> Result<&Published, Error> {
        let mut any = false;
        for old in self.records_of(build) {
            any = true;
            let at = old.record.position();
            if !allowed
                .epochs
                .iter()
                .any(|e| e.epoch == at.epoch && e.leaked)
            {
                return Ok(old);
            }
            let key = format!("{}/history/{}-{}.json", self.prefix, at.epoch, at.sequence);
            if store.get(&key, MAX_RECORD)?.as_ref() == Some(&old.json) {
                return Ok(old);
            }
        }
        Err(if any {
            refuse!(
                "{build} was signed only with a key that leaked, and the bucket doesn't hold the \
                 same record. If it was never uploaded, publish its package with --package"
            )
        } else {
            refuse!(
                "{build} was never published. The newest builds are:{}",
                self.newest()
            )
        })
    }

    fn newest(&self) -> String {
        let newest = self.history.iter().rev().take(5);
        newest
            .map(|p| format!("\n  {}", p.record.build_id()))
            .collect()
    }
}
