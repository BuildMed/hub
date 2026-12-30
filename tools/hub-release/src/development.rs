//! Publishing Development by hand: one named build, each time after the
//! owner's yes to it. There is no scheduler, and nothing here starts by
//! itself (owner, 2026-12-30).
//!
//! The Development key's permission lapses after 90 days
//! (`docs/adr/0006-key-custody.md`). This warns from [`WARN_DAYS`] before, and
//! refuses once it has: hubs would refuse the build anyway.

use std::path::{Path, PathBuf};

use hub_engine::record::{Arch, Os, Position, ReleaseRecord};
use hub_keys::{KeyStore, Role, Snapshot, utc_date};
use hub_publish::budget::{Budget, UsageSource};
use hub_publish::output::{Published, Track, read_history};
use hub_publish::store::ObjectStore;
use hub_publish::upload::{self, UploadReport, UploadRequest, track_prefix};
use hub_publish::{ContainerMode, Launch, Release, publish_with_remote, republish};

use crate::package::{LaunchKeys, Package};
use crate::{Error, refuse};

const DAY: u64 = 86_400;
/// How long before the key's permission ends each publish says so.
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
    /// The build ID the owner said yes to. Without it nothing is signed or
    /// uploaded.
    pub yes: Option<String>,
    /// Unix seconds.
    pub now: u64,
}

/// What publishing needs from outside.
pub struct Services<'a> {
    pub store: &'a dyn ObjectStore,
    pub usage: &'a dyn UsageSource,
    /// Opens 1Password. Called only once everything else has been checked.
    pub keys: &'a dyn Fn() -> Result<Box<dyn KeyStore>, hub_keys::Error>,
}

/// What came of it.
#[derive(Debug)]
pub enum Outcome {
    /// Nothing was signed or uploaded: `yes` wasn't given. The build ID to
    /// give with it.
    Checked(String),
    Published(UploadReport),
}

