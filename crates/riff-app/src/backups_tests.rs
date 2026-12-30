use super::*;
use crate::app::Message;
use crate::listen_months::MonthKey;
use crate::manage::{ManageMessage, ManageReply};
use crate::settings::LegacyStorage;
use crate::test_temp::TempDir;
use crate::ui::{ReplyTag, UiMessage};
use crate::user_data::Track;
use crate::window::PersistedWindowState;
use jiff::civil::date;
use riff_core::backup::{self, Reason};
use riff_core::persist::Store;
use serde_json::json;
use std::fs;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(id.to_uppercase()),
    platform: Some("youtube".to_string()),
    ..Track::default()
  }
}

fn app(likes: &[&str]) -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  );
  app.data.favorites = likes.iter().map(|id| track(id)).collect();
  app
}

fn send(app: &mut App, message: ManageMessage) -> Vec<Effect> {
  app.update(Message::Manage(message))
}

fn ids(data: &UserData) -> Vec<String> {
  data
    .favorites
    .iter()
    .filter_map(|track| track.id.clone())
    .collect()
}

fn latest(dir: &Path, reason: Reason) -> String {
  backup::list(dir)
    .into_iter()
    .find(|entry| entry.reason == Some(reason))
    .expect("a copy of this reason")
    .name
}

fn copy_of(app: &App, dir: &Path, reason: Reason) -> String {
  let now = jiff::ZonedDateTime::now();
  backup::create(dir, reason, app.snapshot().files(), &now)
    .unwrap()
    .expect("a new copy")
}

/// What the effect of a confirmed "Restore" does, in `dir` rather than in the data folder.
fn restore_in(app: &mut App, dir: &Path, name: &str) -> Vec<Effect> {
  let effects = send(app, ManageMessage::RestoreBackup(name.to_string()));
  let [Effect::RestoreBackup(job)] = effects.as_slice() else {
    panic!("{effects:?}");
  };
  let mut job = job.clone();
  job.dir = dir.to_path_buf();
  let result = restore(&job).map(Box::new);
  send(app, ManageMessage::BackupRestored(result))
}

#[test]
fn the_daily_copy_holds_what_was_on_disk_before_the_save() {
  let dir = TempDir::new("app-backups");
  let path = dir.join("user-data.json");
  app(&["a"]).data.save(&path).unwrap();
  let before = fs::read(&path).unwrap();
  let daily = Daily::new();
  let generation = Store::for_path(&path).generation();
  assert!(write_user_data(
    &app(&["a", "b"]).data,
    &path,
    generation,
    &daily
  ));
  let copy = backup::read(&dir, &latest(&dir, Reason::Daily)).unwrap();
  assert_eq!(copy, vec![(backup::USER_DATA, before)]);
  let generation = Store::for_path(&path).generation();
  assert!(!write_user_data(
    &app(&["c"]).data,
    &path,
    generation,
    &daily
  ));
  assert!(fs::read_to_string(&path).unwrap().contains("\"c\""));
}

#[test]
fn a_copy_that_cannot_be_written_never_stops_the_save() {
  let dir = TempDir::new("app-backups");
  let path = dir.join("user-data.json");
  app(&["a"]).data.save(&path).unwrap();
  fs::write(dir.join(backup::DIR_NAME), b"a file in the way").unwrap();
  let generation = Store::for_path(&path).generation();
  assert!(!write_user_data(
    &app(&["a", "b"]).data,
    &path,
    generation,
    &Daily::new()
  ));
  assert!(fs::read_to_string(&path).unwrap().contains("\"b\""));
}

/// A copy older than "Available offline" must not erase the music it saved.
#[test]
fn a_restore_keeps_the_lists_kept_offline_on_this_computer() {
  let dir = TempDir::new("app-backups");
  let mut app = app(&["a"]);
  app.data.offline_lists = vec!["pl:x".to_string()];
  let old = copy_of(&app, &dir, Reason::Daily);
  app.data.offline_lists = vec!["favorites".to_string()];
  restore_in(&mut app, &dir, &old);
  assert_eq!(app.data.offline_lists, ["pl:x", "favorites"]);
}

