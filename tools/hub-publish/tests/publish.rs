//! Publishing the Hub Test App (#9) into a local folder (#10).

mod common;

use std::fs;

use common::*;
use hub_engine::descriptor::{BuildDescriptor, Codec};
use hub_engine::record::{Position, ReleaseRecord};
use hub_publish::key::{KeyError, SigningKey};
use hub_publish::{PublishError, publish};

#[test]
fn both_versions_published_twice_give_identical_bytes() {
    let tmp = TempDir::new("twice");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let (a, b) = (tmp.join("a"), tmp.join("b"));
    // Compared after each version, so v1's own record and signature count too.
    for (version, sequence) in [("v1", 1), ("v2", 2)] {
        for out in [&a, &b] {
            publish(
                &tmp.join(version),
                out,
                &release(version, sequence),
                &launch(),
                &key,
            )
            .unwrap();
        }
        assert_eq!(tree(&a), tree(&b), "after {version}");
    }
    let a_tree = tree(&a);
    assert_eq!(
        a_tree
            .keys()
            .filter(|k| k.starts_with("descriptors/"))
            .count(),
        2
    );
    // Nothing else: no temporary files or locks left behind.
    let track = "releases/hub-test-app/stable/windows-x86_64/";
    let expected_records = [
        "release.json",
        "release.sig",
        "history/1-1.json",
        "history/1-1.sig",
        "history/1-2.json",
        "history/1-2.sig",
    ];
    for key in a_tree.keys() {
        let ok = key.starts_with("chunks/")
            || key.starts_with("descriptors/")
            || expected_records
                .iter()
                .any(|r| *key == format!("{track}{r}"));
        assert!(ok, "unexpected {key}");
    }
    assert_eq!(
        a_tree[&format!("{track}release.json")],
        a_tree[&format!("{track}history/1-2.json")]
    );

    // Publishing the same release again changes nothing.
    let again = publish(&tmp.join("v2"), &a, &release("v2", 2), &launch(), &key).unwrap();
    assert_eq!(again.chunks_written, 0);
    assert_eq!(tree(&a), a_tree);
}

#[test]
fn version_2_stores_only_what_changed() {
    let tmp = TempDir::new("dedup");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    let first = publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    assert_eq!(first.chunks_written, first.chunks, "every v1 chunk is new");
    assert!(first.chunks >= 8, "the executable needs several chunks");
    let second = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap();
    // v2 changes version.txt and greeting.txt and adds one file; the
    // executable, the notices and unchanged.txt are already stored.
    assert_eq!(second.chunks_written, 3);
}

#[test]
fn the_descriptor_lists_every_file_with_fastcdc_chunks() {
    let tmp = TempDir::new("descriptor");
    stage_test_app("v1", &tmp.join("v1"));
    let key = throwaway_key();
    let out = tmp.join("out");
    let summary = publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    let bytes = fs::read(
        out.join("descriptors")
            .join(summary.descriptor.to_hex().as_str()),
    )
    .unwrap();
    assert_eq!(blake3::hash(&bytes), summary.descriptor);
    let descriptor = BuildDescriptor::parse(&bytes).unwrap();
    let paths: Vec<&str> = descriptor
        .files()
        .iter()
        .map(|f| f.path().as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "THIRD-PARTY-NOTICES.txt",
            "data/greeting.txt",
            "data/removed-in-v2.txt",
            "data/unchanged.txt",
            "hub-test-app.exe",
            "version.txt",
        ]
    );
    assert_eq!(descriptor.entry().executable().as_str(), "hub-test-app.exe");
    for file in descriptor.files() {
        assert_eq!(
            file.executable(),
            file.path().as_str() == "hub-test-app.exe"
        );
        assert!(!file.size_only());
        let source = fs::read(tmp.join("v1").join(file.path().as_str())).unwrap();
        assert_eq!(file.length(), source.len() as u64);
        let lengths: Vec<usize> = hub_publish::chunking::chunks(&source[..])
            .map(|c| c.unwrap().len())
            .collect();
        let listed: Vec<usize> = file.chunks().iter().map(|c| c.length() as usize).collect();
        assert_eq!(listed, lengths);
    }
    let exe = descriptor
        .files()
        .iter()
        .find(|f| f.path().as_str() == "hub-test-app.exe")
        .unwrap();
    let codecs: Vec<Codec> = exe.chunks().iter().map(|c| c.codec()).collect();
    assert!(
        codecs.contains(&Codec::Zstd) && codecs.contains(&Codec::Raw),
        "{codecs:?}"
    );
}

