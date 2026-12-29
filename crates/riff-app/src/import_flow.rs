//! First-launch import screen: waiting state, user choice, disk writes.
//!
//! While a choice is awaited, neither `native-settings.json` nor `user-data.json` is written
//! ([`App::suspend_writes`]) and nothing goes out over the network (startup waits, [`App::held_startup`]).
//! `storage.json` is never written.

use crate::app::{App, Effect};
use crate::import_report::{
  ImportOffer, ImportReport, LegacySecret, import_offer, legacy_lastfm_api_key, legacy_secrets,
};
use crate::listen_months::{self, ListenMonths};
use crate::listen_stats::{self, ListenStats};
use crate::settings::{ImportSource, LegacyStorage, NativeSettings};
use crate::ui::Modal;
use crate::user_data::UserData;
use crate::widgets::toast::ToastKind;
use riff_core::persist::{Loaded, Store};
use riff_core::secrets::SecretStore;
use serde_json::Value;
use std::path::Path;

/// Choice on the import screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportChoice {
  /// `Import from Riff`.
  Riff,
  /// `Start fresh`.
  Fresh,
}

/// First launch waiting for a choice. Keeps `storage.json` in memory for the import.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingImport {
  pub offer: ImportOffer,
  pub storage: LegacyStorage,
  /// A choice was sent, its result has not come back.
  pub working: bool,
}

/// State of the import screen in [`App`].
#[derive(Debug, Clone, Default)]
pub struct ImportState {
  pub pending: Option<PendingImport>,
  /// The window opened while waiting: startup still has to start after the choice.
  startup_held: bool,
}

/// Launch settings and data, with the import offer if there is one.
#[derive(Debug)]
pub struct Startup {
  pub settings: NativeSettings,
  pub data: UserData,
  pub pending: Option<PendingImport>,
}

/// Decides the startup. With an offer: Riff's settings and data in memory, NO file written.
/// Without an offer: previous behavior (`load_or_import`, which writes the missing files and sets the corrupted one aside).
#[must_use]
pub fn startup_state(
  settings_path: &Path,
  user_data_path: &Path,
  storage: LegacyStorage,
  now_ms: i64,
) -> Startup {
  match import_offer(settings_path, user_data_path, &storage) {
    Some(offer) => Startup {
      settings: NativeSettings::imported_from(&storage),
      data: UserData::imported_from(&storage, now_ms),
      pending: Some(PendingImport {
        offer,
        storage,
        working: false,
      }),
    },
    None => {
      let settings = NativeSettings::load_or_import(settings_path, &storage);
      // Order matters: `write_files` writes the settings before the data, so `fresh` is read here first.
      let data = if settings.import_source == ImportSource::Fresh {
        UserData::load_or_import(user_data_path, &LegacyStorage::default(), now_ms)
      } else {
        UserData::load_or_import(user_data_path, &storage, now_ms)
      };
      Startup {
        settings,
        data,
        pending: None,
      }
    }
  }
}

/// Result of a choice, returned by the write task.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportOutcome {
  pub choice: ImportChoice,
  pub settings: NativeSettings,
  pub data: UserData,
  pub stats: ListenStats,
  pub months: ListenMonths,
  /// Import report (never for `Start fresh`).
  pub report: Option<ImportReport>,
  /// Riff's Last.fm API key, to take over into the core config if it has none (`with_lastfm_key`).
  pub lastfm_api_key: Option<String>,
  /// A native file is locked (unreadable when the choice was written): nothing is saved to it this session.
  pub unsaved: bool,
}

/// Messages of the import screen.
#[derive(Debug, Clone)]
pub enum ImportMessage {
  Choose(ImportChoice),
  Done(Box<ImportOutcome>),
  /// The write task crashed: the screen stays, a new choice is possible.
  Failed,
}

/// Writes the secrets to the vault. A failure leaves the secret unwritten and marks it as to re-enter.
pub fn store_secrets(store: &dyn SecretStore, secrets: &[LegacySecret], report: &mut ImportReport) {
  for secret in secrets {
    if let Err(err) = store.set(secret.name, secret.value()) {
      tracing::warn!(error = %err, secret = secret.key, "secret de Riff non repris");
      report.mark_secret_to_reenter(secret.name);
    }
  }
}

/// Core config with Riff's Last.fm key. `None`: the config already has one, or the key is empty.
#[must_use]
pub fn with_lastfm_key(config: &Value, key: &str) -> Option<Value> {
  let key = key.trim();
  let present = config
    .get("lastfmApiKey")
    .and_then(Value::as_str)
    .is_some_and(|current| !current.trim().is_empty());
  if key.is_empty() || present {
    return None;
  }
  let mut merged = config.as_object().cloned().unwrap_or_default();
  merged.insert("lastfmApiKey".to_string(), Value::String(key.to_string()));
  Some(Value::Object(merged))
}

/// Writes a native file only if it is still absent (or invalid, then set aside). A file that appeared since the
/// offer, or that cannot be read, is left alone.
fn write_if_absent(path: &Path, name: &str, write: impl FnOnce() -> std::io::Result<()>) {
  match Store::for_path(path).load_object(riff_core::util::now_millis()) {
    Loaded::Missing | Loaded::SetAside(_) => {
      if let Err(err) = write() {
        tracing::warn!(error = %err, "writing {name}");
      }
    }
    Loaded::Ok(_) | Loaded::Locked => tracing::warn!("{name} already exists, import not written"),
  }
}

