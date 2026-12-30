//! The ceremony and everything after it, with throwaway keys. Private keys
//! stay in memory, or in a temporary folder where a test is about that folder.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use ct_codecs::{Base64, Decoder, Encoder};
use hub_engine::record::{Arch, Os};
use hub_engine::trust::sig::{PublicKey, Purpose};
use hub_engine::trust::{
    Embedded, EpochStatus, Evidence, KeyAuthorisation, LockedCheckpoint, Root, Signed, Track,
    Trust, TrustError, TrustStore,
};
use hub_keys::*;
use hub_publish::key::SigningKey;
use hub_publish::{ContainerMode, Launch, Release, publish};
use serde_json::{Value, json};
use zeroize::Zeroizing;

const NOW: u64 = 1_797_552_000;
const DAY: u64 = 86_400;

/// A folder under the system temp folder, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("hub-keys-test-{}-{n}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_of(secret: &Secret) -> Secret {
    Secret {
        role: secret.role,
        file: secret.file.clone(),
        password: secret.password.clone(),
    }
}

/// A key store in memory, which can be made to give back something else.
#[derive(Default)]
struct Memory {
    keys: RefCell<BTreeMap<(Role, String), Secret>>,
    extras: RefCell<Vec<Zeroizing<String>>>,
    /// The role whose saved key comes back damaged.
    damages: Option<Role>,
    damages_extra: Option<usize>,
}

impl Memory {
    fn key(&self, public: &Path, role: Role) -> SigningKey {
        let id = Snapshot::read(public)
            .unwrap()
            .key(role)
            .unwrap()
            .key_id()
            .to_string();
        self.load(role, &id).unwrap().open().unwrap()
    }
}

impl KeyStore for Memory {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), Error> {
        let at = (secret.role, public.key_id().to_string());
        self.keys.borrow_mut().insert(at, copy_of(secret));
        Ok(())
    }

    fn load(&self, role: Role, key_id: &str) -> Result<Secret, Error> {
        let keys = self.keys.borrow();
        let mut secret = keys
            .get(&(role, key_id.to_owned()))
            .map(copy_of)
            .ok_or_else(|| Error::Vault(format!("no {} key {key_id}", role.name())))?;
        if self.damages == Some(role) {
            secret.password.pop();
        }
        Ok(secret)
    }

    fn has(&self, role: Role, key_id: &str) -> Result<bool, Error> {
        Ok(self.keys.borrow().contains_key(&(role, key_id.to_owned())))
    }

    fn keep(&self, extra: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        let mut extras = self.extras.borrow_mut();
        extras.push(Zeroizing::new(extra.file().to_owned()));
        if self.damages_extra == Some(extras.len() - 1) {
            return Ok(Zeroizing::new(extra.file().trim_end().to_owned()));
        }
        Ok(Zeroizing::new(extra.file().to_owned()))
    }
}

/// The keys for other services: the launch key, and the backup key where age
/// is installed.
/// 1Password as it is once locked: it lists its items and opens none.
struct Locked<'a>(&'a Memory);

impl KeyStore for Locked<'_> {
    fn save(&self, _: &Secret, _: &PublicKey) -> Result<(), Error> {
        panic!("nothing may be saved")
    }
    fn load(&self, _: Role, _: &str) -> Result<Secret, Error> {
        Err(Error::Vault("1Password is locked".into()))
    }
    fn has(&self, role: Role, key_id: &str) -> Result<bool, Error> {
        self.0.has(role, key_id)
    }
    fn keep(&self, _: &dyn Extra) -> Result<Zeroizing<String>, Error> {
        panic!("nothing may be saved")
    }
}

fn extras() -> Vec<Box<dyn Extra>> {
    let mut extras: Vec<Box<dyn Extra>> = vec![Box::new(LaunchKey::make("launch-test").unwrap())];
    if has_age() {
        extras.push(Box::new(BackupKey::make("age-keygen".into()).unwrap()));
    }
    extras
}

/// Whether this PC has age. CI's Linux job installs it and says so, and then
/// a missing one is a failure, not a skipped check.
fn has_age() -> bool {
    let found = std::process::Command::new("age-keygen")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(found || std::env::var_os("HUB_KEYS_NEEDS_AGE").is_none());
    if !found {
        eprintln!("age isn't installed: the backup key isn't tested");
    }
    found
}

fn quiet() -> impl FnMut(String) {
    |_| ()
}

/// A ceremony's keys and its public folder.
fn made(label: &str) -> (TempDir, Memory, PathBuf) {
    let tmp = TempDir::new(label);
    let keys = Memory::default();
    ceremony(&keys, &tmp.join("out"), &[], NOW, &mut quiet()).unwrap();
    let public = tmp.join("out").join(KEYS_DIR);
    (tmp, keys, public)
}

fn change(roles: &[Role], why: Why, version: Option<u64>) -> Change {
    Change {
        replace: roles.iter().copied().collect(),
        why,
        version,
        valid_days: None,
    }
}

fn apply(change: &Change, from: &Path, keys: &Memory, out: &Path) -> Result<Snapshot, Error> {
    let next = change.apply(Snapshot::read(from)?, keys, NOW + 60, &mut quiet())?;
    next.write(out)?;
    Ok(next)
}

// ---- A hub ----

/// What a hub remembers: the machine's anchor and its own checkpoint.
#[derive(Default)]
struct Machine {
    anchor: Option<Vec<u8>>,
    checkpoint: RefCell<Option<Vec<u8>>>,
}

impl TrustStore for &Machine {
    fn read_anchor(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.anchor.clone())
    }
    fn lock_checkpoint(&self) -> std::io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(*self))
    }
}

impl LockedCheckpoint for &Machine {
    fn read_checkpoint(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.checkpoint.borrow().clone())
    }
    fn replace_checkpoint(&self, bytes: &[u8]) -> std::io::Result<()> {
        *self.checkpoint.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }
}

fn hub<'a>(public: &Path, machine: &'a Machine) -> Trust<&'a Machine> {
    let embedded = fs::read(public.join(EMBEDDED_JSON)).unwrap();
    Trust::new(Embedded::parse(&embedded).unwrap(), machine)
}

fn track(channel: &str) -> Track {
    Track {
        product: hub_engine::id::ProductId::parse("hub-test-app").unwrap(),
        channel: hub_engine::id::Channel::parse(channel).unwrap(),
        os: Os::Windows,
        arch: Arch::X86_64,
    }
}

fn signed(dir: &Path, name: &str) -> Signed {
    Signed {
        bytes: fs::read(dir.join(format!("{name}.json"))).unwrap(),
        signature: fs::read(dir.join(format!("{name}.sig"))).unwrap(),
    }
}

