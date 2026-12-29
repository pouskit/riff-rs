//! YouTube Music account, app side: sign-in, ratings sent on each click, liked songs and "Song mixes" read on demand,
//! Google Takeout files. The requests go through `account_worker`, the merge of the likes is
//! `UserData::apply_ytm_likes` (`library.rs`).
//!
//! Logs carry counts and states only: never a video id, a title or an account fingerprint.

use crate::account_worker::{AccountLikes, PageError, Verb};
use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::library::{self, YtmSnapshot};
use crate::listen_log::ImportFrom;
use crate::manage::{ManageMessage, Progress};
use crate::past_listens::{Mostly, Past, library_of};
use crate::prefs::FOR_YOU;
use crate::song_mixes::SONG_MIX_MIN;
use crate::ui::Modal;
use crate::user_data::{SongMixes, Track, YtmSyncState};
use crate::widgets::dialog::Dialog;
use crate::widgets::toast::ToastKind;
use riff_core::services::takeout::{Listened, MAX_SONGS};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// A list this long may be cut short: never trimmed.
const LARGE_LIST: usize = 4_900;
/// Songs of a Takeout history named together after the first request.
const BATCH_NAMES: usize = 500;
pub(crate) const BATCH_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);
/// Longest id kept from an answer.
const MAX_ID_BYTES: usize = 64;
/// Page of the WebView2 Runtime download (not verified: opened in the browser, never fetched by Riff).
pub const WEBVIEW2_URL: &str = "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

pub const RISK_TITLE: &str = "Connect your YouTube Music account?";
pub const RISK_BODY: &str = "YouTube's terms forbid automated access. Google could suspend your whole Google account, not only YouTube Music. Use a secondary account if you can.\n\nRiff opens YouTube Music out of sight when you like or dislike a song, sync, or refresh the home page, then closes it. Your likes and dislikes made in Riff are sent to this account.";
pub const RISK_ACCEPT: &str = "I understand, sign in";
pub const SIGN_IN_STATUS: &str =
  "Finish signing in, in the window that just opened. Links to other sites open in your browser.";
pub const SENT: &str =
  "Likes and dislikes made in Riff are sent to this account, one click at a time.";
pub const READ: &str =
  "Riff reads your likes on Sync now, and Song mixes when you refresh the home page.";
pub const TAKEOUT_HINT: &str =
  "Without an account: import the history or a playlist file of Google Takeout.";
pub const SYNCING: &str = "Reading your liked songs...";
pub const TAKEOUT_READING: &str = "Reading the file and looking up its songs...";
pub const HISTORY_UNREAD: &str =
  "Your listening history is still being read. Try again in a moment.";
const IMPORTING: &str = "Importing...";
pub const HISTORY_UNWRITTEN: &str =
  "Riff could not write your listening history. It was left as it was.";
const SIGNING_OUT: &str = "Deleting the session...";
const NOT_DELETED: &str =
  "The YouTube session could not be deleted from this PC. Riff will try again at the next launch.";
pub const LOGGED_OUT: &str =
  "Riff forgot this session. To end it at Google too: Google Account, Security, Your devices.";
pub const FORMER_SESSION: &str = "Riff no longer uses YouTube cookies: the saved session was deleted. Connect again in Settings, Integrations, YouTube Account.";
/// Set at launch, before the interface exists.
pub static FORMER_SESSION_REMOVED: AtomicBool = AtomicBool::new(false);
const SESSION_ENDED: &str =
  "Your YouTube session has ended. Sign in again in Settings, Integrations, YouTube Account.";
const SESSION_ENDED_LINE: &str = "Your YouTube session has ended. Sign in again.";
/// Least time between two messages about ratings that did not leave.
const RATING_TOAST_MS: i64 = 60_000;
const RATING_NOT_SENT: &str = "YouTube did not get your last rating. It is kept in Riff only.";

