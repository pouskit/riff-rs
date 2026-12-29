//! What the YouTube Music account brings to the home: one opening of its page reads the home page and the history, on
//! "Refresh" and, if switched on, once a day by itself. What YouTube proposes is sorted here, what was heard
//! elsewhere enters the listening log, then the neighbours of the liked songs are asked, without the account.
//!
//! Rules that protect the account: the history once a day at most, an opening by itself only when nothing was opened
//! that day, seven days without one after a sign of Google, none after the second. Nothing is retried.

use crate::account_worker::{PageError, Visit};
use crate::app::{App, Effect};
use crate::listen_log::{ImportFailure, ImportFrom, Imported};
use crate::past_listens::Past;
use crate::prefs::FOR_YOU;
use crate::screens::Screen;
use crate::song_mixes::{FROM_ACCOUNT, SONG_MIX_MIN};
use crate::taste::{self, song_id};
use crate::ui::UiMessage;
use crate::user_data::{SONG_MIX_MAX, SongMixes, Track, YtmHome};
use crate::widgets::toast::ToastKind;
use crate::ytm_sync::track_of;
use riff_taste::{SongId, Usage, Why};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// `source` of the "For you" row read from the account.
pub const SOURCE_ACCOUNT: &str = "account";
const DAY_MS: i64 = 86_400_000;
/// An opening by itself waits this long after the home, at least, and up to `DELAY_MORE` more.
const DELAY: Duration = Duration::from_secs(60);
const DELAY_MORE: Duration = Duration::from_secs(9 * 60);
/// Nothing is opened by itself for this long after a sign of Google.
const STOPPED_MS: i64 = 7 * DAY_MS;
/// Signs after which the setting is switched off.
const STOPS: i64 = 2;
/// Longest time the new listens of a read are spread over.
const SPREAD_MS: i64 = 30 * DAY_MS;
/// Videos of the history kept to know the next time where the new ones end.
const SEEN: usize = 50;
/// Titles that must follow one another, and how many of them in their old order.
const RUN: usize = 5;
/// Days ago of each shelf of a first read: today, yesterday, then further and further.
const SHELF_DAYS: [i64; 12] = [0, 1, 4, 10, 40, 70, 100, 130, 160, 190, 220, 250];
/// Places of the row left to YouTube: at first, at least and at most.
const PLACES: (f64, f64, f64) = (16.0, 8.0, 20.0);
/// Songs shown past which the counters are halved.
const SHOWN_KEPT: i64 = 480;
/// Liked songs whose neighbours are asked in a day.
pub const LIKES_A_DAY: i64 = 20;
const SWITCHED_OFF: &str = "YouTube stopped Riff twice: your account is no longer read by itself. You can switch it back on in Settings, Integrations, YouTube Account.";

/// The opening of the page under way.
#[derive(Debug, Clone, Default)]
pub struct Opening {
  pub serial: u64,
  /// `songs_token` of the "Refresh" waiting for it.
  pub token: Option<u64>,
  /// Opened without a click, whether a "Refresh" waits for it since or not: a sign of Google then counts.
  pub by_itself: bool,
  /// Private listening was on at some point while it was read.
  pub private: bool,
}

/// The proposals of the account, waiting for the engine.
#[derive(Debug, Clone, Default)]
pub struct Proposed {
  pub token: Option<u64>,
  /// As YouTube listed them: the row if the engine says nothing.
  pub tracks: Vec<Track>,
  /// The engine is asked once the history is in the log.
  pub held: bool,
}

/// Of this session: what is under way for the home. Dropped as a whole on a sign-out.
#[derive(Debug, Clone, Default)]
pub struct HomeReads {
  pub serial: u64,
  pub opening: Option<Opening>,
  pub proposed: Option<Proposed>,
  /// Where the history being imported started, kept once it is in the log.
  pub marker: Option<(Vec<String>, i64)>,
  /// A delay before an opening by itself runs: one at a time.
  pub waits: bool,
  /// Liked song whose neighbours are being asked.
  pub liked: Option<SongId>,
  /// Songs of the account row already counted as heard.
  pub heard: HashSet<String>,
}