#[test]
fn restoring_then_restoring_the_safety_copy_gives_back_the_same_bytes() {
  let dir = TempDir::new("app-backups");
  let path = dir.join("user-data.json");
  let mut app = app(&["old"]);
  app.settings.nickname = "Old".to_string();
  app.stats.record_play(&track("old"), "youtube", 1);
  let month = MonthKey::new(2026, 12).unwrap();
  app
    .months
    .record_play(&track("old"), "youtube", 40.0, month);
  app.data.volume = 0.25;
  let old = copy_of(&app, &dir, Reason::Daily);

  app.data.volume = 0.75;
  app.settings.sound.output_device = Some("headphones".to_string());
  app
    .months
    .record_play(&track("new"), "youtube", 50.0, month);
  app.data.favorites = vec![track("new"), track("newer")];
  app.settings.nickname = "New".to_string();
  app.settings.ui_lang = "fr".to_string();
  app.settings.screen = crate::screens::Screen::Settings;
  app.settings.settings_cat = "storage".to_string();
  app.settings.proxy_list = vec!["http://me:hunter2@host:1".to_string()];
  app.settings.proxy_active = app.settings.proxy_list.first().cloned();
  app.settings.proxy_enabled = true;
  app.settings.ytm_account = true;
  app.stats.record_play(&track("new"), "youtube", 2);
  let state = serde_json::to_vec(&app.data).unwrap();

  let effects = restore_in(&mut app, &dir, &old);
  assert_eq!(ids(&app.data), ["old"]);
  assert_eq!(app.settings.nickname, "Old");
  assert_eq!(app.settings.ui_lang, "en", "the language follows the copy");
  assert_eq!(app.settings.screen, crate::screens::Screen::Settings);
  assert_eq!(app.settings.settings_cat, "storage");
  assert_eq!(app.settings.proxy_list, ["http://me:hunter2@host:1"]);
  assert!(app.settings.proxy_enabled && app.settings.proxy_active.is_some());
  assert!(app.settings.ytm_account);
  assert_eq!(app.stats.tracks.len(), 1);
  assert_eq!(app.months.months[&month].tracks.len(), 1);
  assert_eq!(
    app.settings.sound.output_device.as_deref(),
    Some("headphones"),
    "the output belongs to this PC"
  );
  assert!(effects.contains(&Effect::AudioMix(0.25, app.data.muted)));
  assert!(effects.iter().any(|e| matches!(e, Effect::AudioSound(_))));
  assert!(
    effects
      .iter()
      .any(|e| matches!(e, Effect::WriteListenMonths(..)))
  );
  assert!(effects.iter().any(|e| matches!(e, Effect::ScheduleSave(_))));
  assert!(effects.iter().any(|e| matches!(e, Effect::SaveSettings(_))));
  assert!(
    effects
      .iter()
      .any(|e| matches!(e, Effect::WriteListenStats(..)))
  );
  app.data.save(&path).unwrap();

  let safety = latest(&dir, Reason::Restore);
  restore_in(&mut app, &dir, &safety);
  assert_eq!(serde_json::to_vec(&app.data).unwrap(), state);
  assert_eq!(app.settings.nickname, "New");
  assert_eq!(app.stats.tracks.len(), 2);
  assert_eq!(app.months.months[&month].tracks.len(), 2);
  app.data.save(&path).unwrap();
  assert_eq!(fs::read(&path).unwrap(), state);
}

#[test]
fn the_oldest_forced_copy_can_still_be_restored_when_the_safety_copy_evicts_it() {
  let dir = TempDir::new("app-backups");
  let mut app = app(&["0"]);
  let oldest = copy_of(&app, &dir, Reason::Import);
  for n in 1..5 {
    app.data.favorites = vec![track(&n.to_string())];
    copy_of(&app, &dir, Reason::Import);
  }
  app.data.favorites = vec![track("current")];
  restore_in(&mut app, &dir, &oldest);
  assert_eq!(ids(&app.data), ["0"]);
  assert_eq!(backup::list(&dir).len(), 5);
}

