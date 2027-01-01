//! Publishing Development from a package to what a hub accepts, with a
//! throwaway ceremony and the publisher's fake of R2. Nothing here talks to
//! 1Password or Cloudflare.

#[path = "../../hub-publish/tests/common/mod.rs"]
mod common;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use common::fake_s3::{Action, FakeS3};
use common::{NOW, TempDir};
use hub_engine::download::{FolderSource, Options, Track, fetch_evidence, stage};
use hub_engine::id::{Channel, ProductId};
use hub_engine::record::{Arch, Os, Position};
use hub_engine::trust::sig::PublicKey;
use hub_engine::trust::{Embedded, LockedCheckpoint, Trust, TrustStore};
use hub_keys::{Change, EMBEDDED_JSON, Extra, KEYS_DIR, KeyStore, Role, Secret, Snapshot, Why};
use hub_publish::budget::Usage;
use hub_publish::store::{
    Condition, Listed as Object, ObjectInfo, ObjectStore, Put, S3Store, StoreError,
};
use hub_release::Error;
use hub_release::development::{self, Outcome, Request, Services, What};
use hub_release::package::LaunchKeys;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const DAY: u64 = 86_400;
const TRACK: &str = "development/windows-x86_64";

// ---- A ceremony in memory ----

#[derive(Clone, Default)]
struct Memory(Rc<RefCell<BTreeMap<(Role, String), Secret>>>);

fn copy_of(secret: &Secret) -> Secret {
    Secret {
        role: secret.role,
        file: secret.file.clone(),
        password: secret.password.clone(),
    }
}

impl KeyStore for Memory {
    fn save(&self, secret: &Secret, public: &PublicKey) -> Result<(), hub_keys::Error> {
        let at = (secret.role, public.key_id().to_string());
        self.0.borrow_mut().insert(at, copy_of(secret));
        Ok(())
    }
    fn load(&self, role: Role, key_id: &str) -> Result<Secret, hub_keys::Error> {
        let keys = self.0.borrow();
        let secret = keys.get(&(role, key_id.to_owned())).map(copy_of);
        secret.ok_or_else(|| hub_keys::Error::Vault("no such key".into()))
    }
    fn has(&self, role: Role, key_id: &str) -> Result<bool, hub_keys::Error> {
        Ok(self.0.borrow().contains_key(&(role, key_id.to_owned())))
    }
    fn keep(&self, _: &dyn Extra) -> Result<Zeroizing<String>, hub_keys::Error> {
        unreachable!("no keys for other services here")
    }
}

// ---- A PC that publishes, and a hub ----

type Meanwhile = Box<dyn FnOnce(&World)>;

struct World {
    dir: TempDir,
    keys: Memory,
    /// How often 1Password was opened.
    opened: Cell<usize>,
    /// What happens while it is being opened, once.
    meanwhile: RefCell<Option<Meanwhile>>,
    bucket: FakeS3,
    /// The bucket's address and name.
    place: Cell<(&'static str, &'static str)>,
    public: RefCell<PathBuf>,
    /// The keys in the hub.
    embedded: Vec<u8>,
    said: RefCell<Vec<String>>,
    floor: Floor,
}

/// What a hub gets: the build ID, its position and its files.
type Got = (String, Position, BTreeMap<String, Vec<u8>>);

/// What the hub remembers of the releases it has seen.
#[derive(Default)]
struct Floor(RefCell<Option<Vec<u8>>>);

impl TrustStore for &Floor {
    fn read_anchor(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn lock_checkpoint(&self) -> std::io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(*self))
    }
}

impl LockedCheckpoint for &Floor {
    fn read_checkpoint(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.0.borrow().clone())
    }
    fn replace_checkpoint(&self, bytes: &[u8]) -> std::io::Result<()> {
        *self.0.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }
}

/// Ed25519 public keys of throwaway key pairs, in base64url.
const PUBLIC: [&str; 3] = [
    "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w",
    "gTl3Dqh9F19Wo1Rmw0x-zMuNipG07jeiXfYPW4_Js5Q",
    "7UkoxijRwsbq6QM4kFmVYSlZJzpcY_k2NsFGFKyHN9E",
];

fn launch_keys() -> Value {
    json!([{"id": "launch-a", "public": PUBLIC[0]}, {"id": "launch-b", "public": PUBLIC[1]}])
}

fn table() -> LaunchKeys {
    let table = json!({"product": "medsim", "track": TRACK, "keys": launch_keys()});
    serde_json::from_value(table).unwrap()
}

