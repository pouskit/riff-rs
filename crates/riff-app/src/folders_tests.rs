use super::*;
use crate::app::{Effect, Message};
use crate::i18n::I18n;
use crate::settings::{LegacyStorage, NativeSettings};
use crate::test_temp::{TempDir, corrupt_copies};
use crate::theme::{fonts, tokens};
use crate::ui::{ListRef, Modal, SidebarTab, UiMessage};
use crate::user_data::{Playlist, Track};
use crate::window::PersistedWindowState;
use iced::{Point, mouse, window};
use serde_json::{Value, json};
use std::fs;

const NOW: i64 = 1_800_000_000_000;

fn playlist(id: &str) -> Playlist {
  Playlist {
    id: Some(id.to_string()),
    name: Some(format!("Playlist {id}")),
    tracks: vec![Track {
      id: Some(format!("t-{id}")),
      ..Track::default()
    }],
    ..Playlist::default()
  }
}

fn folder(id: &str, of: &[&str]) -> SidebarFolder {
  SidebarFolder {
    id: id.to_string(),
    name: format!("Folder {id}"),
    playlists: of.iter().map(|id| (*id).to_string()).collect(),
    open: true,
  }
}

fn data(playlists: &[&str], folders: Vec<SidebarFolder>) -> UserData {
  UserData {
    playlists: playlists.iter().map(|id| playlist(id)).collect(),
    sidebar_folders: folders,
    ..UserData::default()
  }
}

fn app(data: UserData) -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

/// Ids of a folder.
fn filed(data: &UserData, at: usize) -> Vec<&str> {
  data.sidebar_folders[at]
    .playlists
    .iter()
    .map(String::as_str)
    .collect()
}

/// Playlist rows as (id, folder rank), every folder open.
fn listed(data: &UserData) -> Vec<(String, Option<usize>)> {
  let mut open = data.clone();
  open
    .sidebar_folders
    .iter_mut()
    .for_each(|folder| folder.open = true);
  let app = app(open);
  side_rows(&app)
    .into_iter()
    .filter_map(|row| match row {
      SideRow::Playlist { at, folder } => Some((app.data.playlists[at].id.clone()?, folder)),
      _ => None,
    })
    .collect()
}

/// No playlist is lost from the sidebar, none is shown twice.
fn assert_all_listed(data: &UserData) {
  let mut shown: Vec<String> = listed(data).into_iter().map(|(id, _)| id).collect();
  let mut expected: Vec<String> = data
    .playlists
    .iter()
    .filter_map(|playlist| playlist.id.clone())
    .collect();
  shown.sort_unstable();
  expected.sort_unstable();
  assert_eq!(shown, expected);
}

/// Loads a file holding the playlists `a`, `b`, `c` and `folders` as its `sidebarFolders`.
fn loaded(folders: Value) -> (UserData, usize) {
  let dir = TempDir::new("folders");
  let path = dir.join("user-data.json");
  let file = json!({
    "version": riff_core::persist::CURRENT_VERSION,
    "playlists": [playlist("a"), playlist("b"), playlist("c")],
    "sidebarFolders": folders,
  });
  fs::write(&path, file.to_string()).unwrap();
  let data = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
  (data, corrupt_copies(&path).len())
}

#[test]
fn folders_are_written_and_read_back() {
  let dir = TempDir::new("folders");
  let path = dir.join("user-data.json");
  let mut saved = data(&["a", "b"], vec![folder("f", &["b"]), folder("g", &[])]);
  saved.sidebar_folders[1].open = false;
  saved.save(&path).unwrap();
  let raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
  assert_eq!(
    raw["sidebarFolders"][0],
    json!({ "id": "f", "name": "Folder f", "playlists": ["b"], "open": true })
  );
  let read = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
  assert_eq!(read.sidebar_folders, saved.sidebar_folders);
  assert!(corrupt_copies(&path).is_empty());
  // Omitted while there is none.
  let text = serde_json::to_string(&data(&["a"], Vec::new())).unwrap();
  assert!(!text.contains("sidebarFolders"), "{text}");
}

