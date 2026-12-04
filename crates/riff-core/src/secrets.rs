//! Secrets: Last.fm public key and system vault for user tokens.
//!
//! Fallback if the vault is unavailable (Linux without Secret Service): storing is refused for the Spotify
//! connection. The user stays logged in until close and a message warns them. The three tokens of
//! `storage.json` (DeepL, Last.fm) stay in the file, as in original Riff. A file encrypted with a local key stored next to it would protect
//! nothing more than a plaintext file.

use crate::config;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Debug;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

/// Last.fm API key of the application, read-only and without `api_secret`: it identifies the client but opens
/// no account. Every distributed client contains it anyway: it therefore stays in the binary, and the data stays
/// in a separate file so that it appears in only one place. Overridable by `lastfmApiKey` in `config.json`.
pub const LASTFM_PUBLIC_API_KEY: &str =
  include_str!("../assets/lastfm-public-api-key.txt").trim_ascii();

/// Last.fm key to use: the user key if set, otherwise the application key.
#[must_use]
pub fn lastfm_api_key() -> String {
  let config = config::read_config();
  let custom = config
    .get("lastfmApiKey")
    .and_then(Value::as_str)
    .unwrap_or("")
    .trim();
  if custom.is_empty() {
    LASTFM_PUBLIC_API_KEY.to_string()
  } else {
    custom.to_string()
  }
}

/// Secrets kept in the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretName {
  SpotifyAuth,
  LastfmSession,
  DeeplKey,
  LastfmApiSecret,
}

impl SecretName {
  const fn account(self) -> &'static str {
    match self {
      Self::SpotifyAuth => "spotify-auth",
      Self::LastfmSession => "lastfm-session",
      Self::DeeplKey => "deepl-key",
      Self::LastfmApiSecret => "lastfm-api-secret",
    }
  }
}

/// Vault failure. Never carries the secret content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("secret store unavailable: {0}")]
pub struct SecretError(pub String);

/// Secrets vault.
pub trait SecretStore: Send + Sync + Debug {
  /// Reads a secret. `Ok(None)` if it does not exist.
  ///
  /// # Errors
  /// [`SecretError`] if the vault is inaccessible.
  fn get(&self, name: SecretName) -> Result<Option<String>, SecretError>;

  /// Writes a secret.
  ///
  /// # Errors
  /// [`SecretError`] if the vault is inaccessible or refuses the value.
  fn set(&self, name: SecretName, value: &str) -> Result<(), SecretError>;

  /// Deletes a secret. Deleting a missing secret is not an error.
  ///
  /// # Errors
  /// [`SecretError`] if the vault is inaccessible.
  fn delete(&self, name: SecretName) -> Result<(), SecretError>;
}

/// System vault: Credential Manager on Windows, Keychain on macOS, Secret Service on Linux.
#[derive(Debug, Clone)]
pub struct KeyringStore {
  service: String,
}

impl Default for KeyringStore {
  /// Service `riff-rs`. `RIFF_KEYRING_SERVICE` replaces it, so that tests and scripts never touch
  /// the real user tokens.
  fn default() -> Self {
    let service = std::env::var("RIFF_KEYRING_SERVICE")
      .ok()
      .filter(|s| !s.is_empty());
    Self {
      service: service.unwrap_or_else(|| "riff-rs".to_string()),
    }
  }
}

// The detail of `keyring::Error` may embed the secret bytes (`BadEncoding`): only its kind is kept.
fn store_error(err: &keyring::Error) -> SecretError {
  let kind = match err {
    keyring::Error::NoStorageAccess(_) => "no access",
    keyring::Error::NoDefaultStore => "no store",
    keyring::Error::TooLong(..) => "value too long",
    keyring::Error::BadEncoding(_) | keyring::Error::BadDataFormat(..) => "unreadable entry",
    _ => "platform failure",
  };
  SecretError(kind.to_string())
}

impl KeyringStore {
  fn entry(&self, name: SecretName) -> Result<keyring::Entry, SecretError> {
    self.entry_for(name.account())
  }

  fn entry_for(&self, account: &str) -> Result<keyring::Entry, SecretError> {
    keyring::Entry::new(&self.service, account).map_err(|e| store_error(&e))
  }
}

/// Vault account of the removed Google sign-in.
const LEGACY_GOOGLE_ACCOUNT: &str = "google-auth";
/// Sealed token file of the removed Google sign-in, in the data folder.
const LEGACY_GOOGLE_FILE: &str = "google-oauth.enc";

/// Deletes the vault entry of the removed Google sign-in. A missing entry is not an error. No network call.
fn delete_legacy_google(store: &KeyringStore) -> Result<(), SecretError> {
  match store.entry_for(LEGACY_GOOGLE_ACCOUNT)?.delete_credential() {
    Ok(()) | Err(keyring::Error::NoEntry | keyring::Error::NoDefaultStore) => Ok(()),
    Err(e) => Err(store_error(&e)),
  }
}

fn remove_legacy_google_in(store: &KeyringStore, data_dir: &Path) {
  if let Err(err) = delete_legacy_google(store) {
    tracing::warn!(account = LEGACY_GOOGLE_ACCOUNT, error = %err, "leftover Google vault entry not removed");
  }
  if let Err(err) = fs::remove_file(data_dir.join(LEGACY_GOOGLE_FILE))
    && err.kind() != std::io::ErrorKind::NotFound
  {
    tracing::warn!(file = LEGACY_GOOGLE_FILE, kind = ?err.kind(), "leftover Google token file not removed");
  }
}

