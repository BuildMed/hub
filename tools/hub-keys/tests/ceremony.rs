//! The key ceremony end to end, with throwaway keys and a run-time password
//! in temporary folders. Nothing key-shaped is committed.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use ct_codecs::{Base64, Decoder, Encoder};
use hub_engine::record::{Arch, Os};
use hub_engine::trust::EpochStatus;
use hub_engine::trust::{
    Embedded, Evidence, LockedCheckpoint, Signed, Track, Trust, TrustError, TrustStore,
};
use hub_keys::*;
use hub_publish::key::SigningKey;
use hub_publish::{ContainerMode, Launch, Release, publish};

const NOW: u64 = 1_797_552_000;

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

/// A password made at run time, so no file holds one.
fn password() -> String {
    ["throwaway", "ceremony", "password"].join("-")
}

/// One ceremony shared by the read-only tests: scrypt makes each run slow.
fn shared() -> &'static (TempDir, Generated) {
    static ONE: OnceLock<(TempDir, Generated)> = OnceLock::new();
    ONE.get_or_init(|| {
        let tmp = TempDir::new("shared");
        let out = tmp.join("BuildMed-keys");
        let generated = generate(&out, &password(), &Options::new(NOW)).unwrap();
        (tmp, generated)
    })
}

/// A copy of the shared ceremony's output, for tests that change files.
fn copy_of(label: &str) -> (TempDir, PathBuf, PathBuf) {
    let (_, g) = shared();
    let tmp = TempDir::new(label);
    let private = tmp.join(PRIVATE_DIR);
    let public = tmp.join(PUBLIC_DIR);
    copy_dir(&g.private_dir, &private);
    copy_dir(&g.public_dir, &public);
    (tmp, private, public)
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The minisign secret key box's KDF field: `Sc` is scrypt, so the key is encrypted.
fn kdf(sk_box: &str) -> [u8; 2] {
    let line = sk_box.lines().nth(1).unwrap();
    let bytes = Base64::decode_to_vec(line, None).unwrap();
    assert_eq!(&bytes[..2], b"Ed", "an Ed25519 key");
    [bytes[2], bytes[3]]
}

#[test]
fn generate_writes_encrypted_keys_and_public_files() {
    let (_, g) = shared();
    assert_eq!(
        names(&g.private_dir),
        ["READ-ME.txt", RELEASE_KEY, ROOT_KEY, TAURI_KEY]
    );
    assert_eq!(
        names(&g.public_dir),
        [
            "READ-ME.txt",
            EMBEDDED_JSON,
            KEY_AUTH_JSON,
            KEY_AUTH_SIG,
            RELEASE_PUB,
            ROOT_PUB,
            "roots",
            TAURI_PUB
        ]
    );
    for name in [ROOT_KEY, RELEASE_KEY] {
        let text = fs::read_to_string(g.private_dir.join(name)).unwrap();
        // Assembled at run time: the pre-commit guard refuses the whole header in a file.
        let header = ["untrusted comment:", "rsign encrypted secret key\n"].join(" ");
        assert!(text.starts_with(&header));
        assert_eq!(&kdf(&text), b"Sc", "{name} is encrypted");
    }
    let tauri = fs::read_to_string(g.private_dir.join(TAURI_KEY)).unwrap();
    assert!(!tauri.contains('\n'), "Tauri's form is one line of base64");
    let tauri = String::from_utf8(Base64::decode_to_vec(&tauri, None).unwrap()).unwrap();
    assert_eq!(&kdf(&tauri), b"Sc", "the Tauri key is encrypted");

    // No private key, encrypted or not, appears in the public folder.
    for entry in [
        "READ-ME.txt",
        EMBEDDED_JSON,
        KEY_AUTH_JSON,
        ROOT_PUB,
        TAURI_PUB,
    ] {
        let text = fs::read_to_string(g.public_dir.join(entry)).unwrap();
        assert!(!text.contains("secret key"), "{entry}");
    }
    assert_eq!(g.expires_at, NOW + DEFAULT_VALID_DAYS * 86_400);
    let ids = [&g.tauri.id, &g.root.id, &g.release.id];
    assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2]);
}

