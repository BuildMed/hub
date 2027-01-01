//! Uploading to R2 and pruning it (#16), against the in-process fake S3
//! server in `common/fake_s3.rs`. Nothing here talks to Cloudflare.

mod common;

use std::path::Path;

use common::fake_s3::{Action, BUCKET, FakeS3};
use common::*;
use hub_engine::descriptor::{BuildDescriptor, Codec};
use hub_engine::download::Track as EngineTrack;
use hub_engine::id::{Channel, ProductId};
use hub_engine::record::{Arch, Os, Position, ReleaseRecord};
use hub_publish::budget::{Budget, BudgetError, Usage};
use hub_publish::dev::DevKeys;
use hub_publish::output::Track;
use hub_publish::prune::{self, Policy};
use hub_publish::store::{ObjectStore, Retry, S3Store};
use hub_publish::upload::{self, LOCK_KEY, UploadError, UploadRequest};
use hub_publish::{PublishError, With, publish, publish_with};

const PREFIX: &str = "releases/hub-test-app/stable/windows-x86_64";

fn track() -> Track {
    Track {
        product: "hub-test-app".into(),
        channel: "stable".into(),
        os: Os::Windows,
        arch: Arch::X86_64,
    }
}

fn usage() -> Usage {
    Usage {
        measured_at: NOW,
        storage_bytes: 1_000_000,
        class_a_this_month: 100,
        class_b_this_month: 100,
        kv_reads_today: 10,
    }
}

fn request(out: &Path) -> UploadRequest {
    UploadRequest {
        out: out.to_owned(),
        track: track(),
        evidence: None,
        record: None,
        now: NOW,
    }
}

/// An output folder with the development trust evidence for the track.
struct Source {
    dir: TempDir,
    /// When what it publishes expires.
    expires_at: std::cell::Cell<u64>,
    keys: std::rc::Rc<DevKeys>,
}

impl Source {
    fn new(label: &str) -> Self {
        let dir = TempDir::new(label);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let keys = DevKeys::generate();
        keys.write_trust(
            &dir.join("out"),
            &[Channel::release(), Channel::development()].map(|channel| EngineTrack {
                product: ProductId::parse("hub-test-app").unwrap(),
                channel,
                os: Os::Windows,
                arch: Arch::X86_64,
            }),
            NOW - 86_400,
            NOW + 365 * 86_400,
        )
        .unwrap();
        Self {
            dir,
            expires_at: std::cell::Cell::new(NOW + 7 * 86_400),
            keys: std::rc::Rc::new(keys),
        }
    }

    fn out(&self) -> std::path::PathBuf {
        self.dir.join("out")
    }

    /// Stages `version` (v1, v2, or v3: v2 plus one more file) and publishes
    /// it at `sequence`.
    fn publish(&self, version: &str, sequence: u64) {
        self.publish_with(version, sequence, None).unwrap();
    }

    fn publish_with(
        &self,
        version: &str,
        sequence: u64,
        remote: Option<&dyn ObjectStore>,
    ) -> Result<(), PublishError> {
        let build = self.dir.join(&format!("build-{version}-{sequence}"));
        let base = if version == "v3" { "v2" } else { version };
        stage_test_app(base, &build);
        if version == "v3" {
            let mut extra = vec![0u8; 700_000];
            blake3::Hasher::new()
                .update(b"v3 extra")
                .finalize_xof()
                .fill(&mut extra);
            std::fs::write(build.join("extra.bin"), extra).unwrap();
        }
        let mut r = release(base, sequence);
        r.expires_at = self.expires_at.get();
        r.build_id = format!("2026.12.19-{version}-{sequence}");
        publish_with(
            &build,
            &self.out(),
            &r,
            &launch(),
            self.keys.release(),
            With {
                remote,
                ..With::default()
            },
        )
        .map(|_| ())
    }
}

