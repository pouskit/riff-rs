use super::*;
use crate::app::Message;
use crate::i18n::I18n;
use crate::settings::NativeSettings;
use crate::ui::{ListId, UiMessage};
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use serde_json::json;

fn absolute(path: &str) -> String {
  format!("{}{path}", if cfg!(windows) { "C:" } else { "" })
}

fn track(path: &str) -> Track {
  let path = absolute(path);
  Track {
    id: Some(format!("id-{path}")),
    title: Some("Title".to_string()),
    path: Some(path),
    platform: Some("local".to_string()),
    ..Track::default()
  }
}

fn app() -> App {
  let data = UserData {
    local_folders: vec![absolute("/music")],
    local_files: vec![track("/music/a.mp3")],
    ..UserData::default()
  };
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data)
}

fn ui(app: &mut App, message: UiMessage) -> Vec<Effect> {
  app.update(Message::Ui(message))
}

fn found(app: &mut App, added: Vec<Track>, changed: Vec<Track>) -> Vec<Effect> {
  ui(
    app,
    UiMessage::FoldersRead {
      added,
      changed,
      missing: Vec::new(),
      truncated: false,
    },
  )
}

/// Folders, known files and room of the reading asked by `effects`.
fn reading(effects: &[Effect]) -> (Vec<PathBuf>, HashMap<String, Known>, usize) {
  let mut readings = effects.iter().filter_map(|effect| match effect {
    Effect::ScanFolders {
      folders,
      known,
      room,
    } => Some((folders.clone(), known.clone(), *room)),
    _ => None,
  });
  let first = readings.next().expect("a reading");
  assert!(readings.next().is_none(), "one reading at a time");
  first
}

fn toasts(effects: &[Effect]) -> Vec<&str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::Toast(text, _) => Some(text.as_str()),
      _ => None,
    })
    .collect()
}

fn saves(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::ScheduleSave(_)))
}

#[test]
fn a_reading_knows_the_files_of_the_library_and_the_removed_ones() {
  let mut app = app();
  // Riff wrote `mtimeMs` with a fraction.
  app.data.local_files[0].extra = [("size", json!(12)), ("mtimeMs", json!(34.9))]
    .map(|(key, value)| (key.to_string(), value))
    .into_iter()
    .collect();
  app.data.local_files.push(track("/music/b.mp3"));
  app.data.removed_local_paths = vec![absolute("/music/c.mp3")];
  let (folders, known, room) = reading(&ui(&mut app, UiMessage::RefreshFolders(false)));
  assert_eq!(folders, [PathBuf::from(absolute("/music"))]);
  assert_eq!(
    known,
    HashMap::from([
      (absolute("/music/a.mp3"), Known::File(Some((12, 34)))),
      (absolute("/music/b.mp3"), Known::File(None)),
      (absolute("/music/c.mp3"), Known::Removed),
    ])
  );
  assert_eq!(room, MAX_LOCAL_FILES - 2);
}

#[test]
fn a_folder_over_the_limit_is_read_once_and_says_so() {
  let mut app = app();
  app.data.local_folders = (0..MAX_LOCAL_FOLDERS)
    .map(|at| absolute(&format!("/{at}")))
    .collect();
  let added = PathBuf::from(absolute("/one-too-many"));
  let effects = ui(&mut app, UiMessage::LocalPicked(vec![added.clone()], true));
  assert_eq!(
    toasts(&effects),
    ["Riff follows 50 folders at most. This one is read once."]
  );
  assert_eq!(app.data.local_folders.len(), MAX_LOCAL_FOLDERS);
  assert_eq!(reading(&effects).0, [added]);
}

/// An entry written before the duration was read says 0. Its reading says unknown or gives it: never 0 again.
#[test]
fn a_duration_never_read_is_read_once() {
  let mut app = app();
  app.data.local_files[0].duration = Some(0.0);
  app.data.local_files[0].extra = [("size", json!(12)), ("mtimeMs", json!(34))]
    .map(|(key, value)| (key.to_string(), value))
    .into_iter()
    .collect();
  let known = |app: &mut App| {
    let (_, known, _) = reading(&ui(app, UiMessage::RefreshFolders(false)));
    known[&absolute("/music/a.mp3")]
  };
  assert_eq!(known(&mut app), Known::File(None));
  let mut unknown = app.data.local_files[0].clone();
  unknown.duration = None;
  found(&mut app, Vec::new(), vec![unknown]);
  assert_eq!(app.data.local_files[0].duration, None);
  assert_eq!(known(&mut app), Known::File(Some((12, 34))));
}

