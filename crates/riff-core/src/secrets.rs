//! Secrets: Last.fm public key and system vault for user tokens.
//!
//! Fallback if the vault is unavailable (Linux without Secret Service): storing is refused for the Spotify
//! connection. The user stays logged in until close and a message warns them. The three tokens of
//! `storage.json` (DeepL, Last.fm) stay in the file, as in original Riff. A file encrypted with a local key stored next to it would protect
//! nothing more than a plaintext file.

use crate::{config, paths};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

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

/// Magic of a sealed file.
const SEAL_MAGIC: &[u8; 8] = b"RIFFSEAL";
/// Format version written after the magic.
const SEAL_VERSION: u8 = 1;

/// Failure of [`seal`] or [`unseal`]. Never carries content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
  /// The bytes do not start with the sealed-file magic.
  #[error("data is not sealed")]
  NotSealed,
  /// Sealed by a newer format.
  #[error("sealed with a newer format (version {0})")]
  FutureVersion(u8),
  /// Truncated, corrupted, or sealed for another user, machine or purpose.
  #[error("sealed data unreadable")]
  Unreadable,
  /// The purpose is empty or has a character outside `[a-z0-9-]`.
  #[error("invalid seal purpose")]
  InvalidPurpose,
  /// The platform refused to seal.
  #[error("sealing failed")]
  Failed,
  /// Sealing is not available on this platform.
  #[error("sealing unsupported on this platform")]
  Unsupported,
}

fn check_purpose(purpose: &str) -> Result<(), SealError> {
  let valid = !purpose.is_empty()
    && purpose
      .bytes()
      .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
  if valid {
    Ok(())
  } else {
    Err(SealError::InvalidPurpose)
  }
}

/// Seals `plain` for the current Windows user and machine (DPAPI), bound to `purpose`. Format: `RIFFSEAL`,
/// one version byte, then the DPAPI blob.
///
/// # Errors
/// [`SealError::InvalidPurpose`], [`SealError::Failed`], or [`SealError::Unsupported`] outside Windows.
#[cfg(windows)]
pub fn seal(purpose: &str, plain: &[u8]) -> Result<Vec<u8>, SealError> {
  use windows::Win32::Foundation::{HLOCAL, LocalFree};
  use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
  };
  check_purpose(purpose)?;
  let entropy = format!("riff-rs/webauth/{purpose}").into_bytes();
  let input = CRYPT_INTEGER_BLOB {
    cbData: u32::try_from(plain.len()).map_err(|_| SealError::Failed)?,
    pbData: plain.as_ptr().cast_mut(),
  };
  let entropy_blob = CRYPT_INTEGER_BLOB {
    cbData: u32::try_from(entropy.len()).map_err(|_| SealError::Failed)?,
    pbData: entropy.as_ptr().cast_mut(),
  };
  let mut out = CRYPT_INTEGER_BLOB::default();
  // SAFETY: `input` and `entropy_blob` point to buffers alive and unmodified during the call (the API only
  // reads them); `out` is a valid destination, filled with a buffer allocated by the API.
  unsafe {
    CryptProtectData(
      &raw const input,
      None,
      Some(&raw const entropy_blob),
      None,
      None,
      CRYPTPROTECT_UI_FORBIDDEN,
      &raw mut out,
    )
  }
  .map_err(|_| SealError::Failed)?;
  // SAFETY: on success `out.pbData` points to `out.cbData` readable bytes, until the `LocalFree` below.
  let blob = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
  let mut sealed = Vec::with_capacity(SEAL_MAGIC.len() + 1 + blob.len());
  sealed.extend_from_slice(SEAL_MAGIC);
  sealed.push(SEAL_VERSION);
  sealed.extend_from_slice(blob);
  // SAFETY: `out.pbData` was allocated by the API with LocalAlloc and is not used afterwards.
  unsafe {
    let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
  }
  Ok(sealed)
}

/// Not available outside Windows.
///
/// # Errors
/// Always [`SealError::Unsupported`], or [`SealError::InvalidPurpose`].
#[cfg(not(windows))]
pub fn seal(purpose: &str, _plain: &[u8]) -> Result<Vec<u8>, SealError> {
  check_purpose(purpose)?;
  Err(SealError::Unsupported)
}

/// Opens bytes written by [`seal`] with the same `purpose`. The plaintext is zeroed when dropped.
///
/// # Errors
/// [`SealError::InvalidPurpose`], [`SealError::NotSealed`] (magic absent), [`SealError::FutureVersion`],
/// [`SealError::Unreadable`] (empty blob, other user or purpose, corruption), or [`SealError::Unsupported`]
/// outside Windows.
pub fn unseal(purpose: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
  check_purpose(purpose)?;
  let rest = sealed
    .strip_prefix(SEAL_MAGIC.as_slice())
    .ok_or(SealError::NotSealed)?;
  let (&version, blob) = rest.split_first().ok_or(SealError::Unreadable)?;
  if version != SEAL_VERSION {
    return Err(SealError::FutureVersion(version));
  }
  if blob.is_empty() {
    return Err(SealError::Unreadable);
  }
  unprotect(purpose, blob)
}