impl World {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        let keys = Memory::default();
        hub_keys::ceremony(&keys, &dir.join("ceremony"), &[], NOW, &mut |_| {}).unwrap();
        let public = dir.join("ceremony").join(KEYS_DIR);
        Self {
            keys,
            opened: Cell::new(0),
            meanwhile: RefCell::default(),
            bucket: FakeS3::start(),
            place: Cell::new(PLACE),
            embedded: fs::read(public.join(EMBEDDED_JSON)).unwrap(),
            public: RefCell::new(public),
            said: RefCell::default(),
            floor: Floor::default(),
            dir,
        }
    }

    /// Packages a build whose data says `text`, as the product's packaging
    /// step does, and returns its folder.
    fn package(&self, commit: char, text: &str) -> PathBuf {
        let commit = commit.to_string().repeat(40);
        let folder = self.dir.join(&format!("medsim-0.3.0-{}", &commit[..7]));
        fs::create_dir_all(folder.join("assets").join("baked")).unwrap();
        fs::write(folder.join("medsim.exe"), b"MZ a program").unwrap();
        let data = folder.join("assets").join("baked").join("a.bin");
        fs::write(data, text).unwrap();
        self.describe(&folder, |_| {});
        folder
    }

    /// Writes the package's list and facts, the facts after `change`.
    fn describe(&self, folder: &Path, change: impl FnOnce(&mut Value)) {
        let sha256 = |bytes: &[u8]| -> String {
            let digest = Sha256::digest(bytes);
            digest.iter().map(|b| format!("{b:02x}")).collect()
        };
        let list: String = common::tree(folder)
            .iter()
            .map(|(path, bytes)| format!("{}  {}  {path}\n", sha256(bytes), bytes.len()))
            .collect();
        let program = fs::read(folder.join("medsim.exe")).unwrap();
        let name = folder.file_name().unwrap().to_str().unwrap();
        let letter = name.chars().last().unwrap().to_string();
        let mut facts = json!({
            "schema": 1, "product": "medsim", "track": TRACK, "keys": launch_keys(),
            "version": "0.3.0", "commit": letter.repeat(40),
            "program": {"path": "medsim.exe", "sha256": sha256(&program), "size": program.len()},
            "toolchain": {"rustc": "rustc 1.0.0"},
            "refusing_runs": {"program_sha256": sha256(&program), "runs": 4, "refused": 4},
        });
        change(&mut facts);
        fs::write(folder.with_file_name(format!("{name}.files.txt")), list).unwrap();
        fs::write(
            folder.with_file_name(format!("{name}.build.json")),
            facts.to_string(),
        )
        .unwrap();
    }

    fn request(&self, what: What, yes: Option<&str>) -> Request {
        Request {
            what,
            out: self.dir.join("out"),
            public: self.public.borrow().clone(),
            yes: yes.map(str::to_owned),
        }
    }

    fn run_at(&self, what: What, yes: Option<&str>, now: u64) -> Result<Outcome, Error> {
        self.run_request(&self.request(what, yes), &|| now)
    }

    /// Runs `request`. If its yes only names a build, it stands for the code
    /// that checking that build gives, when it is that build.
    fn run_request(&self, request: &Request, clock: &dyn Fn() -> u64) -> Result<Outcome, Error> {
        if let Some(id) = request.yes.as_ref().filter(|yes| !yes.contains('@')) {
            let mut check = request.clone();
            check.yes = None;
            let at = clock();
            if let Ok(Outcome::Checked(code)) = self.run_once(&check, &|| at)
                && code.starts_with(&format!("{id}@"))
            {
                check.yes = Some(code);
                return self.run_once(&check, clock);
            }
        }
        self.run_once(request, clock)
    }

    fn run_once(&self, request: &Request, clock: &dyn Fn() -> u64) -> Result<Outcome, Error> {
        let keys = || -> Result<Box<dyn KeyStore>, hub_keys::Error> {
            self.opened.set(self.opened.get() + 1);
            let happens = self.meanwhile.borrow_mut().take();
            if let Some(happens) = happens {
                happens(self);
            }
            Ok(Box::new(self.keys.clone()))
        };
        let usage = Usage {
            measured_at: clock(),
            storage_bytes: 0,
            class_a_this_month: 0,
            class_b_this_month: 0,
            kv_reads_today: 0,
        };
        let services = Services {
            store: &Named(self.bucket.store(), self.place.get()),
            usage: &usage,
            keys: &keys,
            clock,
        };
        self.said.borrow_mut().clear();
        development::run(request, &services, &mut |line| {
            self.said.borrow_mut().push(line);
        })
    }

    /// Replaces the leaked Development key. The hub was released before that:
    /// it learns the new root by itself.
    fn replace_key(&self) {
        let change = Change {
            replace: BTreeSet::from([Role::Development]),
            why: Why::Leaked,
            version: Some(2),
            valid_days: None,
        };
        let from = Snapshot::read(&self.public.borrow()).unwrap();
        let public = self.dir.join("after-leak");
        change
            .apply(from, &self.keys, NOW, &mut |_| {})
            .and_then(|next| next.write(&public))
            .unwrap();
        *self.public.borrow_mut() = public;
    }

    /// Publishes `folder`, whose upload stops at the track's first object whose
    /// name starts with `part`. It is signed by then.
    fn stopped(&self, folder: &Path, id: &str, part: &str) {
        let part = format!("releases/medsim/development/windows-x86_64/{part}");
        self.bucket.fault("PUT", &part, Action::Status(503), 100);
        let stopped = self.run_at(from(folder), Some(id), NOW);
        let error = stopped.unwrap_err().to_string();
        assert!(error.contains("--finish medsim"), "{error}");
        self.bucket.clear_faults();
    }

    /// The track's folder in the publish folder.
    fn track(&self) -> PathBuf {
        self.dir
            .join("out/releases/medsim/development/windows-x86_64")
    }

    fn signed(&self) -> usize {
        fs::read_dir(self.track().join("history")).map_or(0, |d| d.count())
    }

    fn publish(&self, folder: &Path, id: &str) {
        let done = self.run_at(from(folder), Some(id), NOW).unwrap();
        assert!(matches!(done, Outcome::Published(_)), "{done:?}");
    }

    /// Why this isn't published. Neither the key nor the bucket was touched.
    fn refusal(&self, what: What, yes: Option<&str>) -> String {
        let (opened, objects) = (self.opened.get(), self.bucket.objects());
        let error = self.run_at(what, yes, NOW).unwrap_err().to_string();
        assert_eq!(self.opened.get(), opened, "{error}");
        assert_eq!(self.bucket.objects(), objects, "{error}");
        error
    }

    /// What a hub gets when it updates now: the build ID, its position and
    /// its files.
    fn hub(&self) -> Got {
        self.hub_at(NOW)
    }

    fn hub_at(&self, now: u64) -> Got {
        self.try_hub_at(now).unwrap()
    }

    fn try_hub_at(&self, now: u64) -> Result<Got, String> {
        let service = TempDir::new("service");
        for (key, object) in self.bucket.objects() {
            let path = service.join(&key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, object.bytes).unwrap();
        }
        let track = Track {
            product: ProductId::parse("medsim").unwrap(),
            channel: Channel::development(),
            os: Os::Windows,
            arch: Arch::X86_64,
        };
        let source = FolderSource::new(service.path());
        let options = Options::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let evidence = fetch_evidence(&source, &track, &options).await;
            let evidence = evidence.map_err(|e| format!("{e:?}"))?;
            let accepted = Trust::new(Embedded::parse(&self.embedded).unwrap(), &self.floor)
                .accept(&track, &evidence, now + 60)
                .map_err(|e| format!("{e:?}"))?;
            let staging = service.join("staging");
            let staged = stage(Arc::new(source), &accepted, &staging, &options, None);
            let files = common::tree(staged.await.unwrap().build_root());
            let record = accepted.record();
            Ok((record.build_id().to_string(), record.position(), files))
        })
    }
}

fn from(folder: &Path) -> What {
    What::Package {
        folder: folder.to_owned(),
        launch_keys: Some(table()),
        // This workspace's own version, which the hub in these tests has.
        min_hub_version: env!("CARGO_PKG_VERSION").into(),
    }
}

fn again(build: &str) -> What {
    What::Again {
        product: "medsim".into(),
        build: build.into(),
    }
}

fn finish() -> What {
    What::Finish {
        product: "medsim".into(),
    }
}