/// Every object R2 should hold for the track, from the output folder.
fn expected(out: &Path) -> Vec<(String, Vec<u8>)> {
    let record = std::fs::read(release_dir(out).join("release.json")).unwrap();
    let parsed = ReleaseRecord::parse(&record).unwrap();
    let hex = parsed.descriptor().blake3().to_string();
    let descriptor = std::fs::read(out.join("descriptors").join(&hex)).unwrap();
    let mut objects = vec![(format!("descriptors/{hex}"), descriptor.clone())];
    for f in BuildDescriptor::parse(&descriptor).unwrap().files() {
        for c in f.chunks() {
            let key = format!("chunks/{}", c.blake3());
            objects.push((
                key,
                std::fs::read(out.join("chunks").join(c.blake3().to_string())).unwrap(),
            ));
        }
    }
    let p = parsed.position();
    for name in [
        "release.json".to_owned(),
        "release.sig".to_owned(),
        "key-auth.json".to_owned(),
        "key-auth.sig".to_owned(),
        format!("history/{}-{}.json", p.epoch, p.sequence),
        format!("history/{}-{}.sig", p.epoch, p.sequence),
    ] {
        objects.push((
            format!("{PREFIX}/{name}"),
            std::fs::read(release_dir(out).join(&name)).unwrap(),
        ));
    }
    for name in ["1.json", "1.sig"] {
        objects.push((
            format!("roots/{name}"),
            std::fs::read(out.join("roots").join(name)).unwrap(),
        ));
    }
    objects
}

fn assert_bucket_holds(s3: &FakeS3, out: &Path) {
    for (key, bytes) in expected(out) {
        assert_eq!(s3.get(&key).as_deref(), Some(bytes.as_slice()), "{key}");
    }
}

#[test]
fn membership_is_derived_from_signed_content_and_verified_before_release() {
    let s3 = FakeS3::start();
    let src = Source::new("membership");
    src.publish("v1", 1);
    let store = s3.store();
    let req = request(&src.out());
    let budget = Budget::default();
    s3.fault("PUT", "membership/", Action::Status(500), 100);
    assert!(upload::upload(&store, &usage(), &budget, &req).is_err());
    assert!(s3.get(&format!("{PREFIX}/release.json")).is_none());
    s3.clear_faults();
    upload::upload(&store, &usage(), &budget, &req).unwrap();

    let log = s3.log();
    let publish = log
        .iter()
        .position(|l| l.method == "PUT" && l.key.ends_with("/release.json"))
        .unwrap();
    let mut expected_rows = std::collections::BTreeMap::new();
    for (object, _) in expected(&src.out()) {
        let (kind, hex) = object.split_once('/').unwrap();
        if !matches!(kind, "chunks" | "descriptors") {
            continue;
        }
        let key = format!(
            "membership/v1/hub-test-app/stable/windows-x86_64/{kind}/{}",
            &hex[..2]
        );
        let digest = hub_engine::digest::Blake3Digest::parse_hex(hex).unwrap();
        expected_rows
            .entry(key)
            .or_insert_with(std::collections::BTreeSet::new)
            .insert(digest);
    }
    for (key, digests) in expected_rows {
        let mut bytes = format!("{key}\n").into_bytes();
        for digest in digests {
            bytes.extend_from_slice(digest.as_bytes());
            bytes.extend_from_slice(&(NOW + 7 * 86_400).to_be_bytes());
        }
        assert_eq!(s3.get(&key), Some(bytes), "{key}");
        assert!(
            log[..publish]
                .iter()
                .any(|l| l.method == "GET" && l.key == key && l.status == 200)
        );
    }
}

#[test]
fn uploads_every_object_before_the_record_and_never_overwrites() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-order");
    src.publish("v1", 1);
    let store = s3.store();
    let report =
        upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    assert_eq!(
        report.position,
        Position {
            epoch: 1,
            sequence: 1
        }
    );
    assert!(!report.already_current);
    assert_eq!(report.written, report.objects);
    assert_bucket_holds(&s3, &src.out());
    assert!(s3.get(LOCK_KEY).is_none(), "the lock is released");
    assert_eq!(s3.bad_auth(), 0);

    let log = s3.log();
    let puts: Vec<_> = log.iter().filter(|l| l.method == "PUT").collect();
    // The lock first; every object created only if absent; the pair last.
    assert_eq!(puts[0].key, LOCK_KEY);
    let n = puts.len();
    assert_eq!(puts[n - 1].key, format!("{PREFIX}/release.json"));
    assert_eq!(puts[n - 2].key, format!("{PREFIX}/release.sig"));
    for p in &puts {
        assert_eq!(
            p.condition.as_deref(),
            Some("if-none-match: *"),
            "{}",
            p.key
        );
    }
    // Every chunk and the descriptor were read back before the record went up.
    let record_put = log
        .iter()
        .position(|l| l.method == "PUT" && l.key.ends_with("/release.json"))
        .unwrap();
    for (key, _) in expected(&src.out()) {
        if key.starts_with("chunks/") || key.starts_with("descriptors/") {
            let verified = log[..record_put]
                .iter()
                .any(|l| l.method == "GET" && l.key == key && l.status == 200);
            assert!(verified, "{key} verified before the record");
        }
    }

    // Again: nothing written, nothing overwritten.
    s3.clear_log();
    let again = upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    assert!(again.already_current);
    assert_eq!(again.written, 0);
    let puts: Vec<_> = s3.log().into_iter().filter(|l| l.method == "PUT").collect();
    assert_eq!(puts.len(), 1, "only the lock: {puts:?}");
}