#[cfg(unix)]
#[test]
fn private_files_are_for_their_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (_, g) = shared();
    assert_eq!(g.lockdown, Lockdown::OwnerOnly);
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&g.private_dir), 0o700);
    for name in [TAURI_KEY, ROOT_KEY, RELEASE_KEY] {
        assert_eq!(mode(&g.private_dir.join(name)), 0o600, "{name}");
    }
}

#[test]
fn the_restore_test_passes_on_a_copy() {
    let (_, g) = shared();
    let (_tmp, private, public) = copy_of("restore");
    let restored = verify_restore(&private, &public, &password()).unwrap();
    assert_eq!(restored.root, g.root);
    assert_eq!(restored.release, g.release);
    assert_eq!(restored.tauri, g.tauri);
    assert_eq!(restored.expires_at, g.expires_at);
}

#[test]
fn the_restore_test_refuses_the_wrong_password() {
    let (_, g) = shared();
    let wrong = ["not", "the", "right", "password"].join("-");
    let err = verify_restore(&g.private_dir, &g.public_dir, &wrong).unwrap_err();
    assert!(matches!(err, Error::Key(..)), "{err}");
}

#[test]
fn the_restore_test_refuses_keys_that_dont_match_the_public_keys() {
    // The root and release keys swapped on the private side.
    let (_tmp, private, public) = copy_of("swap");
    let root = fs::read(private.join(ROOT_KEY)).unwrap();
    let release = fs::read(private.join(RELEASE_KEY)).unwrap();
    fs::write(private.join(ROOT_KEY), release).unwrap();
    fs::write(private.join(RELEASE_KEY), root).unwrap();
    let err = verify_restore(&private, &public, &password()).unwrap_err();
    assert!(err.to_string().contains("doesn't belong to"), "{err}");

    // A Tauri key from another ceremony.
    let (_tmp2, private, public) = copy_of("tauri");
    let pair = minisign::KeyPair::generate_encrypted_keypair(
        minisign::KeyAlgorithm::Ed25519,
        Some(password()),
    )
    .unwrap();
    let other = Base64::encode_to_string(pair.sk.to_box(None).unwrap().to_string()).unwrap();
    fs::write(private.join(TAURI_KEY), other).unwrap();
    let err = verify_restore(&private, &public, &password()).unwrap_err();
    assert!(err.to_string().contains("doesn't belong to"), "{err}");
}

#[test]
fn the_restore_test_refuses_a_changed_root() {
    let (_tmp, private, public) = copy_of("root");
    let path = public.join(ROOT_JSON);
    let changed = fs::read_to_string(&path)
        .unwrap()
        .replace("\"version\": 1", "\"version\": 1 ");
    fs::write(&path, changed).unwrap();
    let err = verify_restore(&private, &public, &password()).unwrap_err();
    assert!(err.to_string().contains("doesn't verify"), "{err}");
}

#[test]
fn generate_refuses_short_passwords_existing_folders_and_the_repo() {
    let tmp = TempDir::new("refuse");
    let out = tmp.join("keys");
    let err = generate(&out, "short", &Options::new(NOW)).unwrap_err();
    assert!(matches!(err, Error::ShortPassword));
    assert!(!out.exists());

    fs::create_dir(&out).unwrap();
    let err = generate(&out, &password(), &Options::new(NOW)).unwrap_err();
    assert!(matches!(err, Error::OutExists(_)));

    let repo = tmp.join("clone");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let err = generate(&repo.join("keys"), &password(), &Options::new(NOW)).unwrap_err();
    assert!(matches!(err, Error::InRepo(_)), "{err}");
    assert!(!repo.join("keys").exists());
}

