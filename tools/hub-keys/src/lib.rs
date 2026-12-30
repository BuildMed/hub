//! `hub-keys`: the key ceremony (#17, ADR 0003 "Three key pairs").
//!
//! [`generate`] makes the three Ed25519 key pairs in one run, all protected by
//! one password, and writes two folders:
//!
//! - `private-keys/`: the encrypted secret keys, for the USB stick and the
//!   password manager. Each is encrypted in memory (minisign: scrypt and
//!   XSalsa20) before anything is written, so no plain secret key touches the
//!   disk. The folder is readable by its owner only (Unix mode `0700`, files
//!   `0600`; on Windows an ACL for the current user only).
//! - `public-keys/`: what the repo gets. The public keys, root version 1 signed
//!   by the root key (authorising the release key as epoch 1), the release
//!   key's first authorisation, and the trust values the hub embeds (ADR 0005).
//!
//! [`generate_key`] replaces one pair. [`next_root`] advances the signed history,
//! and [`authorise`] issues fresh public evidence for one live epoch.
//!
//! [`verify_restore`] is the restore test: it decrypts every key in a private
//! folder, checks each matches its public key, signs and verifies a test
//! message with each, and checks the signed root and key authorisation.
//!
//! The Tauri updater key is written exactly as `tauri signer generate` writes
//! it (tauri-cli 2.13, `helpers/updater_signature.rs`): the minisign secret key
//! box, base64-encoded as one line, and the public key box the same way. That
//! public line is `plugins.updater.pubkey` in `tauri.conf.json`.
//!
//! Nothing here prints, logs or formats a secret key or the password.

mod files;
mod signing;
mod time;

use std::fmt;
use std::path::{Path, PathBuf};

use ct_codecs::{Base64, Decoder, Encoder};
use hub_engine::trust::KeyAuthorisation;
use hub_engine::trust::sig::{PublicKey, Purpose};
use hub_publish::key::{KeyError, SigningKey, in_git_tree};
use minisign::{KeyAlgorithm, KeyPair, PublicKeyBox, SecretKeyBox};
use serde_json::json;
use zeroize::Zeroize;

pub use files::{Lockdown, check_out};
pub use signing::{Authorisation, RootChange, authorise, next_root};
pub use time::utc_date;

/// The folder for the USB stick and the password manager.
pub const PRIVATE_DIR: &str = "private-keys";
/// The folder whose contents go into the repo's `keys/` folder.
pub const PUBLIC_DIR: &str = "public-keys";

pub const TAURI_KEY: &str = "tauri-updater.key";
pub const ROOT_KEY: &str = "product-root.key";
pub const RELEASE_KEY: &str = "product-release.key";
pub const TAURI_PUB: &str = "tauri-updater.pub";
pub const ROOT_PUB: &str = "product-root.pub";
pub const RELEASE_PUB: &str = "product-release.pub";
pub const ROOT_JSON: &str = "roots/1.json";
pub const ROOT_SIG: &str = "roots/1.sig";
pub const KEY_AUTH_JSON: &str = "key-auth.json";
pub const KEY_AUTH_SIG: &str = "key-auth.sig";
pub const EMBEDDED_JSON: &str = "embedded.json";

/// The shortest password accepted. A password manager can make a longer one.
pub const MIN_PASSWORD_LEN: usize = 12;
/// How long root version 1 and the first key authorisation stay valid by
/// default: about two years. After that no new release is accepted until the
/// root key signs a new root version (launching installed builds still works).
pub const DEFAULT_VALID_DAYS: u64 = 730;
const MAX_VALID_DAYS: u64 = 3650;

/// The test message signed by the restore test. Its trusted comment is none of
/// the engine's purposes, so the signature can't stand in for a real document.
const TEST_MESSAGE: &[u8] = b"BuildMed Hub key restore test";
const TEST_COMMENT: &str = "buildmed-hub/restore-test";

