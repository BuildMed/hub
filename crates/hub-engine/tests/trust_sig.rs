//! Minisign Ed25519 signatures over exact bytes, with the purpose in the
//! trusted comment (ADR 0003, "Minisign format"; ADR 0005).

mod common;

use common::TestKey;
use hub_engine::trust::sig::{PublicKey, Purpose, SigError, verify};

const RECORD: &[u8] = include_bytes!("vectors/release-record.json");
const RSIGN_PUB: &str = include_str!("vectors/trust/rsign-ed25519.pub");
const RSIGN_SIG: &[u8] = include_bytes!("vectors/trust/release-record.json.minisig");

fn rsign_key() -> PublicKey {
    PublicKey::parse(RSIGN_PUB.lines().nth(1).unwrap()).unwrap()
}

#[test]
fn a_signature_made_by_rsign2_verifies_over_the_exact_bytes() {
    let key = rsign_key();
    assert_eq!(key.key_id().to_string(), "A388B17ED3084428");
    verify(&key, Purpose::Release, RECORD, RSIGN_SIG).unwrap();
}

#[test]
fn one_changed_byte_fails() {
    let mut changed = RECORD.to_vec();
    let at = changed.iter().position(|&b| b == b'3').unwrap();
    changed[at] = b'4';
    assert_eq!(
        verify(&rsign_key(), Purpose::Release, &changed, RSIGN_SIG),
        Err(SigError::Invalid)
    );
    let mut trailing = RECORD.to_vec();
    trailing.push(b'\n');
    assert_eq!(
        verify(&rsign_key(), Purpose::Release, &trailing, RSIGN_SIG),
        Err(SigError::Invalid)
    );
}

#[test]
fn the_purpose_must_match() {
    assert_eq!(
        verify(&rsign_key(), Purpose::Root, RECORD, RSIGN_SIG),
        Err(SigError::Purpose)
    );
    let key = TestKey::new("release");
    let public = PublicKey::parse(&key.public()).unwrap();
    for comment in [
        "buildmed-hub/release/2",
        "buildmed-hub/release/1 ",
        "timestamp:1 file:release-record.json",
    ] {
        let sig = key.sign(RECORD, comment);
        assert_eq!(
            verify(&public, Purpose::Release, RECORD, sig.as_bytes()),
            Err(SigError::Purpose),
            "{comment}"
        );
    }
}

#[test]
fn a_changed_trusted_comment_fails() {
    let forged = String::from_utf8(RSIGN_SIG.to_vec())
        .unwrap()
        .replace("buildmed-hub/release/1", "buildmed-hub/root/1");
    assert_eq!(
        verify(&rsign_key(), Purpose::Root, RECORD, forged.as_bytes()),
        Err(SigError::Invalid)
    );
}

#[test]
fn the_test_signer_matches_the_format() {
    let key = TestKey::new("release");
    let public = PublicKey::parse(&key.public()).unwrap();
    assert_eq!(public.key_id().to_string(), key.key_id());
    let sig = key.sign(RECORD, Purpose::Release.trusted_comment());
    verify(&public, Purpose::Release, RECORD, sig.as_bytes()).unwrap();
}

#[test]
fn legacy_unhashed_signatures_are_refused() {
    let key = TestKey::new("release");
    let public = PublicKey::parse(&key.public()).unwrap();
    let sig = key.sign_legacy(RECORD, Purpose::Release.trusted_comment());
    assert_eq!(
        verify(&public, Purpose::Release, RECORD, sig.as_bytes()),
        Err(SigError::Algorithm)
    );
}

#[test]
fn only_ed25519_public_keys_parse() {
    // An SLH-DSA key, rsign2 0.7's default.
    let slh = "U0wHPNi08CA7Tc8G5kaj4UKu/HuFrUqEmQXz+MaBoONTk+75mMsdxQa1";
    assert_eq!(PublicKey::parse(slh).unwrap_err(), SigError::Algorithm);
    let good = RSIGN_PUB.lines().nth(1).unwrap();
    for bad in [
        "",
        &good[..good.len() - 4],
        &format!("{good}="),
        &good.replace('R', "$"),
        &format!(" {good}"),
    ] {
        assert_eq!(
            PublicKey::parse(bad).unwrap_err(),
            SigError::Encoding,
            "{bad}"
        );
    }
}

#[test]
fn a_signature_from_another_key_fails() {
    let other = TestKey::new("other");
    let sig = other.sign(RECORD, Purpose::Release.trusted_comment());
    assert_eq!(
        verify(&rsign_key(), Purpose::Release, RECORD, sig.as_bytes()),
        Err(SigError::WrongKey)
    );
}

#[test]
fn the_signature_file_must_be_exactly_one_block() {
    let sig = String::from_utf8(RSIGN_SIG.to_vec()).unwrap();
    let doubled = format!("{sig}{sig}");
    let no_newline = sig.trim_end().to_owned();
    let crlf = sig.replace('\n', "\r\n");
    let extra = format!("{sig}\n");
    let no_untrusted = sig.replacen("untrusted comment: ", "comment: ", 1);
    for bad in [
        doubled,
        no_newline,
        crlf,
        extra,
        no_untrusted,
        String::new(),
    ] {
        assert_eq!(
            verify(&rsign_key(), Purpose::Release, RECORD, bad.as_bytes()),
            Err(SigError::Encoding),
            "{bad:?}"
        );
    }
}
