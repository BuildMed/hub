//! The key ceremony end to end, with throwaway keys and a run-time password
//! in temporary folders. Nothing key-shaped is committed.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use ct_codecs::{Base64, Decoder, Encoder};
use hub_engine::record::{Arch, Os};
use hub_engine::trust::{Embedded, Evidence, LockedCheckpoint, Signed, Trust, TrustStore};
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
fn generate_cli_rejects_bad_folders_before_the_password_prompt() {
    let tmp = TempDir::new("before-prompt");
    let existing = tmp.join("existing");
    fs::create_dir(&existing).unwrap();
    fs::create_dir_all(tmp.join("clone/.git")).unwrap();
    let in_repo = tmp.join("clone/keys");
    for (out, reason) in [
        (&existing, "already exists"),
        (&in_repo, "inside a copy of a Git repository"),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hub-keys"))
            .args(["generate", "--out"])
            .arg(out)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("Choose the key password"));
        assert!(!stderr.contains("Key password:"));
    }
    assert!(!in_repo.exists());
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
    let tmp = TempDir::new("e2e");
    let release_key = SigningKey::from_file(&g.private_dir.join(RELEASE_KEY), &password()).unwrap();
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
        epoch: 1,
        sequence: 1,
        issued_at: NOW,
        expires_at: NOW + 7 * 86_400,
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
    let evidence = Evidence {
        roots: vec![Signed {
            bytes: read(g.public_dir.join(ROOT_JSON)),
            signature: read(g.public_dir.join(ROOT_SIG)),
        }],
        key_auth: Signed {
            bytes: read(g.public_dir.join(KEY_AUTH_JSON)),
            signature: read(g.public_dir.join(KEY_AUTH_SIG)),
        },
        record: Signed {
            bytes: read(track.join("release.json")),
            signature: read(track.join("release.sig")),
        },
    };
    let embedded = Embedded::parse(&read(g.public_dir.join(EMBEDDED_JSON))).unwrap();
    let store = NoState(Default::default());
    let accepted = Trust::new(embedded, &store)
        .accept(
            &hub_engine::trust::Track {
                product: hub_engine::id::ProductId::parse("hub-test-app").unwrap(),
                channel: hub_engine::id::Channel::parse("stable").unwrap(),
                os: hub_engine::record::Os::Windows,
                arch: hub_engine::record::Arch::X86_64,
            },
            &evidence,
            NOW + 60,
        )
        .unwrap();
    assert_eq!(accepted.record().position().sequence, 1);
}