/// What went wrong, in words the owner can act on.
#[derive(Debug)]
pub enum Error {
    /// The password is shorter than [`MIN_PASSWORD_LEN`].
    ShortPassword,
    /// The output folder already exists: the tool never writes over keys.
    OutExists(PathBuf),
    /// The output folder would be inside a Git working tree (a clone of the repo).
    InRepo(PathBuf),
    /// A bad option (product, channel, validity).
    Options(String),
    /// A file couldn't be read or written.
    Io(PathBuf, std::io::Error),
    /// A key file couldn't be opened: wrong password, or not the right kind of file.
    Key(PathBuf, String),
    /// A check failed: a public key doesn't match, or a signature doesn't verify.
    Check(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShortPassword => write!(
                f,
                "the password is too short: use at least {MIN_PASSWORD_LEN} characters (a password manager can make one)"
            ),
            Self::OutExists(p) => write!(
                f,
                "{} already exists. The tool never writes over keys: choose a new folder name",
                p.display()
            ),
            Self::InRepo(p) => write!(
                f,
                "{} is inside a copy of a Git repository. Keys must never go near the repo: choose a folder elsewhere, such as your USB stick",
                p.display()
            ),
            Self::Options(m) => write!(f, "{m}"),
            Self::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Self::Key(p, m) => write!(
                f,
                "couldn't open {}: {m}. Check the password, and that the file is the one the key ceremony wrote",
                p.display()
            ),
            Self::Check(m) => write!(f, "check failed: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// What [`generate`] makes.
#[derive(Debug, Clone)]
pub struct Options {
    /// Products the first release key may publish (ADR 0002 IDs).
    pub products: Vec<String>,
    /// Channels it may publish to.
    pub channels: Vec<String>,
    /// Days root version 1 and the key authorisation stay valid.
    pub valid_days: u64,
    /// The current time, Unix seconds.
    pub now: u64,
}

impl Options {
    pub fn new(now: u64) -> Self {
        Self {
            products: vec!["hub-test-app".into(), "medsim".into()],
            channels: vec!["stable".into()],
            valid_days: DEFAULT_VALID_DAYS,
            now,
        }
    }
}

/// `development` is published unattended, so its key signs nothing else (ADR
/// 0005, "One key per channel"). Refused here because a signed authorisation
/// can't be narrowed: hubs accept it until it expires.
fn check_channels(channels: &[String]) -> Result<(), Error> {
    if channels.len() > 1 && channels.iter().any(|c| c == "development") {
        return Err(Error::Options(
            "development needs a release key of its own; authorise its epoch with \
             --channel development alone (docs/keys.md)"
                .into(),
        ));
    }
    Ok(())
}

/// One key's public identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// The key ID as minisign displays it: 16 uppercase hex digits.
    pub id: String,
    /// The public key: the second line of its minisign `.pub` file.
    pub public: String,
}

/// What the ceremony made, all public.
#[derive(Debug)]
pub struct Generated {
    pub private_dir: PathBuf,
    pub public_dir: PathBuf,
    pub tauri: KeyInfo,
    /// The one line for `tauri.conf.json`'s `plugins.updater.pubkey`.
    pub tauri_pubkey_config: String,
    pub root: KeyInfo,
    pub release: KeyInfo,
    pub expires_at: u64,
    /// How the private folder was locked down.
    pub lockdown: Lockdown,
}

/// What the restore test proved.
#[derive(Debug)]
pub struct Restored {
    pub tauri: KeyInfo,
    pub root: KeyInfo,
    pub release: KeyInfo,
    /// When the current root stops accepting new releases.
    pub expires_at: u64,
}

/// Refuses a password that is too short. Its length is counted in characters.
pub fn check_password(password: &str) -> Result<(), Error> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(Error::ShortPassword);
    }
    Ok(())
}

/// Runs the key ceremony into the new folder `out`. On failure, the folder
/// is removed again, so a rerun starts clean.
pub fn generate(out: &Path, password: &str, options: &Options) -> Result<Generated, Error> {
    check_password(password)?;
    if !(1..=MAX_VALID_DAYS).contains(&options.valid_days) {
        return Err(Error::Options(format!(
            "the validity must be 1 to {MAX_VALID_DAYS} days"
        )));
    }
    files::with_output(out, || {
        generate_into(out, password, options, files::create_private(out)?)
    })
}

/// Key pairs share the ceremony's encryption, file names and restore checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Root,
    Release,
    Tauri,
}