/// Status line of a failure.
#[must_use]
pub fn failure_line(error: &PageError) -> String {
  match error {
    PageError::RuntimeMissing => {
      "Microsoft Edge WebView2 Runtime is missing. Install it from Microsoft, or import a Google Takeout file."
        .to_string()
    }
    PageError::RuntimeTooOld => {
      "Update Microsoft Edge WebView2 Runtime, then try again.".to_string()
    }
    PageError::Environment(name) => format!(
      "The account is disabled: a WebView2 setting on this PC ({name}) could expose the session."
    ),
    PageError::SecondaryInstance => "The account is used by the main Riff window.".to_string(),
    PageError::Window(_) | PageError::WebView(_) => {
      "YouTube Music could not open. Your antivirus may be blocking Microsoft Edge WebView2."
        .to_string()
    }
    PageError::SignedOut => SESSION_ENDED_LINE.to_string(),
    PageError::Consent => "YouTube asks you a question first. Sign in again to answer it.".to_string(),
    PageError::SignInRefused => {
      "Google refused this sign-in. You can import a Google Takeout file instead.".to_string()
    }
    PageError::Refused => "YouTube refused the request. Riff waits an hour before the next one.".to_string(),
    PageError::Http(_) | PageError::TimedOut => {
      "YouTube Music did not answer. Try again later.".to_string()
    }
    PageError::Changed => "YouTube Music changed. An update of Riff is needed.".to_string(),
    PageError::Busy => "Too many requests are waiting.".to_string(),
    PageError::Closed | PageError::Superseded => String::new(),
  }
}

/// Song of an answer: bounded id, no marker taken from the outside.
fn track_of(item: &Value) -> Option<Track> {
  let mut track = Track::deserialize(item).ok()?;
  let id = track.id.as_deref()?;
  if id.is_empty() || id.len() > MAX_ID_BYTES {
    return None;
  }
  track.like_source = None;
  Some(track)
}

/// Songs of a Takeout file, named, waiting for the confirmation of the user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TakeoutSongs {
  pub tracks: Vec<Track>,
  /// Listens of the same songs; empty for a playlist.
  pub listened: Vec<Listened>,
  /// False if some songs could not be looked up.
  pub complete: bool,
}

/// Songs of a Takeout history still to name, after the first request.
#[derive(Debug, Clone)]
pub struct TakeoutRest {
  /// Number of the import: the answers of an older one are ignored.
  pub token: u64,
  pub waiting: Vec<Listened>,
  pub mostly: Mostly,
  /// A request came back short: no other after it.
  pub last: bool,
}

/// "N songs were unliked on YouTube." above the removal button.
#[must_use]
pub fn pending_line(i18n: &I18n, count: usize) -> String {
  songs(
    i18n,
    count,
    "1 song was unliked on YouTube.",
    "{count} songs were unliked on YouTube.",
  )
}

/// Label of the removal button.
#[must_use]
pub fn remove_label(i18n: &I18n, count: usize) -> String {
  songs(i18n, count, "Remove 1 song", "Remove {count} songs")
}

/// Like [`I18n::count`], with the thousands grouped: `1,234`.
pub(crate) fn songs(i18n: &I18n, count: usize, one: &str, many: &str) -> String {
  i18n
    .t(if count == 1 { one } else { many })
    .replace("{count}", &i18n.number(count as u64))
}

/// `Last synced HH:MM · N songs`, with the date if it is not today. `songs` is unknown after a restart.
#[must_use]
pub fn last_synced_line(
  i18n: &I18n,
  at_ms: i64,
  now_ms: i64,
  offset_minutes: i64,
  songs: Option<usize>,
) -> String {
  let minutes = (at_ms + offset_minutes * 60_000)
    .div_euclid(60_000)
    .rem_euclid(1440);
  let clock = format!("{:02}:{:02}", minutes / 60, minutes % 60);
  let day = library::local_day(at_ms, offset_minutes);
  let when = if day == library::local_day(now_ms, offset_minutes) {
    clock
  } else {
    format!("{day} {clock}")
  };
  let line = match songs {
    Some(count) => self::songs(
      i18n,
      count,
      "Last synced {when} · 1 song",
      "Last synced {when} · {count} songs",
    ),
    None => i18n.t("Last synced {when}"),
  };
  line.replace("{when}", &when)
}

impl App {
  /// The account is connected and its session is alive.
  #[must_use]
  pub(crate) fn ytm_ready(&self) -> bool {
    self.settings.ytm_account
      && self.data.ytm_sync.state == YtmSyncState::Ok
      && !self.ui.manage.youtube.signing_in
  }

