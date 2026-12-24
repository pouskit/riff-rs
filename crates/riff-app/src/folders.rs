//! Folders of the sidebar. A folder only holds ids: every list on screen starts from `UserData::playlists`, and a
//! playlist no folder claims is at the root.

use crate::app::App;
use crate::screens::Screen;
use crate::user_data::{SidebarFolder, UserData};
use std::collections::{HashMap, HashSet};

pub const MAX_FOLDERS: usize = 200;
pub const MAX_NAME_CHARS: usize = 100;

/// Folder taken by [`UserData::delete_folder`], with its rank.
#[derive(Debug, Clone)]
pub struct DeletedFolder {
  at: usize,
  folder: SidebarFolder,
}

/// A name as it is kept: no control character (a row is one line), [`MAX_NAME_CHARS`] at most.
fn bounded(name: &str) -> String {
  name
    .chars()
    .filter(|c| !c.is_control())
    .take(MAX_NAME_CHARS)
    .collect()
}

impl UserData {
  /// What a file can say that the app never writes: folders without a usable id, a playlist in two places.
  pub(crate) fn tidy_folders(&mut self) {
    let known: HashSet<&str> = self
      .playlists
      .iter()
      .filter_map(|playlist| playlist.id.as_deref())
      .collect();
    let mut ids = HashSet::new();
    let mut filed = HashSet::new();
    self.sidebar_folders.retain_mut(|folder| {
      if folder.id.is_empty() || !ids.insert(folder.id.clone()) {
        return false;
      }
      folder
        .playlists
        .retain(|id| known.contains(id.as_str()) && filed.insert(id.clone()));
      folder.name = bounded(&folder.name);
      true
    });
    self.sidebar_folders.truncate(MAX_FOLDERS);
  }

  fn folder_mut(&mut self, id: &str) -> Option<&mut SidebarFolder> {
    self
      .sidebar_folders
      .iter_mut()
      .find(|folder| folder.id == id)
  }

  /// New folder at the end. `None`: blank name, or [`MAX_FOLDERS`] reached.
  pub fn create_folder(&mut self, name: &str, now_ms: i64, unique: u64) -> Option<String> {
    let name = bounded(name.trim());
    if name.is_empty() || self.sidebar_folders.len() >= MAX_FOLDERS {
      return None;
    }
    let mut counter = unique;
    let id = loop {
      let candidate = format!("folder_{now_ms:x}_{counter:x}");
      if self.folder_mut(&candidate).is_none() {
        break candidate;
      }
      counter = counter.wrapping_add(1);
    };
    self.sidebar_folders.push(SidebarFolder {
      id: id.clone(),
      name,
      playlists: Vec::new(),
      open: true,
    });
    Some(id)
  }

  /// `false`: blank name, or no such folder.
  pub fn rename_folder(&mut self, id: &str, name: &str) -> bool {
    let name = bounded(name.trim());
    if name.is_empty() {
      return false;
    }
    self
      .folder_mut(id)
      .map(|folder| folder.name = name)
      .is_some()
  }

  /// Removes a folder; its playlists go back to the root.
  pub fn delete_folder(&mut self, id: &str) -> Option<DeletedFolder> {
    let at = self
      .sidebar_folders
      .iter()
      .position(|folder| folder.id == id)?;
    Some(DeletedFolder {
      at,
      folder: self.sidebar_folders.remove(at),
    })
  }

  /// Puts a deleted folder back, with the playlists that have not been filed elsewhere since.
  pub fn restore_folder(&mut self, deleted: DeletedFolder) {
    let DeletedFolder { at, mut folder } = deleted;
    if self.folder_mut(&folder.id).is_some() {
      return;
    }
    folder
      .playlists
      .retain(|id| self.playlist(id).is_some() && self.folder_of(id).is_none());
    let at = at.min(self.sidebar_folders.len());
    self.sidebar_folders.insert(at, folder);
  }