/// True if a file is locked: it is never written this session.
fn write_files(
  settings: &NativeSettings,
  data: &UserData,
  settings_path: &Path,
  user_data_path: &Path,
) -> bool {
  write_if_absent(settings_path, "native-settings.json", || {
    settings.save(settings_path)
  });
  write_if_absent(user_data_path, "user-data.json", || {
    data.save(user_data_path)
  });
  [settings_path, user_data_path]
    .iter()
    .any(|path| Store::for_path(path).is_locked())
}

/// `listen-stats.json` may outlive the two native files: it is read, never written over blindly.
fn stats_beside(user_data_path: &Path, data: &UserData, now_ms: i64) -> ListenStats {
  ListenStats::load(
    &user_data_path.with_file_name(listen_stats::FILE_NAME),
    &data.history,
    &data.platform,
    now_ms,
  )
}

fn months_beside(user_data_path: &Path, now_ms: i64) -> ListenMonths {
  ListenMonths::load(
    &user_data_path.with_file_name(listen_months::FILE_NAME),
    now_ms,
  )
}

/// Runs a choice: writes the two native files (and the secrets for the import). Does not touch `storage.json`.
#[must_use]
pub fn run_choice(
  choice: ImportChoice,
  storage: &LegacyStorage,
  settings_path: &Path,
  user_data_path: &Path,
  secrets: &dyn SecretStore,
  now_ms: i64,
) -> ImportOutcome {
  match choice {
    ImportChoice::Fresh => {
      let settings = NativeSettings::fresh();
      let data = UserData::default();
      let unsaved = write_files(&settings, &data, settings_path, user_data_path);
      ImportOutcome {
        choice,
        settings,
        stats: stats_beside(user_data_path, &data, now_ms),
        months: months_beside(user_data_path, now_ms),
        data,
        report: None,
        lastfm_api_key: None,
        unsaved,
      }
    }
    ImportChoice::Riff => {
      let settings = NativeSettings::imported_from(storage);
      let data = UserData::imported_from(storage, now_ms);
      let mut report = ImportReport::new(storage);
      // Secrets first: a stop before the files are written brings the screen back, without losing a token.
      store_secrets(secrets, &legacy_secrets(storage), &mut report);
      let unsaved = write_files(&settings, &data, settings_path, user_data_path);
      ImportOutcome {
        choice,
        settings,
        stats: stats_beside(user_data_path, &data, now_ms),
        months: months_beside(user_data_path, now_ms),
        data,
        report: Some(report),
        lastfm_api_key: legacy_lastfm_api_key(storage),
        unsaved,
      }
    }
  }
}

impl App {
  /// Gives the import offer to the application.
  #[must_use]
  pub fn with_import(mut self, pending: Option<PendingImport>) -> Self {
    self.import.pending = pending;
    self
  }

  /// True while the import screen waits for a choice.
  #[must_use]
  pub const fn import_waiting(&self) -> bool {
    self.import.pending.is_some()
  }

  /// Single gate for writes: without a choice, neither settings nor data go to disk.
  /// The window state is always written.
  pub(crate) fn suspend_writes(&self, effects: Vec<Effect>) -> Vec<Effect> {
    if !self.import_waiting() {
      return effects;
    }
    effects
      .into_iter()
      .filter_map(|effect| match effect {
        Effect::SaveSettings(_)
        | Effect::ScheduleSave(_)
        | Effect::WriteUserData(..)
        | Effect::WriteListenStats(..)
        | Effect::CloseListenStats(_)
        | Effect::WriteListenMonths(..)
        | Effect::CloseListenMonths(_)
        | Effect::ReadListenLog(_)
        | Effect::WriteListenLog(_)
        | Effect::ReplaceListenLog(_)
        | Effect::CloseListenLog(_)
        | Effect::WriteReserve(..)
        | Effect::CloseReserve(_)
        | Effect::Taste(_)
        | Effect::WriteTaste(_)
        | Effect::CloseTaste(_)
        | Effect::SaveResume(_)
        | Effect::SaveResumePosition(_) => None,
        Effect::SaveWindowAndExit(state, _) => Some(Effect::SaveWindowAndExit(state, None)),
        other => Some(other),
      })
      .collect()
  }

  /// End of the startup: everything that reads the settings or data, or that may touch the network.
  fn held_startup(&mut self) -> Vec<Effect> {
    self.resume.startup_done = true;
    let mut effects = vec![
      Effect::AudioMix(self.data.volume, self.data.muted),
      Effect::UpdateYtDlp,
    ];
    effects.extend(self.startup_sound());
    effects.extend(self.sync_track_sound());
    effects.extend(self.startup_proxy());
    effects.extend(self.start_home());
    // Before the resume: it seeds from the history as the last session left it.
    effects.extend(self.read_listen_log());
    // After the first screen: any network translation never starts earlier.
    if self.settings.ui_lang != "en" {
      effects.push(Effect::LoadLanguage(self.settings.ui_lang.clone()));
    }
    // After the sound and the device: the launch playback resume.
    effects.extend(self.resume_start());
    effects
  }

  /// The window opens: startup goes, or waits for the choice on the import screen.
  pub(crate) fn start_or_hold(&mut self) -> Vec<Effect> {
    // Already started (fallback of the resume before the window opens): only once.
    if self.resume.startup_done {
      Vec::new()
    } else if self.import_waiting() {
      self.import.startup_held = true;
      Vec::new()
    } else {
      self.held_startup()
    }
  }

