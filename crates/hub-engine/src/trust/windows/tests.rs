use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetSecurityDescriptorDacl, GetSecurityDescriptorOwner};

use super::common::{NOW, Publisher, temp::TempDir, test_track};
use super::*;
use crate::trust::{Embedded, Trust, TrustError};

fn fixture() -> (TempDir, WindowsTrustStore) {
    let root = TempDir::new("trust");
    let store = WindowsTrustStore {
        program_data: root.path().join("machine"),
        local_app_data: root.path().join("user"),
    };
    fs::create_dir(&store.program_data).unwrap();
    fs::create_dir(&store.local_app_data).unwrap();
    (root, store)
}

fn junction(link: &Path, target: &Path) {
    let result = Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn only_the_user_known_folder_may_be_redirected() {
    let (root, mut store) = fixture();
    let real = root.path().join("real");
    fs::create_dir(&real).unwrap();
    let redirected = root.path().join("redirected");
    junction(&redirected, &real);
    store.local_app_data = redirected.clone();
    drop(store.lock_checkpoint().unwrap());
    assert!(real.join(APP).join("trust/checkpoint.lock").is_file());

    store.program_data = redirected;
    assert!(store.read_anchor().is_err());
}

#[test]
fn refuses_junctions_below_either_boundary() {
    for component in [APP, "trust", "BuildMed"] {
        let (root, store) = fixture();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        if component == "BuildMed" {
            assert!(store.read_anchor().unwrap().is_none());
            junction(&store.program_data.join(component), &target);
            assert!(store.read_anchor().is_err());
        } else {
            let link = if component == APP {
                store.local_app_data.join(APP)
            } else {
                fs::create_dir(store.local_app_data.join(APP)).unwrap();
                store.checkpoint_dir()
            };
            junction(&link, &target);
            assert!(store.lock_checkpoint().is_err());
        }
        assert_eq!(fs::read_dir(target).unwrap().count(), 0);
    }
}

#[test]
fn refuses_hard_links_and_file_reparse_points() {
    let (root, store) = fixture();
    let target = root.path().join("target");
    fs::write(&target, b"untouched").unwrap();
    let dir = store.checkpoint_dir();
    fs::create_dir_all(&dir).unwrap();
    let lock = dir.join("checkpoint.lock");
    fs::hard_link(&target, &lock).unwrap();
    assert!(store.lock_checkpoint().is_err());
    fs::remove_file(lock).unwrap();
    let guard = store.lock_checkpoint().unwrap();
    let path = dir.join(CHECKPOINT);
    fs::hard_link(&target, &path).unwrap();
    assert!(guard.read_checkpoint().is_err());
    assert!(guard.replace_checkpoint(b"new").is_err());
    fs::remove_file(&path).unwrap();
    // Creating file symlinks requires Developer Mode or privilege. Junctions
    // and hard links above always run, including on standard-user accounts.
    match std::os::windows::fs::symlink_file(&target, &path) {
        Ok(()) => {
            assert!(guard.read_checkpoint().is_err());
            assert!(guard.replace_checkpoint(b"new").is_err());
        }
        Err(e) if e.raw_os_error() == Some(1314) => {}
        Err(e) => panic!("{e}"),
    }
    assert_eq!(fs::read(target).unwrap(), b"untouched");
}

#[test]
fn atomic_replacement_preserves_open_readers_and_rejects_oversize_writes() {
    let (_root, store) = fixture();
    let guard = store.lock_checkpoint().unwrap();
    assert_eq!(guard.read_checkpoint().unwrap(), None);
    guard.replace_checkpoint(b"longer old value").unwrap();
    let mut reader = File::open(store.checkpoint_dir().join(CHECKPOINT)).unwrap();
    guard.replace_checkpoint(b"new").unwrap();
    let mut old = String::new();
    reader.read_to_string(&mut old).unwrap();
    assert_eq!(old, "longer old value");
    assert!(
        guard
            .replace_checkpoint(&vec![0; MAX_STATE_LEN + 1])
            .is_err()
    );
    assert_eq!(guard.read_checkpoint().unwrap().unwrap(), b"new");
    assert_eq!(fs::read_dir(store.checkpoint_dir()).unwrap().count(), 2);
}

#[test]
fn another_hub_must_read_the_committed_floor_before_judging() {
    let (_root, store) = fixture();
    let p = Publisher::new();
    let embedded = Embedded::parse(&p.embedded(1, &[], json!([]))).unwrap();
    let high = p.evidence("release-1", 1, 8, 1, 1);
    let low = p.evidence("release-1", 1, 7, 1, 1);
    let hub = Trust::new(embedded.clone(), store.clone());
    // Prepare the bytes a concurrent writer is about to commit. There is
    // no floor at all when the second hub starts.
    let (_scratch, writer) = fixture();
    Trust::new(embedded.clone(), writer.clone())
        .accept(&test_track(), &high, NOW)
        .unwrap();
    let raised = writer
        .lock_checkpoint()
        .unwrap()
        .read_checkpoint()
        .unwrap()
        .unwrap();
    let guard = store.lock_checkpoint().unwrap();
    assert!(guard.read_checkpoint().unwrap().is_none());
    let other = Trust::new(embedded, store.clone());
    let (tx, rx) = mpsc::channel();
    let second = std::thread::spawn(move || {
        tx.send(()).unwrap();
        let result = other.accept(&test_track(), &low, NOW);
        tx.send(()).unwrap();
        result
    });
    rx.recv().unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    guard.replace_checkpoint(&raised).unwrap();
    drop(guard);
    assert!(matches!(
        second.join().unwrap(),
        Err(TrustError::BelowFloor { .. })
    ));
    hub.accept(&test_track(), &high, NOW).unwrap();
}

// Exercise the actual SID and ACE checks without requiring elevation to set
// Administrators/SYSTEM as the owner of a test folder.
fn policy(sddl: &str, allowed: u32) -> io::Result<()> {
    let wide: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    // SAFETY: all out-pointers are valid and descriptor owns both results.
    unsafe {
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut()
            ),
            0
        );
        assert_ne!(
            GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted),
            0
        );
        assert_ne!(
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted),
            0
        );
        let result = check_acl(owner, acl, allowed);
        LocalFree(descriptor);
        result
    }
}

#[test]
fn installer_acls_are_accepted_but_untrusted_owners_and_grants_are_not() {
    let parent = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
    policy(parent, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).unwrap();
    assert!(policy(parent, FILE_GENERIC_READ).is_err());
    policy(
        "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;BU)",
        FILE_GENERIC_READ,
    )
    .unwrap();
    policy(
        "O:SYD:(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;FR;;;BU)",
        FILE_GENERIC_READ,
    )
    .unwrap();
    for unsafe_acl in [
        "O:BUD:(A;;FR;;;BU)",
        "O:BAD:(A;;FW;;;BU)",
        "O:SYD:(A;;FA;;;WD)",
        "O:BA",
    ] {
        assert!(
            policy(unsafe_acl, FILE_GENERIC_READ).is_err(),
            "{unsafe_acl}"
        );
    }
}