/// Day of the listener, as a number.
fn day_of(ms: i64, offset_minutes: i64) -> i64 {
  ms.saturating_add(offset_minutes * 60_000)
    .div_euclid(DAY_MS)
}

/// Whether what happened at `at` counts for today. A clock set back a little changes nothing; a date far ahead is
/// that of a clock that was wrong.
fn done_today(at: i64, now: i64, offset_minutes: i64) -> bool {
  at != 0
    && at.saturating_sub(now) < 2 * DAY_MS
    && day_of(now, offset_minutes) <= day_of(at, offset_minutes)
}

fn video(track: &Track) -> &str {
  track.id.as_deref().unwrap_or_default()
}

/// The videos of the history, most recent first, each once.
fn flattened(shelves: &[Vec<Track>]) -> Vec<(&Track, usize)> {
  let mut seen = HashSet::new();
  shelves
    .iter()
    .enumerate()
    .flat_map(|(shelf, tracks)| tracks.iter().map(move |track| (track, shelf)))
    .filter(|(track, _)| seen.insert(video(track)))
    .collect()
}

/// What the next read looks for.
#[must_use]
pub fn marker(shelves: &[Vec<Track>]) -> Vec<String> {
  let flat = flattened(shelves).into_iter().take(SEEN);
  flat.map(|(track, _)| video(track).to_string()).collect()
}

/// Length of the longest increasing run that starts with the first of `places`.
fn increasing(places: &[Option<usize>]) -> usize {
  let mut length = vec![0; places.len()];
  for at in (0..places.len()).rev() {
    let Some(place) = places[at] else { continue };
    let after = (at + 1..places.len())
      .filter(|&next| places[next].is_some_and(|other| other > place))
      .map(|next| length[next])
      .max();
    length[at] = 1 + after.unwrap_or(0);
  }
  length.first().copied().unwrap_or(0)
}

/// Where the list read last time starts in `now`: the first title followed by at least four in five of its old
/// neighbours, in their old order. A song played again went up alone and hides nothing.
fn old_start(now: &[(&Track, usize)], seen: &[String]) -> Option<usize> {
  let old: HashMap<&str, usize> = seen.iter().map(String::as_str).zip(0..).collect();
  let places: Vec<Option<usize>> = now
    .iter()
    .map(|(track, _)| old.get(video(track)).copied())
    .collect();
  (0..places.len()).find(|&start| {
    let window = RUN.min(places.len() - start).min(seen.len());
    places[start].is_some()
      && increasing(&places[start..start + window]) >= (window * 4).div_ceil(5)
  })
}

/// The listens of a read, each with the date Riff guesses, YouTube giving none. `seen`: the start of the list as last
/// read, at `seen_ms`; empty the first time.
#[must_use]
pub fn dated(
  shelves: &[Vec<Track>],
  seen: &[String],
  seen_ms: i64,
  now_ms: i64,
) -> Vec<(Track, i64)> {
  if seen.is_empty() {
    let shelves = shelves.iter().zip(SHELF_DAYS);
    return shelves
      .flat_map(|(tracks, days)| {
        let tracks = tracks.iter().zip(1..);
        tracks.map(move |(track, rank)| (track.clone(), now_ms - days * DAY_MS - rank * 60_000))
      })
      .collect();
  }
  let flat = flattened(shelves);
  // A date lost from the file must not spread them since 1970.
  let mut span = if seen_ms > 0 {
    now_ms.saturating_sub(seen_ms).clamp(0, SPREAD_MS)
  } else {
    DAY_MS
  };
  let new: Vec<&Track> = match old_start(&flat, seen) {
    Some(start) => flat[..start].iter().map(|(track, _)| *track).collect(),
    // Lost: only what the first period holds and was not there, and no older than a day.
    None => {
      span = span.min(DAY_MS);
      let old: HashSet<&str> = seen.iter().map(String::as_str).collect();
      flat
        .iter()
        .filter(|(track, shelf)| *shelf == 0 && !old.contains(video(track)))
        .map(|(track, _)| *track)
        .collect()
    }
  };
  let step = (span / (new.len() as i64 + 1)).max(1_000);
  new
    .into_iter()
    .zip(1..)
    .map(|(track, rank)| (track.clone(), now_ms - rank * step))
    .collect()
}

