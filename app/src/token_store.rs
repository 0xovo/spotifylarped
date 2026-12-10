//! Token storage. The refresh token is a real secret: it lives ONLY in the OS
//! keyring (service `spotifylarped`), never in a file in the repo or state dir.
//! Keyring contents do not migrate between machines; a moved install re-logs in
//! (see MIGRATION.md).

use crate::error::{EngineError, Result};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub const KEYRING_SERVICE: &str = "spotifylarped";
pub const KEYRING_USER: &str = "spotify-token";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix seconds when the access token expires.
    pub expires_at_unix: i64,
    /// Space-joined scopes the token was granted.
    pub scopes: String,
}

impl TokenSet {
    pub fn is_expired(&self, now_unix: i64, skew_secs: i64) -> bool {
        now_unix + skew_secs >= self.expires_at_unix
    }
}

pub trait TokenStore: Send + Sync {
    fn save(&self, token: &TokenSet) -> Result<()>;
    fn load(&self) -> Result<Option<TokenSet>>;
    fn clear(&self) -> Result<()>;
}

/// OS keyring backend (Secret Service / Keychain / Windows Credential Manager
/// via the `keyring` crate).
pub struct KeyringTokenStore {
    service: String,
    user: String,
}

impl KeyringTokenStore {
    pub fn new() -> Self {
        Self {
            service: KEYRING_SERVICE.to_string(),
            user: KEYRING_USER.to_string(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &self.user)
            .map_err(|e| EngineError::TokenStore(e.to_string()))
    }
}

impl Default for KeyringTokenStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenStore for KeyringTokenStore {
    fn save(&self, token: &TokenSet) -> Result<()> {
        let json = serde_json::to_string(token)?;
        self.entry()?
            .set_password(&json)
            .map_err(|e| EngineError::TokenStore(e.to_string()))
    }

    fn load(&self) -> Result<Option<TokenSet>> {
        match self.entry()?.get_password() {
            Ok(json) => Ok(Some(serde_json::from_str(&json)?)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(EngineError::TokenStore(e.to_string())),
        }
    }

    fn clear(&self) -> Result<()> {
        match self.entry()?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(EngineError::TokenStore(e.to_string())),
        }
    }
}

/// In-memory backend for tests and headless runs. Holds nothing on disk.
#[derive(Default)]
pub struct InMemoryTokenStore {
    inner: Mutex<Option<TokenSet>>,
}

impl TokenStore for InMemoryTokenStore {
    fn save(&self, token: &TokenSet) -> Result<()> {
        *self.inner.lock().unwrap() = Some(token.clone());
        Ok(())
    }

    fn load(&self) -> Result<Option<TokenSet>> {
        Ok(self.inner.lock().unwrap().clone())
    }

    fn clear(&self) -> Result<()> {
        *self.inner.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TokenSet {
        TokenSet {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at_unix: 2_000_000_000,
            scopes: "user-read-private".into(),
        }
    }

    #[test]
    fn in_memory_roundtrip() {
        let store = InMemoryTokenStore::default();
        assert_eq!(store.load().unwrap(), None);
        store.save(&sample()).unwrap();
        assert_eq!(store.load().unwrap(), Some(sample()));
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
    }

    #[test]
    fn token_set_json_roundtrip() {
        let json = serde_json::to_string(&sample()).unwrap();
        let back: TokenSet = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sample());
    }

    #[test]
    fn expiry_with_skew() {
        let t = sample();
        assert!(!t.is_expired(1_999_999_000, 60));
        assert!(t.is_expired(1_999_999_970, 60));
        assert!(t.is_expired(2_000_000_001, 0));
    }
}