  /// Messages of the import screen.
  pub(crate) fn update_import(&mut self, message: ImportMessage) -> Vec<Effect> {
    match message {
      ImportMessage::Choose(choice) => match &mut self.import.pending {
        Some(pending) if !pending.working => {
          pending.working = true;
          vec![Effect::ImportChoice(
            choice,
            Box::new(pending.storage.clone()),
          )]
        }
        _ => Vec::new(),
      },
      ImportMessage::Done(outcome) => self.import_done(*outcome),
      ImportMessage::Failed => {
        if let Some(pending) = &mut self.import.pending {
          pending.working = false;
        }
        vec![Effect::Toast(
          "Could not save the setting.".to_string(),
          ToastKind::Error,
        )]
      }
    }
  }

  fn import_done(&mut self, outcome: ImportOutcome) -> Vec<Effect> {
    if self.import.pending.take().is_none() {
      return Vec::new();
    }
    let keep_window = self.settings.screen;
    self.settings = outcome.settings;
    self.settings.screen = keep_window;
    crate::motion::apply_settings(self.settings.reduce_motion, self.settings.perf_mode);
    self.data = outcome.data;
    self.drop_undo();
    self.drop_pending_mixes();
    self.stats = outcome.stats;
    self.months = outcome.months;
    self.set_player_shuffle(self.data.shuffle);
    self.player.scope = None;
    self.player.repeat = self.data.repeat;
    self.player.crossfade = self.data.crossfade;
    self.refresh_theme();
    let filled = self.refresh_rule_lists();
    self.refresh_orders();
    let mut effects = if std::mem::take(&mut self.import.startup_held) {
      self.held_startup()
    } else {
      Vec::new()
    };
    effects.extend(filled);
    effects.push(self.main_level_effect());
    let language_sent = effects
      .iter()
      .any(|effect| matches!(effect, Effect::LoadLanguage(_)));
    if !language_sent && self.i18n.lang() != self.settings.ui_lang {
      effects.push(Effect::LoadLanguage(self.settings.ui_lang.clone()));
    }
    if outcome.unsaved {
      effects.push(Effect::LastingToast(
        crate::app::DATA_LOCKED.to_string(),
        ToastKind::Error,
        crate::app::DATA_LOCKED_DURATION,
      ));
    }
    if let Some(report) = outcome.report {
      effects.extend(self.open_modal(Modal::ImportReport(Box::new(report))));
    }
    effects
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::{App, Effect, Message};
  use crate::i18n::I18n;
  use crate::import_report::SecretState;
  use crate::test_temp::TempDir;
  use crate::ui::{Modal, UiMessage};
  use crate::user_data::UserData;
  use crate::window::PersistedWindowState;
  use riff_core::secrets::{MemoryStore, SecretError, SecretName, SecretStore};
  use serde_json::json;
  use std::fs;
  use std::path::{Path, PathBuf};

  fn temp_dir() -> TempDir {
    TempDir::new("app-import-flow")
  }

  const STORAGE: &str = r#"{
    "devsize_favorites": "[{\"id\":\"a\",\"title\":\"A\"},{\"id\":\"b\",\"title\":\"B\"}]",
    "devsize_playlists": "[{\"id\":\"p\",\"name\":\"P\",\"tracks\":[]}]",
    "riff_ui_lang": "uk",
    "riff_font": "VALEUR-FONT",
    "riff_win_global_media_keys": "false",
    "riff_lastfm_apikey": "VALEUR-APIKEY",
    "riff_lastfm_apisecret": "VALEUR-SECRET-1",
    "riff_lastfm_sk": "VALEUR-SECRET-2",
    "riff_deepl_api_key": "VALEUR-SECRET-3"
  }"#;

  struct Dirs {
    _dir: TempDir,
    storage: PathBuf,
    settings: PathBuf,
    data: PathBuf,
  }

  fn dirs(content: &str) -> Dirs {
    let dir = temp_dir();
    let storage = dir.join("storage.json");
    fs::write(&storage, content).unwrap();
    Dirs {
      storage,
      settings: dir.join("native-settings.json"),
      data: dir.join("user-data.json"),
      _dir: dir,
    }
  }

  fn files_in(path: &Path) -> usize {
    fs::read_dir(path.parent().unwrap()).unwrap().count()
  }

  #[derive(Debug)]
  struct DownStore;

  impl SecretStore for DownStore {
    fn get(&self, _: SecretName) -> Result<Option<String>, SecretError> {
      Err(SecretError("down".into()))
    }
    fn set(&self, _: SecretName, _: &str) -> Result<(), SecretError> {
      Err(SecretError("down".into()))
    }
    fn delete(&self, _: SecretName) -> Result<(), SecretError> {
      Err(SecretError("down".into()))
    }
  }

  fn waiting_app() -> App {
    let dirs = dirs(STORAGE);
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    App::new(
      PersistedWindowState::default(),
      startup.settings,
      I18n::default(),
    )
    .with_data(startup.data)
    .with_import(startup.pending)
  }

  fn open(app: &mut App) -> Vec<Effect> {
    app.update(Message::WindowOpened {
      position: None,
      size: iced::Size::new(800.0, 600.0),
    })
  }

  fn choose(app: &mut App, choice: ImportChoice) -> Vec<Effect> {
    app.update(Message::Import(ImportMessage::Choose(choice)))
  }