/// Places of the row for what YouTube proposes, by what was listened to of each side.
#[must_use]
pub fn guest_places(home: &YtmHome) -> usize {
  let rate = |heard: i64, shown: i64| (heard.max(0) as f64 + 1.0) / (shown.max(0) as f64 + 20.0);
  let ratio =
    rate(home.guests_heard, home.guests_shown) / rate(home.others_heard, home.others_shown);
  let (first, least, most) = PLACES;
  (first * ratio).round().clamp(least, most) as usize
}

/// The row of the account shows songs by their reason: those of YouTube first.
fn is_sorted(mixes: &SongMixes) -> bool {
  mixes.source.as_deref() == Some(SOURCE_ACCOUNT)
    && mixes.because.values().any(|reason| reason == FROM_ACCOUNT)
}

fn delay() -> Duration {
  let random = getrandom::u64().unwrap_or(0);
  DELAY + Duration::from_millis(random % (DELAY_MORE.as_millis() as u64 + 1))
}

impl App {
  fn offset_minutes(&self) -> i64 {
    i64::from(self.clock.moment().offset_minutes)
  }

  fn opened_today(&self) -> bool {
    let at = self.data.ytm_sync.home.visit_ms;
    done_today(at, self.clock.ms(), self.offset_minutes())
  }

  /// Opens the page for the home. `token`: the "Refresh" that waits for it.
  fn open_for_home(&mut self, token: Option<u64>) -> Vec<Effect> {
    let now = self.clock.ms();
    let history = !self.private()
      && self.journal.read_log().is_some()
      && !done_today(
        self.data.ytm_sync.home.history_ms,
        now,
        self.offset_minutes(),
      );
    let home = &mut self.data.ytm_sync.home;
    home.visit_ms = now;
    if history {
      home.history_ms = now;
    }
    let reads = &mut self.ui.manage.youtube.reads;
    reads.serial += 1;
    reads.proposed = None;
    reads.opening = Some(Opening {
      serial: reads.serial,
      token,
      by_itself: token.is_none(),
      private: self.settings.private_listening,
    });
    let serial = reads.serial;
    // Written before the answer: a launch after a crash does not open it again.
    vec![self.data_changed(), Effect::YtmVisit(serial, history)]
  }

  /// "Refresh" with an account. `None`: the local row is built as usual.
  pub(crate) fn ytm_refresh_home(&mut self) -> Option<Vec<Effect>> {
    let home = &self.ui.home;
    if !self.home_section_shown(FOR_YOU) || home.songs_busy || home.offline || !self.ytm_ready() {
      return None;
    }
    self.ui.home.songs_busy = true;
    self.ui.home.songs_token += 1;
    let token = self.ui.home.songs_token;
    self.data.ytm_sync.home.next_row = None;
    // Already being opened by itself: its answer is this one.
    if let Some(opening) = &mut self.ui.manage.youtube.reads.opening {
      opening.token = Some(token);
      return Some(Vec::new());
    }
    Some(self.open_for_home(Some(token)))
  }