#[test]
fn a_file_without_the_key_has_no_folder() {
  let dir = TempDir::new("folders");
  let path = dir.join("user-data.json");
  let file =
    json!({ "version": riff_core::persist::CURRENT_VERSION, "playlists": [playlist("a")] });
  fs::write(&path, file.to_string()).unwrap();
  let read = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
  assert!(read.sidebar_folders.is_empty());
  assert_all_listed(&read);
  assert!(corrupt_copies(&path).is_empty());
}

#[test]
fn a_value_that_is_not_a_list_loses_the_folders_only() {
  for bad in [json!({ "id": "f" }), json!("folders"), json!(12)] {
    let (read, copies) = loaded(bad.clone());
    assert!(read.sidebar_folders.is_empty(), "{bad}");
    assert_eq!(read.playlists.len(), 3, "{bad}");
    assert_eq!(copies, 1, "{bad}");
    assert_all_listed(&read);
  }
}

#[test]
fn a_damaged_folder_is_dropped_alone_after_a_copy() {
  let (read, copies) = loaded(json!([
    "text",
    { "id": "f1", "name": "Numbers", "playlists": [1, "a"] },
    { "id": "f2", "name": "Open", "playlists": ["a"], "open": "yes" },
    { "id": "f3", "name": 7, "playlists": ["a"] },
    { "name": "No id", "playlists": ["a"] },
    { "id": "f4" },
    { "id": "f5", "name": "Good", "playlists": ["b"], "open": false, "later": 1 },
  ]));
  assert_eq!(
    read.sidebar_folders,
    [
      SidebarFolder {
        id: "f4".into(),
        name: String::new(),
        playlists: Vec::new(),
        open: true,
      },
      SidebarFolder {
        name: "Good".into(),
        open: false,
        ..folder("f5", &["b"])
      },
    ]
  );
  assert_eq!(copies, 1);
  assert_all_listed(&read);
}

#[test]
fn a_playlist_is_filed_once_and_unknown_ids_are_forgotten() {
  let (read, _) = loaded(json!([
    { "id": "f", "name": "First", "playlists": ["a", "a", "gone", "b"] },
    { "id": "g", "name": "Second", "playlists": ["b", "c"] },
    { "id": "f", "name": "Same id", "playlists": ["c"] },
    { "id": "", "name": "Blank id", "playlists": ["c"] },
  ]));
  let names: Vec<&str> = read
    .sidebar_folders
    .iter()
    .map(|folder| folder.name.as_str())
    .collect();
  assert_eq!(names, ["First", "Second"]);
  assert_eq!(filed(&read, 0), ["a", "b"]);
  assert_eq!(filed(&read, 1), ["c"]);
  assert_all_listed(&read);
}

#[test]
fn folders_and_names_are_bounded() {
  let name = "\u{3042}".repeat(150);
  let folders: Vec<Value> = (0..10_000)
    .map(|at| {
      let playlists = match at {
        0 => vec!["a"],
        // Past the bound: these go back to the root.
        9_000 => vec!["b", "c"],
        _ => Vec::new(),
      };
      json!({ "id": format!("f{at}"), "name": format!("\n{name}\u{7}"), "playlists": playlists })
    })
    .collect();
  let (read, copies) = loaded(Value::Array(folders));
  assert_eq!(read.sidebar_folders.len(), MAX_FOLDERS);
  assert_eq!(
    read.sidebar_folders[0].name,
    "\u{3042}".repeat(MAX_NAME_CHARS)
  );
  assert_eq!(copies, 1);
  assert_all_listed(&read);
  assert_eq!(listed(&read)[1..], [("b".into(), None), ("c".into(), None)]);
}