fn roots(public: &Path) -> Vec<Signed> {
    let count = fs::read_dir(public.join("roots")).unwrap().count() / 2;
    (1..=count)
        .map(|n| signed(&public.join("roots"), &n.to_string()))
        .collect()
}

/// A build signed by `key` on `channel`, with the evidence for `role` from
/// `public`.
fn build(public: &Path, key: &SigningKey, role: Role, channel: &str) -> Evidence {
    build_at(public, key, role, channel, NOW).0
}

/// The same, issued at `now`, and with the descriptor a launch checks.
fn build_at(
    public: &Path,
    key: &SigningKey,
    role: Role,
    channel: &str,
    now: u64,
) -> (Evidence, Vec<u8>) {
    let epoch = Snapshot::read(public).unwrap().live(role).unwrap().0;
    let tmp = TempDir::new("build");
    let files = tmp.join("build");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("hub-test-app.exe"), vec![7u8; 4096]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(files.join("hub-test-app.exe"), mode).unwrap();
    }
    let release = Release {
        product: "hub-test-app".into(),
        channel: channel.into(),
        os: Os::Windows,
        arch: Arch::X86_64,
        build_id: "2026.12.30-keys".into(),
        version: "1.0.0".into(),
        epoch,
        sequence: 1,
        issued_at: now,
        expires_at: now + 7 * DAY,
        min_hub_version: "0.1.0".into(),
    };
    let launch = Launch {
        executable: "hub-test-app.exe".into(),
        arguments: vec![],
        working_directory: None,
        container_mode: ContainerMode::FullHash,
    };
    let out = tmp.join("out");
    publish(&files, &out, &release, &launch, key).unwrap();
    let descriptor = tree(&out.join("descriptors")).into_values().next().unwrap();
    let evidence = Evidence {
        roots: roots(public),
        key_auth: signed(&public.join("key-auth"), role.name()),
        record: signed(
            &out.join(format!("releases/hub-test-app/{channel}/windows-x86_64")),
            "release",
        ),
    };
    (evidence, descriptor)
}

/// Every file under `dir`, by its path from there.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut todo = vec![dir.to_owned()];
    while let Some(next) = todo.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_string_lossy();
                found.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    found
}

// ---- The ceremony ----

#[test]
fn the_ceremony_makes_four_separate_keys_and_only_public_files() {
    let tmp = TempDir::new("whole");
    let (keys, out) = (Memory::default(), tmp.join("out"));
    let snapshot = ceremony(&keys, &out, &extras(), NOW, &mut quiet()).unwrap();

    let written = tree(&out);
    let names: Vec<&str> = written
        .keys()
        .map(String::as_str)
        .filter(|name| *name != "backup-key.public.txt")
        .collect();
    assert_eq!(written.len() - names.len(), usize::from(has_age()));
    assert_eq!(
        names,
        [
            "keys/embedded.json",
            "keys/key-auth/development.json",
            "keys/key-auth/development.sig",
            "keys/key-auth/stable.json",
            "keys/key-auth/stable.sig",
            "keys/product-root.pub",
            "keys/release-development.pub",
            "keys/release-stable.pub",
            "keys/roles.json",
            "keys/roles.sig",
            "keys/roots/1.json",
            "keys/roots/1.sig",
            "keys/tauri-updater.pub",
            "launch-test.public.json",
        ]
    );

    // Four keys, each with a password that opens it and none of the others.
    let kept = keys.keys.borrow();
    assert_eq!(kept.len(), 4);
    let roles: BTreeSet<Role> = kept.keys().map(|(role, _)| *role).collect();
    assert_eq!(roles, Role::ALL.into());
    for (at, secret) in kept.iter() {
        assert_eq!(secret.password.len(), 43, "256 random bits");
        for (other, theirs) in kept.iter() {
            let mut tried = copy_of(secret);
            tried.password = theirs.password.clone();
            assert_eq!(tried.open().is_ok(), at == other, "{at:?} with {other:?}");
        }
    }

    // Nothing private is in any file, in any of its forms.
    let mut private: Vec<Vec<u8>> = Vec::new();
    for file in keys.extras.borrow().iter() {
        private.push(file.lines().last().unwrap().as_bytes().to_vec());
    }
    assert_eq!(private.len(), extras().len());
    for secret in kept.values() {
        private.push(secret.password.as_bytes().to_vec());
        private.push(secret.file.as_bytes().to_vec());
        private.push(Base64::decode_to_vec(secret.file.as_bytes(), None).unwrap());
    }
    for (name, bytes) in &written {
        for secret in &private {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret), "{name}");
        }
    }

    // Root 1 lists both release keys, above the first root's epoch 1.
    let epochs: Vec<_> = snapshot
        .root()
        .epochs()
        .iter()
        .map(|e| (e.epoch, e.status))
        .collect();
    assert_eq!(
        epochs,
        [(2, EpochStatus::Authorised), (3, EpochStatus::Authorised)]
    );
    assert_eq!(snapshot.live(Role::Stable).unwrap().0, 2);
    assert_eq!(snapshot.live(Role::Development).unwrap().0, 3);
    for (role, days) in [(Role::Stable, 730), (Role::Development, 90)] {
        let auth = snapshot.authorisation(role).unwrap();
        assert_eq!(auth.expires_at(), NOW + days * DAY, "{role:?}");
        assert_eq!(auth.channels().len(), 1);
        assert_eq!(auth.channels()[0].as_str(), role.name());
        assert_eq!(auth.products().len(), 2);
    }
    test_keys(&keys, &snapshot, &Role::ALL, &mut quiet()).unwrap();
}

#[test]
fn nothing_public_is_written_unless_every_key_reads_back() {
    let tmp = TempDir::new("damaged");
    let out = tmp.join("out");
    for role in Role::ALL {
        let keys = Memory {
            damages: Some(role),
            ..Memory::default()
        };
        let error = ceremony(&keys, &out, &extras(), NOW, &mut quiet())
            .err()
            .unwrap();
        assert!(error.to_string().contains(role.name()), "{error}");
        assert!(!out.exists());
    }
    for n in 0..extras().len() {
        let keys = Memory {
            damages_extra: Some(n),
            ..Memory::default()
        };
        assert!(ceremony(&keys, &out, &extras(), NOW, &mut quiet()).is_err());
        assert!(!out.exists());
    }
}

/// A stored key that opens but isn't the one the public folder names.
#[test]
fn a_key_that_isnt_the_public_ones_other_half_is_refused() {
    let (_tmp, keys, public) = made("other-half");
    let snapshot = Snapshot::read(&public).unwrap();
    for role in Role::ALL {
        let (other, _) = Secret::make(role).unwrap();
        keys.save(&other, snapshot.key(role).unwrap()).unwrap();
        let error = test_keys(&keys, &snapshot, &[role], &mut quiet()).unwrap_err();
        assert!(error.to_string().contains("check failed"), "{error}");
    }
}