#[test]
fn a_damaged_or_newer_copy_changes_nothing() {
  let dir = TempDir::new("app-backups");
  let mut app = app(&["mine"]);
  let now = jiff::ZonedDateTime::now();
  let newer: Files = vec![(backup::USER_DATA, br#"{"version":99}"#.to_vec())];
  let newer = backup::create(&dir, Reason::Daily, newer, &now)
    .unwrap()
    .unwrap();
  for (name, message) in [
    (newer.as_str(), NEWER),
    ("2030-01-01_00-00-00-000_daily.riffbackup", UNREADABLE),
    ("../user-data.json", UNREADABLE),
  ] {
    let effects = restore_in(&mut app, &dir, name);
    assert_eq!(ids(&app.data), ["mine"]);
    assert!(
      effects
        .iter()
        .any(|e| matches!(e, Effect::Toast(text, _) if text == message)),
      "{name}: {effects:?}"
    );
    assert!(!app.ui.manage.backups.restoring);
  }
  assert_eq!(backup::list(&dir).len(), 1, "no safety copy for nothing");
  assert!(!dir.join("user-data.json").exists());
}

#[test]
fn a_restore_is_refused_during_a_jam() {
  let dir = TempDir::new("app-backups");
  let mut app = app(&["mine"]);
  let name = copy_of(&app, &dir, Reason::Daily);
  app.data.favorites = vec![track("now")];
  let job = RestoreJob {
    dir: dir.to_path_buf(),
    name: name.clone(),
    current: app.snapshot(),
  };
  app.jam = Some(Box::new(crate::jam::state::JamState::new(
    crate::jam::Role::Guest,
    "moi",
  )));
  let effects = send(&mut app, ManageMessage::RestoreBackup(name));
  assert!(!effects.is_empty(), "the refusal is said");
  assert!(
    !effects
      .iter()
      .any(|e| matches!(e, Effect::RestoreBackup(_)))
  );
  // Joined while the copy was being read.
  let result = restore(&job).map(Box::new);
  send(&mut app, ManageMessage::BackupRestored(result));
  assert_eq!(ids(&app.data), ["now"]);
}

fn backed_up(effects: &[Effect]) -> Option<Vec<String>> {
  effects.iter().find_map(|effect| match effect {
    Effect::BackupLibrary(snapshot) => Some(ids(&snapshot.data)),
    _ => None,
  })
}

#[test]
fn every_bulk_import_copies_the_library_as_it_was() {
  let mut riff = app(&["mine"]);
  let account = json!({ "localStorage": { "devsize_favorites": "[{\"id\":\"x\"}]" } });
  let effects = send(&mut riff, ManageMessage::AccountRead(Ok(Some(account))));
  assert_eq!(backed_up(&effects).unwrap(), ["mine"]);
  let effects = send(&mut riff, ManageMessage::AccountRead(Ok(Some(json!([1])))));
  assert_eq!(backed_up(&effects), None, "a refused file replaces nothing");

  let mut json_file = app(&["mine"]);
  let raw = json!([{ "name": "P", "tracks": [{ "id": "x" }] }]).to_string();
  let effects = send(&mut json_file, ManageMessage::ImportJsonRead(Ok(Some(raw))));
  assert_eq!(backed_up(&effects).unwrap(), ["mine"]);

  let mut link = app(&["mine"]);
  link.ui.manage.import.target = crate::manage::FAVORITES_TARGET.to_string();
  let body = json!({ "success": true, "tracks": [{ "id": "x", "title": "X" }] });
  let effects = link.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Manage(ManageReply::Import(crate::manage::ImportKind::Link)),
    Ok(body),
  )));
  assert_eq!(backed_up(&effects).unwrap(), ["mine"]);
  assert_eq!(ids(&link.data), ["mine", "x"]);

  let mut takeout = app(&["mine"]);
  takeout.ui.manage.youtube.takeout = Some(Box::new(crate::ytm_sync::TakeoutSongs {
    tracks: vec![track("x")],
    listened: Vec::new(),
    complete: true,
  }));
  let effects = send(&mut takeout, ManageMessage::TakeoutApply);
  assert_eq!(backed_up(&effects).unwrap(), ["mine"]);
}

#[test]
fn a_file_of_another_version_is_copied_before_it_is_migrated() {
  let dir = TempDir::new("app-backups");
  let path = dir.join("user-data.json");
  let original = br#"{"version":1,"favorites":[{"id":"a","platform":"youtube"}]}"#;
  fs::write(&path, original).unwrap();
  let _ = UserData::load_or_import(&path, &LegacyStorage::default(), 0);
  let copy = backup::read(&dir, &latest(&dir, Reason::Upgrade)).unwrap();
  assert_eq!(copy, vec![(backup::USER_DATA, original.to_vec())]);
}

#[test]
fn dates_and_counts_are_written_in_the_language_of_the_app() {
  let french = I18n::load("fr", &std::env::temp_dir().join("riff-app-i18n-absent"));
  let english = I18n::default();
  let at = date(2026, 3, 1).at(20, 5, 0, 0);
  assert_eq!(date_label(&english, at, date(2026, 3, 1)), "Today, 20:05");
  assert_eq!(
    date_label(&english, at, date(2026, 3, 2)),
    "Yesterday, 20:05"
  );
  assert_eq!(
    date_label(&english, at, date(2026, 3, 3)),
    "2026-03-01, 20:05"
  );
  assert_eq!(
    date_label(&french, at, date(2026, 3, 1)),
    "Aujourd'hui, 20:05"
  );
  assert_eq!(
    counts_label(&english, 568, 12),
    "568 liked songs, 12 playlists"
  );
  assert_eq!(counts_label(&english, 1, 1), "1 liked song, 1 playlist");
  assert_eq!(counts_label(&french, 0, 2), "0 titres aimés, 2 playlists");
}

#[test]
fn every_backup_label_is_translated() {
  let keys = [
    "Backups",
    "Riff keeps a copy of your library every day",
    "No backup yet",
    "Today, {time}",
    "Yesterday, {time}",
    "1 liked song",
    "{count} liked songs",
    "1 playlist",
    "{count} playlists",
    "Before an import",
    "Before a restore",
    "Before an update",
    "Restore this backup?",
    "Your library and settings are replaced with this copy. A copy of the current state is kept first.",
    "Backup restored",
    "This backup can't be read",
    "This backup was made by a newer version of Riff",
    "Couldn't restore this backup",
  ];
  let absent = std::env::temp_dir().join("riff-app-i18n-absent");
  for key in keys {
    assert!(
      crate::i18n::UI_KEYS.contains(&key),
      "{key} missing from UI_KEYS"
    );
    for lang in ["fr", "ru", "uk"] {
      let missing = I18n::load(lang, &absent).missing(&[key]);
      assert!(missing.is_empty(), "{key} untranslated in {lang}");
    }
  }
}
