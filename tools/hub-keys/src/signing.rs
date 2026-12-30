//! Offline root changes and authorisations (ADR 0005). Inputs are the owner's
//! latest public snapshot and private keys. Only validated public files leave
//! this module, always in a fresh directory.

use std::collections::{BTreeSet, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use hub_engine::trust::sig::{MAX_SIGNATURE_FILE_LEN, PublicKey, Purpose, verify};
use hub_engine::trust::{Embedded, LockedCheckpoint, Signed, Trust, TrustStore};
use hub_engine::trust::{EpochStatus, KeyAuthorisation, MAX_TRUST_DOC_LEN, Root};
use hub_engine::trust::{MAX_ROOTS, MAX_STATE_LEN};
use hub_publish::key::SigningKey;
use serde_json::{Value, json};

use crate::{
    EMBEDDED_JSON, Error, KEY_AUTH_JSON, KEY_AUTH_SIG, Kind, MAX_VALID_DAYS, PRIVATE_DIR,
    PUBLIC_DIR, RELEASE_PUB, ROOT_PUB, TAURI_PUB, checked_product, files, pretty, read_pub_file,
    read_tauri,
};

/// The owner names the expected next version. Epoch numbers are allocated
/// from the verified root. A replacement is a generate-key output directory.
#[derive(Debug, Default)]
pub struct RootChange {
    pub version: u64,
    pub valid_days: Option<u64>,
    pub new_root: Option<PathBuf>,
    pub new_release: Option<PathBuf>,
    pub retire: Option<u64>,
    pub revoke: Option<u64>,
}

#[derive(Debug)]
pub struct Authorisation {
    pub epoch: u64,
    pub products: Vec<String>,
    pub channels: Vec<String>,
    pub valid_days: Option<u64>,
}

// Each verification is a fresh walk from v1. Never use the signing PC's state.
struct Offline;
impl TrustStore for Offline {
    fn read_anchor(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn lock_checkpoint(&self) -> io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(Offline))
    }
}

