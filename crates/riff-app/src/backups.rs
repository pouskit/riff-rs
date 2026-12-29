//! Library copies seen from the app: what goes into one, restoring it without a restart, and the labels of the list.
//! The format and the retention are in `riff_core::backup`.

use crate::app::{App, Effect};
use crate::i18n::I18n;
use crate::listen_log::{self, ListenLog, Parsed};
use crate::listen_months::{self, ListenMonths};
use crate::listen_stats::{self, ListenStats};
use crate::settings::NativeSettings;
use crate::taste;
use crate::user_data::UserData;
use crate::widgets::toast::ToastKind;
use jiff::ZonedDateTime;
use jiff::civil::{Date, DateTime};
use riff_core::backup::{self, Daily, Entry, Files, ReadError, Reason};
use riff_core::persist::{self, CURRENT_VERSION, Store, parse_object};
use serde_json::{Map, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The daily copy of this session.
pub(crate) static DAILY: Daily = Daily::new();

#[derive(Debug, Clone, Default)]
pub struct BackupsUi {
  /// Newest first. `None`: not read yet.
  pub list: Option<Vec<Entry>>,
  pub restoring: bool,
}

/// State held in memory, as it would be written.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
  pub data: UserData,
  pub settings: NativeSettings,
  pub stats: ListenStats,
  pub months: ListenMonths,
  /// `None` until read: the file says it then.
  pub log: Option<Arc<ListenLog>>,
  /// The same.
  pub taste: Option<taste::Saved>,
}

/// `files` with those that only the disk holds: the archive of the listening log, the log and the taste not read
/// yet.
fn with_log(dir: &Path, mut files: Files) -> Files {
  for name in [backup::TASTE, backup::LOG, backup::LOG_ARCHIVE] {
    if files.iter().any(|(held, _)| *held == name) {
      continue;
    }
    if let persist::Read::Bytes(bytes) = persist::read(&dir.join(name), persist::MAX_FILE_BYTES) {
      files.push((name, bytes));
    }
  }
  files
}

impl Snapshot {
  /// The files of a copy, as the app writes them.
  #[must_use]
  pub fn files(&self) -> Files {
    let mut files = Files::new();
    if let Ok(data) = serde_json::to_vec(&self.data) {
      files.push((backup::USER_DATA, data));
    }
    if let Ok(settings) = serde_json::to_string_pretty(&self.settings) {
      files.push((backup::SETTINGS, settings.into_bytes()));
    }
    files.push((backup::STATS, self.stats.to_json()));
    files.push((backup::MONTHS, self.months.to_json()));
    if let Some(taste) = &self.taste {
      files.push((backup::TASTE, taste.to_json()));
    }
    if let Some(log) = &self.log {
      files.push((backup::LOG, log.to_json()));
    }
    files
  }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RestoreJob {
  pub dir: PathBuf,
  pub name: String,
  pub current: Snapshot,
}

/// Content of a copy, parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct Restored {
  pub data: UserData,
  pub settings: Option<NativeSettings>,
  pub stats: Option<ListenStats>,
  pub months: Option<ListenMonths>,
  /// `None`: the copy has no log, the current one stays.
  pub log: Option<ListenLog>,
  pub archive: Option<Vec<u8>>,
  /// `None`: not in the copy, or unreadable, which keeps nothing else from coming back.
  pub taste: Option<taste::Saved>,
}

pub const UNREADABLE: &str = "This backup can't be read";
pub const NEWER: &str = "This backup was made by a newer version of Riff";
pub const FAILED: &str = "Couldn't restore this backup";

pub const RESTORED: &str = "Backup restored";

#[must_use]
pub fn data_dir() -> PathBuf {
  riff_core::paths::resolve_data_dir()
}

fn made(result: io::Result<Option<String>>) -> bool {
  result
    .inspect_err(|err| tracing::warn!(error = %err, "writing a backup"))
    .is_ok_and(|name| name.is_some())
}

/// The daily copy of what is on disk, then the save. True if a copy was made.
pub fn write_user_data(data: &UserData, path: &Path, generation: u64, daily: &Daily) -> bool {
  let copied = path
    .parent()
    .filter(|_| !Store::for_path(path).is_locked())
    .is_some_and(|dir| made(daily.run(dir, &ZonedDateTime::now())));
  if let Err(err) = data.save_with_generation(path, generation) {
    tracing::warn!(error = %err, "writing user-data.json");
  }
  copied
}