  /// "Sign in": the risk first, nothing opens before it is accepted.
  pub(crate) fn ytm_ask_sign_in(&mut self) -> Vec<Effect> {
    if !cfg!(windows) || self.ui.manage.youtube.busy() {
      return Vec::new();
    }
    let dialog = Dialog {
      title: self.i18n.t(RISK_TITLE),
      body: self.i18n.t(RISK_BODY),
      cancel: self.i18n.t("Cancel"),
      confirm: Some(self.i18n.t(RISK_ACCEPT)),
    };
    let accept = Message::Manage(ManageMessage::YtmRiskAccepted);
    self.update(Message::OpenDialog(dialog, Some(Box::new(accept))))
  }

  pub(crate) fn ytm_risk_accepted(&mut self) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    if youtube.busy() {
      return Vec::new();
    }
    youtube.signing_in = true;
    youtube.sign_in_pending = true;
    youtube.webview_missing = false;
    youtube.progress = Progress::Done(SIGN_IN_STATUS.to_string());
    vec![Effect::YtmSignIn]
  }

  /// The sign-in window ended.
  pub(crate) fn ytm_sign_in_ended(&mut self, result: Result<(), PageError>) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    youtube.sign_in_pending = false;
    // Signed out meanwhile: the window may have stored the session after its deletion.
    if !std::mem::take(&mut youtube.signing_in) {
      return if result.is_ok() {
        youtube.forgetting = true;
        vec![Effect::YtmForget]
      } else {
        Vec::new()
      };
    }
    match result {
      Ok(()) => {
        youtube.progress = Progress::Idle;
        youtube.set_line(String::new(), false);
        self.settings.ytm_account = true;
        self.data.ytm_signed_in();
        let mut effects = self.save_settings();
        effects.push(self.data_changed());
        effects.extend(self.start_ytm_sync());
        effects
      }
      Err(error) => {
        youtube.webview_missing = error == PageError::RuntimeMissing;
        youtube.progress = if error == PageError::Closed {
          Progress::Done("Sign-in cancelled.".to_string())
        } else {
          Progress::Failed(failure_line(&error))
        };
        Vec::new()
      }
    }
  }

  /// "Sign out": the window and the hidden page close first, then the session goes. Likes and markers stay.
  pub(crate) fn ytm_sign_out(&mut self) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    youtube.signing_in = false;
    youtube.syncing = false;
    youtube.webview_missing = false;
    youtube.pending = 0;
    youtube.forgetting = true;
    youtube.set_line(String::new(), false);
    youtube.progress = Progress::Done(SIGNING_OUT.to_string());
    self.settings.ytm_account = false;
    self.data.ytm_sync.pending_removal.clear();
    let mut effects = vec![Effect::YtmSignInCancel, Effect::YtmForget];
    effects.extend(self.save_settings());
    effects.push(self.data_changed());
    effects
  }

  /// The session is deleted, or its files are held by another program: tried again at the next launch.
  pub(crate) fn ytm_forgotten(&mut self, deleted: bool) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    youtube.forgetting = false;
    if !deleted {
      youtube.progress = Progress::Failed(NOT_DELETED.to_string());
    } else if matches!(&youtube.progress, Progress::Done(text) if text == SIGNING_OUT) {
      youtube.progress = Progress::Done(LOGGED_OUT.to_string());
    }
    Vec::new()
  }

  /// A click on the heart or the thumb of one song: the only thing Riff writes on YouTube.
  pub(crate) fn ytm_rate(&mut self, track: &Track, verb: Verb) -> Vec<Effect> {
    if !self.ytm_ready() {
      return Vec::new();
    }
    let Some(video) = self.data.rated_video(track) else {
      return Vec::new();
    };
    self
      .data
      .ytm_rating_sent(&video, verb == Verb::Like, self.clock.ms());
    self.ui.manage.youtube.pending = self.data.ytm_sync.pending_removal.len();
    if self.ui.home.offline {
      self.data.ytm_rating_failed(&video);
      return self.rating_toast().into_iter().collect();
    }
    vec![Effect::YtmRate(video, verb)]
  }

  /// One message for the clicks that failed together.
  fn rating_toast(&mut self) -> Option<Effect> {
    let now = self.clock.ms();
    let last = std::mem::replace(&mut self.ui.manage.youtube.rating_toast_ms, now);
    if (0..RATING_TOAST_MS).contains(&(now - last)) {
      self.ui.manage.youtube.rating_toast_ms = last;
      return None;
    }
    Some(Effect::Toast(
      self.i18n.t(RATING_NOT_SENT),
      ToastKind::Error,
    ))
  }

  pub(crate) fn ytm_rated(
    &mut self,
    video: &str,
    verb: Verb,
    result: Result<(), PageError>,
  ) -> Vec<Effect> {
    match result {
      Ok(()) => {
        self.data.ytm_rating_confirmed(video, verb == Verb::Like);
        vec![self.data_changed()]
      }
      // The click that replaced this one has its own answer.
      Err(PageError::Superseded) => Vec::new(),
      Err(error) => {
        self.data.ytm_rating_failed(video);
        let mut effects = self.ytm_failed(&error);
        if error != PageError::Closed && effects.is_empty() {
          effects.extend(self.rating_toast());
        }
        effects.push(self.data_changed());
        effects
      }
    }
  }

  /// Status line, and the end of the session if that is the reason (said once).
  fn ytm_failed(&mut self, error: &PageError) -> Vec<Effect> {
    let line = failure_line(error);
    if line.is_empty() {
      return Vec::new();
    }
    self.ui.manage.youtube.set_line(line, true);
    if !matches!(error, PageError::SignedOut | PageError::Consent)
      || self.data.ytm_sync.state != YtmSyncState::Ok
    {
      return Vec::new();
    }
    self
      .data
      .ytm_sync_failed(self.clock.ms(), Some(YtmSyncState::Expired));
    vec![Effect::Toast(self.i18n.t(SESSION_ENDED), ToastKind::Error)]
  }

  /// "Sync now", and the end of a sign-in. Never by itself.
  pub(crate) fn start_ytm_sync(&mut self) -> Vec<Effect> {
    if !self.ytm_ready() || self.ui.manage.youtube.syncing {
      return Vec::new();
    }
    let youtube = &mut self.ui.manage.youtube;
    youtube.syncing = true;
    youtube.progress = Progress::Done(SYNCING.to_string());
    vec![Effect::YtmLikes]
  }

  pub(crate) fn ytm_likes_read(&mut self, result: Result<AccountLikes, PageError>) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    // Signed out while the list was read: it belongs to nobody.
    if !std::mem::take(&mut youtube.syncing) || !self.settings.ytm_account {
      return Vec::new();
    }
    youtube.progress = Progress::Idle;
    let likes = match result {
      Ok(likes) => likes,
      Err(error) => {
        self.data.ytm_sync_failed(self.clock.ms(), None);
        let mut effects = self.ytm_failed(&error);
        effects.push(self.data_changed());
        return effects;
      }
    };
    let snapshot = YtmSnapshot {
      items: likes.list.items.iter().filter_map(track_of).collect(),
      complete: likes.list.complete,
      account: likes.account,
    };
    let now = self.clock.moment();
    let before = self.backup_before_import();
    let applied = self.data.apply_ytm_likes(&snapshot, now.ms);
    tracing::info!(
      added = applied.added,
      removed = applied.removed,
      pending = applied.pending,
      total = applied.total,
      complete = snapshot.complete,
      account_changed = applied.account_changed,
      "YouTube Music likes read"
    );
    let line = if snapshot.items.is_empty() {
      "No liked songs on YouTube Music yet.".to_string()
    } else if !snapshot.complete && applied.total >= LARGE_LIST {
      self
        .i18n
        .t("Read {count} liked songs. Very large libraries are only added to, never trimmed.")
        .replace("{count}", &self.i18n.number(applied.total as u64))
    } else {
      last_synced_line(
        &self.i18n,
        now.ms,
        now.ms,
        i64::from(now.offset_minutes),
        Some(applied.total),
      )
    };
    let youtube = &mut self.ui.manage.youtube;
    youtube.set_line(line, false);
    youtube.pending = self.data.ytm_sync.pending_removal.len();
    let mut effects = vec![self.data_changed()];
    // A sync that only dates itself must not push out the other forced copies.
    if applied.added > 0 || applied.removed > 0 {
      effects.insert(0, before);
    }
    if applied.added > 0 {
      let text = songs(
        &self.i18n,
        applied.added,
        "Added 1 song from YouTube Music to your liked songs.",
        "Added {count} songs from YouTube Music to your liked songs.",
      );
      effects.push(Effect::Toast(text, ToastKind::Success));
    }
    effects
  }

  /// "Song mixes" of the account, on refresh only. False: the local row is built as usual.
  pub(crate) fn ytm_song_mixes(&mut self) -> Option<Effect> {
    let home = &self.ui.home;
    if !self.home_section_shown(FOR_YOU) || home.songs_busy || home.offline || !self.ytm_ready() {
      return None;
    }
    self.ui.home.songs_busy = true;
    self.ui.home.songs_token += 1;
    Some(Effect::YtmSongMixes(self.ui.home.songs_token))
  }

  /// Too few songs, or a failure: the local row takes over.
  pub(crate) fn ytm_mixes_read(
    &mut self,
    token: u64,
    result: Result<Vec<Value>, PageError>,
  ) -> Vec<Effect> {
    if token != self.ui.home.songs_token || !self.ui.home.songs_busy {
      return Vec::new();
    }
    let (items, mut effects) = match result {
      Ok(items) => (items, Vec::new()),
      Err(error) => (Vec::new(), self.ytm_failed(&error)),
    };
    let tracks: Vec<Track> = items
      .iter()
      .filter_map(track_of)
      .filter(|track| !self.data.is_blocked(track))
      .collect();
    if tracks.len() < SONG_MIX_MIN {
      self.ui.home.songs_busy = false;
      let local = self.generate_song_mixes(true);
      // No seed: nothing will come for a "Radio" still waiting.
      self.ui.home.radio_wanted &= !local.is_empty();
      effects.extend(local);
      return effects;
    }
    let refresh = self
      .data
      .song_mixes
      .as_ref()
      .map_or(0, |mixes| mixes.refresh.saturating_add(1));
    let mixes = SongMixes {
      day: Some(self.today()),
      source: Some("account".to_string()),
      refresh,
      tracks,
      ..SongMixes::default()
    };
    effects.extend(
      self.update(Message::Ui(crate::ui::UiMessage::SongMixesReady {
        token,
        mixes: Box::new(mixes),
      })),
    );
    effects
  }

  /// Status line from the persisted state, until a read gives a fresher one.
  pub(crate) fn ytm_refresh_line(&mut self) {
    if !self.ui.manage.youtube.line.is_empty() || !self.settings.ytm_account {
      return;
    }
    let now = self.clock.moment();
    let sync = &self.data.ytm_sync;
    let (line, failed) = match sync.state {
      YtmSyncState::Expired | YtmSyncState::Restricted => (SESSION_ENDED_LINE.to_string(), true),
      YtmSyncState::Ok if sync.last_ok_ms > 0 => (
        last_synced_line(
          &self.i18n,
          sync.last_ok_ms,
          now.ms,
          i64::from(now.offset_minutes),
          None,
        ),
        false,
      ),
      YtmSyncState::Ok => return,
    };
    self.ui.manage.youtube.set_line(line, failed);
    self.ui.manage.youtube.pending = self.data.ytm_sync.pending_removal.len();
  }

  /// "Remove N songs".
  pub(crate) fn ytm_remove_pending(&mut self) -> Vec<Effect> {
    let removed = self.data.remove_pending_ytm_likes();
    self.ui.manage.youtube.pending = 0;
    let text = self.i18n.count(
      removed,
      "Removed 1 song from your liked songs.",
      "Removed {count} songs from your liked songs.",
    );
    vec![self.data_changed(), Effect::Toast(text, ToastKind::Info)]
  }

  pub(crate) fn takeout_pick(&mut self) -> Vec<Effect> {
    if self.ui.manage.youtube.takeout_busy {
      return Vec::new();
    }
    self.ui.manage.youtube.takeout_busy = true;
    self.ui.manage.youtube.progress = Progress::Done(TAKEOUT_READING.to_string());
    vec![Effect::PickTakeout]
  }

  /// `None`: no file chosen.
  pub(crate) fn takeout_read(
    &mut self,
    result: Option<Result<TakeoutSongs, String>>,
  ) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    youtube.takeout_busy = false;
    youtube.progress = Progress::Idle;
    let songs = match result {
      None => return Vec::new(),
      Some(Err(error)) => {
        youtube.progress = Progress::Failed(error);
        return Vec::new();
      }
      Some(Ok(songs)) if songs.tracks.is_empty() => {
        youtube.progress =
          Progress::Failed("No song of this file could be found on YouTube Music.".to_string());
        return Vec::new();
      }
      Some(Ok(songs)) => songs,
    };
    let count = songs.tracks.len();
    let history = !songs.listened.is_empty();
    let rest = songs.listened.len().saturating_sub(MAX_SONGS);
    let key = match (songs.listened.is_empty(), count == 1) {
      (true, true) => "Riff adds 1 song to your liked songs. Nothing is sent to YouTube.",
      (true, false) => "Riff adds {count} songs to your liked songs. Nothing is sent to YouTube.",
      (false, true) => "Riff adds 1 song to your history. Nothing is sent to YouTube.",
      (false, false) => "Riff adds {count} songs to your history. Nothing is sent to YouTube.",
    };
    let key = match (rest > 0, count == 1) {
      (false, _) => key,
      (true, true) => {
        "Riff adds 1 song to your history. Up to {rest} more are then sent to YouTube Music to be named, a few at a time."
      }
      (true, false) => {
        "Riff adds {count} songs to your history. Up to {rest} more are then sent to YouTube Music to be named, a few at a time."
      }
    };
    let mut body = self
      .i18n
      .t(key)
      .replace("{count}", &self.i18n.number(count as u64))
      .replace("{rest}", &self.i18n.number(rest as u64));
    if !songs.complete {
      body.push(' ');
      body.push_str(
        &self
          .i18n
          .t("Some songs of the file could not be looked up."),
      );
    }
    let youtube = &mut self.ui.manage.youtube;
    youtube.takeout = Some(Box::new(songs));
    // A history does not tell where it was heard: the confirmation asks.
    if history {
      youtube.takeout_body = body;
      return self.open_modal(Modal::ListenDevice);
    }
    let dialog = Dialog {
      title: self.i18n.t("Import from Google Takeout?"),
      body,
      cancel: self.i18n.t("Cancel"),
      confirm: Some(self.i18n.t("Import")),
    };
    let accept = Message::Manage(ManageMessage::TakeoutApply);
    self.update(Message::OpenDialog(dialog, Some(Box::new(accept))))
  }

  pub(crate) fn takeout_apply(&mut self, mostly: Mostly) -> Vec<Effect> {
    let Some(songs) = self.ui.manage.youtube.takeout.take() else {
      return Vec::new();
    };
    let dated = songs.listened.iter().any(|song| !song.times.is_empty());
    if dated && self.journal.read_log().is_none() {
      self.ui.manage.youtube.progress = Progress::Failed(HISTORY_UNREAD.to_string());
      return Vec::new();
    }
    let songs = *songs;
    let before = self.backup_before_import();
    let count = if songs.listened.is_empty() {
      // Each one goes on top: the last first, to keep the order of the file. Never sent to YouTube.
      let tracks: Vec<Track> = songs.tracks.iter().rev().cloned().collect();
      self.data.add_favorites(&tracks, self.clock.ms())
    } else {
      self.data.import_history(&songs.tracks, &songs.listened);
      let platform = self.data.platform.clone();
      self
        .stats
        .import_listens(&songs.tracks, &songs.listened, &platform);
      songs.tracks.len()
    };
    if dated {
      let mut effects = vec![before, self.data_changed(), self.stats_write()];
      effects.extend(self.takeout_log(songs, mostly));
      return effects;
    }
    let text = self::songs(
      &self.i18n,
      count,
      "Imported 1 song from Google Takeout.",
      "Imported {count} songs from Google Takeout.",
    );
    let mut effects = vec![
      before,
      self.data_changed(),
      Effect::Toast(text, ToastKind::Success),
    ];
    effects.push(self.stats_write());
    effects
  }

  /// The dates of the history enter the listening log; the songs past the first request wait for their names.
  fn takeout_log(&mut self, songs: TakeoutSongs, mostly: Mostly) -> Option<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    youtube.takeout_token += 1;
    youtube.takeout_rest = Some(Box::new(TakeoutRest {
      token: youtube.takeout_token,
      waiting: songs.listened.iter().skip(MAX_SONGS).cloned().collect(),
      mostly,
      last: false,
    }));
    let past = Past::Takeout {
      tracks: songs.tracks,
      listened: Arc::new(songs.listened),
      mostly,
      library: library_of(&self.data),
    };
    let effect = self.import_past(ImportFrom::Takeout, past)?;
    let youtube = &mut self.ui.manage.youtube;
    youtube.takeout_busy = true;
    youtube.progress = Progress::Done(IMPORTING.to_string());
    Some(effect)
  }

  fn takeout_rest(&mut self, token: u64) -> Option<&mut TakeoutRest> {
    self
      .ui
      .manage
      .youtube
      .takeout_rest
      .as_deref_mut()
      .filter(|rest| rest.token == token)
  }

  /// The first import is in the log: what it could not name is asked next.
  pub(crate) fn takeout_first_logged(&mut self, unnamed: &[String]) -> Vec<Effect> {
    let Some(rest) = self.ui.manage.youtube.takeout_rest.as_mut() else {
      return Vec::new();
    };
    let unnamed: HashSet<&str> = unnamed.iter().map(String::as_str).collect();
    rest
      .waiting
      .retain(|song| unnamed.contains(song.id.as_str()));
    let token = rest.token;
    self.takeout_next(token)
  }

  /// Asks the next names. Never while listening is private or offline: importing the file again takes them up.
  pub(crate) fn takeout_next(&mut self, token: u64) -> Vec<Effect> {
    let quiet = self.private() || self.ui.home.offline;
    let Some(rest) = self.takeout_rest(token) else {
      return Vec::new();
    };
    if quiet || rest.waiting.is_empty() {
      self.ui.manage.youtube.takeout_rest = None;
      return Vec::new();
    }
    let ids = rest
      .waiting
      .iter()
      .take(BATCH_NAMES)
      .map(|song| song.id.clone());
    vec![Effect::NameTakeout(token, ids.collect())]
  }

  /// Names of one request, and whether all of them could be looked up. `None`: refused or failed.
  pub(crate) fn takeout_named(
    &mut self,
    token: u64,
    named: Option<(Vec<Track>, bool)>,
  ) -> Vec<Effect> {
    let Some(rest) = self.takeout_rest(token) else {
      return Vec::new();
    };
    let Some((tracks, complete)) = named else {
      self.ui.manage.youtube.takeout_rest = None;
      return Vec::new();
    };
    let asked = rest.waiting.len().min(BATCH_NAMES);
    let listened: Vec<Listened> = rest.waiting.drain(..asked).collect();
    rest.last |= !complete;
    let mostly = rest.mostly;
    if tracks.is_empty() {
      return self.takeout_later(token);
    }
    self.data.import_history(&tracks, &listened);
    let platform = self.data.platform.clone();
    self.stats.import_listens(&tracks, &listened, &platform);
    let mut effects = vec![self.data_changed(), self.stats_write()];
    let past = Past::Takeout {
      tracks,
      listened: Arc::new(listened),
      mostly,
      library: library_of(&self.data),
    };
    effects.extend(self.import_past(ImportFrom::TakeoutRest(token), past));
    effects
  }

  /// The next request in a minute, if any is left to make.
  pub(crate) fn takeout_later(&mut self, token: u64) -> Vec<Effect> {
    let Some(rest) = self.takeout_rest(token) else {
      return Vec::new();
    };
    if rest.last || rest.waiting.is_empty() {
      self.ui.manage.youtube.takeout_rest = None;
      return Vec::new();
    }
    vec![Effect::TakeoutPause(token)]
  }
}

#[cfg(test)]
#[path = "ytm_sync_tests.rs"]
mod tests;
