//! What the tool does with the keys. Every operation that makes a key saves
//! it, reads it back and has it sign something before anything public that
//! names it is written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hub_engine::trust::sig::PublicKey;
use hub_engine::trust::{EpochStatus, Root};
use hub_publish::key::SigningKey;
use serde_json::json;
use zeroize::Zeroizing;

use crate::snapshot::{NextRoot, Snapshot, check, pretty};
use crate::store::{Extra, KeyStore};
use crate::{
    COPY_DIR, DAY, DEFAULT_VALID_DAYS, DEVELOPMENT_DAYS, Error, FIRST_EPOCH, KEYS_DIR,
    MAX_VALID_DAYS, MIN_PASSPHRASE_LEN, PRODUCTS, Role, Secret, files,
};

/// Tells the person at the keyboard what just happened.
pub type Say<'a> = &'a mut dyn FnMut(String);

/// Why a key is replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The old key stops signing; what it signed keeps starting.
    Planned,
    /// The old key may be in someone else's hands; what it signed stops starting.
    Leaked,
}

/// A change to who may sign.
#[derive(Debug)]
pub struct Change {
    pub replace: BTreeSet<Role>,
    pub why: Why,
    /// The root version this will sign, named by the person running it: a
    /// second look at whether the folder they start from is the newest one.
    /// Not needed for the updater key alone, which no root lists.
    pub version: Option<u64>,
    /// Makes the root last this long from now.
    pub valid_days: Option<u64>,
}

fn expires(now: u64, days: u64) -> Result<u64, Error> {
    if !(1..=MAX_VALID_DAYS).contains(&days) {
        return Err(Error::Options(format!(
            "the validity must be 1 to {MAX_VALID_DAYS} days"
        )));
    }
    Ok(now + days * DAY)
}

/// Makes `role`'s key, saves it, and signs with what comes back.
fn new_key(keys: &dyn KeyStore, role: Role, say: Say) -> Result<(SigningKey, PublicKey), Error> {
    let (secret, public) = Secret::make(role)?;
    keys.save(&secret, &public)?;
    drop(secret);
    let id = public.key_id().to_string();
    say(format!("Saved \"{}\"", role.title(&id)));
    let key = keys.load(role, &id)?.prove(&public)?;
    say("  read back, opened, and it signs.".into());
    Ok((key, public))
}

/// Makes the four signing keys and root version 1, and saves `extras`, the
/// keys for other services. `out` gets public files only, and only once every key has been read
/// back and tested.
pub fn ceremony(
    keys: &dyn KeyStore,
    out: &Path,
    extras: &[Box<dyn Extra>],
    now: u64,
    say: Say,
) -> Result<Snapshot, Error> {
    files::with_output(out, || {
        let (root, root_public) = new_key(keys, Role::Root, say)?;
        let mut epochs = Vec::new();
        let mut roles = BTreeMap::new();
        for (epoch, role) in (FIRST_EPOCH..).zip(Role::RELEASE) {
            let (_, public) = new_key(keys, role, say)?;
            epochs.push(json!({"epoch": epoch, "key": public.as_str(), "status": "authorised"}));
            roles.insert(epoch, role);
        }
        let (_, updater) = new_key(keys, Role::Updater, say)?;
        let next = NextRoot {
            bytes: pretty(&json!({
                "schema": 1, "version": 1, "issued_at": now,
                "expires_at": expires(now, DEFAULT_VALID_DAYS)?,
                "key": root_public.as_str(), "epochs": epochs,
            })),
            roles,
            revoked: BTreeSet::new(),
        };
        let products = Role::RELEASE
            .map(|role| (role, PRODUCTS.map(str::to_owned).to_vec()))
            .into();
        let snapshot = Snapshot::sign(None, next, &[&root], updater, &products, now)?;
        save_extras(keys, out, extras, say)?;
        snapshot.write(&out.join(KEYS_DIR))?;
        Ok(snapshot)
    })
}