#[test]
fn it_never_writes_over_a_folder_or_into_a_repository() {
    let tmp = TempDir::new("places");
    let keys = Memory::default();
    fs::write(tmp.join("taken"), b"mine").unwrap();
    fs::create_dir_all(tmp.join("repo/.git")).unwrap();
    for out in ["taken", "repo/out"] {
        assert!(ceremony(&keys, &tmp.join(out), &[], NOW, &mut quiet()).is_err());
    }
    assert!(
        keys.keys.borrow().is_empty(),
        "checked before any key is made"
    );
    assert_eq!(fs::read(tmp.join("taken")).unwrap(), b"mine");
}

// ---- One key per channel ----

#[test]
fn each_release_key_publishes_its_own_channel_and_no_other() {
    let (_tmp, keys, public) = made("channels");
    for (role, other) in [
        (Role::Stable, Role::Development),
        (Role::Development, Role::Stable),
    ] {
        let key = keys.key(&public, role);
        let (own, theirs) = (role.channel().unwrap(), other.channel().unwrap());
        let machine = Machine::default();
        let hub = hub(&public, &machine);
        hub.accept(&track(own), &build(&public, &key, role, own), NOW + 60)
            .unwrap();
        // With its own evidence, and with the other key's.
        for evidence in [role, other] {
            let build = build(&public, &key, evidence, theirs);
            assert!(hub.accept(&track(theirs), &build, NOW + 60).is_err());
        }
    }
}

/// `hub-publish --key` takes an item's `key file` as `hub-keys` saved it, and
/// the plain minisign file inside it.
#[test]
fn hub_publish_signs_with_a_key_as_it_is_stored() {
    let (tmp, keys, public) = made("stored-key");
    let id = Snapshot::read(&public).unwrap();
    let id = id.key(Role::Development).unwrap().key_id().to_string();
    let secret = keys.load(Role::Development, &id).unwrap();
    let plain = Base64::decode_to_vec(secret.file.trim(), None).unwrap();
    for (name, file) in [
        ("stored", secret.file.as_bytes().to_vec()),
        (
            "with-line-break",
            format!("{}\n", *secret.file).into_bytes(),
        ),
        ("plain", plain),
    ] {
        let path = tmp.join(name);
        fs::write(&path, file).unwrap();
        let key = SigningKey::from_file(&path, &secret.password).unwrap();
        assert_eq!(key.key_id(), id);
        let release = build(&public, &key, Role::Development, "development");
        let machine = Machine::default();
        hub(&public, &machine)
            .accept(&track("development"), &release, NOW + 60)
            .unwrap();
        assert!(SigningKey::from_file(&path, "another").is_err());
    }
}

#[test]
fn development_permission_always_lapses_within_ninety_days() {
    let (tmp, keys, public) = made("lapses");
    let again = |role, days| {
        let from = Snapshot::read(&public).unwrap();
        authorise(from, &keys, role, None, days, NOW + 30 * DAY)
    };
    let next = again(Role::Development, None).unwrap();
    let auth = next.authorisation(Role::Development).unwrap();
    assert_eq!(auth.expires_at(), NOW + (30 + DEVELOPMENT_DAYS) * DAY);
    assert_eq!(auth.products().len(), 2, "the scope carries over");
    let error = again(Role::Development, Some(91)).err().unwrap();
    assert!(error.to_string().contains("90"), "{error}");
    assert!(again(Role::Development, Some(0)).is_err());
    assert!(again(Role::Stable, Some(200)).is_ok());
    assert!(again(Role::Stable, Some(730)).is_err(), "outlives the root");
    for role in [Role::Root, Role::Updater] {
        assert!(again(role, None).is_err());
    }

    // What it signs works, and Release's permission is untouched.
    let out = tmp.join("renewed");
    next.write(&out).unwrap();
    let stable = |dir: &Path| signed(&dir.join("key-auth"), "stable").bytes;
    assert_eq!(stable(&out), stable(&public));
    let key = keys.key(&out, Role::Development);
    let machine = Machine::default();
    let now = NOW + 30 * DAY;
    let (build, _) = build_at(&out, &key, Role::Development, "development", now);
    hub(&public, &machine)
        .accept(&track("development"), &build, now)
        .unwrap();
}

/// Whoever can change the public folder must not be able to have the owner
/// sign the Development key into Release.
#[test]
fn a_changed_public_folder_is_refused_before_any_key_is_opened() {
    let (_tmp, keys, public) = made("changed");
    let root = keys.key(&public, Role::Root);
    let original = tree(&public);
    let refused = |why: &str| {
        let error = Snapshot::read(&public).err().expect(why).to_string();
        for (name, bytes) in &original {
            fs::write(public.join(name), bytes).unwrap();
        }
        Snapshot::read(&public).unwrap();
        error
    };
    let edit = |name: &str, from: &str, to: &str| {
        let text = fs::read_to_string(public.join(name)).unwrap();
        assert!(text.contains(from), "{name}");
        fs::write(public.join(name), text.replace(from, to)).unwrap();
    };

    let swapped = fs::read_to_string(public.join("roles.json"))
        .unwrap()
        .replace("\"stable\"", "\"x\"")
        .replace("\"development\"", "\"stable\"")
        .replace("\"x\"", "\"development\"");
    fs::write(public.join("roles.json"), swapped).unwrap();
    assert!(refused("swapped roles").contains("roles.sig"));

    // Even the root key's own signature doesn't make a wider scope right.
    let path = public.join("key-auth/development.json");
    let mut auth: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    auth["channels"] = json!(["development", "stable"]);
    let bytes = auth.to_string().into_bytes();
    KeyAuthorisation::parse(&bytes).unwrap();
    let sig = root.sign(&bytes, Purpose::KeyAuth.trusted_comment());
    fs::write(&path, &bytes).unwrap();
    fs::write(public.join("key-auth/development.sig"), sig).unwrap();
    assert!(refused("a wide scope").contains("not development alone"));

    edit("key-auth/stable.json", "medsim", "medsin");
    refused("a changed authorisation");
    edit("roots/1.json", "\"version\": 1", "\"version\": 2");
    refused("a changed root");
    edit("embedded.json", "\"positions\"", "\"position\"");
    refused("changed embedded values");
    fs::copy(
        public.join("release-development.pub"),
        public.join("release-stable.pub"),
    )
    .unwrap();
    refused("another key's public file");
    fs::write(public.join("tauri-updater.pub"), "AAAA").unwrap();
    refused("a broken updater key");
    let (_other, _, theirs) = made("changed-updater");
    fs::copy(
        theirs.join("tauri-updater.pub"),
        public.join("tauri-updater.pub"),
    )
    .unwrap();
    assert!(refused("another updater key").contains("tauri-updater.pub isn't"));

    // Values that would only make hubs refuse more.
    edit(
        "embedded.json",
        "\"revoked_epochs\": []",
        "\"revoked_epochs\": [2]",
    );
    assert!(refused("a made-up revocation").contains("doesn't revoke what"));
    let mut embedded: Value =
        serde_json::from_slice(&fs::read(public.join("embedded.json")).unwrap()).unwrap();
    embedded["positions"] = json!([{
        "product": "medsim", "channel": "development", "os": "windows", "arch": "x86_64",
        "epoch": 999, "sequence": 1,
    }]);
    fs::write(public.join("embedded.json"), embedded.to_string()).unwrap();
    assert!(refused("a made-up position").contains("positions"));
    for end in ["json", "sig"] {
        fs::remove_file(public.join(format!("key-auth/stable.{end}"))).unwrap();
    }
    assert!(refused("no permission for Release").contains("is missing"));
}

