//! The trust chain at its public seam: `Trust::accept` for new release metadata
//! and `Trust::authorise_launch` for installed builds, over a `TrustStore`
//! (ADR 0003; ADR 0004, "Who advances trust state" and "Before every launch";
//! ADR 0005).

mod common;

use common::*;
use hub_engine::record::Position;
use hub_engine::trust::sig::SigError;
use hub_engine::trust::{Embedded, Evidence, Source, Track, Trust, TrustError};
use serde_json::json;

fn pos(epoch: u64, sequence: u64) -> Position {
    Position { epoch, sequence }
}

/// A hub release that embeds roots 1..=`upto`, nothing else.
fn trust<'a>(p: &Publisher, upto: usize, store: &'a MemStore) -> Trust<&'a MemStore> {
    Trust::new(
        Embedded::parse(&p.embedded(upto, &[], json!([]))).unwrap(),
        store,
    )
}

// ---- Installer and machine anchor ----

#[test]
fn setup_only_raises_the_machine_anchor() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let mut beta = position(1, u64::MAX);
    beta["channel"] = json!("beta");
    let one = Embedded::parse(&p.embedded(1, &[7], json!([position(1, 90), beta]))).unwrap();
    let fresh = one.raised_anchor(None).unwrap().unwrap();
    let mut beta2 = beta.clone();
    beta2["sequence"] = json!(4);
    let two = Embedded::parse(&p.embedded(2, &[8], json!([position(2, 5), beta2]))).unwrap();
    let raised = two.raised_anchor(Some(&fresh)).unwrap().unwrap();
    assert_eq!(two.raised_anchor(Some(&raised)).unwrap().unwrap(), raised);
    assert_eq!(one.raised_anchor(Some(&raised)).unwrap(), None);
    let as_json = |b: &[u8]| serde_json::from_slice::<serde_json::Value>(b).unwrap();
    assert_eq!(
        as_json(&raised),
        as_json(&p.anchor(2, &[1, 7, 8], json!([beta, position(2, 5)])))
    );

    // The same root can ship with higher floors. A missing track must survive.
    let update = Embedded::parse(&p.embedded(2, &[], json!([position(2, 9)]))).unwrap();
    let anchor = update.raised_anchor(Some(&raised)).unwrap();
    assert_eq!(
        as_json(anchor.as_ref().unwrap()),
        as_json(&p.anchor(2, &[1, 7, 8], json!([beta, position(2, 9)])))
    );
    let store = MemStore {
        anchor,
        ..Default::default()
    };
    let hub = trust(&p, 2, &store);
    assert!(matches!(
        hub.accept(&test_track(), &p.evidence("release-2", 2, 8, 2, 2), NOW),
        Err(TrustError::BelowFloor { .. })
    ));
    hub.accept(&test_track(), &p.evidence("release-2", 2, 9, 2, 2), NOW)
        .unwrap();
}

#[test]
fn setup_refuses_invalid_or_forked_anchors_and_unreadable_unions() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let embedded = Embedded::parse(&p.embedded(2, &[], json!([position(1, 1)]))).unwrap();
    let mut fork = Publisher::new();
    fork.roots.clear();
    fork.root_keys.clear();
    fork.push_root("other", &[(1, "release-1", "authorised")]);
    let mut bad =
        json!({"schema":1, "positions":[], "revoked_epochs":[], "root":stored(&p.roots[0])});
    bad["root"]["sig"] = json!("broken");
    for bytes in [
        vec![],
        b"{}".to_vec(),
        serde_json::to_vec(&bad).unwrap(),
        fork.anchor(1, &[], json!([])),
        p.anchor(1, &[2, 1], json!([])),
        p.anchor(1, &[], json!([position(1, 1), position(1, 2)])),
    ] {
        assert!(embedded.raised_anchor(Some(&bytes)).is_err());
    }
    let positions: Vec<_> = (0..4096)
        .map(|i| {
            let mut t = position(1, 1);
            t["product"] = json!(format!("test-{i}"));
            t
        })
        .collect();
    let full = p.anchor(1, &[], json!(positions));
    assert!(
        Embedded::parse(&p.embedded(2, &[], json!([])))
            .unwrap()
            .raised_anchor(Some(&full))
            .is_ok()
    );
    assert!(embedded.raised_anchor(Some(&full)).is_err());
}

// ---- Signatures and keys ----

#[test]
fn accepts_a_release_under_the_embedded_root() {
    let p = Publisher::new();
    let store = MemStore::default();
    let accepted = trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("release-1", 1, 3, 1, 1), NOW)
        .unwrap();
    assert_eq!(accepted.record().position(), pos(1, 3));
    assert_eq!(accepted.record().product().as_str(), "hub-test-app");
}

#[test]
fn refuses_a_record_changed_after_signing() {
    let p = Publisher::new();
    let store = MemStore::default();
    let mut evidence = p.evidence("release-1", 1, 3, 1, 1);
    let text = String::from_utf8(evidence.record.bytes).unwrap();
    evidence.record.bytes = text
        .replace("\"sequence\": 3", "\"sequence\": 4")
        .into_bytes();
    assert_eq!(
        trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::Signature {
            what: "release record",
            error: SigError::Invalid
        }
    );
}

#[test]
fn refuses_a_record_signed_by_a_key_the_root_never_authorised() {
    let p = Publisher::new();
    let store = MemStore::default();
    // A key authorisation for an unlisted key, signed by the real root.
    let err = trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("intruder", 1, 3, 1, 1), NOW)
        .unwrap_err();
    assert_eq!(err, TrustError::KeyNotAuthorised);
}

