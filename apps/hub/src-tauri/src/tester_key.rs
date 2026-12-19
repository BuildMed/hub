//! The tester key commands the webview may call (#14; ADR 0003, "Where the
//! tester key lives").
//!
//! The webview sends a pasted key once, to `tester_key_set`, and never gets
//! it back: every command answers only whether a key is set now, or a fixed
//! error message that never contains the key. The engine checks the key's
//! format and keeps it in Windows Credential Manager (`hub_engine::tester_key`).
//! Setting a key when one is set replaces it. The commands run off the main
//! thread (`async`), so a slow credential store never stalls the window.

use hub_engine::tester_key::{KeyStore, SetKeyError, StoreError, TesterKeys, os_store};
use serde::Serialize;

/// The engine's key store for this user, or why this OS has none.
pub struct KeyState(Result<TesterKeys<Box<dyn KeyStore>>, StoreError>);

impl KeyState {
    pub fn from_os() -> Self {
        Self(os_store().map(TesterKeys::new))
    }

    #[cfg(test)]
    fn with(store: Box<dyn KeyStore>) -> Self {
        Self(Ok(TesterKeys::new(store)))
    }

    fn keys(&self) -> Result<&TesterKeys<Box<dyn KeyStore>>, KeyError> {
        self.0.as_ref().map_err(|e| KeyError::store(*e))
    }

    fn status(&self) -> Result<bool, KeyError> {
        self.keys()?.is_set().map_err(KeyError::store)
    }

    fn set(&self, pasted: String) -> Result<bool, KeyError> {
        let keys = self.keys()?;
        keys.set(pasted).map_err(|e| match e {
            SetKeyError::Malformed => KeyError::malformed(),
            SetKeyError::Store(e) => KeyError::store(e),
        })?;
        Ok(true)
    }

    fn remove(&self) -> Result<bool, KeyError> {
        self.keys()?.remove().map_err(KeyError::store)?;
        Ok(false)
    }
}

/// What the webview gets when a command fails: a kind it can branch on and
/// a message to show. Both come from fixed texts and never hold the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyError {
    kind: &'static str,
    message: String,
}

impl KeyError {
    fn malformed() -> Self {
        Self {
            kind: "malformed",
            message: SetKeyError::Malformed.to_string(),
        }
    }

    fn store(error: StoreError) -> Self {
        let kind = match error {
            StoreError::Unsupported => "unsupported",
            StoreError::Corrupt => "corrupt",
            StoreError::Os { .. } => "store",
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }
}

/// Whether a tester key is set.
#[tauri::command(async)]
pub fn tester_key_status(state: tauri::State<'_, KeyState>) -> Result<bool, KeyError> {
    state.status()
}

/// Checks a pasted key and keeps it, replacing any key already set. Answers
/// `true` (a key is set). A malformed paste changes nothing.
#[tauri::command(async)]
pub fn tester_key_set(state: tauri::State<'_, KeyState>, key: String) -> Result<bool, KeyError> {
    state.set(key)
}

/// Removes the tester key. Answers `false` (no key is set).
#[tauri::command(async)]
pub fn tester_key_remove(state: tauri::State<'_, KeyState>) -> Result<bool, KeyError> {
    state.remove()
}

#[cfg(test)]
mod tests {
    use hub_engine::tester_key::{MemoryStore, StoreOp};

    use super::*;

    fn fake_key(fill: &str) -> String {
        let mut key = String::from("bmhub");
        key.push_str("_tk_");
        while key.len() < 52 {
            key.push_str(fill);
        }
        key.truncate(52);
        key
    }

    /// What the webview would receive, as Tauri serialises it.
    fn wire(result: &Result<bool, KeyError>) -> String {
        match result {
            Ok(set) => serde_json::to_string(set).unwrap(),
            Err(e) => serde_json::to_string(e).unwrap(),
        }
    }

    #[test]
    fn the_webview_only_ever_gets_a_boolean_back() {
        let state = KeyState::with(Box::new(MemoryStore::new()));
        let key = fake_key("aB3-x_Z9qW");
        assert_eq!(wire(&state.status()), "false");
        assert_eq!(wire(&state.set(key.clone())), "true");
        assert_eq!(wire(&state.status()), "true");
        // Replacing is setting again.
        assert_eq!(wire(&state.set(fake_key("Rr8_kP-2mN"))), "true");
        assert_eq!(wire(&state.remove()), "false");
        assert_eq!(wire(&state.status()), "false");
        assert_eq!(wire(&state.remove()), "false");
    }

    #[test]
    fn a_malformed_key_gets_a_clear_message_without_the_key() {
        let state = KeyState::with(Box::new(MemoryStore::new()));
        let mut bad = fake_key("Tt5-hJ_7cV");
        bad.push('!');
        let result = state.set(bad.clone());
        let Err(error) = &result else {
            panic!("a malformed key was accepted")
        };
        assert_eq!(error.kind, "malformed");
        assert!(error.message.contains("bmhub_tk_"));
        assert!(!wire(&result).contains(&bad[9..30]));
        assert_eq!(wire(&state.status()), "false");
    }

    #[test]
    fn store_errors_reach_the_webview_without_the_key() {
        let key = fake_key("Yy4_dS-1fG");
        for (error, kind) in [
            (StoreError::Unsupported, "unsupported"),
            (StoreError::Corrupt, "corrupt"),
            (
                StoreError::Os {
                    op: StoreOp::Save,
                    code: 1312,
                },
                "store",
            ),
        ] {
            let state = KeyState::with(Box::new(MemoryStore::failing(error)));
            for result in [state.set(key.clone()), state.status(), state.remove()] {
                assert_eq!(result.as_ref().unwrap_err().kind, kind);
                assert!(!wire(&result).contains(&key[9..30]));
            }
        }
        let none = KeyState(Err(StoreError::Unsupported));
        assert_eq!(none.status().unwrap_err().kind, "unsupported");
    }
}
