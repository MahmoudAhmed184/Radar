use radar_core::ProxyCredentials;
use rand::Rng;
use rune::credentials::{CredentialError, Credentials};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

const SERVICE_PREFIX: &str = "dev.radar.desktop";
/// `SecretStore` slot for Direct Gemini API key (`dev.radar.desktop.gemini-helium`).
pub const GEMINI_API_KEY_SLOT: &str = "gemini-helium";
/// Canonical `#14` `SecretStore` slot for the loopback bridge bearer token (`dev.radar.desktop.radar-bridge-token`).
pub const BRIDGE_TOKEN_SLOT: &str = "radar-bridge-token";
/// `SecretStore` slot for custom proxy authentication (`dev.radar.desktop.proxy-auth`, #83).
pub const PROXY_CREDENTIALS_SLOT: &str = "proxy-auth";

#[derive(Serialize, Deserialize)]
struct StoredProxyCredentials {
    username: String,
    password: String,
}

/// Generates a 256-bit random hex bearer token for the loopback WebSocket bridge.
pub fn generate_bridge_token() -> String {
    let mut bytes = [0u8; 32];
    let mut rng = rand::rng();
    rng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Cross-platform system keyring wrapper backed by Rune's native credentials bridge
/// (Keychain on macOS, Credential Manager on Windows, Secret Service / KWallet on Linux).
/// Keeps `gemini-helium` API keys and `radar-bridge-token` strictly out of SQLite.
#[derive(Clone)]
pub struct SecretStore {
    creds: Credentials,
}

impl SecretStore {
    /// Opens the OS system keyring (Keychain, Credential Manager, or Secret Service), or an
    /// in-memory store when running headless.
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

    /// Stores a secret string in the system keyring (call off the UI thread).
    pub fn store_secret(
        &self,
        slot: &str,
        account: &str,
        secret: &str,
    ) -> Result<(), CredentialError> {
        self.creds
            .write(&Self::service_name(slot), account, secret.as_bytes())
    }

    /// Reads a secret string from the system keyring (call off the UI thread).
    pub fn read_secret(&self, slot: &str) -> Result<Option<String>, CredentialError> {
        let opt = self.creds.read(&Self::service_name(slot))?;
        Ok(opt.map(|cred| String::from_utf8_lossy(cred.secret()).into_owned()))
    }

    /// Deletes a secret slot idempotently (call off the UI thread).
    pub fn delete_secret(&self, slot: &str) -> Result<bool, CredentialError> {
        self.creds.delete(&Self::service_name(slot))
    }

    /// Checks whether the Gemini API key slot currently exists (without exposing it).
    pub fn has_gemini_api_key(&self) -> Result<bool, CredentialError> {
        Ok(self.read_secret(GEMINI_API_KEY_SLOT)?.is_some())
    }

    pub fn read_gemini_api_key(&self) -> Result<Option<String>, CredentialError> {
        self.read_secret(GEMINI_API_KEY_SLOT)
    }

    pub fn store_gemini_api_key(&self, key: &str) -> Result<(), CredentialError> {
        self.store_secret(GEMINI_API_KEY_SLOT, "gemini", key.trim())
    }

    pub fn delete_gemini_api_key(&self) -> Result<bool, CredentialError> {
        self.delete_secret(GEMINI_API_KEY_SLOT)
    }

    /// Returns the existing bridge pairing token or creates and stores a new one.
    pub fn get_or_create_bridge_token(&self) -> Result<String, CredentialError> {
        if let Some(existing) = self.read_secret(BRIDGE_TOKEN_SLOT)?
            && !existing.trim().is_empty()
        {
            return Ok(existing);
        }
        let token = generate_bridge_token();
        self.store_secret(BRIDGE_TOKEN_SLOT, "bridge", &token)?;
        Ok(token)
    }

    /// Replaces the bridge pairing token in the system keyring with a freshly generated token.
    pub fn rotate_bridge_token(&self) -> Result<String, CredentialError> {
        let token = generate_bridge_token();
        self.store_secret(BRIDGE_TOKEN_SLOT, "bridge", &token)?;
        Ok(token)
    }

    /// Checks whether custom proxy credentials currently exist in the keyring (without exposing them).
    pub fn has_proxy_credentials(&self) -> Result<bool, CredentialError> {
        Ok(self.read_proxy_credentials()?.is_some())
    }

    /// Reads custom proxy credentials from the system keyring (`dev.radar.desktop.proxy-auth`).
    pub fn read_proxy_credentials(&self) -> Result<Option<ProxyCredentials>, CredentialError> {
        let Some(raw) = self.read_secret(PROXY_CREDENTIALS_SLOT)? else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<StoredProxyCredentials>(&raw) else {
            return Ok(None);
        };
        let creds = ProxyCredentials::new(parsed.username, parsed.password);
        Ok((!creds.is_empty()).then_some(creds))
    }

    /// Stores custom proxy credentials exclusively in the system keyring.
    /// Deletes the slot if both username and password are empty.
    pub fn store_proxy_credentials(&self, creds: &ProxyCredentials) -> Result<(), CredentialError> {
        if creds.is_empty() {
            let _ = self.delete_proxy_credentials()?;
            return Ok(());
        }
        let payload = StoredProxyCredentials {
            username: creds.username.clone(),
            password: creds.password.clone(),
        };
        let encoded = serde_json::to_string(&payload).unwrap_or_default();
        self.store_secret(PROXY_CREDENTIALS_SLOT, "proxy", &encoded)
    }

    /// Deletes stored custom proxy credentials idempotently.
    pub fn delete_proxy_credentials(&self) -> Result<bool, CredentialError> {
        self.delete_secret(PROXY_CREDENTIALS_SLOT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_credentials_round_trip_and_clear_in_secret_store() {
        let store = SecretStore::in_memory();
        assert!(!store.has_proxy_credentials().unwrap());
        assert!(store.read_proxy_credentials().unwrap().is_none());

        let creds = ProxyCredentials::new("alice", "s3cr3t@pw");
        store.store_proxy_credentials(&creds).unwrap();
        assert!(store.has_proxy_credentials().unwrap());
        assert_eq!(store.read_proxy_credentials().unwrap(), Some(creds));

        assert!(store.delete_proxy_credentials().unwrap());
        assert!(!store.has_proxy_credentials().unwrap());
        assert!(store.read_proxy_credentials().unwrap().is_none());
    }
}