#[test]
fn refuses_a_key_authorisation_not_signed_by_the_root() {
    let p = Publisher::new();
    let store = MemStore::default();
    let release = TestKey::new("release-1");
    let mut evidence = p.evidence("release-1", 1, 3, 1, 1);
    evidence.key_auth = sign_value(&key_auth_json(1, 1, &release), &release, KEY_AUTH);
    assert_eq!(
        trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::Signature {
            what: "key authorisation",
            error: SigError::WrongKey
        }
    );
}

#[test]
fn refuses_a_record_whose_key_or_epoch_differs_from_its_authorisation() {
    let p = Publisher::new();
    let store = MemStore::default();
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 3);
    record["epoch"] = json!(2);
    let evidence = p.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    assert_eq!(
        trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::KeyMismatch
    );
}

#[test]
fn refuses_a_product_or_channel_outside_the_keys_scope() {
    let p = Publisher::new();
    let store = MemStore::default();
    let release = TestKey::new("release-1");
    for (field, value) in [
        ("products", json!(["medsim"])),
        ("channels", json!(["beta"])),
    ] {
        let mut auth = key_auth_json(1, 1, &release);
        auth[field] = value;
        let evidence = p.evidence_with(&release, auth, record_value(&release, 1, 3), 1, 1);
        assert_eq!(
            trust(&p, 1, &store)
                .accept(&test_track(), &evidence, NOW)
                .unwrap_err(),
            TrustError::OutOfScope,
            "{field}"
        );
    }
}

/// An authorisation signed before `development` existed doesn't cover it, and
/// one that names both keeps the two tracks apart.
#[test]
fn development_needs_its_own_authorisation_and_keeps_its_own_floor() {
    use hub_engine::id::Channel;
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let release = TestKey::new("release-1");
    let mut development = test_track();
    development.channel = Channel::development();
    let evidence = |channel: &str, sequence, channels| {
        let mut auth = key_auth_json(1, 1, &release);
        auth["channels"] = channels;
        let mut record = record_value(&release, 1, sequence);
        record["channel"] = json!(channel);
        p.evidence_with(&release, auth, record, 1, 1)
    };
    assert_eq!(
        t.accept(
            &development,
            &evidence("development", 1, json!(["stable"])),
            NOW
        )
        .unwrap_err(),
        TrustError::OutOfScope
    );
    let both = json!(["development", "stable"]);
    t.accept(&test_track(), &evidence("stable", 9, both.clone()), NOW)
        .unwrap();
    // `stable` at 9 doesn't hold `development` back, and neither track takes
    // the other's record.
    let first = evidence("development", 1, both.clone());
    t.accept(&development, &first, NOW).unwrap();
    assert_eq!(
        t.accept(&test_track(), &first, NOW),
        Err(TrustError::WrongTrack)
    );
    t.accept(&development, &evidence("development", 7, both), NOW)
        .unwrap();
    assert!(matches!(
        t.accept(&development, &first, NOW),
        Err(TrustError::BelowFloor { .. })
    ));
}

// ---- One release key per channel ----

/// Root 2 adds a second release key beside the first, under the same root key.
fn two_keys() -> Publisher {
    let mut p = Publisher::new();
    p.push_root(
        "root-1",
        &[
            (1, "release-1", "authorised"),
            (2, "release-2", "authorised"),
        ],
    );
    p
}

fn on(channel: &str) -> Track {
    let mut track = test_track();
    track.channel = hub_engine::id::Channel::parse(channel).unwrap();
    track
}

/// A `channel` release at (epoch, sequence), signed by that epoch's key, whose
/// authorisation from root `auth_root` names only `scope`.
fn one_channel(
    p: &Publisher,
    (epoch, sequence): (u64, u64),
    channel: &str,
    scope: &str,
    auth_root: usize,
) -> Evidence {
    let release = TestKey::new(&format!("release-{epoch}"));
    let mut auth = key_auth_json(auth_root as u64, epoch, &release);
    auth["channels"] = json!([scope]);
    let mut record = record_value(&release, epoch, sequence);
    record["channel"] = json!(channel);
    p.evidence_with(&release, auth, record, auth_root, p.roots.len())
}

#[test]
fn two_live_keys_each_sign_only_their_own_channel() {
    let p = two_keys();
    let store = MemStore::default();
    // A hub that shipped with root 1 learns root 2 from the download.
    let t = trust(&p, 1, &store);
    let (stable, development) = (on("stable"), on("development"));
    // The first key's authorisation from root 1 still counts under root 2.
    let first = one_channel(&p, (1, 5), "stable", "stable", 1);
    let second = one_channel(&p, (2, 1), "development", "development", 2);
    t.accept(&stable, &first, NOW).unwrap();
    t.accept(&development, &second, NOW).unwrap();
    t.authorise_launch(&first, DESCRIPTOR).unwrap();
    t.authorise_launch(&second, DESCRIPTOR).unwrap();

    for (track, at, scope, auth_root) in [
        (&development, (1, 6), "stable", 1),
        (&stable, (2, 6), "development", 2),
    ] {
        let crossed = one_channel(&p, at, track.channel.as_str(), scope, auth_root);
        assert_eq!(
            t.accept(track, &crossed, NOW).unwrap_err(),
            TrustError::OutOfScope
        );
        assert_eq!(
            t.authorise_launch(&crossed, DESCRIPTOR).unwrap_err(),
            TrustError::OutOfScope
        );
    }
    // Nor can the second key borrow the first one's authorisation.
    let mut borrowed = one_channel(&p, (2, 6), "stable", "development", 2);
    borrowed.key_auth = first.key_auth.clone();
    assert!(matches!(
        t.accept(&stable, &borrowed, NOW),
        Err(TrustError::Signature { .. })
    ));
}

