//! The public side of the keys: every signed root, each key's role, the
//! release keys' authorisations and the values the hub embeds. It is the
//! repo's `keys/` folder. Nothing private is ever in it.
//!
//! A snapshot is checked as a whole whenever it is read, and again before it
//! is written: the engine walks the roots from version 1, as a hub does.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::Path;

use ct_codecs::{Base64, Decoder, Encoder};
use hub_engine::trust::sig::{MAX_SIGNATURE_FILE_LEN, PublicKey, Purpose, verify};
use hub_engine::trust::{Embedded, EpochStatus, KeyAuthorisation, Root, Signed};
use hub_engine::trust::{MAX_ROOTS, MAX_STATE_LEN, MAX_TRUST_DOC_LEN};
use hub_publish::key::SigningKey;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{DAY, DEVELOPMENT_DAYS, Error, MAX_VALID_DAYS, Role, files, secret};

pub const EMBEDDED_JSON: &str = "embedded.json";
const ROLES: &str = "roles";
const KEY_AUTH: &str = "key-auth";
/// The role list's own purpose, which the engine never accepts for anything.
const ROLES_COMMENT: &str = "buildmed-hub/key-roles/1";

/// Which key each epoch is, and the updater key, signed by the current root
/// key. Without it, the repo's word would decide which key may publish what,
/// and which key signs the hub's own updates.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    schema: u32,
    root_version: u64,
    epochs: Vec<RoleEntry>,
    updater: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoleEntry {
    epoch: u64,
    role: String,
}

pub struct Snapshot {
    roots: Vec<Signed>,
    current: Root,
    embedded: Value,
    revoked: BTreeSet<u64>,
    roles: BTreeMap<u64, Role>,
    roles_doc: Signed,
    auths: BTreeMap<Role, Signed>,
    updater: PublicKey,
}

/// A root about to be signed: what stays, and the exact bytes.
pub(crate) struct NextRoot {
    pub bytes: Vec<u8>,
    pub roles: BTreeMap<u64, Role>,
    pub revoked: BTreeSet<u64>,
}

pub(crate) fn check(e: impl std::fmt::Display) -> Error {
    Error::Check(e.to_string())
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut data))
        .map_err(|e| Error::Io(path.to_owned(), e))?;
    if data.len() > limit {
        return Err(check(format!("{} is too large", path.display())));
    }
    Ok(data)
}

fn read_signed(dir: &Path, name: &str) -> Result<Signed, Error> {
    Ok(Signed {
        bytes: read(&dir.join(format!("{name}.json")), MAX_TRUST_DOC_LEN)?,
        signature: read(&dir.join(format!("{name}.sig")), MAX_SIGNATURE_FILE_LEN)?,
    })
}

fn write_signed(dir: &Path, name: &str, signed: &Signed) -> Result<(), Error> {
    files::write_public(&dir.join(format!("{name}.json")), &signed.bytes)?;
    files::write_public(&dir.join(format!("{name}.sig")), &signed.signature)
}

fn count(dir: &Path) -> Result<usize, Error> {
    std::fs::read_dir(dir)
        .map(Iterator::count)
        .map_err(|e| Error::Io(dir.to_owned(), e))
}

pub(crate) fn pretty(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("JSON");
    bytes.push(b'\n');
    bytes
}

fn stored(signed: &Signed) -> Result<Value, Error> {
    Ok(json!({
        "json": std::str::from_utf8(&signed.bytes).map_err(check)?,
        "sig": std::str::from_utf8(&signed.signature).map_err(check)?,
    }))
}

fn hash(signed: &Signed) -> String {
    blake3::hash(&signed.bytes).to_hex().to_string()
}

fn pub_file(key: &PublicKey) -> String {
    format!(
        "untrusted comment: minisign public key {}\n{}\n",
        key.key_id(),
        key.as_str()
    )
}

/// The one line for `tauri.conf.json`'s `plugins.updater.pubkey`: the `.pub`
/// file in base64, as `tauri signer generate` writes it.
fn updater_line(key: &PublicKey) -> String {
    Base64::encode_to_string(pub_file(key)).expect("base64")
}