fn at(epoch: u64, sequence: u64) -> Position {
    Position { epoch, sequence }
}

// ---- Tests ----

/// The way back from a bad build, as a hub that already has it sees it.
#[test]
fn a_bad_build_is_pulled_back_by_the_one_before() {
    let world = World::new("release-back");
    let (good, bad) = (world.package('a', "good"), world.package('b', "bad"));

    world.publish(&good, "0.3.0-aaaaaaa");
    let (id, position, files) = world.hub();
    assert_eq!((id.as_str(), position), ("0.3.0-aaaaaaa", at(3, 1)));
    assert_eq!(files, common::tree(&good));

    world.publish(&bad, "0.3.0-bbbbbbb");
    assert_eq!(world.hub().0, "0.3.0-bbbbbbb");

    let back = again("0.3.0-aaaaaaa");
    world.run_at(back, Some("0.3.0-aaaaaaa"), NOW).unwrap();
    let (id, position, files) = world.hub();
    assert_eq!((id.as_str(), position), ("0.3.0-aaaaaaa", at(3, 3)));
    assert_eq!(files, common::tree(&good));
    assert_eq!(world.bucket.bad_auth(), 0);
}

#[test]
fn nothing_happens_without_the_yes_to_this_build() {
    let world = World::new("release-yes");
    let folder = world.package('a', "x");
    let done = world.run_at(from(&folder), None, NOW).unwrap();
    assert!(matches!(done, Outcome::Checked(code) if code.starts_with("0.3.0-aaaaaaa@")));
    let said = world.said.borrow().join("\n");
    assert!(said.contains("epoch 3 sequence 1"), "{said}");
    assert!(said.contains(&"a".repeat(40)), "{said}");
    assert_eq!(world.opened.get(), 0);
    assert!(world.bucket.objects().is_empty());
    assert!(!world.dir.join("out").exists());

    let error = world.refusal(from(&folder), Some("0.3.0-bbbbbbb"));
    assert!(error.contains("this is 0.3.0-aaaaaaa"), "{error}");
}

#[test]
fn a_package_must_be_what_was_packaged() {
    let world = World::new("release-package");
    let folder = world.package('a', "x");
    let data = folder.join("assets").join("baked").join("a.bin");
    let refused = |why: &str| {
        let error = world.refusal(from(&folder), Some("0.3.0-aaaaaaa"));
        assert!(error.contains(why), "{error}");
    };

    fs::write(&data, "y").unwrap();
    refused("a.bin isn't the file that was packaged");
    fs::remove_file(&data).unwrap();
    refused("isn't in the folder");
    fs::write(&data, "x").unwrap();
    fs::write(folder.join("notes.txt"), "left behind").unwrap();
    refused("notes.txt is in the folder, but isn't listed");
    fs::remove_file(folder.join("notes.txt")).unwrap();

    type Change = fn(&mut Value);
    let changes: [(Change, &str); 21] = [
        (|f| f["refusing_runs"] = Value::Null, "refuses to start"),
        (
            |f| f["refusing_runs"]["refused"] = json!(3),
            "refuses to start",
        ),
        (
            |f| {
                f["refusing_runs"] =
                    json!({"program_sha256": f["program"]["sha256"], "runs": 3, "refused": 3})
            },
            "refuses to start",
        ),
        (
            |f| {
                f["refusing_runs"] =
                    json!({"program_sha256": f["program"]["sha256"], "runs": 5, "refused": 5})
            },
            "refuses to start",
        ),
        (
            |f| f["refusing_runs"].as_object_mut().unwrap().clear(),
            "missing field",
        ),
        (|f| f["keys"][1]["id"] = json!("launch-a"), "all different"),
        (
            |f| f["keys"][1]["public"] = json!(PUBLIC[0]),
            "all different",
        ),
        (|f| f["keys"] = json!([f["keys"][0]]), "at least 2"),
        (|f| f["keys"][0]["id"] = json!("launch-test"), "test key"),
        (
            |f| f["keys"][1] = json!({"id": "", "public": ""}),
            "launch key \"\" isn't one",
        ),
        (|f| f["keys"][1]["public"] = json!("AAAA"), "isn't one"),
        (|f| f["keys"][1]["id"] = json!("Test-1"), "test key"),
        (
            |f| f["refusing_runs"]["program_sha256"] = json!("0".repeat(64)),
            "refuses to start",
        ),
        (
            |f| f["track"] = json!("stable/windows-x86_64"),
            "launch keys",
        ),
        (|f| f["keys"] = json!([]), "at least 2"),
        (|f| f["keys"][0]["public"] = json!(PUBLIC[2]), "launch keys"),
        (|f| f["keys"][0]["id"] = json!("launch-test-a"), "test key"),
        (|f| f["program"]["size"] = json!(1), "another medsim.exe"),
        (|f| f["commit"] = json!("abc"), "commit"),
        (|f| f["version"] = json!("0.3"), "version"),
        (|f| f["surprise"] = json!(1), "surprise"),
    ];
    for (change, why) in changes {
        world.describe(&folder, change);
        refused(why);
    }
    world.describe(&folder, |_| {});

    // Each kind of build has its own way out, and this is Development's.
    world.describe(&folder, |f| f["track"] = json!("stable/windows-x86_64"));
    let mut stable = table();
    stable.track = "stable/windows-x86_64".into();
    for (launch_keys, why) in [
        (Some(stable), "built for stable/windows-x86_64"),
        (None, "--launch-keys"),
    ] {
        let what = What::Package {
            folder: folder.clone(),
            launch_keys,
            min_hub_version: "0.2.0".into(),
        };
        let error = world.refusal(what, Some("0.3.0-aaaaaaa"));
        assert!(error.contains(why), "{error}");
    }
}

/// Whatever the product: `hub-publish` refuses it.
#[test]
fn a_build_that_says_who_made_it_is_refused() {
    let world = World::new("release-home");
    let folder = world.package('a', "x");
    let path = ["MZ C:", "Users", "annexample", "src", "main.rs"].join("\\");
    fs::write(folder.join("medsim.exe"), &path).unwrap();
    world.describe(&folder, |_| {});
    let error = world.refusal(from(&folder), Some("0.3.0-aaaaaaa"));
    assert!(error.contains("medsim.exe holds the path"), "{error}");
    assert!(!error.contains("annexample"), "{error}");
}