#[test]
fn the_next_release_uploads_only_new_objects_and_replaces_the_pair_by_etag() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-next");
    src.publish("v1", 1);
    let store = s3.store();
    upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    let before = s3.objects();
    src.publish("v2", 2);
    s3.clear_log();
    let report =
        upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    assert_bucket_holds(&s3, &src.out());
    assert!(report.written < report.objects);
    // Objects v1 stored keep their bytes and ETags.
    let after = s3.objects();
    for (key, obj) in &before {
        if !key.starts_with("membership/")
            && !key.ends_with("/release.json")
            && !key.ends_with("/release.sig")
        {
            assert_eq!(after.get(key), Some(obj), "{key}");
        }
    }
    let log = s3.log();
    let pair: Vec<_> = log
        .iter()
        .filter(|l| {
            l.method == "PUT"
                && (l.key.ends_with("/release.json") || l.key.ends_with("/release.sig"))
        })
        .collect();
    assert_eq!(pair.len(), 2);
    for p in pair {
        assert!(
            p.condition.as_deref().unwrap().starts_with("if-match: "),
            "{p:?}"
        );
    }
    // The v1 history pair is still there.
    assert!(s3.get(&format!("{PREFIX}/history/1-1.json")).is_some());
}

#[test]
fn a_different_chunk_in_r2_is_never_overwritten_and_stops_the_upload() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-conflict");
    src.publish("v1", 1);
    let (key, bytes) = expected(&src.out())
        .into_iter()
        .find(|(k, _)| k.starts_with("chunks/"))
        .unwrap();
    let mut other = bytes.clone();
    other[0] ^= 0xff;
    s3.insert(&key, &other);
    let e = upload::upload(
        &s3.store(),
        &usage(),
        &Budget::default(),
        &request(&src.out()),
    )
    .unwrap_err();
    assert!(
        matches!(e, UploadError::Conflict { key: ref k, .. } if *k == key),
        "{e}"
    );
    assert_eq!(s3.get(&key), Some(other), "never overwritten");
    assert!(
        s3.get(&format!("{PREFIX}/release.json")).is_none(),
        "no record published"
    );
    assert!(!s3.log().iter().any(|l| l.method == "PUT" && l.key == key));
    assert!(s3.get(LOCK_KEY).is_none());
}

#[test]
fn publishing_with_r2_adopts_its_stored_encoding() {
    let s3 = FakeS3::start();
    let store = s3.store();
    let first = Source::new("adopt-first");
    first.publish("v1", 1);
    upload::upload(&store, &usage(), &Budget::default(), &request(&first.out())).unwrap();

    // R2 holds one zstd chunk raw instead, as an older encoder might have.
    let record = ReleaseRecord::parse(
        &std::fs::read(release_dir(&first.out()).join("release.json")).unwrap(),
    )
    .unwrap();
    let descriptor_hex = record.descriptor().blake3().to_string();
    let descriptor = BuildDescriptor::parse(
        &std::fs::read(first.out().join("descriptors").join(&descriptor_hex)).unwrap(),
    )
    .unwrap();
    let zstd = descriptor
        .files()
        .iter()
        .flat_map(|f| f.chunks())
        .find(|c| c.codec() == Codec::Zstd)
        .expect("the stand-in executable has a compressible chunk")
        .clone();
    let key = format!("chunks/{}", zstd.blake3());
    let stored = std::fs::read(first.out().join("chunks").join(zstd.blake3().to_string())).unwrap();
    let raw = hub_engine::download::decode_chunk(Codec::Zstd, stored, zstd.length(), zstd.blake3())
        .unwrap();
    s3.insert(&key, &raw);

    // A fresh output folder with the same trust: the descriptor names R2's raw copy.
    let second = Source {
        dir: TempDir::new("adopt-second"),
        expires_at: first.expires_at.clone(),
        keys: first.keys.clone(),
    };
    copy_dir(&first.out().join("roots"), &second.out().join("roots"));
    std::fs::create_dir_all(release_dir(&second.out())).unwrap();
    for f in ["key-auth.json", "key-auth.sig"] {
        std::fs::copy(
            release_dir(&first.out()).join(f),
            release_dir(&second.out()).join(f),
        )
        .unwrap();
    }
    second.publish_with("v1", 2, Some(&store)).unwrap();
    let record = ReleaseRecord::parse(
        &std::fs::read(release_dir(&second.out()).join("release.json")).unwrap(),
    )
    .unwrap();
    let hex = record.descriptor().blake3().to_string();
    let descriptor =
        BuildDescriptor::parse(&std::fs::read(second.out().join("descriptors").join(hex)).unwrap())
            .unwrap();
    let named = descriptor
        .files()
        .iter()
        .flat_map(|f| f.chunks())
        .find(|c| c.blake3() == zstd.blake3())
        .unwrap();
    assert_eq!(named.codec(), Codec::Raw);
    assert_eq!(named.encoded_length(), zstd.length());
    upload::upload(
        &store,
        &usage(),
        &Budget::default(),
        &request(&second.out()),
    )
    .unwrap();
    assert_eq!(s3.get(&key), Some(raw.clone()), "R2's first encoding stays");

    // The first folder still holds its zstd copy: publishing from it with R2
    // is refused, rather than naming an encoding R2 doesn't hold.
    let e = first_again(&second, &store);
    assert!(e.to_string().contains("delete the local file"), "{e}");
}