fn read_pub(text: &str, name: &str) -> Result<PublicKey, Error> {
    let mut lines = text.lines();
    match (lines.next(), lines.next(), lines.next()) {
        (Some(comment), Some(key), None) if comment.starts_with("untrusted comment: ") => {
            PublicKey::parse(key).map_err(check)
        }
        _ => Err(check(format!("{name} isn't a minisign public key file"))),
    }
}

fn read_text(path: &Path) -> Result<String, Error> {
    String::from_utf8(read(path, 4096)?)
        .map_err(|_| check(format!("{} isn't text", path.display())))
}

fn sign_roles(
    root: &SigningKey,
    current: &Root,
    roles: &BTreeMap<u64, Role>,
    updater: &PublicKey,
) -> Signed {
    let epochs: Vec<Value> = roles
        .iter()
        .map(|(epoch, role)| json!({"epoch": epoch, "role": role.name()}))
        .collect();
    let bytes = pretty(&json!({
        "schema": 1, "root_version": current.version(), "epochs": epochs,
        "updater": updater.as_str(),
    }));
    let signature = root.sign(&bytes, ROLES_COMMENT).into_bytes();
    Signed { bytes, signature }
}

impl Snapshot {
    /// Signs `next` with `signers` (the previous root key, then its own) and
    /// everything that goes with it: the role list, and an authorisation for
    /// every live release key. So one signing always leaves a complete folder.
    pub(crate) fn sign(
        before: Option<Snapshot>,
        next: NextRoot,
        signers: &[&SigningKey],
        updater: PublicKey,
        products: &BTreeMap<Role, Vec<String>>,
        now: u64,
    ) -> Result<Self, Error> {
        let root = signers.last().expect("a root key signs");
        let signature: String = signers
            .iter()
            .map(|key| key.sign(&next.bytes, Purpose::Root.trusted_comment()))
            .collect();
        let signed = Signed {
            bytes: next.bytes,
            signature: signature.into_bytes(),
        };
        let current = Root::parse(&signed.bytes).map_err(check)?;
        let (mut roots, mut embedded) = match before {
            Some(before) => (before.roots, before.embedded),
            None => (
                Vec::new(),
                json!({"schema": 1, "root_history": [], "positions": []}),
            ),
        };
        embedded["root_history"]
            .as_array_mut()
            .expect("a checked history")
            .push(json!(hash(&signed)));
        embedded["root"] = stored(&signed)?;
        embedded["revoked_epochs"] = json!(next.revoked);
        roots.push(signed);

        let roles_doc = sign_roles(root, &current, &next.roles, &updater);
        let mut snapshot = Self {
            roots,
            current,
            embedded,
            revoked: next.revoked,
            roles: next.roles,
            roles_doc,
            auths: BTreeMap::new(),
            updater,
        };
        for role in Role::RELEASE {
            if snapshot.live(role).is_some() {
                let products = products
                    .get(&role)
                    .ok_or_else(|| check("no products named"))?;
                snapshot.authorise(root, role, products, None, now)?;
            }
        }
        snapshot.checked()
    }