impl Kind {
    fn files(self) -> (&'static str, &'static str) {
        match self {
            Self::Root => (ROOT_KEY, ROOT_PUB),
            Self::Release => (RELEASE_KEY, RELEASE_PUB),
            Self::Tauri => (TAURI_KEY, TAURI_PUB),
        }
    }
}

fn make_pair(password: &str) -> Result<(String, String), Error> {
    let pair =
        KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(password.to_owned()))
            .map_err(|e| Error::Check(format!("couldn't make a key pair: {e}")))?;
    if !pair.sk.is_encrypted() {
        return Err(Error::Check("the generated key isn't encrypted".into()));
    }
    PublicKey::parse(&pair.pk.to_base64()).map_err(|e| Error::Check(e.to_string()))?;
    let sk = pair
        .sk
        .to_box(None)
        .map_err(|e| Error::Check(e.to_string()))?
        .to_string();
    let pk = pair
        .pk
        .to_box()
        .map_err(|e| Error::Check(e.to_string()))?
        .to_string();
    Ok((sk, pk))
}

/// Check the key location before asking for a password, without reading it.
pub fn check_key_file(private: &Path, kind: Kind) -> Result<(), Error> {
    let file = private.join(kind.files().0);
    let full = std::fs::canonicalize(&file).map_err(|e| Error::Io(file.clone(), e))?;
    if !full.is_file() {
        return Err(Error::Check(format!("{} isn't a file", file.display())));
    }
    if in_git_tree(full.parent().unwrap_or(&full)).map_err(|e| Error::Io(file.clone(), e))? {
        return Err(Error::InRepo(file));
    }
    Ok(())
}

/// Confirm the shared password by opening the existing encrypted root key.
pub fn check_ceremony_password(private: &Path, password: &str) -> Result<(), Error> {
    load_product_key(&private.join(ROOT_KEY), password).map(drop)
}

/// Make one replacement pair and test it from disk.
pub fn generate_key(out: &Path, kind: Kind, password: &str) -> Result<(KeyInfo, Lockdown), Error> {
    check_password(password)?;
    files::with_output(out, || {
        let lockdown = files::create_private(out)?;
        let private = out.join(PRIVATE_DIR);
        let public = out.join(PUBLIC_DIR);
        files::create_public_dir(&public)?;
        let (secret_name, public_name) = kind.files();
        let (mut sk, mut pk) = make_pair(password)?;
        if kind == Kind::Tauri {
            sk = base64(sk.as_bytes());
            pk = base64(pk.as_bytes());
        }
        files::write_private(&private.join(secret_name), sk.as_bytes())?;
        files::write_public(&public.join(public_name), pk.as_bytes())?;
        Ok((verify_key(&private, &public, kind, password)?, lockdown))
    })
}