/// Removes what the removed Google sign-in left behind: the vault entry `google-auth` and the file
/// `google-oauth.enc` of the data folder. Best effort, silent, to run once per launch in the main instance.
pub fn remove_legacy_google(data_dir: &Path) {
  remove_legacy_google_in(&KeyringStore::default(), data_dir);
}

impl SecretStore for KeyringStore {
  fn get(&self, name: SecretName) -> Result<Option<String>, SecretError> {
    match self.entry(name)?.get_password() {
      Ok(value) => Ok(Some(value)),
      Err(keyring::Error::NoEntry) => Ok(None),
      Err(e) => Err(store_error(&e)),
    }
  }

  fn set(&self, name: SecretName, value: &str) -> Result<(), SecretError> {
    self
      .entry(name)?
      .set_password(value)
      .map_err(|e| store_error(&e))
  }

  fn delete(&self, name: SecretName) -> Result<(), SecretError> {
    match self.entry(name)?.delete_credential() {
      Ok(()) | Err(keyring::Error::NoEntry | keyring::Error::NoDefaultStore) => Ok(()),
      Err(e) => Err(store_error(&e)),
    }
  }
}

/// In-memory vault, lost on close: tests, and any use where nothing must touch the system vault.
#[derive(Debug, Default)]
pub struct MemoryStore(Mutex<HashMap<SecretName, String>>);

impl SecretStore for MemoryStore {
  fn get(&self, name: SecretName) -> Result<Option<String>, SecretError> {
    Ok(
      self
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&name)
        .cloned(),
    )
  }

  fn set(&self, name: SecretName, value: &str) -> Result<(), SecretError> {
    self
      .0
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .insert(name, value.to_string());
    Ok(())
  }

  fn delete(&self, name: SecretName) -> Result<(), SecretError> {
    self
      .0
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .remove(&name);
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_public_lastfm_key_is_a_clean_token() {
    assert_eq!(LASTFM_PUBLIC_API_KEY.len(), 32);
    assert!(LASTFM_PUBLIC_API_KEY.chars().all(|c| c.is_ascii_hexdigit()));
  }

  #[test]
  fn memory_store_round_trips() {
    let store = MemoryStore::default();
    assert_eq!(store.get(SecretName::DeeplKey), Ok(None));
    store.set(SecretName::DeeplKey, "k").unwrap();
    assert_eq!(store.get(SecretName::DeeplKey), Ok(Some("k".to_string())));
    assert_eq!(store.get(SecretName::LastfmSession), Ok(None));
    store.delete(SecretName::DeeplKey).unwrap();
    store.delete(SecretName::DeeplKey).unwrap();
    assert_eq!(store.get(SecretName::DeeplKey), Ok(None));
  }

  /// Writes then erases a dedicated entry in the real system vault.
  #[cfg(windows)]
  #[test]
  fn keyring_store_round_trips_in_the_system_store() {
    let store = KeyringStore {
      service: format!("riff-rs-test-{}", std::process::id()),
    };
    let name = SecretName::DeeplKey;
    assert_eq!(store.get(name), Ok(None));
    store.delete(name).unwrap();
    store.set(name, "valeur de test é").unwrap();
    let read_back = store.get(name);
    store.delete(name).unwrap();
    assert_eq!(read_back, Ok(Some("valeur de test é".to_string())));
    assert_eq!(store.get(name), Ok(None));
  }

  #[test]
  fn legacy_google_cleanup_removes_the_file_and_tolerates_its_absence() {
    let dir = std::env::temp_dir().join(format!("riff-legacy-google-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let store = KeyringStore {
      service: format!("riff-rs-test-legacy-{}", std::process::id()),
    };
    fs::write(dir.join(LEGACY_GOOGLE_FILE), "enc").unwrap();
    fs::write(dir.join("user-data.json"), "{}").unwrap();
    remove_legacy_google_in(&store, &dir);
    assert!(!dir.join(LEGACY_GOOGLE_FILE).exists());
    assert!(dir.join("user-data.json").is_file());
    remove_legacy_google_in(&store, &dir);
    remove_legacy_google_in(&store, &dir.join("missing"));
    let _ = fs::remove_dir_all(&dir);
  }

  /// A vault without the `google-auth` entry gives no error.
  #[cfg(windows)]
  #[test]
  fn legacy_google_vault_cleanup_without_entry_is_not_an_error() {
    let store = KeyringStore {
      service: format!("riff-rs-test-legacy-vault-{}", std::process::id()),
    };
    assert_eq!(delete_legacy_google(&store), Ok(()));
  }

  /// A leftover entry is deleted, then a second cleanup still succeeds.
  #[cfg(windows)]
  #[test]
  fn legacy_google_vault_cleanup_deletes_an_existing_entry() {
    let store = KeyringStore {
      service: format!("riff-rs-test-legacy-entry-{}", std::process::id()),
    };
    store
      .entry_for(LEGACY_GOOGLE_ACCOUNT)
      .unwrap()
      .set_password("x")
      .unwrap();
    assert_eq!(delete_legacy_google(&store), Ok(()));
    assert!(matches!(
      store
        .entry_for(LEGACY_GOOGLE_ACCOUNT)
        .unwrap()
        .get_password(),
      Err(keyring::Error::NoEntry)
    ));
    assert_eq!(delete_legacy_google(&store), Ok(()));
  }
}