fn save_extras(
    keys: &dyn KeyStore,
    out: &Path,
    extras: &[Box<dyn Extra>],
    say: Say,
) -> Result<(), Error> {
    for extra in extras {
        let stored = keys.keep(extra.as_ref())?;
        say(format!("Saved \"{}\"", extra.title()));
        extra.prove(&stored)?;
        say("  read back, and it matches its public line.".into());
        files::write_public(
            &out.join(extra.public_file()),
            extra.public_line().as_bytes(),
        )?;
    }
    Ok(())
}

/// Makes keys for other services alone, to replace one. `out` gets their
/// public lines.
pub fn service_keys(
    keys: &dyn KeyStore,
    out: &Path,
    extras: &[Box<dyn Extra>],
    say: Say,
) -> Result<(), Error> {
    files::with_output(out, || save_extras(keys, out, extras, say))
}

impl Change {
    /// Checks it against `from` and says, in words, what it will do. Every
    /// change signs a new root version, also for the updater key, which no root
    /// names: the signed role list is tied to the version, so an earlier list
    /// with a replaced key can't be put back.
    pub fn check(&self, from: &Snapshot, now: u64) -> Result<Vec<String>, Error> {
        if self.replace.is_empty() && self.valid_days.is_none() {
            return Err(Error::Options("name a key to replace, or renew".into()));
        }
        let root = from.root();
        let next = root.version() + 1;
        if self.version != Some(next) {
            return Err(Error::Options(format!(
                "this folder's newest root is version {}, so the next is --version {next}. If \
                 you expected another number, the folder is out of date: stop",
                root.version()
            )));
        }
        if from.is_full() {
            return Err(check("the root history is full"));
        }
        if now < root.issued_at() {
            return Err(check("the current root isn't valid yet; check the clock"));
        }
        let expiry = self.expiry(from, now)?;
        let mut plan = vec![
            format!(
                "Sign root version {next}, valid until {} (UTC)",
                crate::utc_date(expiry)
            ),
            format!(
                "Sign both release keys' permissions again: Development until {} (UTC), Release as \
                 long as the root",
                crate::utc_date(expiry.min(now + DEVELOPMENT_DAYS * DAY))
            ),
        ];
        for role in &self.replace {
            let name = role.name();
            plan.push(match (role, from.live(*role), self.why) {
                (Role::Root, ..) => format!("Make a new root key; the old one signs version {} and then nothing", from.root().version() + 1),
                (Role::Updater, ..) => "Make a new updater key. Hubs already installed trust it only after an update that the OLD key signs (docs/keys.md)".into(),
                (_, None, _) => return Err(check(format!("there is no live {name} key"))),
                (_, Some((epoch, _)), Why::Planned) => format!("Make a new {name} key and retire epoch {epoch}: builds it signed keep starting"),
                (_, Some(_), Why::Leaked) => {
                    let epochs = from.unrevoked_epochs(*role);
                    let these = if epochs.len() == 1 { "epoch" } else { "epochs" };
                    let list: Vec<_> = epochs.iter().map(u64::to_string).collect();
                    format!("Make a new {name} key and REVOKE {these} {}: every build signed under {} STOPS starting", list.join(" and "), if epochs.len() == 1 { "it" } else { "them" })
                }
            });
        }
        Ok(plan)
    }

    fn expiry(&self, from: &Snapshot, now: u64) -> Result<u64, Error> {
        let current = from.root().expires_at();
        match self.valid_days {
            Some(days) => {
                let end = expires(now, days)?;
                if end <= current {
                    return Err(check("a renewal must extend the root's expiry"));
                }
                Ok(end)
            }
            None if now >= current => Err(check(
                "the current root has expired; also give --valid-days",
            )),
            None => Ok(current),
        }
    }