/// Publishing into a folder whose local chunk disagrees with R2's.
fn first_again(src: &Source, store: &S3Store) -> PublishError {
    // Swap the adopted raw copy for a zstd one locally.
    let record =
        ReleaseRecord::parse(&std::fs::read(release_dir(&src.out()).join("release.json")).unwrap())
            .unwrap();
    let hex = record.descriptor().blake3().to_string();
    let descriptor =
        BuildDescriptor::parse(&std::fs::read(src.out().join("descriptors").join(hex)).unwrap())
            .unwrap();
    for c in descriptor.files().iter().flat_map(|f| f.chunks()) {
        let path = src.out().join("chunks").join(c.blake3().to_string());
        let bytes = std::fs::read(&path).unwrap();
        if c.codec() == Codec::Raw && bytes.len() > 100_000 {
            let encoded = hub_publish::encode::encode(&bytes).unwrap();
            if encoded.codec == Codec::Zstd {
                std::fs::remove_file(&path).unwrap();
                std::fs::write(&path, encoded.bytes).unwrap();
                break;
            }
        }
    }
    src.publish_with("v1", 3, Some(store)).unwrap_err()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}

#[test]
fn passing_failures_are_retried_and_a_lost_answer_is_checked() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-retry");
    src.publish("v1", 1);
    s3.fault("PUT", "chunks/", Action::Status(503), 2);
    s3.fault("PUT", "descriptors/", Action::ApplyThenDrop, 1);
    s3.fault("GET", "chunks/", Action::Drop, 1);
    s3.fault("HEAD", "roots/", Action::Status(500), 1);
    s3.fault(
        "PUT",
        &format!("{PREFIX}/release.json"),
        Action::Status(429),
        1,
    );
    let report = upload::upload(
        &s3.store(),
        &usage(),
        &Budget::default(),
        &request(&src.out()),
    )
    .unwrap();
    assert_bucket_holds(&s3, &src.out());
    assert_eq!(s3.bad_auth(), 0);
    // The descriptor's retried PUT met its own first attempt: 412, then checked.
    let log = s3.log();
    assert!(
        log.iter()
            .any(|l| l.method == "PUT" && l.key.starts_with("descriptors/") && l.status == 412)
    );
    assert!(report.ops.class_a > 0 && report.ops.class_b > 0);
}

#[test]
fn a_failure_before_the_record_leaves_the_old_release_current() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-partial");
    src.publish("v1", 1);
    let store = s3.store();
    upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    let v1 = s3.get(&format!("{PREFIX}/release.json")).unwrap();
    src.publish("v3", 2);
    // extra.bin's chunk is new; every attempt at it fails.
    s3.fault("PUT", "chunks/", Action::Status(500), 1000);
    let e = upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap_err();
    assert!(matches!(e, UploadError::Store(_)), "{e}");
    assert_eq!(
        s3.get(&format!("{PREFIX}/release.json")),
        Some(v1),
        "still v1"
    );
    assert!(s3.get(&format!("{PREFIX}/history/1-2.json")).is_none());
    assert!(
        s3.get(LOCK_KEY).is_none(),
        "the lock is released on failure"
    );
    s3.clear_faults();
    upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    assert_bucket_holds(&s3, &src.out());
}

