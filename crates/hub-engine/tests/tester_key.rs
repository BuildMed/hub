//! The tester key store (#14): set, replace, remove and "is a key set?",
//! the format check on paste, and Windows Credential Manager itself.
//!
//! Keys are assembled at run time, so no file holds a whole one (the guard
//! refuses `bmhub_tk_` keys in commits).

use hub_engine::tester_key::{
    KeyStore, MemoryStore, SetKeyError, StoreError, StoreOp, TesterKey, TesterKeys,
};

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// A well-formed key, different for each `label`, with no repeated run.
fn fake_key(label: &str) -> String {
    let digest = blake3::hash(label.as_bytes());
    let mut key = String::from("bmhub");
    key.push_str("_tk_");
    key.extend(
        digest
            .as_bytes()
            .iter()
            .chain(digest.as_bytes())
            .take(43)
            .map(|b| ALPHABET[usize::from(b % 64)] as char),
    );
    key
}

fn parsed(text: &str) -> TesterKey {
    TesterKey::parse(text.to_owned()).unwrap()
}

#[test]
fn a_new_store_has_no_key() {
    let keys = TesterKeys::new(MemoryStore::new());
    assert!(!keys.is_set().unwrap());
    assert_eq!(keys.current().unwrap(), None);
}

#[test]
fn set_replace_and_remove() {
    let keys = TesterKeys::new(MemoryStore::new());
    let first = fake_key("first");
    let second = fake_key("second");

    keys.set(first.clone()).unwrap();
    assert!(keys.is_set().unwrap());
    assert_eq!(keys.current().unwrap(), Some(parsed(&first)));

    keys.set(second.clone()).unwrap();
    assert!(keys.is_set().unwrap());
    assert_eq!(keys.current().unwrap(), Some(parsed(&second)));

    keys.remove().unwrap();
    assert!(!keys.is_set().unwrap());
    assert_eq!(keys.current().unwrap(), None);
    // Removing again is not an error.
    keys.remove().unwrap();
}

#[test]
fn surrounding_whitespace_from_a_copy_is_ignored() {
    let keys = TesterKeys::new(MemoryStore::new());
    let key = fake_key("padded");
    keys.set(format!("  {key}\r\n")).unwrap();
    assert_eq!(keys.current().unwrap(), Some(parsed(&key)));
}

#[test]
fn a_malformed_paste_is_refused_and_changes_nothing() {
    let keys = TesterKeys::new(MemoryStore::new());
    let good = fake_key("kept");
    keys.set(good.clone()).unwrap();

    let mut short = good.clone();
    short.pop();
    let mut long = good.clone();
    long.push('A');
    let mut slash = good.clone();
    slash.replace_range(20..21, "/");
    let inner_space = format!("{} {}", &good[..20], &good[20..]);
    let other_prefix = good.replacen("_tk_", "_xx_", 1);
    let upper_prefix = good.replacen("bmhub", "BMHUB", 1);
    for bad in [
        short,
        long,
        slash,
        inner_space,
        other_prefix,
        upper_prefix,
        String::new(),
        "   ".to_owned(),
        good[9..].to_owned(),
    ] {
        assert_eq!(
            keys.set(bad.clone()),
            Err(SetKeyError::Malformed),
            "{bad:?}"
        );
    }
    assert_eq!(keys.current().unwrap(), Some(parsed(&good)));
}

#[test]
fn the_malformed_message_says_what_a_key_looks_like() {
    let message = SetKeyError::Malformed.to_string();
    assert!(message.contains("bmhub_tk_"), "{message}");
    assert!(message.contains("43"), "{message}");
}

#[test]
fn store_failures_are_reported() {
    let error = StoreError::Os {
        op: StoreOp::Save,
        code: 5,
    };
    let keys = TesterKeys::new(MemoryStore::failing(error));
    assert_eq!(
        keys.set(fake_key("failing")),
        Err(SetKeyError::Store(error))
    );
    assert_eq!(keys.is_set(), Err(error));
    assert_eq!(keys.remove(), Err(error));
    assert_eq!(keys.current(), Err(error));
    assert_eq!(
        error.to_string(),
        "Windows Credential Manager couldn't save the tester key (error 5)"
    );
}

