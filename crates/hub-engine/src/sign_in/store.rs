use super::SignInError;

/// Only the rotating refresh token persists, with the account's email beside it. The presence of this credential
/// lets a returning player open the launcher even when the API is offline.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, SignInError>;
    /// `email` is the account's address, for display only.
    fn save(&self, refresh: &str, email: Option<&str>) -> Result<(), SignInError>;
    fn email(&self) -> Result<Option<String>, SignInError>;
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

/// Stands where the email would until one is known.
#[cfg(windows)]
const NO_EMAIL: &str = "BuildMed account";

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

    fn save(&self, refresh: &str, email: Option<&str>) -> Result<(), SignInError> {
        self.0
            .write_text(refresh, email.unwrap_or(NO_EMAIL), "BuildMed Hub session")
            .map_err(|_| SignInError::Store)
    }

    fn email(&self) -> Result<Option<String>, SignInError> {
        let user = self.0.read_user().map_err(|_| SignInError::Store)?;
        Ok(user.filter(|user| user != NO_EMAIL))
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
        let email = (i == 1).then_some("ana@example.org");
        vault.save(&value, email).unwrap();
        let again = os_store(&slot).unwrap();
        assert_eq!(again.load().unwrap(), Some(value));
        assert_eq!(again.email().unwrap().as_deref(), email);
    }
    vault.delete().unwrap();
    vault.delete().unwrap();
    assert!(vault.load().unwrap().is_none());
    assert!(vault.email().unwrap().is_none());
}