#[test]
fn the_keys_permission_warns_for_three_weeks_and_then_ends() {
    let world = World::new("release-lapse");
    let folder = world.package('a', "x");
    let warned = |days: u64| {
        world
            .run_at(from(&folder), None, NOW + days * DAY)
            .map(|_| world.said.borrow()[0].starts_with("WARNING"))
    };
    assert!(!warned(68).unwrap());
    assert!(warned(69).unwrap());
    assert!(warned(89).unwrap());
    let error = warned(90).unwrap_err().to_string();
    assert!(error.contains("permission ended on"), "{error}");
    assert!(error.contains("hub-keys authorise"), "{error}");
    assert!(warned(200).is_err());

    // No record outlasts the permission.
    let yes = Some("0.3.0-aaaaaaa");
    world.run_at(from(&folder), yes, NOW + 80 * DAY).unwrap();
    let record = fs::read(
        world
            .dir
            .join("out/releases/medsim/development/windows-x86_64/release.json"),
    );
    let record: Value = serde_json::from_slice(&record.unwrap()).unwrap();
    assert_eq!(record["expires_at"], json!(NOW + 90 * DAY));
}

#[test]
fn an_upload_that_stopped_is_finished_before_anything_else() {
    let world = World::new("release-finish");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    world.publish(&first, "0.3.0-aaaaaaa");
    let error = world.refusal(finish(), None);
    assert!(error.contains("nothing to finish"), "{error}");
    assert!(error.contains("0.3.0-aaaaaaa is the current"), "{error}");

    let record = "releases/medsim/development/windows-x86_64/history/";
    world.bucket.fault("PUT", record, Action::Status(503), 100);
    let stopped = world.run_at(from(&second), Some("0.3.0-bbbbbbb"), NOW);
    let error = stopped.unwrap_err().to_string();
    assert!(error.contains("--finish medsim"), "{error}");
    world.bucket.clear_faults();
    // The hub still gets the one before.
    assert_eq!(world.hub().0, "0.3.0-aaaaaaa");

    let error = world.refusal(again("0.3.0-aaaaaaa"), Some("0.3.0-aaaaaaa"));
    assert!(error.contains("--finish medsim"), "{error}");
    let opened = world.opened.get();
    let checked = world.run_at(finish(), None, NOW).unwrap();
    assert!(matches!(checked, Outcome::Checked(code) if code.starts_with("0.3.0-bbbbbbb@")));
    world.run_at(finish(), Some("0.3.0-bbbbbbb"), NOW).unwrap();
    assert_eq!(world.opened.get(), opened, "it is signed already");
    assert_eq!(world.hub().0, "0.3.0-bbbbbbb");
}

#[test]
fn the_folder_must_know_what_was_published() {
    let world = World::new("release-folder");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    world.publish(&first, "0.3.0-aaaaaaa");
    let error = world.refusal(from(&first), Some("0.3.0-aaaaaaa"));
    assert!(error.contains("--again 0.3.0-aaaaaaa"), "{error}");
    let error = world.refusal(again("0.3.0-ccccccc"), None);
    assert!(error.contains("0.3.0-aaaaaaa"), "{error}");

    let request = Request {
        what: from(&second),
        out: world.dir.join("another-out"),
        public: world.public.borrow().clone(),
        yes: Some("0.3.0-bbbbbbb".into()),
    };
    let error = world
        .run_request(&request, &|| NOW)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Use the folder it was published from"),
        "{error}"
    );
}

/// docs/keys.md, "After any change to the keys": the current build again,
/// under the new key's epoch.
#[test]
fn after_a_leak_the_current_build_is_signed_with_the_new_key() {
    let world = World::new("release-leak");
    let folder = world.package('a', "x");
    world.publish(&folder, "0.3.0-aaaaaaa");
    world.hub();

    world.replace_key();
    world
        .run_at(again("0.3.0-aaaaaaa"), Some("0.3.0-aaaaaaa"), NOW)
        .unwrap();
    let (id, position, _) = world.hub();
    assert_eq!((id.as_str(), position), ("0.3.0-aaaaaaa", at(4, 1)));
}

/// What was checked is what is signed, whatever happens in between.
#[test]
fn a_build_that_changes_after_its_check_is_never_signed() {
    for what in ["changed", "extra", "gone"] {
        let world = World::new("release-changed");
        let folder = world.package('a', "x");
        let data = folder.join("assets").join("baked").join("a.bin");
        let extra = folder.join("extra.bin");
        *world.meanwhile.borrow_mut() = Some(match what {
            "changed" => Box::new(move |_| fs::write(data, "y").unwrap()),
            "extra" => Box::new(move |_| fs::write(extra, "y").unwrap()),
            _ => Box::new(move |_| fs::remove_file(data).unwrap()),
        });
        let yes = Some("0.3.0-aaaaaaa");
        let error = world.run_at(from(&folder), yes, NOW).unwrap_err();
        assert!(error.to_string().contains("Nothing was signed"), "{error}");
        assert_eq!(world.signed(), 0);
        // Only the position that it took, which nobody gets again.
        let objects = world.bucket.objects();
        assert!(
            objects
                .keys()
                .all(|key| key.starts_with("locks/positions/")),
            "{what}"
        );
    }
}

#[test]
fn a_permission_that_ends_while_1password_waits_signs_nothing() {
    let world = World::new("release-waits");
    let folder = world.package('a', "x");
    let now = Rc::new(Cell::new(NOW + 90 * DAY - 3601));
    let later = now.clone();
    *world.meanwhile.borrow_mut() = Some(Box::new(move |_| later.set(NOW + 90 * DAY)));
    let request = Request {
        what: from(&folder),
        out: world.dir.join("out"),
        public: world.public.borrow().clone(),
        yes: Some("0.3.0-aaaaaaa".into()),
    };
    let error = world.run_request(&request, &|| now.get()).unwrap_err();
    assert!(error.to_string().contains("permission ended"), "{error}");
    assert_eq!(world.signed(), 0);
}

/// The old key's record can't be uploaded with the new keys.
#[test]
fn a_key_replaced_while_an_upload_waits_leaves_a_way_on() {
    for way in ["the same", "the one before"] {
        let world = World::new("release-stopped-leak");
        let (first, second) = (world.package('a', "x"), world.package('b', "y"));
        world.publish(&first, "0.3.0-aaaaaaa");
        world.stopped(&second, "0.3.0-bbbbbbb", "history/");
        world.replace_key();

        let error = world.refusal(finish(), Some("0.3.0-bbbbbbb"));
        assert!(error.contains("was replaced"), "{error}");
        let (what, id) = match way {
            "the same" => (from(&second), "0.3.0-bbbbbbb"),
            _ => (again("0.3.0-aaaaaaa"), "0.3.0-aaaaaaa"),
        };
        world.run_at(what, Some(id), NOW).unwrap();
        let said = world.said.borrow().join("\n");
        assert!(said.contains("It replaces 0.3.0-aaaaaaa"), "{said}");
        let (build, position, _) = world.hub();
        assert_eq!((build.as_str(), position), (id, at(4, 1)));
    }
}

