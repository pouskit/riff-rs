//! The crate that knows the taste of a listener cannot send it, store it, nor read the time by itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

/// Everything it may pull in, tests included: another name is looked at before it is added here.
const DEPENDENCIES: [&str; 16] = [
  "equivalent",
  "foldhash",
  "hashbrown",
  "indexmap",
  "itoa",
  "memchr",
  "proc-macro2",
  "quote",
  "riff-taste",
  "serde",
  "serde_core",
  "serde_derive",
  "serde_json",
  "syn",
  "unicode-ident",
  "zmij",
];

/// The parts of `std` its sources may name: none reaches a file, the network, a process or the time.
const STD: [&str; 8] = [
  "array",
  "borrow::Cow",
  "cmp",
  "collections",
  "fmt",
  "iter",
  "mem",
  "sync::Arc",
];

fn read(path: &Path) -> String {
  std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Name of each locked package, and the names it depends on.
fn locked() -> BTreeMap<String, BTreeSet<String>> {
  let lock = read(&Path::new(HERE).join("../../Cargo.lock")).replace("\r\n", "\n");
  let mut all: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
  for package in lock.split("[[package]]").skip(1) {
    let name = package
      .lines()
      .find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
      .expect("a package has a name");
    let needs = package
      .lines()
      .filter_map(|line| line.strip_prefix(" \"")?.strip_suffix("\","))
      .filter_map(|need| need.split(' ').next())
      .map(str::to_string);
    all.entry(name.to_string()).or_default().extend(needs);
  }
  all
}

fn reached(from: &str) -> BTreeSet<String> {
  let all = locked();
  let mut seen = BTreeSet::new();
  let mut left = vec![from.to_string()];
  while let Some(name) = left.pop() {
    let needs = all
      .get(&name)
      .unwrap_or_else(|| panic!("{name} is not in Cargo.lock"));
    if seen.insert(name) {
      left.extend(needs.iter().cloned());
    }
  }
  seen
}

#[test]
fn it_depends_on_nothing_that_could_talk_or_tell_the_time() {
  assert_eq!(
    reached("riff-taste").into_iter().collect::<Vec<_>>(),
    DEPENDENCIES
  );
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
  for entry in std::fs::read_dir(dir).expect("readable sources") {
    let path = entry.expect("readable entry").path();
    if path.is_dir() {
      sources(&path, out);
    } else if path.extension().is_some_and(|ext| ext == "rs") {
      out.push(path);
    }
  }
}

#[test]
fn its_sources_use_no_file_no_network_and_no_clock() {
  let mut files = Vec::new();
  sources(&Path::new(HERE).join("src"), &mut files);
  assert!(!files.is_empty());
  for file in files {
    for used in read(&file).split("std::").skip(1) {
      assert!(
        STD.iter().any(|part| used.starts_with(part)),
        "std::{} in {}",
        used.lines().next().unwrap_or_default(),
        file.display()
      );
    }
  }
}