/// The sidebar lists the playlists of the data whatever the folders say, even before a tidying.
#[test]
fn the_sidebar_lists_every_playlist_once_whatever_the_folders_say() {
  let broken = data(
    &["a", "b", "c"],
    vec![
      folder("f", &["b", "gone", "b"]),
      folder("f", &["b", "a"]),
      folder("", &["a"]),
    ],
  );
  assert_all_listed(&broken);
}

#[test]
fn the_rows_of_the_sidebar_follow_the_folders() {
  let mut library = data(
    &["a", "b", "c", "d"],
    vec![folder("f", &["c", "a"]), folder("g", &["d"])],
  );
  library.sidebar_folders[1].open = false;
  library.sidebar_pinned_tracks = vec![Track::default()];
  assert_eq!(
    side_rows(&app(library)),
    [
      SideRow::Liked,
      SideRow::Pinned(0),
      SideRow::Link(Screen::Playlists),
      SideRow::Folder(0),
      SideRow::Playlist {
        at: 2,
        folder: Some(0)
      },
      SideRow::Playlist {
        at: 0,
        folder: Some(0)
      },
      SideRow::Folder(1),
      SideRow::Playlist {
        at: 1,
        folder: None
      },
    ]
  );
}

#[test]
fn a_backup_without_folders_restores_none() {
  let Value::Object(old) = json!({ "playlists": [playlist("a")] }) else {
    unreachable!()
  };
  let restored = UserData::from_backup(old);
  assert!(restored.sidebar_folders.is_empty());
  assert_all_listed(&restored);
  let Value::Object(damaged) = json!({
    "playlists": [playlist("a")],
    "sidebarFolders": [{ "id": "f", "name": "F", "playlists": ["a", "gone"] }],
  }) else {
    unreachable!()
  };
  assert_eq!(filed(&UserData::from_backup(damaged), 0), ["a"]);
}

#[test]
fn a_folder_is_created_renamed_and_toggled() {
  let mut library = data(&["a"], Vec::new());
  assert_eq!(library.create_folder("  ", NOW, 1), None);
  let first = library.create_folder("  Night  ", NOW, 1).unwrap();
  // Same instant and counter: still another id.
  let second = library.create_folder("Night", NOW, 1).unwrap();
  assert_ne!(first, second);
  assert_eq!(library.sidebar_folders[0].name, "Night");
  assert!(library.sidebar_folders[0].open);
  assert!(!library.rename_folder(&first, "   "));
  assert!(!library.rename_folder("gone", "Day"));
  assert!(library.rename_folder(&first, &"x".repeat(150)));
  assert_eq!(library.sidebar_folders[0].name.len(), MAX_NAME_CHARS);
  assert!(library.toggle_folder(&first));
  assert!(!library.sidebar_folders[0].open);
  assert!(!library.toggle_folder("gone"));
  for at in 2..MAX_FOLDERS {
    assert!(library.create_folder("More", NOW, at as u64).is_some());
  }
  assert_eq!(library.create_folder("One too many", NOW, 999), None);
}

#[test]
fn a_moved_playlist_leaves_its_former_folder() {
  let mut library = data(&["a", "b"], vec![folder("f", &["a"]), folder("g", &["b"])]);
  assert!(library.move_to_folder("a", Some("g")));
  assert_eq!(filed(&library, 0), Vec::<&str>::new());
  assert_eq!(filed(&library, 1), ["b", "a"]);
  assert_eq!(library.folder_of("a"), Some(1));
  // Already there: nothing moves, not even its rank.
  assert!(!library.move_to_folder("b", Some("g")));
  assert_eq!(filed(&library, 1), ["b", "a"]);
  assert!(!library.move_to_folder("a", Some("gone")));
  assert!(!library.move_to_folder("gone", Some("f")));
  assert_eq!(filed(&library, 1), ["b", "a"]);
  assert!(library.move_to_folder("a", None));
  assert_eq!(library.folder_of("a"), None);
  assert!(!library.move_to_folder("a", None));
  assert_all_listed(&library);
}