#[test]
fn a_malformed_paste_is_refused_before_the_store_is_touched() {
    let keys = TesterKeys::new(MemoryStore::failing(StoreError::Unsupported));
    assert_eq!(keys.set("nope".to_owned()), Err(SetKeyError::Malformed));
}

#[test]
fn a_boxed_store_works_as_a_store() {
    let keys = TesterKeys::new(Box::new(MemoryStore::new()) as Box<dyn KeyStore>);
    keys.set(fake_key("boxed")).unwrap();
    assert!(keys.is_set().unwrap());
}

#[cfg(not(windows))]
#[test]
fn other_operating_systems_have_no_store_yet() {
    assert!(matches!(
        hub_engine::tester_key::os_store(),
        Err(StoreError::Unsupported)
    ));
}

/// The real Windows Credential Manager, under a throwaway name, as the
/// signed-in user and without elevation.
#[cfg(windows)]
mod credential_manager {
    use super::*;
    use hub_engine::tester_key::{CREDENTIAL_TARGET, CredentialManager};
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW, CredWriteW,
    };

    /// A credential name of its own per test, removed when the test ends,
    /// so the tests never touch a tester's real key.
    struct Throwaway {
        name: String,
    }

    impl Throwaway {
        fn new(test: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let name = format!(
                "org.buildmed.hub.test/{test}-{}-{nanos}",
                std::process::id()
            );
            Self { name }
        }

        fn store(&self) -> CredentialManager {
            CredentialManager::for_target(&self.name)
        }

        fn wide_name(&self) -> Vec<u16> {
            self.name.encode_utf16().chain(Some(0)).collect()
        }

        /// The credential as Windows holds it: (blob, persist, type).
        fn raw(&self) -> (Vec<u8>, u32, u32) {
            let target = self.wide_name();
            let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
            // SAFETY: as in the engine's own `load`.
            unsafe {
                assert_ne!(
                    CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential),
                    0
                );
                let c = &*credential;
                let blob =
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                        .to_vec();
                let found = (blob, c.Persist, c.Type);
                CredFree(credential.cast());
                found
            }
        }
    }

    impl Drop for Throwaway {
        fn drop(&mut self) {
            let _ = self.store().delete();
        }
    }

    #[test]
    fn set_replace_read_back_and_remove() {
        let slot = Throwaway::new("round-trip");
        let keys = TesterKeys::new(slot.store());
        assert!(!keys.is_set().unwrap());
        keys.remove().unwrap();

        let first = fake_key("windows-first");
        keys.set(first.clone()).unwrap();
        // A second handle on the same name sees it: it is in the OS store,
        // not in this process.
        assert_eq!(
            TesterKeys::new(slot.store()).current().unwrap(),
            Some(parsed(&first))
        );

        let second = fake_key("windows-second");
        keys.set(second.clone()).unwrap();
        assert_eq!(keys.current().unwrap(), Some(parsed(&second)));
        // Stored as the plain UTF-8 key, a generic credential on this PC only.
        let (blob, persist, kind) = slot.raw();
        assert_eq!(blob, second.as_bytes());
        assert_eq!(persist, CRED_PERSIST_LOCAL_MACHINE);
        assert_eq!(kind, CRED_TYPE_GENERIC);

        keys.remove().unwrap();
        assert!(!keys.is_set().unwrap());
        keys.remove().unwrap();
    }

    #[test]
    fn a_damaged_credential_reads_as_corrupt_and_can_be_removed() {
        let slot = Throwaway::new("damaged");
        let mut target = slot.wide_name();
        let blob = b"not a key";
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: every pointer refers to a live buffer above.
        assert_ne!(unsafe { CredWriteW(&credential, 0) }, 0);

        let keys = TesterKeys::new(slot.store());
        assert_eq!(keys.is_set(), Err(StoreError::Corrupt));
        keys.remove().unwrap();
        assert!(!keys.is_set().unwrap());
    }

    #[test]
    fn the_hub_uses_its_own_credential_name() {
        assert_eq!(CREDENTIAL_TARGET, "org.buildmed.hub/tester-key");
        assert!(hub_engine::tester_key::os_store().is_ok());
    }
}