#[test]
fn revoking_the_development_key_leaves_stable_alone() {
    let mut p = two_keys();
    let store = MemStore::default();
    let (stable, development) = (on("stable"), on("development"));
    let old = one_channel(&p, (2, 40), "development", "development", 2);
    trust(&p, 1, &store)
        .accept(&development, &old, NOW)
        .unwrap();

    p.push_root(
        "root-1",
        &[
            (1, "release-1", "authorised"),
            (2, "release-2", "revoked"),
            (3, "release-3", "authorised"),
        ],
    );
    let t = trust(&p, 1, &store);
    // Any track's download carries the revocation.
    let release = one_channel(&p, (1, 5), "stable", "stable", 1);
    t.accept(&stable, &release, NOW).unwrap();
    t.authorise_launch(&release, DESCRIPTOR).unwrap();
    assert_eq!(
        t.authorise_launch(&old, DESCRIPTOR).unwrap_err(),
        TrustError::EpochRevoked
    );
    let next = one_channel(&p, (2, 41), "development", "development", 2);
    assert_eq!(
        t.accept(&development, &next, NOW).unwrap_err(),
        TrustError::EpochRevoked
    );
    // Its replacement starts again at sequence 1.
    let new = one_channel(&p, (3, 1), "development", "development", 3);
    t.accept(&development, &new, NOW).unwrap();
    t.accept(&stable, &release, NOW).unwrap();
}

#[test]
fn stable_can_stay_on_the_first_epoch_or_move_past_the_second() {
    let mut p = two_keys();
    let store = MemStore::default();
    let (stable, development) = (on("stable"), on("development"));
    let t = trust(&p, 1, &store);
    let old = one_channel(&p, (1, 50), "stable", "stable", 1);
    t.accept(&stable, &old, NOW).unwrap();
    let daily = |p: &Publisher, n| one_channel(p, (2, n), "development", "development", 2);
    t.accept(&development, &daily(&p, 90), NOW).unwrap();
    // A higher epoch on `development` doesn't hold `stable` back.
    t.accept(
        &stable,
        &one_channel(&p, (1, 51), "stable", "stable", 1),
        NOW,
    )
    .unwrap();

    p.push_root(
        "root-1",
        &[
            (1, "release-1", "retired"),
            (2, "release-2", "authorised"),
            (3, "release-3", "authorised"),
        ],
    );
    let moved = one_channel(&p, (3, 1), "stable", "stable", 3);
    t.accept(&stable, &moved, NOW).unwrap();
    assert_eq!(
        t.accept(
            &stable,
            &one_channel(&p, (1, 52), "stable", "stable", 1),
            NOW
        )
        .unwrap_err(),
        TrustError::EpochRetired
    );
    t.authorise_launch(&old, DESCRIPTOR).unwrap();
    // `development` keeps its epoch and its numbering.
    t.accept(&development, &daily(&p, 91), NOW).unwrap();
}

// ---- The hub version a build needs ----

#[test]
fn a_build_that_needs_a_newer_hub_neither_installs_nor_starts() {
    use hub_engine::record::HubVersion;
    let p = Publisher::new();
    let store = MemStore::default();
    let hub = |version: &str| trust(&p, 1, &store).as_hub(HubVersion::parse(version).unwrap());
    let release = TestKey::new("release-1");
    let needs = |version: &str, sequence| {
        let mut record = record_value(&release, 1, sequence);
        record["min_hub_version"] = json!(version);
        p.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1)
    };
    let new = needs("0.10.0", 2);
    // Compared as numbers: 0.9 is older than 0.10.
    let refused = TrustError::HubTooOld {
        needed: HubVersion::parse("0.10.0").unwrap(),
        hub: HubVersion::parse("0.9.9").unwrap(),
    };
    let old = hub("0.9.9");
    assert_eq!(old.accept(&test_track(), &new, NOW), Err(refused.clone()));
    assert_eq!(old.authorise_launch(&new, DESCRIPTOR), Err(refused));
    // Whatever its descriptor looks like: this hub needn't be able to read it.
    let newer = br#"{"schema":2}"#;
    let mut record = record_value(&release, 1, 2);
    record["min_hub_version"] = json!("0.10.0");
    record["descriptor"]["size"] = json!(newer.len());
    record["descriptor"]["blake3"] = json!(blake3::hash(newer).to_hex().as_str());
    let unreadable = p.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    assert!(matches!(
        old.authorise_launch(&unreadable, newer),
        Err(TrustError::HubTooOld { .. })
    ));
    // A refused build raises no floor: the one this hub can run still installs.
    old.accept(&test_track(), &needs("0.9.9", 1), NOW).unwrap();
    // It can still be removed.
    old.verify_managed_evidence(&new, DESCRIPTOR).unwrap();

    for version in ["0.10.0", "1.0.0"] {
        let hub = hub(version);
        hub.accept(&test_track(), &new, NOW).unwrap();
        hub.authorise_launch(&new, DESCRIPTOR).unwrap();
    }
    // A record nobody signed is refused for that, not for its version.
    let mut unsigned = needs("0.10.0", 3);
    unsigned.record.signature = new.record.signature.clone();
    assert!(matches!(
        old.accept(&test_track(), &unsigned, NOW),
        Err(TrustError::Signature { .. })
    ));
}