#[test]
fn a_deleted_folder_releases_its_playlists_and_comes_back() {
  let mut library = data(
    &["a", "b"],
    vec![folder("f", &["b", "a"]), folder("g", &[])],
  );
  let before = library.sidebar_folders.clone();
  assert!(library.delete_folder("gone").is_none());
  let deleted = library.delete_folder("f").unwrap();
  assert_eq!(library.playlists.len(), 2);
  assert_eq!(listed(&library), [("a".into(), None), ("b".into(), None)]);
  library.restore_folder(deleted);
  assert_eq!(library.sidebar_folders, before);
}

#[test]
fn a_restored_folder_leaves_what_was_filed_elsewhere_since() {
  let mut library = data(
    &["a", "b"],
    vec![folder("f", &["a", "b"]), folder("g", &[])],
  );
  let deleted = library.delete_folder("f").unwrap();
  library.move_to_folder("a", Some("g"));
  library.restore_folder(deleted.clone());
  assert_eq!(filed(&library, 0), ["b"]);
  assert_eq!(filed(&library, 1), ["a"]);
  // A second time changes nothing.
  library.restore_folder(deleted);
  assert_eq!(library.sidebar_folders.len(), 2);
  assert_all_listed(&library);
}

#[test]
fn a_deleted_playlist_comes_back_to_its_folder_and_rank() {
  let mut library = data(&["a", "b", "c"], vec![folder("f", &["c", "a", "b"])]);
  let deleted = library.delete_playlist("a").unwrap();
  assert_eq!(filed(&library, 0), ["c", "b"]);
  library.restore_playlist(deleted);
  assert_eq!(filed(&library, 0), ["c", "a", "b"]);
  // The folder went meanwhile: back at the root.
  let deleted = library.delete_playlist("a").unwrap();
  library.delete_folder("f");
  library.restore_playlist(deleted);
  assert_eq!(library.playlists.len(), 3);
  assert_eq!(library.folder_of("a"), None);
  assert_all_listed(&library);
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn folder_message_of(message: FolderMessage) -> Message {
  Message::Ui(UiMessage::Folder(message))
}

fn folder_message(app: &mut App, message: FolderMessage) -> Vec<Effect> {
  app.update(folder_message_of(message))
}

fn saves(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::ScheduleSave(_)))
}

fn menu_labels(app: &App) -> Vec<&str> {
  app
    .menu
    .as_ref()
    .expect("menu")
    .items
    .iter()
    .map(|item| item.label.as_str())
    .collect()
}

fn playlist_menu(app: &mut App, id: &str) -> Vec<String> {
  let list = Box::new(ListRef::Playlist(id.to_string()));
  ui(app, UiMessage::ListMenu(list, Point::ORIGIN));
  menu_labels(app).into_iter().map(str::to_string).collect()
}

#[test]
fn the_menu_of_a_playlist_files_it_and_takes_it_out() {
  let mut app = app(data(&["a"], vec![folder("f", &[])]));
  let labels = playlist_menu(&mut app, "a");
  assert!(labels.contains(&"Move to folder".into()), "{labels:?}");
  assert!(!labels.contains(&"Remove from folder".into()), "{labels:?}");

  folder_message(&mut app, FolderMessage::ChooseFor("a".into()));
  assert_eq!(
    app.ui.modal,
    Some(Modal::MoveToFolder {
      playlist: "a".into(),
      name: String::new()
    })
  );
  assert!(saves(&ui(&mut app, UiMessage::ModalChoose("f".into()))));
  assert_eq!(app.ui.modal, None);
  assert_eq!(filed(&app.data, 0), ["a"]);

  let labels = playlist_menu(&mut app, "a");
  assert!(labels.contains(&"Remove from folder".into()), "{labels:?}");
  assert!(saves(&folder_message(
    &mut app,
    FolderMessage::Unfile("a".into())
  )));
  assert_eq!(app.data.folder_of("a"), None);
}