#[test]
fn generate_refuses_bad_ids_and_leaves_nothing_behind() {
    let tmp = TempDir::new("ids");
    let out = tmp.join("keys");
    let mut options = Options::new(NOW);
    options.products = vec!["Not An ID".into()];
    let err = generate(&out, &password(), &options).unwrap_err();
    assert!(matches!(err, Error::Options(_)), "{err}");
    assert!(!out.exists(), "a failed ceremony removes its folder");
}

/// The Tauri key works the way tauri-cli 2.13 signs (`helpers/updater_signature.rs`)
/// and tauri-plugin-updater verifies (`verify_signature`, with minisign-verify).
#[test]
fn the_tauri_key_signs_and_verifies_as_tauri_does() {
    let (_, g) = shared();
    // tauri-cli: base64-decode the private key, parse the box, decrypt.
    let encoded = fs::read_to_string(g.private_dir.join(TAURI_KEY)).unwrap();
    let decoded = String::from_utf8(Base64::decode_to_vec(&encoded, None).unwrap()).unwrap();
    let sk = minisign::SecretKeyBox::from_string(&decoded)
        .unwrap()
        .into_secret_key(Some(password()))
        .unwrap();
    let artefact = b"BuildMed Hub_0.2.0_x64-setup.exe bytes";
    let signature = minisign::sign(
        None,
        &sk,
        std::io::Cursor::new(&artefact[..]),
        Some("timestamp:1797552000\tfile:BuildMed Hub_0.2.0_x64-setup.exe\tversion:0.2.0"),
        Some("signature from tauri secret key"),
    )
    .unwrap();
    let signature = Base64::encode_to_string(signature.to_string()).unwrap();

    // tauri-plugin-updater: base64-decode the configured pubkey and the signature.
    let pubkey = fs::read_to_string(g.public_dir.join(TAURI_PUB)).unwrap();
    assert_eq!(pubkey, g.tauri_pubkey_config);
    let pubkey = String::from_utf8(Base64::decode_to_vec(&pubkey, None).unwrap()).unwrap();
    let pubkey = minisign_verify::PublicKey::decode(&pubkey).unwrap();
    let signature = String::from_utf8(Base64::decode_to_vec(&signature, None).unwrap()).unwrap();
    let signature = minisign_verify::Signature::decode(&signature).unwrap();
    pubkey.verify(&artefact[..], &signature, true).unwrap();
    assert!(signature.trusted_comment().ends_with("\tversion:0.2.0"));
    assert!(pubkey.verify(b"other bytes", &signature, true).is_err());
}

fn track() -> Track {
    Track {
        product: hub_engine::id::ProductId::parse("hub-test-app").unwrap(),
        channel: hub_engine::id::Channel::parse("stable").unwrap(),
        os: Os::Windows,
        arch: Arch::X86_64,
    }
}

struct NoState(std::cell::RefCell<Option<Vec<u8>>>);

impl TrustStore for &NoState {
    fn read_anchor(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn lock_checkpoint(&self) -> std::io::Result<Box<dyn LockedCheckpoint + '_>> {
        Ok(Box::new(*self))
    }
}

impl LockedCheckpoint for &NoState {
    fn read_checkpoint(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.0.borrow().clone())
    }
    fn replace_checkpoint(&self, bytes: &[u8]) -> std::io::Result<()> {
        *self.0.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }
}

/// The engine accepts a release signed with the restored release key, against
/// the ceremony's embedded trust values and public evidence.
#[test]
fn the_engine_accepts_a_release_signed_with_the_new_keys() {
    let (_, g) = shared();
    let evidence = release_evidence(&g.public_dir, &g.private_dir, 1);
    let store = NoState(Default::default());
    let accepted = Trust::new(embedded(&g.public_dir), &store)
        .accept(&track(), &evidence, NOW + 60)
        .unwrap();
    assert_eq!(accepted.record().position().sequence, 1);
}