  /// The home comes on screen: a row read by itself takes its place, and a delay starts if the day has none.
  pub(crate) fn ytm_home_shown(&mut self) -> Vec<Effect> {
    let mut effects = Vec::new();
    if !self.ui.home.songs_busy
      && let Some(mixes) = self.data.ytm_sync.home.next_row.take()
    {
      if self.settings.ytm_account && mixes.day.as_deref() == Some(self.today().as_str()) {
        let mut mixes = mixes;
        // Blocked or turned away since it was read.
        mixes.tracks.retain(|track| {
          let id = song_id(track, &self.data.platform);
          !self.data.is_blocked(track) && !self.taste_refuses(&id)
        });
        mixes.trim();
        self.count_shown(&mixes);
        self.data.song_mixes = Some(mixes);
      }
      effects.push(self.data_changed());
    }
    if !self.ui.manage.youtube.reads.waits
      && self.settings.ytm_daily
      && self.ytm_ready()
      && !self.opened_today()
      // A window born in the tray: the delay starts once it appears.
      && !self.is_minimized()
    {
      self.ui.manage.youtube.reads.waits = true;
      effects.push(Effect::YtmDailyWait(delay()));
    }
    effects
  }

  /// The main window appears: a home drawn while it was hidden is seen now.
  pub(crate) fn window_shown(&mut self) -> Vec<Effect> {
    if self.screen == Screen::Home && self.ui.home.started {
      self.ytm_home_shown()
    } else {
      Vec::new()
    }
  }

  /// The delay is over. Any condition unmet: nothing, until the home comes on screen again.
  pub(crate) fn ytm_daily_due(&mut self) -> Vec<Effect> {
    self.ui.manage.youtube.reads.waits = false;
    let (home, now) = (&self.data.ytm_sync.home, self.clock.ms());
    let stopped = home.stop_ms != 0 && now.saturating_sub(home.stop_ms) < STOPPED_MS;
    let youtube = &self.ui.manage.youtube;
    let allowed = self.settings.ytm_daily
      && self.ytm_ready()
      && self.home_section_shown(FOR_YOU)
      && !self.private()
      && !self.ui.home.offline
      // Hidden in the tray too.
      && !self.is_minimized()
      && !self.ui.home.songs_busy
      && !youtube.busy()
      && youtube.reads.opening.is_none()
      && self.journal.read_log().is_some()
      && !self.opened_today()
      && !stopped;
    if allowed {
      self.open_for_home(None)
    } else {
      Vec::new()
    }
  }

  /// The setting. Switched on again, the signs of Google are forgotten.
  pub(crate) fn ytm_set_daily(&mut self, on: bool) -> Vec<Effect> {
    self.settings.ytm_daily = on && self.settings.ytm_account;
    let mut effects = self.save_settings();
    if self.settings.ytm_daily {
      self.ytm_forget_stops();
      effects.push(self.data_changed());
    }
    effects
  }

  pub(crate) fn ytm_forget_stops(&mut self) {
    let home = &mut self.data.ytm_sync.home;
    (home.stops, home.stop_ms) = (0, 0);
  }

  /// A sign of Google during an opening by itself.
  fn stop_opening(&mut self, error: &PageError) -> Vec<Effect> {
    if !matches!(
      error,
      PageError::SignedOut | PageError::Consent | PageError::SignInRefused | PageError::Refused
    ) {
      return Vec::new();
    }
    let now = self.clock.ms();
    let home = &mut self.data.ytm_sync.home;
    home.stops = home.stops.saturating_add(1);
    home.stop_ms = now;
    let off = home.stops >= STOPS && self.settings.ytm_daily;
    let mut effects = vec![self.data_changed()];
    if off {
      self.settings.ytm_daily = false;
      effects.extend(self.save_settings());
      effects.push(Effect::Toast(self.i18n.t(SWITCHED_OFF), ToastKind::Error));
    }
    effects
  }

