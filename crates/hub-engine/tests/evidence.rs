//! Fetching a release's evidence and descriptor from a source (#18).

mod common;

use std::path::Path;
use std::time::Duration;

use common::publish::{descriptor_ref, file, noise, publish, text};
use common::temp::TempDir;
use common::{MemStore, NOW, Publisher, TestKey, key_auth_json, record_value};
use hub_engine::download::{
    DownloadError, FolderSource, Options, SourceError, Track, download_size, fetch_descriptor,
    fetch_evidence,
};
use hub_engine::id::{Channel, ProductId};
use hub_engine::record::{Arch, Os};
use hub_engine::trust::{Embedded, Signed, Trust};
use serde_json::json;

fn track() -> Track {
    Track {
        product: ProductId::parse("hub-test-app").unwrap(),
        channel: Channel::parse("stable").unwrap(),
        os: Os::Windows,
        arch: Arch::X86_64,
    }
}

fn options() -> Options {
    Options {
        retries: 1,
        backoff: Duration::from_millis(1),
        ..Options::default()
    }
}

fn put(root: &Path, key: &str, signed: &Signed) {
    let path = root.join(key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path.with_extension("json"), &signed.bytes).unwrap();
    std::fs::write(path.with_extension("sig"), &signed.signature).unwrap();
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn the_prefix_matches_hub_publish() {
    assert_eq!(
        track().prefix(),
        "releases/hub-test-app/stable/windows-x86_64"
    );
}

#[test]
fn evidence_and_descriptor_come_from_a_published_folder() {
    let dir = TempDir::new("evidence");
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let published = publish(
        vec![
            file("app.exe", noise("exe", 300_000)),
            file("data/a.txt", text("same", 70_000)),
            file("data/b.txt", text("same", 70_000)),
        ],
        64 * 1024,
    );
    published.write_to(dir.path());
    let release = TestKey::new("release-1");
    let mut record = record_value(&release, 1, 1);
    record["descriptor"] = descriptor_ref(&published);
    let evidence = p.evidence_with(&release, key_auth_json(2, 1, &release), record, 2, 2);
    for (i, root) in evidence.roots.iter().enumerate() {
        put(dir.path(), &format!("roots/{}", i + 1), root);
    }
    let prefix = track().prefix();
    put(
        dir.path(),
        &format!("{prefix}/key-auth"),
        &evidence.key_auth,
    );
    put(dir.path(), &format!("{prefix}/release"), &evidence.record);

    let source = FolderSource::new(dir.path());
    let rt = rt();
    let fetched = rt
        .block_on(fetch_evidence(&source, &track(), &options()))
        .unwrap();
    assert_eq!(fetched, evidence);

    let store = MemStore::default();
    let embedded = Embedded::parse(&p.embedded(1, &[], json!([]))).unwrap();
    let accepted = Trust::new(embedded, &store)
        .accept(&track(), &fetched, NOW)
        .unwrap();
    let (descriptor, bytes) = rt
        .block_on(fetch_descriptor(&source, &accepted, &options()))
        .unwrap();
    assert_eq!(bytes, published.descriptor);
    assert_eq!(descriptor.total_length(), 300_000 + 140_000);
    // The two identical text files share chunks, which download once.
    let stored: u64 = published
        .chunk_keys()
        .iter()
        .map(|k| published.objects[k].len() as u64)
        .sum();
    assert_eq!(download_size(&descriptor, None), stored);
}

#[test]
fn a_missing_record_or_first_root_is_not_found() {
    let dir = TempDir::new("evidence-missing");
    let source = FolderSource::new(dir.path());
    let err = rt()
        .block_on(fetch_evidence(&source, &track(), &options()))
        .unwrap_err();
    assert!(err.roots.is_empty());
    let err = err.error;
    assert!(
        matches!(
            &err,
            DownloadError::Source { key, error: SourceError::NotFound } if key.as_str() == "roots/1.json"
        ),
        "{err:?}"
    );

    let p = Publisher::new();
    let evidence = p.evidence("release-1", 1, 1, 1, 1);
    put(dir.path(), "roots/1", &evidence.roots[0]);
    let prefix = track().prefix();
    put(
        dir.path(),
        &format!("{prefix}/key-auth"),
        &evidence.key_auth,
    );
    let err = rt()
        .block_on(fetch_evidence(&source, &track(), &options()))
        .unwrap_err();
    // The roots fetched before the failure come back, to be learnt.
    assert_eq!(err.roots, evidence.roots);
    let err = err.error;
    assert!(
        matches!(
            &err,
            DownloadError::Source { key, error: SourceError::NotFound } if key.as_str().ends_with("/release.json")
        ),
        "{err:?}"
    );
}

#[test]
fn a_root_without_its_signature_is_an_error_not_the_end() {
    let dir = TempDir::new("evidence-root-sig");
    let mut p = Publisher::new();
    p.push_root("root-2", &[(1, "release-1", "authorised")]);
    let evidence = p.evidence("release-1", 1, 1, 2, 2);
    put(dir.path(), "roots/1", &evidence.roots[0]);
    put(dir.path(), "roots/2", &evidence.roots[1]);
    std::fs::remove_file(dir.path().join("roots").join("2.sig")).unwrap();
    let err = rt()
        .block_on(fetch_evidence(
            &FolderSource::new(dir.path()),
            &track(),
            &options(),
        ))
        .unwrap_err();
    assert_eq!(err.roots, evidence.roots[..1]);
    assert!(
        matches!(&err.error, DownloadError::Source { key, .. } if key.as_str() == "roots/2.sig"),
        "{err:?}"
    );
}

#[test]
fn a_descriptor_that_differs_from_the_record_is_corrupt() {
    let dir = TempDir::new("evidence-corrupt");
    let published = publish(vec![file("app.exe", noise("exe", 1000))], 64 * 1024);
    published.write_to(dir.path());
    let mut bad = published.descriptor.clone();
    bad[0] ^= 1;
    std::fs::write(dir.path().join(published.descriptor_key()), bad).unwrap();
    let accepted = common::accepted_release(descriptor_ref(&published));
    let err = rt()
        .block_on(fetch_descriptor(
            &FolderSource::new(dir.path()),
            &accepted,
            &options(),
        ))
        .unwrap_err();
    assert!(matches!(err, DownloadError::Corrupt { .. }), "{err:?}");
}

#[test]
fn a_cancelled_fetch_stops() {
    let dir = TempDir::new("evidence-cancel");
    let options = options();
    options.cancel.cancel();
    let err = rt()
        .block_on(fetch_evidence(
            &FolderSource::new(dir.path()),
            &track(),
            &options,
        ))
        .unwrap_err();
    assert_eq!(err.error, DownloadError::Cancelled);
}
