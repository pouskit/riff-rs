//! Folders of the sidebar. A folder only holds ids: every list on screen starts from `UserData::playlists`, and a
//! playlist no folder claims is at the root.

use crate::app::{App, Effect, Message};
use crate::screens::Screen;
use crate::theme::icons;
use crate::ui::{Modal, UiMessage};
use crate::undo::Undo;
use crate::user_data::{SidebarFolder, UserData};
use crate::widgets::button::{filled, text_button, text_style, tonal_style};
use crate::widgets::focus::focusable;
use crate::widgets::menu::{Menu, MenuItem};
use crate::widgets::text_field::text_field;
use iced::alignment::Vertical;
use iced::widget::{Column, button, column, container, row, scrollable, space, text};
use iced::{Element, Fill, Point};
use std::collections::{HashMap, HashSet};

pub const MAX_FOLDERS: usize = 200;
pub const MAX_NAME_CHARS: usize = 100;
/// Height of the folder list in the "Move to folder" window.
const PICK_HEIGHT: f32 = 240.0;

#[derive(Debug, Clone, PartialEq)]
pub enum FolderMessage {
  /// Opens or closes a folder.
  Toggle(String),
  /// Context menu of a folder, at this position.
  Menu(String, Point),
  Rename(String),
  Delete(String),
  /// Opens the "Move to folder" window of a playlist.
  ChooseFor(String),
  /// Takes a playlist out of its folder.
  Unfile(String),
}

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

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn folder_message(message: FolderMessage) -> Message {
  ui(UiMessage::Folder(message))
}

impl App {
  pub(crate) fn update_folders(&mut self, message: FolderMessage) -> Vec<Effect> {
    match message {
      FolderMessage::Toggle(id) => {
        if self.data.toggle_folder(&id) {
          vec![self.data_changed()]
        } else {
          Vec::new()
        }
      }
      FolderMessage::Menu(id, position) => {
        let items = vec![
          MenuItem::new(
            self.i18n.t("Rename folder"),
            folder_message(FolderMessage::Rename(id.clone())),
          )
          .icon(icons::CTX_RENAME),
          MenuItem::new(
            self.i18n.t("Delete folder"),
            folder_message(FolderMessage::Delete(id)),
          )
          .icon(icons::CTX_TRASH)
          .danger(),
        ];
        self.update(Message::OpenMenu(Box::new(Menu { position, items })))
      }
      FolderMessage::Rename(id) => {
        let Some(folder) = self.data.sidebar_folders.iter().find(|f| f.id == id) else {
          return Vec::new();
        };
        let name = folder.name.clone();
        self.open_modal(Modal::RenameFolder { id, name })
      }
      FolderMessage::Delete(id) => {
        let Some(deleted) = self.data.delete_folder(&id) else {
          return Vec::new();
        };
        let message = self.i18n.t("Folder deleted");
        let mut effects = vec![self.data_changed()];
        effects.extend(self.offer_undo(Undo::Folder(Box::new(deleted)), &message));
        effects
      }
      FolderMessage::ChooseFor(playlist) => self.open_modal(Modal::MoveToFolder {
        playlist,
        name: String::new(),
      }),
      FolderMessage::Unfile(playlist) => {
        if self.data.move_to_folder(&playlist, None) {
          vec![self.data_changed()]
        } else {
          Vec::new()
        }
      }
    }
  }

