//! Followed music folders: when they are read, and what a reading changes. The disk is read elsewhere
//! (`Effect::ScanFolders`), never here.

use crate::app::{App, Effect, Message};
use crate::library::{Followed, local_file_path};
use crate::theme::icons;
use crate::ui::UiMessage;
use crate::update::toast_effect;
use crate::user_data::{MAX_LOCAL_FOLDERS, Track};
use crate::widgets::menu::{Menu, MenuItem};
use iced::Point;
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

/// Longest folder name shown in the menu: a longer path loses its start.
const LABEL_CHARS: usize = 80;

/// One reading at a time: what is asked meanwhile waits.
#[derive(Debug, Clone, Default)]
pub struct FolderReading {
  running: Option<(ReadKind, Vec<PathBuf>)>,
  added: Vec<PathBuf>,
  refresh: Option<ReadKind>,
}

impl FolderReading {
  #[must_use]
  pub const fn is_running(&self) -> bool {
    self.running.is_some()
  }
}

impl App {
  /// Followed and saved before they are read: quitting during a long reading loses nothing.
  pub(crate) fn follow_folders(&mut self, folders: &[PathBuf]) -> Vec<Effect> {
    let (mut added, mut full) = (false, false);
    for folder in folders {
      match self.data.follow_folder(folder) {
        Followed::Added => added = true,
        Followed::Full => full = true,
        Followed::Nothing => {}
      }
    }
    let mut effects = Vec::new();
    if added {
      effects.push(self.data_changed());
    }
    // One toast: what was left out matters more.
    let told = if full {
      Some(
        self
          .i18n
          .t("Riff follows {count} folders at most. This one is read once.")
          .replace("{count}", &MAX_LOCAL_FOLDERS.to_string()),
      )
    } else {
      added.then(|| {
        self
          .i18n
          .t("New files in this folder will appear at each launch")
      })
    };
    effects.extend(told.map(|told| toast_effect(&told)));
    effects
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
      // A duration of 0 was never read: the file is read again, once.
      let stamp = stamp("size")
        .zip(stamp("mtimeMs"))
        .filter(|_| track.duration != Some(0.0));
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

  /// Menu of the "Folders" button: "Refresh", then each folder.
  pub(crate) fn folders_menu(&mut self, position: Point) -> Vec<Effect> {
    let message = |message| Message::Ui(message);
    let refresh = MenuItem::new(
      self.i18n.t("Refresh"),
      message(UiMessage::RefreshFolders(true)),
    )
    .icon(icons::SP_REFRESH);
    let stop = self.i18n.t("Stop following “{folder}”");
    let folders = &self.data.local_folders;
    let items = std::iter::once(refresh)
      .chain(folders.iter().enumerate().map(|(index, folder)| {
        let item = MenuItem::new(
          stop.replace("{folder}", &folder_label(folder, folders)),
          message(UiMessage::UnfollowFolder(folder.clone())),
        )
        .icon(icons::CLOSE);
        if index == 0 {
          item.divider_before()
        } else {
          item
        }
      }))
      .collect();
    self.update(Message::OpenMenu(Box::new(Menu { position, items })))
  }

  /// Stops reading a folder. Its tracks stay in the library.
  pub(crate) fn unfollow_folder(&mut self, folder: &str) -> Vec<Effect> {
    self.data.local_folders.retain(|kept| kept != folder);
    // No reading would check its greyed tracks again.
    let left = [path_key(Path::new(folder))];
    self.ui.local_missing.retain(|path| !is_under(path, &left));
    vec![self.data_changed()]
  }

  /// Applies a reading. Nothing is ever removed from the library.
  pub(crate) fn folders_read(
    &mut self,
    mut found: Vec<Track>,
    changed: Vec<Track>,
    missing: Vec<String>,
    truncated: bool,
  ) -> Vec<Effect> {
    let Some((kind, folders)) = self.ui.folder_reading.running.take() else {
      return Vec::new();
    };
    let same_missing = self.grey_missing(kind, &folders, missing);
    if kind != ReadKind::Added {
      // Removed or no longer followed while the disk was read.
      let removed: HashSet<&str> = self
        .data
        .removed_local_paths
        .iter()
        .map(String::as_str)
        .collect();
      let followed = self.followed_keys();
      found.retain(|track| {
        let Some(path) = local_file_path(track) else {
          return false;
        };
        !removed.contains(path)
          && !track.id.as_deref().is_some_and(|id| removed.contains(id))
          && is_under(path, &followed)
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
    } else if added == 0 && same_missing && kind == ReadKind::Refresh {
      effects.push(toast_effect(&self.i18n.t("Your folders are up to date")));
    }
    effects.extend(self.next_reading());
    effects
  }

  /// Replaces the greyed tracks of the folders read, all of them after a full reading. `true`: the same as before.
  fn grey_missing(&mut self, kind: ReadKind, read: &[PathBuf], missing: Vec<String>) -> bool {
    let greyed: HashSet<String> = if kind == ReadKind::Added {
      let read: Vec<Vec<String>> = read.iter().map(|folder| path_key(folder)).collect();
      let others = self
        .ui
        .local_missing
        .iter()
        .filter(|path| !is_under(path, &read))
        .cloned();
      others.chain(missing).collect()
    } else {
      // A folder may have stopped being followed while the disk was read.
      let followed = self.followed_keys();
      missing
        .into_iter()
        .filter(|path| is_under(path, &followed))
        .collect()
    };
    let same = greyed == self.ui.local_missing;
    self.ui.local_missing = greyed;
    same
  }

  fn followed_keys(&self) -> Vec<Vec<String>> {
    self
      .data
      .local_folders
      .iter()
      .map(|folder| path_key(Path::new(folder)))
      .collect()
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

/// Name of a folder, its whole path when two have the same name.
fn folder_label(folder: &str, folders: &[String]) -> String {
  let name = |folder| Path::new(folder).file_name();
  let own = name(folder);
  let shared = folders.iter().filter(|other| name(other) == own).count() > 1;
  match own {
    Some(own) if !shared => own.to_string_lossy().into_owned(),
    _ => match folder
      .char_indices()
      .nth_back(LABEL_CHARS)
      .and_then(|(cut, start)| folder.split_at_checked(cut + start.len_utf8()))
    {
      Some((_, tail)) => format!("…{tail}"),
      None => folder.to_string(),
    },
  }
}

fn is_under(path: &str, folders: &[Vec<String>]) -> bool {
  let key = path_key(Path::new(path));
  folders.iter().any(|folder| key.starts_with(folder))
}

#[cfg(test)]
#[path = "followed_folders_tests.rs"]
mod tests;