fn generate_into(
    out: &Path,
    password: &str,
    options: &Options,
    lockdown: Lockdown,
) -> Result<Generated, Error> {
    let private = out.join(PRIVATE_DIR);
    let public = out.join(PUBLIC_DIR);

    let (tauri_sk, tauri_pk) = make_pair(password)?;
    let (root_sk, _) = make_pair(password)?;
    let (release_sk, _) = make_pair(password)?;

    files::write_private(
        &private.join(TAURI_KEY),
        base64(tauri_sk.as_bytes()).as_bytes(),
    )?;
    files::write_private(&private.join(ROOT_KEY), root_sk.as_bytes())?;
    files::write_private(&private.join(RELEASE_KEY), release_sk.as_bytes())?;

    // Read the keys back from disk: the signatures below then prove the files work.
    let root = load_product_key(&private.join(ROOT_KEY), password)?;
    let release = load_product_key(&private.join(RELEASE_KEY), password)?;
    let tauri = tauri_info(&tauri_pk)?;

    let issued_at = options.now;
    let expires_at = options
        .valid_days
        .checked_mul(86_400)
        .and_then(|s| issued_at.checked_add(s))
        .ok_or_else(|| Error::Options("the validity is too long".into()))?;
    let mut products = options.products.clone();
    products.sort();
    products.dedup();
    let mut channels = options.channels.clone();
    channels.sort();
    channels.dedup();
    check_channels(&channels)?;

    let root_json = pretty(&json!({
        "schema": 1,
        "version": 1,
        "issued_at": issued_at,
        "expires_at": expires_at,
        "key": root.public_key(),
        "epochs": [{ "epoch": 1, "key": release.public_key(), "status": "authorised" }],
    }));
    let root_sig = root.sign(&root_json, Purpose::Root.trusted_comment());
    let key_auth = pretty(&json!({
        "schema": 1,
        "root_version": 1,
        "epoch": 1,
        "key": release.public_key(),
        "products": products,
        "channels": channels,
        "issued_at": issued_at,
        "expires_at": expires_at,
    }));
    KeyAuthorisation::parse(&key_auth)
        .map_err(|e| Error::Options(format!("the products or channels aren't valid IDs: {e}")))?;
    let key_auth_sig = root.sign(&key_auth, Purpose::KeyAuth.trusted_comment());
    let embedded = pretty(&json!({
        "schema": 1,
        "root_history": [blake3::hash(&root_json).to_hex().to_string()],
        "root": {
            "json": String::from_utf8(root_json.clone()).expect("JSON is UTF-8"),
            "sig": root_sig,
        },
        "revoked_epochs": [],
        "positions": [],
    }));

    files::create_public_dir(&public)?;
    files::create_public_dir(&public.join("roots"))?;
    files::write_public(&public.join(TAURI_PUB), tauri.config_line.as_bytes())?;
    files::write_public(&public.join(ROOT_PUB), pub_file(&root).as_bytes())?;
    files::write_public(&public.join(RELEASE_PUB), pub_file(&release).as_bytes())?;
    files::write_public(&public.join(ROOT_JSON), &root_json)?;
    files::write_public(&public.join(ROOT_SIG), root_sig.as_bytes())?;
    files::write_public(&public.join(KEY_AUTH_JSON), &key_auth)?;
    files::write_public(&public.join(KEY_AUTH_SIG), key_auth_sig.as_bytes())?;
    files::write_public(&public.join(EMBEDDED_JSON), &embedded)?;
    files::write_public(&public.join("READ-ME.txt"), PUBLIC_README.as_bytes())?;
    files::write_private(&private.join("READ-ME.txt"), PRIVATE_README.as_bytes())?;

    // The whole restore test, on what was just written.
    let restored = verify_restore(&private, &public, password)?;
    Ok(Generated {
        private_dir: private,
        public_dir: public,
        tauri: restored.tauri,
        tauri_pubkey_config: tauri.config_line,
        root: restored.root,
        release: restored.release,
        expires_at,
        lockdown,
    })
}

/// The restore test: decrypts every key in `private` with `password`, checks
/// each against the public keys in `public`, signs and verifies a test
/// message with each, and checks the signed root and key authorisation.
pub fn verify_restore(private: &Path, public: &Path, password: &str) -> Result<Restored, Error> {
    let root = verify_key(private, public, Kind::Root, password)?;
    let release = verify_key(private, public, Kind::Release, password)?;
    let tauri = verify_key(private, public, Kind::Tauri, password)?;
    let history = signing::History::read(public)?;
    history.check_auth(
        &read_bytes(&public.join(KEY_AUTH_JSON))?,
        &read_bytes(&public.join(KEY_AUTH_SIG))?,
        &release.public,
    )?;
    Ok(Restored {
        tauri,
        root,
        release,
        expires_at: history.current.expires_at(),
    })
}

/// Test a single backup, including a replacement before it enters the chain.
pub fn verify_key(
    private: &Path,
    public: &Path,
    kind: Kind,
    password: &str,
) -> Result<KeyInfo, Error> {
    if kind != Kind::Tauri {
        let key = checked_product(private, public, kind, password)?;
        return Ok(KeyInfo {
            id: key.key_id(),
            public: key.public_key(),
        });
    }
    let tauri_path = private.join(TAURI_KEY);
    let (tauri, tauri_pk) = read_tauri(public)?;
    let tauri_sk = load_tauri_key(&tauri_path, password)?;
    let sig = minisign::sign(
        Some(&tauri_pk),
        &tauri_sk,
        std::io::Cursor::new(TEST_MESSAGE),
        Some(TEST_COMMENT),
        Some("signature from tauri secret key"),
    )
    .map_err(|_| {
        Error::Check(format!(
            "{TAURI_KEY} doesn't belong to {TAURI_PUB} (key {})",
            tauri.info.id
        ))
    })?;
    drop(tauri_sk);
    minisign::verify(
        &tauri_pk,
        &sig,
        std::io::Cursor::new(TEST_MESSAGE),
        true,
        false,
        false,
    )
    .map_err(|e| Error::Check(format!("{TAURI_KEY}'s test signature: {e}")))?;

    Ok(tauri.info)
}