/// Who may sign Development now, and until when.
struct Permission {
    epoch: u64,
    key: hub_engine::trust::sig::PublicKey,
    until: u64,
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
    for (what, from, until) in [
        (
            "The Development key's permission",
            auth.issued_at(),
            auth.expires_at(),
        ),
        ("The root", root.issued_at(), root.expires_at()),
    ] {
        if now < from {
            return Err(refuse!(
                "{what} starts on {}. Check this PC's clock",
                utc_date(from)
            ));
        }
        if now >= until {
            return Err(refuse!(
                "{what} ended on {}, so hubs would refuse this build. Nothing was published. \
                 {renew}",
                utc_date(until)
            ));
        }
    }
    Ok(Permission {
        epoch,
        key: key.clone(),
        until: auth.expires_at().min(root.expires_at()),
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
    let permission = permission(&public, &track.product, req.now)?;
    let left = (permission.until - req.now) / DAY;
    if left < WARN_DAYS {
        say(format!(
            "WARNING: Development can be published until {} ({left} days). Ask the owner to renew \
             the key's permission before then (docs/keys.md).",
            utc_date(permission.until)
        ));
    }

    let current = Current::read(req, services.store, &track, &permission)?;
    if let What::Finish { .. } = &req.what {
        return finish(req, services, say, &track, &current);
    }
    current.need_uploaded()?;
    let position = current.next(permission.epoch);
    let expires = permission.until.min(req.now + VALID_DAYS * DAY);
    let (build, version) = match (&req.what, &package) {
        (What::Again { build, .. }, _) => {
            let old = current
                .history
                .iter()
                .rev()
                .find(|p| p.record.build_id().as_str() == build)
                .ok_or_else(|| {
                    refuse!(
                        "{build} was never published. The newest builds are:{}",
                        current.newest()
                    )
                })?;
            (build.clone(), old.record.version().to_owned())
        }
        (_, Some(package)) => {
            let id = package.id();
            if current.has(&id) {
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
    match current.history.last() {
        Some(last) => say(format!("It replaces {}.", last.record.build_id())),
        None => say("It is the first Development build.".into()),
    }
    say(format!(
        "It can be installed until {}, unless another is published first.",
        utc_date(expires)
    ));
    if !agreed(req, &build)? {
        return Ok(Outcome::Checked(build));
    }
    // Refused here rather than after signing.
    Budget::default().check(services.usage, Default::default(), req.now)?;

    let id = permission.key.key_id().to_string();
    let key = (services.keys)()?
        .load(Role::Development, &id)?
        .prove(&permission.key)?;
    match (&req.what, &package) {
        (
            What::Package {
                min_hub_version, ..
            },
            Some(package),
        ) => {
            publish_with_remote(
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
                    issued_at: req.now,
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
                Some(services.store),
            )?;
        }
        _ => {
            let times = (req.now, expires);
            republish(&req.out, &track, &build, position, times, &key)?;
        }
    }
    drop(key);
    say(format!("Signed {build}. Uploading it."));
    send(req, services, &track)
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
) -> Result<Outcome, Error> {
    let Some(last) = current.history.last() else {
        return Err(refuse!("nothing has been signed for {}", track.product));
    };
    if current.uploaded() {
        return Err(refuse!(
            "{} is uploaded already; there is nothing to finish",
            last.record.build_id()
        ));
    }
    let build = last.record.build_id().as_str().to_owned();
    say(format!("{build} is signed but not uploaded yet."));
    if !agreed(req, &build)? {
        return Ok(Outcome::Checked(build));
    }
    send(req, services, track)
}

fn send(req: &Request, services: &Services<'_>, track: &Track) -> Result<Outcome, Error> {
    let request = UploadRequest {
        out: req.out.clone(),
        track: track.clone(),
        evidence: Some(req.public.clone()),
        now: req.now,
    };
    upload::upload(services.store, services.usage, &Budget::default(), &request)
        .map(Outcome::Published)
        .map_err(|e| {
            refuse!(
                "{e}\nThe build is signed, but not all of it is uploaded. Finish it soon with \
                 --finish {} instead of --package or --again: if only the last file is missing, \
                 nobody can install or update until then (#103). Installed builds keep starting",
                track.product
            )
        })
}

/// What was published on the track before, here and in the bucket.
struct Current {
    /// By position, lowest first.
    history: Vec<Published>,
    remote: Option<Vec<u8>>,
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
        let history = if folder.join("history").exists() {
            read_history(&folder, track, &permission.key)
                .map_err(|e| refuse!("{}: {e}", folder.display()))?
        } else {
            Default::default()
        };
        let current = Self {
            history: history.into_values().collect(),
            remote: store.get(&format!("{prefix}/release.json"), MAX_RECORD)?,
        };
        // Positions only go up, so this folder has to know the newest one.
        if let Some(remote) = &current.remote
            && !current.history.iter().any(|p| p.json == *remote)
        {
            let theirs = ReleaseRecord::parse(remote)
                .map_or("a build".into(), |r| r.build_id().as_str().to_owned());
            return Err(refuse!(
                "the bucket's current Development build is {theirs}, which was not published from \
                 {}. Use the folder it was published from",
                req.out.display()
            ));
        }
        Ok(current)
    }

    /// Whether the bucket's current build is the newest one here.
    fn uploaded(&self) -> bool {
        self.history.last().map(|p| &p.json) == self.remote.as_ref()
    }

    fn need_uploaded(&self) -> Result<(), Error> {
        match self.history.last() {
            Some(last) if !self.uploaded() => Err(refuse!(
                "{} is signed but not uploaded yet, so finish that first with --finish {}",
                last.record.build_id(),
                last.record.product()
            )),
            _ => Ok(()),
        }
    }

    fn next(&self, epoch: u64) -> Position {
        let last = self
            .history
            .iter()
            .map(|p| p.record.position())
            .filter(|p| p.epoch == epoch)
            .map(|p| p.sequence)
            .max();
        Position {
            epoch,
            sequence: last.map_or(1, |s| s + 1),
        }
    }

    fn has(&self, build: &str) -> bool {
        self.history
            .iter()
            .any(|p| p.record.build_id().as_str() == build)
    }

    fn newest(&self) -> String {
        let newest = self.history.iter().rev().take(5);
        newest
            .map(|p| format!("\n  {}", p.record.build_id()))
            .collect()
    }
}