/// The history is written first, and what it stopped before is the current
/// pair, which still names the build before.
#[test]
fn finishing_uploads_the_build_that_was_named() {
    let world = World::new("release-half-signed");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    world.publish(&first, "0.3.0-aaaaaaa");
    let pair = ["release.json", "release.sig"].map(|name| world.track().join(name));
    let before = pair.clone().map(|path| fs::read(path).unwrap());
    world.stopped(&second, "0.3.0-bbbbbbb", "history/");
    for (path, bytes) in pair.iter().zip(before) {
        fs::write(path, bytes).unwrap();
    }
    world.run_at(finish(), Some("0.3.0-bbbbbbb"), NOW).unwrap();
    let (build, position, _) = world.hub();
    assert_eq!((build.as_str(), position), ("0.3.0-bbbbbbb", at(3, 2)));
}

#[test]
fn a_position_the_bucket_has_is_never_signed_again() {
    let world = World::new("release-position");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    // Nothing is current yet, but the history has arrived.
    world.stopped(&first, "0.3.0-aaaaaaa", "release.");
    let request = Request {
        what: from(&second),
        out: world.dir.join("another-out"),
        public: world.public.borrow().clone(),
        yes: Some("0.3.0-bbbbbbb".into()),
    };
    let opened = world.opened.get();
    let error = world.run_request(&request, &|| NOW).unwrap_err();
    assert!(error.to_string().contains("epoch 3 sequence 1"), "{error}");
    assert_eq!(world.opened.get(), opened);

    // One that stopped between its two files left a signature alone.
    world.run_at(finish(), Some("0.3.0-aaaaaaa"), NOW).unwrap();
    fs::write(world.track().join("history/3-2.sig"), "half").unwrap();
    world.publish(&second, "0.3.0-bbbbbbb");
    assert_eq!(world.hub().1, at(3, 3));
}

#[test]
fn a_build_that_expired_before_its_upload_is_signed_again() {
    let world = World::new("release-expired");
    let folder = world.package('a', "x");
    world.stopped(&folder, "0.3.0-aaaaaaa", "history/");
    let yes = Some("0.3.0-aaaaaaa");
    let error = world.run_at(finish(), yes, NOW + 31 * DAY).unwrap_err();
    assert!(error.to_string().contains("it expired on"), "{error}");
    assert!(
        !world
            .bucket
            .objects()
            .keys()
            .any(|k| k.contains("release."))
    );
    world
        .run_at(again("0.3.0-aaaaaaa"), yes, NOW + 31 * DAY)
        .unwrap();
    let current = fs::read(world.track().join("release.json")).unwrap();
    let current: Value = serde_json::from_slice(&current).unwrap();
    assert_eq!(current["sequence"], json!(2));
}

/// Otherwise it would be signed, never uploaded, and in the way.
#[test]
fn a_build_that_isnt_all_here_any_more_is_not_signed_again() {
    for part in ["descriptors", "chunks"] {
        let world = World::new("release-missing");
        let (first, second) = (world.package('a', "x"), world.package('b', "y"));
        world.publish(&first, "0.3.0-aaaaaaa");
        let parts = world.dir.join("out").join(part);
        let before: BTreeSet<_> = common::tree(&parts).into_keys().collect();
        world.publish(&second, "0.3.0-bbbbbbb");
        let signed = world.signed();
        for name in &before {
            fs::remove_file(parts.join(name)).unwrap();
        }
        let error = world.refusal(again("0.3.0-aaaaaaa"), Some("0.3.0-aaaaaaa"));
        assert!(error.contains("isn't all in the publish folder"), "{error}");
        assert_eq!(world.signed(), signed);
        world.publish(&world.package('c', "z"), "0.3.0-ccccccc");

        // Nor is its upload finished, and it isn't in the way of the next.
        let before: BTreeSet<_> = common::tree(&parts).into_keys().collect();
        world.stopped(&world.package('d', "w"), "0.3.0-ddddddd", "history/");
        for name in common::tree(&parts).keys().filter(|n| !before.contains(*n)) {
            fs::remove_file(parts.join(name)).unwrap();
        }
        let error = world.refusal(finish(), Some("0.3.0-ddddddd"));
        assert!(error.contains("isn't all in the publish folder"), "{error}");
        world.publish(&world.package('e', "v"), "0.3.0-eeeeeee");
    }
}

/// Each record is verified with the key of its own epoch.
#[test]
fn a_changed_record_of_an_earlier_key_is_not_signed_again() {
    let world = World::new("release-forged");
    let folder = world.package('a', "x");
    world.publish(&folder, "0.3.0-aaaaaaa");
    world.publish(&world.package('b', "y"), "0.3.0-bbbbbbb");
    world.replace_key();
    let record = world.track().join("history/3-1.json");
    let text = fs::read_to_string(&record).unwrap();
    fs::write(&record, text.replace("0.3.0-aaaaaaa", "0.3.0-ddddddd")).unwrap();
    let error = world.refusal(again("0.3.0-ddddddd"), Some("0.3.0-ddddddd"));
    assert!(error.contains("isn't this record's signature"), "{error}");

    // Nor is one that whoever has the leaked key could have signed: it never
    // reached the bucket.
    let world = World::new("release-only-here");
    world.publish(&world.package('a', "x"), "0.3.0-aaaaaaa");
    world.stopped(&world.package('b', "y"), "0.3.0-bbbbbbb", "history/");
    world.replace_key();
    let error = world.refusal(again("0.3.0-bbbbbbb"), Some("0.3.0-bbbbbbb"));
    assert!(error.contains("only with a key that leaked"), "{error}");
}

/// The same version and commit, packaged again with other files.
#[test]
fn a_yes_is_to_the_package_that_was_checked() {
    let world = World::new("release-repackaged");
    let folder = world.package('a', "x");
    let done = world.run_at(from(&folder), None, NOW).unwrap();
    let Outcome::Checked(code) = done else {
        panic!("{done:?}");
    };
    world.package('a', "y");
    let error = world.refusal(from(&folder), Some(&code));
    assert!(error.contains("but this is 0.3.0-aaaaaaa@"), "{error}");
    world.package('a', "x");
    world.run_at(from(&folder), Some(&code), NOW).unwrap();
}

