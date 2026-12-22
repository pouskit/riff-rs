//! Plugin header (`// @name ...`), file name and bounded source read.

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::Path;

/// Maximum size of a `.rhai` file (decision 3).
pub const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
/// Maximum length of a plugin file name.
pub const MAX_FILE_NAME: usize = 128;
/// The header is read from the first lines only.
const HEADER_LINES: usize = 64;
/// Maximum length of a header value, in characters.
const MAX_FIELD_CHARS: usize = 200;
/// Extension of native plugins.
pub const EXTENSION: &str = ".rhai";

const RESERVED_WINDOWS: [&str; 22] = [
  "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
  "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Permission declared by `@permissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
  Queue,
  Library,
  Search,
  Shuffle,
  Notify,
}

impl Permission {
  pub const ALL: [Self; 5] = [
    Self::Queue,
    Self::Library,
    Self::Search,
    Self::Shuffle,
    Self::Notify,
  ];

  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Queue => "queue",
      Self::Library => "library",
      Self::Search => "search",
      Self::Shuffle => "shuffle",
      Self::Notify => "notify",
    }
  }

  /// Exact name, lowercase.
  #[must_use]
  pub fn parse(value: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|perm| perm.as_str() == value)
  }
}

/// Errors from a plugin's header, name or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
  #[error("invalid file name: {0}")]
  InvalidName(String),
  #[error("file too large: {size} bytes (maximum {MAX_SOURCE_BYTES})")]
  TooLarge { size: u64 },
  #[error("symbolic link rejected: {0}")]
  Symlink(String),
  #[error("missing metadata: @{0}")]
  Missing(&'static str),
  #[error("unknown permission: {0}")]
  UnknownPermission(String),
  #[error("unreadable file: {0}")]
  Read(String),
  #[error("file is not UTF-8")]
  NotUtf8,
}

/// Plugin metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifest {
  pub name: String,
  pub author: String,
  pub version: String,
  pub description: String,
  /// Sorted, no duplicates. Empty by default: no permission.
  pub permissions: Vec<Permission>,
}

impl Manifest {
  #[must_use]
  pub fn allows(&self, permission: Permission) -> bool {
    self.permissions.contains(&permission)
  }
}

/// Source read, validated and hashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSource {
  pub file: String,
  pub manifest: Manifest,
  pub code: String,
  /// Hexadecimal SHA-256 of the source: consent is bound to it.
  pub hash: String,
}

/// Accepted file name: `^[A-Za-z0-9._ -]+\.rhai$`, no `..`, no reserved Windows name.
///
/// # Errors
/// [`ManifestError::InvalidName`].
pub fn validate_file_name(name: &str) -> Result<(), ManifestError> {
  let invalid = || ManifestError::InvalidName(name.chars().take(MAX_FILE_NAME).collect());
  let stem = name.strip_suffix(EXTENSION).ok_or_else(invalid)?;
  let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-');
  if stem.is_empty()
    || name.len() > MAX_FILE_NAME
    || !stem.chars().all(allowed)
    || name.contains("..")
    || stem.starts_with([' ', '.'])
    || stem.ends_with([' ', '.'])
  {
    return Err(invalid());
  }
  let base = stem.split('.').next().unwrap_or(stem).to_ascii_lowercase();
  if RESERVED_WINDOWS.contains(&base.as_str()) {
    return Err(invalid());
  }
  Ok(())
}

/// Characters that break or reorder the line around them: a title could rewrite the sentence that quotes it.
#[must_use]
pub const fn is_layout_control(c: char) -> bool {
  matches!(
    c,
    '\u{061C}'
      | '\u{200E}'
      | '\u{200F}'
      | '\u{2028}'..='\u{202E}'
      | '\u{2066}'..='\u{2069}'
  )
}