#[test]
fn the_budget_refuses_before_any_object_is_written() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-budget");
    src.publish("v1", 1);
    let store = s3.store();
    let full = Usage {
        storage_bytes: 7_999_000_000,
        ..usage()
    };
    let e = upload::upload(&store, &full, &Budget::default(), &request(&src.out())).unwrap_err();
    assert!(
        matches!(e, UploadError::Budget(BudgetError::Over { .. })),
        "{e}"
    );
    for over in [
        Usage {
            class_a_this_month: 499_990,
            ..usage()
        },
        Usage {
            kv_reads_today: 80_000,
            ..usage()
        },
        Usage {
            measured_at: NOW - 7 * 3600,
            ..usage()
        },
    ] {
        let e =
            upload::upload(&store, &over, &Budget::default(), &request(&src.out())).unwrap_err();
        assert!(matches!(e, UploadError::Budget(_)), "{e}");
    }
    let puts: Vec<_> = s3.log().into_iter().filter(|l| l.method == "PUT").collect();
    assert!(puts.iter().all(|p| p.key == LOCK_KEY), "{puts:?}");
    assert_eq!(s3.objects().len(), 0);
}

#[test]
fn a_lower_position_is_refused_and_a_held_lock_stops_a_second_writer() {
    let s3 = FakeS3::start();
    let store = s3.store();
    let a = Source::new("rollback-a");
    a.publish("v1", 1);
    a.publish("v2", 2);
    upload::upload(&store, &usage(), &Budget::default(), &request(&a.out())).unwrap();
    let b = Source {
        dir: TempDir::new("rollback-b"),
        expires_at: a.expires_at.clone(),
        keys: a.keys.clone(),
    };
    copy_dir(&a.out().join("roots"), &b.out().join("roots"));
    std::fs::create_dir_all(release_dir(&b.out())).unwrap();
    for f in ["key-auth.json", "key-auth.sig"] {
        std::fs::copy(release_dir(&a.out()).join(f), release_dir(&b.out()).join(f)).unwrap();
    }
    b.publish("v1", 1);
    let e = upload::upload(&store, &usage(), &Budget::default(), &request(&b.out())).unwrap_err();
    assert!(matches!(e, UploadError::Rollback { .. }), "{e}");

    s3.insert(LOCK_KEY, b"held");
    let e = upload::upload(&store, &usage(), &Budget::default(), &request(&a.out())).unwrap_err();
    assert!(matches!(e, UploadError::Locked { .. }), "{e}");
    assert!(
        e.to_string()
            .contains(&format!("delete {BUCKET}/{LOCK_KEY}")),
        "{e}"
    );
    assert_eq!(
        s3.get(LOCK_KEY).as_deref(),
        Some(&b"held"[..]),
        "someone else's lock stays"
    );
}

#[test]
fn credentials_file_works_by_flag_or_environment_only_outside_git() {
    use std::fs;
    use std::process::Command;

    let tmp = TempDir::new("credentials");
    let s3 = FakeS3::start();
    let config = s3.config();
    fs::create_dir(tmp.join("config")).unwrap();
    let file = tmp.join("config/credentials");
    fs::write(
        &file,
        format!(
            "HUB_R2_ENDPOINT={}\nHUB_R2_ACCESS_KEY_ID={}\nHUB_R2_SECRET_ACCESS_KEY={}\nHUB_R2_BUCKET={BUCKET}\n",
            config.endpoint,
            config.credentials.access_key_id,
            common::fake_s3::fake_secret()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }

    // Planning signs a read-only bucket listing against the loopback fake.
    let plan = |by_flag: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hub-publish"));
        cmd.current_dir(tmp.path())
            .args(["prune", "--plan-out", "plan.json"])
            .env_remove("HUB_R2_CREDENTIALS")
            .env_remove("HUB_R2_ENDPOINT")
            .env_remove("HUB_R2_BUCKET")
            .env_remove("HUB_R2_ACCESS_KEY_ID")
            .env_remove("HUB_R2_SECRET_ACCESS_KEY");
        if by_flag {
            cmd.args(["--credentials", "config/credentials"]);
        } else {
            cmd.env("HUB_R2_CREDENTIALS", &file);
        }
        cmd.output().unwrap()
    };
    for by_flag in [true, false] {
        let result = plan(by_flag);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::remove_file(tmp.join("plan.json")).unwrap();
    }
    fs::create_dir(tmp.join(".git")).unwrap();
    for by_flag in [true, false] {
        let result = plan(by_flag);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("inside a Git working tree"));
    }
}