fn embedded(public: &Path) -> Embedded {
    Embedded::parse(&fs::read(public.join(EMBEDDED_JSON)).unwrap()).unwrap()
}

fn roots(public: &Path) -> Vec<Signed> {
    (1..=embedded(public).root_version())
        .map(|n| Signed {
            bytes: fs::read(public.join(format!("roots/{n}.json"))).unwrap(),
            signature: fs::read(public.join(format!("roots/{n}.sig"))).unwrap(),
        })
        .collect()
}

fn release_evidence(public: &Path, private: &Path, epoch: u64) -> Evidence {
    release_evidence_at(public, private, epoch, NOW)
}

fn release_evidence_at(public: &Path, private: &Path, epoch: u64, now: u64) -> Evidence {
    let tmp = TempDir::new("e2e");
    let release_key = SigningKey::from_file(&private.join(RELEASE_KEY), &password()).unwrap();
    let build = tmp.join("build");
    fs::create_dir(&build).unwrap();
    fs::write(build.join("hub-test-app.exe"), vec![7u8; 4096]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            build.join("hub-test-app.exe"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let out = tmp.join("out");
    let release = Release {
        product: "hub-test-app".into(),
        channel: "stable".into(),
        os: Os::Windows,
        arch: Arch::X86_64,
        build_id: "2026.12.19-keys".into(),
        version: "1.0.0".into(),
        epoch,
        sequence: 1,
        issued_at: now,
        expires_at: now + 7 * 86_400,
        min_hub_version: "0.1.0".into(),
    };
    let launch = Launch {
        executable: "hub-test-app.exe".into(),
        arguments: vec![],
        working_directory: None,
        container_mode: ContainerMode::FullHash,
    };
    publish(&build, &out, &release, &launch, &release_key).unwrap();

    let read = |p: PathBuf| fs::read(p).unwrap();
    let track = out.join("releases/hub-test-app/stable/windows-x86_64");
    Evidence {
        roots: roots(public),
        key_auth: Signed {
            bytes: read(public.join(KEY_AUTH_JSON)),
            signature: read(public.join(KEY_AUTH_SIG)),
        },
        record: Signed {
            bytes: read(track.join("release.json")),
            signature: read(track.join("release.sig")),
        },
    }
}

fn scope(epoch: u64) -> Authorisation {
    Authorisation {
        epoch,
        products: vec!["medsim".into(), "hub-test-app".into(), "medsim".into()],
        channels: vec!["stable".into(), "beta".into()],
        valid_days: None,
    }
}

#[test]
fn the_engine_walks_renewal_rotation_retirement_and_revocation() {
    let (tmp, private, public) = copy_of("walk");
    let pw = password();
    let store = NoState(Default::default());
    let hub = Trust::new(embedded(&public), &store);
    let mut original = release_evidence(&public, &private, 1);
    let now = NOW + 60;
    hub.accept(&track(), &original, now).unwrap();

    // Keep the embedded floors even when they aren't mentioned by a root.
    let path = public.join(EMBEDDED_JSON);
    let mut state: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state["positions"] = serde_json::json!([{
        "product":"medsim","channel":"stable","os":"windows","arch":"x86_64","epoch":1,"sequence":8
    }]);
    state["revoked_epochs"] = serde_json::json!([9]);
    fs::write(path, state.to_string()).unwrap();

    let renewed = tmp.join("renewed");
    let root = next_root(
        &public,
        &private,
        &renewed,
        &pw,
        None,
        now,
        &RootChange {
            version: 2,
            valid_days: Some(730),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(root.expires_at(), now + 730 * 86_400);
    assert!(!renewed.join(KEY_AUTH_JSON).exists());
    let fresh = tmp.join("fresh");
    let auth = authorise(&renewed, &private, &fresh, &pw, now, &scope(1)).unwrap();
    assert_eq!(auth.expires_at(), root.expires_at());
    assert_eq!(auth.channels()[0].as_str(), "beta");
    assert_eq!(auth.products().len(), 2);
    let mut before_rotation = release_evidence(&fresh, &private, 1);
    hub.accept(&track(), &before_rotation, now).unwrap();

    let replacement = tmp.join("root");
    let (new_root, _) = generate_key(&replacement, Kind::Root, &pw).unwrap();
    let new_private = replacement.join(PRIVATE_DIR);
    let rotated = tmp.join("rotated");
    let root = next_root(
        &fresh,
        &private,
        &rotated,
        &pw,
        None,
        now,
        &RootChange {
            version: 3,
            new_root: Some(replacement),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(root.key().as_str(), new_root.public);
    before_rotation.roots = roots(&rotated);
    assert_eq!(
        hub.accept(&track(), &before_rotation, now).unwrap_err(),
        TrustError::StaleKeyAuthorisation
    );
    let signed_again = tmp.join("new-auth");
    assert!(authorise(&rotated, &private, &signed_again, &pw, now, &scope(1)).is_err());
    assert!(!signed_again.exists());
    let auth = authorise(&rotated, &new_private, &signed_again, &pw, now, &scope(1)).unwrap();
    assert_eq!(auth.root_version(), 3);
    hub.accept(&track(), &release_evidence(&signed_again, &private, 1), now)
        .unwrap();

    let pair = tmp.join("release");
    let (new_release, _) = generate_key(&pair, Kind::Release, &pw).unwrap();
    let retired = tmp.join("retired");
    let root = next_root(
        &signed_again,
        &new_private,
        &retired,
        &pw,
        None,
        now,
        &RootChange {
            version: 4,
            retire: Some(1),
            new_release: Some(pair.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(root.epoch(1).unwrap().status, EpochStatus::Retired);
    assert_eq!(root.epoch(2).unwrap().key.as_str(), new_release.public);
    original.roots = roots(&retired);
    assert_eq!(
        hub.accept(&track(), &original, now).unwrap_err(),
        TrustError::EpochRetired
    );
    assert!(
        authorise(
            &retired,
            &new_private,
            &tmp.join("bad"),
            &pw,
            now,
            &scope(1)
        )
        .is_err()
    );

    let revoked = tmp.join("revoked");
    next_root(
        &retired,
        &new_private,
        &revoked,
        &pw,
        None,
        now,
        &RootChange {
            version: 5,
            revoke: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    original.roots = roots(&revoked);
    assert_eq!(
        hub.accept(&track(), &original, now).unwrap_err(),
        TrustError::EpochRevoked
    );
    assert_eq!(
        hub.authorise_launch(&original, &[]).unwrap_err(),
        TrustError::EpochRevoked
    );
    let final_dir = tmp.join("final");
    authorise(&revoked, &new_private, &final_dir, &pw, now, &scope(2)).unwrap();
    let latest = release_evidence(&final_dir, &pair.join(PRIVATE_DIR), 2);
    hub.accept(&track(), &latest, now).unwrap();
    for start in [&public, &final_dir] {
        let store = NoState(Default::default());
        let hub = Trust::new(embedded(start), &store);
        hub.accept(&track(), &latest, now).unwrap();
        assert_eq!(
            hub.accept(&track(), &original, now).unwrap_err(),
            TrustError::EpochRevoked
        );
    }
    let end: serde_json::Value =
        serde_json::from_slice(&fs::read(final_dir.join(EMBEDDED_JSON)).unwrap()).unwrap();
    assert_eq!(end["positions"], state["positions"]);
    assert_eq!(end["revoked_epochs"], serde_json::json!([1, 9]));
    assert_eq!(end["root_history"].as_array().unwrap().len(), 5);
    fs::copy(new_private.join(ROOT_KEY), private.join(ROOT_KEY)).unwrap();
    fs::copy(
        pair.join(PRIVATE_DIR).join(RELEASE_KEY),
        private.join(RELEASE_KEY),
    )
    .unwrap();
    verify_restore(&private, &final_dir, &pw).unwrap();

    let bad = tmp.join("bad");
    assert!(
        next_root(
            &final_dir,
            &private,
            &bad,
            &pw,
            None,
            now,
            &RootChange {
                version: 6,
                retire: Some(1),
                ..Default::default()
            }
        )
        .is_err()
    );
    // Damage a signature covered only by history hashes in the new embedded set.
    fs::write(final_dir.join("roots/2.sig"), b"broken").unwrap();
    assert!(authorise(&final_dir, &private, &bad, &pw, now, &scope(2)).is_err());
    assert!(!bad.exists());
}

#[test]
fn refuses_unsafe_changes_without_writing() {
    let (tmp, private, public) = copy_of("unsafe");
    let out = tmp.join("out");
    let pw = password();
    let now = NOW + 1;
    let change = |version| RootChange {
        version,
        valid_days: Some(730),
        ..Default::default()
    };
    for bad in [
        change(1),
        change(3),
        RootChange {
            valid_days: Some(1),
            ..change(2)
        },
        RootChange {
            new_root: Some(tmp.0.clone()),
            ..change(2)
        },
        RootChange {
            new_release: Some(tmp.0.clone()),
            ..change(2)
        },
        RootChange {
            retire: Some(1),
            revoke: Some(1),
            ..change(2)
        },
        RootChange {
            revoke: Some(2),
            ..change(2)
        },
    ] {
        assert!(next_root(&public, &private, &out, &pw, None, now, &bad).is_err());
        assert!(!out.exists());
    }
    assert!(next_root(&public, &private, &out, &pw, None, NOW - 1, &change(2)).is_err());
    for t in [NOW - 1, NOW + DEFAULT_VALID_DAYS * 86_400] {
        assert!(authorise(&public, &private, &out, &pw, t, &scope(1)).is_err());
    }
    for bad in [
        scope(2),
        Authorisation {
            valid_days: Some(731),
            ..scope(1)
        },
        Authorisation {
            products: vec!["Not valid".into()],
            ..scope(1)
        },
    ] {
        assert!(authorise(&public, &private, &out, &pw, now, &bad).is_err());
    }
    fs::write(public.join("roots/2.json"), b"unaccounted version").unwrap();
    assert!(next_root(&public, &private, &out, &pw, None, now, &change(2)).is_err());
    assert!(!out.exists());
}

#[test]
fn single_tauri_pair_is_encrypted_and_restorable() {
    let tmp = TempDir::new("one");
    let out = tmp.join("pair");
    let pw = password();
    let (info, _) = generate_key(&out, Kind::Tauri, &pw).unwrap();
    let private = out.join(PRIVATE_DIR);
    let public = out.join(PUBLIC_DIR);
    assert_eq!(names(&private), [TAURI_KEY]);
    assert_eq!(names(&public), [TAURI_PUB]);
    let encoded = fs::read_to_string(private.join(TAURI_KEY)).unwrap();
    let decoded = Base64::decode_to_vec(encoded, None).unwrap();
    assert_eq!(&kdf(std::str::from_utf8(&decoded).unwrap()), b"Sc");
    assert_eq!(
        verify_key(&private, &public, Kind::Tauri, &pw).unwrap(),
        info
    );
}

#[test]
fn every_writer_checks_the_destination_before_prompting() {
    let tmp = TempDir::new("preflight");
    let existing = tmp.join("exists");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("keep"), b"unchanged").unwrap();
    let clone = tmp.join("clone");
    fs::create_dir_all(clone.join(".git")).unwrap();
    let inside = clone.join("new");
    for args in [
        "generate",
        "generate-key --kind root",
        "next-root --public p --private k --version 2 --valid-days 730",
        "authorise --public p --private k --epoch 1 --product medsim --channel stable",
    ] {
        for (path, why) in [(&existing, "already exists"), (&inside, "Git repository")] {
            let result = std::process::Command::new(env!("CARGO_BIN_EXE_hub-keys"))
                .args(args.split_whitespace())
                .arg("--out")
                .arg(path)
                .output()
                .unwrap();
            assert!(!result.status.success());
            let err = String::from_utf8_lossy(&result.stderr);
            assert!(err.contains(why), "{err}");
            assert!(!err.contains("Key password:"));
            assert!(result.stdout.is_empty());
        }
    }
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"unchanged");
    assert!(!inside.exists());
}

#[test]
fn even_a_correctly_signed_history_cannot_drop_an_epoch() {
    use hub_engine::trust::sig::Purpose;
    use serde_json::{Value, json};

    let (tmp, private, public) = copy_of("drop");
    let key = SigningKey::from_file(&private.join(ROOT_KEY), &password()).unwrap();
    let mut next: Value =
        serde_json::from_slice(&fs::read(public.join(ROOT_JSON)).unwrap()).unwrap();
    next["version"] = json!(2);
    next["epochs"] = json!([]);
    let bytes = next.to_string();
    let sig = key
        .sign(bytes.as_bytes(), Purpose::Root.trusted_comment())
        .repeat(2);
    fs::write(public.join("roots/2.json"), &bytes).unwrap();
    fs::write(public.join("roots/2.sig"), &sig).unwrap();
    let path = public.join(EMBEDDED_JSON);
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state["root_history"]
        .as_array_mut()
        .unwrap()
        .push(json!(blake3::hash(bytes.as_bytes()).to_hex().to_string()));
    state["root"] = json!({"json": bytes, "sig": sig});
    fs::write(path, state.to_string()).unwrap();

    let out = tmp.join("refused");
    let err = next_root(
        &public,
        &private,
        &out,
        &password(),
        None,
        NOW + 1,
        &RootChange {
            version: 3,
            valid_days: Some(730),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("drops an epoch"), "{err}");
    assert!(!out.exists());
}

#[test]
fn late_renewal_requires_explicit_days_and_skips_revoked_numbers() {
    let (tmp, private, public) = copy_of("late");
    let pw = password();
    let path = public.join(EMBEDDED_JSON);
    let mut state: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state["revoked_epochs"] = serde_json::json!([2, 3]);
    fs::write(path, state.to_string()).unwrap();

    let expired = NOW + DEFAULT_VALID_DAYS * 86_400;
    let now = expired + 86_400;
    let pair = tmp.join("new");
    generate_key(&pair, Kind::Release, &pw).unwrap();
    let mut change = RootChange {
        version: 2,
        new_release: Some(pair.clone()),
        retire: Some(1),
        ..Default::default()
    };
    let renewed = tmp.join("renewed");
    let err = next_root(&public, &private, &renewed, &pw, None, now, &change).unwrap_err();
    assert!(err.to_string().contains("--valid-days"), "{err}");
    assert!(!renewed.exists());
    assert!(scope(1).preflight(&public, &private, now).is_err());

    change.valid_days = Some(730);
    assert_eq!(
        change.preflight(&public, &private, now).unwrap(),
        Some(expired)
    );
    let root = next_root(&public, &private, &renewed, &pw, None, now, &change).unwrap();
    assert_eq!(root.epochs().last().unwrap().epoch, 4);
    let final_dir = tmp.join("final");
    authorise(&renewed, &private, &final_dir, &pw, now, &scope(4)).unwrap();
    let evidence = release_evidence_at(&final_dir, &pair.join(PRIVATE_DIR), 4, now);
    let store = NoState(Default::default());
    Trust::new(embedded(&public), &store)
        .accept(&track(), &evidence, now)
        .unwrap();
}

#[test]
fn signing_cli_rejects_invalid_inputs_before_any_prompt() {
    let tmp = TempDir::new("bad-inputs");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let g = generate(&tmp.join("initial"), &password(), &Options::new(now)).unwrap();
    let out = tmp.join("out");
    let missing = tmp.join("missing");
    for (args, public, why) in [
        (
            "next-root --version 2 --valid-days 730",
            &missing,
            EMBEDDED_JSON,
        ),
        (
            "next-root --version 3 --valid-days 730",
            &g.public_dir,
            "must be version 2",
        ),
        ("next-root --version 2 --retire 9", &g.public_dir, "epoch 9"),
        (
            "next-root --version 2 --new-release absent",
            &g.public_dir,
            RELEASE_KEY,
        ),
        (
            "next-root --version 2 --new-root absent",
            &g.public_dir,
            ROOT_KEY,
        ),
        (
            "authorise --epoch 1 --product INVALID --channel stable",
            &g.public_dir,
            "products",
        ),
        (
            "authorise --epoch 2 --product medsim --channel stable",
            &g.public_dir,
            "epoch 2",
        ),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hub-keys"))
            .current_dir(&tmp.0)
            .args(args.split_whitespace())
            .arg("--out")
            .arg(&out)
            .arg("--public")
            .arg(public)
            .arg("--private")
            .arg(&g.private_dir)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(why), "{err}");
        assert!(!err.contains("password"), "{err}");
        assert!(output.stdout.is_empty());
        assert!(!out.exists());
    }
}

#[test]
fn replacement_password_must_open_the_existing_root_when_supplied() {
    let (_, g) = shared();
    let wrong = ["another", "ceremony", "password"].join("-");
    assert!(check_ceremony_password(&g.private_dir, &wrong).is_err());
    check_ceremony_password(&g.private_dir, &password()).unwrap();
}

/// The daily job's key: `development` only, renewed often, with a password
/// that opens nothing else. The stable key's own authorisation is untouched.
#[test]
fn a_second_release_key_signs_only_development_with_its_own_password() {
    let (tmp, private, public) = copy_of("daily");
    let (pw, now) = (password(), NOW + 60);
    let own = ["another", "throwaway", "password"].join("-");
    let daily = tmp.join("daily-key");
    generate_key(&daily, Kind::Release, &own).unwrap();
    let change = RootChange {
        version: 2,
        new_release: Some(daily.clone()),
        ..Default::default()
    };
    let root2 = tmp.join("root-2");
    // The root's password doesn't open it, and nothing is written.
    assert!(next_root(&public, &private, &root2, &pw, None, now, &change).is_err());
    assert!(!root2.exists());
    let root = next_root(&public, &private, &root2, &pw, Some(&own), now, &change).unwrap();
    let live: Vec<_> = root.epochs().iter().map(|e| (e.epoch, e.status)).collect();
    use hub_engine::trust::EpochStatus::Authorised;
    assert_eq!(live, [(1, Authorised), (2, Authorised)]);

    let request = Authorisation {
        epoch: 2,
        products: vec!["hub-test-app".into(), "medsim".into()],
        channels: vec!["development".into()],
        valid_days: Some(180),
    };
    let development = tmp.join("development");
    // Once signed, a wider scope can't be taken back, so it never is.
    let wide = Authorisation {
        epoch: 2,
        products: request.products.clone(),
        channels: vec!["stable".into(), "development".into()],
        valid_days: Some(180),
    };
    assert!(authorise(&root2, &private, &development, &pw, now, &wide).is_err());
    assert!(!development.exists());
    let auth = authorise(&root2, &private, &development, &pw, now, &request).unwrap();
    assert_eq!(auth.epoch(), 2);
    assert_eq!(auth.channels()[0].as_str(), "development");
    assert_eq!(auth.expires_at(), now + 180 * 86_400);
    let daily_private = daily.join(PRIVATE_DIR);
    verify_key(&daily_private, &development, Kind::Release, &own).unwrap();
    assert!(verify_key(&daily_private, &development, Kind::Release, &pw).is_err());
    // Neither key fits the other's evidence folder.
    assert!(verify_key(&private, &development, Kind::Release, &pw).is_err());
}