#[test]
fn no_position_is_signed_for_twice_whatever_the_folder() {
    let world = World::new("release-two-folders");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    // It stops before anything of the release itself has arrived.
    world
        .bucket
        .fault("PUT", "chunks/", Action::Status(503), 100);
    world
        .run_at(from(&first), Some("0.3.0-aaaaaaa"), NOW)
        .unwrap_err();
    world.bucket.clear_faults();
    let request = Request {
        what: from(&second),
        out: world.dir.join("another-out"),
        public: world.public.borrow().clone(),
        yes: Some("0.3.0-bbbbbbb".into()),
    };
    world.run_request(&request, &|| NOW).unwrap();
    assert_eq!(world.hub().1, at(3, 2));

    // Another takes the next one while 1Password is being opened.
    *world.meanwhile.borrow_mut() = Some(Box::new(|world| {
        let key = "locks/positions/medsim/development/windows-x86_64/3-3";
        world.bucket.insert(key, b"another");
    }));
    let request = Request {
        what: from(&world.package('c', "z")),
        yes: Some("0.3.0-ccccccc".into()),
        ..request
    };
    let error = world.run_request(&request, &|| NOW).unwrap_err();
    assert!(error.to_string().contains("meanwhile"), "{error}");
    // The answer to taking one can get lost.
    world
        .bucket
        .fault("PUT", "locks/positions/", Action::ApplyThenDrop, 1);
    world.run_request(&request, &|| NOW).unwrap();
    assert_eq!(world.hub().1, at(3, 4));
}

/// The clock moves on while a build is being uploaded.
#[test]
fn a_build_that_expires_during_its_upload_never_becomes_current() {
    let world = World::new("release-expires");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    world.publish(&first, "0.3.0-aaaaaaa");
    world.stopped(&second, "0.3.0-bbbbbbb", "history/");
    let end = NOW + 30 * DAY;
    for after in 1..4 {
        let reads = Cell::new(0);
        let clock = || {
            reads.set(reads.get() + 1);
            if reads.get() > after { end } else { end - 3601 }
        };
        let done = world.run_at(finish(), None, NOW).unwrap();
        let Outcome::Checked(code) = done else {
            panic!("{done:?}");
        };
        let request = Request {
            what: finish(),
            out: world.dir.join("out"),
            public: world.public.borrow().clone(),
            yes: Some(code),
        };
        world.bucket.clear_log();
        let error = world.run_request(&request, &clock).unwrap_err();
        assert!(error.to_string().contains("expired"), "{after}: {error}");
        // Known from the start, so nothing is uploaded for it.
        assert!(world.bucket.log().iter().all(|l| l.method != "PUT"));
    }

    // And once it is nearly all there.
    let clock = || {
        let record = "releases/medsim/development/windows-x86_64/history/3-2.json";
        if world.bucket.get(record).is_some() {
            end
        } else {
            end - 3601
        }
    };
    let Outcome::Checked(code) = world.run_at(finish(), None, NOW).unwrap() else {
        panic!("it was only asked to check");
    };
    let request = Request {
        what: finish(),
        out: world.dir.join("out"),
        public: world.public.borrow().clone(),
        yes: Some(code),
    };
    let error = world.run_request(&request, &clock).unwrap_err();
    assert!(error.to_string().contains("expired"), "{error}");
    assert_eq!(world.hub().0, "0.3.0-aaaaaaa");
}

/// Between the two files of the current pair, hubs can't install anything.
#[test]
fn a_build_that_expires_between_the_last_files_is_not_called_published() {
    let world = World::new("release-between");
    world.publish(&world.package('a', "x"), "0.3.0-aaaaaaa");
    let pair = ["sig", "json"]
        .map(|end| format!("releases/medsim/development/windows-x86_64/release.{end}"));
    let before = pair.clone().map(|key| world.bucket.get(&key));
    let end = NOW + 30 * DAY;
    let clock = || {
        if world.bucket.get(&pair[0]) == before[0] {
            NOW
        } else {
            end
        }
    };
    let request = world.request(from(&world.package('b', "y")), Some("0.3.0-bbbbbbb"));
    let error = world.run_request(&request, &clock).unwrap_err().to_string();
    assert!(error.contains("expired"), "{error}");
    assert!(!error.contains("--finish"), "{error}");
    assert_eq!(world.bucket.get(&pair[1]), before[1]);
    world
        .run_at(again("0.3.0-bbbbbbb"), Some("0.3.0-bbbbbbb"), end)
        .unwrap();
    assert_eq!(world.hub_at(end).0, "0.3.0-bbbbbbb");
}

/// So the one before isn't touched for a build with only minutes left.
#[test]
fn a_build_that_expires_within_the_hour_is_not_uploaded() {
    let world = World::new("release-last-hour");
    world.publish(&world.package('a', "x"), "0.3.0-aaaaaaa");
    world.stopped(&world.package('b', "y"), "0.3.0-bbbbbbb", "history/");
    world.bucket.clear_log();
    let late = NOW + 30 * DAY - 1800;
    let error = world.run_at(finish(), Some("0.3.0-bbbbbbb"), late);
    let error = error.unwrap_err().to_string();
    assert!(error.contains("expires within the hour"), "{error}");
    assert!(world.bucket.log().iter().all(|l| l.method != "PUT"));
    // One that can't be finished doesn't stand in the way either.
    let yes = Some("0.3.0-aaaaaaa");
    world.run_at(again("0.3.0-aaaaaaa"), yes, late).unwrap();
    assert_eq!(world.hub_at(late).0, "0.3.0-aaaaaaa");
}