  /// Files a playlist in `folder`, or at the root. `true` if something moved.
  pub fn move_to_folder(&mut self, playlist: &str, folder: Option<&str>) -> bool {
    let from = self
      .folder_of(playlist)
      .map(|at| self.sidebar_folders[at].id.as_str());
    if from == folder
      || self.playlist(playlist).is_none()
      || folder.is_some_and(|to| self.sidebar_folders.iter().all(|folder| folder.id != to))
    {
      return false;
    }
    self.take_from_folder(playlist);
    if let Some(to) = folder.and_then(|to| self.folder_mut(to)) {
      to.playlists.push(playlist.to_string());
    }
    true
  }

  /// Takes a playlist out of its folder. Returns what [`Self::put_in_folder`] gives back.
  pub(crate) fn take_from_folder(&mut self, playlist: &str) -> Option<(String, usize)> {
    let at = self.folder_of(playlist)?;
    let folder = &mut self.sidebar_folders[at];
    let rank = folder.playlists.iter().position(|id| id == playlist)?;
    folder.playlists.retain(|id| id != playlist);
    Some((folder.id.clone(), rank))
  }

  /// Back to its folder and rank, at the root if the folder is gone.
  pub(crate) fn put_in_folder(&mut self, playlist: &str, (folder, rank): (String, usize)) {
    if let Some(folder) = self.folder_mut(&folder) {
      let rank = rank.min(folder.playlists.len());
      folder.playlists.insert(rank, playlist.to_string());
    }
  }

  /// Opens or closes a folder.
  pub fn toggle_folder(&mut self, id: &str) -> bool {
    self
      .folder_mut(id)
      .map(|folder| folder.open = !folder.open)
      .is_some()
  }

  /// Rank of the folder holding this playlist.
  #[must_use]
  pub fn folder_of(&self, playlist: &str) -> Option<usize> {
    self
      .sidebar_folders
      .iter()
      .position(|folder| folder.playlists.iter().any(|id| id == playlist))
  }
}

/// A row of the sidebar's playlist feed. Its rank in [`side_rows`] is the one `Ui::sidebar_hover` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideRow {
  Liked,
  Pinned(usize),
  Link(Screen),
  Folder(usize),
  /// `at`: rank in `UserData::playlists`.
  Playlist {
    at: usize,
    folder: Option<usize>,
  },
}

/// Rows of the playlist feed, used by the view and by the drop of a dragged playlist.
#[must_use]
pub fn side_rows(app: &App) -> Vec<SideRow> {
  let data = &app.data;
  let mut rows = vec![SideRow::Liked];
  rows.extend((0..data.sidebar_pinned_tracks.len()).map(SideRow::Pinned));
  rows.push(SideRow::Link(Screen::Playlists));
  // What no folder has claimed yet, by id.
  let mut unfiled: HashMap<&str, Vec<usize>> = HashMap::new();
  for (at, playlist) in data.playlists.iter().enumerate() {
    if let Some(id) = &playlist.id {
      unfiled.entry(id).or_default().push(at);
    }
  }
  for (rank, folder) in data.sidebar_folders.iter().enumerate() {
    rows.push(SideRow::Folder(rank));
    for id in &folder.playlists {
      let Some(found) = unfiled.remove(id.as_str()) else {
        continue;
      };
      if folder.open {
        rows.extend(found.into_iter().map(|at| SideRow::Playlist {
          at,
          folder: Some(rank),
        }));
      }
    }
  }
  rows.extend(
    data
      .playlists
      .iter()
      .enumerate()
      .filter(|(_, playlist)| {
        let id = playlist.id.as_deref();
        id.is_some_and(|id| unfiled.contains_key(id))
      })
      .map(|(at, _)| SideRow::Playlist { at, folder: None }),
  );
  if app.dev.is_some() {
    rows.push(SideRow::Link(Screen::Dev));
  }
  rows
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