/// A build this hub is too old for still brings the revocation it carries.
#[test]
fn a_refused_newer_build_still_revokes() {
    use hub_engine::record::HubVersion;
    let mut p = Publisher::new();
    let store = MemStore::default();
    let old = p.evidence("release-1", 1, 1, 1, 1);
    trust(&p, 1, &store)
        .authorise_launch(&old, DESCRIPTOR)
        .unwrap();
    p.push_root(
        "root-1",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let key = TestKey::new("release-2");
    let mut record = record_value(&key, 2, 1);
    record["min_hub_version"] = json!("0.10.0");
    let new = p.evidence_with(&key, key_auth_json(2, 2, &key), record, 2, 2);
    let hub = || trust(&p, 1, &store).as_hub(HubVersion::parse("0.9.0").unwrap());
    assert!(matches!(
        hub().accept(&test_track(), &new, NOW),
        Err(TrustError::HubTooOld { .. })
    ));
    assert!(matches!(
        hub().authorise_launch(&old, DESCRIPTOR),
        Err(TrustError::EpochRevoked)
    ));
}

// ---- Root rotation ----

#[test]
fn a_rotation_signed_by_the_old_and_new_root_is_followed() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "retired"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    // The hub embeds only root 1; the evidence carries root 2.
    let accepted = trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("release-2", 2, 1, 2, 2), NOW)
        .unwrap();
    assert_eq!(accepted.record().position(), pos(2, 1));
}

#[test]
fn a_rotation_signed_by_only_one_root_is_refused() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let json = String::from_utf8(p.roots[1].bytes.clone()).unwrap();
    let (old, new) = (&p.root_keys[0], &p.root_keys[1]);
    for (label, sig) in [
        ("new only", new.sign(json.as_bytes(), ROOT)),
        ("old only", old.sign(json.as_bytes(), ROOT)),
        (
            "swapped",
            new.sign(json.as_bytes(), ROOT) + &old.sign(json.as_bytes(), ROOT),
        ),
    ] {
        let mut evidence = p.evidence("release-1", 1, 3, 1, 2);
        evidence.roots[1].signature = sig.into_bytes();
        let store = MemStore::default();
        let err = trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err();
        assert!(
            matches!(
                err,
                TrustError::RootSignature {
                    from: Source::Evidence,
                    version: 2,
                    ..
                }
            ),
            "{label}: {err:?}"
        );
    }
}

#[test]
fn roots_are_walked_one_version_at_a_time() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    p.push_root("root-3", &[(1, "release-1", "authorised")]);
    let store = MemStore::default();
    // Roots 1 and 3, without 2.
    let mut evidence = p.evidence("release-1", 1, 3, 3, 3);
    evidence.roots.remove(1);
    assert_eq!(
        trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::EvidenceRoots
    );
}

#[test]
fn a_root_at_or_below_the_embedded_version_must_match_the_history() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let store = MemStore::default();
    // A different, validly signed root 1.
    let other = sign_root(
        &root_json(
            1,
            &p.root_keys[0],
            &[(1, &TestKey::new("release-1"), "retired")],
        ),
        None,
        &p.root_keys[0],
    );
    let mut evidence = p.evidence("release-1", 1, 3, 2, 2);
    evidence.roots[0] = other;
    assert_eq!(
        trust(&p, 2, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::RootNotInHistory {
            from: Source::Evidence,
            version: 1
        }
    );
}

#[test]
fn a_root_that_drops_an_epoch_or_moves_one_backwards_is_refused() {
    for epochs in [
        vec![(2, "release-2", "authorised")],
        vec![
            (1, "release-1", "authorised"),
            (2, "release-2", "authorised"),
        ],
        vec![(1, "release-2", "retired")],
    ] {
        let mut p = Publisher::new();
        p.push_root("root-2", &[(1, "release-1", "retired")]);
        p.push_root("root-3", &epochs);
        let store = MemStore::default();
        let err = trust(&p, 1, &store)
            .accept(&test_track(), &p.evidence("release-1", 1, 3, 1, 3), NOW)
            .unwrap_err();
        assert_eq!(
            err,
            TrustError::RootTransition {
                from: Source::Evidence,
                version: 3
            },
            "{epochs:?}"
        );
    }
}

#[test]
fn two_different_roots_for_one_version_are_refused() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let mut q = Publisher::new();
    q.push_root("root-2", &[(1, "release-1", "retired")]);
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 3, 2, 2), NOW)
        .unwrap();
    // The checkpoint now holds p's root 2; q's is just as validly signed.
    assert_eq!(
        t.accept(&test_track(), &q.evidence("release-1", 1, 3, 2, 2), NOW)
            .unwrap_err(),
        TrustError::RootConflict { version: 2 }
    );
}

// ---- Epoch status ----

#[test]
fn a_retired_epoch_takes_no_new_releases_but_still_launches() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "retired"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let t = trust(&p, 2, &store);
    let old = p.evidence("release-1", 1, 3, 1, 1);
    assert_eq!(
        t.accept(&test_track(), &old, NOW).unwrap_err(),
        TrustError::EpochRetired
    );
    t.authorise_launch(&old, DESCRIPTOR).unwrap();
}

#[test]
fn a_revoked_epoch_neither_updates_nor_launches() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let t = trust(&p, 2, &store);
    let old = p.evidence("release-1", 1, 3, 1, 1);
    assert_eq!(
        t.accept(&test_track(), &old, NOW).unwrap_err(),
        TrustError::EpochRevoked
    );
    assert_eq!(
        t.authorise_launch(&old, DESCRIPTOR).unwrap_err(),
        TrustError::EpochRevoked
    );
}

