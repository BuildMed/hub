//! End to end: the hub engine accepts what `hub-publish` writes (#8) and
//! stages the build from the output folder as a download source (#11's last
//! acceptance item, deferred here), byte for byte.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use std::sync::Arc;

use hub_engine::download::{FolderSource, Options, stage};
use hub_engine::trust::sig::Purpose;
use hub_engine::trust::{Embedded, Evidence, LockedCheckpoint, Signed, Trust, TrustStore};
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

fn chunk_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn the_engine_accepts_and_stages_both_versions_from_the_folder() {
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
        let accepted = Trust::new(embedded, &store)
            .accept(
                &hub_engine::trust::Track {
                    product: hub_engine::id::ProductId::parse("hub-test-app").unwrap(),
                    channel: hub_engine::id::Channel::parse("stable").unwrap(),
                    os: hub_engine::record::Os::Windows,
                    arch: hub_engine::record::Arch::X86_64,
                },
                &evidence,
                NOW,
            )
            .unwrap();
        let record = accepted.record();
        assert_eq!(record.position().sequence, sequence);
        assert_eq!(
            record.build_id().as_str(),
            format!("2026.12.19-{version}").as_str()
        );

        let staging = tmp.join(&format!("staging-{version}"));
        let staged = stage(
            Arc::new(FolderSource::new(&out)),
            &accepted,
            &staging,
            &Options::default(),
            None,
        )
        .await
        .unwrap();
        let descriptor = staged.descriptor_bytes();
        assert_eq!(
            blake3::hash(descriptor).as_bytes(),
            record.descriptor().blake3().as_bytes()
        );
        assert_eq!(
            fs::read(
                out.join("descriptors")
                    .join(chunk_hex(record.descriptor().blake3().as_bytes()))
            )
            .unwrap(),
            descriptor
        );
        assert_eq!(
            staged.descriptor().entry().executable().as_str(),
            "hub-test-app.exe"
        );
        assert_eq!(
            tree(staged.build_root()),
            tree(&build),
            "{version} byte for byte"
        );
    }
}