/// Nothing is asked, taken or signed for what couldn't be uploaded, and the
/// answer is to renew the permission, whatever was asked for.
#[test]
fn nothing_is_published_in_the_permissions_last_hour() {
    let world = World::new("release-last-permission");
    let first = world.package('a', "x");
    let signed_late = NOW + 80 * DAY;
    let yes = Some("0.3.0-aaaaaaa");
    world.run_at(from(&first), yes, signed_late).unwrap();
    let (opened, objects) = (world.opened.get(), world.bucket.objects());
    for left in [3600, 1800, 1] {
        for what in [
            from(&world.package('b', "y")),
            again("0.3.0-aaaaaaa"),
            finish(),
        ] {
            let error = world.run_at(what, None, NOW + 90 * DAY - left).unwrap_err();
            let error = error.to_string();
            assert!(error.contains("permission ends within the hour"), "{error}");
            assert!(error.contains("hub-keys authorise"), "{error}");
        }
    }
    // The root's last hour, which a new permission can't get past.
    let public = Snapshot::read(&world.public.borrow()).unwrap();
    let error = world.run_at(from(&first), None, public.root().expires_at() - 1800);
    let error = error.unwrap_err().to_string();
    assert!(error.contains("root ends within the hour"), "{error}");
    assert!(error.contains("hub-keys renew"), "{error}");
    assert_eq!(world.opened.get(), opened);
    assert_eq!(world.bucket.objects(), objects);
}

/// The last file arrived, but the bucket's answer to that got lost.
#[test]
fn a_lost_last_answer_is_told_from_a_stopped_upload() {
    let world = World::new("release-lost-answer");
    world.publish(&world.package('a', "x"), "0.3.0-aaaaaaa");
    let current = "releases/medsim/development/windows-x86_64/release.json";
    world
        .bucket
        .fault("PUT", current, Action::ApplyThenDrop, 100);
    let second = from(&world.package('b', "y"));
    let error = world.run_at(second, Some("0.3.0-bbbbbbb"), NOW);
    let error = error.unwrap_err().to_string();
    assert!(error.contains("published already"), "{error}");
    world.bucket.clear_faults();
    let error = world.refusal(finish(), None);
    assert!(error.contains("0.3.0-bbbbbbb is the current"), "{error}");
    assert_eq!(world.hub().0, "0.3.0-bbbbbbb");
}

#[test]
fn nothing_is_signed_once_the_permission_ended_while_the_position_was_taken() {
    let world = World::new("release-slow-bucket");
    let position = "locks/positions/medsim/development/windows-x86_64/3-1";
    let clock = || {
        if world.bucket.get(position).is_some() {
            NOW + 90 * DAY
        } else {
            NOW
        }
    };
    let request = world.request(from(&world.package('a', "x")), Some("0.3.0-aaaaaaa"));
    let error = world.run_request(&request, &clock).unwrap_err();
    assert!(error.to_string().contains("permission ended"), "{error}");
    assert_eq!(world.signed(), 0);
}

/// Two people publish from two folders at once, and the first has signed when
/// the second begins. One of the folders must be able to go on.
#[test]
fn two_folders_at_once_leave_one_that_works() {
    let world = World::new("release-overlap");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    let other = Request {
        out: world.dir.join("another-out"),
        ..world.request(from(&second), Some("0.3.0-bbbbbbb"))
    };
    let signed = world.track().join("history/3-1.json");
    let begun = Cell::new(false);
    let clock = || {
        if signed.exists() && !begun.replace(true) {
            let current = "releases/medsim/development/windows-x86_64/release.";
            world.bucket.fault("PUT", current, Action::Status(503), 100);
            world.run_request(&other, &|| NOW).unwrap_err();
            world.bucket.clear_faults();
        }
        NOW
    };
    let request = world.request(from(&first), Some("0.3.0-aaaaaaa"));
    let error = world.run_request(&request, &clock).unwrap_err().to_string();
    assert!(error.contains("another folder"), "{error}");
    assert!(!error.contains("--finish"), "{error}");
    assert!(begun.get());

    let what = finish();
    world
        .run_request(
            &Request {
                what,
                ..other.clone()
            },
            &|| NOW,
        )
        .unwrap();
    assert_eq!(world.hub().0, "0.3.0-bbbbbbb");
    let what = from(&world.package('c', "z"));
    let yes = Some("0.3.0-ccccccc".into());
    world
        .run_request(&Request { what, yes, ..other }, &|| NOW)
        .unwrap();
    assert_eq!(world.hub().0, "0.3.0-ccccccc");
}

/// Where the fake bucket says it is.
const PLACE: (&str, &str) = ("https://one.example", "builds");

/// The fake bucket at another address or under another name.
struct Named(S3Store, (&'static str, &'static str));

impl ObjectStore for Named {
    fn bucket(&self) -> &str {
        self.1.1
    }
    fn endpoint(&self) -> &str {
        self.1.0
    }
    fn head(&self, key: &str) -> Result<Option<ObjectInfo>, StoreError> {
        self.0.head(key)
    }
    fn get(&self, key: &str, limit: u64) -> Result<Option<Vec<u8>>, StoreError> {
        self.0.get(key, limit)
    }
    fn put(&self, key: &str, body: &[u8], condition: &Condition) -> Result<Put, StoreError> {
        self.0.put(key, body, condition)
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>, StoreError> {
        self.0.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.0.delete(key)
    }
}

/// Everything a yes depends on is in its code.
#[test]
fn a_yes_is_to_one_publish() {
    let world = World::new("release-one-yes");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    let code = |what: &What| {
        let done = world.run_once(&world.request(what.clone(), None), &|| NOW);
        let Outcome::Checked(code) = done.unwrap() else {
            panic!("it was only asked to check");
        };
        code
    };
    let refused = |what: What, yes: &str| {
        let request = world.request(what, Some(yes));
        let error = world.run_once(&request, &|| NOW).unwrap_err();
        assert!(error.to_string().contains("--yes names"), "{error}");
    };
    // Another oldest hub.
    let yes = code(&from(&first));
    let What::Package {
        folder,
        launch_keys,
        ..
    } = from(&first)
    else {
        unreachable!()
    };
    refused(
        What::Package {
            folder,
            launch_keys,
            min_hub_version: "99.0.0".into(),
        },
        &yes,
    );
    // Another bucket, or one of that name somewhere else.
    for place in [(PLACE.0, "another"), ("https://two.example", PLACE.1)] {
        world.place.set(place);
        refused(from(&first), &yes);
    }
    world.place.set(PLACE);
    world.publish(&first, "0.3.0-aaaaaaa");

    // To finish an upload, and then to publish the same build again.
    world.stopped(&second, "0.3.0-bbbbbbb", "history/");
    let finishing = code(&finish());
    let request = world.request(finish(), Some(&finishing));
    world.run_once(&request, &|| NOW).unwrap();
    refused(again("0.3.0-bbbbbbb"), &finishing);

    // To replace another build than the one players have by then.
    let third = from(&world.package('c', "z"));
    let yes = code(&third);
    world.publish(&world.package('d', "w"), "0.3.0-ddddddd");
    refused(third, &yes);

    // Each publish again needs its own, of the same build too.
    let again_first = again("0.3.0-aaaaaaa");
    let yes = code(&again_first);
    let request = world.request(again_first.clone(), Some(&yes));
    world.run_once(&request, &|| NOW).unwrap();
    refused(again_first, &yes);
}

// ---- A stop at every write ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    Nothing,
    KeyReplaced,
    LastHour,
    Expired,
}

