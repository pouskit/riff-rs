//! Plugins folder: listing, import by copy, removal, first-launch example.

use crate::consent::{CONSENT_FILE, Consent, ConsentState};
use crate::manifest::{self, MAX_SOURCE_BYTES, Manifest, PluginSource};
use crate::runtime::{state_path, write_atomic};
use std::fs;
use std::path::Path;

/// Example plugin copied at first launch, like `example-hello.js` in Riff.
pub const HELLO_FILE: &str = "hello.rhai";
pub const HELLO_SOURCE: &str = include_str!("../../../docs/plugins/examples/hello.rhai");

/// Entry of the plugin list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginKind {
  Native {
    manifest: Manifest,
    consent: ConsentState,
    /// Hash of the source these permissions were read from: the only one the user can enable.
    hash: String,
  },
  /// `.rhai` rejected: name, size, encoding or header.
  Invalid(String),
  /// Riff JavaScript plugin: never executed.
  Incompatible,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginEntry {
  pub file: String,
  pub kind: PluginKind,
}

/// Result of a folder read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
  pub entries: Vec<PluginEntry>,
  /// Content of the consent file. `None`: it exists but cannot be read for now.
  pub consent: Option<Consent>,
  /// Every valid plugin, consented or not.
  pub sources: Vec<PluginSource>,
}

/// First launch (no consent file): writes the `hello.rhai` example, disabled.
fn first_launch(dir: &Path) {
  let consent = dir.join(CONSENT_FILE);
  if consent.exists() {
    return;
  }
  let _ = fs::create_dir_all(dir);
  let hello = dir.join(HELLO_FILE);
  if !hello.exists() {
    let _ = write_atomic(&hello, HELLO_SOURCE.as_bytes());
  }
  let _ = Consent::default().save(&consent);
}

/// Reads the plugins folder: valid `.rhai`, incompatible `.js`, the rest ignored.
#[must_use]
pub fn scan(dir: &Path) -> Scan {
  first_launch(dir);
  let consent = Consent::load(&dir.join(CONSENT_FILE)).ok();
  let accepted = consent.clone().unwrap_or_default();
  let mut names: Vec<String> = fs::read_dir(dir)
    .map(|entries| {
      entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
    })
    .unwrap_or_default();
  names.sort();
  let mut scan = Scan {
    consent,
    ..Scan::default()
  };
  for file in names {
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".js") {
      scan.entries.push(PluginEntry {
        file,
        kind: PluginKind::Incompatible,
      });
      continue;
    }
    if !lower.ends_with(".rhai") {
      continue;
    }
    let kind = match manifest::load(dir, &file) {
      Ok(source) => {
        let kind = PluginKind::Native {
          manifest: source.manifest.clone(),
          consent: accepted.state(&source),
          hash: source.hash.clone(),
        };
        scan.sources.push(source);
        kind
      }
      Err(err) => PluginKind::Invalid(err.to_string()),
    };
    scan.entries.push(PluginEntry { file, kind });
  }
  scan
}

/// Copies a user-chosen file into the plugins folder, after validation.
/// An imported plugin is never enabled: the user reads its permissions first.
///
/// # Errors
/// Name, size, symbolic link, encoding, header or write rejected, with the reason.
pub fn import(dir: &Path, source_path: &Path) -> Result<String, String> {
  let file = source_path
    .file_name()
    .and_then(|name| name.to_str())
    .ok_or_else(|| "unreadable file name".to_string())?
    .to_string();
  manifest::validate_file_name(&file).map_err(|err| err.to_string())?;
  let meta = fs::symlink_metadata(source_path).map_err(|err| err.to_string())?;
  if meta.file_type().is_symlink() {
    return Err(format!("symbolic link rejected: {file}"));
  }
  if meta.len() > MAX_SOURCE_BYTES {
    return Err(format!(
      "file too large: {} bytes (maximum {MAX_SOURCE_BYTES})",
      meta.len()
    ));
  }
  let bytes = fs::read(source_path).map_err(|err| err.to_string())?;
  manifest::from_bytes(&file, &bytes).map_err(|err| err.to_string())?;
  write_atomic(&dir.join(&file), &bytes).map_err(|err| err.to_string())?;
  Ok(file)
}

/// Removes a plugin file. Its state is erased by [`erase_state`], once its thread has ended.
///
/// # Errors
/// Invalid name or removal failed.
pub fn remove(dir: &Path, file: &str) -> Result<(), String> {
  let lower = file.to_ascii_lowercase();
  if lower.ends_with(".js") {
    if file.contains(['/', '\\']) || file.contains("..") {
      return Err(format!("invalid file name: {file}"));
    }
  } else {
    manifest::validate_file_name(file).map_err(|err| err.to_string())?;
  }
  fs::remove_file(dir.join(file)).map_err(|err| err.to_string())
}