#[cfg(windows)]
fn unprotect(purpose: &str, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
  use windows::Win32::Foundation::{HLOCAL, LocalFree};
  use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
  };
  let entropy = format!("riff-rs/webauth/{purpose}").into_bytes();
  let input = CRYPT_INTEGER_BLOB {
    cbData: u32::try_from(blob.len()).map_err(|_| SealError::Unreadable)?,
    pbData: blob.as_ptr().cast_mut(),
  };
  let entropy_blob = CRYPT_INTEGER_BLOB {
    cbData: u32::try_from(entropy.len()).map_err(|_| SealError::Unreadable)?,
    pbData: entropy.as_ptr().cast_mut(),
  };
  let mut out = CRYPT_INTEGER_BLOB::default();
  // SAFETY: `input` and `entropy_blob` point to buffers alive and unmodified during the call; `out` is a valid
  // destination, filled with a buffer allocated by the API.
  unsafe {
    CryptUnprotectData(
      &raw const input,
      None,
      Some(&raw const entropy_blob),
      None,
      None,
      CRYPTPROTECT_UI_FORBIDDEN,
      &raw mut out,
    )
  }
  .map_err(|_| SealError::Unreadable)?;
  if out.pbData.is_null() || out.cbData == 0 {
    if !out.pbData.is_null() {
      // SAFETY: `out.pbData` was allocated by the API with LocalAlloc and is not used afterwards.
      unsafe {
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
      }
    }
    return Ok(Zeroizing::new(Vec::new()));
  }
  // SAFETY: `out.pbData` is non-null and, on success, points to `out.cbData` writable bytes owned by this
  // function until the `LocalFree` below; no other reference to them exists.
  let plain = unsafe { std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize) };
  let copy = Zeroizing::new(plain.to_vec());
  plain.zeroize();
  // SAFETY: `out.pbData` was allocated by the API with LocalAlloc, `plain` is not used afterwards.
  unsafe {
    let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
  }
  Ok(copy)
}

#[cfg(not(windows))]
fn unprotect(_purpose: &str, _blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, SealError> {
  Err(SealError::Unsupported)
}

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
      service: service.unwrap_or_else(|| {
        paths::profile_id().map_or_else(
          || "riff-rs".into(),
          |id| format!("corrode-music-profile-{id}"),
        )
      }),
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

/// Deletes the vault entry of the removed Google sign-in. A missing entry is not an error. No network call.
fn delete_legacy_google(store: &KeyringStore) -> Result<(), SecretError> {
  match store.entry_for(LEGACY_GOOGLE_ACCOUNT)?.delete_credential() {
    Ok(()) | Err(keyring::Error::NoEntry | keyring::Error::NoDefaultStore) => Ok(()),
    Err(e) => Err(store_error(&e)),
  }
}

/// Removes the vault entry `google-auth` left by the removed Google sign-in. The token file of Riff Electron
/// in the data folder is never touched. Best effort, silent, to run once per launch in the main instance.
pub fn remove_legacy_google() {
  if let Err(err) = delete_legacy_google(&KeyringStore::default()) {
    tracing::warn!(account = LEGACY_GOOGLE_ACCOUNT, error = %err, "leftover Google vault entry not removed");
  }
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
    // Removes the test entry from the real vault even if an assertion fails.
    struct Cleanup<'a>(&'a KeyringStore);
    impl Drop for Cleanup<'_> {
      fn drop(&mut self) {
        let _ = delete_legacy_google(self.0);
      }
    }
    store
      .entry_for(LEGACY_GOOGLE_ACCOUNT)
      .unwrap()
      .set_password("x")
      .unwrap();
    let _cleanup = Cleanup(&store);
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

  #[cfg(windows)]
  #[test]
  fn seal_then_unseal_round_trips_exactly() {
    let plain = b"fake-cookie-data \x00\xff end";
    let sealed = seal("youtube", plain).unwrap();
    assert!(sealed.starts_with(b"RIFFSEAL\x01"));
    assert!(!sealed.windows(plain.len()).any(|w| w == plain));
    assert_eq!(unseal("youtube", &sealed).unwrap().as_slice(), plain);
    let empty = seal("youtube", b"").unwrap();
    assert_eq!(unseal("youtube", &empty).unwrap().as_slice(), b"");
  }

  #[cfg(windows)]
  #[test]
  fn unseal_with_another_purpose_fails() {
    let sealed = seal("youtube", b"fake").unwrap();
    assert_eq!(unseal("other", &sealed), Err(SealError::Unreadable));
  }

  #[test]
  fn an_invalid_purpose_is_refused() {
    for purpose in ["", "A", "a/b", "a b", "é"] {
      assert_eq!(
        seal(purpose, b"x"),
        Err(SealError::InvalidPurpose),
        "{purpose:?}"
      );
      assert_eq!(
        unseal(purpose, b"RIFFSEAL\x01x"),
        Err(SealError::InvalidPurpose),
        "{purpose:?}"
      );
    }
  }

  #[test]
  fn unseal_tells_the_failures_apart() {
    assert_eq!(unseal("youtube", b""), Err(SealError::NotSealed));
    assert_eq!(unseal("youtube", b"plain text"), Err(SealError::NotSealed));
    assert_eq!(unseal("youtube", b"RIFFSEA"), Err(SealError::NotSealed));
    assert_eq!(unseal("youtube", b"RIFFSEAL"), Err(SealError::Unreadable));
    assert_eq!(
      unseal("youtube", b"RIFFSEAL\x02blob"),
      Err(SealError::FutureVersion(2))
    );
    assert_eq!(
      unseal("youtube", b"RIFFSEAL\x01"),
      Err(SealError::Unreadable)
    );
  }

  #[cfg(windows)]
  #[test]
  fn a_corrupted_blob_is_unreadable() {
    let mut sealed = seal("youtube", b"fake").unwrap();
    let last = sealed.len() - 1;
    sealed[last] ^= 0xff;
    sealed.truncate(sealed.len() - 3);
    assert_eq!(unseal("youtube", &sealed), Err(SealError::Unreadable));
  }
}
