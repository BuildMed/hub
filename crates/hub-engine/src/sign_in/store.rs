use super::{AccountId, SignInError};

/// Only the rotating refresh token persists, with whose it is. The presence of
/// this credential lets a returning player open the launcher even when the API
/// is offline.
#[derive(Clone, PartialEq, Eq)]
pub struct Saved {
    pub refresh: String,
    /// The account's address, for display only.
    pub email: Option<String>,
    /// `None` if the service didn't say, or in a session from before hubs
    /// kept it.
    pub account: Option<AccountId>,
}

/// One session, whole: whose it is never comes apart from its token.
pub trait SessionStore: Send + Sync {
    fn load(&self) -> Result<Option<Saved>, SignInError>;
    fn save(&self, session: &Saved) -> Result<(), SignInError>;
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
/// The comment begins with this, and the account follows if it is known.
#[cfg(windows)]
const COMMENT: &str = "BuildMed Hub session";

#[cfg(windows)]
struct Vault(crate::credentials::CredentialManager);

#[cfg(windows)]
impl SessionStore for Vault {
    fn load(&self) -> Result<Option<Saved>, SignInError> {
        let Some(saved) = self.0.read().map_err(|_| SignInError::Store)? else {
            return Ok(None);
        };
        if saved.text.trim().is_empty() {
            return Err(SignInError::Store);
        }
        let account = saved.comment.strip_prefix(COMMENT);
        Ok(Some(Saved {
            refresh: saved.text,
            email: Some(saved.user).filter(|user| !user.is_empty() && user != NO_EMAIL),
            account: account.and_then(|id| AccountId::parse(id.trim_start())),
        }))
    }

    fn save(&self, session: &Saved) -> Result<(), SignInError> {
        let email = session.email.as_deref().unwrap_or(NO_EMAIL);
        let comment = match &session.account {
            Some(account) => format!("{COMMENT} {}", account.as_str()),
            None => COMMENT.to_owned(),
        };
        self.0
            .write_text(&session.refresh, email, &comment)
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
    for i in 0..3 {
        let session = Saved {
            refresh: format!("session-{i}"),
            email: (i == 1).then(|| "ana@example.org".into()),
            account: (i > 0).then(|| AccountId::new("https://accounts.example", "ana")),
        };
        vault.save(&session).unwrap();
        assert!(os_store(&slot).unwrap().load().unwrap() == Some(session));
    }
    vault.delete().unwrap();
    vault.delete().unwrap();
    assert!(vault.load().unwrap().is_none());
}