  /// Entries of the menu of a playlist.
  pub(crate) fn folder_items(&self, playlist: &str) -> Vec<MenuItem<Message>> {
    let item = |label: &str, icon: &'static str, message: FolderMessage| {
      MenuItem::new(self.i18n.t(label), folder_message(message)).icon(icon)
    };
    let id = playlist.to_string();
    let mut items = vec![item(
      "Move to folder",
      icons::FOLDER,
      FolderMessage::ChooseFor(id.clone()),
    )];
    if self.data.folder_of(playlist).is_some() {
      items.push(item(
        "Remove from folder",
        icons::CTX_X,
        FolderMessage::Unfile(id),
      ));
    }
    items
  }

  /// Files a playlist from the "Move to folder" window, which closes.
  pub(crate) fn file_playlist(&mut self, playlist: &str, folder: Option<&str>) -> Vec<Effect> {
    let moved = self.data.move_to_folder(playlist, folder);
    let mut effects = self.dismiss_modal().unwrap_or_default();
    if moved {
      effects.push(self.data_changed());
    }
    effects
  }

  /// "Create" of the "Move to folder" window. A blank name keeps it open.
  pub(crate) fn file_in_new_folder(&mut self, playlist: &str, name: &str) -> Vec<Effect> {
    if self.data.playlist(playlist).is_none() {
      return self.dismiss_modal().unwrap_or_default();
    }
    let now = crate::update::now_ms();
    let unique = self.next_unique();
    match self.data.create_folder(name, now, unique) {
      Some(id) => self.file_playlist(playlist, Some(&id)),
      None => Vec::new(),
    }
  }

  pub(crate) fn confirm_folder_rename(&mut self, id: &str, name: &str) -> Vec<Effect> {
    if !self.data.rename_folder(id, name) {
      return Vec::new();
    }
    let mut effects = self.dismiss_modal().unwrap_or_default();
    effects.push(self.data_changed());
    effects
  }
}

/// Name shown for a folder: a file can hold a blank one.
#[must_use]
pub fn folder_label(app: &App, folder: &SidebarFolder) -> String {
  if folder.name.trim().is_empty() {
    app.i18n.t("Untitled folder")
  } else {
    folder.name.clone()
  }
}

/// Body of the "Move to folder" window: the folders, the current one marked, and a new one to create.
pub(crate) fn move_window<'a>(app: &'a App, playlist: &str, name: &str) -> Element<'a, Message> {
  let current = app.data.folder_of(playlist);
  let folders = app.data.sidebar_folders.iter().enumerate();
  let entries = folders.map(|(rank, folder)| {
    let choose = ui(UiMessage::ModalChoose(folder.id.clone()));
    let label = row![
      icons::glyph_px(icons::SB_FOLDER, 18.0),
      text(folder_label(app, folder))
        .size(13)
        .wrapping(text::Wrapping::None),
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    let entry = button(container(label).width(Fill).clip(true))
      .padding([8, 12])
      .width(Fill)
      .style(if current == Some(rank) {
        tonal_style
      } else {
        text_style
      })
      .on_press(choose.clone());
    focusable(entry).on_activate(Some(choose)).into()
  });
  let mut body = Column::new().spacing(12);
  if !app.data.sidebar_folders.is_empty() {
    let list = scrollable(Column::with_children(entries));
    body = body.push(container(list).max_height(PICK_HEIGHT));
  }
  let ready = !name.trim().is_empty() && app.data.sidebar_folders.len() < MAX_FOLDERS;
  body
    .push(
      row![
        text_field(
          "modal-name",
          &app.i18n.t("New folder"),
          name,
          |value| ui(UiMessage::ModalName(value)),
          Some(ui(UiMessage::ModalConfirm))
        ),
        filled(
          app.i18n.t("Create"),
          ready.then_some(ui(UiMessage::ModalConfirm))
        ),
      ]
      .spacing(8)
      .align_y(Vertical::Center),
    )
    .push(row![
      space().width(Fill),
      text_button(app.i18n.t("Cancel"), Some(ui(UiMessage::ModalClose)))
    ])
    .into()
}

/// Body of the "Rename folder" window.
pub(crate) fn rename_window<'a>(app: &'a App, name: &str) -> Element<'a, Message> {
  column![
    text_field(
      "modal-name",
      &app.i18n.t("Folder name"),
      name,
      |value| ui(UiMessage::ModalName(value)),
      Some(ui(UiMessage::ModalConfirm))
    ),
    row![
      space().width(Fill),
      text_button(app.i18n.t("Cancel"), Some(ui(UiMessage::ModalClose))),
      filled(
        app.i18n.t("Save"),
        (!name.trim().is_empty()).then_some(ui(UiMessage::ModalConfirm))
      )
    ]
    .spacing(8),
  ]
  .spacing(12)
  .into()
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