/// Characters that show nothing or reorder the text: two names that differ only by them look the same.
/// The joiners (U+200C, U+200D) are among them: use only for names, some scripts and emoji need them.
#[must_use]
pub const fn is_invisible(c: char) -> bool {
  is_layout_control(c)
    || matches!(
      c,
      '\u{00AD}'
        | '\u{034F}'
        | '\u{115F}'
        | '\u{1160}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200D}'
        | '\u{2060}'..='\u{206F}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Displayable text: control characters removed, length bounded.
#[must_use]
pub fn clean_text(value: &str, max_chars: usize) -> String {
  value
    .chars()
    .filter(|c| !c.is_control() && !is_layout_control(*c))
    .take(max_chars)
    .collect::<String>()
    .trim()
    .to_string()
}

/// Reads the header: `//` lines at the start of the file.
///
/// # Errors
/// Missing `@name`, or unknown permission.
pub fn parse_header(code: &str) -> Result<Manifest, ManifestError> {
  let mut manifest = Manifest::default();
  for line in code.lines().take(HEADER_LINES) {
    let line = line.trim();
    if line.is_empty() {
      continue;
    }
    let Some(comment) = line.strip_prefix("//") else {
      break;
    };
    let Some(tag) = comment.trim().strip_prefix('@') else {
      continue;
    };
    let (key, value) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
    let value = clean_text(&value.replace(is_invisible, ""), MAX_FIELD_CHARS);
    match key.to_ascii_lowercase().as_str() {
      "name" => manifest.name = value,
      "author" => manifest.author = value,
      "version" => manifest.version = value,
      "description" => manifest.description = value,
      "permissions" => {
        for item in value
          .split(',')
          .map(str::trim)
          .filter(|item| !item.is_empty())
        {
          let perm = Permission::parse(&item.to_ascii_lowercase())
            .ok_or_else(|| ManifestError::UnknownPermission(item.to_string()))?;
          manifest.permissions.push(perm);
        }
      }
      _ => {}
    }
  }
  if manifest.name.is_empty() {
    return Err(ManifestError::Missing("name"));
  }
  manifest.permissions.sort_unstable();
  manifest.permissions.dedup();
  Ok(manifest)
}

/// Hexadecimal SHA-256.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
  Sha256::digest(bytes)
    .iter()
    .fold(String::with_capacity(64), |mut out, byte| {
      let _ = write!(out, "{byte:02x}");
      out
    })
}

/// Validates a source already in memory.
///
/// # Errors
/// Name, size, encoding or header rejected.
pub fn from_bytes(file: &str, bytes: &[u8]) -> Result<PluginSource, ManifestError> {
  validate_file_name(file)?;
  let size = bytes.len() as u64;
  if size > MAX_SOURCE_BYTES {
    return Err(ManifestError::TooLarge { size });
  }
  let code = std::str::from_utf8(bytes).map_err(|_| ManifestError::NotUtf8)?;
  let manifest = parse_header(code)?;
  Ok(PluginSource {
    file: file.to_string(),
    manifest,
    code: code.to_string(),
    hash: sha256_hex(bytes),
  })
}

/// Reads `dir/file`: name validated before any access, symbolic link rejected, size checked before reading.
///
/// # Errors
/// See [`ManifestError`].
pub fn load(dir: &Path, file: &str) -> Result<PluginSource, ManifestError> {
  validate_file_name(file)?;
  let path = dir.join(file);
  let meta = fs::symlink_metadata(&path).map_err(|err| ManifestError::Read(err.to_string()))?;
  if meta.file_type().is_symlink() {
    return Err(ManifestError::Symlink(file.to_string()));
  }
  if !meta.is_file() {
    return Err(ManifestError::Read(format!("{file} is not a file")));
  }
  if meta.len() > MAX_SOURCE_BYTES {
    return Err(ManifestError::TooLarge { size: meta.len() });
  }
  let mut bytes = Vec::with_capacity(meta.len() as usize);
  fs::File::open(&path)
    .and_then(|handle| handle.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes))
    .map_err(|err| ManifestError::Read(err.to_string()))?;
  from_bytes(file, &bytes)
}

#[cfg(test)]
mod tests {
  use super::*;

  const HEADER: &str = "// @name Hello\n// @author Riff\n// @version 1.0.0\n// @description Says hello\n// @permissions notify, queue\n\nfn on_ready() {}\n";

  #[test]
  fn a_full_header_is_read() {
    let manifest = parse_header(HEADER).unwrap();
    assert_eq!(manifest.name, "Hello");
    assert_eq!(manifest.author, "Riff");
    assert_eq!(manifest.version, "1.0.0");
    assert_eq!(manifest.description, "Says hello");
    assert_eq!(
      manifest.permissions,
      vec![Permission::Queue, Permission::Notify]
    );
  }

  #[test]
  fn missing_metadata_is_refused() {
    assert_eq!(
      parse_header("fn on_ready() {}"),
      Err(ManifestError::Missing("name"))
    );
    assert_eq!(
      parse_header("// @author Riff\n"),
      Err(ManifestError::Missing("name"))
    );
  }

  #[test]
  fn the_header_stops_at_the_first_code_line() {
    let code = "// @name A\nlet x = 1;\n// @permissions queue\n";
    assert!(parse_header(code).unwrap().permissions.is_empty());
  }

  #[test]
  fn no_permission_is_the_default() {
    assert!(parse_header("// @name A").unwrap().permissions.is_empty());
  }

  #[test]
  fn an_unknown_permission_is_refused_with_its_name() {
    assert_eq!(
      parse_header("// @name A\n// @permissions queue, files\n"),
      Err(ManifestError::UnknownPermission("files".to_string()))
    );
  }

  #[test]
  fn duplicate_permissions_are_merged() {
    let manifest = parse_header("// @name A\n// @permissions notify,notify, NOTIFY\n").unwrap();
    assert_eq!(manifest.permissions, vec![Permission::Notify]);
  }