/// A role list signed by the root key itself is still held to the rules.
#[test]
fn a_wrong_role_list_is_refused_whoever_signed_it() {
    let (_tmp, keys, public) = made("role-list");
    let root = keys.key(&public, Role::Root);
    let key = keys.key(&public, Role::Development);
    let good: Value =
        serde_json::from_slice(&fs::read(public.join("roles.json")).unwrap()).unwrap();
    let refused = |edit: &dyn Fn(&mut Value)| {
        let mut list = good.clone();
        edit(&mut list);
        let bytes = list.to_string().into_bytes();
        fs::write(public.join("roles.json"), &bytes).unwrap();
        let sig = root.sign(&bytes, "buildmed-hub/key-roles/1");
        fs::write(public.join("roles.sig"), sig).unwrap();
        Snapshot::read(&public).err().map(|e| e.to_string())
    };
    assert_eq!(refused(&|_| ()), None);
    let error = refused(&|list| list["epochs"][1]["role"] = json!("stable"));
    assert!(error.unwrap().contains("two live stable keys"));
    let error = refused(&|list| list["root_version"] = json!(2));
    assert!(error.unwrap().contains("isn't the current root's"));
    // One key for two jobs: the Development key would sign the hub's updates.
    let text = format!(
        "untrusted comment: minisign public key {}\n{}\n",
        key.key_id(),
        key.public_key()
    );
    let line = Base64::encode_to_string(text).unwrap();
    fs::write(public.join("tauri-updater.pub"), line).unwrap();
    let error = refused(&|list| list["updater"] = json!(key.public_key()));
    assert!(error.unwrap().contains("reused"));
}

// ---- Changing keys while hubs are installed ----

/// The swap before going public: root, both release keys and the updater key
/// at once. Installed hubs follow without a reinstall.
#[test]
fn every_key_can_be_swapped_under_installed_hubs() {
    let (tmp, keys, public) = made("swap");
    let machine = Machine::default();
    let hub = hub(&public, &machine);
    let old = keys.key(&public, Role::Stable);
    let (mut installed, descriptor) = build_at(&public, &old, Role::Stable, "stable", NOW);
    hub.accept(&track("stable"), &installed, NOW + 60).unwrap();

    let out = tmp.join("swapped");
    let next = apply(
        &change(&Role::ALL, Why::Planned, Some(2)),
        &public,
        &keys,
        &out,
    )
    .unwrap();
    let before = Snapshot::read(&public).unwrap();
    for role in Role::ALL {
        assert_ne!(next.key(role), before.key(role), "{role:?}");
    }
    assert_eq!(next.live(Role::Stable).unwrap().0, 4);
    assert_eq!(next.live(Role::Development).unwrap().0, 5);

    // The same hub, with nothing changed on it, takes builds from the new keys.
    for role in Role::RELEASE {
        let build = build(&out, &keys.key(&out, role), role, role.name());
        hub.accept(&track(role.name()), &build, NOW + 120).unwrap();
        // So does one installed fresh from the new values.
        let machine = Machine::default();
        self::hub(&out, &machine)
            .accept(&track(role.name()), &build, NOW + 120)
            .unwrap();
    }
    // The build it already had still starts; the old key signs nothing new.
    installed.roots = roots(&out);
    hub.authorise_launch(&installed, &descriptor).unwrap();
    assert_eq!(
        hub.accept(&track("stable"), &installed, NOW + 120)
            .unwrap_err(),
        TrustError::EpochRetired
    );

    // The old root key signs nothing any more: not a further root...
    let old_root = keys.key(&public, Role::Root);
    let mut forged: Value = serde_json::from_slice(&signed(&out.join("roots"), "2").bytes).unwrap();
    forged["version"] = json!(3);
    forged["key"] = json!(old_root.public_key());
    let bytes = forged.to_string().into_bytes();
    let sig = old_root.sign(&bytes, Purpose::Root.trusted_comment());
    let mut chain = roots(&out);
    chain.push(Signed {
        bytes,
        signature: sig.repeat(2).into_bytes(),
    });
    hub.learn_roots(&chain).unwrap_err();
    // ...nor does the tool sign with it.
    let mut only_old = Memory::default();
    let id = before.key(Role::Root).unwrap().key_id().to_string();
    let secret = keys.load(Role::Root, &id).unwrap();
    only_old
        .keys
        .get_mut()
        .insert((Role::Root, id), copy_of(&secret));
    let from = Snapshot::read(&out).unwrap();
    assert!(authorise(from, &only_old, Role::Stable, None, None, NOW + 120).is_err());
}

#[test]
fn a_leaked_development_key_is_cut_off_and_release_is_untouched() {
    let (tmp, keys, public) = made("leak");
    let machine = Machine::default();
    let hub = hub(&public, &machine);
    let mut builds = BTreeMap::new();
    for role in Role::RELEASE {
        let key = keys.key(&public, role);
        let build = build_at(&public, &key, role, role.name(), NOW);
        hub.accept(&track(role.name()), &build.0, NOW + 60).unwrap();
        hub.authorise_launch(&build.0, &build.1).unwrap();
        builds.insert(role, build);
    }
    let leaked = change(&[Role::Development], Why::Leaked, Some(2));
    let plan = leaked
        .check(&Snapshot::read(&public).unwrap(), NOW + 60)
        .unwrap();
    assert!(
        plan.iter().any(|l| l.contains("REVOKE epoch 3")),
        "{plan:?}"
    );
    let out = tmp.join("after");
    let next = apply(&leaked, &public, &keys, &out).unwrap();

    // One download of any product teaches the hub.
    let stable = build(&out, &keys.key(&out, Role::Stable), Role::Stable, "stable");
    hub.accept(&track("stable"), &stable, NOW + 120).unwrap();
    let (stolen, descriptor) = &builds[&Role::Development];
    assert_eq!(
        hub.authorise_launch(stolen, descriptor).unwrap_err(),
        TrustError::EpochRevoked
    );
    let (release, descriptor) = &builds[&Role::Stable];
    hub.authorise_launch(release, descriptor).unwrap();
    assert_eq!(next.live(Role::Stable).unwrap().0, 2);
    assert_eq!(next.live(Role::Development).unwrap().0, 4);
    let key = keys.key(&out, Role::Development);
    let fresh = build(&out, &key, Role::Development, "development");
    hub.accept(&track("development"), &fresh, NOW + 120)
        .unwrap();

    // The values a new hub embeds can't lose the revocation, or an earlier root.
    let path = out.join("embedded.json");
    let good: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(good["revoked_epochs"], json!([3]));
    for (field, value, says) in [
        ("revoked_epochs", json!([]), "doesn't revoke what"),
        (
            "root_history",
            json!(["0".repeat(64), good["root_history"][1]]),
            "root history",
        ),
    ] {
        let mut changed = good.clone();
        changed[field] = value;
        fs::write(&path, changed.to_string()).unwrap();
        let error = Snapshot::read(&out).err().unwrap().to_string();
        assert!(error.contains(says), "{field}: {error}");
    }
}