  /// What the page gave.
  pub(crate) fn ytm_visited(
    &mut self,
    serial: u64,
    result: Result<Visit, PageError>,
  ) -> Vec<Effect> {
    let reads = &mut self.ui.manage.youtube.reads;
    let Some(opening) = reads.opening.take_if(|opening| opening.serial == serial) else {
      return Vec::new();
    };
    if !self.settings.ytm_account {
      return Vec::new();
    }
    let unasked = opening.token.is_none();
    let private = opening.private || self.private();
    let mut effects = Vec::new();
    let visit = match result {
      Ok(visit) => visit,
      Err(error) => {
        effects.extend(self.ytm_failed(&error));
        if opening.by_itself {
          effects.extend(self.stop_opening(&error));
        }
        if !unasked {
          self.local_row(opening.token);
          effects.extend(self.home_settled());
        }
        return effects;
      }
    };
    let whole = !matches!(visit.history, Some(Err(_)));
    if let Some(Err(error)) = &visit.history {
      effects.extend(self.ytm_failed(error));
      if opening.by_itself {
        effects.extend(self.stop_opening(error));
      }
    }
    if unasked && (private || !self.settings.home_wave) {
      return effects;
    }
    let held = match visit.history {
      Some(Ok(shelves)) if !private && self.settings.home_wave => {
        let (held, imported) = self.history_read(&shelves);
        effects.extend(imported);
        held
      }
      _ => false,
    };
    effects.extend(self.mixes_read(opening.token, &visit.mixes, held));
    // Only after an opening that went well.
    if whole && let Some(ask) = self.neighbours_next_liked() {
      effects.push(ask);
      effects.push(self.data_changed());
    }
    effects
  }

  /// The history of the account. `true`: an import runs, the engine is asked after it.
  fn history_read(&mut self, shelves: &[Vec<Value>]) -> (bool, Vec<Effect>) {
    let shelves: Vec<Vec<Track>> = shelves
      .iter()
      .map(|shelf| shelf.iter().filter_map(track_of).collect())
      .collect();
    let first = marker(&shelves);
    // An empty history says nothing: the old start stays.
    if first.is_empty() {
      return (false, Vec::new());
    }
    let now = self.clock.ms();
    let home = &self.data.ytm_sync.home;
    let plays = dated(&shelves, &home.seen, home.seen_ms, now);
    if plays.is_empty() {
      let home = &mut self.data.ytm_sync.home;
      (home.seen, home.seen_ms) = (first, now);
      return (false, vec![self.data_changed()]);
    }
    let past = Past::Youtube {
      plays: Arc::new(plays),
    };
    match self.import_past(ImportFrom::Youtube, past) {
      Some(effect) => {
        self.ui.manage.youtube.reads.marker = Some((first, now));
        (true, vec![effect])
      }
      None => (false, Vec::new()),
    }
  }

  /// The history entered the log, or did not: its start is kept unless nothing could be written.
  pub(crate) fn ytm_history_imported(
    &mut self,
    done: Result<Box<Imported>, ImportFailure>,
  ) -> Vec<Effect> {
    let marker = self.ui.manage.youtube.reads.marker.take();
    let mut effects = Vec::new();
    let unwritable = matches!(done, Err(ImportFailure::Unwritable));
    if let Ok(mut imported) = done
      && !imported.cancel.is_set()
    {
      effects.extend(self.listens_imported(&mut imported));
      if imported.added {
        self.taste_extended();
      }
    }
    // Cancelled by "Clear history": what was cleared does not come back.
    if !unwritable && let Some((seen, at)) = marker {
      let home = &mut self.data.ytm_sync.home;
      (home.seen, home.seen_ms) = (seen, at);
      effects.push(self.data_changed());
    }
    if let Some(proposed) = &mut self.ui.manage.youtube.reads.proposed
      && std::mem::take(&mut proposed.held)
    {
      effects.extend(self.ask_guests());
    }
    effects
  }

  /// The engine's row, for a "Refresh" that the account could not answer.
  fn local_row(&mut self, token: Option<u64>) {
    if token != Some(self.ui.home.songs_token) || !self.ui.home.songs_busy {
      return;
    }
    self.ui.home.songs_busy = false;
    self.generate_song_mixes(true);
    // No engine: nothing will come for a "Radio" still waiting.
    self.ui.home.radio_wanted &= self.ui.home.songs_busy;
  }