fn checked_product(
    private: &Path,
    public: &Path,
    kind: Kind,
    password: &str,
) -> Result<SigningKey, Error> {
    let (secret, name) = kind.files();
    let key = load_product_key(&private.join(secret), password)?;
    let expected = read_pub_file(&public.join(name))?;
    if key.public_key() != expected {
        return Err(Error::Check(format!(
            "{secret} doesn't belong to {name} (key {} against {})",
            key.key_id(),
            key_id_of(&expected)
        )));
    }
    check_minisign(secret, &expected, &key.sign(TEST_MESSAGE, TEST_COMMENT))?;
    Ok(key)
}

fn pretty(value: &serde_json::Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).expect("JSON");
    bytes.push(b'\n');
    bytes
}

fn base64(bytes: &[u8]) -> String {
    Base64::encode_to_string(bytes).expect("base64")
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    Base64::decode_to_vec(text, None).ok()
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path).map_err(|e| Error::Io(path.to_owned(), e))
}

fn read_text(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|e| Error::Io(path.to_owned(), e))
}

fn load_product_key(path: &Path, password: &str) -> Result<SigningKey, Error> {
    SigningKey::from_file(path, password).map_err(|e| match e {
        KeyError::Io(io) => Error::Io(path.to_owned(), io),
        KeyError::InRepo => Error::InRepo(path.to_owned()),
        other => Error::Key(path.to_owned(), other.to_string()),
    })
}

/// Reads and decrypts the Tauri updater key the way `tauri signer sign` does.
fn load_tauri_key(path: &Path, password: &str) -> Result<minisign::SecretKey, Error> {
    let full = std::fs::canonicalize(path).map_err(|e| Error::Io(path.to_owned(), e))?;
    if in_git_tree(full.parent().unwrap_or(&full)).map_err(|e| Error::Io(path.to_owned(), e))? {
        return Err(Error::InRepo(path.to_owned()));
    }
    let mut text = read_bytes(&full)?;
    let decoded = std::str::from_utf8(&text)
        .ok()
        .and_then(|t| unbase64(t.trim()));
    text.zeroize();
    let mut decoded =
        decoded.ok_or_else(|| Error::Key(path.to_owned(), "not one line of base64".into()))?;
    let parsed = std::str::from_utf8(&decoded)
        .map_err(|_| "not a minisign secret key".to_owned())
        .and_then(|s| SecretKeyBox::from_string(s).map_err(|e| e.to_string()));
    decoded.zeroize();
    let key = parsed
        .and_then(|b| {
            b.into_secret_key(Some(password.to_owned()))
                .map_err(|e| e.to_string())
        })
        .map_err(|m| Error::Key(path.to_owned(), m))?;
    if key.algorithm() != KeyAlgorithm::Ed25519 {
        return Err(Error::Key(path.to_owned(), "not an Ed25519 key".into()));
    }
    Ok(key)
}

struct TauriPublic {
    info: KeyInfo,
    /// The public key box, base64-encoded as one line (Tauri's `pubkey`).
    config_line: String,
}