#[test]
fn an_epoch_revoked_by_any_local_source_stays_revoked() {
    let p = Publisher::new();
    // Root 1 still says "authorised", but the anchor lists epoch 1 as revoked.
    let store = MemStore {
        anchor: Some(p.anchor(1, &[1], json!([]))),
        ..MemStore::default()
    };
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 3, 1, 1);
    assert_eq!(
        t.authorise_launch(&evidence, DESCRIPTOR).unwrap_err(),
        TrustError::EpochRevoked
    );
    let embedded = Embedded::parse(&p.embedded(1, &[1], json!([]))).unwrap();
    let store = MemStore::default();
    assert_eq!(
        Trust::new(embedded, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::EpochRevoked
    );
}

#[test]
fn an_epoch_the_newest_root_doesnt_list_is_refused() {
    let p = Publisher::new();
    let store = MemStore::default();
    let release = TestKey::new("release-1");
    // Root 1 authorises epoch 1 only; this authorisation claims epoch 7 for the same key.
    let evidence = p.evidence_with(
        &release,
        key_auth_json(1, 7, &release),
        record_value(&release, 7, 1),
        1,
        1,
    );
    assert_eq!(
        trust(&p, 1, &store)
            .accept(&test_track(), &evidence, NOW)
            .unwrap_err(),
        TrustError::KeyNotAuthorised
    );
}

#[test]
fn a_newer_root_found_at_launch_is_kept_whatever_the_verdict() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    // A build from epoch 2 carries root 2, which revokes epoch 1.
    t.authorise_launch(&p.evidence("release-2", 2, 1, 2, 2), DESCRIPTOR)
        .unwrap();
    // An epoch 1 build carrying only root 1 is now refused.
    let old = p.evidence("release-1", 1, 3, 1, 1);
    assert_eq!(
        t.authorise_launch(&old, DESCRIPTOR).unwrap_err(),
        TrustError::EpochRevoked
    );
    // Also when the build that taught it was itself refused.
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let mut taught = p.evidence("release-1", 1, 3, 1, 2);
    taught.record.bytes.push(b' ');
    assert!(t.authorise_launch(&taught, DESCRIPTOR).is_err());
    assert_eq!(
        t.authorise_launch(&old, DESCRIPTOR).unwrap_err(),
        TrustError::EpochRevoked
    );
}

// ---- Anti-rollback ----

#[test]
fn a_lower_position_is_refused_and_the_same_one_accepted() {
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 5, 1, 1), NOW)
        .unwrap();
    assert_eq!(
        t.accept(&test_track(), &p.evidence("release-1", 1, 4, 1, 1), NOW)
            .unwrap_err(),
        TrustError::BelowFloor {
            floor: pos(1, 5),
            position: pos(1, 4)
        }
    );
    t.accept(&test_track(), &p.evidence("release-1", 1, 5, 1, 1), NOW)
        .unwrap();
}

#[test]
fn a_new_epoch_starts_its_own_sequence() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[
            (1, "release-1", "authorised"),
            (2, "release-2", "authorised"),
        ],
    );
    let store = MemStore::default();
    let t = trust(&p, 2, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 9, 2, 2), NOW)
        .unwrap();
    t.accept(&test_track(), &p.evidence("release-2", 2, 1, 2, 2), NOW)
        .unwrap();
    assert!(matches!(
        t.accept(&test_track(), &p.evidence("release-1", 1, 10, 2, 2), NOW),
        Err(TrustError::BelowFloor { .. })
    ));
}

#[test]
fn the_floor_survives_a_restart_and_is_per_track() {
    let p = Publisher::new();
    let store = MemStore::default();
    trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("release-1", 1, 5, 1, 1), NOW)
        .unwrap();
    let t = trust(&p, 1, &store);
    assert!(matches!(
        t.accept(&test_track(), &p.evidence("release-1", 1, 4, 1, 1), NOW),
        Err(TrustError::BelowFloor { .. })
    ));
    // Another platform has its own floor.
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 1);
    record["arch"] = json!("aarch64");
    let evidence = p.evidence_with(&release, key_auth_json(1, 1, &release), record, 1, 1);
    let mut other = test_track();
    other.arch = hub_engine::record::Arch::Aarch64;
    t.accept(&other, &evidence, NOW).unwrap();
}

#[test]
fn the_floor_is_the_highest_of_embedded_anchor_and_checkpoint() {
    let p = Publisher::new();
    let evidence = |seq| p.evidence("release-1", 1, seq, 1, 1);
    let below = |r: Result<_, TrustError>| matches!(r, Err(TrustError::BelowFloor { .. }));

    // The anchor is higher than the checkpoint.
    let store = MemStore {
        anchor: Some(p.anchor(1, &[], json!([position(1, 7)]))),
        ..MemStore::default()
    };
    store
        .checkpoint
        .replace(Some(checkpoint(&[], json!([position(1, 2)]))));
    let t = trust(&p, 1, &store);
    assert!(below(t.accept(&test_track(), &evidence(6), NOW)));
    t.accept(&test_track(), &evidence(7), NOW).unwrap();

    // The checkpoint is higher than the anchor.
    let store = MemStore {
        anchor: Some(p.anchor(1, &[], json!([position(1, 2)]))),
        ..MemStore::default()
    };
    store
        .checkpoint
        .replace(Some(checkpoint(&[], json!([position(1, 7)]))));
    assert!(below(trust(&p, 1, &store).accept(
        &test_track(),
        &evidence(6),
        NOW
    )));

    // The embedded values are highest.
    let store = MemStore::default();
    let embedded = Embedded::parse(&p.embedded(1, &[], json!([position(1, 9)]))).unwrap();
    assert!(below(Trust::new(embedded, &store).accept(
        &test_track(),
        &evidence(8),
        NOW
    )));
}