/// Erases the saved state of a removed plugin. `file` comes from [`remove`] or from a running plugin.
pub fn erase_state(state_dir: &Path, file: &str) {
  if !file.contains(['/', '\\']) {
    let _ = fs::remove_file(state_path(state_dir, file));
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_support::temp_dir;

  #[test]
  fn the_first_launch_writes_the_disabled_hello_example_once() {
    let dir = temp_dir("first");
    let scan = scan(&dir);
    assert_eq!(scan.entries.len(), 1);
    assert_eq!(scan.entries[0].file, HELLO_FILE);
    assert!(matches!(
      &scan.entries[0].kind,
      PluginKind::Native { consent: ConsentState::Off, manifest, .. } if manifest.name == "Hello"
    ));
    fs::remove_file(dir.join(HELLO_FILE)).unwrap();
    assert!(super::scan(&dir).entries.is_empty(), "not rewritten");
  }

  #[test]
  fn the_list_marks_javascript_plugins_incompatible_and_refused_files_invalid() {
    let dir = temp_dir("list");
    Consent::default().save(&dir.join(CONSENT_FILE)).unwrap();
    fs::write(dir.join("old.js"), "riff.on('x')").unwrap();
    fs::write(dir.join("bad.rhai"), "fn x() {}").unwrap();
    fs::write(dir.join("ok.rhai"), "// @name Ok\n").unwrap();
    fs::write(dir.join("notes.txt"), "nothing").unwrap();
    let scan = scan(&dir);
    let kinds: Vec<(&str, &PluginKind)> = scan
      .entries
      .iter()
      .map(|entry| (entry.file.as_str(), &entry.kind))
      .collect();
    assert_eq!(kinds.len(), 3);
    assert!(
      matches!(kinds[0], ("bad.rhai", PluginKind::Invalid(reason)) if reason.contains("@name"))
    );
    assert!(matches!(kinds[1], ("ok.rhai", PluginKind::Native { .. })));
    assert!(matches!(kinds[2], ("old.js", PluginKind::Incompatible)));
  }

  #[test]
  fn only_plugins_with_a_matching_consent_are_granted() {
    let dir = temp_dir("granted");
    fs::write(dir.join("a.rhai"), "// @name A\n").unwrap();
    fs::write(dir.join("b.rhai"), "// @name B\n").unwrap();
    let mut consent = Consent::default();
    consent.grant(&manifest::load(&dir, "a.rhai").unwrap());
    consent.grant(&manifest::load(&dir, "b.rhai").unwrap());
    consent.save(&dir.join(CONSENT_FILE)).unwrap();
    fs::write(dir.join("b.rhai"), "// @name B\n// @permissions search\n").unwrap();
    let scan = scan(&dir);
    let states: Vec<_> = scan
      .entries
      .iter()
      .zip(&scan.sources)
      .map(|(entry, source)| match &entry.kind {
        PluginKind::Native { consent, hash, .. } if *hash == source.hash => *consent,
        other => panic!("{other:?}"),
      })
      .collect();
    assert_eq!(states, [ConsentState::Granted, ConsentState::Changed]);
  }

  #[test]
  fn import_copies_a_valid_file_and_refuses_bad_names_and_sizes() {
    let from = temp_dir("import-from");
    let dir = temp_dir("import-to");
    fs::write(from.join("good.rhai"), "// @name Good\n").unwrap();
    assert_eq!(
      import(&dir, &from.join("good.rhai")),
      Ok("good.rhai".to_string())
    );
    assert!(dir.join("good.rhai").exists());

    fs::write(from.join("évil.rhai"), "// @name Bad\n").unwrap();
    assert!(
      import(&dir, &from.join("évil.rhai"))
        .unwrap_err()
        .contains("name")
    );
    fs::write(from.join("plugin.js"), "// @name Js\n").unwrap();
    assert!(
      import(&dir, &from.join("plugin.js"))
        .unwrap_err()
        .contains("name")
    );
    let big = fs::File::create(from.join("big.rhai")).unwrap();
    big.set_len(MAX_SOURCE_BYTES + 1).unwrap();
    assert!(
      import(&dir, &from.join("big.rhai"))
        .unwrap_err()
        .contains("too large")
    );
    fs::write(from.join("nohead.rhai"), "fn x() {}").unwrap();
    assert!(
      import(&dir, &from.join("nohead.rhai"))
        .unwrap_err()
        .contains("@name")
    );
    assert!(!dir.join("nohead.rhai").exists());
  }

  #[test]
  fn remove_deletes_the_plugin_and_its_state_but_never_leaves_the_folder() {
    let dir = temp_dir("remove");
    let state = dir.join("state");
    fs::create_dir_all(&state).unwrap();
    fs::write(dir.join("a.rhai"), "// @name A\n").unwrap();
    fs::write(state_path(&state, "a.rhai"), "{}").unwrap();
    remove(&dir, "a.rhai").unwrap();
    assert!(!dir.join("a.rhai").exists());
    erase_state(&state, "a.rhai");
    assert!(!state_path(&state, "a.rhai").exists());
    assert!(remove(&dir, "../a.rhai").is_err());
    assert!(remove(&dir, "..\\x.js").is_err());
  }

  #[test]
  fn the_hello_example_is_a_valid_plugin() {
    let source = manifest::from_bytes(HELLO_FILE, HELLO_SOURCE.as_bytes()).unwrap();
    assert_eq!(source.manifest.permissions, vec![crate::Permission::Notify]);
    crate::sandbox::compile(HELLO_SOURCE).unwrap();
  }

  #[test]
  fn an_imported_plugin_is_replaced_whole() {
    let (from, dir) = (temp_dir("atomic-from"), temp_dir("atomic"));
    fs::write(from.join("ok.rhai"), "// @name New\n").unwrap();
    fs::write(dir.join("ok.rhai"), "// @name Old\n").unwrap();
    fs::hard_link(dir.join("ok.rhai"), dir.join("kept")).unwrap();
    assert_eq!(
      import(&dir, &from.join("ok.rhai")),
      Ok("ok.rhai".to_string())
    );
    assert_eq!(
      fs::read_to_string(dir.join("ok.rhai")).unwrap(),
      "// @name New\n"
    );
    assert_eq!(
      fs::read_to_string(dir.join("kept")).unwrap(),
      "// @name Old\n"
    );
  }
}