  fn outcome_of(app: &App, choice: ImportChoice, store: &dyn SecretStore) -> ImportOutcome {
    let pending = app.import.pending.as_ref().unwrap();
    let dirs = dirs("{}");
    run_choice(
      choice,
      &pending.storage,
      &dirs.settings,
      &dirs.data,
      store,
      0,
    )
  }

  #[test]
  fn the_smart_playlists_of_an_import_are_filled_once_it_is_done() {
    let mut app = waiting_app();
    open(&mut app);
    let mut done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    done.data.favorites = vec![crate::user_data::Track {
      id: Some("a".into()),
      ..crate::user_data::Track::default()
    }];
    done.data.playlists = vec![crate::user_data::Playlist {
      id: Some("s".into()),
      rules: Some(crate::rules::Rules {
        conditions: vec![crate::rules::Condition::Flag(crate::rules::Kind::Liked)],
        ..crate::rules::Rules::default()
      }),
      ..crate::user_data::Playlist::default()
    }];
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert_eq!(app.data.playlists[0].tracks, app.data.favorites);
  }

  #[test]
  fn an_invite_link_waits_for_the_import_choice() {
    let code = crate::jam::code::JamCode::parse("K7Q-M2X").expect("code");
    let mut app = waiting_app();
    open(&mut app);
    app.update(Message::Jam(crate::jam::JamMessage::Invited(code)));
    assert!(app.dialog.is_none());
    choose(&mut app, ImportChoice::Fresh);
    assert!(app.dialog.is_none(), "still on the import screen");
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert_eq!(
      app.dialog.as_ref().map(|dialog| dialog.title.as_str()),
      Some("Join this Jam?")
    );
  }