#[cfg(unix)]
#[test]
fn credentials_checks_follow_a_link_to_the_file() {
    use hub_publish::store::R2Config;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = TempDir::new("linked-credentials");
    let target = tmp.join("folder/credentials");
    let link = tmp.join("link");
    std::fs::create_dir(tmp.join("folder")).unwrap();
    std::fs::write(&target, "").unwrap();
    symlink(&target, &link).unwrap();
    let refusal = || R2Config::load(Some(&link), |_| None).unwrap_err();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(refusal().contains("chmod 600"));
    std::fs::write(tmp.join("folder/.git"), "gitdir: elsewhere").unwrap();
    assert!(refusal().contains("inside a Git working tree"));
}

#[test]
fn a_bad_signature_is_refused_by_the_store() {
    let s3 = FakeS3::start();
    let mut wrong = common::fake_s3::credentials();
    wrong.secret = hub_publish::sigv4::Secret::new(["another", "fake", "secret"].join("-"));
    let store = S3Store::new(
        s3.config_with(wrong),
        Retry {
            attempts: 1,
            first_delay: std::time::Duration::ZERO,
        },
    )
    .unwrap();
    let e = store.head("chunks/aa").unwrap_err();
    assert!(e.to_string().contains("403"), "{e}");
    assert_eq!(s3.bad_auth(), 1);
}

/// A revocation reaches hubs without a new release: uploading the current one
/// again adds the new root and leaves the release and its key's own
/// authorisation as they were (docs/keys.md, "A leaked development key").
#[test]
fn uploading_the_current_release_again_delivers_a_new_root() {
    let s3 = FakeS3::start();
    let store = s3.store();
    s3.set_clock(NOW);
    let tmp = TempDir::new("new-root");
    let (root, stable, development) = (throwaway_key(), throwaway_key(), throwaway_key());
    let (out, evidence, build) = (tmp.join("out"), tmp.join("keys"), tmp.join("build"));
    for dir in ["roots", "key-auth"] {
        std::fs::create_dir_all(evidence.join(dir)).unwrap();
    }
    let expires_at = NOW + 365 * 86_400;
    let stranger = throwaway_key();
    let by = std::cell::Cell::new(&root);
    let write = |name: &str, value: serde_json::Value, purpose: &str, signatures: usize| {
        let bytes = serde_json::to_vec_pretty(&value).unwrap();
        let sig = by.get().sign(&bytes, purpose).repeat(signatures);
        std::fs::write(evidence.join(format!("{name}.json")), bytes).unwrap();
        std::fs::write(evidence.join(format!("{name}.sig")), sig).unwrap();
    };
    let write_root = |version: u64, epochs: serde_json::Value| {
        write(
            &format!("roots/{version}"),
            serde_json::json!({
                "schema": 1, "version": version, "issued_at": NOW - 60, "expires_at": expires_at,
                "key": root.public_key(), "epochs": epochs,
            }),
            "buildmed-hub/root/1",
            if version == 1 { 1 } else { 2 },
        );
    };
    let epochs = |status: &str| {
        serde_json::json!([
            {"epoch": 1, "key": stable.public_key(), "status": "authorised"},
            {"epoch": 2, "key": development.public_key(), "status": status},
        ])
    };
    write_root(1, epochs("authorised"));
    // One folder holds both keys' authorisations; the track picks its own.
    for (channel, epoch, key) in [("stable", 1, &stable), ("development", 2, &development)] {
        write(
            &format!("key-auth/{channel}"),
            serde_json::json!({
                "schema": 1, "root_version": 1, "epoch": epoch, "key": key.public_key(),
                "products": ["hub-test-app"], "channels": [channel],
                "issued_at": NOW - 60, "expires_at": expires_at,
            }),
            "buildmed-hub/key-auth/1",
            1,
        );
    }
    stage_test_app("v1", &build);
    publish(&build, &out, &release("v1", 1), &launch(), &stable).unwrap();
    let mut req = request(&out);
    req.evidence = Some(evidence.clone());
    let upload = || upload::upload(&store, &usage(), &Budget::default(), &req).unwrap();
    upload();
    let names = [
        "release.json",
        "release.sig",
        "key-auth.json",
        "key-auth.sig",
    ];
    let current = || names.map(|n| s3.get(&format!("{PREFIX}/{n}")).unwrap());
    let before = current();
    assert!(s3.get("roots/2.json").is_none());

    // A root nobody could follow would stay in the bucket for good.
    by.set(&stranger);
    write_root(2, epochs("revoked"));
    let error = upload::upload(&store, &usage(), &Budget::default(), &req).unwrap_err();
    assert!(error.to_string().contains("root history"), "{error}");
    assert!(s3.get("roots/2.json").is_none());
    by.set(&root);
    write_root(2, epochs("revoked"));
    upload();
    assert_eq!(
        s3.get("roots/2.json").unwrap(),
        std::fs::read(evidence.join("roots/2.json")).unwrap()
    );
    assert!(s3.get("roots/2.sig").is_some());
    assert_eq!(current(), before);

    // Once this channel's own key is replaced, the current release can't
    // carry the next root: it is published again with the new key.
    let next = throwaway_key();
    let mut all = epochs("revoked");
    all[0]["status"] = "retired".into();
    let new = serde_json::json!({"epoch": 3, "key": next.public_key(), "status": "authorised"});
    all.as_array_mut().unwrap().push(new);
    write_root(3, all);
    write(
        "key-auth/stable",
        serde_json::json!({
            "schema": 1, "root_version": 3, "epoch": 3, "key": next.public_key(),
            "products": ["hub-test-app"], "channels": ["stable"],
            "issued_at": NOW - 60, "expires_at": expires_at,
        }),
        "buildmed-hub/key-auth/1",
        1,
    );
    upload::upload(&store, &usage(), &Budget::default(), &req).unwrap_err();
    assert!(s3.get("roots/3.json").is_none());
    let mut again = release("v1", 1);
    again.epoch = 3;
    publish(&build, &out, &again, &launch(), &next).unwrap();
    upload();
    assert!(s3.get("roots/3.json").is_some());
    assert_ne!(current(), before);
}

