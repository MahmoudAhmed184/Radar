use rune::credentials::{CredentialError, Credentials};

const SERVICE_PREFIX: &str = "dev.radar.desktop";

/// KWallet / Linux Secret Service wrapper backed by Rune's native credentials bridge.
/// In v1 this provides the secure secret-storage hook so v2 (`gemini-helium` API keys, etc.)
/// never touches plaintext SQLite or config files.
#[derive(Clone)]
pub struct SecretStore {
    creds: Credentials,
}

impl SecretStore {
    /// Opens the OS Secret Service (KWallet on KDE Plasma), or an in-memory store when headless.
    pub fn open_default() -> Self {
        let creds = if rune::is_headless() {
            Credentials::memory()
        } else {
            Credentials::system()
        };
        Self { creds }
    }

    pub fn in_memory() -> Self {
        Self {
            creds: Credentials::memory(),
        }
    }

    fn service_name(slot: &str) -> String {
        format!("{SERVICE_PREFIX}.{slot}")
    }

    /// Stores a secret string in KWallet / Secret Service (call off the UI thread).
    pub fn store_secret(
        &self,
        slot: &str,
        account: &str,
        secret: &str,
    ) -> Result<(), CredentialError> {
        self.creds
            .write(&Self::service_name(slot), account, secret.as_bytes())
    }

    /// Reads a secret string from KWallet / Secret Service (call off the UI thread).
    pub fn read_secret(&self, slot: &str) -> Result<Option<String>, CredentialError> {
        let opt = self.creds.read(&Self::service_name(slot))?;
        Ok(opt.map(|cred| String::from_utf8_lossy(cred.secret()).into_owned()))
    }

    /// Deletes a secret slot idempotently (call off the UI thread).
    pub fn delete_secret(&self, slot: &str) -> Result<bool, CredentialError> {
        self.creds.delete(&Self::service_name(slot))
    }

    /// Checks whether the reserved v2 Gemini API key slot currently exists (without exposing it).
    pub fn has_gemini_api_key(&self) -> Result<bool, CredentialError> {
        Ok(self.read_secret("gemini-helium")?.is_some())
    }
}