#[test]
fn the_window_creates_a_folder_and_files_the_playlist_in_it() {
  let mut app = app(data(&["a"], Vec::new()));
  folder_message(&mut app, FolderMessage::ChooseFor("a".into()));
  ui(&mut app, UiMessage::ModalName("  ".into()));
  assert!(!saves(&ui(&mut app, UiMessage::ModalConfirm)));
  assert!(app.ui.modal.is_some(), "a blank name keeps the window");
  assert!(app.data.sidebar_folders.is_empty());

  ui(&mut app, UiMessage::ModalName("Night".into()));
  assert!(saves(&ui(&mut app, UiMessage::ModalConfirm)));
  assert_eq!(app.ui.modal, None);
  assert_eq!(app.data.sidebar_folders[0].name, "Night");
  assert_eq!(filed(&app.data, 0), ["a"]);
}

#[test]
fn a_playlist_gone_while_the_window_is_open_creates_nothing() {
  let mut app = app(data(&["a"], Vec::new()));
  folder_message(&mut app, FolderMessage::ChooseFor("a".into()));
  app.data.delete_playlist("a");
  ui(&mut app, UiMessage::ModalName("Night".into()));
  ui(&mut app, UiMessage::ModalConfirm);
  assert_eq!(app.ui.modal, None);
  assert!(app.data.sidebar_folders.is_empty());
}

#[test]
fn a_folder_opens_closes_and_is_renamed_from_its_menu() {
  let mut app = app(data(&["a"], vec![folder("f", &["a"])]));
  assert!(saves(&folder_message(
    &mut app,
    FolderMessage::Toggle("f".into())
  )));
  assert!(!app.data.sidebar_folders[0].open);

  folder_message(&mut app, FolderMessage::Menu("f".into(), Point::ORIGIN));
  assert_eq!(menu_labels(&app), ["Rename folder", "Delete folder"]);

  folder_message(&mut app, FolderMessage::Rename("f".into()));
  assert_eq!(
    app.ui.modal,
    Some(Modal::RenameFolder {
      id: "f".into(),
      name: "Folder f".into()
    })
  );
  ui(&mut app, UiMessage::ModalName(" ".into()));
  ui(&mut app, UiMessage::ModalConfirm);
  assert!(app.ui.modal.is_some(), "a blank name keeps the window");
  ui(&mut app, UiMessage::ModalName("Day".into()));
  assert!(saves(&ui(&mut app, UiMessage::ModalConfirm)));
  assert_eq!(app.ui.modal, None);
  assert_eq!(app.data.sidebar_folders[0].name, "Day");
}

#[test]
fn a_deleted_folder_is_offered_back() {
  let mut app = app(data(&["a", "b"], vec![folder("f", &["b", "a"])]));
  let before = app.data.sidebar_folders.clone();
  assert!(saves(&folder_message(
    &mut app,
    FolderMessage::Delete("f".into())
  )));
  assert!(app.data.sidebar_folders.is_empty());
  assert_eq!(app.data.playlists.len(), 2);
  assert!(app.dialog.is_none());
  let generation = app.undo.as_ref().expect("offered").0;
  assert!(saves(&app.update(Message::Undo(generation))));
  assert_eq!(app.data.sidebar_folders, before);
}

/// Whether the sidebar `width` CSS pixels wide shows each label.
fn shown<const N: usize>(app: &App, width: f32, labels: [&str; N]) -> [bool; N] {
  let settings = iced::Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..iced::Settings::default()
  };
  let width = tokens::css(width);
  let mut sim = iced_test::Simulator::with_size(
    settings,
    iced::Size::new(width, 900.0),
    crate::screens::chrome::sidebar(app),
  );
  labels.map(|label| sim.find(label).is_ok())
}