/// A key replaced as planned and found leaked later: its old epoch goes too.
#[test]
fn a_leak_found_late_revokes_every_epoch_of_that_role() {
    let (tmp, keys, public) = made("late-leak");
    let (one, two) = (tmp.join("one"), tmp.join("two"));
    apply(
        &change(&[Role::Stable], Why::Planned, Some(2)),
        &public,
        &keys,
        &one,
    )
    .unwrap();
    let leaked = change(&[Role::Stable], Why::Leaked, Some(3));
    // Whoever says yes sees both.
    let plan = leaked.check(&Snapshot::read(&one).unwrap(), NOW + 60);
    let plan = plan.unwrap().join("\n");
    assert!(plan.contains("REVOKE epochs 2 and 4"), "{plan}");
    let next = apply(&leaked, &one, &keys, &two).unwrap();
    let status: Vec<_> = next
        .root()
        .epochs()
        .iter()
        .map(|e| (e.epoch, e.status))
        .collect();
    use EpochStatus::{Authorised, Revoked};
    assert_eq!(
        status,
        [(2, Revoked), (3, Authorised), (4, Revoked), (5, Authorised)]
    );
}

#[test]
fn the_updater_key_crosses_over_with_a_bridge_release() {
    let (tmp, keys, public) = made("updater");
    let out = tmp.join("next");
    apply(
        &change(&[Role::Updater], Why::Planned, Some(2)),
        &public,
        &keys,
        &out,
    )
    .unwrap();
    assert_eq!(roots(&out).len(), 2);

    // The role list that named the old key is the old root's, so the two
    // can't be put back together.
    let old = tmp.join("old-key-back");
    Snapshot::read(&out).unwrap().write(&old).unwrap();
    for name in ["roles.json", "roles.sig", "tauri-updater.pub"] {
        fs::copy(public.join(name), old.join(name)).unwrap();
    }
    let error = Snapshot::read(&old).err().unwrap().to_string();
    assert!(error.contains("isn't the current root's"), "{error}");

    // As tauri-cli signs: decode the stored line, open the box, sign.
    let sign = |dir: &Path, installer: &[u8]| {
        let id = Snapshot::read(dir).unwrap();
        let id = id.key(Role::Updater).unwrap().key_id().to_string();
        let secret = keys.load(Role::Updater, &id).unwrap();
        let text = Base64::decode_to_vec(secret.file.as_bytes(), None).unwrap();
        let key = minisign::SecretKeyBox::from_string(std::str::from_utf8(&text).unwrap())
            .unwrap()
            .into_secret_key(Some(secret.password.to_string()))
            .unwrap();
        let sig = minisign::sign(
            None,
            &key,
            std::io::Cursor::new(installer),
            Some("timestamp:1797552000\tfile:setup.exe\tversion:0.2.0"),
            Some("signature from tauri secret key"),
        );
        Base64::encode_to_string(sig.unwrap().to_string()).unwrap()
    };
    // As tauri-plugin-updater verifies, with the configured public key.
    let accepts = |dir: &Path, installer: &[u8], sig: &str| {
        let text = |s: &str| String::from_utf8(Base64::decode_to_vec(s, None).unwrap()).unwrap();
        let config = fs::read_to_string(dir.join("tauri-updater.pub")).unwrap();
        assert_eq!(config, Snapshot::read(dir).unwrap().updater_config());
        let key = minisign_verify::PublicKey::decode(&text(&config)).unwrap();
        let sig = minisign_verify::Signature::decode(&text(sig)).unwrap();
        key.verify(installer, &sig, true).is_ok()
    };
    let (bridge, later) = (b"carries the new key", b"signed with the new key");
    // An installed hub knows the old key: it takes the bridge, not the later one.
    assert!(accepts(&public, bridge, &sign(&public, bridge)));
    assert!(!accepts(&public, later, &sign(&out, later)));
    // Updated to the bridge, it knows the new key alone.
    assert!(accepts(&out, later, &sign(&out, later)));
    assert!(!accepts(&out, later, &sign(&public, later)));
}

// ---- Numbers and dates ----

#[test]
fn a_change_starts_from_the_newest_folder_and_a_clear_request() {
    let (tmp, keys, public) = made("numbers");
    let count = keys.keys.borrow().len();
    let out = tmp.join("refused");
    for version in [None, Some(1), Some(3)] {
        let error = apply(
            &change(&[Role::Stable], Why::Planned, version),
            &public,
            &keys,
            &out,
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("--version 2"), "{error}");
    }
    assert!(apply(&change(&[], Why::Planned, None), &public, &keys, &out).is_err());
    let mut renew = change(&[], Why::Planned, Some(2));
    renew.valid_days = Some(700);
    assert!(
        apply(&renew, &public, &keys, &out).is_err(),
        "shorter than now"
    );
    // A root signed elsewhere and copied in without the embedded values.
    for end in ["json", "sig"] {
        fs::copy(
            public.join(format!("roots/1.{end}")),
            public.join(format!("roots/2.{end}")),
        )
        .unwrap();
    }
    assert!(Snapshot::read(&public).is_err());
    assert!(!out.exists());
    assert_eq!(
        keys.keys.borrow().len(),
        count,
        "no key was made for nothing"
    );
}