  /// The "Song mixes" of the account: into the reserve, then sorted by the engine.
  fn mixes_read(&mut self, token: Option<u64>, mixes: &[Value], held: bool) -> Vec<Effect> {
    let waited = token == Some(self.ui.home.songs_token) && self.ui.home.songs_busy;
    if token.is_some() && !waited {
      return Vec::new();
    }
    let tracks: Vec<Track> = mixes
      .iter()
      .filter_map(track_of)
      .filter(|track| !self.data.is_blocked(track))
      .collect();
    if tracks.len() < SONG_MIX_MIN {
      self.local_row(token);
      return Vec::new();
    }
    let mut effects: Vec<Effect> = self.neighbours_listed(&tracks).into_iter().collect();
    self.ui.manage.youtube.reads.proposed = Some(Proposed {
      token,
      tracks,
      held,
    });
    if !held {
      effects.extend(self.ask_guests());
    }
    effects
  }

  fn ask_guests(&mut self) -> Vec<Effect> {
    let Some(proposed) = &self.ui.manage.youtube.reads.proposed else {
      return Vec::new();
    };
    let platform = &self.data.platform;
    let id = |track: &Track| song_id(track, platform);
    let wanted = taste::Wanted {
      places: SONG_MIX_MAX,
      usage: Usage::Home,
      songs: taste::Songs::Guests {
        ids: proposed.tracks.iter().map(id).collect(),
        places: guest_places(&self.data.ytm_sync.home),
      },
      hidden: self.ui.home.now.list.tracks.iter().map(id).collect(),
      discover: self.data.discovery,
      draw: u32::try_from(self.ui.manage.youtube.reads.serial).unwrap_or_default(),
    };
    if self.ask_taste(taste::FOR_YOU_ACCOUNT, wanted) {
      Vec::new()
    } else {
      self.guests_answered(false)
    }
  }

  /// The engine sorted the proposals, or never will: the list of YouTube as it came is the row then.
  pub(crate) fn guests_answered(&mut self, answered: bool) -> Vec<Effect> {
    let Some(proposed) = self.ui.manage.youtube.reads.proposed.take() else {
      return Vec::new();
    };
    let waited = proposed.token == Some(self.ui.home.songs_token) && self.ui.home.songs_busy;
    let by_itself = proposed.token.is_none();
    let unwanted = by_itself && (self.private() || !self.settings.home_wave);
    if !self.settings.ytm_account || unwanted || (!by_itself && !waited) {
      return Vec::new();
    }
    let (tracks, because) = if answered {
      self.sorted_row(&proposed.tracks)
    } else {
      (Vec::new(), BTreeMap::new())
    };
    let sorted = tracks.len() >= SONG_MIX_MIN && !because.is_empty();
    let refresh = self
      .data
      .song_mixes
      .as_ref()
      .map_or(0, |mixes| mixes.refresh.saturating_add(1));
    let mut mixes = SongMixes {
      day: Some(self.today()),
      source: Some(SOURCE_ACCOUNT.to_string()),
      refresh,
      tracks: if sorted { tracks } else { proposed.tracks },
      because: if sorted { because } else { BTreeMap::new() },
    };
    mixes.trim();
    match proposed.token {
      Some(token) => {
        self.count_shown(&mixes);
        let mut effects = self.update(crate::app::Message::Ui(UiMessage::SongMixesReady {
          token,
          mixes: Box::new(mixes),
        }));
        effects.extend(self.home_settled());
        effects
      }
      None => {
        self.data.ytm_sync.home.next_row = Some(mixes);
        vec![self.data_changed()]
      }
    }
  }

  /// The songs of YouTube first, under their own header, then the others by their reasons. Nothing if the engine
  /// kept none of YouTube's.
  fn sorted_row(&self, listed: &[Track]) -> (Vec<Track>, BTreeMap<String, String>) {
    let list = self.taste_list(taste::FOR_YOU_ACCOUNT);
    let (guests, others): (Vec<_>, Vec<_>) = list
      .iter()
      .cloned()
      .partition(|one| one.pick.why == Why::Guest);
    if guests.is_empty() {
      return (Vec::new(), BTreeMap::new());
    }
    let platform = &self.data.platform;
    // As YouTube listed them, covers included.
    let as_listed: HashMap<SongId, &Track> = listed
      .iter()
      .map(|track| (song_id(track, platform), track))
      .collect();
    let mut because = BTreeMap::new();
    let mut tracks: Vec<Track> = guests
      .into_iter()
      .map(|one| match as_listed.get(&one.pick.song) {
        Some(&track) => track.clone(),
        None => one.track,
      })
      .collect();
    for id in tracks.iter().filter_map(|track| track.id.clone()) {
      because.insert(id, FROM_ACCOUNT.to_string());
    }
    let (rest, reasons) = crate::song_mixes::arrange(self.reasons(&others));
    tracks.extend(rest);
    because.extend(reasons);
    (tracks, because)
  }