#[test]
fn nothing_new_saves_nothing_and_only_an_asked_reading_says_so() {
  let mut app = app();
  reading(&ui(&mut app, UiMessage::RefreshFolders(false)));
  assert_eq!(found(&mut app, Vec::new(), Vec::new()), Vec::new());
  reading(&ui(&mut app, UiMessage::RefreshFolders(true)));
  let effects = found(&mut app, Vec::new(), Vec::new());
  assert_eq!(toasts(&effects), ["Your folders are up to date"]);
  assert_eq!(effects.len(), 1);
}

#[test]
fn a_reading_asked_twice_runs_once() {
  let mut app = app();
  reading(&ui(&mut app, UiMessage::RefreshFolders(false)));
  assert_eq!(ui(&mut app, UiMessage::RefreshFolders(true)), Vec::new());
  let effects = found(&mut app, Vec::new(), Vec::new());
  // The "Refresh" asked meanwhile gets its answer, without a second reading.
  assert_eq!(toasts(&effects), ["Your folders are up to date"]);
  assert_eq!(effects.len(), 1);
}

#[test]
fn a_folder_added_during_a_reading_is_read_just_after() {
  let mut app = app();
  reading(&ui(&mut app, UiMessage::RefreshFolders(false)));
  let picked = vec![PathBuf::from(absolute("/more"))];
  let effects = ui(&mut app, UiMessage::LocalPicked(picked.clone(), true));
  assert!(saves(&effects), "followed before it is read");
  assert_eq!(
    toasts(&effects),
    ["New files in this folder will appear at each launch"]
  );
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::ScanFolders { .. }))
  );
  // Asked while the added folder waits: comes after it.
  assert_eq!(ui(&mut app, UiMessage::RefreshFolders(true)), Vec::new());
  let (folders, ..) = reading(&found(&mut app, Vec::new(), Vec::new()));
  assert_eq!(folders, picked);
  assert_eq!(found(&mut app, Vec::new(), Vec::new()), Vec::new());
}

#[test]
fn new_tracks_are_added_and_changed_ones_read_again() {
  let mut app = app();
  app.data.local_files[0].duration = Some(200.0);
  app.data.local_files[0].added_at = Some(7);
  ui(&mut app, UiMessage::RefreshFolders(false));
  let changed = Track {
    title: Some("New title".to_string()),
    duration: Some(0.0),
    // An entry taken over from Riff can name the same file another way.
    id: Some("another".to_string()),
    ..track("/music/a.mp3")
  };
  let effects = found(&mut app, vec![track("/music/b.mp3")], vec![changed]);
  assert!(saves(&effects));
  assert_eq!(toasts(&effects), ["Added 1 track"]);
  assert_eq!(app.list_len(ListId::Local), 2);
  let kept = &app.data.local_files[0];
  assert_eq!(kept.title.as_deref(), Some("New title"));
  assert_eq!((kept.duration, kept.added_at), (Some(200.0), Some(7)));
  assert_eq!(kept.id, track("/music/a.mp3").id);
}

#[test]
fn a_removed_track_comes_back_by_hand_only() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  // Removed while the disk was read: the reply still holds it.
  let removed = app.data.local_files.clone();
  app.data.remove_local_files(&removed);
  let effects = found(&mut app, removed.clone(), Vec::new());
  assert!(app.data.local_files.is_empty() && !saves(&effects));
  assert!(!app.data.removed_local_paths.is_empty());

  let picked = vec![PathBuf::from(absolute("/music"))];
  let effects = ui(&mut app, UiMessage::LocalPicked(picked, true));
  assert_eq!(toasts(&effects), Vec::<&str>::new(), "already followed");
  let (_, known, _) = reading(&effects);
  assert!(known.is_empty(), "{known:?}");
  found(&mut app, removed, Vec::new());
  assert_eq!(app.data.local_files.len(), 1);
}

#[test]
fn a_folder_no_longer_followed_gets_nothing_from_the_reading_under_way() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  app.data.local_folders.clear();
  found(&mut app, vec![track("/music/b.mp3")], Vec::new());
  assert_eq!(app.data.local_files.len(), 1);
  assert_eq!(ui(&mut app, UiMessage::RefreshFolders(true)), Vec::new());
}