#[test]
fn a_release_needs_a_higher_position_than_the_published_one() {
    let tmp = TempDir::new("position");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 5), &launch(), &key).unwrap();
    let record = fs::read(release_dir(&out).join("release.json")).unwrap();
    let chunks = || fs::read_dir(out.join("chunks")).unwrap().count();
    let before = chunks();
    for sequence in [4, 5] {
        let err = publish(
            &tmp.join("v2"),
            &out,
            &release("v2", sequence),
            &launch(),
            &key,
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                PublishError::Position {
                    stored: Position {
                        epoch: 1,
                        sequence: 5
                    },
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(
            fs::read(release_dir(&out).join("release.json")).unwrap(),
            record
        );
        if sequence == 4 {
            assert_eq!(chunks(), before, "a lower position stores nothing");
        }
    }
    // Deleting the current pair doesn't reopen a lower position.
    fs::remove_file(release_dir(&out).join("release.json")).unwrap();
    fs::remove_file(release_dir(&out).join("release.sig")).unwrap();
    let err = publish(&tmp.join("v2"), &out, &release("v2", 4), &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::Position { .. }), "{err}");
    // The same record again is fine (a repeat run), and a higher one replaces it.
    publish(&tmp.join("v1"), &out, &release("v1", 5), &launch(), &key).unwrap();
    publish(&tmp.join("v2"), &out, &release("v2", 6), &launch(), &key).unwrap();
    let record =
        ReleaseRecord::parse(&fs::read(release_dir(&out).join("release.json")).unwrap()).unwrap();
    assert_eq!(
        record.position(),
        Position {
            epoch: 1,
            sequence: 6
        }
    );
}

#[test]
fn a_bad_path_is_refused_before_anything_is_stored() {
    let tmp = TempDir::new("badpath");
    stage_test_app("v1", &tmp.join("v1"));
    fs::create_dir_all(tmp.join("v1/.hub")).unwrap();
    fs::write(tmp.join("v1/.hub/release.json"), b"{}").unwrap();
    let out = tmp.join("out");
    let err = publish(
        &tmp.join("v1"),
        &out,
        &release("v1", 1),
        &launch(),
        &throwaway_key(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            PublishError::Document {
                what: "build descriptor",
                ..
            }
        ),
        "{err}"
    );
    assert!(!out.exists(), "nothing written");
}

#[test]
fn a_missing_entry_point_or_bad_record_is_refused_before_anything_is_stored() {
    let tmp = TempDir::new("badentry");
    stage_test_app("v1", &tmp.join("v1"));
    let out = tmp.join("out");
    let key = throwaway_key();
    let mut bad_launch = launch();
    bad_launch.executable = "missing.exe".into();
    let err = publish(&tmp.join("v1"), &out, &release("v1", 1), &bad_launch, &key).unwrap_err();
    assert!(
        matches!(
            err,
            PublishError::Document {
                what: "build descriptor",
                ..
            }
        ),
        "{err}"
    );
    let mut bad_release = release("v1", 1);
    bad_release.expires_at = bad_release.issued_at;
    let err = publish(&tmp.join("v1"), &out, &bad_release, &launch(), &key).unwrap_err();
    assert!(
        matches!(
            err,
            PublishError::Document {
                what: "release record",
                ..
            }
        ),
        "{err}"
    );
    assert!(!out.exists(), "nothing written");
}