    /// Makes the new keys, signs, and returns the complete new folder.
    pub fn apply(
        &self,
        from: Snapshot,
        keys: &dyn KeyStore,
        now: u64,
        say: Say,
    ) -> Result<Snapshot, Error> {
        self.check(&from, now)?;
        // Prove the current root key opens before making anything.
        let old_root = open(keys, &from, Role::Root)?;
        let mut made = BTreeMap::new();
        for role in &self.replace {
            made.insert(*role, new_key(keys, *role, say)?);
        }
        let updater = made.remove(&Role::Updater).map(|(_, public)| public);
        let (new_root, own) = match made.remove(&Role::Root) {
            Some((key, public)) => (Some(key), public),
            None => (None, from.root().key().clone()),
        };
        let next = self.next_root(&from, &own, &made, now)?;
        let products = from.products();
        let updater = updater
            .or_else(|| from.key(Role::Updater).cloned())
            .expect("every folder has an updater key");
        // The previous root key vouches for the next root, then the root's own.
        let signers = [&old_root, new_root.as_ref().unwrap_or(&old_root)];
        Snapshot::sign(Some(from), next, &signers, updater, &products, now)
    }

    fn next_root(
        &self,
        from: &Snapshot,
        own: &PublicKey,
        made: &BTreeMap<Role, (SigningKey, PublicKey)>,
        now: u64,
    ) -> Result<NextRoot, Error> {
        let root = from.root();
        let mut revoked = from.revoked().clone();
        let mut roles = from.roles().clone();
        let mut epochs = Vec::new();
        for e in root.epochs() {
            let replaced = roles.get(&e.epoch).is_some_and(|r| made.contains_key(r));
            let status = match (e.status, replaced, self.why) {
                (EpochStatus::Revoked, ..) => "revoked",
                // A leaked key may have been retired since; it is revoked too.
                (_, true, Why::Leaked) => "revoked",
                (EpochStatus::Retired, ..) | (_, true, Why::Planned) => "retired",
                (EpochStatus::Authorised, false, _) => "authorised",
            };
            if status == "revoked" {
                revoked.insert(e.epoch);
            }
            epochs.push(json!({"epoch": e.epoch, "key": e.key.as_str(), "status": status}));
        }
        let mut epoch = roles.keys().chain(&revoked).copied().max().unwrap_or(0);
        for (role, (_, public)) in made {
            epoch += 1;
            epochs.push(json!({"epoch": epoch, "key": public.as_str(), "status": "authorised"}));
            roles.insert(epoch, *role);
        }
        let bytes = pretty(&json!({
            "schema": 1, "version": root.version() + 1, "issued_at": now,
            "expires_at": self.expiry(from, now)?, "key": own.as_str(), "epochs": epochs,
        }));
        Root::parse(&bytes).map_err(check)?;
        Ok(NextRoot {
            bytes,
            roles,
            revoked,
        })
    }
}

fn open(keys: &dyn KeyStore, from: &Snapshot, role: Role) -> Result<SigningKey, Error> {
    let public = from
        .key(role)
        .ok_or_else(|| Error::Options(format!("there is no {} key", role.name())))?;
    keys.load(role, &public.key_id().to_string())?.prove(public)
}

/// Signs a fresh authorisation for one release key. `products` defaults to
/// what the current one covers.
pub fn authorise(
    mut from: Snapshot,
    keys: &dyn KeyStore,
    role: Role,
    products: Option<Vec<String>>,
    days: Option<u64>,
    now: u64,
) -> Result<Snapshot, Error> {
    if role.channel().is_none() || from.live(role).is_none() {
        return Err(Error::Options(
            "--role must be stable or development, with a live key".into(),
        ));
    }
    if now < from.root().issued_at() {
        return Err(check("the current root isn't valid yet; check the clock"));
    }
    let products = products
        .or_else(|| from.products().remove(&role))
        .unwrap_or_default();
    let root = open(keys, &from, Role::Root)?;
    from.authorise(&root, role, &products, days, now)?;
    from.rechecked()
}