  #[test]
  fn a_native_file_locked_before_the_choice_is_reported_after_it() {
    let mut app = waiting_app();
    open(&mut app);
    choose(&mut app, ImportChoice::Fresh);
    let dirs = dirs("{}");
    Store::for_path(&dirs.data).lock_writes();
    let done = run_choice(
      ImportChoice::Fresh,
      &app.import.pending.as_ref().unwrap().storage,
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    assert!(done.unsaved);
    let effects = app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(
      effects.iter().any(|effect| matches!(
        effect,
        Effect::LastingToast(text, ToastKind::Error, _) if text == crate::app::DATA_LOCKED
      )),
      "{effects:?}"
    );
  }

  // Trigger.

  #[test]
  fn an_offer_starts_in_memory_and_writes_nothing() {
    let dirs = dirs(STORAGE);
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    let pending = startup.pending.expect("offre");
    assert_eq!(pending.offer.favorites, 2);
    assert_eq!(pending.offer.playlists, 1);
    assert_eq!(startup.settings.ui_lang, "uk");
    assert_eq!(startup.data.favorites.len(), 2);
    assert_eq!(files_in(&dirs.storage), 1, "seul storage.json existe");
  }

  #[test]
  fn user_data_alone_gives_no_screen_and_the_file_stays_intact() {
    let dirs = dirs(STORAGE);
    fs::write(&dirs.data, "{}").unwrap();
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    assert!(startup.pending.is_none());
    assert_eq!(fs::read_to_string(&dirs.data).unwrap(), "{}");
    assert!(startup.data.favorites.is_empty());
  }

  #[test]
  fn an_absent_storage_gives_no_screen() {
    let dirs = dirs(STORAGE);
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage.with_file_name("absent.json")),
      0,
    );
    assert!(startup.pending.is_none());
  }

  #[test]
  fn a_corrupt_settings_file_gives_no_screen_and_keeps_the_silent_import() {
    let dirs = dirs(STORAGE);
    fs::write(&dirs.settings, "{ cassé").unwrap();
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    assert!(startup.pending.is_none());
    assert_eq!(startup.settings.ui_lang, "uk");
    assert_eq!(crate::test_temp::corrupt_copies(&dirs.settings).len(), 1);
  }

  // Choice.

  #[test]
  fn start_fresh_writes_the_defaults_and_imports_nothing() {
    let dirs = dirs(STORAGE);
    let storage = LegacyStorage::open(&dirs.storage);
    let outcome = run_choice(
      ImportChoice::Fresh,
      &storage,
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    assert_eq!(outcome.settings, NativeSettings::fresh());
    assert_eq!(outcome.settings.import_source, ImportSource::Fresh);
    assert_eq!(outcome.data, UserData::default());
    assert!(outcome.report.is_none());
    assert!(outcome.lastfm_api_key.is_none());
    let written = fs::read_to_string(&dirs.settings).unwrap();
    assert!(written.contains("\"importSource\": \"fresh\""), "{written}");
    assert!(dirs.data.exists());
  }

  #[test]
  fn a_choice_never_overwrites_a_file_that_appeared_after_the_offer() {
    let dirs = dirs(STORAGE);
    let storage = LegacyStorage::open(&dirs.storage);
    fs::write(&dirs.data, r#"{"muted":true}"#).unwrap();
    let _ = run_choice(
      ImportChoice::Fresh,
      &storage,
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    assert_eq!(fs::read_to_string(&dirs.data).unwrap(), r#"{"muted":true}"#);
    assert!(dirs.settings.exists());
  }

  #[test]
  fn after_start_fresh_the_next_launch_reads_nothing_from_storage() {
    let dirs = dirs(STORAGE);
    let storage = LegacyStorage::open(&dirs.storage);
    let _ = run_choice(
      ImportChoice::Fresh,
      &storage,
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    let again = LegacyStorage::open(&dirs.storage);
    assert!(import_offer_of(&dirs, &again).is_none(), "no more screen");
    let settings = NativeSettings::load_or_import(&dirs.settings, &again);
    let data = UserData::load_or_import(&dirs.data, &again, 0);
    assert_eq!(settings.ui_lang, NativeSettings::default().ui_lang);
    assert!(settings.media_session, "media keys: native default");
    assert!(settings.legacy.is_empty());
    assert!(data.favorites.is_empty());
    assert!(data.playlists.is_empty());
  }

  #[test]
  fn fresh_settings_without_user_data_import_nothing_from_storage() {
    let dirs = dirs(STORAGE);
    fs::write(&dirs.settings, r#"{"importSource":"fresh"}"#).unwrap();
    let before = fs::read(&dirs.storage).unwrap();
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    assert!(startup.pending.is_none());
    assert_eq!(startup.settings.import_source, ImportSource::Fresh);
    assert!(startup.data.favorites.is_empty());
    assert!(startup.data.playlists.is_empty());
    assert_eq!(fs::read(&dirs.storage).unwrap(), before);
  }

  #[test]
  fn riff_settings_without_user_data_still_import_the_data() {
    let dirs = dirs(STORAGE);
    fs::write(&dirs.settings, r#"{"importSource":"riff"}"#).unwrap();
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    assert!(startup.pending.is_none());
    assert_eq!(startup.data.favorites.len(), 2);
    assert_eq!(startup.data.playlists.len(), 1);
  }

  fn import_offer_of(
    dirs: &Dirs,
    storage: &LegacyStorage,
  ) -> Option<crate::import_report::ImportOffer> {
    crate::import_report::import_offer(&dirs.settings, &dirs.data, storage)
  }

  #[test]
  fn import_applies_the_data_and_writes_both_files() {
    let dirs = dirs(STORAGE);
    let storage = LegacyStorage::open(&dirs.storage);
    let outcome = run_choice(
      ImportChoice::Riff,
      &storage,
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    assert_eq!(outcome.settings.ui_lang, "uk");
    assert_eq!(outcome.data.favorites.len(), 2);
    assert_eq!(outcome.data.playlists.len(), 1);
    assert!(outcome.report.is_some());
    let saved: NativeSettings =
      serde_json::from_str(&fs::read_to_string(&dirs.settings).unwrap()).unwrap();
    assert_eq!(saved.ui_lang, "uk");
    let saved: UserData = serde_json::from_str(&fs::read_to_string(&dirs.data).unwrap()).unwrap();
    assert_eq!(saved.favorites.len(), 2);
  }

  #[test]
  fn import_takes_the_media_keys_and_exposes_the_lastfm_key() {
    let dirs = dirs(STORAGE);
    let outcome = run_choice(
      ImportChoice::Riff,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    assert!(!outcome.settings.media_session);
    assert_eq!(outcome.lastfm_api_key.as_deref(), Some("VALEUR-APIKEY"));
  }

  #[test]
  fn the_lastfm_key_never_overwrites_the_one_of_the_config() {
    assert_eq!(
      with_lastfm_key(&json!({}), "abc"),
      Some(json!({ "lastfmApiKey": "abc" }))
    );
    assert_eq!(
      with_lastfm_key(&json!({ "lastfmApiKey": "  ", "autre": 1 }), "abc"),
      Some(json!({ "lastfmApiKey": "abc", "autre": 1 }))
    );
    assert_eq!(
      with_lastfm_key(&json!({ "lastfmApiKey": "mienne" }), "abc"),
      None
    );
    assert_eq!(with_lastfm_key(&json!({}), "  "), None);
  }

  #[test]
  fn the_secrets_go_to_the_store_and_the_report_says_so() {
    let dirs = dirs(STORAGE);
    let store = MemoryStore::default();
    let outcome = run_choice(
      ImportChoice::Riff,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &store,
      0,
    );
    assert_eq!(
      store.get(SecretName::LastfmApiSecret).unwrap().as_deref(),
      Some("VALEUR-SECRET-1")
    );
    assert_eq!(
      store.get(SecretName::LastfmSession).unwrap().as_deref(),
      Some("VALEUR-SECRET-2")
    );
    assert_eq!(
      store.get(SecretName::DeeplKey).unwrap().as_deref(),
      Some("VALEUR-SECRET-3")
    );
    let report = outcome.report.unwrap();
    assert_eq!(report.secrets.len(), 3);
    assert!(
      report
        .secrets
        .iter()
        .all(|secret| secret.state == SecretState::Imported)
    );
  }

  #[test]
  fn an_unavailable_store_writes_nothing_and_asks_to_reenter() {
    let dirs = dirs(STORAGE);
    let outcome = run_choice(
      ImportChoice::Riff,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &DownStore,
      0,
    );
    let report = outcome.report.unwrap();
    assert_eq!(report.secrets.len(), 3);
    assert!(
      report
        .secrets
        .iter()
        .all(|secret| secret.state == SecretState::ToReenter)
    );
  }

  #[test]
  fn one_failing_secret_is_the_only_one_to_reenter() {
    #[derive(Debug)]
    struct NoSession(MemoryStore);
    impl SecretStore for NoSession {
      fn get(&self, name: SecretName) -> Result<Option<String>, SecretError> {
        self.0.get(name)
      }
      fn set(&self, name: SecretName, value: &str) -> Result<(), SecretError> {
        if name == SecretName::LastfmSession {
          Err(SecretError("refused".into()))
        } else {
          self.0.set(name, value)
        }
      }
      fn delete(&self, name: SecretName) -> Result<(), SecretError> {
        self.0.delete(name)
      }
    }
    let store = NoSession(MemoryStore::default());
    let dirs = dirs(STORAGE);
    let outcome = run_choice(
      ImportChoice::Riff,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &store,
      0,
    );
    let states: Vec<_> = outcome
      .report
      .unwrap()
      .secrets
      .iter()
      .map(|secret| (secret.key, secret.state))
      .collect();
    assert_eq!(
      states,
      [
        ("riff_lastfm_apisecret", SecretState::Imported),
        ("riff_lastfm_sk", SecretState::ToReenter),
        ("riff_deepl_api_key", SecretState::Imported),
      ]
    );
    assert_eq!(store.get(SecretName::LastfmSession).unwrap(), None);
  }

  #[test]
  fn no_secret_reaches_the_files() {
    let dirs = dirs(STORAGE);
    let _ = run_choice(
      ImportChoice::Riff,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    for file in [&dirs.settings, &dirs.data] {
      let raw = fs::read_to_string(file).unwrap();
      assert!(!raw.contains("VALEUR-SECRET"), "{file:?}");
      assert!(!raw.contains("VALEUR-APIKEY"), "{file:?}");
    }
  }

  #[test]
  fn storage_json_is_identical_after_each_choice() {
    for choice in [ImportChoice::Riff, ImportChoice::Fresh] {
      let dirs = dirs(STORAGE);
      let before = fs::read(&dirs.storage).unwrap();
      let _ = run_choice(
        choice,
        &LegacyStorage::open(&dirs.storage),
        &dirs.settings,
        &dirs.data,
        &MemoryStore::default(),
        0,
      );
      assert_eq!(fs::read(&dirs.storage).unwrap(), before, "{choice:?}");
    }
  }

  // Write suspension.

  fn writes_of(effects: &[Effect]) -> usize {
    effects
      .iter()
      .filter(|effect| {
        matches!(
          effect,
          Effect::SaveSettings(_) | Effect::ScheduleSave(_) | Effect::WriteUserData(..)
        )
      })
      .count()
  }

  #[test]
  fn while_waiting_no_settings_or_data_write_leaves_update() {
    let mut app = waiting_app();
    let effects = app.update(Message::SetThemeMode(crate::settings::ThemeMode::Light));
    assert_eq!(writes_of(&effects), 0, "{effects:?}");
    let effects = app.update(Message::SetLanguage("ru".into()));
    assert_eq!(writes_of(&effects), 0, "{effects:?}");
    assert!(effects.contains(&Effect::LoadLanguage("ru".into())));
    let effects = app.update(Message::Player(crate::ui::PlayerMessage::ToggleMute));
    assert_eq!(writes_of(&effects), 0, "{effects:?}");
    assert!(app.data.muted, "the in-memory state still changes");
    let effects = app.update(Message::Ui(UiMessage::SaveDue(app.data_generation)));
    assert_eq!(writes_of(&effects), 0, "{effects:?}");
  }

  #[test]
  fn newer_month_figures_survive_the_choice() {
    let dirs = dirs("{}");
    let file = dirs.data.with_file_name(listen_months::FILE_NAME);
    let newer = r#"{"version":2,"months":{}}"#;
    fs::write(&file, newer).unwrap();
    let outcome = run_choice(
      ImportChoice::Fresh,
      &LegacyStorage::open(&dirs.storage),
      &dirs.settings,
      &dirs.data,
      &MemoryStore::default(),
      0,
    );
    let store = Store::for_path(&file);
    store.write_final(&outcome.months.to_json()).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), newer);
  }

  #[test]
  fn newer_listening_statistics_survive_the_choice() {
    for choice in [ImportChoice::Fresh, ImportChoice::Riff] {
      let dirs = dirs("{}");
      let file = dirs.data.with_file_name(listen_stats::FILE_NAME);
      let newer = r#"{"version":2,"tracks":{}}"#;
      fs::write(&file, newer).unwrap();
      let outcome = run_choice(
        choice,
        &LegacyStorage::open(&dirs.storage),
        &dirs.settings,
        &dirs.data,
        &MemoryStore::default(),
        0,
      );
      let store = Store::for_path(&file);
      store
        .write(store.generation(), &outcome.stats.to_json())
        .unwrap();
      store.write_final(&outcome.stats.to_json()).unwrap();
      assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    }
  }

  #[test]
  fn the_same_messages_write_without_a_waiting_screen() {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    let effects = app.update(Message::SetThemeMode(crate::settings::ThemeMode::Light));
    assert_eq!(writes_of(&effects), 1, "{effects:?}");
    let effects = app.update(Message::Player(crate::ui::PlayerMessage::ToggleMute));
    assert_eq!(writes_of(&effects), 1, "{effects:?}");
    let effects = app.update(Message::Ui(UiMessage::SaveDue(app.data_generation)));
    assert_eq!(writes_of(&effects), 1, "{effects:?}");
  }

  #[test]
  fn the_filter_keeps_the_other_effects_in_order() {
    let app = waiting_app();
    let kept = app.suspend_writes(vec![
      Effect::QueryScale,
      Effect::ScheduleSave(3),
      Effect::UpdateYtDlp,
    ]);
    assert_eq!(kept, vec![Effect::QueryScale, Effect::UpdateYtDlp]);
  }

  #[test]
  fn closing_without_a_choice_writes_only_the_window_state() {
    let mut app = waiting_app();
    let effects = app.update(Message::CloseStateKnown {
      is_maximized: false,
      is_full_screen: false,
    });
    let [Effect::SaveWindowAndExit(_, data)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    assert!(data.is_none());
  }

  #[test]
  fn without_a_waiting_screen_the_data_is_written_on_exit() {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    let effects = app.update(Message::CloseStateKnown {
      is_maximized: false,
      is_full_screen: false,
    });
    let [Effect::SaveWindowAndExit(_, data)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    assert!(data.is_some());
  }

  #[test]
  fn the_window_opening_waits_for_the_choice() {
    let mut app = waiting_app();
    let effects = open(&mut app);
    assert_eq!(effects[0], Effect::QueryScale);
    assert!(!effects.contains(&Effect::UpdateYtDlp));
    // Only one local core read remains (tools status, no network).
    assert!(effects.iter().all(|effect| match effect {
      Effect::CoreJson { path, .. } => *path == "/api/tools-status",
      other => !matches!(other, Effect::LoadLanguage(_) | Effect::AudioMix(..)),
    }));
    assert!(!app.ui.home.started);
  }

  #[test]
  fn while_waiting_no_image_is_wanted_and_after_the_choice_they_are() {
    let dirs = dirs(
      r#"{"devsize_favorites": "[{\"id\":\"a\",\"title\":\"A\",\"thumbnail\":\"https://i.ytimg.com/vi/a/hq.jpg\"}]"}"#,
    );
    let startup = startup_state(
      &dirs.settings,
      &dirs.data,
      LegacyStorage::open(&dirs.storage),
      0,
    );
    let mut app = App::new(
      PersistedWindowState::default(),
      startup.settings,
      I18n::default(),
    )
    .with_data(startup.data)
    .with_import(startup.pending);
    app.screen = crate::screens::Screen::Liked;
    open(&mut app);
    assert!(app.import_waiting());
    assert!(
      app.wanted_images().is_empty(),
      "no image before the choice: {:?}",
      app.wanted_images()
    );
    let done = outcome_of(&app, ImportChoice::Riff, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(!app.wanted_images().is_empty());
  }

  #[test]
  fn the_proxy_of_the_old_riff_is_in_use_at_once_and_kept_until_a_restart_if_started_over() {
    let mut old: Value = serde_json::from_str(STORAGE).unwrap();
    old["riff_proxy_enabled"] = json!("true");
    old["riff_proxy_active_id"] = json!("http://p:1");
    for (choice, restart) in [(ImportChoice::Riff, false), (ImportChoice::Fresh, true)] {
      let dirs = dirs(&old.to_string());
      let startup = startup_state(
        &dirs.settings,
        &dirs.data,
        LegacyStorage::open(&dirs.storage),
        0,
      );
      let mut app = App::new(
        PersistedWindowState::default(),
        startup.settings,
        I18n::default(),
      )
      .with_data(startup.data)
      .with_import(startup.pending);
      // As `Program::boot` does, before the choice.
      let at_launch = app.settings.proxy_wanted().map(str::to_string);
      assert_eq!(at_launch.as_deref(), Some("http://p:1"));
      app.ui.manage.storage.proxy_at_launch = at_launch;
      open(&mut app);
      self::choose(&mut app, choice);
      let done = outcome_of(&app, choice, &MemoryStore::default());
      let effects = app.update(Message::Import(ImportMessage::Done(Box::new(done))));
      let checked = effects.iter().any(|effect| {
        matches!(
          effect,
          Effect::CoreJson {
            path: "/api/proxy-check",
            ..
          }
        )
      });
      assert!(checked, "{choice:?}: {effects:?}");
      let told = effects
        .iter()
        .any(|effect| matches!(effect, Effect::Toast(text, _) if text == "Restart Riff to apply"));
      assert_eq!(told, restart, "{choice:?}: {effects:?}");
    }
  }

  #[test]
  fn the_choice_starts_the_application_once() {
    let mut app = waiting_app();
    open(&mut app);
    let effects = choose(&mut app, ImportChoice::Fresh);
    let [Effect::ImportChoice(ImportChoice::Fresh, _)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    assert!(!done.unsaved);
    let effects = app.update(Message::Import(ImportMessage::Done(Box::new(done.clone()))));
    assert_eq!(
      effects
        .iter()
        .filter(|effect| **effect == Effect::UpdateYtDlp)
        .count(),
      1,
      "{effects:?}"
    );
    // The home starts: its first effect.
    assert!(effects.contains(&Effect::CheckNetwork), "{effects:?}");
    assert!(app.import.pending.is_none());
    let again = app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(!again.contains(&Effect::UpdateYtDlp));
  }

  #[test]
  fn a_choice_before_the_window_opens_defers_nothing() {
    let mut app = waiting_app();
    choose(&mut app, ImportChoice::Fresh);
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    let effects = app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(!effects.contains(&Effect::UpdateYtDlp));
    let effects = open(&mut app);
    assert!(effects.contains(&Effect::UpdateYtDlp));
  }

  #[test]
  fn a_second_click_during_the_work_does_nothing() {
    let mut app = waiting_app();
    assert_eq!(choose(&mut app, ImportChoice::Riff).len(), 1);
    assert!(choose(&mut app, ImportChoice::Fresh).is_empty());
    assert!(choose(&mut app, ImportChoice::Riff).is_empty());
  }

  #[test]
  fn nothing_to_choose_without_a_waiting_screen() {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    assert!(choose(&mut app, ImportChoice::Fresh).is_empty());
  }

  #[test]
  fn the_choice_effect_carries_the_storage_of_the_offer() {
    let mut app = waiting_app();
    let effects = choose(&mut app, ImportChoice::Riff);
    let [Effect::ImportChoice(_, storage)] = effects.as_slice() else {
      panic!("{effects:?}")
    };
    assert_eq!(**storage, app.import.pending.as_ref().unwrap().storage);
  }

  #[test]
  fn writes_flow_again_after_the_choice() {
    let mut app = waiting_app();
    choose(&mut app, ImportChoice::Fresh);
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    let effects = app.update(Message::SetThemeMode(crate::settings::ThemeMode::Light));
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::SaveSettings(_)))
    );
    let effects = app.update(Message::CloseStateKnown {
      is_maximized: false,
      is_full_screen: false,
    });
    assert!(matches!(
      effects.as_slice(),
      [Effect::SaveWindowAndExit(_, Some(_))]
    ));
  }

  #[test]
  fn start_fresh_replaces_the_state_and_shows_no_report() {
    let mut app = waiting_app();
    assert_eq!(app.data.favorites.len(), 2);
    choose(&mut app, ImportChoice::Fresh);
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    let effects = app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(app.data.favorites.is_empty());
    assert_eq!(app.settings.import_source, ImportSource::Fresh);
    assert!(app.ui.modal.is_none());
    assert!(effects.contains(&Effect::LoadLanguage("en".into())));
  }

  #[test]
  fn the_waiting_screen_and_the_report_window_build() {
    let mut app = waiting_app();
    drop(app.view());
    choose(&mut app, ImportChoice::Riff);
    drop(app.view());
    let done = outcome_of(&app, ImportChoice::Riff, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert!(matches!(app.ui.modal, Some(Modal::ImportReport(_))));
    drop(app.view());
  }
  #[test]
  fn the_import_keeps_the_state_and_opens_the_report() {
    let mut app = waiting_app();
    choose(&mut app, ImportChoice::Riff);
    let done = outcome_of(&app, ImportChoice::Riff, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert_eq!(app.data.favorites.len(), 2);
    let Some(Modal::ImportReport(report)) = &app.ui.modal else {
      panic!("{:?}", app.ui.modal)
    };
    assert!(report.imported.contains(&"riff_ui_lang".to_string()));
  }

  #[test]
  fn the_window_geometry_survives_the_choice() {
    let mut app = waiting_app();
    app.settings.screen = crate::screens::Screen::Library;
    choose(&mut app, ImportChoice::Fresh);
    let done = outcome_of(&app, ImportChoice::Fresh, &MemoryStore::default());
    app.update(Message::Import(ImportMessage::Done(Box::new(done))));
    assert_eq!(app.settings.screen, crate::screens::Screen::Library);
  }

  // Raccourcis.

  #[test]
  fn the_six_letters_and_the_other_keys_do_nothing_while_waiting() {
    use crate::lyrics::update::LyricsMessage;
    use crate::ui::PlayerMessage;
    let mut app = waiting_app();
    let shortcut = |message| Message::Shortcut(Box::new(message));
    for message in [
      shortcut(Message::Player(PlayerMessage::ToggleMute)),
      shortcut(Message::Player(PlayerMessage::ToggleShuffle)),
      shortcut(Message::Player(PlayerMessage::ToggleRepeat)),
      shortcut(Message::Ui(UiMessage::Side(crate::ui::SidePanel::Lyrics))),
      shortcut(Message::Lyrics(LyricsMessage::OpenTvk)),
      shortcut(Message::ToggleMiniMode),
      Message::Ui(UiMessage::FocusSearch),
      Message::Player(PlayerMessage::TogglePlay),
      Message::Player(PlayerMessage::Next),
      Message::Player(PlayerMessage::SeekBy(5.0)),
      Message::Player(PlayerMessage::VolumeBy(1.0)),
    ] {
      let before = format!(
        "{:?}",
        (app.data.muted, app.data.shuffle, app.settings.side_panel)
      );
      assert!(app.update(message.clone()).is_empty(), "{message:?}");
      let after = format!(
        "{:?}",
        (app.data.muted, app.data.shuffle, app.settings.side_panel)
      );
      assert_eq!(before, after, "{message:?}");
    }
    assert!(!app.lyrics.tvk_open);
  }

  // Report after a .rfacc account.

  #[test]
  fn an_account_import_opens_the_report_with_secrets_to_reenter() {
    use crate::manage::ManageMessage;
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    let account = json!({ "localStorage": {
      "riff_ui_lang": "ru",
      "riff_font": "VALEUR-FONT",
      "riff_lastfm_sk": "VALEUR-SECRET-2",
      "riff_cle_inconnue": "VALEUR-INCONNUE"
    }});
    app.update(Message::Manage(ManageMessage::AccountRead(Ok(Some(
      account,
    )))));
    let Some(Modal::ImportReport(report)) = &app.ui.modal else {
      panic!("{:?}", app.ui.modal)
    };
    assert!(report.imported.contains(&"riff_ui_lang".to_string()));
    assert_eq!(report.unknown, ["riff_cle_inconnue"]);
    assert_eq!(report.not_ported[0].key, "riff_font");
    assert!(
      report
        .secrets
        .iter()
        .all(|secret| secret.state == SecretState::ToReenter),
      "an account brings no token"
    );
    assert!(!format!("{report:?}").contains("VALEUR"));
  }
}
