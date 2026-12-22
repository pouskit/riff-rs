//! Consent: enabled plugins, bound to the SHA-256 of their source. A modified source is no longer active.
//!
//! File specific to the native interface (`riff-plugins.json`), distinct from the `plugins.json` of the old interface.

use crate::manifest::PluginSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

/// Name of the consent file in the plugins folder.
pub const CONSENT_FILE: &str = "riff-plugins.json";
const MAX_CONSENT_BYTES: u64 = 256 * 1024;

/// Plugins enabled by the user, and plugins disabled automatically.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Consent {
  /// File to the hash of the accepted source.
  pub enabled: BTreeMap<String, String>,
  /// File to the reason of the last automatic deactivation.
  pub disabled: BTreeMap<String, String>,
}

/// One decision. Only it is written, never the whole memory: another Riff may have changed the rest of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentChange {
  Grant { file: String, hash: String },
  Revoke(String),
  Disable { file: String, reason: String },
  Forget(String),
}

/// State of a plugin with respect to consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentState {
  /// Never enabled, or disabled.
  Off,
  /// Enabled with this exact source.
  Granted,
  /// Enabled, but the source has changed since: to re-enable after reading the permissions.
  Changed,
}

impl Consent {
  /// Reads the file; missing, too big or invalid: nothing enabled.
  ///
  /// # Errors
  /// The file exists but cannot be read (lock, offline sync): what it says is unknown.
  pub fn load(path: &Path) -> io::Result<Self> {
    let bytes = match fs::metadata(path) {
      Ok(meta) if meta.len() > MAX_CONSENT_BYTES => return Ok(Self::default()),
      Ok(_) => fs::read(path)?,
      Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
      Err(err) => return Err(err),
    };
    Ok(Self::parse(&bytes).unwrap_or_default())
  }

  #[must_use]
  pub fn parse(bytes: &[u8]) -> Option<Self> {
    serde_json::from_slice(bytes).ok()
  }

  pub fn apply(&mut self, change: &ConsentChange) {
    match change {
      ConsentChange::Grant { file, hash } => {
        self.enabled.insert(file.clone(), hash.clone());
        self.disabled.remove(file);
      }
      ConsentChange::Revoke(file) => {
        self.enabled.remove(file);
      }
      // Automatic deactivation (budget, failures), kept across restarts.
      ConsentChange::Disable { file, reason } => {
        self.enabled.remove(file);
        self.disabled.insert(file.clone(), reason.clone());
      }
      ConsentChange::Forget(file) => {
        self.enabled.remove(file);
        self.disabled.remove(file);
      }
    }
  }

  /// Atomic write.
  ///
  /// # Errors
  /// Write failed.
  pub fn save(&self, path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
      fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
  }

  #[must_use]
  pub fn state(&self, source: &PluginSource) -> ConsentState {
    self.state_of(&source.file, &source.hash)
  }

  /// State of the file `file` whose source has the hash `hash`.
  #[must_use]
  pub fn state_of(&self, file: &str, hash: &str) -> ConsentState {
    match self.enabled.get(file) {
      None => ConsentState::Off,
      Some(granted) if granted == hash => ConsentState::Granted,
      Some(_) => ConsentState::Changed,
    }
  }

  /// The user enables this plugin after seeing its permissions.
  pub fn grant(&mut self, source: &PluginSource) {
    self.apply(&ConsentChange::Grant {
      file: source.file.clone(),
      hash: source.hash.clone(),
    });
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::manifest::from_bytes;

  #[test]
  fn a_modified_file_loses_its_consent() {
    let original = from_bytes("a.rhai", b"// @name A\n// @permissions notify\n").unwrap();
    let mut consent = Consent::default();
    assert_eq!(consent.state(&original), ConsentState::Off);
    consent.grant(&original);
    assert_eq!(consent.state(&original), ConsentState::Granted);
    let modified = from_bytes(
      "a.rhai",
      b"// @name A\n// @permissions notify, search, queue\n",
    )
    .unwrap();
    assert_eq!(consent.state(&modified), ConsentState::Changed);
  }

  #[test]
  fn an_automatic_disable_is_kept_and_cleared_by_a_new_grant() {
    let source = from_bytes("a.rhai", b"// @name A\n").unwrap();
    let mut consent = Consent::default();
    consent.grant(&source);
    consent.apply(&ConsentChange::Disable {
      file: "a.rhai".into(),
      reason: "3 failures".into(),
    });
    assert_eq!(consent.state(&source), ConsentState::Off);
    assert_eq!(consent.disabled["a.rhai"], "3 failures");
    consent.grant(&source);
    assert!(consent.disabled.is_empty());
  }

  #[test]
  fn the_file_round_trips_and_a_broken_file_enables_nothing() {
    let dir = crate::test_support::temp_dir("consent");
    let path = dir.join(CONSENT_FILE);
    let source = from_bytes("a.rhai", b"// @name A\n").unwrap();
    let mut consent = Consent::default();
    consent.grant(&source);
    consent.save(&path).unwrap();
    assert_eq!(Consent::load(&path).unwrap(), consent);
    fs::write(&path, "{ broken").unwrap();
    assert_eq!(Consent::load(&path).unwrap(), Consent::default());
    assert_eq!(
      Consent::load(&dir.join("none")).unwrap(),
      Consent::default()
    );
    assert!(Consent::load(&dir).is_err(), "unreadable is not empty");
  }
}