/// Forced copy of the state an import is about to change. True if a copy was made.
pub fn copy_before_import(dir: &Path, current: &Snapshot) -> bool {
  made(backup::create(
    dir,
    Reason::Import,
    with_log(dir, current.files()),
    &ZonedDateTime::now(),
  ))
}

/// A log file of a copy, readable by this version.
fn log_file<'a>(
  files: &'a Files,
  name: &str,
) -> Result<Option<(&'a [u8], ListenLog)>, &'static str> {
  let Some((_, bytes)) = files.iter().find(|(file, _)| *file == name) else {
    return Ok(None);
  };
  match listen_log::parse(bytes) {
    Some(Parsed::Log(log)) => Ok(Some((bytes, log))),
    Some(Parsed::Newer) => Err(NEWER),
    None => Err(UNREADABLE),
  }
}

/// A file of a copy as an object this version can read.
fn object(
  files: &Files,
  name: &str,
  current: u64,
) -> Result<Option<Map<String, Value>>, &'static str> {
  let Some((_, bytes)) = files.iter().find(|(file, _)| *file == name) else {
    return Ok(None);
  };
  let map = parse_object(bytes).ok_or(UNREADABLE)?;
  match map.get("version").and_then(Value::as_u64) {
    Some(version) if version > current => Err(NEWER),
    _ => Ok(Some(map)),
  }
}

impl Restored {
  fn parse(files: &Files) -> Result<Self, &'static str> {
    Ok(Self {
      data: UserData::from_backup(
        object(files, backup::USER_DATA, CURRENT_VERSION)?.ok_or(UNREADABLE)?,
      ),
      settings: object(files, backup::SETTINGS, CURRENT_VERSION)?.map(NativeSettings::from_backup),
      stats: object(files, backup::STATS, listen_stats::VERSION)?
        .map(|map| ListenStats::from_map(&map)),
      months: object(files, backup::MONTHS, listen_months::VERSION)?
        .map(|map| ListenMonths::from_map(&map)),
      log: log_file(files, backup::LOG)?.map(|(_, log)| log),
      archive: log_file(files, backup::LOG_ARCHIVE)?.map(|(bytes, _)| bytes.to_vec()),
      taste: object(files, backup::TASTE, taste::VERSION)
        .ok()
        .flatten()
        .map(|map| taste::Saved::from_map(&map)),
    })
  }
}

/// Reads the chosen copy, then saves and copies the current state. The chosen one is read first: the new copy may
/// make it expire.
///
/// # Errors
/// Message to show; nothing changed.
pub fn restore(job: &RestoreJob) -> Result<Restored, &'static str> {
  let files = backup::read(&job.dir, &job.name).map_err(|err| match err {
    ReadError::Newer => NEWER,
    ReadError::Damaged => UNREADABLE,
  })?;
  let restored = Restored::parse(&files)?;
  let data = job.dir.join(backup::USER_DATA);
  let settings = job.dir.join(backup::SETTINGS);
  if [&data, &settings]
    .iter()
    .any(|path| Store::for_path(path).is_locked())
  {
    return Err(crate::app::DATA_LOCKED);
  }
  let failed = |err: io::Error| {
    tracing::warn!(error = %err, "restoring a backup");
    FAILED
  };
  let current = &job.current;
  let stats = Store::for_path(&job.dir.join(backup::STATS));
  let months = Store::for_path(&job.dir.join(backup::MONTHS));
  current
    .data
    .save(&data)
    .and_then(|()| current.settings.save(&settings))
    .and_then(|()| stats.write(stats.generation(), &current.stats.to_json()))
    .and_then(|_| months.write(months.generation(), &current.months.to_json()))
    .map_err(failed)?;
  backup::create(
    &job.dir,
    Reason::Restore,
    with_log(&job.dir, current.files()),
    &ZonedDateTime::now(),
  )
  .map_err(failed)?;
  Ok(restored)
}

/// "Today, 20:15", "Yesterday, 20:15", otherwise the date as the app writes it.
#[must_use]
pub fn date_label(i18n: &I18n, at: DateTime, today: Date) -> String {
  let time = format!("{:02}:{:02}", at.hour(), at.minute());
  let day = if at.date() == today {
    "Today, {time}"
  } else if today.yesterday().is_ok_and(|day| day == at.date()) {
    "Yesterday, {time}"
  } else {
    return format!("{}, {time}", at.date());
  };
  i18n.t(day).replace("{time}", &time)
}