#[test]
fn the_sidebar_shows_folders_with_their_playlists_when_open() {
  let mut library = data(&["a"], vec![folder("f", &["a"]), folder("g", &[])]);
  library.sidebar_folders[1].name = String::new();
  let mut app = app(library);
  let labels = [
    "Folder f",
    "1 playlist",
    "Playlist a",
    "Untitled folder",
    "0 playlists",
  ];
  assert_eq!(shown(&app, 288.0, labels), [true; 5]);
  app.data.toggle_folder("f");
  assert_eq!(shown(&app, 288.0, labels), [true, true, false, true, true]);
}

#[test]
fn the_collapsed_sidebar_shows_no_folder() {
  let mut library = data(&["a"], vec![folder("f", &["a"])]);
  library.sidebar_width = crate::library::SIDEBAR_COLLAPSED_WIDTH;
  let app = app(library);
  assert_eq!(shown(&app, 84.0, ["Folder f", "Playlist a"]), [false; 2]);
}

/// Rows of `app_of_two_folders`: 0 liked, 1 link, 2 folder "f", 3 "a" in it, 4 folder "g", closed, 5 "b", 6 "c".
fn app_of_two_folders() -> App {
  let mut library = data(
    &["a", "b", "c"],
    vec![folder("f", &["a"]), folder("g", &[])],
  );
  library.sidebar_folders[1].open = false;
  app(library)
}

/// Press on the row of `id`, then the pointer goes `distance` pixels away.
fn drag(app: &mut App, id: &str, distance: f32) {
  folder_message(app, FolderMessage::Press(id.into()));
  folder_message(app, FolderMessage::DragMoved(Point::new(40.0, 300.0)));
  folder_message(
    app,
    FolderMessage::DragMoved(Point::new(40.0, 300.0 - distance)),
  );
}

fn hover(app: &mut App, row: Option<usize>) {
  app.ui.sidebar_hover = row;
}

/// Release: the pressed button publishes its click first, when still under the pointer.
fn release(app: &mut App, clicked: Option<&str>) -> Vec<Effect> {
  if let Some(id) = clicked {
    ui(app, UiMessage::OpenPlaylist(id.into()));
  }
  folder_message(app, FolderMessage::DragEnd)
}

#[test]
fn a_press_that_barely_moves_is_a_click() {
  let mut app = app_of_two_folders();
  drag(&mut app, "b", 3.0);
  hover(&mut app, Some(2));
  assert!(!saves(&release(&mut app, Some("b"))));
  assert_eq!(app.screen, Screen::PlaylistDetail);
  assert_eq!(app.ui.playlist_id.as_deref(), Some("b"));
  assert_eq!(app.ui.playlist_drag, None);
  assert_eq!(app.data.folder_of("b"), None);
}

#[test]
fn a_dragged_playlist_is_filed_where_it_is_released() {
  // On a folder, closed included, or on a playlist of a folder: into that folder.
  for (row, to) in [(2, 0), (3, 0), (4, 1)] {
    let mut app = app_of_two_folders();
    drag(&mut app, "b", 40.0);
    hover(&mut app, Some(row));
    assert_eq!(drop_folder(&app), Some(Some(to)), "row {row}");
    assert!(saves(&release(&mut app, None)), "row {row}");
    assert_eq!(app.data.folder_of("b"), Some(to), "row {row}");
    assert!(!app.data.sidebar_folders[1].open);
    assert_eq!(app.screen, Screen::Home, "nothing opens");
  }
  // On any other row of the library: back to the root.
  for row in [0, 1, 5, 6] {
    let mut app = app_of_two_folders();
    drag(&mut app, "a", 40.0);
    hover(&mut app, Some(row));
    assert!(saves(&release(&mut app, None)), "row {row}");
    assert_eq!(app.data.folder_of("a"), None, "row {row}");
  }
}