/// The restore test: opens each stored key, checks it against the public
/// folder and has it sign.
pub fn test_keys(
    keys: &dyn KeyStore,
    from: &Snapshot,
    roles: &[Role],
    say: Say,
) -> Result<(), Error> {
    for role in roles {
        let key = open(keys, from, *role)?;
        say(format!(
            "{:<12} {}  opens and signs",
            role.name(),
            key.key_id()
        ));
    }
    Ok(())
}

/// The keys a second copy holds: those that can't be replaced without the
/// root key, and the root key. A lost Development key is replaced instead.
pub const COPIED: [Role; 3] = [Role::Root, Role::Stable, Role::Updater];

/// Refuses a passphrase short enough to guess. It protects the copy alone.
pub fn check_passphrase(passphrase: &str) -> Result<(), Error> {
    if passphrase.chars().count() < MIN_PASSPHRASE_LEN {
        return Err(Error::Options(format!(
            "use at least {MIN_PASSPHRASE_LEN} characters, such as five or more random words"
        )));
    }
    Ok(())
}

/// Makes a second copy of the keys in the new folder `out`, under `passphrase`.
pub fn second_copy(
    keys: &dyn KeyStore,
    snapshot: &Snapshot,
    out: &Path,
    passphrase: Zeroizing<String>,
    say: Say,
) -> Result<files::Lockdown, Error> {
    check_passphrase(&passphrase)?;
    files::with_output(out, || {
        let private = out.join(COPY_DIR);
        let lockdown = files::create_private(&private)?;
        let copy = crate::Copy::new(private, passphrase.clone());
        for (role, public) in copied(snapshot) {
            copy.save(&keys.load(role, &public.key_id().to_string())?, public)?;
        }
        test_keys(&copy, snapshot, &COPIED, say)?;
        snapshot.write(&out.join(KEYS_DIR))?;
        Ok(lockdown)
    })
}

/// Puts the keys of a second copy that 1Password no longer has back into it,
/// each under a new password of its own, and tests all of them there. A key
/// that is still there stays as it is: a second item with its title would
/// block both.
pub fn restore(
    copy: &dyn KeyStore,
    vault: &dyn KeyStore,
    snapshot: &Snapshot,
    say: Say,
) -> Result<(), Error> {
    // Everything is checked before anything is saved.
    let mut missing = Vec::new();
    for (role, public) in copied(snapshot) {
        let id = public.key_id().to_string();
        if !vault.has(role, &id)? {
            copy.load(role, &id)?.prove(public)?;
            missing.push((role, public));
            continue;
        }
        let title = role.title(&id);
        // It may be a good key behind a locked app: nothing to throw away.
        let secret = vault.load(role, &id).map_err(|e| {
            Error::Vault(format!(
                "1Password has \"{title}\", but it couldn't be read ({e}). Nothing was saved. \
                 Unlock 1Password and run this again. Leave the item alone; if it keeps failing, \
                 tell the captain"
            ))
        })?;
        secret.prove(public).map_err(|e| {
            Error::Vault(format!(
                "1Password has \"{title}\", but its key is damaged ({e}). Nothing was saved. \
                 Archive that item, then run this again"
            ))
        })?;
        say(format!("{:<12} {id}  is still in 1Password", role.name()));
    }
    for (role, public) in missing {
        let secret = copy.load(role, &public.key_id().to_string())?;
        vault.save(&secret.with_password(Secret::password()?)?, public)?;
        say(format!("{:<12} {}  is back", role.name(), public.key_id()));
    }
    say(String::new());
    test_keys(vault, snapshot, &COPIED, say)
}

fn copied(snapshot: &Snapshot) -> impl Iterator<Item = (Role, &PublicKey)> {
    COPIED
        .into_iter()
        .filter_map(|role| Some((role, snapshot.key(role)?)))
}
