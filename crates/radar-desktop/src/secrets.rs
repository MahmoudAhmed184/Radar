use rand::Rng;
use rune::credentials::{CredentialError, Credentials};

const SERVICE_PREFIX: &str = "dev.radar.desktop";
/// `SecretStore` slot for Direct Gemini API key (`dev.radar.desktop.gemini-helium`).
pub const GEMINI_API_KEY_SLOT: &str = "gemini-helium";
/// `SecretStore` slot storing the monotonic key revision counter for Direct Gemini API.
pub const GEMINI_KEY_REVISION_SLOT: &str = "gemini-helium-revision";
/// Canonical `#14` `SecretStore` slot for the loopback bridge bearer token (`dev.radar.desktop.radar-bridge-token`).
pub const BRIDGE_TOKEN_SLOT: &str = "radar-bridge-token";

/// Generates a 256-bit random hex bearer token for the loopback WebSocket bridge.
pub fn generate_bridge_token() -> String {
    let mut bytes = [0u8; 32];
    let mut rng = rand::rng();
    rng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// KWallet / Linux Secret Service wrapper backed by Rune's native credentials bridge.
/// Keeps `gemini-helium` API keys and `radar-bridge-token` strictly out of SQLite.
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

    /// Checks whether the Gemini API key slot currently exists (without exposing it).
    pub fn has_gemini_api_key(&self) -> Result<bool, CredentialError> {
        Ok(self.read_secret(GEMINI_API_KEY_SLOT)?.is_some())
    }

    pub fn read_gemini_api_key(&self) -> Result<Option<String>, CredentialError> {
        self.read_secret(GEMINI_API_KEY_SLOT)
    }

    pub fn store_gemini_api_key(&self, key: &str) -> Result<(), CredentialError> {
        self.store_secret(GEMINI_API_KEY_SLOT, "gemini", key.trim())?;
        let _ = self.bump_gemini_key_revision()?;
        Ok(())
    }

    pub fn delete_gemini_api_key(&self) -> Result<bool, CredentialError> {
        let deleted = self.delete_secret(GEMINI_API_KEY_SLOT)?;
        if deleted {
            let _ = self.bump_gemini_key_revision()?;
        }
        Ok(deleted)
    }

    /// Reads the monotonic revision counter tracked in `SecretStore` for the Gemini API key.
    /// Returns `0` when no revision has been recorded yet.
    pub fn read_gemini_key_revision(&self) -> u64 {
        self.read_secret(GEMINI_KEY_REVISION_SLOT)
            .ok()
            .flatten()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Increments the Gemini API key revision stored in `SecretStore` and returns the new value.
    pub fn bump_gemini_key_revision(&self) -> Result<u64, CredentialError> {
        let next = self.read_gemini_key_revision().saturating_add(1);
        self.store_secret(GEMINI_KEY_REVISION_SLOT, "gemini-rev", &next.to_string())?;
        Ok(next)
    }

    /// Returns the `SecretStore` key revision bound by `#33` standing consent for `provider_id`.
    pub fn provider_key_revision(&self, provider_id: &str) -> u64 {
        if provider_id == radar_core::STANDING_CONSENT_GEMINI_PROVIDER {
            self.read_gemini_key_revision()
        } else {
            0
        }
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

    /// Replaces the bridge pairing token in KWallet with a freshly generated token.
    pub fn rotate_bridge_token(&self) -> Result<String, CredentialError> {
        let token = generate_bridge_token();
        self.store_secret(BRIDGE_TOKEN_SLOT, "bridge", &token)?;
        Ok(token)
    }
}
