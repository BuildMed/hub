//! Tester-key target and labels in the shared per-user Windows vault.
use crate::credentials::CredentialError;
pub use crate::credentials::CredentialManager;

use super::{KeyStore, StoreError, StoreOp, TesterKey};

/// The credential's name, as Credential Manager lists it under
/// "Generic Credentials". Prefixed with the app identifier (ADR 0004).
pub const TARGET: &str = "org.buildmed.hub/tester-key";
const USER_NAME: &str = "BuildMed tester";
const COMMENT: &str = "BuildMed Hub tester key";

impl CredentialManager {
    /// The hub's own credential, [`TARGET`].
    pub fn new() -> Self {
        Self::for_target(TARGET)
    }
}

impl Default for CredentialManager {
    fn default() -> Self {
        Self::new()
    }
}

fn store_error(op: StoreOp, error: CredentialError) -> StoreError {
    match error {
        CredentialError::Os(code) => StoreError::Os { op, code },
        CredentialError::Corrupt => StoreError::Corrupt,
    }
}

impl KeyStore for CredentialManager {
    fn load(&self) -> Result<Option<TesterKey>, StoreError> {
        self.read_text()
            .map_err(|e| store_error(StoreOp::Read, e))?
            .map(|text| TesterKey::parse(text).map_err(|_| StoreError::Corrupt))
            .transpose()
    }

    fn save(&self, key: &TesterKey) -> Result<(), StoreError> {
        self.write_text(key.expose(), USER_NAME, COMMENT)
            .map_err(|e| store_error(StoreOp::Save, e))
    }

    fn delete(&self) -> Result<(), StoreError> {
        self.remove().map_err(|e| store_error(StoreOp::Remove, e))
    }
}
