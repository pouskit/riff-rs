//! Cache and diagnostics of the settings page. Same logic as `get_cache_size`, `clear_cache` and `get_diagnostics`
//! of the old Tauri interface.

use crate::{logging, paths};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::Path;

const AUDIO_EXTENSIONS: [&str; 4] = ["opus", "webm", "m4a", "mp3"];

fn is_cached_audio(path: &Path) -> bool {
  path
    .extension()
    .and_then(|ext| ext.to_str())
    .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Cached audio that may be cleared: not the files kept offline, `keep`. `None`: their names are unknown, no audio
/// goes.
fn is_clearable(path: &Path, keep: Option<&HashSet<String>>) -> bool {
  is_cached_audio(path)
    && keep.is_some_and(|keep| {
      path
        .file_name()
        .and_then(|name| name.to_str())
        .is_none_or(|name| !keep.contains(name))
    })
}

fn size_in(tracks: &Path, thumbnails: &Path, keep: Option<&HashSet<String>>) -> u64 {
  let mut total = 0;
  for (dir, audio_only) in [(tracks, true), (thumbnails, false)] {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
      if audio_only && !is_clearable(&entry.path(), keep) {
        continue;
      }
      if let Ok(meta) = entry.metadata()
        && meta.is_file()
      {
        total += meta.len();
      }
    }
  }
  total
}

fn clear_in(tracks: &Path, thumbnails: &Path, keep: Option<&HashSet<String>>) {
  for (dir, audio_only) in [(tracks, true), (thumbnails, false)] {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
      if !audio_only || is_clearable(&entry.path(), keep) {
        let _ = fs::remove_file(entry.path());
      }
    }
  }
}

/// Size of the audio cache and thumbnails, in bytes, without the files of `keep` (see [`clear_cache`]).
#[must_use]
pub fn cache_size(keep: Option<&HashSet<String>>) -> u64 {
  size_in(&paths::tracks_dir(), &paths::thumbnails_dir(), keep)
}

/// Empties the audio cache and thumbnails. The files named in `keep` stay; `None`: every audio file stays.
pub fn clear_cache(keep: Option<&HashSet<String>>) {
  clear_in(&paths::tracks_dir(), &paths::thumbnails_dir(), keep);
}

/// Replaces the home folder, whose name is often that of the person, whatever its case and separators.
#[must_use]
pub fn hide_home(text: &str, home: &Path) -> String {
  let parts: Vec<String> = home
    .to_string_lossy()
    // A final separator would make the folder name empty.
    .trim_end_matches(['/', '\\'])
    .split(['/', '\\'])
    .map(regex::escape)
    .collect();
  if parts.iter().filter(|part| !part.is_empty()).count() < 2 {
    return text.to_string();
  }
  let label = if cfg!(windows) { "%USERPROFILE%" } else { "~" };
  // Also its short form (`C:\Users\JANEDO~1`), which `%TEMP%` often holds.
  let (name, parent) = parts
    .split_last()
    .map_or(("", &parts[..]), |(name, parent)| (name, parent));
  let parent = parent.join(r"[/\\]+");
  let home = format!(r"(?i){parent}[/\\]+(?:{name}|[^/\\\s~]{{1,6}}~\d+)($|[^\w])");
  regex::Regex::new(&home).map_or_else(
    |_| text.to_string(),
    |home| {
      home
        .replace_all(text, |found: &regex::Captures| {
          format!("{label}{}", &found[1])
        })
        .into_owned()
    },
  )
}

