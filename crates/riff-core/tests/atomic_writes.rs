//! Fails on a file write that a crash can cut short: `fs::write`, `File::create` or a hand-opened file outside
//! `persist.rs`, unless listed below with its reason. A `disallowed-methods` entry would also hit every test.

use std::path::{Path, PathBuf};

const CRATES: [&str; 4] = ["riff-core", "riff-audio", "riff-app", "riff-plugins"];
const CALLS: [&str; 4] = [
  "fs::write(",
  "File::create(",
  "File::options()",
  "OpenOptions::new()",
];

/// File under `crates/`, its exact number of calls, why they need not go through `persist::write_atomic`.
const ALLOWED: &[(&str, usize, &str)] = &[
  (
    "riff-app/src/app.rs",
    2,
    "startup timing log; temporary render under a new name",
  ),
  ("riff-app/src/bench.rs", 3, "measurement reports"),
  (
    "riff-app/src/code_editor.rs",
    2,
    "temporary then rename; new theme under an unused name",
  ),
  (
    "riff-app/src/crash.rs",
    2,
    "new report, a partial one beats none; log line appended",
  ),
  ("riff-app/src/manage.rs", 1, "write probe, removed at once"),
  (
    "riff-app/src/offline.rs",
    1,
    "download streamed to a .part file, then renamed",
  ),
  (
    "riff-app/src/system/cli.rs",
    1,
    "Windows console, not a file",
  ),
  (
    "riff-app/src/system/update_install.rs",
    2,
    "read-only lock; installer streamed, verified before use",
  ),
  (
    "riff-app/src/system/wallpaper/cache.rs",
    1,
    "opened to set the date, nothing written",
  ),
  (
    "riff-app/src/system/wallpaper/service.rs",
    2,
    "bitmap handed to Windows, never read back by Riff",
  ),
  (
    "riff-core/src/adopt.rs",
    1,
    "inside a staging folder renamed as a whole",
  ),
  (
    "riff-core/src/local_media.rs",
    3,
    "temporary then rename; two exports to a file the user picks",
  ),
  ("riff-core/src/logging.rs", 3, "logs, appended"),
  ("riff-core/src/net/replay.rs", 1, "test fixtures recording"),
  (
    "riff-core/src/services/download.rs",
    1,
    "temporary cover of a download",
  ),
  (
    "riff-core/src/services/tools.rs",
    1,
    "download streamed to a temporary name, checked before use",
  ),
  ("riff-plugins/src/consent.rs", 1, "temporary then rename"),
  ("riff-plugins/src/runtime.rs", 1, "temporary then rename"),
];

/// Writing calls of a source, comments and inline test modules left out.
fn writes(source: &str) -> usize {
  let mut count = 0;
  let mut test_item = false;
  for line in source.lines().map(str::trim) {
    if line.starts_with("//") {
      continue;
    }
    if line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test") {
      test_item = true;
      continue;
    }
    if test_item {
      if line.starts_with("#[") {
        continue;
      }
      // An inline test module runs to the end of the file; `mod name;` does not.
      if line.ends_with('{') && line.split_whitespace().any(|word| word == "mod") {
        break;
      }
      test_item = false;
    }
    count += CALLS
      .iter()
      .map(|call| line.matches(call).count())
      .sum::<usize>();
  }
  count
}

/// Files whose number of calls is not the listed one.
fn violations(files: &[(String, String)], allowed: &[(&str, usize, &str)]) -> Vec<String> {
  let listed = |name: &str| {
    allowed
      .iter()
      .find(|(file, ..)| *file == name)
      .map_or(0, |(_, count, _)| *count)
  };
  let unread = allowed
    .iter()
    .filter(|(file, ..)| files.iter().all(|(name, _)| name != file))
    .map(|(file, ..)| format!("{file}: listed but absent"));
  files
    .iter()
    .filter_map(|(name, source)| {
      let (found, expected) = (writes(source), listed(name));
      (found != expected).then(|| format!("{name}: {found} write(s), {expected} allowed"))
    })
    .chain(unread)
    .collect()
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
  for entry in std::fs::read_dir(dir).expect("source folder") {
    let path = entry.expect("entry").path();
    let name = path
      .file_name()
      .and_then(|name| name.to_str())
      .unwrap_or("");
    if path.is_dir() {
      if !matches!(name, "tests" | "examples") {
        sources(&path, out);
      }
    } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "persist.rs" {
      out.push(path);
    }
  }
}

#[test]
fn every_direct_write_is_listed_with_its_reason() {
  let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
  let mut paths = Vec::new();
  for name in CRATES {
    sources(&crates.join(name).join("src"), &mut paths);
  }
  let files: Vec<(String, String)> = paths
    .iter()
    .map(|path| {
      let name = path
        .strip_prefix(&crates)
        .expect("under crates")
        .to_string_lossy()
        .replace('\\', "/");
      (name, std::fs::read_to_string(path).expect("source"))
    })
    .collect();
  assert!(files.len() > 100, "sources not found: {}", files.len());
  let wrong = violations(&files, ALLOWED);
  assert!(
    wrong.is_empty(),
    "use riff_core::persist::write_atomic, or update ALLOWED with the reason:\n{}",
    wrong.join("\n")
  );
}

#[test]
fn the_check_refuses_a_write_and_skips_test_modules() {
  let bad = "fn save() {\n  std::fs::write(path, bytes)?;\n}\n";
  let file = |source: String| [("a.rs".to_string(), source)];
  assert_eq!(
    violations(&file(bad.to_string()), &[]),
    ["a.rs: 1 write(s), 0 allowed"]
  );
  assert!(violations(&file(format!("#[cfg(test)]\nmod tests {{\n{bad}}}\n")), &[]).is_empty());
  assert!(violations(&file(bad.to_string()), &[("a.rs", 1, "why")]).is_empty());
  assert_eq!(
    violations(
      &file(String::new()),
      &[("a.rs", 1, "why"), ("b.rs", 1, "why")]
    ),
    ["a.rs: 0 write(s), 1 allowed", "b.rs: listed but absent"]
  );
  assert_eq!(writes(&format!("#[cfg(test)]\nmod test_temp;\n{bad}")), 1);
  assert_eq!(
    writes("// fs::write(x)\nlet f = File::create(p);\nfs::OpenOptions::new().append(true)"),
    2
  );
}