#[test]
fn installed_builds_launch_below_the_floor() {
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 5, 1, 1), NOW)
        .unwrap();
    t.authorise_launch(&p.evidence("release-1", 1, 4, 1, 1), DESCRIPTOR)
        .unwrap();
}

// ---- Expiry ----

#[test]
fn expired_metadata_is_refused_but_still_launches() {
    let mut p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 3, 1, 1);
    // The vector record expires at 1_798_156_800.
    assert_eq!(
        t.accept(&test_track(), &evidence, 1_798_156_800)
            .unwrap_err(),
        TrustError::Expired("release record")
    );
    t.authorise_launch(&evidence, DESCRIPTOR).unwrap();

    let release = TestKey::new("release-1");
    let mut auth = key_auth_json(1, 1, &release);
    auth["expires_at"] = json!(NOW);
    let evidence = p.evidence_with(&release, auth, record_value(&release, 1, 3), 1, 1);
    assert_eq!(
        t.accept(&test_track(), &evidence, NOW).unwrap_err(),
        TrustError::Expired("key authorisation")
    );
    t.authorise_launch(&evidence, DESCRIPTOR).unwrap();

    // Root 2 expires at LATER; with the clock past it, no new metadata.
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let mut record = record_value(&release, 1, 3);
    record["expires_at"] = json!(LATER + 10);
    let mut auth = key_auth_json(2, 1, &release);
    auth["expires_at"] = json!(LATER + 10);
    let evidence = p.evidence_with(&release, auth, record, 2, 2);
    assert_eq!(
        t.accept(&test_track(), &evidence, LATER).unwrap_err(),
        TrustError::Expired("root")
    );
    t.authorise_launch(&evidence, DESCRIPTOR).unwrap();
}

// ---- Local state ----

#[test]
fn an_anchor_root_that_cant_be_verified_blocks_everything() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    p.push_root("root-3", &[(1, "release-1", "authorised")]);
    // The anchor names root 3, but nothing local holds root 2 to walk to it.
    let store = MemStore {
        anchor: Some(p.anchor(3, &[], json!([]))),
        ..MemStore::default()
    };
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 3, 1, 1);
    let unverified = TrustError::RootUnverified {
        from: Source::Anchor,
        version: 3,
    };
    assert_eq!(
        t.accept(&test_track(), &evidence, NOW).unwrap_err(),
        unverified
    );
    assert_eq!(
        t.authorise_launch(&evidence, DESCRIPTOR).unwrap_err(),
        unverified
    );
}

#[test]
fn an_anchor_without_root_bytes_blocks_everything() {
    let p = Publisher::new();
    let mut anchor: serde_json::Value =
        serde_json::from_slice(&p.anchor(1, &[], json!([]))).unwrap();
    anchor.as_object_mut().unwrap().remove("root");
    let store = MemStore {
        anchor: Some(serde_json::to_vec(&anchor).unwrap()),
        ..MemStore::default()
    };
    let err = trust(&p, 1, &store)
        .authorise_launch(&p.evidence("release-1", 1, 3, 1, 1), DESCRIPTOR)
        .unwrap_err();
    assert!(
        matches!(
            err,
            TrustError::Document {
                from: Source::Anchor,
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn a_corrupt_checkpoint_is_an_error_not_a_reset() {
    let p = Publisher::new();
    let store = MemStore::default();
    store.checkpoint.replace(Some(b"{".to_vec()));
    let err = trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("release-1", 1, 3, 1, 1), NOW)
        .unwrap_err();
    assert!(
        matches!(
            err,
            TrustError::Document {
                from: Source::Checkpoint,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(store.checkpoint.borrow().as_deref(), Some(&b"{"[..]));
}

#[test]
fn the_checkpoint_carries_roots_above_the_embedded_one() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "retired"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    trust(&p, 1, &store)
        .accept(&test_track(), &p.evidence("release-2", 2, 1, 2, 2), NOW)
        .unwrap();
    // A later run with no root 2 in hand still knows epoch 1 is retired. Only
    // the saved root says so: retirement isn't in any revocation list.
    let t = trust(&p, 1, &store);
    assert_eq!(
        t.accept(&test_track(), &p.evidence("release-1", 1, 3, 1, 1), NOW)
            .unwrap_err(),
        TrustError::EpochRetired
    );
}

#[test]
fn nothing_is_written_when_nothing_is_learnt() {
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 3, 1, 1);
    t.authorise_launch(&evidence, DESCRIPTOR).unwrap();
    assert_eq!(*store.writes.borrow(), 0);
    t.accept(&test_track(), &evidence, NOW).unwrap();
    t.accept(&test_track(), &evidence, NOW).unwrap();
    assert_eq!(*store.writes.borrow(), 1);
}

// ---- Launch evidence ----

#[test]
fn a_launch_checks_the_descriptor_against_the_record() {
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 3, 1, 1);
    let launch = t.authorise_launch(&evidence, DESCRIPTOR).unwrap();
    assert_eq!(launch.record().build_id().as_str(), "2026.12.18-0001");
    assert_eq!(launch.descriptor().files().len(), 3);

    let mut changed = DESCRIPTOR.to_vec();
    let at = changed.len() - 2;
    changed[at] = b' ';
    assert_eq!(
        t.authorise_launch(&evidence, &changed).unwrap_err(),
        TrustError::DescriptorMismatch
    );
}

#[test]
fn launch_evidence_must_carry_every_root_up_to_its_authorisation() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let store = MemStore::default();
    let t = trust(&p, 2, &store);
    // Authorised by root 2, carrying only root 1.
    assert_eq!(
        t.authorise_launch(&p.evidence("release-1", 1, 3, 2, 1), DESCRIPTOR)
            .unwrap_err(),
        TrustError::EvidenceRoots
    );
    // No roots at all.
    assert_eq!(
        t.authorise_launch(&p.evidence("release-1", 1, 3, 1, 0), DESCRIPTOR)
            .unwrap_err(),
        TrustError::EvidenceRoots
    );
}

fn checkpoint(revoked: &[u64], positions: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema": 1,
        "root_version": 0,
        "roots": [],
        "revoked_epochs": revoked,
        "positions": positions,
    }))
    .unwrap()
}