#[test]
fn a_damaged_stored_chunk_is_never_overwritten() {
    let tmp = TempDir::new("damaged");
    stage_test_app("v1", &tmp.join("v1"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    let victim = fs::read_dir(out.join("chunks"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&victim, b"damaged").unwrap();
    let err = publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::Io { .. }), "{err}");
    assert_eq!(fs::read(&victim).unwrap(), b"damaged");
}

#[cfg(unix)]
#[test]
fn links_are_refused() {
    let tmp = TempDir::new("link");
    stage_test_app("v1", &tmp.join("v1"));
    std::os::unix::fs::symlink("/etc/hostname", tmp.join("v1/data/link.txt")).unwrap();
    let err = publish(
        &tmp.join("v1"),
        &tmp.join("out"),
        &release("v1", 1),
        &launch(),
        &throwaway_key(),
    )
    .unwrap_err();
    assert!(matches!(err, PublishError::Unsupported { .. }), "{err}");
}

// ---- The release key file ----

#[test]
fn reads_a_password_protected_key_file() {
    let tmp = TempDir::new("keyfile");
    let (path, public) = key_file(tmp.path(), &password());
    let key = SigningKey::from_file(&path, &password()).unwrap();
    assert_eq!(key.public_key(), public);

    // Assembled at run time, like every test secret.
    let wrong = ["not", "the", "password", "either"].join("-");
    let err = SigningKey::from_file(&path, &wrong).unwrap_err();
    assert!(matches!(err, KeyError::Key(_)), "{err}");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(
            !shown.contains(&wrong),
            "the wrong password leaked: {shown}"
        );
        assert!(!shown.contains(&password()), "the password leaked: {shown}");
    }
}

#[test]
fn refuses_an_empty_password() {
    let tmp = TempDir::new("emptypw");
    let (path, _) = key_file(tmp.path(), "");
    assert!(matches!(
        SigningKey::from_file(&path, ""),
        Err(KeyError::EmptyPassword)
    ));
}

#[test]
fn refuses_a_key_inside_the_build_or_output_and_copies_of_it() {
    let tmp = TempDir::new("keyplace");
    let build = tmp.join("build");
    stage_test_app("v1", &build);
    let out = tmp.join("out");
    let overlap = |key: &SigningKey| {
        let err = publish(&build, &out, &release("v1", 1), &launch(), key).unwrap_err();
        assert!(matches!(err, PublishError::Overlap(_)), "{err}");
    };

    // The key file in the build, or in the output folder.
    let (path, _) = key_file(&build, &password());
    overlap(&SigningKey::from_file(&path, &password()).unwrap());
    fs::remove_file(&path).unwrap();
    fs::create_dir_all(&out).unwrap();
    let (path, _) = key_file(&out, &password());
    overlap(&SigningKey::from_file(&path, &password()).unwrap());
    fs::remove_dir_all(&out).unwrap();

    // Outside both, but hard-linked (or copied) into the build.
    let keys = tmp.join("keys");
    fs::create_dir_all(&keys).unwrap();
    let (path, _) = key_file(&keys, &password());
    let key = SigningKey::from_file(&path, &password()).unwrap();
    fs::hard_link(&path, build.join("data/notes.txt")).unwrap();
    overlap(&key);
    fs::remove_file(build.join("data/notes.txt")).unwrap();
    assert!(!out.exists(), "nothing written");
    publish(&build, &out, &release("v1", 1), &launch(), &key).unwrap();
}

#[test]
fn refuses_an_output_folder_overlapping_the_build() {
    let tmp = TempDir::new("outoverlap");
    let build = tmp.join("build");
    stage_test_app("v1", &build);
    let key = throwaway_key(); // not from a file, so only the folders can overlap
    for out in [build.join("out"), tmp.path().to_owned()] {
        let err = publish(&build, &out, &release("v1", 1), &launch(), &key).unwrap_err();
        assert!(matches!(err, PublishError::Overlap(_)), "{err}");
    }
    assert!(!build.join("out").exists());
}

#[test]
fn refuses_an_output_folder_inside_a_git_working_tree() {
    let tmp = TempDir::new("outrepo");
    stage_test_app("v1", &tmp.join("v1"));
    fs::create_dir_all(tmp.join("clone/.git")).unwrap();
    let err = publish(
        &tmp.join("v1"),
        &tmp.join("clone/out"),
        &release("v1", 1),
        &launch(),
        &throwaway_key(),
    )
    .unwrap_err();
    assert!(matches!(err, PublishError::Overlap(_)), "{err}");
    assert!(!tmp.join("clone/out").exists());
}