    /// Signs a fresh authorisation for `role`'s live key. The channel comes
    /// from the role; there is no way to ask for another.
    pub(crate) fn authorise(
        &mut self,
        root: &SigningKey,
        role: Role,
        products: &[String],
        days: Option<u64>,
        now: u64,
    ) -> Result<(), Error> {
        let channel = role
            .channel()
            .ok_or_else(|| Error::Options("only a release key is authorised".into()))?;
        let limit = match role {
            Role::Development => DEVELOPMENT_DAYS,
            _ => MAX_VALID_DAYS,
        };
        if days.is_some_and(|d| !(1..=limit).contains(&d)) {
            return Err(Error::Options(format!(
                "a {channel} authorisation lasts 1 to {limit} days"
            )));
        }
        let root_expiry = self.current.expires_at();
        if now >= root_expiry {
            return Err(check("the current root has expired; renew it first"));
        }
        // Development always lapses on its own; Release lasts as long as the root.
        let expiry = match (days, role) {
            (Some(days), _) => now + days * DAY,
            (None, Role::Development) => (now + DEVELOPMENT_DAYS * DAY).min(root_expiry),
            (None, _) => root_expiry,
        };
        if expiry > root_expiry {
            return Err(check("the authorisation would outlive the root"));
        }
        let (epoch, key) = self
            .live(role)
            .ok_or_else(|| check(format!("no live {} key", role.name())))?;
        let products: BTreeSet<&String> = products.iter().collect();
        let bytes = pretty(&json!({
            "schema": 1, "root_version": self.current.version(), "epoch": epoch,
            "key": key.as_str(), "products": products, "channels": [channel],
            "issued_at": now, "expires_at": expiry,
        }));
        KeyAuthorisation::parse(&bytes).map_err(|e| Error::Options(e.to_string()))?;
        let signature = root
            .sign(&bytes, Purpose::KeyAuth.trusted_comment())
            .into_bytes();
        self.auths.insert(role, Signed { bytes, signature });
        Ok(())
    }