#[test]
fn the_evidence_must_authorise_the_record() {
    let s3 = FakeS3::start();
    let src = Source::new("upload-evidence");
    src.publish("v1", 1);
    // Another root's key authorisation: it doesn't verify with roots/1.
    let other = Source::new("upload-evidence-other");
    for f in ["key-auth.json", "key-auth.sig"] {
        std::fs::copy(
            release_dir(&other.out()).join(f),
            release_dir(&src.out()).join(f),
        )
        .unwrap();
    }
    let e = upload::upload(
        &s3.store(),
        &usage(),
        &Budget::default(),
        &request(&src.out()),
    )
    .unwrap_err();
    assert!(matches!(e, UploadError::Invalid(_)), "{e}");
    assert!(s3.log().is_empty(), "checked before the bucket is touched");
}

#[test]
fn prune_keeps_what_releases_need_and_deletes_only_after_planning_again() {
    let s3 = FakeS3::start();
    let store = s3.store();
    let src = Source::new("prune");
    s3.set_clock(NOW);
    for (v, seq) in [("v1", 1), ("v2", 2), ("v3", 3)] {
        src.publish(v, seq);
        upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    }
    let v3 = expected(&src.out());
    let policy = Policy {
        keep_per_track: 1,
        ..Policy::default()
    };

    // While the records are unexpired, a download may be using any of them.
    let early = prune::plan(&store, policy, NOW + 86_400).unwrap();
    assert!(early.delete.is_empty(), "{:?}", early.delete);
    assert_eq!(early.kept_releases.len(), 3);

    // Long after expiry: only v3's objects are needed.
    let later = NOW + 60 * 86_400;
    let plan = prune::plan(&store, policy, later).unwrap();
    assert_eq!(plan.kept_releases, [format!("{PREFIX}@1-3")]);
    assert!(!plan.delete.is_empty());
    for d in &plan.delete {
        assert!(
            d.key.starts_with("chunks/") || d.key.starts_with("descriptors/"),
            "{}",
            d.key
        );
        assert!(!v3.iter().any(|(k, _)| *k == d.key), "{} is v3's", d.key);
    }
    assert_eq!(
        plan.bytes_after,
        plan.bucket_bytes - plan.delete.iter().map(|d| d.size).sum::<u64>()
    );
    assert!(plan.under_target);

    // A release published after the plan needs some of its objects again.
    src.expires_at.set(later + 7 * 86_400);
    src.publish("v1", 4);
    s3.set_clock(later);
    upload::upload(
        &store,
        &Usage {
            measured_at: later,
            ..usage()
        },
        &Budget::default(),
        &UploadRequest {
            now: later,
            ..request(&src.out())
        },
    )
    .unwrap();
    let applied = prune::apply(&store, &plan, later + 60).unwrap();
    assert!(!applied.skipped.is_empty(), "v1's objects are needed again");
    assert!(applied.deleted > 0);
    assert_bucket_holds(&s3, &src.out());
    assert!(s3.get(LOCK_KEY).is_none());
    // Releases and roots are never deleted.
    assert!(s3.get(&format!("{PREFIX}/history/1-2.json")).is_some());
    assert!(s3.get("roots/1.json").is_some());

    // A stale plan is refused.
    assert!(prune::apply(&store, &plan, later + 2 * 86_400).is_err());
}