impl LockedCheckpoint for Offline {
    fn read_checkpoint(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn replace_checkpoint(&self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

fn check(e: impl std::fmt::Display) -> Error {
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

fn stored(signed: &Signed) -> Result<Value, Error> {
    Ok(json!({
        "json": std::str::from_utf8(&signed.bytes).map_err(check)?,
        "sig": std::str::from_utf8(&signed.signature).map_err(check)?,
    }))
}

fn hash(signed: &Signed) -> String {
    blake3::hash(&signed.bytes).to_hex().to_string()
}

pub(super) struct History {
    roots: Vec<Signed>,
    pub current: Root,
    embedded: Value,
    tauri: crate::TauriPublic,
    revoked: BTreeSet<u64>,
}

impl History {
    pub fn read(public: &Path) -> Result<Self, Error> {
        let bytes = read(&public.join(EMBEDDED_JSON), MAX_STATE_LEN)?;
        let count = Embedded::parse(&bytes).map_err(check)?.root_version();
        let dir = public.join("roots");
        // Extra versions also mean the snapshot is inconsistent. Never sign
        // another version n+1 when the folder already contains one.
        let entries = std::fs::read_dir(&dir).map_err(|e| Error::Io(dir.clone(), e))?;
        if entries.count() != count as usize * 2 {
            return Err(check(
                "roots/ must contain exactly the versions in embedded.json",
            ));
        }
        let mut roots = Vec::new();
        for n in 1..=count {
            roots.push(Signed {
                bytes: read(&dir.join(format!("{n}.json")), MAX_TRUST_DOC_LEN)?,
                signature: read(&dir.join(format!("{n}.sig")), MAX_SIGNATURE_FILE_LEN)?,
            });
        }
        let (tauri, _) = read_tauri(public)?;
        let history = Self::verify(roots, serde_json::from_slice(&bytes).map_err(check)?, tauri)?;
        if history.current.key().as_str() != read_pub_file(&public.join(ROOT_PUB))? {
            return Err(check("product-root.pub doesn't match the newest root"));
        }
        Ok(history)
    }

    fn verify(
        roots: Vec<Signed>,
        embedded: Value,
        tauri: crate::TauriPublic,
    ) -> Result<Self, Error> {
        let first = &roots[0];
        let initial = Root::parse(&first.bytes).map_err(check)?;
        verify(initial.key(), Purpose::Root, &first.bytes, &first.signature)
            .map_err(|e| check(format!("roots/1.sig doesn't verify: {e}")))?;
        // Starting at the newest embedded version would check earlier roots
        // only by hash, missing damaged signatures and invalid transitions.
        let start = Embedded::parse(&pretty(&json!({
            "schema": 1, "root_history": [hash(first)], "root": stored(first)?,
            "positions": [], "revoked_epochs": [],
        })))
        .map_err(check)?;
        Trust::new(start, Offline)
            .learn_roots(&roots)
            .map_err(check)?;
        Embedded::parse(&pretty(&embedded)).map_err(check)?;
        let last = roots.last().expect("at least one root");
        if embedded["root_history"] != json!(roots.iter().map(hash).collect::<Vec<_>>())
            || embedded["root"] != stored(last)?
        {
            return Err(check("embedded.json doesn't match the signed root history"));
        }
        let current = Root::parse(&last.bytes).map_err(check)?;
        let revoked: BTreeSet<u64> =
            serde_json::from_value(embedded["revoked_epochs"].clone()).map_err(check)?;
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        let mut remember = |key: &PublicKey| {
            if !ids.insert(key.key_id()) || !keys.insert(*key.key_bytes()) {
                return Err(check(
                    "a key or its ID was reused across roles or rotations",
                ));
            }
            Ok(())
        };
        // Product history records no previous Tauri keys. Only the current
        // updater public key can be checked for reuse across roles.
        remember(&PublicKey::parse(&tauri.info.public).map_err(check)?)?;
        for epoch in current.epochs() {
            remember(&epoch.key)?;
            if epoch.status == EpochStatus::Revoked && !revoked.contains(&epoch.epoch) {
                return Err(check("embedded.json is missing a revocation"));
            }
        }
        let mut previous = None;
        for signed in &roots {
            let root = Root::parse(&signed.bytes).map_err(check)?;
            if previous.as_ref() != Some(root.key()) {
                remember(root.key())?;
                previous = Some(root.key().clone());
            }
        }
        Ok(Self {
            roots,
            current,
            embedded,
            tauri,
            revoked,
        })
    }

    fn for_signing(public: &Path, now: u64) -> Result<Self, Error> {
        let history = Self::read(public)?;
        if now < history.current.issued_at() {
            return Err(check("the current root isn't valid yet; check the clock"));
        }
        Ok(history)
    }

    fn signer(&self, private: &Path, password: &str) -> Result<SigningKey, Error> {
        let key = crate::load_product_key(&private.join(crate::ROOT_KEY), password)?;
        if self.current.key().as_str() != key.public_key() {
            return Err(check("the signing key isn't the current root"));
        }
        Ok(key)
    }

    fn live_key(&self, epoch: u64) -> Result<&PublicKey, Error> {
        self.current
            .epoch(epoch)
            .filter(|e| e.status == EpochStatus::Authorised && !self.revoked.contains(&epoch))
            .map(|e| &e.key)
            .ok_or_else(|| check(format!("epoch {epoch} isn't authorised")))
    }

    pub fn check_auth(&self, bytes: &[u8], sig: &[u8], release: &str) -> Result<(), Error> {
        let auth = KeyAuthorisation::parse(bytes).map_err(check)?;
        verify(self.current.key(), Purpose::KeyAuth, bytes, sig).map_err(check)?;
        if auth.root_version() != self.current.version()
            || auth.key() != self.live_key(auth.epoch())?
            || auth.key().as_str() != release
            || auth.expires_at() > self.current.expires_at()
        {
            return Err(check(
                "key-auth.json doesn't match the current root and release key",
            ));
        }
        Ok(())
    }

    fn write(&self, out: &Path, auth: Option<(&PublicKey, &[u8], &str)>) -> Result<(), Error> {
        files::with_output(out, || {
            let dir = out.join("roots");
            files::create_public_dir(&dir)?;
            for (n, signed) in (1..).zip(&self.roots) {
                files::write_public(&dir.join(format!("{n}.json")), &signed.bytes)?;
                files::write_public(&dir.join(format!("{n}.sig")), &signed.signature)?;
            }
            files::write_public(&out.join(EMBEDDED_JSON), &pretty(&self.embedded))?;
            files::write_public(&out.join(TAURI_PUB), self.tauri.config_line.as_bytes())?;
            write_pub(out, ROOT_PUB, self.current.key())?;
            if let Some((release, bytes, sig)) = auth {
                write_pub(out, RELEASE_PUB, release)?;
                files::write_public(&out.join(KEY_AUTH_JSON), bytes)?;
                files::write_public(&out.join(KEY_AUTH_SIG), sig.as_bytes())?;
            }
            Ok(())
        })
    }
}

fn write_pub(out: &Path, name: &str, key: &PublicKey) -> Result<(), Error> {
    let text = format!(
        "untrusted comment: minisign public key {}\n{}\n",
        key.key_id(),
        key.as_str()
    );
    files::write_public(&out.join(name), text.as_bytes())
}

fn expires(now: u64, days: u64) -> Result<u64, Error> {
    if !(1..=MAX_VALID_DAYS).contains(&days) {
        return Err(Error::Options(format!(
            "the validity must be 1 to {MAX_VALID_DAYS} days"
        )));
    }
    now.checked_add(days * 86_400)
        .ok_or_else(|| check("the validity is too long"))
}

fn replacement_public(dir: &Path, kind: Kind) -> Result<PublicKey, Error> {
    crate::check_key_file(&dir.join(PRIVATE_DIR), kind)?;
    let key = read_pub_file(&dir.join(PUBLIC_DIR).join(kind.files().1))?;
    PublicKey::parse(&key).map_err(check)
}

fn replacement(dir: &Path, kind: Kind, password: &str) -> Result<SigningKey, Error> {
    checked_product(
        &dir.join(PRIVATE_DIR),
        &dir.join(PUBLIC_DIR),
        kind,
        password,
    )
}

impl RootChange {
    /// Validate without opening a secret key. Return the previous expiry if
    /// this is recovery. Signing repeats the checks after the prompt.
    pub fn preflight(&self, public: &Path, private: &Path, now: u64) -> Result<Option<u64>, Error> {
        let (history, _, _) = self.prepare(public, private, now)?;
        let expiry = history.current.expires_at();
        Ok((now >= expiry).then_some(expiry))
    }

    fn prepare(
        &self,
        public: &Path,
        private: &Path,
        now: u64,
    ) -> Result<(History, Vec<u8>, Root), Error> {
        let mut history = History::for_signing(public, now)?;
        if history.roots.len() >= MAX_ROOTS {
            return Err(check("the root history is full"));
        }
        let current = &history.current;
        if self.version != current.version() + 1 {
            return Err(check(format!(
                "the next root must be version {}",
                current.version() + 1
            )));
        }
        let expiry = match self.valid_days {
            Some(days) => {
                let end = expires(now, days)?;
                if end <= current.expires_at() {
                    return Err(check("renewal must extend the root's expiry"));
                }
                end
            }
            None if now >= current.expires_at() => {
                return Err(check(
                    "the current root has expired; renew with --valid-days",
                ));
            }
            None => current.expires_at(),
        };
        for (number, status) in [
            (self.retire, EpochStatus::Retired),
            (self.revoke, EpochStatus::Revoked),
        ] {
            if let Some(n) = number
                && current.epoch(n).is_none_or(|e| e.status >= status)
            {
                return Err(check(format!(
                    "epoch {n} is missing or its status wouldn't advance"
                )));
            }
        }
        if self.retire.is_some() && self.retire == self.revoke {
            return Err(check("choose either retirement or revocation for an epoch"));
        }
        if self.valid_days.is_none()
            && self.new_root.is_none()
            && self.new_release.is_none()
            && self.retire.is_none()
            && self.revoke.is_none()
        {
            return Err(check("specify a change or renew with --valid-days"));
        }
        crate::check_key_file(private, Kind::Root)?;
        let mut epochs = Vec::new();
        for e in current.epochs() {
            let status = if self.revoke == Some(e.epoch) || e.status == EpochStatus::Revoked {
                history.revoked.insert(e.epoch);
                "revoked"
            } else if self.retire == Some(e.epoch) || e.status == EpochStatus::Retired {
                "retired"
            } else {
                "authorised"
            };
            epochs.push(json!({"epoch": e.epoch, "key": e.key.as_str(), "status": status}));
        }
        if let Some(dir) = &self.new_release {
            let mut epoch = current.epochs().last().map_or(0, |e| e.epoch);
            loop {
                epoch = epoch
                    .checked_add(1)
                    .ok_or_else(|| check("no higher epoch number"))?;
                if !history.revoked.contains(&epoch) {
                    break;
                }
            }
            let release = replacement_public(dir, Kind::Release)?;
            epochs.push(json!({"epoch": epoch, "key": release.as_str(), "status": "authorised"}));
        }
        let new = self
            .new_root
            .as_deref()
            .map(|dir| replacement_public(dir, Kind::Root))
            .transpose()?;
        if new.as_ref() == Some(current.key()) {
            return Err(check("rotation requires a fresh root key"));
        }
        let own = new.as_ref().unwrap_or(current.key());
        let bytes = pretty(&json!({
            "schema": 1, "version": self.version, "issued_at": now, "expires_at": expiry,
            "key": own.as_str(), "epochs": epochs,
        }));
        let parsed = Root::parse(&bytes).map_err(check)?;
        Ok((history, bytes, parsed))
    }
}

/// Append exactly one dual-signed version and rebuild the embedded values.
/// `release_password` opens the new release key when it has its own password,
/// so whoever publishes with that key never holds the root key's.
pub fn next_root(
    public: &Path,
    private: &Path,
    out: &Path,
    password: &str,
    release_password: Option<&str>,
    now: u64,
    change: &RootChange,
) -> Result<Root, Error> {
    let (mut history, bytes, parsed) = change.prepare(public, private, now)?;
    let old = history.signer(private, password)?;
    if let Some(dir) = &change.new_release {
        let release = replacement(dir, Kind::Release, release_password.unwrap_or(password))?;
        if parsed
            .epochs()
            .last()
            .is_none_or(|e| e.key.as_str() != release.public_key())
        {
            return Err(check("the replacement release key changed during signing"));
        }
    }
    let new = change
        .new_root
        .as_deref()
        .map(|dir| replacement(dir, Kind::Root, password))
        .transpose()?;
    let own = new.as_ref().unwrap_or(&old);
    if parsed.key().as_str() != own.public_key() {
        return Err(check("the replacement root key changed during signing"));
    }
    let purpose = Purpose::Root.trusted_comment();
    let signature = old.sign(&bytes, purpose) + &own.sign(&bytes, purpose);
    let signed = Signed {
        bytes,
        signature: signature.into_bytes(),
    };
    history.embedded["root_history"]
        .as_array_mut()
        .expect("parsed history")
        .push(json!(hash(&signed)));
    history.embedded["root"] = stored(&signed)?;
    history.embedded["revoked_epochs"] = json!(history.revoked);
    history.roots.push(signed);
    let next = History::verify(history.roots, history.embedded, history.tauri)?;
    next.write(out, None)?;
    Ok(next.current)
}

impl Authorisation {
    /// Parse the exact scope and dates before asking for the root password.
    pub fn preflight(&self, public: &Path, private: &Path, now: u64) -> Result<(), Error> {
        self.prepare(public, private, now).map(|_| ())
    }

    fn prepare(
        &self,
        public: &Path,
        private: &Path,
        now: u64,
    ) -> Result<(History, Vec<u8>, KeyAuthorisation), Error> {
        let history = History::for_signing(public, now)?;
        if now >= history.current.expires_at() {
            return Err(check(
                "the current root has expired; renew it with next-root --valid-days first",
            ));
        }
        let key = history.live_key(self.epoch)?;
        let root = &history.current;
        let expiry = match self.valid_days {
            Some(days) => expires(now, days)?,
            None => root.expires_at(),
        };
        if expiry > root.expires_at() {
            return Err(check("the authorisation would outlive the root"));
        }
        let scope = |ids: &[String]| ids.iter().cloned().collect::<BTreeSet<_>>();
        crate::check_channels(&scope(&self.channels).into_iter().collect::<Vec<_>>())?;
        let bytes = pretty(&json!({
            "schema": 1, "root_version": root.version(), "epoch": self.epoch,
            "key": key.as_str(), "products": scope(&self.products), "channels": scope(&self.channels),
            "issued_at": now, "expires_at": expiry,
        }));
        let auth = KeyAuthorisation::parse(&bytes).map_err(check)?;
        crate::check_key_file(private, Kind::Root)?;
        Ok((history, bytes, auth))
    }
}

/// Sign an explicit scope for one live epoch, bound to the current root.
pub fn authorise(
    public: &Path,
    private: &Path,
    out: &Path,
    password: &str,
    now: u64,
    request: &Authorisation,
) -> Result<KeyAuthorisation, Error> {
    let (history, bytes, auth) = request.prepare(public, private, now)?;
    let key = auth.key();
    let signer = history.signer(private, password)?;
    let sig = signer.sign(&bytes, Purpose::KeyAuth.trusted_comment());
    history.check_auth(&bytes, sig.as_bytes(), key.as_str())?;
    history.write(out, Some((key, &bytes, &sig)))?;
    Ok(auth)
}
