use super::Error;

/// Only the rotating refresh token persists. The presence of this credential
/// lets a returning player open the launcher even when the API is offline.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, Error>;
    fn save(&self, refresh: &str) -> Result<(), Error>;
    fn delete(&self) -> Result<(), Error>;
}

pub(super) fn os_store(scope: &str) -> Result<Box<dyn SessionStore>, Error> {
    #[cfg(windows)]
    {
        Ok(Box::new(Vault(
            crate::tester_key::CredentialManager::for_target(&format!(
                "org.buildmed.hub/account-refresh/{scope}"
            )),
        )))
    }
    #[cfg(not(windows))]
    {
        let _ = scope;
        Err(Error::Store)
    }
}

#[cfg(windows)]
struct Vault(crate::tester_key::CredentialManager);

#[cfg(windows)]
impl SessionStore for Vault {
    fn load(&self) -> Result<Option<String>, Error> {
        let value = self.0.read_text().map_err(|_| Error::Store)?;
        if value.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(Error::Store);
        }
        Ok(value)
    }

    fn save(&self, refresh: &str) -> Result<(), Error> {
        self.0
            .write_text(refresh, "BuildMed account", "BuildMed Hub session")
            .map_err(|_| Error::Store)
    }

    fn delete(&self) -> Result<(), Error> {
        self.0.remove().map_err(|_| Error::Store)
    }
}

#[cfg(all(windows, test))]
#[test]
fn windows_session_rotates_independently_and_deletes_idempotently() {
    let slot = format!("test-{}", std::process::id());
    let vault = os_store(&slot).unwrap();
    for i in 0..2 {
        let value = format!("session-{i}");
        vault.save(&value).unwrap();
        assert_eq!(os_store(&slot).unwrap().load().unwrap(), Some(value));
    }
    vault.delete().unwrap();
    vault.delete().unwrap();
    assert!(vault.load().unwrap().is_none());
}