#[test]
fn refuses_an_unencrypted_key_file() {
    let tmp = TempDir::new("plainkey");
    let pair =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let path = tmp.join("plain.key");
    fs::write(&path, pair.sk.to_box(None).unwrap().to_string()).unwrap();
    assert!(matches!(
        SigningKey::from_file(&path, &password()),
        Err(KeyError::Key(_))
    ));
}

#[test]
fn refuses_a_key_file_inside_a_git_working_tree() {
    let tmp = TempDir::new("inrepo");
    fs::create_dir_all(tmp.join("clone/.git")).unwrap();
    fs::create_dir_all(tmp.join("clone/keys")).unwrap();
    let (path, _) = key_file(&tmp.join("clone/keys"), &password());
    assert!(matches!(
        SigningKey::from_file(&path, &password()),
        Err(KeyError::InRepo)
    ));
}

// ---- The track's history (#75) ----

fn history(out: &std::path::Path) -> std::path::PathBuf {
    release_dir(out).join("history")
}

#[cfg(unix)]
#[test]
fn a_linked_history_file_is_refused_and_never_copied() {
    let tmp = TempDir::new("linkedhistory");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let keys = tmp.join("keys");
    fs::create_dir_all(&keys).unwrap();
    let (key_path, _) = key_file(&keys, &password());
    let key = SigningKey::from_file(&key_path, &password()).unwrap();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();

    // The history's signature becomes a link to the key file, and the current
    // signature is damaged, so a repair would copy the history's into place.
    let sig = history(&out).join("1-1.sig");
    fs::remove_file(&sig).unwrap();
    std::os::unix::fs::symlink(&key_path, &sig).unwrap();
    fs::write(release_dir(&out).join("release.sig"), b"half written").unwrap();

    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::Io { .. }), "{err}");
    assert!(err.to_string().contains("1-1.sig"), "{err}");
    let current = fs::read(release_dir(&out).join("release.sig")).unwrap();
    assert_eq!(current, b"half written", "nothing was repaired");
    assert_ne!(current, fs::read(&key_path).unwrap());
}

#[test]
fn a_history_signature_that_isnt_a_release_signature_is_refused() {
    let tmp = TempDir::new("badhistorysig");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    // A regular file (a copy of, or hard link to, anything) that isn't the
    // record's signature.
    fs::write(history(&out).join("1-1.sig"), b"not a signature\n").unwrap();
    fs::write(release_dir(&out).join("release.sig"), b"half written").unwrap();
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-1.sig"), "{err}");
    assert_eq!(
        fs::read(release_dir(&out).join("release.sig")).unwrap(),
        b"half written"
    );
}

#[test]
fn a_renamed_history_record_doesnt_lower_the_floor() {
    let tmp = TempDir::new("renamed");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 9), &launch(), &key).unwrap();
    for ext in ["json", "sig"] {
        fs::rename(
            history(&out).join(format!("1-9.{ext}")),
            history(&out).join(format!("1-1.{ext}")),
        )
        .unwrap();
    }
    fs::remove_file(release_dir(&out).join("release.json")).unwrap();
    fs::remove_file(release_dir(&out).join("release.sig")).unwrap();
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-1.json"), "{err}");
    assert!(!history(&out).join("1-2.json").exists());

    // Another spelling of a history name doesn't hide the record either.
    for ext in ["json", "sig"] {
        fs::rename(
            history(&out).join(format!("1-1.{ext}")),
            history(&out).join(format!("1-9.{}", ext.to_uppercase())),
        )
        .unwrap();
    }
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-9."), "{err}");
    assert!(!history(&out).join("1-2.json").exists());

    // Nor does a temporary file's name.
    for ext in ["json", "sig"] {
        fs::rename(
            history(&out).join(format!("1-9.{}", ext.to_uppercase())),
            history(&out).join(format!(".1-9.{ext}.1234.0.tmp")),
        )
        .unwrap();
    }
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains(".tmp"), "{err}");
    assert!(!history(&out).join("1-2.json").exists());
}