/// `development` beside `stable`: chunks are shared, everything that says who
/// may download what is per track, and pruning counts both tracks.
#[test]
fn development_is_published_beside_stable_without_touching_it() {
    const DEVELOPMENT: &str = "releases/hub-test-app/development/windows-x86_64";
    let s3 = FakeS3::start();
    let store = s3.store();
    let src = Source::new("development");
    let upload = |channel: &str| {
        let mut req = request(&src.out());
        req.track.channel = channel.into();
        upload::upload(&store, &usage(), &Budget::default(), &req).unwrap();
    };
    s3.set_clock(NOW);
    src.publish("v1", 5);
    upload("stable");
    let stable: Vec<_> = s3
        .objects()
        .into_keys()
        .filter(|k| !k.starts_with("locks/"))
        .map(|k| (k.clone(), s3.get(&k).unwrap()))
        .collect();

    // Its own sequence, from 1, though `stable` is at 5.
    let build = src.dir.join("build-development");
    stage_test_app("v2", &build);
    let mut r = release("v2", 1);
    r.channel = "development".into();
    publish(&build, &src.out(), &r, &launch(), src.keys.release()).unwrap();
    upload("development");

    for (key, bytes) in &stable {
        assert_eq!(s3.get(key).as_ref(), Some(bytes), "{key} changed");
    }
    let record = s3.get(&format!("{DEVELOPMENT}/release.json")).unwrap();
    let record = ReleaseRecord::parse(&record).unwrap();
    assert_eq!(record.channel(), &Channel::development());
    let digest = record.descriptor().blake3().to_string();
    let shard = format!("descriptors/{}", &digest[..2]);
    let row = |track: &str| {
        s3.get(&format!(
            "membership/v1/hub-test-app/{track}/windows-x86_64/{shard}"
        ))
        .is_some_and(|b| {
            b.windows(32)
                .any(|w| w == record.descriptor().blake3().as_bytes())
        })
    };
    assert!(row("development"));
    assert!(!row("stable"), "a stable pass must not reach this build");

    // Pruning long after expiry keeps the newest of each track.
    let policy = Policy {
        keep_per_track: 1,
        ..Policy::default()
    };
    let plan = prune::plan(&store, policy, NOW + 60 * 86_400).unwrap();
    assert_eq!(
        plan.kept_releases,
        [format!("{DEVELOPMENT}@1-1"), format!("{PREFIX}@1-5")]
    );
    assert!(plan.delete.is_empty(), "{:?}", plan.delete);
}

#[test]
fn prune_refuses_to_plan_when_a_record_is_unreadable() {
    let s3 = FakeS3::start();
    let store = s3.store();
    let src = Source::new("prune-unreadable");
    src.publish("v1", 1);
    upload::upload(&store, &usage(), &Budget::default(), &request(&src.out())).unwrap();
    s3.insert(&format!("{PREFIX}/history/1-9.json"), b"not a record");
    let e = prune::plan(&store, Policy::default(), NOW + 365 * 86_400).unwrap_err();
    assert!(e.to_string().contains("1-9.json"), "{e}");
}

#[test]
fn prune_keeps_young_objects_of_a_publish_in_flight() {
    let s3 = FakeS3::start();
    let store = s3.store();
    s3.set_clock(NOW);
    s3.insert(
        "chunks/0000000000000000000000000000000000000000000000000000000000000000",
        b"orphan",
    );
    let plan = prune::plan(&store, Policy::default(), NOW + 86_400).unwrap();
    assert!(plan.delete.is_empty());
    let plan = prune::plan(&store, Policy::default(), NOW + 3 * 86_400).unwrap();
    assert_eq!(plan.delete.len(), 1);
}

#[test]
fn plain_publish_still_needs_no_remote() {
    let src = Source::new("plain");
    let build = src.dir.join("b");
    stage_test_app("v1", &build);
    publish(
        &build,
        &src.out(),
        &release("v1", 1),
        &launch(),
        src.keys.release(),
    )
    .unwrap();
}
