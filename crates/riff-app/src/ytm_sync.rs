//! YouTube Music liked songs sync, app side: reads the reply of `/api/ytm-likes`, writes the status texts and
//! drives sign-in, sync and sign-out. The merge itself is `UserData::apply_ytm_likes` (`library.rs`).
//!
//! Logs carry counts and states only: never a cookie, a video id, a title or an account fingerprint.

use crate::app::{App, Effect};
use crate::library::{self, YtmSnapshot};
use crate::manage::Progress;
use crate::ui::ReplyTag;
use crate::user_data::{Track, YtmSyncState};
use crate::widgets::toast::ToastKind;
use riff_core::services::ytdlp::YtSession;
use riff_core::util::now_millis;
use serde::Deserialize;
use serde_json::{Value, json};

/// Most songs read from one reply (the route stops at the same bound).
const MAX_ITEMS: usize = 10_000;
/// A list this long may be cut short by YouTube itself: never trimmed.
const LARGE_LIST: usize = 4_900;
/// Longest id kept from a reply.
const MAX_ID_BYTES: usize = 64;
/// A launch sync is skipped if the last success is more recent than this.
const RECENT_SUCCESS_MS: i64 = 30 * 60_000;
/// Page of the WebView2 Runtime download (not verified: opened in the browser, never fetched by Riff).
pub const WEBVIEW2_URL: &str = "https://developer.microsoft.com/en-us/microsoft-edge/webview2/";

pub const SIGN_IN_STATUS: &str =
  "Finish signing in, in the window that just opened. Links to other sites open in your browser.";
pub const SYNCING: &str = "Syncing liked songs...";
pub const LOGGED_OUT: &str = "Corrode music forgot this session. To end it at Google too: Google Account, Security, Your devices.";
pub const SESSION_ENDED: &str =
  "Your YouTube session has ended. Sign in again in Settings, Integrations, YouTube Account.";
const SESSION_ENDED_LINE: &str = "Your YouTube session has ended. Sign in again.";
const SESSION_UNREADABLE_LINE: &str =
  "Your YouTube session can't be read on this PC. Sign in again.";
const SAVE_FAILED: &str = "Could not save the YouTube session. Free some disk space.";

/// Why a read of the liked songs failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YtmFailure {
  NoSession,
  SessionExpired,
  /// Local clock minus server clock, in minutes.
  ClockSkew(i64),
  AccountRestricted,
  Format,
  RateLimited,
  Http,
  Network,
}

impl YtmFailure {
  /// Session state this failure makes permanent until the next sign-in.
  #[must_use]
  pub const fn state(&self) -> Option<YtmSyncState> {
    match self {
      Self::SessionExpired => Some(YtmSyncState::Expired),
      Self::AccountRestricted => Some(YtmSyncState::Restricted),
      _ => None,
    }
  }

  /// Status line of the panel.
  #[must_use]
  pub fn line(&self) -> String {
    match self {
      Self::NoSession => String::new(),
      Self::SessionExpired => SESSION_ENDED_LINE.to_string(),
      Self::ClockSkew(minutes) => format!(
        "Your PC clock is off by {} minutes. Fix it in Windows settings, then sync again.",
        minutes.unsigned_abs()
      ),
      Self::AccountRestricted => "This Google account can't use YouTube Music.".to_string(),
      Self::Format => {
        "YouTube sync stopped working. An update of Corrode music is needed.".to_string()
      }
      Self::RateLimited => {
        "YouTube is limiting requests. Corrode music will retry later.".to_string()
      }
      Self::Http => "YouTube sync failed. Corrode music will retry later.".to_string(),
      Self::Network => "YouTube sync failed: no connection.".to_string(),
    }
  }

  const fn name(&self) -> &'static str {
    match self {
      Self::NoSession => "NoSession",
      Self::SessionExpired => "SessionExpired",
      Self::ClockSkew(_) => "ClockSkew",
      Self::AccountRestricted => "AccountRestricted",
      Self::Format => "Format",
      Self::RateLimited => "RateLimited",
      Self::Http => "Http",
      Self::Network => "Network",
    }
  }
}

/// Song of a reply: bounded id, no marker taken from the outside.
fn track_of(item: &Value) -> Option<Track> {
  let mut track = Track::deserialize(item).ok()?;
  let id = track.id.as_deref()?;
  if id.is_empty() || id.len() > MAX_ID_BYTES {
    return None;
  }
  track.like_source = None;
  Some(track)
}

