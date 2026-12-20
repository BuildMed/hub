use super::SignInError;

/// Only the rotating refresh token persists. The presence of this credential
/// lets a returning player open the launcher even when the API is offline.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, SignInError>;
    fn save(&self, refresh: &str) -> Result<(), SignInError>;
    fn delete(&self) -> Result<(), SignInError>;
}

pub(super) fn os_store(scope: &str) -> Result<Box<dyn SessionStore>, SignInError> {
    #[cfg(windows)]
    {
        Ok(Box::new(Vault(
            crate::credentials::CredentialManager::for_target(&format!(
                "org.buildmed.hub/account-refresh/{scope}"
            )),
        )))
    }
    #[cfg(not(windows))]
    {
        let _ = scope;
        Err(SignInError::Store)
    }
}

#[cfg(windows)]
struct Vault(crate::credentials::CredentialManager);

#[cfg(windows)]
impl SessionStore for Vault {
    fn load(&self) -> Result<Option<String>, SignInError> {
        let value = self.0.read_text().map_err(|_| SignInError::Store)?;
        if value.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(SignInError::Store);
        }
        Ok(value)
    }

    fn save(&self, refresh: &str) -> Result<(), SignInError> {
        self.0
            .write_text(refresh, "BuildMed account", "BuildMed Hub session")
            .map_err(|_| SignInError::Store)
    }

    fn delete(&self) -> Result<(), SignInError> {
        self.0.remove().map_err(|_| SignInError::Store)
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