// ---- Council round 1 ----

#[test]
fn roots_are_learnt_even_when_the_key_authorisation_is_malformed() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let mut taught = p.evidence("release-2", 2, 1, 2, 2);
    taught.key_auth.bytes.clear();
    assert!(matches!(
        t.authorise_launch(&taught, DESCRIPTOR),
        Err(TrustError::Document { .. })
    ));
    assert_eq!(
        t.authorise_launch(&p.evidence("release-1", 1, 3, 1, 1), DESCRIPTOR)
            .unwrap_err(),
        TrustError::EpochRevoked
    );
}

#[test]
fn a_known_root_with_a_bad_signature_file_is_refused() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 3, 2, 2), NOW)
        .unwrap();
    // The same root 2, now cached in the checkpoint, with no signatures.
    let mut evidence = p.evidence("release-1", 1, 3, 2, 2);
    evidence.roots[1].signature.clear();
    assert!(matches!(
        t.authorise_launch(&evidence, DESCRIPTOR),
        Err(TrustError::RootSignature {
            from: Source::Evidence,
            version: 2,
            ..
        })
    ));
}

#[test]
fn a_root_signature_file_over_the_size_limit_is_refused() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let mut evidence = p.evidence("release-1", 1, 3, 2, 2);
    let sig = String::from_utf8(evidence.roots[1].signature.clone()).unwrap();
    let padded = sig.replacen(
        "untrusted comment: ",
        &format!("untrusted comment: {}", "x".repeat(8192)),
        1,
    );
    evidence.roots[1].signature = padded.into_bytes();
    let store = MemStore::default();
    assert!(matches!(
        trust(&p, 1, &store).accept(&test_track(), &evidence, NOW),
        Err(TrustError::RootSignature {
            error: SigError::Encoding,
            ..
        })
    ));
    assert_eq!(*store.writes.borrow(), 0);
}

#[test]
fn an_anchor_root_can_be_reached_through_the_builds_roots() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    p.push_root("root-3", &[(1, "release-1", "authorised")]);
    let store = MemStore {
        anchor: Some(p.anchor(3, &[], json!([]))),
        ..MemStore::default()
    };
    trust(&p, 1, &store)
        .authorise_launch(&p.evidence("release-1", 1, 3, 3, 3), DESCRIPTOR)
        .unwrap();
}

#[test]
fn a_key_that_only_shares_an_authorised_key_id_is_refused() {
    let p = Publisher::new();
    let real = TestKey::new("release-1");
    let spoof = TestKey::spoofing("attacker", &real);
    assert_eq!(spoof.key_id(), real.key_id());
    // Even with a key authorisation signed by the root key itself.
    let evidence = p.evidence_with(
        &spoof,
        key_auth_json(1, 1, &spoof),
        record_value(&spoof, 1, 3),
        1,
        1,
    );
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    assert_eq!(
        t.accept(&test_track(), &evidence, NOW).unwrap_err(),
        TrustError::KeyNotAuthorised
    );
    assert_eq!(
        t.authorise_launch(&evidence, DESCRIPTOR).unwrap_err(),
        TrustError::KeyNotAuthorised
    );
}

#[test]
fn new_metadata_needs_an_authorisation_from_the_current_root_key() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[
            (1, "release-1", "authorised"),
            (2, "release-2", "authorised"),
        ],
    );
    let store = MemStore::default();
    let t = trust(&p, 2, &store);
    // Signed by root 1's key, which root 2 replaced.
    let old = p.evidence("release-1", 1, 3, 1, 1);
    assert_eq!(
        t.accept(&test_track(), &old, NOW).unwrap_err(),
        TrustError::StaleKeyAuthorisation
    );
    t.authorise_launch(&old, DESCRIPTOR).unwrap();
    t.accept(&test_track(), &p.evidence("release-1", 1, 3, 2, 2), NOW)
        .unwrap();
}

#[test]
fn a_key_authorisation_from_a_root_that_had_retired_the_epoch_is_refused() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "retired"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    // Root 2 signs an authorisation for epoch 1, which it lists as retired.
    let evidence = p.evidence("release-1", 1, 3, 2, 2);
    assert_eq!(
        trust(&p, 2, &store)
            .authorise_launch(&evidence, DESCRIPTOR)
            .unwrap_err(),
        TrustError::KeyNotAuthorised
    );
}

#[test]
fn a_bad_root_in_the_checkpoint_blocks_everything() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let mut root = p.roots[1].clone();
    root.signature = p.root_keys[1].sign(&root.bytes, ROOT).into_bytes();
    let store = MemStore::default();
    store.checkpoint.replace(Some(
        serde_json::to_vec(&json!({
            "schema": 1,
            "root_version": 2,
            "roots": [stored(&root)],
            "revoked_epochs": [],
            "positions": [],
        }))
        .unwrap(),
    ));
    let err = trust(&p, 1, &store)
        .authorise_launch(&p.evidence("release-1", 1, 3, 1, 1), DESCRIPTOR)
        .unwrap_err();
    assert!(
        matches!(
            err,
            TrustError::RootSignature {
                from: Source::Checkpoint,
                version: 2,
                ..
            }
        ),
        "{err:?}"
    );
}