#[test]
fn a_history_record_from_another_track_is_refused() {
    let tmp = TempDir::new("othertrack");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    let mut beta = release("v1", 1);
    beta.channel = "beta".into();
    publish(&tmp.join("v1"), &out, &beta, &launch(), &key).unwrap();
    let beta_dir = out.join("releases/hub-test-app/beta/windows-x86_64/history");
    fs::create_dir_all(history(&out)).unwrap();
    for ext in ["json", "sig"] {
        fs::copy(
            beta_dir.join(format!("1-1.{ext}")),
            history(&out).join(format!("1-1.{ext}")),
        )
        .unwrap();
    }
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-1.json"), "{err}");
}

#[test]
fn a_build_id_is_republished_only_with_its_descriptor() {
    let tmp = TempDir::new("buildid");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    // Another build under v1's ID is refused, and nothing is installed.
    let mut reused = release("v2", 2);
    reused.build_id = release("v1", 1).build_id;
    let err = publish(&tmp.join("v2"), &out, &reused, &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::BuildId { .. }), "{err}");
    assert!(!history(&out).join("1-2.json").exists());
    // The same build again at a higher position is fine.
    publish(&tmp.join("v1"), &out, &release("v1", 2), &launch(), &key).unwrap();
}

#[test]
fn each_epoch_has_its_own_release_key() {
    let tmp = TempDir::new("epochkeys");
    stage_test_app("v1", &tmp.join("v1"));
    let (a, b) = (throwaway_key(), throwaway_key());
    let out = tmp.join("out");
    let at = |epoch, sequence| {
        let mut r = release("v1", sequence);
        r.epoch = epoch;
        r
    };
    publish(&tmp.join("v1"), &out, &at(1, 1), &launch(), &a).unwrap();
    let before = tree(&out);
    // Another key within epoch 1.
    let err = publish(&tmp.join("v1"), &out, &at(1, 2), &launch(), &b).unwrap_err();
    assert!(matches!(err, PublishError::Key { .. }), "{err}");
    // Epoch 1's key for epoch 2.
    let err = publish(&tmp.join("v1"), &out, &at(2, 1), &launch(), &a).unwrap_err();
    assert!(matches!(err, PublishError::Key { .. }), "{err}");
    assert_eq!(tree(&out), before, "nothing stored");
    // A new key for a new epoch.
    publish(&tmp.join("v1"), &out, &at(2, 1), &launch(), &b).unwrap();
    // And epoch 2's key can't go back to epoch 3 as epoch 1's could.
    let err = publish(&tmp.join("v1"), &out, &at(3, 1), &launch(), &a).unwrap_err();
    assert!(matches!(err, PublishError::Key { .. }), "{err}");
}