fn read_tauri(public: &Path) -> Result<(TauriPublic, minisign::PublicKey), Error> {
    let tauri_pub_path = public.join(TAURI_PUB);
    let tauri_line = read_text(&tauri_pub_path)?;
    let tauri_pk_box = String::from_utf8(
        unbase64(tauri_line.trim())
            .ok_or_else(|| Error::Check(format!("{TAURI_PUB} isn't one line of base64")))?,
    )
    .map_err(|_| Error::Check(format!("{TAURI_PUB} isn't text")))?;
    let tauri = tauri_info(&tauri_pk_box)?;
    if tauri.config_line != tauri_line.trim() {
        return Err(Error::Check(format!("{TAURI_PUB} isn't in Tauri's form")));
    }
    let tauri_pk = PublicKeyBox::from_string(&tauri_pk_box)
        .and_then(PublicKeyBox::into_public_key)
        .map_err(|e| Error::Check(format!("{TAURI_PUB}: {e}")))?;
    Ok((tauri, tauri_pk))
}

fn tauri_info(pk_box: &str) -> Result<TauriPublic, Error> {
    let pk = PublicKeyBox::from_string(pk_box)
        .and_then(PublicKeyBox::into_public_key)
        .map_err(|e| Error::Check(format!("the Tauri public key: {e}")))?;
    if pk.algorithm() != KeyAlgorithm::Ed25519 {
        return Err(Error::Check("the Tauri key isn't Ed25519".into()));
    }
    let public = pk.to_base64();
    Ok(TauriPublic {
        info: KeyInfo {
            id: key_id_of(&public),
            public,
        },
        config_line: base64(pk_box.as_bytes()),
    })
}

/// The key ID in a minisign public key's base64 (bytes 2..10, shown reversed).
fn key_id_of(public: &str) -> String {
    match unbase64(public) {
        Some(bytes) if bytes.len() == 42 => bytes[2..10]
            .iter()
            .rev()
            .map(|b| format!("{b:02X}"))
            .collect(),
        _ => "?".into(),
    }
}

/// A minisign `.pub` file for a product key.
fn pub_file(key: &SigningKey) -> String {
    format!(
        "untrusted comment: minisign public key {}\n{}\n",
        key.key_id(),
        key.public_key()
    )
}

/// The public key (second line) of a minisign `.pub` file.
fn read_pub_file(path: &Path) -> Result<String, Error> {
    let text = read_text(path)?;
    let mut lines = text.lines();
    match (lines.next(), lines.next(), lines.next()) {
        (Some(comment), Some(key), None) if comment.starts_with("untrusted comment: ") => {
            Ok(key.to_owned())
        }
        _ => Err(Error::Check(format!(
            "{} isn't a minisign public key file",
            path.display()
        ))),
    }
}

fn check_minisign(name: &str, public: &str, sig: &str) -> Result<(), Error> {
    let pk = minisign::PublicKey::from_base64(public)
        .map_err(|e| Error::Check(format!("{name}: {e}")))?;
    let sig = minisign::SignatureBox::from_string(sig)
        .map_err(|e| Error::Check(format!("{name}: {e}")))?;
    minisign::verify(
        &pk,
        &sig,
        std::io::Cursor::new(TEST_MESSAGE),
        true,
        false,
        false,
    )
    .map_err(|e| Error::Check(format!("{name}'s test signature: {e}")))
}

const PRIVATE_README: &str = "\
BuildMed Hub signing keys (private)
===================================

These three files are the BuildMed Hub signing keys. Each is encrypted with
the key password, so a file alone can't sign anything, but keep them private:

  tauri-updater.key    signs the launcher's own updates (Tauri updater)
  product-root.key     signs root metadata, which authorises release keys
  product-release.key  signs product releases (the Hub Test App, MedSim)

Keep this folder on the USB stick and a copy of each file in the password
manager, next to the password. Never put these files in Git, email or chat.
The procedure, the restore test and what to do if a key is lost or leaked
are in docs/keys.md in the BuildMed/hub repository.
";

const PUBLIC_README: &str = "\
BuildMed Hub public keys
========================

Everything in this folder is public and safe to share. It goes into the
BuildMed/hub repository's keys/ folder in a pull request:

  tauri-updater.pub    the launcher's updater key, the one line for
                       tauri.conf.json's plugins.updater.pubkey
  product-root.pub     the product root key, which the hub embeds
  product-release.pub  the first product release key (epoch 1)
  roots/1.json, .sig   root version 1, signed by the root key
  key-auth.json, .sig  the release key's authorisation, signed by the root key
  embedded.json        the trust values the hub embeds (ADR 0005)

See docs/keys.md in the repository.
";