// ---- Council round 2 ----

#[test]
fn the_verified_roots_before_a_bad_one_are_kept() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    p.push_root(
        "root-3",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    // Roots 1 and 2 verify; root 3's signatures don't.
    let mut taught = p.evidence("release-2", 2, 1, 2, 3);
    taught.roots[2].signature = p.root_keys[2]
        .sign(&taught.roots[2].bytes, ROOT)
        .into_bytes();
    assert!(matches!(
        t.authorise_launch(&taught, DESCRIPTOR),
        Err(TrustError::RootSignature { version: 3, .. })
    ));
    assert_eq!(
        t.authorise_launch(&p.evidence("release-1", 1, 3, 1, 1), DESCRIPTOR)
            .unwrap_err(),
        TrustError::EpochRevoked
    );
}

#[test]
fn a_downgraded_hub_keeps_learnt_revocations_and_fails_closed() {
    let mut p = Publisher::new();
    p.push_root(
        "root-2",
        &[(1, "release-1", "revoked"), (2, "release-2", "authorised")],
    );
    let store = MemStore::default();
    let old_build = p.evidence("release-1", 1, 3, 1, 1);
    // Hub A (embeds root 1) learns root 2 from a build.
    trust(&p, 1, &store)
        .authorise_launch(&p.evidence("release-2", 2, 1, 2, 2), DESCRIPTOR)
        .unwrap();
    // Hub B (embeds root 2) runs and compacts the checkpoint.
    trust(&p, 2, &store)
        .accept(&test_track(), &p.evidence("release-2", 2, 2, 2, 2), NOW)
        .unwrap();
    // Back on hub A, which can't reach root 2 on its own: it fails closed
    // rather than launching the revoked epoch.
    let unverified = TrustError::RootUnverified {
        from: Source::Checkpoint,
        version: 2,
    };
    let a = trust(&p, 1, &store);
    assert_eq!(
        a.authorise_launch(&old_build, DESCRIPTOR).unwrap_err(),
        unverified
    );
    // The revocation itself survived the compaction too.
    let checkpoint: serde_json::Value =
        serde_json::from_slice(store.checkpoint.borrow().as_ref().unwrap()).unwrap();
    assert_eq!(checkpoint["revoked_epochs"], json!([1]));
    // A build that carries root 2 brings the missing bytes with it.
    a.authorise_launch(&p.evidence("release-2", 2, 1, 2, 2), DESCRIPTOR)
        .unwrap();
}

#[test]
fn a_hub_update_replaces_a_forked_root_in_the_checkpoint() {
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    // A fork of root 2, signed by root 1's key and a key of its own.
    let mut fork = Publisher::new();
    fork.push_root("forked-2", &[(1, "release-1", "retired")]);
    let store = MemStore::default();
    trust(&p, 1, &store)
        .authorise_launch(&fork.evidence("release-1", 1, 3, 1, 2), DESCRIPTOR)
        .unwrap();
    // The update embeds the real root 2; the forked copy no longer matters.
    let t = trust(&p, 2, &store);
    t.accept(&test_track(), &p.evidence("release-1", 1, 3, 2, 2), NOW)
        .unwrap();
}

#[test]
fn wrong_track_never_advances_a_floor_but_still_learns_roots() {
    use hub_engine::id::{Channel, ProductId};
    use hub_engine::record::{Arch, Os};
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let evidence = p.evidence("release-1", 1, 8, 2, 2);
    let mut tracks = [test_track(), test_track(), test_track(), test_track()];
    tracks[0].product = ProductId::parse("another").unwrap();
    tracks[1].channel = Channel::parse("beta").unwrap();
    tracks[2].os = Os::Linux;
    tracks[3].arch = Arch::Aarch64;
    for requested in tracks {
        assert_eq!(
            t.accept(&requested, &evidence, NOW),
            Err(TrustError::WrongTrack)
        );
    }
    let saved: serde_json::Value =
        serde_json::from_slice(store.checkpoint.borrow().as_ref().unwrap()).unwrap();
    assert_eq!(saved["root_version"], 2);
    assert_eq!(saved["positions"], json!([]));
    t.accept(&test_track(), &p.evidence("release-1", 1, 1, 2, 2), NOW)
        .unwrap();
}

#[test]
fn future_issue_times_block_new_metadata_only_and_equality_is_valid() {
    let p = Publisher::new();
    let store = MemStore::default();
    let t = trust(&p, 1, &store);
    let key = TestKey::new("release-1");
    let mut auth = key_auth_json(1, 1, &key);
    let mut record = record_value(&key, 1, 3);
    for (what, now) in [
        ("root", NOW - 1001),
        ("key authorisation", NOW),
        ("release record", NOW),
    ] {
        auth["issued_at"] = json!(if what == "key authorisation" {
            NOW + 1
        } else {
            NOW - 1000
        });
        record["issued_at"] = json!(if what == "release record" {
            NOW + 1
        } else {
            NOW - 1000
        });
        let evidence = p.evidence_with(&key, auth.clone(), record.clone(), 1, 1);
        assert_eq!(
            t.accept(&test_track(), &evidence, now),
            Err(TrustError::FutureIssue(what))
        );
        t.authorise_launch(&evidence, DESCRIPTOR).unwrap();
        assert!(store.checkpoint.borrow().is_none());
    }
    auth["issued_at"] = json!(NOW - 1000);
    record["issued_at"] = json!(NOW - 1000);
    t.accept(
        &test_track(),
        &p.evidence_with(&key, auth, record, 1, 1),
        NOW - 1000,
    )
    .unwrap();
}
