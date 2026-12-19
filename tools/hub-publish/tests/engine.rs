//! End to end: the hub engine accepts what `hub-publish` writes (#8) and
//! rebuilds the build from the output folder byte for byte (#11's last
//! acceptance item, deferred here).

mod common;

use std::fs;
use std::path::Path;

use common::*;
use hub_engine::descriptor::BuildDescriptor;
use hub_engine::trust::sig::Purpose;
use hub_engine::trust::{Embedded, Evidence, Signed, Trust, TrustStore};
use hub_publish::key::SigningKey;
use hub_publish::publish;
use serde_json::json;

/// A root that authorises `release` for epoch 1, and the key authorisation
/// it signs, all with throwaway keys.
fn evidence(root: &SigningKey, release: &SigningKey, out: &Path) -> (Embedded, Evidence) {
    let root_json = serde_json::to_vec_pretty(&json!({
        "schema": 1,
        "version": 1,
        "issued_at": NOW - 86_400,
        "expires_at": NOW + 365 * 86_400,
        "key": root.public_key(),
        "epochs": [{"epoch": 1, "key": release.public_key(), "status": "authorised"}],
    }))
    .unwrap();
    let root_sig = root.sign(&root_json, Purpose::Root.trusted_comment());
    let embedded = Embedded::parse(
        &serde_json::to_vec(&json!({
            "schema": 1,
            "root_history": [blake3::hash(&root_json).to_hex().to_string()],
            "root": {"json": String::from_utf8(root_json.clone()).unwrap(), "sig": root_sig},
            "revoked_epochs": [],
            "positions": [],
        }))
        .unwrap(),
    )
    .unwrap();
    let key_auth = serde_json::to_vec_pretty(&json!({
        "schema": 1,
        "root_version": 1,
        "epoch": 1,
        "key": release.public_key(),
        "products": ["hub-test-app"],
        "channels": ["stable"],
        "issued_at": NOW - 86_400,
        "expires_at": NOW + 365 * 86_400,
    }))
    .unwrap();
    let key_auth_sig = root.sign(&key_auth, Purpose::KeyAuth.trusted_comment());
    let dir = release_dir(out);
    let evidence = Evidence {
        roots: vec![Signed {
            bytes: root_json,
            signature: root_sig.clone().into_bytes(),
        }],
        key_auth: Signed {
            bytes: key_auth,
            signature: key_auth_sig.into_bytes(),
        },
        record: Signed {
            bytes: fs::read(dir.join("release.json")).unwrap(),
            signature: fs::read(dir.join("release.sig")).unwrap(),
        },
    };
    (embedded, evidence)
}

#[derive(Default)]
struct NoState(std::cell::RefCell<Option<Vec<u8>>>);

impl TrustStore for &NoState {
    fn read_anchor(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn read_checkpoint(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(self.0.borrow().clone())
    }
    fn replace_checkpoint(&self, bytes: &[u8]) -> std::io::Result<()> {
        *self.0.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }
}

/// Rebuilds every file of `descriptor` from the output folder's chunks, with
/// the engine's limits: each stored object's length, decoded length and
/// digest must match, and each file's digest too.
fn rebuild(out: &Path, descriptor: &BuildDescriptor, into: &Path) {
    for file in descriptor.files() {
        let mut bytes = Vec::with_capacity(file.length() as usize);
        for chunk in file.chunks() {
            let hex = chunk_hex(chunk.blake3().as_bytes());
            let stored = fs::read(out.join("chunks").join(&hex)).unwrap();
            assert_eq!(stored.len() as u64, chunk.encoded_length());
            let decoded =
                hub_publish::encode::decode(chunk.codec(), &stored, chunk.length() as usize)
                    .unwrap();
            assert_eq!(blake3::hash(&decoded).as_bytes(), chunk.blake3().as_bytes());
            bytes.extend_from_slice(&decoded);
        }
        assert_eq!(blake3::hash(&bytes).as_bytes(), file.blake3().as_bytes());
        let target = into.join(file.path().as_str());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, bytes).unwrap();
    }
}

fn chunk_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_engine_accepts_the_record_and_rebuilds_both_versions() {
    let tmp = TempDir::new("e2e");
    let root = throwaway_key();
    let key_dir = TempDir::new("e2e-key");
    let (key_path, _) = key_file(key_dir.path(), &password());
    let release_key = SigningKey::from_file(&key_path, &password()).unwrap();
    let out = tmp.join("out");
    let store = NoState::default();

    for (version, sequence) in [("v1", 1), ("v2", 2)] {
        let build = tmp.join(version);
        stage_test_app(version, &build);
        publish(
            &build,
            &out,
            &release(version, sequence),
            &launch(),
            &release_key,
        )
        .unwrap();

        let (embedded, evidence) = evidence(&root, &release_key, &out);
        let accepted = Trust::new(embedded, &store).accept(&evidence, NOW).unwrap();
        let record = accepted.record();
        assert_eq!(record.position().sequence, sequence);
        assert_eq!(
            record.build_id().as_str(),
            format!("2026.12.19-{version}").as_str()
        );

        let descriptor_bytes = fs::read(
            out.join("descriptors")
                .join(chunk_hex(record.descriptor().blake3().as_bytes())),
        )
        .unwrap();
        assert_eq!(descriptor_bytes.len() as u64, record.descriptor().size());
        let descriptor = BuildDescriptor::parse(&descriptor_bytes).unwrap();

        let rebuilt = tmp.join(&format!("{version}-rebuilt"));
        rebuild(&out, &descriptor, &rebuilt);
        assert_eq!(tree(&rebuilt), tree(&build), "{version} byte for byte");
    }
}
