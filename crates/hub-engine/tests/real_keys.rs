//! The key ceremony's public files in `keys/` (#17), which the hub embeds
//! (#19): they parse, agree with each other and verify. The engine's other
//! tests use throwaway keys made at run time; this one only reads public
//! files.

use hub_engine::trust::Embedded;
use hub_engine::trust::documents::{KeyAuthorisation, Root};
use hub_engine::trust::sig::{PublicKey, Purpose, verify};

const EMBEDDED: &[u8] = include_bytes!("../../../keys/embedded.json");
const ROOT_JSON: &[u8] = include_bytes!("../../../keys/roots/1.json");
const ROOT_SIG: &[u8] = include_bytes!("../../../keys/roots/1.sig");
const KEY_AUTH_JSON: &[u8] = include_bytes!("../../../keys/key-auth.json");
const KEY_AUTH_SIG: &[u8] = include_bytes!("../../../keys/key-auth.sig");
const ROOT_PUB: &str = include_str!("../../../keys/product-root.pub");
const RELEASE_PUB: &str = include_str!("../../../keys/product-release.pub");
const TAURI_PUB: &str = include_str!("../../../keys/tauri-updater.pub");
const TAURI_CONF: &str = include_str!("../../../apps/hub/src-tauri/tauri.conf.json");

/// The key line of a minisign `.pub` file.
fn minisign_pub(file: &str) -> PublicKey {
    let mut lines = file.lines();
    assert!(lines.next().unwrap().starts_with("untrusted comment: "));
    PublicKey::parse(lines.next().unwrap()).unwrap()
}

#[test]
fn the_embedded_values_are_root_version_1() {
    let embedded = Embedded::parse(EMBEDDED).unwrap();
    assert_eq!(embedded.root_version(), 1);
    // The embedded root is byte for byte the committed root and signature.
    let raw: serde_json::Value = serde_json::from_slice(EMBEDDED).unwrap();
    assert_eq!(raw["root"]["json"].as_str().unwrap().as_bytes(), ROOT_JSON);
    assert_eq!(raw["root"]["sig"].as_str().unwrap().as_bytes(), ROOT_SIG);
    assert_eq!(raw["revoked_epochs"], serde_json::json!([]));
    assert_eq!(raw["positions"], serde_json::json!([]));
}

#[test]
fn root_1_is_signed_by_the_root_key_and_names_the_release_key() {
    let root_key = minisign_pub(ROOT_PUB);
    let release_key = minisign_pub(RELEASE_PUB);
    let root = Root::parse(ROOT_JSON).unwrap();
    assert_eq!(root.version(), 1);
    assert_eq!(root.key().key_bytes(), root_key.key_bytes());
    verify(&root_key, Purpose::Root, ROOT_JSON, ROOT_SIG).unwrap();
    let epoch = root.epoch(1).unwrap();
    assert_eq!(epoch.key.key_bytes(), release_key.key_bytes());
    assert!(root.expires_at() > root.issued_at());
}

#[test]
fn the_key_authorisation_covers_the_test_app_and_medsim() {
    let root_key = minisign_pub(ROOT_PUB);
    let release_key = minisign_pub(RELEASE_PUB);
    verify(&root_key, Purpose::KeyAuth, KEY_AUTH_JSON, KEY_AUTH_SIG).unwrap();
    let auth = KeyAuthorisation::parse(KEY_AUTH_JSON).unwrap();
    assert_eq!(auth.root_version(), 1);
    assert_eq!(auth.epoch(), 1);
    assert_eq!(auth.key().key_bytes(), release_key.key_bytes());
    let products: Vec<&str> = auth.products().iter().map(|p| p.as_str()).collect();
    assert_eq!(products, ["hub-test-app", "medsim"]);
    let channels: Vec<&str> = auth.channels().iter().map(|c| c.as_str()).collect();
    assert_eq!(channels, ["stable"]);
}

#[test]
fn tauri_conf_carries_the_updater_key() {
    let conf: serde_json::Value = serde_json::from_str(TAURI_CONF).unwrap();
    assert_eq!(
        conf["plugins"]["updater"]["pubkey"].as_str().unwrap(),
        TAURI_PUB.trim_end()
    );
}