#[test]
fn a_release_over_the_grabbed_row_does_not_open_it() {
  let mut app = app_of_two_folders();
  drag(&mut app, "b", 40.0);
  hover(&mut app, Some(5));
  assert!(!saves(&release(&mut app, Some("b"))));
  assert_eq!(app.screen, Screen::Home);
  assert_eq!(app.ui.playlist_drag, None);
}

#[test]
fn a_release_outside_the_library_changes_nothing() {
  type Setup = fn(&mut App);
  let cases: [(&str, Setup); 6] = [
    ("outside the bar", |app| hover(app, None)),
    ("past the rows", |app| hover(app, Some(99))),
    ("other tab", |app| app.ui.sidebar_tab = SidebarTab::Albums),
    ("collapsed", |app| {
      app.data.sidebar_width = crate::library::SIDEBAR_COLLAPSED_WIDTH;
    }),
    ("under a window", |app| app.ui.modal = Some(Modal::Tools)),
    ("playlist deleted", |app| {
      app.data.delete_playlist("b");
    }),
  ];
  for (case, setup) in cases {
    let mut app = app_of_two_folders();
    drag(&mut app, "b", 40.0);
    hover(&mut app, Some(2));
    setup(&mut app);
    assert!(!saves(&release(&mut app, None)), "{case}");
    assert_eq!(app.data.folder_of("b"), None, "{case}");
    assert_eq!(app.ui.playlist_drag, None, "{case}");
  }
}

#[test]
fn escape_or_a_lost_window_cancels_the_drag() {
  for cancel in [
    Message::Escape,
    folder_message_of(FolderMessage::DragCancel),
  ] {
    let mut app = app_of_two_folders();
    drag(&mut app, "b", 40.0);
    hover(&mut app, Some(2));
    app.update(cancel.clone());
    assert_eq!(drop_folder(&app), None, "{cancel:?}");
    // The pointer goes on, then the release lands on the grabbed row.
    folder_message(&mut app, FolderMessage::DragMoved(Point::new(40.0, 100.0)));
    assert!(!saves(&release(&mut app, Some("b"))), "{cancel:?}");
    assert_eq!(app.screen, Screen::Home, "{cancel:?}");
    assert_eq!(app.data.folder_of("b"), None, "{cancel:?}");
    assert_eq!(app.ui.playlist_drag, None, "{cancel:?}");
  }
}

/// A tap can release before the drag is listened to: the next moves must not start one.
#[test]
fn a_click_leaves_no_drag_behind() {
  let mut app = app_of_two_folders();
  folder_message(&mut app, FolderMessage::Press("b".into()));
  ui(&mut app, UiMessage::OpenPlaylist("b".into()));
  assert_eq!(app.ui.playlist_drag, None);
  assert_eq!(app.screen, Screen::PlaylistDetail);
  // Lost before any move: forgotten, the click still works.
  folder_message(&mut app, FolderMessage::Press("c".into()));
  folder_message(&mut app, FolderMessage::DragCancel);
  assert_eq!(app.ui.playlist_drag, None);
}

#[test]
fn the_drag_follows_the_pointer_and_the_release() {
  let at = Point::new(1.0, 2.0);
  let cases = [
    (
      iced::Event::Mouse(mouse::Event::CursorMoved { position: at }),
      Some(FolderMessage::DragMoved(at)),
    ),
    (
      iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
      Some(FolderMessage::DragEnd),
    ),
    (
      iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
      Some(FolderMessage::DragCancel),
    ),
    (
      iced::Event::Window(window::Event::Unfocused),
      Some(FolderMessage::DragCancel),
    ),
    (
      iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
      None,
    ),
    (iced::Event::Mouse(mouse::Event::CursorLeft), None),
  ];
  for (event, expected) in cases {
    let message = drag_event(
      event.clone(),
      iced::event::Status::Captured,
      window::Id::unique(),
    );
    assert_eq!(
      format!("{message:?}"),
      format!("{:?}", expected.map(folder_message_of)),
      "{event:?}"
    );
  }
}