  /// A row of the account is put on the home: what it shows of each side is counted.
  fn count_shown(&mut self, mixes: &SongMixes) {
    if !is_sorted(mixes) {
      return;
    }
    let guests = mixes.because.values().filter(|one| *one == FROM_ACCOUNT);
    let guests = guests.count() as i64;
    let home = &mut self.data.ytm_sync.home;
    home.guests_shown = home.guests_shown.max(0).saturating_add(guests);
    let others = (mixes.tracks.len() as i64 - guests).max(0);
    home.others_shown = home.others_shown.max(0).saturating_add(others);
    if home.guests_shown.saturating_add(home.others_shown) > SHOWN_KEPT {
      for count in [
        &mut home.guests_shown,
        &mut home.guests_heard,
        &mut home.others_shown,
        &mut home.others_heard,
      ] {
        *count /= 2;
      }
    }
  }

  /// A listen of `track` just counted: started from the row of the account, it counts for its side.
  pub(crate) fn ytm_heard(&mut self, track: &Track) -> Option<Effect> {
    let id = track.id.as_deref()?;
    if self.private() {
      return None;
    }
    let mixes = self.data.song_mixes.as_ref()?;
    if self.player.asked.origin != riff_taste::Origin::ForYou || !is_sorted(mixes) {
      return None;
    }
    if !mixes.tracks.iter().any(|one| one.id.as_deref() == Some(id)) {
      return None;
    }
    let guest = mixes.because.get(id).is_some_and(|one| one == FROM_ACCOUNT);
    if !self.ui.manage.youtube.reads.heard.insert(id.to_string()) {
      return None;
    }
    let home = &mut self.data.ytm_sync.home;
    let count = if guest {
      &mut home.guests_heard
    } else {
      &mut home.others_heard
    };
    *count = count.saturating_add(1);
    Some(self.data_changed())
  }

  /// Signed out: everything that came from the account goes, the likes aside. The dates of the openings stay, so that
  /// signing in again opens nothing more that day.
  pub(crate) fn ytm_forget_home(&mut self) -> Vec<Effect> {
    let home = std::mem::take(&mut self.data.ytm_sync.home);
    self.data.ytm_sync.home = YtmHome {
      visit_ms: home.visit_ms,
      history_ms: home.history_ms,
      likes_ms: home.likes_ms,
      likes_asked: home.likes_asked,
      ..YtmHome::default()
    };
    let reads = std::mem::take(&mut self.ui.manage.youtube.reads);
    let waited = reads
      .opening
      .and_then(|opening| opening.token)
      .or_else(|| reads.proposed.and_then(|proposed| proposed.token));
    self.ui.manage.youtube.reads.serial = reads.serial;
    self.ui.manage.youtube.reads.waits = reads.waits;
    if waited == Some(self.ui.home.songs_token) {
      self.ui.home.songs_busy = false;
    }
    let row = self.data.song_mixes.as_ref();
    if row.is_some_and(|mixes| mixes.source.as_deref() == Some(SOURCE_ACCOUNT)) {
      self.data.song_mixes = None;
      if self.screen == Screen::Home && self.ui.home.started {
        self.generate_song_mixes(false);
      }
    }
    self.forget_listens(riff_taste::Source::Youtube)
  }
}

#[cfg(test)]
#[path = "ytm_daily_tests.rs"]
mod tests;