#[test]
fn an_expired_root_is_renewed_only_by_asking_for_it() {
    let (_tmp, keys, public) = made("expired");
    let now = NOW + 800 * DAY;
    let from = || Snapshot::read(&public).unwrap();
    assert!(authorise(from(), &keys, Role::Stable, None, None, now).is_err());
    let plain = change(&[Role::Stable], Why::Planned, Some(2));
    let error = plain.apply(from(), &keys, now, &mut quiet()).err().unwrap();
    assert!(error.to_string().contains("--valid-days"), "{error}");
    let mut renew = change(&[], Why::Planned, Some(2));
    renew.valid_days = Some(DEFAULT_VALID_DAYS);
    let next = renew.apply(from(), &keys, now, &mut quiet()).unwrap();
    assert_eq!(next.root().expires_at(), now + DEFAULT_VALID_DAYS * DAY);
    assert_eq!(
        next.authorisation(Role::Development).unwrap().expires_at(),
        now + DEVELOPMENT_DAYS * DAY
    );
    // Before the root was issued, the clock is wrong.
    let error = plain.check(&from(), NOW - 1).unwrap_err();
    assert!(error.to_string().contains("clock"), "{error}");
    assert!(authorise(from(), &keys, Role::Stable, None, None, NOW - 1).is_err());
}

/// The owner's PC has run hubs built with the first root, so it remembers
/// positions under epoch 1, and setup left that root in the machine's anchor.
#[test]
fn a_pc_that_ran_the_first_root_takes_new_builds_once_reinstalled() {
    let (_tmp, keys, public) = made("reinstall");
    let (_old, _, first) = made("first");
    let saved = json!({
        "schema": 1, "root_version": 1, "roots": [], "revoked_epochs": [],
        "positions": [{
            "product": "hub-test-app", "channel": "stable", "os": "windows", "arch": "x86_64",
            "epoch": 1, "sequence": 999,
        }],
    });
    let machine = |anchor| Machine {
        anchor,
        checkpoint: RefCell::new(Some(saved.to_string().into_bytes())),
    };
    let build = build(
        &public,
        &keys.key(&public, Role::Stable),
        Role::Stable,
        "stable",
    );

    // Uninstalling the hub removes the anchor. The saved positions stay, and
    // epoch 2 is above them.
    let after = machine(None);
    let accepted = hub(&public, &after)
        .accept(&track("stable"), &build, NOW + 60)
        .unwrap();
    assert_eq!(accepted.record().position().epoch, 2);

    // With the old anchor still there, the new hub refuses everything.
    let embedded: Value =
        serde_json::from_slice(&fs::read(first.join(EMBEDDED_JSON)).unwrap()).unwrap();
    let anchor = json!({
        "schema": 1, "root": embedded["root"], "revoked_epochs": [], "positions": [],
    });
    let before = machine(Some(anchor.to_string().into_bytes()));
    hub(&public, &before)
        .accept(&track("stable"), &build, NOW + 60)
        .unwrap_err();
}

// ---- The second copy ----

#[test]
fn a_second_copy_brings_the_keys_back_into_an_empty_vault() {
    let (tmp, keys, public) = made("copy");
    let snapshot = Snapshot::read(&public).unwrap();
    let passphrase = || Zeroizing::new(["five", "throwaway", "words", "in", "a", "row"].join(" "));
    let out = tmp.join("stick");
    let short = Zeroizing::new("too short".to_owned());
    assert!(second_copy(&keys, &snapshot, &out, short, &mut quiet()).is_err());
    assert!(!out.exists());
    second_copy(&keys, &snapshot, &out, passphrase(), &mut quiet()).unwrap();

    let private = out.join(COPY_DIR);
    let names: Vec<String> = tree(&private).into_keys().collect();
    let expected: BTreeSet<String> = COPIED
        .iter()
        .map(|r| format!("{}-{}.key", r.name(), snapshot.key(*r).unwrap().key_id()))
        .collect();
    assert_eq!(names, expected.into_iter().collect::<Vec<_>>());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&private), 0o700);
        assert_eq!(mode(&private.join(&names[0])), 0o600);
    }

    // Everything needed is on the stick, the public folder too.
    let snapshot = Snapshot::read(&out.join(KEYS_DIR)).unwrap();
    let wrong = Copy::new(private.clone(), Zeroizing::new("another phrase".into()));
    let empty = Memory::default();
    assert!(restore(&wrong, &empty, &snapshot, &mut quiet()).is_err());
    assert!(empty.keys.borrow().is_empty());
    let copy = Copy::new(private, passphrase());
    // The copy's key is encrypted anew, not with the old salt.
    let salt = |secret: &Secret| {
        let text = Base64::decode_to_vec(secret.file.trim(), None).unwrap();
        let text = String::from_utf8(text).unwrap();
        Base64::decode_to_vec(text.lines().nth(1).unwrap(), None).unwrap()[6..38].to_vec()
    };
    let id = snapshot.key(Role::Root).unwrap().key_id().to_string();
    assert_ne!(
        salt(&copy.load(Role::Root, &id).unwrap()),
        salt(&keys.load(Role::Root, &id).unwrap())
    );
    restore(&copy, &empty, &snapshot, &mut quiet()).unwrap();
    for secret in empty.keys.borrow().values() {
        assert_ne!(*secret.password, *passphrase(), "each has its own again");
        assert_eq!(secret.password.len(), 43);
    }
    // One lost key comes back, and the others stay as they are.
    let password = |role| {
        let id = snapshot.key(role).unwrap().key_id().to_string();
        empty.load(role, &id).unwrap().password.clone()
    };
    let before = COPIED.map(password);
    let updater = snapshot.key(Role::Updater).unwrap().key_id().to_string();
    let at = (Role::Updater, updater);
    empty.keys.borrow_mut().remove(&at).unwrap();
    restore(&copy, &empty, &snapshot, &mut quiet()).unwrap();
    let after = COPIED.map(password);
    for (role, (before, after)) in COPIED.iter().zip(before.iter().zip(&after)) {
        assert_eq!(before == after, *role != Role::Updater, "{role:?}");
    }
    // One that is there but can't be used stops it before anything is saved.
    empty.keys.borrow_mut().remove(&at).unwrap();
    let root = (Role::Root, id);
    let mut good = Zeroizing::new("damaged".to_owned());
    std::mem::swap(
        &mut empty.keys.borrow_mut().get_mut(&root).unwrap().password,
        &mut good,
    );
    let error = restore(&copy, &empty, &snapshot, &mut quiet()).unwrap_err();
    assert!(error.to_string().contains("Archive that item"), "{error}");
    assert!(!empty.keys.borrow().contains_key(&at));
    empty.keys.borrow_mut().get_mut(&root).unwrap().password = good;
    // A good key behind a locked app must not be thrown away.
    let error = restore(&copy, &Locked(&empty), &snapshot, &mut quiet()).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("Leave the item alone"), "{error}");
    assert!(!error.contains("Archive"), "{error}");
    assert!(!empty.keys.borrow().contains_key(&at));
    restore(&copy, &empty, &snapshot, &mut quiet()).unwrap();

    // The root key is back, so a lost Development key can be replaced.
    let next = change(&[Role::Development], Why::Planned, Some(2))
        .apply(snapshot, &empty, NOW + 60, &mut quiet())
        .unwrap();
    assert_eq!(Root::version(next.root()), 2);
}

