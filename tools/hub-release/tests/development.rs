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

struct World {
    dir: TempDir,
    keys: Memory,
    /// How often 1Password was opened.
    opened: Cell<usize>,
    bucket: FakeS3,
    public: RefCell<PathBuf>,
    said: RefCell<Vec<String>>,
    floor: Floor,
}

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

fn launch_keys() -> Value {
    json!([{"id": "launch-a", "public": "AAAA"}, {"id": "launch-b", "public": "BBBB"}])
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
            bucket: FakeS3::start(),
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
            "refusing_runs": {"program_sha256": sha256(&program), "runs": 3, "refused": 3},
        });
        change(&mut facts);
        fs::write(folder.with_file_name(format!("{name}.files.txt")), list).unwrap();
        fs::write(
            folder.with_file_name(format!("{name}.build.json")),
            facts.to_string(),
        )
        .unwrap();
    }

    fn run_at(&self, what: What, yes: Option<&str>, now: u64) -> Result<Outcome, Error> {
        let request = Request {
            what,
            out: self.dir.join("out"),
            public: self.public.borrow().clone(),
            yes: yes.map(str::to_owned),
            now,
        };
        self.run_request(&request)
    }

    fn run_request(&self, request: &Request) -> Result<Outcome, Error> {
        let keys = || -> Result<Box<dyn KeyStore>, hub_keys::Error> {
            self.opened.set(self.opened.get() + 1);
            Ok(Box::new(self.keys.clone()))
        };
        let usage = Usage {
            measured_at: request.now,
            storage_bytes: 0,
            class_a_this_month: 0,
            class_b_this_month: 0,
            kv_reads_today: 0,
        };
        let services = Services {
            store: &self.bucket.store(),
            usage: &usage,
            keys: &keys,
        };
        self.said.borrow_mut().clear();
        development::run(request, &services, &mut |line| {
            self.said.borrow_mut().push(line);
        })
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
    fn hub(&self) -> (String, Position, BTreeMap<String, Vec<u8>>) {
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
            let evidence = fetch_evidence(&source, &track, &options).await.unwrap();
            let embedded = fs::read(self.public.borrow().join(EMBEDDED_JSON)).unwrap();
            let accepted = Trust::new(Embedded::parse(&embedded).unwrap(), &self.floor)
                .accept(&track, &evidence, NOW + 60)
                .unwrap();
            let staging = service.join("staging");
            let staged = stage(Arc::new(source), &accepted, &staging, &options, None);
            let files = common::tree(staged.await.unwrap().build_root());
            let record = accepted.record();
            (record.build_id().to_string(), record.position(), files)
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
    assert!(matches!(done, Outcome::Checked(id) if id == "0.3.0-aaaaaaa"));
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
    let changes: [(Change, &str); 11] = [
        (|f| f["refusing_runs"] = Value::Null, "refuses to start"),
        (
            |f| f["refusing_runs"]["refused"] = json!(2),
            "refuses to start",
        ),
        (
            |f| f["refusing_runs"]["program_sha256"] = json!("0".repeat(64)),
            "refuses to start",
        ),
        (
            |f| f["track"] = json!("stable/windows-x86_64"),
            "launch keys",
        ),
        (|f| f["keys"] = json!([]), "launch keys"),
        (|f| f["keys"][0]["public"] = json!("CCCC"), "launch keys"),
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
    let yes = Some("0.3.0-aaaaaaa");
    let error = world.run_at(from(&folder), yes, NOW).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("medsim.exe holds the path"), "{error}");
    assert!(!error.contains("annexample"), "{error}");
    assert!(world.bucket.objects().is_empty());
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
    assert!(!warned(69).unwrap());
    assert!(warned(70).unwrap());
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
    assert!(matches!(checked, Outcome::Checked(id) if id == "0.3.0-bbbbbbb"));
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
        now: NOW,
    };
    let error = world.run_request(&request).unwrap_err().to_string();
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

    let change = Change {
        replace: BTreeSet::from([Role::Development]),
        why: Why::Leaked,
        version: Some(2),
        valid_days: None,
    };
    let from = Snapshot::read(&world.public.borrow()).unwrap();
    let public = world.dir.join("after-leak");
    change
        .apply(from, &world.keys, NOW, &mut |_| {})
        .and_then(|next| next.write(&public))
        .unwrap();
    // A hub released before the leak: it learns the new root by itself.
    let embedded = fs::read(world.public.borrow().join(EMBEDDED_JSON)).unwrap();
    *world.public.borrow_mut() = public;
    world
        .run_at(again("0.3.0-aaaaaaa"), Some("0.3.0-aaaaaaa"), NOW)
        .unwrap();
    fs::write(world.public.borrow().join(EMBEDDED_JSON), embedded).unwrap();
    let (id, position, _) = world.hub();
    assert_eq!((id.as_str(), position), ("0.3.0-aaaaaaa", at(4, 1)));
}