/// Diagnostics to copy, often into a public ticket: version, system, folders, tools, masked end of the log.
#[must_use]
pub fn diagnostics(app_version: &str) -> String {
  let mut lines = vec![
    format!("Riff {app_version} (native)"),
    format!("OS {} {}", env::consts::OS, env::consts::ARCH),
    format!("Data {}", paths::resolve_data_dir().to_string_lossy()),
  ];
  for name in ["yt-dlp", "ffmpeg"] {
    let found = paths::resolve_binary(name).map_or_else(
      || "NOT FOUND".to_string(),
      |path| path.to_string_lossy().into_owned(),
    );
    lines.push(format!("{name}: {found}"));
  }
  lines.push("--- last log lines ---".to_string());
  lines.extend(
    logging::tail_log(60)
      .iter()
      .map(|line| logging::redact(&logging::redact_urls(line))),
  );
  let text = lines.join("\n");
  dirs::home_dir().map_or(text.clone(), |home| hide_home(&text, &home))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use std::collections::HashSet;

  fn temp_dirs(name: &str) -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let root = TempDir::new(&format!("maintenance-{name}"));
    let (tracks, thumbnails) = (root.join("tracks"), root.join("thumbnails"));
    fs::create_dir_all(&tracks).unwrap();
    fs::create_dir_all(&thumbnails).unwrap();
    (root, tracks, thumbnails)
  }

  #[test]
  fn only_cached_audio_and_thumbnails_are_counted() {
    let (_root, tracks, thumbnails) = temp_dirs("size");
    fs::write(tracks.join("a.mp3"), [0; 10]).unwrap();
    fs::write(tracks.join("b.OPUS"), [0; 5]).unwrap();
    fs::write(tracks.join("notes.txt"), [0; 100]).unwrap();
    fs::write(thumbnails.join("c.jpg"), [0; 2]).unwrap();
    assert_eq!(size_in(&tracks, &thumbnails, Some(&HashSet::new())), 17);
  }

  #[test]
  fn clearing_keeps_everything_else() {
    let (_root, tracks, thumbnails) = temp_dirs("clear");
    fs::write(tracks.join("a.mp3"), [0; 10]).unwrap();
    fs::write(tracks.join("notes.txt"), [0; 10]).unwrap();
    fs::write(thumbnails.join("c.jpg"), [0; 2]).unwrap();
    clear_in(&tracks, &thumbnails, Some(&HashSet::new()));
    assert!(!tracks.join("a.mp3").exists());
    assert!(tracks.join("notes.txt").exists());
    assert!(!thumbnails.join("c.jpg").exists());
    assert_eq!(size_in(&tracks, &thumbnails, Some(&HashSet::new())), 0);
  }

  #[test]
  fn the_files_kept_offline_are_neither_counted_nor_cleared() {
    let (_root, tracks, thumbnails) = temp_dirs("kept");
    fs::create_dir_all(tracks.join("covers")).unwrap();
    fs::write(tracks.join("kept.m4a"), [0; 10]).unwrap();
    fs::write(tracks.join("cached.m4a"), [0; 5]).unwrap();
    fs::write(tracks.join("covers").join("0123"), [0; 3]).unwrap();
    let kept = HashSet::from(["kept.m4a".to_string()]);
    assert_eq!(size_in(&tracks, &thumbnails, Some(&kept)), 5);
    clear_in(&tracks, &thumbnails, Some(&kept));
    assert!(tracks.join("kept.m4a").exists());
    assert!(tracks.join("covers").join("0123").exists());
    assert!(!tracks.join("cached.m4a").exists());
    // Unreadable index: which files it lists is unknown, no audio goes.
    fs::write(tracks.join("cached.m4a"), [0; 5]).unwrap();
    fs::write(thumbnails.join("c.jpg"), [0; 2]).unwrap();
    assert_eq!(size_in(&tracks, &thumbnails, None), 2);
    clear_in(&tracks, &thumbnails, None);
    assert!(tracks.join("cached.m4a").exists());
    assert!(!thumbnails.join("c.jpg").exists());
  }

  #[test]
  fn missing_folders_count_as_empty() {
    let absent = Path::new("Z:/absent/riff");
    assert_eq!(size_in(absent, absent, None), 0);
    clear_in(absent, absent, None);
  }

  #[test]
  fn the_diagnostics_name_the_version_and_the_tools() {
    let text = diagnostics("9.9.9");
    assert!(text.starts_with("Riff 9.9.9 (native)"));
    assert!(text.contains("yt-dlp: "));
    assert!(text.contains("ffmpeg: "));
  }

  #[test]
  fn the_home_folder_is_hidden_whatever_its_spelling() {
    let home = Path::new(r"C:\Users\Jane (Doe)");
    let label = if cfg!(windows) { "%USERPROFILE%" } else { "~" };
    let text = r#"Data C:\Users\Jane (Doe)\AppData c:/users/jane (doe)/x "C:\\Users\\Jane (Doe)\\y" D:\Music"#;
    let out = hide_home(text, home);
    assert!(!out.to_lowercase().contains("jane"), "{out}");
    assert_eq!(out.matches(label).count(), 3, "{out}");
    assert!(out.contains(r"D:\Music"));
    assert_eq!(hide_home("a / b", Path::new("/")), "a / b");
    let short = hide_home(r"TEMP C:\Users\JANE(D~1\AppData\Local\Temp", home);
    assert_eq!(short, format!(r"TEMP {label}\AppData\Local\Temp"));
    let other = r"C:\Users\Jane (Doe)2\x";
    assert_eq!(hide_home(other, home), other);
    assert_eq!(hide_home("/home/jane", Path::new("/home/jane")), label);
    for trailing in ["/home/jane/", r"/home/jane\\"] {
      assert_eq!(
        hide_home("in /home/jane/a", Path::new(trailing)),
        format!("in {label}/a"),
        "{trailing}"
      );
    }
  }
}