// ---- The command itself ----

#[cfg(unix)]
mod command {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    struct Pc(TempDir);

    impl Pc {
        /// `op` on this PC is the stand-in.
        fn new(label: &str) -> Self {
            let tmp = TempDir::new(label);
            fs::create_dir(tmp.join("bin")).unwrap();
            fs::create_dir(tmp.join("1password")).unwrap();
            let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-op.py");
            std::os::unix::fs::symlink(fake, tmp.join("bin/op")).unwrap();
            Self(tmp)
        }

        fn run(&self, args: &str, typed: &str) -> Output {
            self.run_with(args, typed, &[])
        }

        /// `env`: how the stand-in behaves.
        fn run_with(&self, args: &str, typed: &str, env: &[(&str, &str)]) -> Output {
            let path = std::env::var("PATH").unwrap();
            let bin = self.0.join("bin");
            let mut child = Command::new(env!("CARGO_BIN_EXE_hub-keys"))
                .args(args.split_whitespace())
                .current_dir(&self.0.0)
                .env("PATH", format!("{}:{path}", bin.display()))
                .env("FAKE_OP_DIR", self.0.join("1password"))
                .envs(env.iter().copied())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // It may stop before reading what was typed.
            let _ = child.stdin.take().unwrap().write_all(typed.as_bytes());
            child.wait_with_output().unwrap()
        }

        fn ok(&self, args: &str) -> String {
            let out = self.run(args, "yes\n");
            let text = [&out.stdout[..], &out.stderr[..]].concat();
            let text = String::from_utf8(text).unwrap();
            assert!(out.status.success(), "{args}: {text}");
            text
        }

        /// Runs a command that must fail, and returns what it said.
        fn fails(&self, args: &str, env: &[(&str, &str)]) -> String {
            let out = self.run_with(args, "yes\n", env);
            assert!(!out.status.success(), "{args}, {env:?}");
            String::from_utf8(out.stderr).unwrap()
        }

        /// Every value in the stand-in's items that is marked as concealed.
        fn secrets(&self) -> Vec<(String, String)> {
            let mut found = Vec::new();
            for (name, bytes) in tree(&self.0.join("1password")) {
                if name == "log" {
                    continue;
                }
                let item: Value = serde_json::from_slice(&bytes).unwrap();
                for field in item["fields"].as_array().unwrap() {
                    if field["type"] == "CONCEALED" {
                        let vault = name.split('/').next().unwrap().to_owned();
                        found.push((vault, field["value"].as_str().unwrap().to_owned()));
                    }
                }
            }
            found
        }
    }

    #[test]
    fn a_whole_rehearsal_shows_and_leaves_no_secret() {
        let pc = Pc::new("rehearsal");
        let backup = if has_age() { "--backup-key" } else { "" };
        let mut shown = pc.ok(&format!(
            "ceremony --out one --development-vault Publishing --launch-key launch-test {backup}"
        ));
        shown += &pc.ok("test --public one/keys --development-vault Publishing");
        shown += &pc.ok("authorise --public one/keys --out two --role development --days 60");
        shown += &pc.ok(
            "replace --public two --out three --role development --why leaked --version 2 \
             --development-vault Publishing",
        );
        shown += &pc.ok("renew --public three --out four --version 3 --valid-days 800");
        shown += &pc.ok(
            "replace --public four --out five --role root --role stable --role development \
             --role updater --why planned --version 4 --development-vault Publishing",
        );
        shown += &pc.ok("test --public five --development-vault Publishing");
        assert_eq!(
            Snapshot::read(&pc.0.join("five")).unwrap().root().version(),
            4
        );

        let secrets = pc.secrets();
        // 4 + 1 + 4 signing keys with a password each, and two other keys.
        assert_eq!(secrets.len(), 9 * 2 + extras().len());
        let job = secrets.iter().filter(|(v, _)| v == "vault-job").count();
        assert_eq!(job, 3 * 2, "only the development keys");
        let arguments = fs::read_to_string(pc.0.join("1password/log")).unwrap();
        let files = tree(&pc.0.0);
        for (_, secret) in &secrets {
            for part in secret
                .lines()
                .filter(|l| !l.contains("KID=") && !l.starts_with('#'))
            {
                assert!(!shown.contains(part), "on the screen");
                assert!(!arguments.contains(part), "in an argument");
                for (name, bytes) in &files {
                    let inside = bytes.windows(part.len()).any(|w| w == part.as_bytes());
                    assert!(name.starts_with("1password/") || !inside, "in {name}");
                }
            }
        }
    }