    /// Reads and checks a public folder.
    pub fn read(dir: &Path) -> Result<Self, Error> {
        let embedded = read(&dir.join(EMBEDDED_JSON), MAX_STATE_LEN)?;
        let versions = Embedded::parse(&embedded).map_err(check)?.root_version();
        let roots_dir = dir.join("roots");
        // An extra version means this folder is behind another one: signing
        // from it could make two different roots with one number.
        if count(&roots_dir)? != versions as usize * 2 {
            return Err(check(
                "roots/ must contain exactly the versions in embedded.json",
            ));
        }
        let roots = (1..=versions)
            .map(|n| read_signed(&roots_dir, &n.to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let embedded: Value = serde_json::from_slice(&embedded).map_err(check)?;
        let revoked = serde_json::from_value(embedded["revoked_epochs"].clone()).map_err(check)?;
        let roles_doc = read_signed(dir, ROLES)?;
        let list: Roles = serde_json::from_slice(&roles_doc.bytes).map_err(check)?;
        let mut roles = BTreeMap::new();
        for entry in &list.epochs {
            let role = Role::RELEASE
                .into_iter()
                .find(|r| r.name() == entry.role)
                .ok_or_else(|| check(format!("unknown role {:?}", entry.role)))?;
            if roles.insert(entry.epoch, role).is_some() {
                return Err(check("roles.json lists an epoch twice"));
            }
        }
        let auth_dir = dir.join(KEY_AUTH);
        let mut auths = BTreeMap::new();
        for role in Role::RELEASE {
            if auth_dir.join(format!("{}.json", role.name())).exists() {
                auths.insert(role, read_signed(&auth_dir, role.name())?);
            }
        }
        if count(&auth_dir)? != auths.len() * 2 {
            return Err(check("key-auth/ holds something it shouldn't"));
        }
        let name = Role::Updater.public_file();
        let line = read_text(&dir.join(name))?;
        let text = Base64::decode_to_vec(line.trim_end(), None)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| check(format!("{name} isn't one line of base64")))?;
        let snapshot = Self {
            current: Root::parse(&roots.last().expect("at least one").bytes).map_err(check)?,
            roots,
            embedded,
            revoked,
            roles,
            roles_doc,
            auths,
            updater: read_pub(&text, name)?,
        }
        .checked()?;
        if updater_line(&snapshot.updater) != line.trim_end() {
            return Err(check(format!("{name} isn't in Tauri's form")));
        }
        for role in [Role::Root, Role::Stable, Role::Development] {
            let name = role.public_file();
            let path = dir.join(name);
            let expected = snapshot.key(role);
            let found = match path.exists() {
                true => Some(read_pub(&read_text(&path)?, name)?),
                false => None,
            };
            if found.as_ref() != expected {
                return Err(check(format!("{name} doesn't match the signed roots")));
            }
        }
        Ok(snapshot)
    }

    fn checked(self) -> Result<Self, Error> {
        // From root 1, not the embedded one: that would check the earlier
        // roots by hash only, and miss a bad signature or transition.
        hub_publish::roots::verify(&self.roots).map_err(check)?;
        Embedded::parse(&pretty(&self.embedded)).map_err(check)?;
        let last = self.roots.last().expect("at least one root");
        if self.embedded["root_history"] != json!(self.roots.iter().map(hash).collect::<Vec<_>>())
            || self.embedded["root"] != stored(last)?
        {
            return Err(check("embedded.json doesn't match the signed root history"));
        }
        // Both only ever refuse more, so nobody would notice until hubs do.
        let revoked = self.current.epochs().iter();
        let revoked: BTreeSet<u64> = revoked
            .filter(|e| e.status == EpochStatus::Revoked)
            .map(|e| e.epoch)
            .collect();
        if self.revoked != revoked {
            return Err(check("embedded.json doesn't revoke what the root revokes"));
        }
        if self.embedded["positions"] != json!([]) {
            return Err(check(
                "embedded.json holds release positions, which nothing here writes",
            ));
        }
        self.check_reuse()?;
        self.check_roles()?;
        for role in Role::RELEASE {
            self.check_auth(role)?;
        }
        Ok(self)
    }

    /// No key, and no key ID, serves twice.
    fn check_reuse(&self) -> Result<(), Error> {
        let (mut ids, mut keys) = (HashSet::new(), HashSet::new());
        let mut remember = |key: &PublicKey| {
            if ids.insert(key.key_id()) && keys.insert(*key.key_bytes()) {
                return Ok(());
            }
            Err(check(
                "a key or its ID was reused across roles or rotations",
            ))
        };
        // Only the current updater key is on record here, not earlier ones.
        remember(&self.updater)?;
        for epoch in self.current.epochs() {
            remember(&epoch.key)?;
        }
        let mut previous = None;
        for signed in &self.roots {
            let root = Root::parse(&signed.bytes).map_err(check)?;
            if previous.as_ref() != Some(root.key()) {
                remember(root.key())?;
                previous = Some(root.key().clone());
            }
        }
        Ok(())
    }

    /// The role list is the current root key's, covers every epoch, and gives
    /// each role at most one live key.
    fn check_roles(&self) -> Result<(), Error> {
        let sig = std::str::from_utf8(&self.roles_doc.signature).map_err(check)?;
        secret::verify(
            self.current.key().as_str(),
            &self.roles_doc.bytes,
            sig,
            ROLES_COMMENT,
        )
        .map_err(|e| check(format!("roles.sig doesn't verify: {e}")))?;
        let list: Roles = serde_json::from_slice(&self.roles_doc.bytes).map_err(check)?;
        if list.schema != 1 || list.root_version != self.current.version() {
            return Err(check("roles.json isn't the current root's"));
        }
        if list.updater != self.updater.as_str() {
            return Err(check(
                "tauri-updater.pub isn't the updater key that the root key signed for",
            ));
        }
        if !self
            .current
            .epochs()
            .iter()
            .map(|e| e.epoch)
            .eq(self.roles.keys().copied())
        {
            return Err(check("roles.json doesn't cover the root's epochs"));
        }
        for role in Role::RELEASE {
            if self.live_epochs(role).count() > 1 {
                return Err(check(format!("two live {} keys", role.name())));
            }
        }
        Ok(())
    }

    /// A live release key has an authorisation from the current root, for its
    /// own channel and nothing else. Both roles always have one: a folder
    /// without would make hubs that refuse that channel.
    fn check_auth(&self, role: Role) -> Result<(), Error> {
        let name = role.name();
        let (signed, epoch, key) = match (self.auths.get(&role), self.live(role)) {
            (Some(signed), Some((epoch, key))) => (signed, epoch, key),
            _ => {
                return Err(check(format!(
                    "the {name} key or its key-auth/{name}.json is missing"
                )));
            }
        };
        let auth = KeyAuthorisation::parse(&signed.bytes).map_err(check)?;
        verify(
            self.current.key(),
            Purpose::KeyAuth,
            &signed.bytes,
            &signed.signature,
        )
        .map_err(|e| check(format!("key-auth/{name}.sig doesn't verify: {e}")))?;
        let channels: Vec<&str> = auth.channels().iter().map(|c| c.as_str()).collect();
        if Some(channels.as_slice()) != role.channel().as_ref().map(std::slice::from_ref) {
            return Err(check(format!(
                "key-auth/{name}.json covers {channels:?}, not {name} alone"
            )));
        }
        if auth.root_version() != self.current.version()
            || auth.epoch() != epoch
            || auth.key() != key
            || auth.expires_at() > self.current.expires_at()
        {
            return Err(check(format!(
                "key-auth/{name}.json doesn't match the current root and key"
            )));
        }
        Ok(())
    }

    /// Writes a new folder.
    pub fn write(&self, out: &Path) -> Result<(), Error> {
        files::with_output(out, || {
            for dir in ["roots", KEY_AUTH] {
                files::create_public_dir(&out.join(dir))?;
            }
            for (n, signed) in (1..).zip(&self.roots) {
                write_signed(&out.join("roots"), &n.to_string(), signed)?;
            }
            for (role, signed) in &self.auths {
                write_signed(&out.join(KEY_AUTH), role.name(), signed)?;
            }
            write_signed(out, ROLES, &self.roles_doc)?;
            files::write_public(&out.join(EMBEDDED_JSON), &pretty(&self.embedded))?;
            for role in Role::ALL {
                let Some(key) = self.key(role) else { continue };
                let text = match role {
                    Role::Updater => updater_line(key),
                    _ => pub_file(key),
                };
                files::write_public(&out.join(role.public_file()), text.as_bytes())?;
            }
            Ok(())
        })?;
        // What was written is what will be committed, so that is what's checked.
        Self::read(out).map(drop)
    }

    fn live_epochs(&self, role: Role) -> impl Iterator<Item = (u64, &PublicKey)> {
        self.current
            .epochs()
            .iter()
            .filter(move |e| {
                e.status == EpochStatus::Authorised
                    && !self.revoked.contains(&e.epoch)
                    && self.roles.get(&e.epoch) == Some(&role)
            })
            .map(|e| (e.epoch, &e.key))
    }

    /// Every epoch of `role` whose builds still start.
    pub(crate) fn unrevoked_epochs(&self, role: Role) -> Vec<u64> {
        let epochs = self.current.epochs().iter();
        epochs
            .filter(|e| e.status != EpochStatus::Revoked)
            .map(|e| e.epoch)
            .filter(|epoch| self.roles.get(epoch) == Some(&role))
            .collect()
    }

    /// The release key `role` signs with now, and its epoch.
    pub fn live(&self, role: Role) -> Option<(u64, &PublicKey)> {
        self.live_epochs(role).next()
    }

    /// The key in use for any role.
    pub fn key(&self, role: Role) -> Option<&PublicKey> {
        match role {
            Role::Root => Some(self.current.key()),
            Role::Updater => Some(&self.updater),
            _ => self.live(role).map(|(_, key)| key),
        }
    }

    pub fn root(&self) -> &Root {
        &self.current
    }

    pub fn updater_config(&self) -> String {
        updater_line(&self.updater)
    }

    /// `role`'s current authorisation, if it has a live key.
    pub fn authorisation(&self, role: Role) -> Option<KeyAuthorisation> {
        KeyAuthorisation::parse(&self.auths.get(&role)?.bytes).ok()
    }

    pub(crate) fn products(&self) -> BTreeMap<Role, Vec<String>> {
        Role::RELEASE
            .into_iter()
            .filter_map(|role| {
                let auth = self.authorisation(role)?;
                let ids = auth.products().iter().map(|p| p.as_str().to_owned());
                Some((role, ids.collect()))
            })
            .collect()
    }

    pub(crate) fn roles(&self) -> &BTreeMap<u64, Role> {
        &self.roles
    }

    pub(crate) fn revoked(&self) -> &BTreeSet<u64> {
        &self.revoked
    }

    pub(crate) fn rechecked(self) -> Result<Self, Error> {
        self.checked()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.roots.len() >= MAX_ROOTS
    }
}