/// Reads the reply of the route. Anything unexpected is a network failure: nothing is modified.
///
/// # Errors
/// [`YtmFailure`], from the `error` name of the route or from a reply that is not what it promises.
pub fn parse_reply(result: Result<Value, String>) -> Result<YtmSnapshot, YtmFailure> {
  let body = result.map_err(|_| YtmFailure::Network)?;
  let map = body.as_object().ok_or(YtmFailure::Network)?;
  match map.get("success").and_then(Value::as_bool) {
    Some(true) => {
      let items = map
        .get("items")
        .and_then(Value::as_array)
        .ok_or(YtmFailure::Network)?;
      let complete = map
        .get("complete")
        .and_then(Value::as_bool)
        .ok_or(YtmFailure::Network)?;
      let account = map
        .get("account")
        .and_then(Value::as_str)
        .filter(|text| {
          text.len() <= MAX_ID_BYTES && text.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .unwrap_or_default()
        .to_string();
      Ok(YtmSnapshot {
        items: items.iter().take(MAX_ITEMS).filter_map(track_of).collect(),
        complete,
        account,
      })
    }
    Some(false) => Err(match map.get("error").and_then(Value::as_str) {
      Some("NoSession") => YtmFailure::NoSession,
      Some("SessionExpired") => YtmFailure::SessionExpired,
      Some("AccountRestricted") => YtmFailure::AccountRestricted,
      Some("Format") => YtmFailure::Format,
      Some("RateLimited") => YtmFailure::RateLimited,
      Some("Http") => YtmFailure::Http,
      Some("ClockSkew") => map
        .get("clockSkewMinutes")
        .and_then(Value::as_i64)
        .map_or(YtmFailure::Network, YtmFailure::ClockSkew),
      _ => YtmFailure::Network,
    }),
    None => Err(YtmFailure::Network),
  }
}

/// "N songs were unliked on YouTube." above the removal button.
#[must_use]
pub fn pending_line(count: usize) -> String {
  if count == 1 {
    "1 song was unliked on YouTube.".to_string()
  } else {
    format!("{} songs were unliked on YouTube.", grouped(count))
  }
}

/// Label of the removal button.
#[must_use]
pub fn remove_label(count: usize) -> String {
  if count == 1 {
    "Remove 1 song".to_string()
  } else {
    format!("Remove {} songs", grouped(count))
  }
}

/// `1234` gives `1,234`.
fn grouped(count: usize) -> String {
  let digits = count.to_string();
  let mut out = String::with_capacity(digits.len() + digits.len() / 3);
  for (index, digit) in digits.chars().enumerate() {
    if index > 0 && (digits.len() - index).is_multiple_of(3) {
      out.push(',');
    }
    out.push(digit);
  }
  out
}

/// `Last synced HH:MM · N songs`, with the date if it is not today. `songs` is unknown after a restart.
#[must_use]
pub fn last_synced_line(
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
  match songs {
    Some(1) => format!("Last synced {when} · 1 song"),
    Some(count) => format!("Last synced {when} · {} songs", grouped(count)),
    None => format!("Last synced {when}"),
  }
}

/// Text of the sign-in failure shown in the panel.
#[cfg(windows)]
#[must_use]
pub fn sign_in_failure_text(error: &crate::system::webauth::LoginError) -> String {
  use crate::system::webauth::LoginError;
  match error {
    LoginError::RuntimeMissing => {
      "Microsoft Edge WebView2 Runtime is missing. Install it from Microsoft, or use Other ways to sign in."
        .to_string()
    }
    LoginError::RuntimeTooOld { .. } => {
      "Update Microsoft Edge WebView2 Runtime, then try again.".to_string()
    }
    LoginError::Environment(name) => format!(
      "Sign-in is disabled: a WebView2 setting on this PC ({name}) could expose the session."
    ),
    LoginError::SecondaryInstance => "Sign-in runs in the main Corrode music window.".to_string(),
    LoginError::Busy => "A sign-in is already in progress.".to_string(),
    LoginError::Cancelled => "Sign-in cancelled.".to_string(),
    LoginError::TimedOut | LoginError::Cookies(_) => {
      "Sign-in stopped unexpectedly. Try again.".to_string()
    }
    LoginError::Window(_) | LoginError::WebView(_) | LoginError::Seal(_) => {
      "Sign-in could not start. Your antivirus may be blocking Microsoft Edge WebView2.".to_string()
    }
    _ => "Sign-in is not available.".to_string(),
  }
}

/// Outcome of a sign-in that did not end with a stored session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInFailure {
  pub text: String,
  /// The WebView2 Runtime is absent: the panel offers its download.
  pub runtime_missing: bool,
}

impl SignInFailure {
  #[cfg(windows)]
  #[must_use]
  pub fn from_login(error: &crate::system::webauth::LoginError) -> Self {
    Self {
      text: sign_in_failure_text(error),
      runtime_missing: matches!(error, crate::system::webauth::LoginError::RuntimeMissing),
    }
  }

  #[must_use]
  pub fn save_failed() -> Self {
    Self {
      text: SAVE_FAILED.to_string(),
      runtime_missing: false,
    }
  }
}

impl App {
  /// The setting is on, a session exists and was not reported dead, and this is the main instance.
  #[must_use]
  pub(crate) fn ytm_sync_wanted(&self) -> bool {
    self.ytm_sync_wanted_in(crate::system::startup::secondary())
  }

  #[must_use]
  pub(crate) fn ytm_sync_wanted_in(&self, secondary: bool) -> bool {
    self.settings.ytm_likes_sync
      && self.ui.manage.youtube.signed_in
      && self.data.ytm_sync.state == YtmSyncState::Ok
      && !secondary
  }

  /// Launch task: reads the session off the first frames, then syncs unless a sync succeeded a moment ago.
  pub(crate) fn ytm_launch(&mut self, session: YtSession) -> Vec<Effect> {
    self.ui.manage.youtube.signed_in = session == YtSession::SignedIn;
    if session == YtSession::Unreadable {
      self
        .ui
        .manage
        .youtube
        .set_line(SESSION_UNREADABLE_LINE.to_string(), true);
    }
    self.ytm_refresh_line();
    let recent = self.data.ytm_sync.last_ok_ms > 0
      && (0..RECENT_SUCCESS_MS).contains(&(now_ms() - self.data.ytm_sync.last_ok_ms));
    if self.ytm_sync_wanted() && !recent {
      self.start_ytm_sync(false)
    } else {
      Vec::new()
    }
  }

  /// Timer trigger: silent.
  pub(crate) fn ytm_tick(&mut self) -> Vec<Effect> {
    if self.ytm_sync_wanted() {
      self.start_ytm_sync(false)
    } else {
      Vec::new()
    }
  }

  /// One sync at a time, none during a sign-in. `announce`: the user asked, or just signed in.
  pub(crate) fn start_ytm_sync(&mut self, announce: bool) -> Vec<Effect> {
    self.start_ytm_sync_in(announce, crate::system::startup::secondary())
  }

  pub(crate) fn start_ytm_sync_in(&mut self, announce: bool, secondary: bool) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    if secondary || !youtube.signed_in || youtube.syncing || youtube.signing_in {
      return Vec::new();
    }
    youtube.syncing = true;
    youtube.sync_generation = youtube.generation;
    if announce {
      self.ytm_announce = true;
      youtube.progress = Progress::Done(SYNCING.to_string());
    }
    vec![crate::update::post_json(
      ReplyTag::YtmLikes,
      "/api/ytm-likes",
      &json!({}),
    )]
  }

  pub(crate) fn ytm_reply(&mut self, result: Result<Value, String>) -> Vec<Effect> {
    let announce = std::mem::take(&mut self.ytm_announce);
    let youtube = &mut self.ui.manage.youtube;
    youtube.syncing = false;
    if matches!(&youtube.progress, Progress::Done(text) if text == SYNCING) {
      youtube.progress = Progress::Idle;
    }
    // Signed out while the request ran (even if signed in again since), or a silent sync whose setting was
    // turned off meanwhile: its answer belongs to nobody. "Sync now" stays applied, its button shows with the
    // setting off.
    if youtube.sync_generation != youtube.generation
      || !youtube.signed_in
      || (!announce && !self.settings.ytm_likes_sync)
    {
      return Vec::new();
    }
    let now = now_ms();
    match parse_reply(result) {
      Ok(snapshot) => {
        let applied = self.data.apply_ytm_likes(&snapshot, now);
        tracing::info!(
          added = applied.added,
          removed = applied.removed,
          pending = applied.pending,
          total = applied.total,
          complete = snapshot.complete,
          account_changed = applied.account_changed,
          "YouTube Music sync"
        );
        if applied.pending > 0 {
          tracing::warn!(
            pending = applied.pending,
            "YouTube Music likes gone from YouTube, left for confirmation"
          );
        }
        let (line, failed) = if snapshot.items.is_empty() && !snapshot.complete {
          ("No liked songs on YouTube Music yet.".to_string(), false)
        } else if !snapshot.complete && applied.total >= LARGE_LIST {
          (
            format!(
              "Synced {} liked songs. Very large libraries are only added to, never trimmed.",
              grouped(applied.total)
            ),
            false,
          )
        } else {
          (
            last_synced_line(now, now, self.utc_offset_minutes, Some(applied.total)),
            false,
          )
        };
        self.ui.manage.youtube.set_line(line, failed);
        self.ui.manage.youtube.pending = self.data.ytm_sync.pending_removal.len();
        let mut effects = vec![self.data_changed()];
        if announce && applied.added > 0 {
          let text = if applied.added == 1 {
            "Added 1 song from YouTube Music to your liked songs.".to_string()
          } else {
            format!(
              "Added {} songs from YouTube Music to your liked songs.",
              applied.added
            )
          };
          effects.push(Effect::Toast(text, ToastKind::Success));
        }
        effects
      }
      Err(failure) => {
        tracing::info!(error = failure.name(), "YouTube Music sync failed");
        let was_expired = self.data.ytm_sync.state == YtmSyncState::Expired;
        if failure == YtmFailure::NoSession {
          self.ui.manage.youtube.signed_in = false;
          self.ui.manage.youtube.set_line(String::new(), false);
          return Vec::new();
        }
        self.data.ytm_sync_failed(now, failure.state());
        self.ui.manage.youtube.set_line(failure.line(), true);
        let mut effects = vec![self.data_changed()];
        if failure == YtmFailure::SessionExpired && !was_expired {
          effects.push(Effect::Toast(SESSION_ENDED.to_string(), ToastKind::Error));
        }
        effects
      }
    }
  }

  /// Status line from the persisted state, until a sync gives a fresher one.
  pub(crate) fn ytm_refresh_line(&mut self) {
    if !self.ui.manage.youtube.line.is_empty() || !self.ui.manage.youtube.signed_in {
      return;
    }
    let sync = &self.data.ytm_sync;
    let (line, failed) = match sync.state {
      YtmSyncState::Expired => (SESSION_ENDED_LINE.to_string(), true),
      YtmSyncState::Restricted => (YtmFailure::AccountRestricted.line(), true),
      YtmSyncState::Ok if sync.last_ok_ms > 0 => (
        last_synced_line(sync.last_ok_ms, now_ms(), self.utc_offset_minutes, None),
        false,
      ),
      YtmSyncState::Ok => return,
    };
    self.ui.manage.youtube.set_line(line, failed);
    self.ui.manage.youtube.pending = self.data.ytm_sync.pending_removal.len();
  }

  /// Result of the sign-in window, after the session was stored.
  pub(crate) fn ytm_sign_in_ended(&mut self, result: Result<(), SignInFailure>) -> Vec<Effect> {
    let youtube = &mut self.ui.manage.youtube;
    // Log out already closed the window: its late "cancelled" must not replace the log out text.
    if !std::mem::take(&mut youtube.signing_in) {
      // The task may have stored the session after Log out deleted it: delete it again.
      return if result.is_ok() {
        vec![Effect::DeleteCookies]
      } else {
        Vec::new()
      };
    }
    match result {
      Ok(()) => {
        youtube.signed_in = true;
        youtube.progress = Progress::Idle;
        youtube.webview_missing = false;
        youtube.set_line(String::new(), false);
        self.settings.ytm_likes_sync = true;
        self.data.ytm_signed_in();
        let mut effects = self.save_settings();
        effects.push(self.data_changed());
        effects.extend(self.start_ytm_sync(true));
        effects
      }
      Err(failure) => {
        youtube.progress = Progress::Failed(failure.text);
        youtube.webview_missing = failure.runtime_missing;
        if failure.runtime_missing {
          youtube.others_open = true;
        }
        Vec::new()
      }
    }
  }

  /// "Remove N songs".
  pub(crate) fn ytm_remove_pending(&mut self) -> Vec<Effect> {
    let removed = self.data.remove_pending_ytm_likes();
    self.ui.manage.youtube.pending = 0;
    let text = if removed == 1 {
      "Removed 1 song from your liked songs.".to_string()
    } else {
      format!("Removed {removed} songs from your liked songs.")
    };
    vec![self.data_changed(), Effect::Toast(text, ToastKind::Info)]
  }
}

fn now_ms() -> i64 {
  now_millis() as i64
}

#[cfg(test)]
#[path = "ytm_sync_tests.rs"]
mod tests;