    /// The ordinary age program encrypts to the public line, and opens the
    /// file with the key read back from the vault.
    #[test]
    fn a_backup_opens_with_the_key_from_the_vault() {
        if !has_age() {
            return;
        }
        let pc = Pc::new("backup");
        pc.ok("ceremony --out one --development-vault Publishing --backup-key");
        let age = |args: &[&str], input: &[u8]| {
            let mut child = Command::new("age")
                .args(args)
                .current_dir(&pc.0.0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            child.wait_with_output().unwrap()
        };
        let made = age(
            &["-R", "one/backup-key.public.txt", "-o", "dump.age"],
            b"a small dump",
        );
        assert!(made.status.success());
        let own: Vec<String> = pc
            .secrets()
            .into_iter()
            .filter(|(vault, value)| vault == "vault-own" && value.contains("# public key: age1"))
            .map(|(_, value)| value)
            .collect();
        let [key] = &own[..] else {
            panic!("one backup key, in the owner's vault")
        };
        let opened = age(&["-d", "-i", "-", "dump.age"], key.as_bytes());
        assert_eq!(opened.stdout, b"a small dump");
        let other = BackupKey::make("age-keygen".into()).unwrap();
        let refused = age(&["-d", "-i", "-", "dump.age"], other.file().as_bytes());
        assert!(!refused.status.success() && refused.stdout.is_empty());
    }

    #[test]
    fn it_stops_before_making_a_key_in_the_wrong_place() {
        let pc = Pc::new("wrong");
        for (args, typed, says) in [
            // The master keys never go where the job can read them.
            (
                "ceremony --out o --development-vault Publishing --private-vault Publishing",
                "yes\n",
                "isn't your own Private vault",
            ),
            (
                "ceremony --out o --development-vault Private",
                "yes\n",
                "the publishing job can't read",
            ),
            ("ceremony --out o", "yes\n", "--development-vault"),
            (
                "ceremony --out o --development-vault Nowhere",
                "yes\n",
                "isn't a vault",
            ),
            (
                "ceremony --out o --development-vault Publishing",
                "no\n",
                "stopped",
            ),
            (
                "ceremony --out o --development-vault Publishing",
                "",
                "stopped",
            ),
        ] {
            let out = pc.run(args, typed);
            assert!(!out.status.success(), "{args}");
            let error = String::from_utf8(out.stderr).unwrap();
            assert!(error.contains(says), "{args}: {error}");
        }
        assert!(pc.secrets().is_empty());
        assert!(!pc.0.join("o").exists());
    }

    const CEREMONY: &str = "ceremony --out o --development-vault Publishing";

    /// Found with a test item, which is deleted, before any key exists.
    #[test]
    fn it_stops_when_a_vault_changes_what_it_keeps() {
        let pc = Pc::new("changes");
        for change in [
            "key file:text",
            "key file:end",
            "key file:breaks",
            "password:text",
            "public key:text",
        ] {
            let error = pc.fails(CEREMONY, &[("FAKE_OP_CHANGES", change)]);
            assert!(error.contains("1Password gave back another"), "{error}");
            assert!(pc.secrets().is_empty(), "{change}");
            assert!(!pc.0.join("o").exists());
        }
    }

    /// The trial's values are no easier to keep than the real ones.
    #[test]
    fn the_trial_is_longer_than_every_real_value() {
        let pc = Pc::new("trial");
        let backup = if has_age() { "--backup-key" } else { "" };
        pc.ok(&format!("{CEREMONY} --launch-key launch-test {backup}"));
        let longest = pc.secrets().iter().map(|(_, v)| v.len()).max().unwrap();
        assert!(longest < 4096, "{longest}");
        assert!(!has_age() || longest > 2000, "{longest}");
    }

    #[test]
    fn it_uses_one_named_account() {
        let pc = Pc::new("accounts");
        let two = [("FAKE_OP_ACCOUNTS", "one two")];
        let error = pc.fails(CEREMONY, &two);
        for says in [
            "more than one account",
            "--account",
            "one@example.com at one.example.com",
        ] {
            assert!(error.contains(says), "{error}");
        }
        let error = pc.fails(&format!("{CEREMONY} --account three@example.com"), &two);
        assert!(error.contains("no account"), "{error}");
        let error = pc.fails(CEREMONY, &[("FAKE_OP_ACCOUNTS", "")]);
        assert!(error.contains("knows no account"), "{error}");
        assert!(pc.secrets().is_empty());

        fs::remove_file(pc.0.join("1password/log")).unwrap();
        let out = pc.run_with(
            &format!("{CEREMONY} --account two@example.com"),
            "yes\n",
            &two,
        );
        assert!(out.status.success());
        let shown = String::from_utf8(out.stdout).unwrap();
        assert!(shown.contains("Use the 1Password account two@example.com at two.example.com"));
        let log = fs::read_to_string(pc.0.join("1password/log")).unwrap();
        for call in log.lines().filter(|l| !l.contains(r#"["account", "list""#)) {
            assert!(call.contains(r#""--account", "USER-two""#), "{call}");
        }
        // With one account, it is shown and needs no naming.
        let shown = pc.ok("ceremony --out p --development-vault Publishing");
        assert!(shown.contains("one@example.com"));
        assert!(
            shown.contains("SEPARATE set"),
            "the first run's keys are there"
        );
    }

    #[test]
    fn a_service_key_is_replaced_alone() {
        let pc = Pc::new("service");
        let shown = pc.ok("service-keys --out new --launch-key launch-next");
        assert!(shown.contains("launch-next"));
        let written: Vec<String> = tree(&pc.0.join("new")).into_keys().collect();
        assert_eq!(written, ["launch-next.public.json"]);
        let secrets = pc.secrets();
        assert_eq!(secrets.len(), 1);
        assert_eq!(secrets[0].0, "vault-own");
        pc.fails("service-keys --out newer --launch-key launch-next", &[]);
        pc.fails("service-keys --out newer", &[]);
    }

    /// Windows starts a program from the caller's own folder first.
    #[test]
    fn a_program_beside_the_tool_is_never_used() {
        let pc = Pc::new("beside");
        let tool = pc.0.join("tool");
        fs::create_dir(&tool).unwrap();
        let exe = tool.join("hub-keys");
        // Copied by another process: a program can't start while anyone has it
        // open for writing, and the other tests' children would inherit ours.
        let copied = Command::new("cp")
            .arg(env!("CARGO_BIN_EXE_hub-keys"))
            .arg(&exe)
            .status()
            .unwrap();
        assert!(copied.success());
        fs::write(tool.join("op"), b"planted").unwrap();
        let run = |path: String| {
            Command::new(&exe)
                .args(CEREMONY.split_whitespace())
                .current_dir(&tool)
                .env("PATH", path)
                .env("FAKE_OP_DIR", pc.0.join("1password"))
                .stdin(Stdio::null())
                .output()
                .unwrap()
        };
        let error = |out: Output| String::from_utf8(out.stderr).unwrap();
        let system = std::env::var("PATH").unwrap();
        let (own, real) = (tool.display(), pc.0.join("bin"));
        // The real one is found behind the planted one; alone, that isn't used.
        let out = run(format!("{own}:.:{}:{system}", real.display()));
        assert!(error(out).contains("stopped; nothing was changed"));
        let out = run(format!("{own}:.:/nowhere"));
        assert!(error(out).contains("`op` isn't installed"));
    }

    #[test]
    fn nothing_is_signed_without_a_yes() {
        let pc = Pc::new("unasked");
        pc.ok("ceremony --out one --development-vault Publishing");
        for args in [
            "authorise --public one/keys --out two --role development",
            "renew --public one/keys --out two --version 2 --valid-days 800",
            "second-copy --public one/keys --out two",
        ] {
            let out = pc.run(args, "");
            let error = String::from_utf8(out.stderr).unwrap();
            assert!(
                !out.status.success() && error.contains("stopped"),
                "{args}: {error}"
            );
            assert!(!pc.0.join("two").exists());
        }
    }

    /// A stopped run's launch key would make its title name two items.
    #[test]
    fn it_stops_before_a_title_is_used_twice() {
        let pc = Pc::new("leftover");
        let args = format!("{CEREMONY} --launch-key launch-test");
        // The key is saved, but its reference reads something else.
        let error = pc.fails(&args, &[("FAKE_OP_READ_ADDS", "x")]);
        assert!(error.contains("`op read` gives something else"), "{error}");
        let left = pc.secrets().len();
        assert!(left > 0 && !pc.0.join("o").exists());

        let error = pc.fails(&args, &[]);
        assert!(error.contains("already has an item called"), "{error}");
        assert_eq!(pc.secrets().len(), left, "nothing was made");
        // Under another name, or once the item is archived, it goes on.
        pc.ok(&format!("{CEREMONY} --launch-key launch-other"));
    }
}