  #[test]
  fn control_characters_are_removed_from_metadata() {
    let manifest = parse_header("// @name A\u{1b}[31mB\u{7}\n").unwrap();
    assert_eq!(manifest.name, "A[31mB");
  }

  #[test]
  fn non_ascii_metadata_is_kept() {
    assert_eq!(
      parse_header("// @name Café à l'été\n").unwrap().name,
      "Café à l'été"
    );
  }

  #[test]
  fn valid_names_are_accepted() {
    for name in ["hello.rhai", "better-shuffle.rhai", "My plugin_2.v1.rhai"] {
      assert_eq!(validate_file_name(name), Ok(()), "{name}");
    }
  }

  #[test]
  fn hostile_names_are_refused() {
    for name in [
      "",
      ".rhai",
      "hello.js",
      "hello.RHAI",
      "../hello.rhai",
      "a/b.rhai",
      "a\\b.rhai",
      "C:hello.rhai",
      "a..b.rhai",
      "café.rhai",
      "héllo.rhai",
      "plugin\u{0}.rhai",
      "CON.rhai",
      "nul.rhai",
      "com1.backup.rhai",
      " hello.rhai",
      "hello .rhai",
      ".hidden.rhai",
      &format!("{}.rhai", "a".repeat(200)),
    ] {
      assert!(
        matches!(validate_file_name(name), Err(ManifestError::InvalidName(_))),
        "{name:?}"
      );
    }
  }

  #[test]
  fn a_file_over_one_megabyte_is_refused() {
    let big = vec![b' '; MAX_SOURCE_BYTES as usize + 1];
    assert_eq!(
      from_bytes("big.rhai", &big),
      Err(ManifestError::TooLarge {
        size: MAX_SOURCE_BYTES + 1
      })
    );
  }

  #[test]
  fn invalid_utf8_is_refused() {
    assert_eq!(
      from_bytes("a.rhai", b"// @name A\n\xff\xfe"),
      Err(ManifestError::NotUtf8)
    );
  }

  #[test]
  fn the_hash_is_the_sha256_of_the_source() {
    let source = from_bytes("a.rhai", b"// @name A\n").unwrap();
    assert_eq!(source.hash.len(), 64);
    assert_eq!(
      sha256_hex(b""),
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
  }

  use crate::test_support::temp_dir;

  #[test]
  fn load_reads_a_valid_file_and_checks_the_size_first() {
    let dir = temp_dir("load");
    fs::write(dir.join("ok.rhai"), HEADER).unwrap();
    let source = load(&dir, "ok.rhai").unwrap();
    assert_eq!(source.manifest.name, "Hello");
    assert_eq!(source.hash, sha256_hex(HEADER.as_bytes()));

    let big = fs::File::create(dir.join("big.rhai")).unwrap();
    big.set_len(MAX_SOURCE_BYTES + 10).unwrap();
    assert_eq!(
      load(&dir, "big.rhai"),
      Err(ManifestError::TooLarge {
        size: MAX_SOURCE_BYTES + 10
      })
    );
    assert!(matches!(
      load(&dir, "../ok.rhai"),
      Err(ManifestError::InvalidName(_))
    ));
  }

  #[cfg(unix)]
  #[test]
  fn load_refuses_a_symlink() {
    let dir = temp_dir("link");
    fs::write(dir.join("real.rhai"), HEADER).unwrap();
    std::os::unix::fs::symlink(dir.join("real.rhai"), dir.join("link.rhai")).unwrap();
    assert!(matches!(
      load(&dir, "link.rhai"),
      Err(ManifestError::Symlink(_))
    ));
  }

  #[cfg(windows)]
  #[test]
  fn load_refuses_a_symlink() {
    let dir = temp_dir("link");
    fs::write(dir.join("real.rhai"), HEADER).unwrap();
    // Without developer mode, Windows refuses to create a link: the test then has nothing to check.
    if std::os::windows::fs::symlink_file(dir.join("real.rhai"), dir.join("link.rhai")).is_ok() {
      assert!(matches!(
        load(&dir, "link.rhai"),
        Err(ManifestError::Symlink(_))
      ));
    }
  }

  #[test]
  fn invisible_and_direction_characters_are_removed_from_names() {
    let manifest =
      parse_header("// @name A\u{200B}n\u{202E}a\u{2066}\u{3164}\n// @author \u{FEFF}Bo\n")
        .unwrap();
    assert_eq!(manifest.name, "Ana");
    assert_eq!(manifest.author, "Bo");
    assert_eq!(
      parse_header("// @name \u{200B}\u{2800}\n"),
      Err(ManifestError::Missing("name"))
    );
  }

  #[test]
  fn a_title_keeps_its_joiners_but_not_the_direction_overrides() {
    assert_eq!(
      clean_text("می\u{200C}خواهم 👨\u{200D}👩", 50),
      "می\u{200C}خواهم 👨\u{200D}👩"
    );
    assert_eq!(clean_text("a\u{202E}b\u{2067}c", 50), "abc");
  }
}