/// Where publishing the second build stopped.
#[derive(Clone, Debug)]
enum Stop {
    /// Before this object was written to the bucket.
    Bucket(String),
    /// On this PC, with nothing uploaded, after writing: the history's
    /// signature, its record too, and the current signature too.
    Here(usize),
}

/// The objects that publishing a second build writes, in order. With
/// `new_key`, it is the first one after the key was replaced, so the new root
/// and permission are among them.
fn written(new_key: bool) -> Vec<String> {
    let world = World::new("release-writes");
    world.publish(&world.package('a', "x"), "0.3.0-aaaaaaa");
    if new_key {
        world.replace_key();
    }
    world.bucket.clear_log();
    world.publish(&world.package('b', "y"), "0.3.0-bbbbbbb");
    let log = world.bucket.log();
    let puts = log.iter().filter(|l| l.method == "PUT");
    let keys: Vec<String> = puts.map(|l| l.key.clone()).collect();
    assert!(keys.len() > 8, "{keys:?}");
    for of_keys in [
        "roots/2.sig",
        "roots/2.json",
        "key-auth.json",
        "key-auth.sig",
    ] {
        let written = keys.iter().any(|k| k.ends_with(of_keys));
        assert_eq!(written, new_key, "{of_keys}: {keys:?}");
    }
    // A root without its signature would stop every hub.
    let root = |end: &str| keys.iter().position(|k| *k == format!("roots/2.{end}"));
    assert!(!new_key || root("sig") < root("json"), "{keys:?}");
    keys
}

/// However publishing the second build stopped, and whatever came after, that
/// build or the one before can be published, by what the command itself says.
fn recovers(new_key: bool, then: Then) {
    let stops = written(new_key)
        .into_iter()
        .map(Stop::Bucket)
        .chain((1..4).map(Stop::Here));
    // Each mostly waits for the uploader to try again.
    std::thread::scope(|scope| {
        for stop in stops {
            for way in ["the same", "the one before"] {
                let stop = stop.clone();
                scope.spawn(move || recovers_from(stop, new_key, then, way));
            }
        }
    });
}

fn recovers_from(stop: Stop, new_key: bool, then: Then, way: &str) {
    let label = format!("{stop:?}, new key {new_key}, {then:?}, {way}");
    let world = World::new("release-stop");
    let (first, second) = (world.package('a', "x"), world.package('b', "y"));
    world.publish(&first, "0.3.0-aaaaaaa");
    if new_key {
        world.replace_key();
    }
    let track = world.track();
    let files = ["release.sig", "release.json"].map(|name| track.join(name));
    let before = files.clone().map(|path| fs::read(path).unwrap());
    let key = match &stop {
        Stop::Bucket(key) => key,
        Stop::Here(_) => "locks/hub-publish.lock",
    };
    world.bucket.fault("PUT", key, Action::Status(503), 100);
    let yes = Some("0.3.0-bbbbbbb");
    world.run_at(from(&second), yes, NOW).expect_err(&label);
    world.bucket.clear_faults();
    // Installs and updates go on with the build before, except in two cases:
    // hubs know that its key was replaced, or the current pair is half written.
    let has = |key: &str| world.bucket.get(key).is_some();
    let half = matches!(&stop, Stop::Bucket(key) if key.ends_with("/release.json"));
    let now = world.try_hub_at(NOW).map(|(build, ..)| build);
    if half || has("roots/2.json") {
        now.expect_err(&label);
    } else {
        assert_eq!(now.as_deref(), Ok("0.3.0-aaaaaaa"), "{label}");
    }
    if let Stop::Here(written) = stop {
        if written < 2 {
            let record = if new_key { "4-1.json" } else { "3-2.json" };
            fs::remove_file(track.join("history").join(record)).unwrap();
        }
        for (path, bytes) in files.iter().zip(before).skip(written.saturating_sub(2)) {
            fs::write(path, bytes).unwrap();
        }
    }

    let now = match then {
        Then::LastHour => NOW + 30 * DAY - 1800,
        Then::Expired => NOW + 31 * DAY,
        _ => NOW,
    };
    if then == Then::KeyReplaced {
        world.replace_key();
    }
    let finished = world.run_at(finish(), yes, now);
    let id = match (way, &finished) {
        (_, Ok(_)) => "0.3.0-bbbbbbb",
        ("the same", Err(_)) => {
            match world.run_at(from(&second), yes, now) {
                // All of it had reached the bucket.
                Err(e) if e.to_string().contains("use --again 0.3.0-bbbbbbb") => {
                    world.run_at(again("0.3.0-bbbbbbb"), yes, now)
                }
                done => done,
            }
            .expect(&label);
            "0.3.0-bbbbbbb"
        }
        (_, Err(_)) => {
            let yes = Some("0.3.0-aaaaaaa");
            world
                .run_at(again("0.3.0-aaaaaaa"), yes, now)
                .expect(&label);
            "0.3.0-aaaaaaa"
        }
    };
    assert!(then == Then::Nothing || finished.is_err(), "{label}");
    assert_eq!(world.hub_at(now).0, id, "{label}");
    // And nothing is left in the way of the next one.
    let third = world.package('c', "z");
    world
        .run_at(from(&third), Some("0.3.0-ccccccc"), now)
        .expect(&label);
    assert_eq!(world.hub_at(now).0, "0.3.0-ccccccc", "{label}");
}

#[test]
fn every_stop_can_be_recovered_from() {
    recovers(false, Then::Nothing);
}

#[test]
fn every_stop_can_be_recovered_from_with_a_new_key() {
    recovers(false, Then::KeyReplaced);
}

#[test]
fn every_stop_can_be_recovered_from_in_its_last_hour() {
    recovers(false, Then::LastHour);
}

#[test]
fn every_stop_can_be_recovered_from_after_it_expired() {
    recovers(false, Then::Expired);
}

#[test]
fn every_stop_after_a_new_key_can_be_recovered_from() {
    recovers(true, Then::Nothing);
}

#[test]
fn every_stop_after_a_new_key_can_be_recovered_from_in_its_last_hour() {
    recovers(true, Then::LastHour);
}