#[test]
fn files_left_out_are_told_unless_nothing_new_came_at_launch() {
  let told = "Riff keeps 20,000 local files at most: some files were left out";
  let cut = |app: &mut App, added: Vec<Track>| {
    ui(
      app,
      UiMessage::FoldersRead {
        added,
        changed: Vec::new(),
        missing: Vec::new(),
        truncated: true,
      },
    )
  };
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  assert_eq!(cut(&mut app, Vec::new()), Vec::new());
  ui(&mut app, UiMessage::RefreshFolders(false));
  let effects = cut(&mut app, vec![track("/music/b.mp3")]);
  assert_eq!(toasts(&effects), ["Added 1 track", told]);
  ui(&mut app, UiMessage::RefreshFolders(true));
  assert_eq!(toasts(&cut(&mut app, Vec::new())), [told]);
}

fn missing(app: &mut App, paths: &[&str]) -> Vec<Effect> {
  ui(
    app,
    UiMessage::FoldersRead {
      added: Vec::new(),
      changed: Vec::new(),
      missing: paths.iter().map(|path| absolute(path)).collect(),
      truncated: false,
    },
  )
}

#[test]
fn an_unplugged_key_erases_nothing_and_greys_its_tracks_until_it_is_back() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  assert_eq!(missing(&mut app, &["/music/a.mp3"]), Vec::new());
  assert_eq!(app.data.local_files.len(), 1);
  assert!(app.ui.local_missing.contains(&absolute("/music/a.mp3")));
  // Refreshed while still unplugged: nothing is new.
  ui(&mut app, UiMessage::RefreshFolders(true));
  let effects = missing(&mut app, &["/music/a.mp3"]);
  assert_eq!(toasts(&effects), ["Your folders are up to date"]);
  ui(&mut app, UiMessage::RefreshFolders(true));
  let effects = missing(&mut app, &[]);
  assert!(app.ui.local_missing.is_empty() && !saves(&effects));
}

#[test]
fn a_refresh_that_loses_files_does_not_say_up_to_date() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(true));
  assert_eq!(missing(&mut app, &["/music/a.mp3"]), Vec::new());
}

#[test]
fn reading_an_added_folder_leaves_the_other_greyed_tracks() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  missing(&mut app, &["/music/a.mp3"]);
  let picked = vec![PathBuf::from(absolute("/more"))];
  ui(&mut app, UiMessage::LocalPicked(picked, true));
  missing(&mut app, &["/more/b.mp3"]);
  let mut greyed: Vec<_> = app.ui.local_missing.iter().cloned().collect();
  greyed.sort_unstable();
  assert_eq!(greyed, [absolute("/more/b.mp3"), absolute("/music/a.mp3")]);
}

#[test]
fn the_folders_menu_names_each_folder_with_its_path_when_two_share_a_name() {
  let mut app = app();
  app.data.local_folders = vec![
    absolute("/a/Music"),
    absolute("/b/Music"),
    absolute("/Podcasts"),
  ];
  ui(&mut app, UiMessage::FoldersMenu(iced::Point::ORIGIN));
  let menu = app.menu.as_ref().expect("a menu");
  let labels: Vec<_> = menu.items.iter().map(|item| item.label.clone()).collect();
  assert_eq!(
    labels,
    [
      "Refresh".to_string(),
      format!("Stop following “{}”", absolute("/a/Music")),
      format!("Stop following “{}”", absolute("/b/Music")),
      "Stop following “Podcasts”".to_string(),
    ]
  );
  assert!(matches!(
    &menu.items[1].message,
    Message::Ui(UiMessage::UnfollowFolder(folder)) if *folder == absolute("/a/Music")
  ));
}

#[test]
fn a_folder_no_longer_followed_keeps_its_tracks() {
  let mut app = app();
  ui(&mut app, UiMessage::RefreshFolders(false));
  missing(&mut app, &["/music/a.mp3"]);
  let effects = ui(&mut app, UiMessage::UnfollowFolder(absolute("/music")));
  assert!(saves(&effects));
  assert!(app.data.local_folders.is_empty());
  assert_eq!(app.data.local_files.len(), 1);
  assert!(app.data.removed_local_paths.is_empty());
  assert!(app.ui.local_missing.is_empty());
}

#[test]
fn a_long_shared_folder_name_loses_its_start_on_a_character() {
  let long = format!("{}/m", "é日".repeat(50));
  let folders = [long.clone(), "x/m".to_string()];
  assert_eq!(
    folder_label(&long, &folders),
    format!("…{}/m", "é日".repeat(39))
  );
  assert_eq!(folder_label("é日", &[]), "é日");
  assert_eq!(folder_label("", &[]), "");
}
