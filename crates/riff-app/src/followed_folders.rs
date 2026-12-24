//! Followed music folders: when they are read, and what a reading changes. The disk is read elsewhere
//! (`Effect::ScanFolders`), never here.

use crate::app::{App, Effect};
use crate::library::local_file_path;
use crate::update::toast_effect;
use crate::user_data::Track;
use riff_core::local_media::{Known, MAX_LOCAL_FILES, path_key};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadKind {
  Launch,
  /// "Refresh": its end is told even when nothing is new.
  Refresh,
  /// Folders added by hand: what was removed from them comes back.
  Added,
}

/// One reading at a time: what is asked meanwhile waits.
#[derive(Debug, Clone, Default)]
pub struct FolderReading {
  running: Option<(ReadKind, Vec<PathBuf>)>,
  added: Vec<PathBuf>,
  refresh: Option<ReadKind>,
}

impl App {
  /// Followed and saved before they are read: quitting during a long reading loses nothing.
  pub(crate) fn follow_folders(&mut self, folders: &[PathBuf]) -> Vec<Effect> {
    let mut followed = false;
    for folder in folders {
      followed |= self.data.follow_folder(folder);
    }
    if !followed {
      return Vec::new();
    }
    let told = self
      .i18n
      .t("New files in this folder will appear at each launch");
    vec![self.data_changed(), toast_effect(&told)]
  }

  /// Reads folders added by hand.
  pub(crate) fn read_added_folders(&mut self, folders: Vec<PathBuf>) -> Option<Effect> {
    self.ui.folder_reading.added.extend(folders);
    self.next_reading()
  }

  /// Reads every followed folder: at launch, or for "Refresh" (`asked`).
  pub(crate) fn refresh_folders(&mut self, asked: bool) -> Vec<Effect> {
    if self.import_waiting() || self.data.local_folders.is_empty() {
      return Vec::new();
    }
    let kind = if asked {
      ReadKind::Refresh
    } else {
      ReadKind::Launch
    };
    let reading = &mut self.ui.folder_reading;
    match &mut reading.running {
      // The reading under way already covers every folder: only its end changes.
      Some((running, _)) if *running != ReadKind::Added => {
        if asked {
          *running = kind;
        }
      }
      _ => {
        if asked || reading.refresh.is_none() {
          reading.refresh = Some(kind);
        }
      }
    }
    self.next_reading().into_iter().collect()
  }

  fn next_reading(&mut self) -> Option<Effect> {
    let reading = &mut self.ui.folder_reading;
    if reading.running.is_some() {
      return None;
    }
    let (kind, folders) = if reading.added.is_empty() {
      let kind = reading.refresh.take()?;
      let followed = self.data.local_folders.iter().map(PathBuf::from).collect();
      (kind, followed)
    } else {
      (ReadKind::Added, std::mem::take(&mut reading.added))
    };
    if folders.is_empty() {
      return None;
    }
    reading.running = Some((kind, folders.clone()));
    let removed = self
      .data
      .removed_local_paths
      .iter()
      .filter(|_| kind != ReadKind::Added)
      .map(|path| (path.clone(), Known::Removed));
    let files = self.data.local_files.iter().filter_map(|track| {
      let stamp = |key: &str| track.extra.get(key).and_then(Value::as_f64);
      let stamp = stamp("size").zip(stamp("mtimeMs"));
      Some((
        local_file_path(track)?.to_string(),
        Known::File(stamp.map(|(size, date)| (size as u64, date as u64))),
      ))
    });
    Some(Effect::ScanFolders {
      folders,
      // A file of the library comes after a removed entry of the same path.
      known: removed.chain(files).collect::<HashMap<_, _>>(),
      room: MAX_LOCAL_FILES.saturating_sub(self.data.local_files.len()),
    })
  }

  /// Applies a reading. Nothing is ever removed from the library.
  pub(crate) fn folders_read(
    &mut self,
    mut found: Vec<Track>,
    changed: Vec<Track>,
    _missing: Vec<String>,
    truncated: bool,
  ) -> Vec<Effect> {
    let Some((kind, _)) = self.ui.folder_reading.running.take() else {
      return Vec::new();
    };
    if kind != ReadKind::Added {
      // Removed or no longer followed while the disk was read.
      let removed: HashSet<&str> = self
        .data
        .removed_local_paths
        .iter()
        .map(String::as_str)
        .collect();
      let followed: Vec<Vec<String>> = self
        .data
        .local_folders
        .iter()
        .map(|folder| path_key(Path::new(folder)))
        .collect();
      found.retain(|track| {
        let Some(path) = local_file_path(track) else {
          return false;
        };
        let key = path_key(Path::new(path));
        !removed.contains(path)
          && !track.id.as_deref().is_some_and(|id| removed.contains(id))
          && followed.iter().any(|folder| key.starts_with(folder))
      });
    }
    let (added, left_out) = self.data.merge_local_files(found);
    let updated = !changed.is_empty();
    if updated {
      self.data.apply_rescan(changed);
    }
    let mut effects = Vec::new();
    if added > 0 || updated {
      effects.push(self.data_changed());
    }
    if added > 0 {
      effects.push(self.added_toast(added));
    }
    let cut = truncated || left_out;
    if cut && (added > 0 || kind != ReadKind::Launch) {
      effects.push(self.local_limit_toast());
    } else if added == 0 && kind == ReadKind::Refresh {
      effects.push(toast_effect(&self.i18n.t("Your folders are up to date")));
    }
    effects.extend(self.next_reading());
    effects
  }

  pub(crate) fn added_toast(&self, added: usize) -> Effect {
    toast_effect(
      &self
        .i18n
        .count(added, "Added 1 track", "Added {count} tracks"),
    )
  }

  pub(crate) fn local_limit_toast(&self) -> Effect {
    let text = self
      .i18n
      .t("Riff keeps {count} local files at most: some files were left out")
      .replace("{count}", &self.i18n.number(MAX_LOCAL_FILES as u64));
    toast_effect(&text)
  }
}

#[cfg(test)]
#[path = "followed_folders_tests.rs"]
mod tests;