#[test]
fn a_record_signed_by_another_key_with_this_keys_id_is_refused() {
    let tmp = TempDir::new("forgedsig");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    // Swap the signature's bytes for those of another publish's, so it still
    // parses and names this key but doesn't verify over this record.
    let other = tmp.join("other");
    publish(&tmp.join("v2"), &other, &release("v2", 1), &launch(), &key).unwrap();
    fs::copy(
        history(&other).join("1-1.sig"),
        history(&out).join("1-1.sig"),
    )
    .unwrap();
    let err = publish(&tmp.join("v2"), &out, &release("v2", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-1.sig"), "{err}");
}

#[cfg(unix)]
#[test]
fn an_object_key_that_isnt_a_regular_file_is_refused() {
    let tmp = TempDir::new("danglingchunk");
    stage_test_app("v1", &tmp.join("v1"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    let victim = fs::read_dir(out.join("chunks"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // A dangling link, then a folder, where the chunk was.
    fs::remove_file(&victim).unwrap();
    std::os::unix::fs::symlink(tmp.join("nowhere"), &victim).unwrap();
    let err = publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::Io { .. }), "{err}");
    assert!(err.to_string().contains("regular file"), "{err}");
    fs::remove_file(&victim).unwrap();
    fs::create_dir(&victim).unwrap();
    let err = publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("regular file"), "{err}");
}

#[test]
fn a_pair_signed_by_another_key_is_never_repaired_from() {
    let tmp = TempDir::new("otherkeyrepair");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let (a, b) = (throwaway_key(), throwaway_key());
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &a).unwrap();
    fs::write(release_dir(&out).join("release.sig"), b"half written").unwrap();
    let mut next = release("v2", 1);
    next.epoch = 2;
    let err = publish(&tmp.join("v2"), &out, &next, &launch(), &b).unwrap_err();
    assert!(err.to_string().contains("another key"), "{err}");
    assert_eq!(
        fs::read(release_dir(&out).join("release.sig")).unwrap(),
        b"half written"
    );
    // Epoch 1's key repairs it.
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &a).unwrap();
    assert_eq!(
        fs::read(release_dir(&out).join("release.sig")).unwrap(),
        fs::read(history(&out).join("1-1.sig")).unwrap()
    );
}

#[test]
fn epochs_and_build_ids_hold_across_channels() {
    let tmp = TempDir::new("channels");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let (a, b) = (throwaway_key(), throwaway_key());
    let out = tmp.join("out");
    let beta = |version: &str| {
        let mut r = release(version, 1);
        r.channel = "beta".into();
        r
    };
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &a).unwrap();
    // Another key for epoch 1 on another channel.
    let err = publish(&tmp.join("v1"), &out, &beta("v1"), &launch(), &b).unwrap_err();
    assert!(matches!(err, PublishError::Key { .. }), "{err}");
    // Stable's build ID for another build on beta.
    let mut reused = beta("v2");
    reused.build_id = release("v1", 1).build_id;
    let err = publish(&tmp.join("v2"), &out, &reused, &launch(), &a).unwrap_err();
    assert!(matches!(err, PublishError::BuildId { .. }), "{err}");
    // The same build on beta is fine, and so is the ID on another platform.
    publish(&tmp.join("v1"), &out, &beta("v1"), &launch(), &a).unwrap();
    let mut linux = reused.clone();
    linux.os = hub_engine::record::Os::Linux;
    publish(&tmp.join("v2"), &out, &linux, &launch(), &a).unwrap();
}

#[cfg(unix)]
#[test]
fn another_tracks_history_must_be_there_and_plain() {
    let tmp = TempDir::new("siblinghistory");
    stage_test_app("v1", &tmp.join("v1"));
    stage_test_app("v2", &tmp.join("v2"));
    let key = throwaway_key();
    let out = tmp.join("out");
    publish(&tmp.join("v1"), &out, &release("v1", 1), &launch(), &key).unwrap();
    let mut beta = release("v2", 1);
    beta.channel = "beta".into();
    beta.build_id = release("v1", 1).build_id;
    let stable = history(&out);
    let moved = tmp.join("moved");
    fs::rename(&stable, &moved).unwrap();

    // Stable's history gone, emptied, or swapped for a link to an empty folder.
    let err = publish(&tmp.join("v2"), &out, &beta, &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("history/ is missing"), "{err}");
    fs::create_dir(&stable).unwrap();
    let err = publish(&tmp.join("v2"), &out, &beta, &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("holds no record"), "{err}");
    fs::remove_dir(&stable).unwrap();
    fs::create_dir(tmp.join("empty")).unwrap();
    std::os::unix::fs::symlink(tmp.join("empty"), &stable).unwrap();
    let err = publish(&tmp.join("v2"), &out, &beta, &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("link"), "{err}");

    // Restored, the reused build ID is refused as before; a lone signature
    // that is a link is refused too.
    fs::remove_file(&stable).unwrap();
    fs::rename(&moved, &stable).unwrap();
    let err = publish(&tmp.join("v2"), &out, &beta, &launch(), &key).unwrap_err();
    assert!(matches!(err, PublishError::BuildId { .. }), "{err}");
    std::os::unix::fs::symlink(stable.join("1-1.sig"), stable.join("1-5.sig")).unwrap();
    let err = publish(&tmp.join("v1"), &out, &release("v1", 2), &launch(), &key).unwrap_err();
    assert!(err.to_string().contains("1-5.sig"), "{err}");
}