#[must_use]
pub fn counts_label(i18n: &I18n, likes: u64, playlists: u64) -> String {
  let counted = |count: u64, one: &str, many: &str| {
    i18n
      .t(if count == 1 { one } else { many })
      .replace("{count}", &count.to_string())
  };
  format!(
    "{}, {}",
    counted(likes, "1 like", "{count} likes"),
    counted(playlists, "1 playlist", "{count} playlists")
  )
}

impl App {
  pub(crate) fn snapshot(&self) -> Snapshot {
    Snapshot {
      data: self.data.clone(),
      settings: self.settings.clone(),
      stats: self.stats.clone(),
      months: self.months.clone(),
      log: self.journal.read_log(),
      taste: self.taste.saved(),
    }
  }

  /// To take before the import changes anything.
  pub(crate) fn backup_before_import(&self) -> Effect {
    Effect::BackupLibrary(Box::new(self.snapshot()))
  }

  pub(crate) fn restore_backup(&mut self, name: String) -> Vec<Effect> {
    if let Some(blocked) = self.jam_unavailable() {
      return blocked;
    }
    if std::mem::replace(&mut self.ui.manage.backups.restoring, true) {
      return Vec::new();
    }
    vec![Effect::RestoreBackup(Box::new(RestoreJob {
      dir: data_dir(),
      name,
      current: self.snapshot(),
    }))]
  }

  /// Puts the content of the copy in place, like an imported account; what belongs to this PC stays.
  pub(crate) fn backup_restored(
    &mut self,
    result: Result<Box<Restored>, &'static str>,
  ) -> Vec<Effect> {
    self.ui.manage.backups.restoring = false;
    let mut effects = vec![Effect::ListBackups];
    let restored = match result {
      Ok(restored) => *restored,
      Err(error) => {
        effects.push(Effect::Toast(error.to_string(), ToastKind::Error));
        return effects;
      }
    };
    // Joined while the copy was being read.
    if let Some(blocked) = self.jam_unavailable() {
      effects.extend(blocked);
      return effects;
    }
    if let Some(mut settings) = restored.settings {
      let kept = &self.settings;
      settings.screen = kept.screen;
      settings.settings_cat.clone_from(&kept.settings_cat);
      settings.adv_open = kept.adv_open;
      settings.ytm_account = kept.ytm_account;
      settings.ytm_daily = kept.ytm_daily;
      settings.private_listening = kept.private_listening;
      settings.proxy_list.clone_from(&kept.proxy_list);
      settings.proxy_enabled = kept.proxy_enabled;
      settings.proxy_active.clone_from(&kept.proxy_active);
      let device = &mut settings.sound.output_device;
      device.clone_from(&kept.sound.output_device);
      // A relay address with a password is in no copy.
      if kept.jam_relay.contains('@') {
        settings.jam_relay.clone_from(&kept.jam_relay);
      }
      if kept.jam_rendezvous.contains('@') {
        settings.jam_rendezvous.clone_from(&kept.jam_rendezvous);
      }
      self.settings = settings;
      crate::motion::apply_settings(self.settings.reduce_motion, self.settings.perf_mode);
    }
    let mut data = restored.data;
    data.ytm_sync = std::mem::take(&mut self.data.ytm_sync);
    // A copy made before a list was kept offline must not erase its music.
    for scope in std::mem::take(&mut self.data.offline_lists) {
      if !data.offline_lists.contains(&scope) {
        data.offline_lists.push(scope);
      }
    }
    self.data = data;
    if let Some(stats) = restored.stats {
      self.stats = stats;
    }
    if let Some(months) = restored.months {
      self.months = months;
    }
    if let Some(log) = restored.log {
      effects.push(self.restore_listen_log(log, restored.archive));
    }
    if let Some(taste) = restored.taste {
      self.taste_restored(taste);
    }
    self.taste_replaced();
    // The statistics it would give back were replaced.
    if let Some(listen) = &mut self.listen {
      listen.stat_before = None;
      listen.month = None;
    }
    // It points into the history that was replaced.
    self.history_added = None;
    self.data_replaced();
    effects.extend([
      self.data_changed(),
      Effect::SaveSettings(Box::new(self.settings.clone())),
      self.stats_write(),
      self.months_write(),
      self.main_level_effect(),
    ]);
    effects.extend(self.replaced_sound());
    if self.i18n.lang() != self.settings.ui_lang {
      effects.push(Effect::LoadLanguage(self.settings.ui_lang.clone()));
    }
    effects.push(Effect::Toast(RESTORED.to_string(), ToastKind::Success));
    effects
  }
}

#[cfg(test)]
#[path = "backups_tests.rs"]
mod tests;
