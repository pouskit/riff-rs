//! Updates of the screens and the player, without I/O: everything goes through [`Effect`].

use crate::account_worker::Verb;
use crate::app::{App, Effect, Message, SourceEffect, playback_reset};
use crate::blind_test::{BlindMessage, is_masked};
use crate::jam::protocol::Op;
use crate::library::{self, FAVORITES_SCOPE};
use crate::listen_months::{self, ListenMonths, Period};
use crate::listen_stats::{self, Heard, Listen, ListenStats};
use crate::loudness;
use crate::player::{Asked, EndStep, MAX_STREAM_RETRIES, NextStep, PrevStep};

use crate::daily_mixes::{self, MIX_MIN_TRACKS};
use crate::prefs::{Category, DAILY_MIXES, FOR_YOU};
use crate::refusals::Refusal;
use crate::screens::Screen;
use crate::search_results::{artist_of, list_of};
use crate::song_mixes::{self, NOTHING_YET, SONG_MIX_MIN};
use crate::stream::{self, Playable, ResolveError, ResolveOptions};
use crate::taste;
use crate::theme::{icons, tokens};
use crate::track_sort;
use crate::ui::{
  ARTIST_ROWS, ArtistShelf, AutoplayFound, ListId, Modal, PlayerMessage, ReleasesMore, ReplyTag,
  RowFocus, RowPress, SearchNext, SidebarDrag, SidebarTab, TrackCommand, UiMessage, VersionList,
};
use crate::undo::Undo;
use crate::user_data::{
  AlbumKind, DailyMix, DailyMixes, MAX_TRACK_SECS, SONG_MIX_MAX, SOURCE_TASTE, SavedAlbum,
  SongMixes, SortMode, Track, UserData, is_youtube_id,
};
use crate::what_follows::{Goal, rank_page};
use crate::widgets::list_focus::RowKey;
use crate::widgets::menu::{Menu, MenuItem};
use crate::widgets::toast::ToastKind;
use riff_audio::{AudioError, Event as AudioEvent, TrackLevel};
use riff_core::discovery::{LikedWorks, base_track_key};
use riff_core::services::shared_list::SharedList;
use riff_core::services::ytm_items::{is_artist_id, is_collection_id};
use riff_core::services::ytm_radio::is_video_id;
use riff_core::util::{get_track_normalized_key, strip_youtube_topic};
use riff_taste::{End, Origin, Usage};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Waits before the new resolutions of a failed track: 2 s, then 6 s (last attempt with `yt-dlp`).
const RESOLVE_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];
/// Tracks not found in a row before playback stops.
const MAX_NOT_FOUND: u32 = 3;
/// Time the pointer rests on a row before its stream is prepared.
const HOVER_REST: Duration = Duration::from_millis(300);
/// Streams prepared by hovering, over one minute.
const HOVER_PREPARED_PER_MINUTE: usize = 20;
/// Results offered by the version window.
const VERSIONS: usize = 10;

pub(crate) const TRENDING_FRESH_MS: i64 = 12 * 3600 * 1000;
const WAVE_SKIP_BEFORE: Duration = Duration::from_secs(12);
const VOLUME_STEP: f32 = 0.05;
const RADIO_LIMIT: u32 = 25;
const RADIO_AVOID_MAX: usize = 120;
/// Requests a shared link may cost. YouTube refuses a connection after about a hundred in a quarter of an hour.
pub(crate) const SHARED_MAX_REQUESTS: usize = 40;
const QUICK_RECENT: usize = 5;
const ARTIST_META_MAX: usize = 8;
/// Key of a radio seed that names the radio list of an artist.
pub(crate) const RADIO_ID: &str = "radioId";
pub const DEFAULT_SIDEBAR_ORDER: [&str; 5] =
  ["discover", "favorites", "albums", "local", "history"];

/// What [`App::listen_counted`] and [`App::listen_closed`] were told.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Told {
  /// Id of the track.
  Counted(String),
  Closed(Box<Heard>, End),
}

pub(crate) fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
  list
    .iter()
    .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
    .collect()
}

pub(crate) fn get_json(tag: ReplyTag, path: &'static str, query: Vec<(String, String)>) -> Effect {
  Effect::CoreJson {
    tag,
    path,
    query,
    body: None,
    search: false,
  }
}

/// Asks the core for the cover of an online track by artist and title.
pub(crate) fn track_cover_request(token: u64, track: &Track) -> Effect {
  get_json(
    ReplyTag::TrackCover { token },
    "/api/track-cover",
    pairs(&[
      ("artist", track.artist.as_deref().unwrap_or("")),
      ("title", track.title.as_deref().unwrap_or("")),
    ]),
  )
}

pub(crate) fn post_json(tag: ReplyTag, path: &'static str, body: &Value) -> Effect {
  Effect::CoreJson {
    tag,
    path,
    query: Vec::new(),
    body: Some(body.to_string()),
    search: false,
  }
}

pub(crate) fn tracks_of(value: &Value) -> Vec<Track> {
  value
    .as_array()
    .map(|items| {
      items
        .iter()
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect()
    })
    .unwrap_or_default()
}

fn success(value: &Value) -> bool {
  value.get("success").and_then(Value::as_bool) == Some(true)
}

impl App {
  pub(crate) fn platform(&self) -> String {
    self.data.platform.clone()
  }

  /// Deferred save: only the last change writes the file.
  pub(crate) fn data_changed(&mut self) -> Effect {
    self.refresh_orders();
    self.data_generation += 1;
    Effect::ScheduleSave(self.data_generation)
  }

  /// Recomputes the display order of sorted and filtered lists.
  pub(crate) fn refresh_orders(&mut self) {
    // Every change of the library comes through here: the index of the search bar is built again when needed.
    self.library_index = None;
    let text_of = |value: &Option<String>| value.as_deref().unwrap_or("").to_lowercase();
    let matches = |track: &Track, query: &str, with_album: bool| {
      text_of(&track.title).contains(query)
        || text_of(&track.artist).contains(query)
        || (with_album && text_of(&track.album).contains(query))
    };
    let query = self.ui.favorites_query.trim().to_lowercase();
    let mut favorites = self.data.display_order(
      &self.data.favorites,
      self.data.favorites_sort,
      FAVORITES_SCOPE,
    );
    if !query.is_empty() {
      favorites.retain(|&index| matches(&self.data.favorites[index], &query, false));
    }
    self.ui.favorites_order = favorites;

    let query = self.ui.local_query.trim().to_lowercase();
    self.ui.local_order = (0..self.data.local_files.len())
      .filter(|&index| query.is_empty() || matches(&self.data.local_files[index], &query, true))
      .collect();
    self.ui.local_albums = crate::screens::library::local_albums(&self.data.local_files);

    self.ui.playlist_order = match self
      .ui
      .playlist_id
      .as_deref()
      .and_then(|id| self.data.playlist(id))
    {
      Some(playlist) => {
        let scope = format!("pl:{}", playlist.id.as_deref().unwrap_or(""));
        let query = self.ui.playlist_query.trim().to_lowercase();
        let mode = self.data.playlist_mode(playlist);
        let mut order = self.data.display_order(&playlist.tracks, mode, &scope);
        if !query.is_empty() {
          order.retain(|&index| matches(&playlist.tracks[index], &query, false));
        }
        order
      }
      None => Vec::new(),
    };
  }

  /// Number of rows in a list.
  #[must_use]
  pub fn list_len(&self, list: ListId) -> usize {
    match list {
      ListId::Favorites => self.ui.favorites_order.len(),
      ListId::History => self.data.history.len(),
      ListId::Queue => self.player.queue.len(),
      ListId::Local => self.ui.local_order.len(),
      ListId::Playlist => self.ui.playlist_order.len(),
      ListId::Search => self.ui.search.page().tracks.len(),
      ListId::Album => self.ui.album.tracks.len(),
      ListId::Artist => self.ui.artist.visible_tracks(),
      ListId::ArtistVideos => self.ui.artist.visible_videos(),
      ListId::Trending => self.ui.home.trending.len(),
      ListId::Recent => self.recent_tracks().len(),
      ListId::Now => self.ui.home.now.list.tracks.len(),
      ListId::Pinned => self.data.sidebar_pinned_tracks.len(),
      ListId::SongMixes => self.song_tracks().len(),
      ListId::Listening => self.ui.listening.tracks.len(),
    }
  }

  /// Rows of a virtual list that are built. The search list starts with rows that always are.
  pub(crate) fn visible_rows(&self, list: ListId) -> impl Iterator<Item = usize> + use<> {
    let len = self.list_len(list);
    let head = match list {
      ListId::Search => self.ui.search.page().head.min(len),
      _ => 0,
    };
    let window = self.ui.list(list).visible(len - head);
    (0..head).chain(window.start + head..window.end + head)
  }

  /// Displayed row of a list.
  #[must_use]
  pub fn list_track(&self, list: ListId, index: usize) -> Option<&Track> {
    match list {
      ListId::Favorites => self
        .data
        .favorites
        .get(*self.ui.favorites_order.get(index)?),
      ListId::History => self.data.history.get(index),
      ListId::Queue => self.player.queue.get(index),
      ListId::Local => self.data.local_files.get(*self.ui.local_order.get(index)?),
      ListId::Playlist => {
        let playlist = self.data.playlist(self.ui.playlist_id.as_deref()?)?;
        playlist.tracks.get(*self.ui.playlist_order.get(index)?)
      }
      ListId::Search => self.ui.search.page().tracks.get(index),
      ListId::Album => self.ui.album.tracks.get(index),
      ListId::Artist => self.ui.artist.tracks.get(index),
      ListId::ArtistVideos => self.ui.artist.videos.get(index),
      ListId::Trending => self.ui.home.trending.get(index),
      ListId::Recent => self.recent_tracks().get(index).copied(),
      ListId::Now => self.ui.home.now.list.tracks.get(index),
      ListId::Pinned => self.data.sidebar_pinned_tracks.get(index),
      ListId::SongMixes => self.song_tracks().get(index),
      ListId::Listening => self.ui.listening.tracks.get(index),
    }
  }

  /// Tracks of the "For you" row.
  #[must_use]
  pub fn song_tracks(&self) -> &[Track] {
    self
      .data
      .song_mixes
      .as_ref()
      .map_or(&[], |mixes| mixes.tracks.as_slice())
  }

  /// Recent tracks of the quick access, without duplicates.
  #[must_use]
  pub fn recent_tracks(&self) -> Vec<&Track> {
    let mut seen = HashSet::new();
    self
      .data
      .history
      .iter()
      .filter(|track| !self.data.is_blocked(track))
      .filter(|track| seen.insert(track.canonical_id(&self.data.platform)))
      .take(QUICK_RECENT)
      .collect()
  }

  /// The whole list, in displayed order: it becomes the play queue.
  pub(crate) fn list_as_queue(&self, list: ListId) -> Vec<Track> {
    match list {
      // As `sortTracksFor`: the queue follows the sort but not the filter.
      ListId::Favorites => {
        let order = self.data.display_order(
          &self.data.favorites,
          self.data.favorites_sort,
          FAVORITES_SCOPE,
        );
        order
          .into_iter()
          .map(|index| self.data.favorites[index].clone())
          .collect()
      }
      ListId::Playlist => self
        .ui
        .playlist_id
        .as_deref()
        .map_or_else(Vec::new, |id| self.playlist_queue(id)),
      ListId::Artist => self.ui.artist.tracks.clone(),
      ListId::ArtistVideos => self.ui.artist.videos.clone(),
      _ => (0..self.list_len(list))
        .filter_map(|index| self.list_track(list, index).cloned())
        .collect(),
    }
  }

  /// Tracks of a playlist, open or not, in its displayed order.
  pub(crate) fn playlist_queue(&self, id: &str) -> Vec<Track> {
    self.data.playlist(id).map_or_else(Vec::new, |playlist| {
      let scope = format!("pl:{}", playlist.id.as_deref().unwrap_or(""));
      let mode = self.data.playlist_mode(playlist);
      let order = self.data.display_order(&playlist.tracks, mode, &scope);
      order
        .into_iter()
        .map(|index| playlist.tracks[index].clone())
        .collect()
    })
  }

  /// Shuffle scope of a list: `favorites` or `pl:<id>`; `None` for the others.
  fn list_scope(&self, list: ListId) -> Option<String> {
    match list {
      ListId::Favorites => Some(FAVORITES_SCOPE.to_string()),
      ListId::Playlist => self.ui.playlist_id.as_ref().map(|id| format!("pl:{id}")),
      _ => None,
    }
  }

  /// The list becomes the queue. With a scope, the player shuffle takes the scope's value; without, the setting
  /// global.
  fn replace_queue(&mut self, track: Track, list: Vec<Track>, start: usize, scope: Option<String>) {
    let shuffle = scope
      .as_deref()
      .map_or(self.data.shuffle, |scope| self.data.shuffle_on(scope));
    self.replace_queue_shuffled(track, list, start, scope, shuffle);
  }

  fn replace_queue_shuffled(
    &mut self,
    track: Track,
    list: Vec<Track>,
    start: usize,
    scope: Option<String>,
    shuffle: bool,
  ) {
    let platform = self.platform();
    self.ui.next.forget_skips();
    self.set_player_shuffle(shuffle);
    self.player.play_list(track, list, start, &platform);
    self.player.scope = scope;
  }

  /// "Play" and "Shuffle" of a whole list: it becomes the queue. In shuffle, it starts on a track drawn at
  /// random.
  pub(crate) fn play_all(
    &mut self,
    mut list: Vec<Track>,
    scope: String,
    shuffle: bool,
  ) -> Vec<Effect> {
    if list.is_empty() {
      return Vec::new();
    }
    if self.jam.is_some() {
      if shuffle {
        self.player.shuffle_list(&mut list);
      }
      return self.jam_play_now(list);
    }
    let playable: Vec<usize> = list
      .iter()
      .enumerate()
      .filter(|(_, track)| !self.data.is_blocked(track))
      .map(|(at, _)| at)
      .collect();
    let drawn = if shuffle {
      self.player.random_below(playable.len())
    } else {
      0
    };
    let Some(&start) = playable.get(drawn) else {
      return vec![toast_effect("All these tracks are blocked")];
    };
    self.player.stop_radio();
    self.player.my_wave = false;
    let first = list[start].clone();
    let origin = if scope.starts_with("mix:") {
      Origin::Mix
    } else if shuffle {
      Origin::Shuffle
    } else {
      Origin::List
    };
    self.replace_queue_shuffled(first, list, start, Some(scope), shuffle);
    self.player.came_from(origin);
    self.start_current(None)
  }

  /// Displayed name of liked tracks: the chosen one, otherwise the translated "Liked songs".
  #[must_use]
  pub fn liked_title(&self) -> String {
    self
      .data
      .liked_custom_name()
      .map_or_else(|| self.i18n.t("Liked songs"), str::to_string)
  }

  /// Pin scope of the current screen (`currentPinScope`).
  #[must_use]
  pub fn pin_scope(&self) -> Option<String> {
    match self.screen {
      Screen::Liked => Some(FAVORITES_SCOPE.to_string()),
      Screen::PlaylistDetail => self.ui.playlist_id.as_ref().map(|id| format!("pl:{id}")),
      _ => None,
    }
  }

  /// `playTrack`, from a row.
  fn play_row(&mut self, list: ListId, index: usize) -> Vec<Effect> {
    let Some(track) = self.list_track(list, index).cloned() else {
      return Vec::new();
    };
    if self.jam.is_some() {
      let op = match (list, self.jam_queue_uid(index)) {
        (ListId::Queue, Some(uid)) => Op::PlayEntry { uid },
        (ListId::Queue, None) => return Vec::new(),
        _ => return self.jam_play_now(vec![track]),
      };
      return self.jam_divert(op).unwrap_or_default();
    }
    if list == ListId::Search && !self.settings.private_listening {
      self.data.record_search_track(&track, self.clock.ms());
    }
    self.ui.search.history_open = false;
    if list == ListId::Queue {
      // A jump: the queue keeps its order and origin, context, radio and shuffle stay the current ones.
      self.player.play_at(index);
      self.player.asked.picked = true;
      return self.start_current(None);
    }
    self.player.my_wave = false;
    // On the Explore page, the chart plays on from the song clicked.
    let chart = list == ListId::Trending && self.screen == Screen::Explore;
    if starts_radio(list) && !chart {
      return if list == ListId::SongMixes {
        self.clicked_radio(track, Origin::ForYou)
      } else {
        self.start_track_radio(track)
      };
    }
    self.player.stop_radio();
    let platform = self.platform();
    let queue = self.list_as_queue(list);
    let start = queue
      .iter()
      .position(|at| at.is_same(&track, &platform))
      .unwrap_or(index);
    let scope = self.list_scope(list);
    self.replace_queue(track, queue, start, scope);
    if list == ListId::Album && self.ui.album.is_mix() {
      self.player.came_from(Origin::Mix);
    }
    if list == ListId::Now {
      self.player.came_from(Origin::Now);
    }
    self.player.asked.picked = true;
    self.start_current(None)
  }

  /// Sidebar library row: `playTrack(fullTrack, [fullTrack], 0, 'sidebar-pinned')`.
  /// `fullTrack` is the favorites or history version if it exists: it is more complete.
  fn play_sidebar_track(&mut self, track: Track) -> Vec<Effect> {
    let platform = self.platform();
    let full = self
      .data
      .favorites
      .iter()
      .chain(self.data.history.iter())
      .find(|saved| saved.is_same(&track, &platform))
      .cloned()
      .unwrap_or(track);
    if self.jam.is_some() {
      return self.jam_play_now(vec![full]);
    }
    self.ui.search.history_open = false;
    self.start_track_radio(full)
  }

  fn radio_toast(&self, seed: &Track) -> Effect {
    toast_effect(
      &self
        .i18n
        .t("Radio: {title}")
        .replace("{title}", self.i18n.name(seed.title_text())),
    )
  }

  /// The track alone in the queue, without a radio.
  pub(crate) fn play_alone(&mut self, track: Track) -> Vec<Effect> {
    self.player.stop_radio();
    self.player.my_wave = false;
    self.replace_queue(track.clone(), vec![track], 0, None);
    self.player.start_asked(Asked::picked(Origin::Chosen));
    self.start_current(None)
  }

  /// A track clicked alone: it plays, then its radio.
  pub(crate) fn start_track_radio(&mut self, track: Track) -> Vec<Effect> {
    self.clicked_radio(track, Origin::Chosen)
  }

  /// [`App::start_track_radio`] of a track clicked in the row `origin`. YouTube is told nothing of a local file nor of
  /// a SoundCloud track: the engine chooses what follows them, unless "Start radio" asks for more.
  fn clicked_radio(&mut self, track: Track, origin: Origin) -> Vec<Effect> {
    let platform = track.platform.as_deref().filter(|name| !name.is_empty());
    let platform = platform.unwrap_or(&self.data.platform);
    let seeded = !track.is_local() && platform != "soundcloud";
    self.play_radio(track, origin, seeded)
  }

  /// The track alone in the queue, then its radio: the core finds the similar tracks from the track itself. From
  /// `Radio`, nobody named the track.
  pub(crate) fn track_radio_from(&mut self, track: Track, origin: Origin) -> Vec<Effect> {
    self.play_radio(track, origin, true)
  }

  /// `seeded`: what follows comes from the radio of the track, else from the engine.
  fn play_radio(&mut self, track: Track, origin: Origin, seeded: bool) -> Vec<Effect> {
    if let Some(blocked) = self.jam_unavailable() {
      return blocked;
    }
    let toast = seeded.then(|| self.radio_toast(&track));
    // The radio list of an artist stays with the seed, out of the queue.
    let mut queued = track.clone();
    queued.extra.remove(RADIO_ID);
    self.replace_queue(queued.clone(), vec![queued], 0, None);
    // The radio of an artist starts on a song nobody named, and so does the one of a list.
    let drawn = origin == Origin::Radio || track.extra.contains_key(RADIO_ID);
    self.player.start_asked(if drawn {
      Asked::of(Origin::Radio)
    } else {
      Asked::picked(origin)
    });
    self.player.radio_origin = if seeded {
      Origin::Radio
    } else {
      Origin::Autoplay
    };
    self.player.radio = true;
    self.player.my_wave = false;
    self.player.radio_seed = seeded.then_some(track);
    self.player.radio_continuation = None;
    self.player.radio_gen = self.player.radio_gen.wrapping_add(1);
    self.ui.radio_loading = false;
    let mut effects = self.start_current(None);
    effects.extend(toast);
    effects
  }

  /// Starts the current track at a given position.
  pub(crate) fn start_current_at(&mut self, start: Duration) -> Vec<Effect> {
    let mut effects = self.start_current(None);
    for effect in &mut effects {
      if let Effect::ResolveTrack {
        start: position, ..
      } = effect
      {
        *position = start;
      }
    }
    effects
  }

  /// `Play next` and `Add to queue` outside a jam. With nothing playing, the first track starts.
  pub(crate) fn queue_by_hand(&mut self, tracks: Vec<Track>, next: bool) -> Vec<Effect> {
    let Some(first) = tracks.first().cloned() else {
      return Vec::new();
    };
    let done = match (tracks.len(), next) {
      (1, true) => "Playing next".to_string(),
      (1, false) => "Added to queue".to_string(),
      (count, _) => self
        .i18n
        .t(if next {
          "Playing {count} tracks next"
        } else {
          "{count} tracks added to queue"
        })
        .replace("{count}", &count.to_string()),
    };
    let done = toast_effect_kind(&done, ToastKind::Success);
    let one = tracks.len() == 1;
    if self.player.current.is_none() || self.player.queue.is_empty() {
      self.replace_queue(first, tracks, 0, None);
      self.player.asked.picked = one;
      let mut effects = self.start_current(None);
      effects.push(done);
      return effects;
    }
    let at = if next {
      self.player.insert_next(tracks)
    } else {
      self.player.enqueue(tracks)
    };
    if one {
      self.player.pick_place(at);
    }
    vec![done]
  }

  /// Starts the player's current track: history, source, broadcast state.
  pub(crate) fn start_current(&mut self, crossfade: Option<u32>) -> Vec<Effect> {
    self.begin_current(crossfade, false)
  }

  /// [`App::start_current`]. `playing`: the engine already plays the track, nothing to stop nor to resolve.
  pub(crate) fn begin_current(&mut self, crossfade: Option<u32>, playing: bool) -> Vec<Effect> {
    self.advanced_paused = false;
    let Some(mut track) = self.player.current.clone() else {
      return Vec::new();
    };
    // Another playback, not the same one resolved again.
    let mut ended = if self
      .listen
      .as_ref()
      .is_some_and(|listen| listen.generation != self.player.track_gen)
    {
      self.close_listen(End::Other)
    } else {
      Vec::new()
    };
    // Something else than the masked track ends the game. A guest's game is ended by the host alone.
    if self.blind_active() {
      if is_masked(&track) {
        ended.extend(self.blind_begin(playing));
        return ended;
      }
      if !self.jam_is_guest() {
        ended.extend(self.blind_abort());
      }
    }
    // What plays now was chosen over the "For you" still being asked.
    self.ui.home.radio_wanted = false;
    // Before the history entry is written: it replaces the one that may be the only copy holding the choice.
    self.adopt_chosen_video(&mut track);
    let video = track.saved_video();
    let queued = self
      .player
      .index
      .and_then(|index| self.player.queue.get_mut(index));
    let platform = &self.data.platform;
    for copy in queued
      .into_iter()
      .filter(|copy| copy.is_same(&track, platform))
      .chain(&mut self.player.current)
    {
      copy.set_chosen_video(video);
    }
    self.resume_cancel();
    self.playback = playback_reset(&self.playback);
    self.jam_on_start(crossfade.is_some());
    self.player.crossfade_pending = crossfade.is_some();
    self.ui.waiting_crossfade = None;
    self.ui.autoplay_found = None;
    self.ui.autoplay_loading = false;
    self.ui.autoplay_waiting = false;
    self.ui.radio_waiting = false;
    if self.player.asked.picked {
      self.ui.next.forget_skips();
    }
    // A blocked track played in another's jam does not enter the history, nor a private one.
    if self.private() {
      self.history_added = None;
    } else if self.jam.is_none() || !self.data.is_blocked(&track) {
      let older = self.data.record_played(&track, self.clock.ms());
      self.history_added = Some((self.player.track_gen, older));
    }
    // `playTrack` calls back `renderHistoryView` when the history is shown.
    self.entered_rows(Screen::History);
    if self
      .listen
      .as_ref()
      .is_none_or(|listen| listen.generation != self.player.track_gen)
    {
      self.listen = Some(self.new_listen());
      self.taste_started();
    }
    let mut effects = ended;
    effects.extend([self.data_changed(), self.state_effect(false)]);
    if crossfade.is_none() && !playing {
      effects.push(Effect::AudioPause);
    }
    // After the pause of the old track, before the new one.
    effects.extend(self.sync_track_sound());
    // Another track gets its vocals back, the same one again does not.
    if self
      .lyrics
      .vocals_lowered
      .as_ref()
      .is_some_and(|lowered| !lowered.is_same(&track, &self.data.platform))
    {
      effects.extend(self.restore_vocals());
    }
    if !playing {
      let start = self
        .saved_trim(&track)
        .map_or(Duration::ZERO, |(start, _)| Duration::from_secs_f64(start));
      effects.push(self.resolve_effect(&track, start, crossfade, false));
    }
    effects.extend(self.load_lyrics());
    match track.thumb_url() {
      Some(url) if self.follows_cover() => effects.push(Effect::FetchCover(url)),
      None if !track.is_local() => effects.push(track_cover_request(self.player.token, &track)),
      _ => {}
    }
    if self.player.radio_needs_refill() {
      effects.extend(self.request_radio_refill());
    }
    effects
  }

  pub(crate) fn resolve_effect(
    &self,
    track: &Track,
    start: Duration,
    crossfade: Option<u32>,
    force_yt_dlp: bool,
  ) -> Effect {
    // The one place where a blind test gives the source of its masked track.
    let (mut track, real) = match self.blind_source(track) {
      Some((source, real)) => (source, Some(real)),
      None => (track.clone(), None),
    };
    self.adopt_chosen_video(&mut track);
    let saved = (!force_yt_dlp)
      .then(|| self.offline_saved(real.unwrap_or(&track)))
      .flatten();
    let short = real.is_none() && self.offline_skippable(&track);
    Effect::ResolveTrack {
      token: self.player.token,
      track: Box::new(track),
      options: ResolveOptions {
        platform: self.data.platform.clone(),
        quality: self.data.audio_quality.clone(),
        force_yt_dlp,
        fresh: false,
        offline: self.ui.home.offline,
        saved,
        short,
      },
      start,
      crossfade,
    }
  }

  /// A copy from a search result or a home card takes the choice of a saved copy, else of a queued one.
  pub(crate) fn adopt_chosen_video(&self, track: &mut Track) {
    self.data.adopt_chosen_video(track);
    if track.saved_video().is_none() {
      let queued = self
        .player
        .queue
        .iter()
        .filter(|entry| entry.is_same(track, &self.data.platform))
        .find_map(Track::saved_video);
      if queued.is_some() {
        track.set_chosen_video(queued);
      }
    }
  }

  /// The current track never sounded: it leaves both histories.
  pub(crate) fn forget_unplayed(&mut self, track: &Track) -> Option<Effect> {
    let generation = self.player.track_gen;
    let heard = self
      .listen
      .as_ref()
      .is_some_and(|listen| listen.generation == generation && listen.started());
    if heard {
      return None;
    }
    self.player.forget_current();
    let (_, older) = self
      .history_added
      .take()
      .filter(|(added, _)| *added == generation)?;
    self.data.forget_played(track, older);
    self.entered_rows(Screen::History);
    Some(self.data_changed())
  }

  /// Retry of an interrupted stream. Deliberate difference from Riff (which forces `yt-dlp` from the first retry):
  /// the first retry starts again from a fresh direct resolution; `yt-dlp` remains the last resort.
  fn retry_effect(&self, track: &Track, position: Duration) -> Effect {
    let force_yt_dlp = self.player.stream_retries >= MAX_STREAM_RETRIES;
    self.fresh_effect(track, position, None, force_yt_dlp)
  }

  /// Resolution that ignores the caches, unless `yt-dlp` is forced.
  fn fresh_effect(
    &self,
    track: &Track,
    start: Duration,
    crossfade: Option<u32>,
    force_yt_dlp: bool,
  ) -> Effect {
    let mut effect = self.resolve_effect(track, start, crossfade, force_yt_dlp);
    if let Effect::ResolveTrack { options, .. } = &mut effect {
      options.fresh = !force_yt_dlp;
    }
    effect
  }

  /// The computer woke from sleep: covers are asked again. A dead stream is recovered by the read error.
  fn woke(&mut self) -> Vec<Effect> {
    self.images.clear_failures();
    if self.ui.home.started {
      return vec![Effect::CheckNetwork];
    }
    Vec::new()
  }

  /// Resolution of an online track failed: retries after a delay, as long as attempts remain.
  fn resolve_failed_retry(
    &mut self,
    start: Duration,
    crossfade: Option<u32>,
  ) -> Option<Vec<Effect>> {
    if self.player.current.as_ref().is_none_or(Track::is_local) {
      return None;
    }
    self.player.resolve_failures += 1;
    let delay = *RESOLVE_RETRY_DELAYS.get(self.player.resolve_failures as usize - 1)?;
    tracing::warn!(
      attempt = self.player.resolve_failures,
      delay_s = delay.as_secs(),
      "stream resolution: new attempt later"
    );
    self.player.loading = true;
    self.player.crossfade_pending = crossfade.is_some();
    Some(vec![Effect::ResolveRetry {
      token: self.player.token,
      delay,
      start,
      crossfade,
    }])
  }

  /// The track cannot be played (no source holds it, account only, removed): no new attempt, the next one, up to
  /// [`MAX_NOT_FOUND`] in a row.
  fn track_not_found(&mut self, reason: &ResolveError, crossfade: Option<u32>) -> Vec<Effect> {
    self.resume_cancel();
    self.player.resolve_failures = 0;
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    let message = self
      .i18n
      .t(match reason {
        ResolveError::SignedIn => "YouTube plays this track to signed-in users only: {title}",
        ResolveError::Gone => "No longer available on YouTube: {title}",
        _ => "Not found on YouTube Music: {title}",
      })
      .replace("{title}", self.i18n.name(track.title_text()));
    let toast = toast_effect_kind(&message, ToastKind::Error);
    if matches!(reason, ResolveError::Gone) {
      self.neighbours_lost(&track);
    }
    let mut left = self.close_listen(End::Error);
    left.extend(self.forget_unplayed(&track));
    if self.jam_is_guest() {
      // The host decides what comes next. Its toast comes last: it names the track.
      let mut effects = self.jam_resolve_failed();
      effects.extend(left);
      effects.push(toast);
      return effects;
    }
    self.player.not_found += 1;
    let platform = self.platform();
    let in_jam = self.jam.is_some();
    let other = self
      .player
      .queue
      .iter()
      .any(|next| !next.is_same(&track, &platform) && (in_jam || !self.data.is_blocked(next)));
    // Alone in its queue, the track would only come back: a radio or the autoplay still bring others.
    let more = self.player.radio || (self.data.autoplay && !in_jam);
    let mut effects = if self.player.not_found < MAX_NOT_FOUND && (other || more) {
      // `natural`: the user skipped nothing.
      self.go_next(true, crossfade)
    } else {
      self.player.not_found = 0;
      Vec::new()
    };
    // With a fade, the previous track still plays: it stops with the queue.
    if effects.is_empty() && crossfade.is_some() {
      effects.push(Effect::AudioPause);
    }
    effects.extend(left);
    effects.insert(0, toast);
    effects
  }

  /// The connection is refused, not the track: queue and place stay, nothing is retried, play asks again.
  fn connection_refused(&mut self, crossfade: Option<u32>) -> Vec<Effect> {
    self.reserve.refused(self.clock.ms());
    self.resume_cancel();
    self.offline_playback_refused();
    self.player.resolve_failures = 0;
    // No voice is left to resume: without a duration, the play button resolves again.
    self.playback.duration = None;
    let message = self
      .i18n
      .t("YouTube refuses this connection for now. Try again later or on another network.");
    let toast = toast_effect_kind(&message, ToastKind::Error);
    if self.jam_is_guest() {
      let mut effects = self.jam_resolve_failed();
      effects.push(toast);
      return effects;
    }
    let mut effects = vec![toast];
    // With a fade, the previous track still plays.
    if crossfade.is_some() {
      effects.push(Effect::AudioPause);
    }
    effects.extend(self.close_listen(End::Error));
    effects
  }

  fn resolve_retry(&mut self, token: u64, start: Duration, crossfade: Option<u32>) -> Vec<Effect> {
    if token != self.player.token {
      return Vec::new();
    }
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    self.player.token += 1;
    self.player.loading = true;
    let last = self.player.resolve_failures as usize >= RESOLVE_RETRY_DELAYS.len();
    vec![self.fresh_effect(&track, start, crossfade, last)]
  }

  pub(crate) fn state_effect(&self, playing: bool) -> Effect {
    let current = self.player.current.as_ref();
    Effect::PublishAppState(json!({
      "title": current.and_then(|track| track.title.as_deref()),
      "artist": current.and_then(|track| track.artist.as_deref()),
      "isPlaying": playing,
      "word": "",
      "wordIndex": -1,
      "lineIndex": -1,
    }))
  }

  pub(crate) fn duration_secs(&self) -> f64 {
    self
      .playback
      .duration
      .map(|duration| duration.as_secs_f64())
      .filter(|duration| *duration > 1.0)
      .or_else(|| {
        self
          .player
          .current
          .as_ref()
          .and_then(|track| track.duration)
      })
      .unwrap_or(0.0)
  }

  /// Level of the current track, `announced` by its stream or already known, and the write of a new one.
  fn track_level(&mut self, announced: Option<f64>) -> (TrackLevel, Option<Effect>) {
    let key = self
      .player
      .current
      .as_ref()
      .filter(|track| !is_masked(track))
      .map(|track| loudness::key_of(track, &self.data.platform));
    let (known, level, write) = self.level_for(key, announced);
    self.track_loudness = known;
    (level, write)
  }

  /// Loudness of the track under `key`, the level to play it at and the write of a new one.
  pub(crate) fn level_for(
    &mut self,
    key: Option<String>,
    announced: Option<f64>,
  ) -> (Option<f64>, TrackLevel, Option<Effect>) {
    // A private playback plays at the level already known, and teaches none.
    let private = self.private();
    let changed = !private
      && key
        .as_deref()
        .zip(announced)
        .is_some_and(|(key, lkfs)| self.loudness.record(key, lkfs));
    if let Some(key) = key.as_deref().filter(|_| !private) {
      self.unmeasured.remove(key);
    }
    let known = announced.or_else(|| key.as_deref().and_then(|key| self.loudness.get(key)));
    let level = TrackLevel {
      gain_db: self.gain_for(known),
      measure: key.filter(|_| known.is_none() && !private).map(Into::into),
    };
    (known, level, changed.then(|| self.loudness_write()))
  }

  /// Gain of the track the engine plays, 0 when normalization is off.
  pub(crate) fn track_gain_db(&self) -> f32 {
    self.gain_for(self.track_loudness)
  }

  pub(crate) fn gain_for(&self, loudness: Option<f64>) -> f32 {
    if self.data.normalize {
      riff_audio::loudness::gain_db(loudness)
    } else {
      0.0
    }
  }

  pub(crate) fn loudness_write(&mut self) -> Effect {
    let path = loudness::path();
    let generation = riff_core::persist::Store::for_path(&path).generation();
    Effect::WriteLoudness(Box::new(self.loudness.clone()), path, generation)
  }

  /// Write of `listen-stats.json`, off the UI thread.
  pub(crate) fn stats_write(&mut self) -> Effect {
    self.stats_touched = true;
    let path = listen_stats::path();
    let generation = riff_core::persist::Store::for_path(&path).generation();
    Effect::WriteListenStats(Box::new(self.stats.clone()), path, generation)
  }

  /// Write of `listen-months.json`, off the UI thread.
  pub(crate) fn months_write(&mut self) -> Effect {
    self.months_touched = true;
    let path = listen_months::path();
    let generation = riff_core::persist::Store::for_path(&path).generation();
    Effect::WriteListenMonths(Box::new(self.months.clone()), path, generation)
  }

  /// Totals and month figures, and what the listen being heard would still add to them.
  pub(crate) fn clear_listening(&mut self) -> Vec<Effect> {
    self.stats = ListenStats::default();
    self.months = ListenMonths::default();
    // What sounded of the current song is forgotten: the rest of it is another listen.
    if let Some(listen) = &mut self.listen {
      listen.forget();
    }
    if self.screen == Screen::Listening {
      self.refresh_listening();
    }
    let mut effects = vec![
      self.stats_write(),
      self.months_write(),
      self.clear_listen_log(),
    ];
    effects.extend(self.neighbours_clear());
    effects.push(self.taste_clear());
    effects.extend(self.lastfm_history_reset());
    effects
  }

  /// Figures of the "Your listening" page. Each row takes the saved copy of its track when there is one, for its
  /// cover, duration and file.
  pub(crate) fn refresh_listening(&mut self) {
    let summary = match self.ui.listening.period {
      Period::AllTime => listen_months::all_time(&self.stats),
      period => self.months.summary(period, self.clock.month()),
    };
    let platform = self.platform();
    let mut saved: HashMap<String, Option<&Track>> = summary
      .tracks
      .iter()
      .map(|top| (top.key.clone(), None))
      .collect();
    let data = &self.data;
    for track in data
      .history
      .iter()
      .chain(&data.favorites)
      .chain(data.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&data.local_files)
    {
      if let Some(found) = saved.get_mut(&track.canonical_id(&platform)) {
        found.get_or_insert(track);
      }
    }
    let tracks = summary
      .tracks
      .iter()
      .map(|top| {
        saved.get(&top.key).copied().flatten().map_or_else(
          || Track {
            duration: self
              .stats
              .tracks
              .get(&top.key)
              .map(|stat| stat.duration as f64)
              .filter(|seconds| *seconds > 0.0 && *seconds <= MAX_TRACK_SECS),
            ..top.track.clone()
          },
          Track::clone,
        )
      })
      .collect();
    let view = &mut self.ui.listening;
    view.minutes = (summary.seconds / 60.0) as u64;
    view.plays = summary.plays;
    view.tracks = tracks;
    view.track_plays = summary.tracks.iter().map(|top| top.plays).collect();
    view.artists = summary.artists;
    self.refresh_learned();
  }

  /// A blocked track played in another's jam leaves no trace, nor the mask of a blind test, which stays on
  /// a guest's player between the end of the game and the next track.
  fn counted_track(&self) -> Option<Track> {
    self
      .player
      .current
      .clone()
      .filter(|track| !is_masked(track) && (self.jam.is_none() || !self.data.is_blocked(track)))
  }

  /// The measure of the current playback: what it was asked for is copied now, the player has often moved on when
  /// it closes.
  fn new_listen(&self) -> Listen {
    let asked = if self.jam.is_some() {
      Asked::of(Origin::Jam)
    } else {
      self.player.asked
    };
    let mut listen = Listen::new(self.player.track_gen);
    listen.asked = asked;
    listen.private = self.private();
    listen
  }

  /// One of `tracks` was shared or added to a playlist: worth more if it is the one playing.
  pub(crate) fn keep_listen(&mut self, tracks: &[Track]) {
    let platform = &self.data.platform;
    let playing = self.playback.is_playing
      && self
        .player
        .current
        .as_ref()
        .is_some_and(|current| tracks.iter().any(|track| track.is_same(current, platform)));
    if let Some(listen) = &mut self.listen
      && playing
      && listen.generation == self.player.track_gen
    {
      listen.kept = true;
    }
  }

  /// Time actually heard: the listen counts once it passes the threshold.
  fn listen_tick(&mut self, position: f64, duration: f64) -> Vec<Effect> {
    let Some(track) = self.counted_track() else {
      return Vec::new();
    };
    let generation = self.player.track_gen;
    let mut effects = Vec::new();
    if self
      .listen
      .as_ref()
      .is_none_or(|listen| listen.generation != generation)
    {
      effects = self.close_listen(End::Other);
      self.listen = Some(self.new_listen());
    }
    let now = self.clock.moment();
    let Some(listen) = self.listen.as_mut() else {
      return effects;
    };
    let before = listen.heard();
    let qualified = listen.tick(position, duration);
    listen.over = false;
    if listen.private {
      return effects;
    }
    let (heard, counted) = (listen.heard(), listen.counted);
    // Not `duration`, which falls back on the metadata.
    let measured = self
      .playback
      .duration
      .map(|length| length.as_secs_f64())
      .filter(|length| *length > 1.0)
      .unwrap_or(0.0);
    listen.sounded(&track, heard - before, measured, now);
    if heard > before && listen.reading_due(now.ms) {
      let muted = self.data.muted || self.data.volume <= 0.0;
      listen.read(self.gestures.since(now.ms), muted, now.ms);
    }
    if qualified {
      let platform = self.platform();
      self.note_stat_before(&track, &platform);
      self.stats.record_play(&track, &platform, now.ms);
      effects.push(self.stats_write());
      if let Some(month) = self.clock.month() {
        self.months.record_play(&track, &platform, heard, month);
        if let Some(listen) = &mut self.listen {
          listen.added(month, 1, heard);
        }
        effects.push(self.months_write());
      }
      if self.screen == Screen::Listening {
        self.refresh_listening();
      }
      effects.extend(self.listen_counted(&track));
      return effects;
    }
    // Written with the next counted listen or at close, never at each position.
    if counted
      && heard > before
      && let Some(month) = self.clock.month()
    {
      let platform = self.platform();
      self
        .months
        .add_seconds(&track, &platform, heard - before, month);
      if let Some(listen) = &mut self.listen {
        listen.added(month, 0, heard - before);
      }
    }
    effects
  }

  /// Before the statistics count this playback: what a private switch would give back.
  fn note_stat_before(&mut self, track: &Track, platform: &str) {
    let before = self
      .stats
      .tracks
      .get(&track.canonical_id(platform))
      .cloned();
    if let Some(listen) = &mut self.listen {
      listen.stat_before.get_or_insert(before);
    }
  }

  /// Hook: the listen of `track`, playing now, has just counted.
  fn listen_counted(&mut self, track: &Track) -> Vec<Effect> {
    #[cfg(test)]
    self
      .told
      .push(Told::Counted(track.id.clone().unwrap_or_default()));
    self.ui.next.forget_skips();
    let mut effects = self.neighbours_counted(track);
    effects.extend(self.lastfm_daily());
    effects
  }

  /// Hook: a playback that sounded is over, counted or not. Never the masked track of a blind test.
  fn listen_closed(&mut self, heard: Box<Heard>, end: End) -> Vec<Effect> {
    #[cfg(test)]
    self.told.push(Told::Closed(heard.clone(), end));
    self.log_listen(&heard, end)
  }

  /// Ends the listen being measured, told once and only if it sounded. `end`: the reason, unless the track was
  /// already being left for another one.
  pub(crate) fn close_listen(&mut self, end: End) -> Vec<Effect> {
    let Some(listen) = &mut self.listen else {
      return Vec::new();
    };
    let end = if self.playback.error.is_some() {
      End::Error
    } else if matches!(end, End::Other | End::Stop) {
      listen.leaving.unwrap_or(end)
    } else {
      end
    };
    listen.over = end == End::Ended;
    match listen.close() {
      Some(heard) if !listen.private => self.listen_closed(Box::new(heard), end),
      _ => Vec::new(),
    }
  }

  /// Why the track is about to be left, before what replaces it is known. `None`: it goes on.
  fn leave_listen(&mut self, why: Option<End>) {
    if let Some(listen) = &mut self.listen {
      listen.leaving = why;
    }
  }

  /// "Next" asked by the user before the listen counted. Not in a jam, not on a playback error, and not on a track
  /// that never sounded.
  fn listen_skipped(&mut self) -> Option<Effect> {
    if self.jam.is_some()
      || self.private()
      || self.playback.error.is_some()
      || (self.player.loading && self.player.resolve_failures > 0)
    {
      return None;
    }
    let track = self.counted_track()?;
    let listen = self.listen.as_mut().filter(|listen| {
      listen.generation == self.player.track_gen && listen.started() && !listen.done
    })?;
    listen.done = true;
    let platform = self.platform();
    self.note_stat_before(&track, &platform);
    self.stats.record_skip(&track, &platform, self.clock.ms());
    self.riff_skipped(&track);
    Some(self.stats_write())
  }

  pub(crate) fn go_next(&mut self, natural: bool, crossfade: Option<u32>) -> Vec<Effect> {
    self.leave_listen(Some(if natural { End::Ended } else { End::Next }));
    if !natural
      && !self.private()
      && self.player.my_wave
      && self.playback.position < WAVE_SKIP_BEFORE
      && let Some(track) = self.player.current.clone()
    {
      self.data.record_wave_skip(&track, self.clock.ms());
    }
    if let Some(effects) = self.plugin_pick(crossfade) {
      return effects;
    }
    let data = &self.data;
    // In a jam, the queue is shared: blocked tracks are played there, without being unblocked.
    let in_jam = self.jam.is_some();
    let step = self.player.next(
      &|track| !in_jam && data.is_blocked(track),
      data.autoplay && !in_jam,
    );
    self.apply_next(step, crossfade)
  }

  pub(crate) fn apply_next(&mut self, step: NextStep, crossfade: Option<u32>) -> Vec<Effect> {
    // The step may have reordered the queue: the jam entries follow before anything reads them.
    self.jam_follow_queue();
    if crossfade.is_some() {
      self.ui.waiting_crossfade = crossfade;
    }
    match step {
      NextStep::Nothing => {
        // "Next" asked mid-track: the engine still plays it.
        if std::mem::take(&mut self.playback.is_playing) {
          return vec![Effect::AudioPause, self.state_effect(false)];
        }
        Vec::new()
      }
      NextStep::Play(_) => {
        let crossfade = self.ui.waiting_crossfade.take();
        self.start_current(crossfade)
      }
      NextStep::RefillRadio => {
        self.ui.radio_waiting = true;
        self.request_radio_refill()
      }
      NextStep::Autoplay => {
        self.ui.autoplay_waiting = true;
        if let Some(found) = self.ui.autoplay_found.take() {
          return self.autoplay_take(found);
        }
        self.prepare_autoplay()
      }
    }
  }

  /// Autoplay at the end of a list: the engine first, on this computer.
  fn prepare_autoplay(&mut self) -> Vec<Effect> {
    if self.ui.autoplay_loading {
      return Vec::new();
    }
    if self.player.current.is_none() {
      return Vec::new();
    }
    self.ui.autoplay_loading = true;
    if self.ask_next(Goal::ListEnd(self.player.track_gen)) {
      return Vec::new();
    }
    self.list_end_rescue(Vec::new())
  }

  /// `buildAutoplayCandidates`: the radio that ends a list never proposes the queue, the recent history, a
  /// blocked track, a liked track or another version of it (radio edit, live).
  fn usable_autoplay(&self, found: Vec<Track>) -> Vec<Track> {
    let platform = &self.data.platform;
    let key_of = |track: &Track| {
      get_track_normalized_key(
        track.artist.as_deref().unwrap_or(""),
        track.title.as_deref().unwrap_or(""),
      )
    };
    let work_of = |track: &Track| {
      base_track_key(
        track.artist.as_deref().unwrap_or(""),
        track.title.as_deref().unwrap_or(""),
      )
    };
    let liked_works: HashSet<String> = self.data.favorites.iter().map(work_of).collect();
    let known = self
      .player
      .queue
      .iter()
      .chain(self.data.history.iter().take(60))
      .chain(self.data.favorites.iter());
    let mut ids: HashSet<String> = HashSet::new();
    let mut keys: HashSet<String> = HashSet::new();
    for track in known {
      ids.insert(track.canonical_id(platform));
      keys.insert(key_of(track));
    }
    found
      .into_iter()
      .filter(|track| {
        track
          .title
          .as_deref()
          .is_some_and(|title| !title.is_empty())
          && !self.data.is_blocked(track)
          && !liked_works.contains(&work_of(track))
          && ids.insert(track.canonical_id(platform))
          && keys.insert(key_of(track))
      })
      .collect()
  }

  fn autoplay_ready(&mut self, found: AutoplayFound) -> Vec<Effect> {
    if self.jam.is_some() {
      // The queue belongs to the jam: a late response does not extend it.
      self.ui.autoplay_loading = false;
      self.ui.autoplay_waiting = false;
      return Vec::new();
    }
    let current = self.player.current.as_ref();
    if let Some(seed) = &found.seed
      && !current.is_some_and(|track| track.is_same(seed, &self.data.platform))
    {
      // Prepared for a track that no longer plays: the flags belong to the request of the current one.
      return Vec::new();
    }
    let tracks = self.usable_autoplay(found.tracks);
    let spare = self.ui.next.take_spare();
    // The radio of the last song found nothing: the few songs of the engine.
    let found = if tracks.is_empty() && found.seed.is_some() && !spare.is_empty() {
      AutoplayFound::from(spare)
    } else {
      AutoplayFound { tracks, ..found }
    };
    self.autoplay_take(found)
  }

  /// What follows the list: kept until its end, played if the end waits for it. A radio has a `seed`, the engine
  /// none.
  pub(crate) fn autoplay_take(&mut self, mut found: AutoplayFound) -> Vec<Effect> {
    if self.jam.is_some() {
      return Vec::new();
    }
    self.ui.autoplay_loading = false;
    // Blocked since it was found.
    found.tracks.retain(|track| !self.data.is_blocked(track));
    if !self.ui.autoplay_waiting {
      self.ui.autoplay_found = Some(found);
      return Vec::new();
    }
    self.ui.autoplay_waiting = false;
    if found.tracks.is_empty() {
      if found.seed.is_some() {
        // The radio of the last track found nothing: playback stops at the end of the queue.
        let effects = vec![toast_effect("Radio unavailable")];
        return [effects, self.apply_next(NextStep::Nothing, None)].concat();
      }
      let data = &self.data;
      let in_jam = self.jam.is_some();
      let step = self
        .player
        .advance(&|track| !in_jam && data.is_blocked(track));
      return self.apply_next(step, None);
    }
    let step = self.player.append_autoplay(found.tracks);
    // A request of an older radio may still be in flight: its reply is dropped and does not clear the flag.
    self.ui.radio_loading = false;
    let mut effects = Vec::new();
    if let Some(seed) = &found.seed {
      effects.push(self.radio_toast(seed));
    }
    self.player.radio_continuation = found.seed.as_ref().and(found.continuation);
    self.player.radio_seed = found.seed;
    effects.extend(self.apply_next(step, None));
    effects
  }

  /// Keys and ids of the end of the queue (most recent first), then those already to avoid, without duplicates,
  /// 120 at most: the end of the queue is never cut by a long list of skips.
  fn radio_avoid(&self, avoid: &Value) -> Value {
    let queue = &self.player.queue;
    let tail = queue.len().saturating_sub(60);
    // Same key as the core (`is_candidate_avoided`): any other form never matches.
    let radio_key = |track: &Track| {
      get_track_normalized_key(
        &strip_youtube_topic(track.artist.as_deref().unwrap_or("")),
        track.title.as_deref().unwrap_or(""),
      )
    };
    let merged = |recent: Vec<String>, known: &Value| {
      let mut seen = HashSet::new();
      recent
        .into_iter()
        .chain(
          known
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string),
        )
        .filter(|entry| seen.insert(entry.clone()))
        .take(RADIO_AVOID_MAX)
        .map(Value::from)
        .collect::<Vec<Value>>()
    };
    let ids = merged(
      queue[tail..]
        .iter()
        .rev()
        .filter_map(|track| track.id.clone())
        .collect(),
      &avoid["ids"],
    );
    let keys = merged(
      queue[tail..].iter().rev().map(radio_key).collect(),
      &avoid["keys"],
    );
    let artists: Vec<Value> = avoid["artists"]
      .as_array()
      .cloned()
      .unwrap_or_default()
      .into_iter()
      .take(40)
      .collect();
    json!({ "ids": ids, "keys": keys, "artists": artists })
  }

  /// Body of `/api/radio`: the seed itself (never the profile), the page to continue and what to avoid.
  pub(crate) fn radio_body(
    &self,
    seed: &Track,
    continuation: Option<&str>,
    avoid: &Value,
  ) -> Value {
    let mut body = json!({
      "artist": seed.artist.as_deref().unwrap_or(""),
      "title": seed.title.as_deref().unwrap_or(""),
      "duration": seed.duration.unwrap_or(0.0),
      "limit": RADIO_LIMIT,
      "avoid": self.radio_avoid(avoid),
    });
    if let Some(id) = seed.id.as_deref().filter(|id| is_youtube_id(id)) {
      body["videoId"] = json!(id);
    }
    if let Some(list) = seed.extra.get(RADIO_ID) {
      body["playlistId"] = list.clone();
    }
    if let Some(token) = continuation {
      body["continuation"] = json!(token);
    }
    body
  }

  fn request_radio_refill(&mut self) -> Vec<Effect> {
    if self.ui.radio_loading {
      return Vec::new();
    }
    self.ui.radio_loading = true;
    let tag = ReplyTag::RadioRefill(self.player.radio_gen);
    if let Some(seed) = &self.player.radio_seed {
      let avoid = self.data.wave_avoid(self.clock.ms());
      let body = self.radio_body(seed, self.player.radio_continuation.as_deref(), &avoid);
      return vec![post_json(tag, "/api/radio", &body)];
    }
    // "For you" asks nothing of the network: the engine picks on this computer.
    if self.ask_next(Goal::Refill(self.player.radio_gen)) {
      return Vec::new();
    }
    self.refill(Vec::new())
  }

  /// `generation`: the radio the request was sent for.
  fn radio_reply(&mut self, result: Result<Value, String>, generation: u64) -> Vec<Effect> {
    if generation != self.player.radio_gen || !self.player.radio {
      // Another radio started since: its own request is in flight and its own reply clears the flag.
      if !self.player.radio {
        self.ui.radio_loading = false;
        self.ui.radio_waiting = false;
      }
      return Vec::new();
    }
    self.ui.radio_loading = false;
    if self.jam.is_some() {
      self.ui.radio_waiting = false;
      return Vec::new();
    }
    if self.player.radio_seed.is_some() {
      self.player.radio_continuation = result
        .as_ref()
        .ok()
        .and_then(|value| value["continuation"].as_str())
        .map(str::to_string);
    }
    let incoming = result
      .map(|value| tracks_of(&value["tracks"]))
      .unwrap_or_default();
    let key_of = |track: &Track| {
      format!(
        "{}::{}",
        track.artist.as_deref().unwrap_or("").trim().to_lowercase(),
        track.title.as_deref().unwrap_or("").trim().to_lowercase()
      )
    };
    let tail = self.player.queue.len().saturating_sub(60);
    let mut ids: HashSet<String> = self.player.queue[tail..]
      .iter()
      .filter_map(|track| track.id.clone())
      .collect();
    let mut keys: HashSet<String> = self.player.queue[tail..].iter().map(key_of).collect();
    // Liked tracks are already known: radio does not suggest them again, nor another version (radio edit, live).
    let work_of = |track: &Track| {
      base_track_key(
        track.artist.as_deref().unwrap_or(""),
        track.title.as_deref().unwrap_or(""),
      )
    };
    let mut liked_works: HashSet<String> = HashSet::new();
    for liked in &self.data.favorites {
      ids.extend(liked.id.clone());
      keys.insert(key_of(liked));
      liked_works.insert(work_of(liked));
    }
    // The endless "For you" also refuses the covers of the likes.
    let covers = self.player.radio_seed.is_none().then(|| {
      LikedWorks::new(self.data.favorites.iter().map(|liked| {
        (
          liked.artist.as_deref().unwrap_or(""),
          liked.title.as_deref().unwrap_or(""),
        )
      }))
    });
    let fresh: Vec<Track> = incoming
      .into_iter()
      .filter(|track| {
        track
          .title
          .as_deref()
          .is_some_and(|title| !title.is_empty())
          && (track.id.is_some() || track.url.is_some())
          && !self.data.is_blocked(track)
          && !liked_works.contains(&work_of(track))
          && !covers.as_ref().is_some_and(|liked| {
            liked.covers(
              track.artist.as_deref().unwrap_or(""),
              track.title.as_deref().unwrap_or(""),
            )
          })
          && track.id.as_ref().is_none_or(|id| ids.insert(id.clone()))
          && keys.insert(key_of(track))
      })
      .collect();
    // The page of a song radio is sorted here, by what was heard.
    let fresh = if self.player.radio_seed.is_some() && self.settings.home_wave {
      rank_page(fresh, &self.journal.log, self.clock.ms())
    } else {
      fresh
    };
    let added = !fresh.is_empty();
    self.player.append_page(fresh);
    self.radio_go_on(added)
  }

  /// End of the track cut: loop back in repeat mode, otherwise move to the next one.
  fn trim_end_reached(&mut self, position: Duration) -> Option<Vec<Effect>> {
    let track = self.player.current.as_ref()?;
    let (start, end) = self.saved_trim(track)?;
    if position.as_secs_f64() < end {
      return None;
    }
    if self.sleep_at_end() {
      self.leave_listen(Some(End::Ended));
      return Some(self.sleep_stop());
    }
    if self.player.repeat {
      return Some(vec![Effect::AudioSeek(Duration::from_secs_f64(start))]);
    }
    tracing::info!(position_s = position.as_secs(), "trim end: next");
    Some(self.go_next(true, None))
  }

  /// Engine events.
  pub(crate) fn audio_event(&mut self, event: AudioEvent) -> Vec<Effect> {
    let was_loading = self.player.loading;
    if matches!(event, AudioEvent::Position(_)) && !was_loading {
      self.log_first_sound();
    }
    if self.blind_active()
      && let Some(effects) = self.blind_audio(&event)
    {
      return effects;
    }
    match event {
      // The engine can still report the old track while the next one resolves.
      AudioEvent::Position(_) | AudioEvent::Ended if was_loading => Vec::new(),
      AudioEvent::Position(position) => {
        self.playback.apply(AudioEvent::Position(position));
        let duration = self.duration_secs();
        let live = self.playback.duration.is_none();
        let mut effects = self.lastfm_tick(position.as_secs_f64(), duration);
        effects.extend(self.listen_tick(position.as_secs_f64(), duration));
        if self.preview_reached(position.as_secs_f64()) {
          effects.push(Effect::AudioPause);
          return effects;
        }
        if !self.jam_is_guest()
          && let Some(next) = self.trim_end_reached(position)
        {
          effects.extend(next);
          return effects;
        }
        self.jam_on_position();
        let triggers = self.player.position_changed(position, duration, live);
        effects.extend(self.jam_guest_position(position));
        effects.extend(self.prepare_ahead());
        effects.extend(self.prepare_ready());
        // In shuffle, a plugin that picks leaves the next track unknown.
        if !(self.plugins.picks && self.player.shuffle) {
          let data = &self.data;
          let in_jam = self.jam.is_some();
          if let Some(next) = self
            .player
            .preload(&|track| !in_jam && data.is_blocked(track))
            .filter(|next| !next.is_local() && !next.is_cached && !self.offline_has(next))
            // What is prepared needs no prefetch.
            .filter(|_| self.wanted().is_none())
          {
            effects.push(prefetch_effect(&next, &self.data.platform));
          }
        }
        if triggers.prepare_next
          && self
            .player
            .should_prepare_autoplay(self.data.autoplay && self.jam.is_none())
        {
          effects.extend(self.prepare_autoplay());
        }
        if let Some(seconds) = triggers.crossfade {
          if self.sleep_at_end() || self.jam_is_guest() || self.next_track_changes_sound() {
            // Deliberate difference from Riff: the fade must not chain before the pause. For a jam guest,
            // the host decides the track change. A next track with another sound waits for the end.
            self.player.cancel_crossfade_trigger();
          } else {
            tracing::info!(position_s = position.as_secs(), "crossfade: next");
            effects.extend(self.go_next(true, Some(seconds)));
          }
        }
        effects
      }
      AudioEvent::Loaded {
        duration,
        sample_rate,
      } => {
        self.playback.apply(AudioEvent::Loaded {
          duration,
          sample_rate,
        });
        if !was_loading {
          return Vec::new();
        }
        self.player.loading = false;
        self.player.crossfade_pending = false;
        self.playback.is_playing = !std::mem::take(&mut self.advanced_paused);
        self.player.not_found = 0;
        self.resume_loaded();
        self.jam_on_loaded();
        let mut effects = vec![self.state_effect(self.playback.is_playing)];
        effects.extend(self.jam_guest_loaded());
        if let Some(duration) = duration.filter(|duration| duration.as_secs() > 1)
          && !self.blind_active()
          && self.fill_duration(duration.as_secs_f64().round())
        {
          effects.push(self.data_changed());
        }
        effects
      }
      AudioEvent::Ended => self.track_ended(),
      // Another load is on its way: the engine leaves this track for it.
      AudioEvent::Advanced { .. } if was_loading => Vec::new(),
      AudioEvent::Advanced { id } => self.advanced(id),
      // The track being played keeps its level: this one is for the next time.
      AudioEvent::Loudness { key, lkfs } => {
        if !self.private() && !self.unmeasured.contains(&*key) && self.loudness.record(&key, lkfs) {
          vec![self.loudness_write()]
        } else {
          Vec::new()
        }
      }
      AudioEvent::VocalsMono => match self.restore_vocals() {
        Some(restore) => vec![
          restore,
          toast_effect("This track is in mono: its vocals cannot be lowered"),
        ],
        // Restored meanwhile: nothing to tell.
        None => Vec::new(),
      },
      AudioEvent::Error(AudioError::NoDevice) => self.device_lost(),
      AudioEvent::Error(AudioError::Stopped) => self.sound_stopped(),
      AudioEvent::DeviceChanged(device) => {
        self.playback.apply(AudioEvent::DeviceChanged(device));
        // A reopened output has forgotten the prepared track: it is asked for again.
        let mut effects: Vec<Effect> = self.drop_ahead().into_iter().collect();
        effects.extend(self.device_back());
        effects
      }
      AudioEvent::Error(err) => {
        let (origin, platform) = self.track_origin();
        tracing::warn!(
          error = %audio_error_text(&err),
          position_s = self.playback.position.as_secs(),
          origin,
          platform,
          "audio engine error"
        );
        self.playback.apply(AudioEvent::Error(err));
        self.stream_failed()
      }
      AudioEvent::Buffering(buffering) => {
        if buffering != self.playback.buffering {
          tracing::warn!(
            buffering,
            position_s = self.playback.position.as_secs(),
            "buffering"
          );
        }
        self.playback.apply(AudioEvent::Buffering(buffering));
        Vec::new()
      }
    }
  }

  /// Duration read from the stream for a track that has none (`loadedmetadata`). Returns `true` if data changed.
  fn fill_duration(&mut self, duration: f64) -> bool {
    let Some(current) = self.player.current.clone() else {
      return false;
    };
    let platform = self.platform();
    let mut changed = false;
    let fill = |track: &mut Track| {
      if track.duration.unwrap_or(0.0) <= 0.0 && track.is_same(&current, &platform) {
        track.duration = Some(duration);
        true
      } else {
        false
      }
    };
    for list in [
      &mut self.data.local_files,
      &mut self.data.favorites,
      &mut self.data.history,
    ]
    .into_iter()
    .chain(
      self
        .data
        .playlists
        .iter_mut()
        .map(|playlist| &mut playlist.tracks),
    ) {
      for track in list.iter_mut() {
        changed |= fill(track);
      }
    }
    self.player.queue.iter_mut().for_each(|track| {
      fill(track);
    });
    if let Some(track) = &mut self.player.current {
      fill(track);
    }
    changed
  }

  fn track_ended(&mut self) -> Vec<Effect> {
    let Some(track) = self.player.current.clone() else {
      self.playback.is_playing = false;
      return Vec::new();
    };
    let step = self
      .player
      .ended(self.playback.position, self.duration_secs());
    self.end_step(&track, step)
  }

  /// What the end of `track`, the current one, asks for.
  pub(crate) fn end_step(&mut self, track: &Track, step: EndStep) -> Vec<Effect> {
    let duration = self.duration_secs();
    // The rest of a cut stream belongs to the same listen.
    let mut effects = match step {
      EndStep::Recover(_) => Vec::new(),
      EndStep::Restart | EndStep::Next => self.close_listen(End::Ended),
    };
    effects.extend(match step {
      EndStep::Restart | EndStep::Next if self.sleep_at_end() => self.sleep_stop(),
      // For a jam guest, the host decides what comes next.
      EndStep::Restart | EndStep::Next if self.jam_is_guest() => {
        self.playback.is_playing = false;
        Vec::new()
      }
      EndStep::Restart => {
        self.jam_on_restart();
        self.player.token += 1;
        self.player.track_gen += 1;
        self.player.loading = true;
        self.playback = playback_reset(&self.playback);
        vec![self.resolve_effect(track, Duration::ZERO, None, false)]
      }
      EndStep::Recover(position) => {
        tracing::warn!(
          position_s = position.as_secs(),
          "premature end: resolving again"
        );
        self.player.token += 1;
        self.player.loading = true;
        vec![self.retry_effect(track, position)]
      }
      EndStep::Next => {
        tracing::info!(
          position_s = self.playback.position.as_secs(),
          duration_s = duration as u64,
          "track ended: next"
        );
        self.playback.is_playing = false;
        self.go_next(true, None)
      }
    });
    effects
  }

  /// No output device: pause, without resolving the stream again (Riff: `pauseSmooth`
  /// on `devicechange`). The engine reports the error once per failure and resumes by itself on return.
  fn device_lost(&mut self) -> Vec<Effect> {
    self.playback.apply(AudioEvent::Error(AudioError::NoDevice));
    self.playback.resume_on_device = self.playback.is_playing || self.player.loading;
    self.player.loading = false;
    self.playback.is_playing = false;
    vec![
      toast_effect_kind("No audio output device", ToastKind::Error),
      self.state_effect(false),
    ]
  }

  /// The audio engine is gone: nothing is retried nor skipped, which would loop through the queue.
  fn sound_stopped(&mut self) -> Vec<Effect> {
    self.playback.apply(AudioEvent::Error(AudioError::Stopped));
    self.playback.resume_on_device = false;
    self.playback.is_playing = false;
    self.playback.buffering = false;
    self.player.loading = false;
    vec![
      toast_effect_kind("Sound stopped working. Restart Riff.", ToastKind::Error),
      self.state_effect(false),
    ]
  }

  /// Device back: the engine resumes playback if it was playing when the device was lost
  /// (`retry_output`, `resume_playing`). The application state follows.
  fn device_back(&mut self) -> Vec<Effect> {
    let resume = std::mem::take(&mut self.playback.resume_on_device);
    if !resume || self.playback.is_playing || self.player.loading {
      return Vec::new();
    }
    self.playback.is_playing = true;
    vec![self.state_effect(true)]
  }

  /// Origin of the current track for the log: never the title or the artist.
  fn track_origin(&self) -> (&'static str, &str) {
    match self.player.current.as_ref() {
      None => ("none", "-"),
      Some(track) if track.is_local() => ("local", "local"),
      Some(track) => ("online", track.platform.as_deref().unwrap_or("unknown")),
    }
  }

  /// `recoverCurrentStream`.
  fn stream_failed(&mut self) -> Vec<Effect> {
    let position = self.playback.position;
    if self.player.retry_stream()
      && let Some(track) = self.player.current.clone()
    {
      tracing::warn!(
        attempt = self.player.stream_retries,
        position_s = position.as_secs(),
        "interrupted stream: resolving again"
      );
      return vec![self.retry_effect(&track, position)];
    }
    self.player.loading = false;
    self.playback.is_playing = false;
    let local = self.player.current.as_ref().is_some_and(Track::is_local);
    tracing::warn!(
      retries = self.player.stream_retries,
      local,
      "flux interrompu : abandon"
    );
    let message = if local {
      "File missing from library"
    } else {
      "Could not load audio stream"
    };
    vec![toast_effect_kind(message, ToastKind::Error)]
  }

  fn volume_effect(&mut self) -> Vec<Effect> {
    vec![
      Effect::AudioMix(self.data.volume, self.data.muted),
      self.data_changed(),
    ]
  }

  /// Player messages.
  pub fn update_player(&mut self, message: PlayerMessage) -> Vec<Effect> {
    if matches!(
      message,
      PlayerMessage::Next
        | PlayerMessage::Prev
        | PlayerMessage::SeekRelease
        | PlayerMessage::SeekBy(_)
    ) && let Some(refused) = self.blind_unavailable()
    {
      self.ui.seek_preview = None;
      return refused;
    }
    match message {
      PlayerMessage::TogglePlay => {
        if let Some(effects) = self.sync_space() {
          effects
        } else if let Some(effects) = self.jam_toggle_play() {
          effects
        } else {
          self.toggle_play()
        }
      }
      PlayerMessage::Next => self.jam_step(false).unwrap_or_else(|| {
        let mut effects: Vec<Effect> = self.listen_skipped().into_iter().collect();
        effects.extend(self.go_next(false, None));
        effects
      }),
      PlayerMessage::Prev => self.jam_step(true).unwrap_or_else(|| self.go_prev()),
      PlayerMessage::ToggleShuffle => {
        if self.jam.is_some() {
          let on = !self.player.shuffle;
          return self.jam_divert(Op::Shuffle { on }).unwrap_or_default();
        }
        let on = !self.player.shuffle;
        self.set_player_shuffle(on);
        // A queue coming from a list carries that list's shuffle; otherwise the global setting.
        let known = self.player.scope.clone().filter(|scope| {
          scope == FAVORITES_SCOPE
            || scope.strip_prefix("pl:").is_some_and(|id| {
              self
                .data
                .playlists
                .iter()
                .any(|p| p.id.as_deref() == Some(id))
            })
        });
        match known {
          Some(scope) => self.data.set_shuffle_scope(&scope, self.player.shuffle),
          None => self.data.shuffle = self.player.shuffle,
        }
        vec![self.data_changed()]
      }
      PlayerMessage::ToggleRepeat => {
        if self.jam.is_some() {
          let on = !self.player.repeat;
          return self.jam_divert(Op::Repeat { on }).unwrap_or_default();
        }
        self.player.repeat = !self.player.repeat;
        self.data.repeat = self.player.repeat;
        vec![self.data_changed()]
      }
      PlayerMessage::SeekPreview(_) if self.blind_active() => Vec::new(),
      PlayerMessage::SeekPreview(seconds) => {
        self.ui.seek_preview = Some(seconds);
        Vec::new()
      }
      PlayerMessage::SeekRelease => self
        .ui
        .seek_preview
        .take()
        .map_or_else(Vec::new, |seconds| {
          let target = Duration::from_secs_f32(seconds.max(0.0));
          if let Some(effects) = self.jam_seek(target) {
            return effects;
          }
          self.playback.position = target;
          vec![Effect::AudioSeek(target)]
        }),
      PlayerMessage::SeekBy(delta) => {
        if self.player.current.is_none() {
          return Vec::new();
        }
        let target = (self.playback.position.as_secs_f64() + f64::from(delta))
          .clamp(0.0, self.duration_secs().max(0.0));
        let target = Duration::from_secs_f64(target);
        if let Some(effects) = self.jam_seek(target) {
          return effects;
        }
        self.playback.position = target;
        vec![Effect::AudioSeek(target)]
      }
      PlayerMessage::Volume(volume) => {
        self.data.volume = volume.clamp(0.0, 1.0);
        if self.data.volume > 0.0 {
          self.data.muted = false;
        }
        self.volume_effect()
      }
      PlayerMessage::VolumeBy(delta) => {
        let step = if delta > 0.0 {
          VOLUME_STEP
        } else {
          -VOLUME_STEP
        };
        self.data.volume = ((self.data.volume + step) * 100.0)
          .round()
          .clamp(0.0, 100.0)
          / 100.0;
        if self.data.volume > 0.0 {
          self.data.muted = false;
        }
        self.volume_effect()
      }
      PlayerMessage::ToggleMute => {
        self.data.muted = !self.data.muted;
        self.volume_effect()
      }
      PlayerMessage::NextResolved { id, result } => self.next_resolved(id, result),
      PlayerMessage::Prepared { id, result } => self.ready_resolved(id, result),
      PlayerMessage::Resolved {
        token,
        start,
        crossfade,
        result,
      } => {
        if token != self.player.token {
          return Vec::new();
        }
        match result {
          Ok(Playable { source, loudness }) => {
            self.player.resolve_failures = 0;
            self.reserve.sounded();
            let (level, write) = self.track_level(loudness);
            let source = SourceEffect(source);
            let mut effects: Vec<Effect> = write.into_iter().collect();
            effects.push(match crossfade {
              Some(seconds) => Effect::AudioCrossfade(source, seconds, level),
              None => Effect::AudioLoadSource(source, start, level),
            });
            effects
          }
          Err(error) => {
            let reason = error.to_string();
            let (origin, platform) = self.track_origin();
            tracing::warn!(
              reason = %riff_core::logging::redact_urls(&reason),
              origin,
              platform,
              "stream resolution failed"
            );
            self.player.loading = false;
            self.player.crossfade_pending = false;
            self.playback.is_playing = false;
            if self.blind_active() {
              // A guest has no spare track: it tells the host and waits for the next extract.
              return if self.jam_is_guest() {
                self.jam_resolve_failed()
              } else {
                self.blind_fail()
              };
            }
            match error {
              ResolveError::NotFound | ResolveError::SignedIn | ResolveError::Gone => {
                return self.track_not_found(&error, crossfade);
              }
              ResolveError::Refused => return self.connection_refused(crossfade),
              ResolveError::Failed(_) => {}
            }
            if self.jam_is_guest() {
              return self.jam_resolve_failed();
            }
            if let Some(effects) = self.resume_failed() {
              return effects;
            }
            if let Some(effects) = self.offline_skip(crossfade) {
              return effects;
            }
            if let Some(effects) = self.resolve_failed_retry(start, crossfade) {
              return effects;
            }
            self.player.resolve_failures = 0;
            let mut effects = self
              .ask_yt_dlp_to_play(&reason, start)
              .unwrap_or_else(|| vec![toast_effect_kind(&reason, ToastKind::Error)]);
            effects.extend(self.close_listen(End::Error));
            effects.extend(self.jam_resolve_failed());
            effects
          }
        }
      }
      PlayerMessage::AutoplayReady(found) => self.autoplay_ready(*found),
      PlayerMessage::PlayMyWave => self.play_my_wave(),
      // Fallback: same startup as opening the window (proxy and device before any stream).
      PlayerMessage::Resume => self.start_or_hold(),
      PlayerMessage::ResumeRetry(token) => self.resume_retry(token),
      PlayerMessage::Woke => self.woke(),
      PlayerMessage::ResolveRetry {
        token,
        start,
        crossfade,
      } => self.resolve_retry(token, start, crossfade),
    }
  }

  /// Body of "previous": restarts the track or goes back to the previous one.
  pub(crate) fn go_prev(&mut self) -> Vec<Effect> {
    let platform = self.platform();
    let in_jam = self.jam.is_some();
    let data = &self.data;
    match self
      .player
      .prev(self.playback.position, &platform, &|track| {
        !in_jam && data.is_blocked(track)
      }) {
      PrevStep::Nothing => Vec::new(),
      PrevStep::Restart => {
        self.playback.position = Duration::ZERO;
        vec![Effect::AudioSeek(Duration::ZERO)]
      }
      PrevStep::Play(_) => self.start_current(None),
    }
  }

  pub(crate) fn toggle_play(&mut self) -> Vec<Effect> {
    // The track given back by a blind test is not loaded yet: it resumes where it was.
    if self.jam.is_none() && self.resume_armed() {
      return self.resume_start();
    }
    if self.player.current.is_none() {
      return self.start_radio(false);
    }
    if self.player.loading {
      return Vec::new();
    }
    // An explicit choice during the failure replaces the automatic resume.
    self.playback.resume_on_device = false;
    if self.playback.is_playing {
      self.playback.is_playing = false;
      return vec![Effect::AudioPause, self.state_effect(false)];
    }
    // After a track ends, no voice is left: reload. An extract never does.
    if !self.blind_active()
      && (self.playback.duration.is_none()
        || self.duration_secs() - self.playback.position.as_secs_f64() < 0.5)
    {
      // Given back by the blind test of a jam: not loaded, but its position is shown.
      let at = match self.playback.duration {
        None => self.playback.position,
        Some(_) => Duration::ZERO,
      };
      let mut effects = self.close_listen(if self.playback.duration.is_some() {
        End::Ended
      } else {
        End::Stop
      });
      self.listen = None;
      // Marks the track as loading: without it, the engine would play while the bar says paused.
      self.player.restart_current();
      effects.extend(if at.is_zero() {
        self.start_current(None)
      } else {
        self.start_current_at(at)
      });
      return effects;
    }
    // "Next" led nowhere: the same listen goes on.
    if !self.ui.radio_waiting && !self.ui.autoplay_waiting {
      self.leave_listen(None);
    }
    self.playback.is_playing = true;
    vec![Effect::AudioPlay, self.state_effect(true)]
  }

  /// The "For you" row becomes a radio.
  fn start_radio(&mut self, my_wave: bool) -> Vec<Effect> {
    // A song blocked since the row was made does not enter the queue.
    let queue: Vec<Track> = self
      .song_tracks()
      .iter()
      .filter(|track| !self.data.is_blocked(track))
      .cloned()
      .collect();
    let Some(first) = queue.first().cloned() else {
      return Vec::new();
    };
    if let Some(blocked) = self.jam_unavailable() {
      return blocked;
    }
    self.replace_queue(first, queue, 0, None);
    self.player.came_from(Origin::ForYou);
    self.player.radio_origin = Origin::ForYou;
    self.player.radio = true;
    self.player.my_wave = my_wave;
    self.player.radio_seed = None;
    self.player.radio_continuation = None;
    self.player.radio_gen = self.player.radio_gen.wrapping_add(1);
    self.ui.radio_loading = false;
    self.start_current(None)
  }

  /// "Radio" of "For you": the row, then more without end. An empty row is asked for first.
  fn play_my_wave(&mut self) -> Vec<Effect> {
    if let Some(blocked) = self.jam_unavailable() {
      return blocked;
    }
    if self
      .song_tracks()
      .iter()
      .any(|track| !self.data.is_blocked(track))
    {
      let mut effects = self.start_radio(true);
      effects.push(toast_effect("Playing For you"));
      return effects;
    }
    if self.ui.home.songs_busy {
      self.ui.home.radio_wanted = true;
      return Vec::new();
    }
    self.generate_song_mixes(true);
    self.ui.home.radio_wanted = self.ui.home.songs_busy;
    // The section is there, so the engine failed.
    if !self.ui.home.songs_busy && self.home_section_shown(FOR_YOU) {
      return vec![toast_effect("Couldn't load recommendations")];
    }
    Vec::new()
  }

  /// After the first screen: home, without network before.
  pub(crate) fn start_home(&mut self) -> Vec<Effect> {
    if self.ui.home.started {
      return Vec::new();
    }
    self.ui.home.started = true;
    let mut effects = Vec::new();
    // A list without YouTube ids comes from the old charts.
    self.ui.home.trending = self
      .data
      .trending_cache
      .iter()
      .flat_map(|cache| &cache.tracks)
      .filter(|track| track.id.as_deref().is_some_and(is_video_id))
      .filter(|track| !self.data.is_blocked(track))
      .cloned()
      .collect();
    effects.push(Effect::CheckNetwork);
    effects.extend(self.home_loads());
    self.now_ask();
    effects.extend(self.lastfm_daily());
    if self.screen == Screen::Explore {
      self.explore_opened();
      effects.extend(self.explore_loads());
    }
    // Favorite artists without image (`renderFavArtistsHome`).
    let missing: Vec<String> = self
      .data
      .followed_artists()
      .iter()
      .filter(|artist| artist.avatar.is_none())
      .map(|artist| artist.name.clone())
      .collect();
    effects.extend(missing.into_iter().take(ARTIST_META_MAX).map(|name| {
      let query = pairs(&[("name", &name), ("brief", "1")]);
      get_json(ReplyTag::ArtistMeta { name }, "/api/ytm/artist", query)
    }));
    effects
  }

  /// What the home fetches and does not have yet, or has too old: at launch and when the network comes back.
  pub(crate) fn home_loads(&mut self) -> Vec<Effect> {
    let mut effects = self.trending_loads();
    effects.extend(self.generate_mixes(false));
    self.generate_song_mixes(false);
    effects
  }

  /// The import box shows while it is not closed and no playlist exists (`initSpotifyPromo`).
  pub(crate) fn spotify_promo_visible(&self) -> bool {
    !self.settings.spotify_promo_dismissed && self.data.playlists.is_empty()
  }

  fn dismiss_spotify_promo(&mut self) -> Vec<Effect> {
    self.settings.spotify_promo_dismissed = true;
    self.save_settings()
  }

  /// Release notifications are on and there is someone to check.
  pub(crate) fn release_check_wanted(&self) -> bool {
    self.settings.release_check && !self.data.favorite_artists.is_empty()
  }

  /// Launch and timer trigger: only when a check is due.
  pub(crate) fn release_check_tick(&mut self) -> Vec<Effect> {
    if self.release_check_wanted() && self.data.release_check_due(self.clock.ms()) {
      self.start_release_check()
    } else {
      Vec::new()
    }
  }

  /// One check at a time, whatever the due date (explicit activation of the setting).
  pub(crate) fn start_release_check(&mut self) -> Vec<Effect> {
    if !self.settings.release_check || self.releases_checking {
      return Vec::new();
    }
    let Some(body) = self.data.release_request(self.clock.ms()) else {
      return Vec::new();
    };
    self.releases_checking = true;
    vec![post_json(ReplyTag::Releases, "/api/releases", &body)]
  }

  fn releases_reply(&mut self, result: Result<Value, String>) -> Vec<Effect> {
    self.releases_checking = false;
    let now = self.clock.ms();
    let found = match result {
      Ok(response) => self.data.apply_releases(&response, now),
      Err(_) => {
        self.data.release_check_failed(now);
        0
      }
    };
    let mut effects = vec![self.data_changed()];
    if found > 0 {
      let text = if found == 1 {
        self.i18n.t("1 new release from artists you follow")
      } else {
        self
          .i18n
          .t("{count} new releases from artists you follow")
          .replace("{count}", &found.to_string())
      };
      effects.push(toast_effect_kind(&text, ToastKind::Info));
    }
    effects
  }

  pub(crate) fn today(&self) -> String {
    let now = self.clock.moment();
    library::local_day(now.ms, i64::from(now.offset_minutes))
  }

  /// `generateDailyMixes`.
  /// A refresh, or a new day, with mixes on screen prepares the new ones aside.
  fn generate_mixes(&mut self, refresh: bool) -> Vec<Effect> {
    if !self.home_section_shown(DAILY_MIXES) {
      return Vec::new();
    }
    let today = self.today();
    let cached =
      self.data.daily_mixes.as_ref().is_some_and(|mixes| {
        mixes.day.as_deref() == Some(today.as_str()) && !mixes.mixes.is_empty()
      });
    if (cached && !refresh) || self.ui.home.mixes_busy {
      return Vec::new();
    }
    let profile = self.data.taste_profile(40, self.clock.ms());
    let artists = daily_mixes::rank_artists(&profile);
    if artists.is_empty() {
      return Vec::new();
    }
    let avoid = self.data.wave_avoid(self.clock.ms());
    let job = daily_mixes::Job {
      artists,
      rules: song_mixes::Rules::new(&self.data, &self.stats, &avoid),
    };
    self.ui.home.mixes_busy = true;
    let empty = DailyMixes {
      day: Some(today.clone()),
      mixes: Vec::new(),
    };
    if self
      .data
      .daily_mixes
      .as_ref()
      .is_some_and(|mixes| !mixes.mixes.is_empty())
    {
      self.ui.home.mixes_next = Some(empty);
    } else {
      self.ui.home.mixes_planned = job.planned();
      // `renderMadeForYou` after `planMixes`: the reserved cards are recreated.
      self.recreate_made_spinners();
      self.data.daily_mixes = Some(empty);
    }
    vec![Effect::GenerateMixes {
      day: today,
      job: Box::new(job),
    }]
  }

  /// Opens an album: tracks provided (local files, mix), otherwise requested from the core.
  pub(crate) fn open_album(
    &mut self,
    album: SavedAlbum,
    tracks: Option<Vec<Track>>,
    grid: Vec<String>,
  ) -> Vec<Effect> {
    self.ui.album.run += 1;
    let run = self.ui.album.run;
    self.ui.lists.remove(&ListId::Album);
    self.ui.forget_row_focus();
    self.ui.album.grid_covers = grid;
    self.ui.album.error = None;
    self.ui.album.loading_more = false;
    self.ui.album.shared = None;
    self.ui.search.history_open = false;
    let mut effects = self.update(crate::app::Message::Navigate(Screen::Album));
    let request = album_tracks_request(ReplyTag::AlbumTracks { run }, &album, false);
    self.ui.album.album = album;
    match tracks {
      Some(tracks) => {
        self.ui.album.tracks = tracks;
        self.ui.album.loading = false;
        self.entered_rows(Screen::Album);
      }
      None => {
        self.ui.album.tracks = Vec::new();
        self.ui.album.loading = true;
        effects.push(request);
      }
    }
    effects
  }

  /// The page of a shared playlist. Its link may come from anyone: nothing is saved nor played.
  pub(crate) fn open_shared_list(&mut self, list: SharedList) -> Vec<Effect> {
    // A link can come from outside while a menu or the playback panel covers the page.
    self.close_menu();
    self.close_expanded();
    let album = SavedAlbum {
      title: Some(list.name().to_string()),
      kind: Some("Playlist".to_string()),
      ..SavedAlbum::default()
    };
    let mut effects = self.open_album(album, Some(Vec::new()), Vec::new());
    self.ui.album.loading = true;
    effects.push(post_json(
      ReplyTag::SharedTracks {
        run: self.ui.album.run,
      },
      "/api/ytm-songs",
      // Each video that no longer exists costs several requests: a link made of them must stay cheap.
      &json!({ "ids": list.ids(), "maxRequests": SHARED_MAX_REQUESTS }),
    ));
    self.ui.album.shared = Some(list);
    self.ui.album.kept = None;
    effects
  }

  fn shared_reply(&mut self, run: u64, result: Result<Value, String>) -> Vec<Effect> {
    if run != self.ui.album.run {
      return Vec::new();
    }
    let Some(asked) = self.ui.album.shared.as_ref().map(|list| list.ids().len()) else {
      return Vec::new();
    };
    self.ui.album.loading = false;
    let mut tracks = album_payload(result).map_or_else(|_| Vec::new(), |v| tracks_of(&v["tracks"]));
    tracks.truncate(asked);
    if tracks.is_empty() {
      self.ui.album.error = Some("This playlist could not be loaded".to_string());
      return Vec::new();
    }
    let missing = asked - tracks.len();
    self.ui.album.album.cover = tracks.iter().find_map(Track::thumb_url);
    self.ui.album.grid_covers = crate::screens::home::grid_covers(&tracks);
    self.ui.album.tracks = tracks;
    self.entered_rows(Screen::Album);
    if missing == 0 {
      return Vec::new();
    }
    vec![toast_effect(&self.i18n.count(
      missing,
      "1 track could not be loaded",
      "{count} tracks could not be loaded",
    ))]
  }

  /// The heart of a shared list: a local playlist of it, opened, and the same one again from the same page. Nothing
  /// to keep before its tracks are there.
  pub(crate) fn save_shared_list(&mut self) -> Vec<Effect> {
    if self.ui.album.tracks.is_empty() {
      return Vec::new();
    }
    if let Some(kept) = self.ui.album.kept.clone()
      && self.data.playlist(&kept).is_some()
    {
      return self.open_playlist(kept);
    }
    let name = self.ui.album.album.title.clone().unwrap_or_default();
    let tracks = self.ui.album.tracks.clone();
    let now = self.clock.ms();
    let unique = self.next_unique();
    let Some(id) = self.data.create_playlist(&name, tracks, now, unique) else {
      return Vec::new();
    };
    let mut effects = vec![
      self.data_changed(),
      toast_effect_kind("Playlist saved", ToastKind::Success),
    ];
    self.ui.album.kept = Some(id.clone());
    effects.extend(self.open_playlist(id));
    effects
  }

  fn album_reply(&mut self, run: u64, result: Result<Value, String>) -> Vec<Effect> {
    if run != self.ui.album.run {
      return Vec::new();
    }
    self.ui.album.loading = false;
    if let Ok(value) = &result
      && self.ui.album.album.title.is_none()
    {
      // Opened by a link: its id was all that was known. A failure may still name the album.
      let found = |key: &str| {
        value["album"][key]
          .as_str()
          .filter(|text| !text.is_empty())
          .map(str::to_string)
      };
      let album = &mut self.ui.album.album;
      album.title = found("title");
      album.artist = album.artist.take().or_else(|| found("artist"));
      album.cover = album.cover.take().or_else(|| found("cover"));
    }
    let value = match album_payload(result) {
      Ok(value) => value,
      Err(reason) => {
        self.ui.album.error = Some(reason);
        return Vec::new();
      }
    };
    let mut album = self.ui.album.album.clone();
    if album.is_linked() {
      // Kept under its YouTube Music id, as from a search: the one of the link goes no further.
      album.id = value["album"]["id"]
        .as_str()
        .filter(|id| is_collection_id(id))
        .map(str::to_string);
    }
    let mut effects = self.remember_album_id(&mut album, &value);
    self.ui.album.tracks = self.album_tracks_from(&value, &mut album);
    self.ui.album.album = album;
    self.entered_rows(Screen::Album);
    if let Some(token) = value["continuation"]
      .as_str()
      .filter(|token| !token.is_empty())
    {
      self.ui.album.loading_more = true;
      effects.push(get_json(
        ReplyTag::AlbumMore { run },
        "/api/ytm/playlist",
        pairs(&[("continuation", token)]),
      ));
    }
    effects
  }

  /// The tracks that follow the first page, added below: the rows already there do not move.
  fn album_more_reply(&mut self, run: u64, result: Result<Value, String>) -> Vec<Effect> {
    if run != self.ui.album.run || !self.ui.album.loading_more {
      return Vec::new();
    }
    self.ui.album.loading_more = false;
    let value = result.unwrap_or_default();
    let first = self.ui.album.tracks.len();
    let last = self
      .ui
      .album
      .tracks
      .last()
      .and_then(|track| track.extra.get("no")?.as_u64())
      .unwrap_or(first as u64);
    let mut more = self.album_tracks_from(&value, &mut self.ui.album.album.clone());
    for (number, track) in (last + 1..).zip(&mut more) {
      track.extra.insert("no".to_string(), number.into());
    }
    self.ui.album.tracks.append(&mut more);
    self.entered_more_rows(Screen::Album, first);
    if success(&value) && value["complete"].as_bool() == Some(true) {
      return Vec::new();
    }
    vec![toast_effect_kind(
      "Failed to load album tracks",
      ToastKind::Error,
    )]
  }

  /// The YouTube Music id an album opened under, kept beside its own id, in the library too if it is saved.
  pub(crate) fn remember_album_id(&mut self, album: &mut SavedAlbum, value: &Value) -> Vec<Effect> {
    let Some(found) = value["album"]["id"]
      .as_str()
      .filter(|id| is_collection_id(id))
    else {
      return Vec::new();
    };
    let changed = self.data.set_album_ytm_id(album, found);
    if album.id.as_deref() != Some(found) {
      album.ytm_id = Some(found.to_string());
    }
    if changed {
      vec![self.data_changed()]
    } else {
      Vec::new()
    }
  }

  /// Tracks of an `/api/ytm/album` reply, completed from `album`, which takes the artist and year of the reply.
  pub(crate) fn album_tracks_from(&self, value: &Value, album: &mut SavedAlbum) -> Vec<Track> {
    if let Some(artist) = value["album"]["artist"]
      .as_str()
      .filter(|artist| !artist.is_empty())
    {
      album.artist = Some(artist.to_string());
    }
    if let Some(year) = value["album"]["year"]
      .as_str()
      .filter(|year| !year.is_empty())
    {
      album.year = Some(year.to_string());
    }
    let album_id = album.id.clone().unwrap_or_default();
    let album_artist = album.artist.clone().unwrap_or_default();
    let mut tracks = tracks_of(&value["tracks"]);
    for (index, track) in tracks.iter_mut().enumerate() {
      if track.url.as_deref().unwrap_or("").is_empty() && !track.is_local() {
        track.id = Some(format!("alb_{album_id}_{index}"));
      }
      if track.artist.as_deref().unwrap_or("").is_empty() {
        track.artist = Some(if album_artist.is_empty() {
          "Unknown artist".to_string()
        } else {
          album_artist.clone()
        });
      }
      // A playlist is not the album of its tracks.
      if album.list_kind() != AlbumKind::Playlist {
        track.album.clone_from(&album.title);
      }
      let ms = track
        .extra
        .get("durationMs")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
      if track.duration.unwrap_or(0.0) <= 0.0 && ms > 0.0 {
        track.duration = Some((ms / 1000.0).round());
      }
      let cover = track
        .cover
        .clone()
        .or_else(|| track.thumbnail.clone())
        .or_else(|| album.cover.clone());
      track.cover.clone_from(&cover);
      track.thumbnail = track.thumbnail.clone().or(cover);
      if track.platform.as_deref().unwrap_or("").is_empty() {
        track.platform = Some("ytmusic".to_string());
      }
      let title = library::strip_featuring(track.title.as_deref().unwrap_or(""));
      let main = library::split_artists(track.artist.as_deref().unwrap_or(""))
        .into_iter()
        .next()
        .unwrap_or_default();
      track.search_query = Some(format!("{main} {title}").trim().to_string());
      self.data.apply_rename(track);
    }
    tracks
  }

  /// `openArtistProfile`. A followed artist opens by the id already found.
  pub(crate) fn open_artist(&mut self, name: &str) -> Vec<Effect> {
    let clean = library::clean_artist_name(name);
    let id = self.data.followed_ytm_id(&clean).map(str::to_string);
    self.show_artist(&clean, id)
  }

  /// The page of the artist of this YouTube Music id, or of this name.
  pub(crate) fn show_artist(&mut self, name: &str, id: Option<String>) -> Vec<Effect> {
    let clean = library::clean_artist_name(name);
    let by_id_only = clean.is_empty() && id.as_deref().is_some_and(is_artist_id);
    if clean.is_empty() && !by_id_only || clean.eq_ignore_ascii_case("unknown artist") {
      return Vec::new();
    }
    let run = self.ui.artist.run + 1;
    self.ui.artist = crate::ui::ArtistView {
      name: clean.clone(),
      ytm_id: id.clone(),
      loading: true,
      run,
      ..Default::default()
    };
    self.ui.search.history_open = false;
    self.ui.lists.remove(&ListId::Artist);
    self.ui.lists.remove(&ListId::ArtistVideos);
    self.ui.forget_row_focus();
    // A title of the artist tells namesakes apart: of no use once the id is known.
    let hint = self
      .player
      .current
      .as_ref()
      .filter(|_| id.is_none())
      .and_then(|track| track.title.clone())
      .unwrap_or_default();
    let mut effects = self.update(crate::app::Message::Navigate(Screen::Artist));
    if self.artist_motion.enabled {
      // `renderM3Loader(el.artistTracksList)`: the loader restarts on each opening.
      self.now = Instant::now();
      self.artist_motion.start_loader(self.now);
    }
    effects.push(get_json(
      ReplyTag::Artist { run },
      "/api/ytm/artist",
      pairs(&[
        ("id", id.as_deref().unwrap_or("")),
        ("name", &clean),
        ("hintTrack", &hint),
      ]),
    ));
    effects
  }

  fn artist_reply(&mut self, run: u64, result: Result<Value, String>) -> Vec<Effect> {
    if run != self.ui.artist.run {
      return Vec::new();
    }
    let value = result.unwrap_or_default();
    if !success(&value) || !value["artist"].is_object() {
      self.artist_unavailable(value["notFound"].as_bool() != Some(true));
      return Vec::new();
    }
    let artist = &value["artist"];
    let text = |key: &str| {
      artist[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    };
    let fans = artist["fans"].as_f64().unwrap_or(0.0);
    let fans_line = if fans > 0.0 {
      self
        .i18n
        .t("{n} monthly listeners")
        .replace("{n}", &self.i18n.number(fans as u64))
    } else {
      String::new()
    };
    let view = &mut self.ui.artist;
    view.loading = false;
    if view.name.is_empty() {
      view.name = library::clean_artist_name(&text("name").unwrap_or_default());
    }
    view.ytm_id = text("id").or(view.ytm_id.take());
    view.radio_id = text("radioId");
    view.songs_id = text("songsId");
    view.verified = artist["isVerified"].as_bool().unwrap_or(false);
    let badge_shown = view.verified && self.screen == Screen::Artist;
    view.fans = fans;
    view.fans_line = fans_line;
    view.avatar = text("avatar");
    view.banner = text("banner").or_else(|| view.avatar.clone());
    view.bio = strip_tags(artist["bio"].as_str().unwrap_or(""))
      .trim()
      .to_string();
    view.tracks = artist_tracks(&artist["tracks"]);
    view.videos = artist_tracks(&artist["videos"]);
    view.albums = lists_of(&artist["albums"]);
    view.singles = lists_of(&artist["singles"]);
    view.playlists = lists_of(&artist["playlists"]);
    view.related = artist["related"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(artist_of)
      .collect();
    view.albums_more = releases_more(&artist["albumsMore"]);
    view.singles_more = releases_more(&artist["singlesMore"]);
    let name = view.name.clone();
    let (avatar, fans, id) = (
      view.avatar.clone(),
      Some(view.fans).filter(|fans| *fans > 0.0),
      view.ytm_id.clone().filter(|_| is_sure(artist)),
    );
    // `renderTracks(el.artistTracksList, ...)`: the rows are created when the page arrives.
    self.entered_rows(Screen::Artist);
    if badge_shown && self.artist_motion.enabled {
      // `classList.toggle('hidden', !isVerified)`: the badge becomes visible, its cycle starts from zero.
      self.now = Instant::now();
      self.artist_motion.start_badge(self.now);
    }
    if self.data.is_followed(&name) {
      self
        .data
        .update_artist_meta(&name, avatar, fans, id.as_deref());
      return vec![self.data_changed()];
    }
    Vec::new()
  }

  /// Artist not found, or no network: the tracks of the library instead. `retry`: asking again may help.
  fn artist_unavailable(&mut self, retry: bool) {
    let tracks = self.data.tracks_by(&self.ui.artist.name);
    let view = &mut self.ui.artist;
    view.loading = false;
    view.failed = true;
    view.retry = retry;
    view.expanded = true;
    view.tracks = tracks;
    self.entered_rows(Screen::Artist);
  }

  /// "Show all" of "Popular Songs": the whole list is asked at the first press.
  fn toggle_artist_songs(&mut self) -> Vec<Effect> {
    let view = &mut self.ui.artist;
    if view.songs_loading {
      return Vec::new();
    }
    if !view.expanded
      && !view.all_songs
      && let Some(id) = &view.songs_id
    {
      let request = songs_request(ReplyTag::ArtistSongs { run: view.run }, id);
      view.songs_loading = true;
      return vec![request];
    }
    view.expanded = !view.expanded;
    self.entered_rows(Screen::Artist);
    Vec::new()
  }

  fn artist_songs_reply(&mut self, run: u64, result: Result<Value, String>) -> Vec<Effect> {
    if run != self.ui.artist.run {
      return Vec::new();
    }
    let view = &mut self.ui.artist;
    view.songs_loading = false;
    let Ok(value) = album_payload(result) else {
      return vec![toast_effect_kind(
        "Failed to load album tracks",
        ToastKind::Error,
      )];
    };
    view.tracks = artist_tracks(&value["tracks"]);
    view.all_songs = true;
    view.expanded = true;
    self.entered_more_rows(Screen::Artist, ARTIST_ROWS);
    Vec::new()
  }

  /// "Show all" of the albums or singles turns the row into a grid of the whole discography.
  fn toggle_artist_shelf(&mut self, shelf: ArtistShelf) -> Vec<Effect> {
    let view = &mut self.ui.artist;
    let Some(grid) = view.grids.get_mut(shelf as usize) else {
      return Vec::new();
    };
    *grid = !*grid;
    self.ui.card_hover = None;
    let run = view.run;
    match view.more(shelf) {
      Some(more) if view.grid(shelf) && !more.loaded => vec![get_json(
        ReplyTag::ArtistReleases { run, shelf },
        "/api/ytm/artist/releases",
        pairs(&[("id", &more.id), ("params", &more.params)]),
      )],
      _ => Vec::new(),
    }
  }

  /// A failure keeps the cards already there.
  fn artist_releases_reply(&mut self, run: u64, shelf: ArtistShelf, result: Result<Value, String>) {
    let view = &mut self.ui.artist;
    let found = result.map_or_else(|_| Vec::new(), |value| lists_of(&value["items"]));
    if run != view.run || found.is_empty() {
      return;
    }
    let (lists, more) = match shelf {
      ArtistShelf::Albums => (&mut view.albums, &mut view.albums_more),
      ArtistShelf::Singles => (&mut view.singles, &mut view.singles_more),
      ArtistShelf::Playlists | ArtistShelf::Related => return,
    };
    *lists = found;
    if let Some(more) = more {
      more.loaded = true;
    }
  }

  pub(crate) fn track_command(&mut self, mut track: Track, command: TrackCommand) -> Vec<Effect> {
    if is_masked(&track)
      && let Some(refused) = self.blind_unavailable()
    {
      return refused;
    }
    if matches!(command, TrackCommand::Share) {
      self.adopt_chosen_video(&mut track);
    }
    let now = self.clock.ms();
    match command {
      TrackCommand::ToggleFavorite => {
        let liked = self.data.toggle_favorite(&track, now);
        self.entered_rows(Screen::Liked);
        let mut effects = self.ytm_rate(&track, if liked { Verb::Like } else { Verb::Clear });
        effects.push(self.data_changed());
        effects
      }
      TrackCommand::AddToPlaylist => self.open_modal(Modal::AddToPlaylist {
        tracks: vec![track],
      }),
      TrackCommand::AddToQueue if self.jam.is_some() => self.jam_add(vec![track], false),
      TrackCommand::PlayNext if self.jam.is_some() => self.jam_add(vec![track], true),
      TrackCommand::StartRadio => self.track_radio_from(track, Origin::Chosen),
      TrackCommand::PlayNext => self.queue_by_hand(vec![track], true),
      TrackCommand::AddToQueue => self.queue_by_hand(vec![track], false),
      TrackCommand::PinToSidebar => {
        let pinned = self.data.toggle_sidebar_pin(&track);
        vec![
          self.data_changed(),
          toast_effect(if pinned {
            "Pinned to sidebar"
          } else {
            "Unpinned from sidebar"
          }),
        ]
      }
      TrackCommand::PinToTop(scope) => {
        let pinned = self.data.toggle_pin(&scope, &track);
        self.entered_rows(Screen::Liked);
        self.entered_rows(Screen::PlaylistDetail);
        vec![
          self.data_changed(),
          toast_effect(if pinned {
            "Track pinned"
          } else {
            "Track unpinned"
          }),
        ]
      }
      TrackCommand::Download => {
        self.update_download(crate::download_ui::DownloadMessage::Open(Box::new(track)))
      }
      TrackCommand::Share => match library::share_url(&track) {
        Some(url) => {
          self.keep_listen(std::slice::from_ref(&track));
          vec![
            Effect::CopyText(url),
            toast_effect_kind("Share link copied to clipboard!", ToastKind::Success),
          ]
        }
        None => vec![toast_effect("No link to share for this track")],
      },
      TrackCommand::ShareImage => self.share_track(&track),
      TrackCommand::Rename => {
        let title = track.title.clone().unwrap_or_default();
        let artist = track.artist.clone().unwrap_or_default();
        self.open_modal(Modal::Rename {
          track: Box::new(track),
          title,
          artist,
        })
      }
      TrackCommand::Art => self.open_modal(Modal::TrackArt(Box::new(track))),
      TrackCommand::RemoveFromPlaylist => self.remove_playlist_tracks(std::slice::from_ref(&track)),
      TrackCommand::RemoveFromQueue(index) => {
        if self.jam.is_some() {
          return self.jam_remove_indices(&[index]);
        }
        self.player.remove_from_queue(&[index]);
        Vec::new()
      }
      TrackCommand::RemoveLocal => self.remove_local(std::slice::from_ref(&track)),
      TrackCommand::BlockTrack => {
        let was_current_blocked = self.is_current_blocked(UserData::is_track_blocked);
        let was_favorite = self.data.is_favorite(&track);
        let blocking = self.data.blocking_id(&track);
        let blocked = self.data.toggle_block_track(&track);
        // Blocking removes the track from favorites: same refresh as a normal removal.
        if blocked && was_favorite {
          self.entered_rows(Screen::Liked);
        }
        let mut effects = vec![
          self.data_changed(),
          toast_effect(if blocked {
            "Blocked track"
          } else {
            "Unblocked track"
          }),
        ];
        if blocked {
          effects.extend(self.ytm_rate(&track, Verb::Dislike));
        } else if blocking == track.id {
          // Another video of the same song can be the blocked one: the rating of this one is not touched.
          effects.extend(self.ytm_rate(&track, Verb::Clear));
        }
        if blocked {
          self.purge_blocked_from_home();
          effects.extend(
            self.skip_current_if_newly_blocked(was_current_blocked, UserData::is_track_blocked),
          );
        }
        effects
      }
      TrackCommand::BlockArtist => {
        let name = track.artist.clone().unwrap_or_default();
        self.block_artist(&name)
      }
      TrackCommand::OpenArtist(name) => self.open_artist(&name),
      TrackCommand::ChooseVersion => self.open_versions(track),
      TrackCommand::Why(row) => {
        let dialog = self.why_dialog(&track, row);
        self.update(crate::app::Message::OpenDialog(dialog, None))
      }
      TrackCommand::NotNow => self.refuse_song(&track, Refusal::NotNow(self.slot())),
      TrackCommand::Less => self.refuse_song(&track, Refusal::Less),
    }
  }

  fn open_versions(&mut self, mut track: Track) -> Vec<Effect> {
    self.adopt_chosen_video(&mut track);
    self.ui.versions_token += 1;
    let token = self.ui.versions_token;
    let query = stream::search_text(&track);
    let mut effects = self.open_modal(Modal::Versions {
      track: Box::new(track),
      token,
      found: VersionList::Loading,
    });
    effects.push(Effect::CoreJson {
      tag: ReplyTag::Versions { token },
      path: "/api/search",
      query: pairs(&[
        ("q", &query),
        ("platform", "ytmusic"),
        ("limit", &VERSIONS.to_string()),
        ("offset", "0"),
      ]),
      body: None,
      search: false,
    });
    effects
  }

  fn versions_reply(&mut self, token: u64, result: Result<Value, String>) -> Vec<Effect> {
    let Some(Modal::Versions {
      token: open, found, ..
    }) = &mut self.ui.modal
    else {
      return Vec::new();
    };
    if *open != token {
      return Vec::new();
    }
    *found = match result {
      Ok(value) if success(&value) && value["tracks"].is_array() => VersionList::Found(
        tracks_of(&value["tracks"])
          .into_iter()
          .filter(|track| track.id.as_deref().is_some_and(is_youtube_id))
          .take(VERSIONS)
          .collect(),
      ),
      Ok(value) => VersionList::Failed(
        value["error"]
          .as_str()
          .unwrap_or("Failed to load search results")
          .to_string(),
      ),
      Err(reason) => VersionList::Failed(reason),
    };
    Vec::new()
  }

  /// Writes the choice in every copy of the track, then restarts it if it is the current one.
  fn choose_version(&mut self, video: Option<&str>) -> Vec<Effect> {
    let Some(Modal::Versions { track, .. }) = &self.ui.modal else {
      return Vec::new();
    };
    let track = track.clone();
    let mut effects = self.close_modal();
    if track.chosen_video() == video {
      return effects;
    }
    let platform = self.platform();
    self.data.set_chosen_video(&track, video);
    let apply = |entry: &mut Track| {
      if entry.is_same(&track, &platform) {
        entry.set_chosen_video(video);
        // Chosen here and now: it replaces the video the jam came with.
        entry.jam_video = None;
      }
    };
    let ui = &mut self.ui;
    self
      .player
      .queue
      .iter_mut()
      .chain(&mut self.player.play_history)
      .chain(&mut self.player.current)
      .chain(ui.search.tracks_mut())
      .chain(&mut ui.album.tracks)
      .chain(&mut ui.artist.tracks)
      .chain(&mut ui.artist.videos)
      .chain(ui.home.now.tracks_mut())
      .for_each(apply);
    effects.push(self.data_changed());
    let current = self
      .player
      .current
      .clone()
      .filter(|current| current.is_same(&track, &platform));
    let Some(current) = current else {
      return effects;
    };
    if self.jam_is_guest() {
      // The host owns the position and the order: only the stream changes here.
      self.player.token += 1;
      self.player.loading = true;
      effects.push(Effect::AudioPause);
      effects.push(self.resolve_effect(&current, self.playback.position, None, false));
    } else {
      self.player.restart_current();
      effects.extend(self.start_current(None));
    }
    effects
  }

  /// The current track is blocked according to `blocked`: `is_track_blocked` for a dislike, `is_blocked` for an artist.
  fn is_current_blocked(&self, blocked: fn(&UserData, &Track) -> bool) -> bool {
    self
      .player
      .current
      .as_ref()
      .is_some_and(|current| blocked(&self.data, current))
  }

  /// The "For you" row, once a day, on refresh and while it is empty: asked of the engine, on this computer.
  pub(crate) fn generate_song_mixes(&mut self, refresh: bool) {
    if !self.home_section_shown(FOR_YOU) || self.ui.home.songs_busy {
      return;
    }
    let today = self.today();
    let current = self.data.song_mixes.as_ref().filter(|mixes| {
      mixes.day.as_deref() == Some(today.as_str()) && mixes.tracks.len() >= SONG_MIX_MIN
    });
    if current.is_some() && !refresh {
      return;
    }
    let count = current.map_or(0, |mixes| mixes.refresh.saturating_add(1));
    let wanted = taste::Wanted {
      places: SONG_MIX_MAX,
      usage: Usage::Home,
      songs: taste::Songs::New,
      hidden: Vec::new(),
      discover: self.data.discovery,
      draw: u32::try_from(count).unwrap_or_default(),
    };
    let asked = self.ask_taste(taste::FOR_YOU, wanted);
    // No engine: the card of the picked artists comes back.
    self.ui.home.starter.failed = !asked && !self.data.starter_artists.is_empty();
    if !asked {
      return;
    }
    self.ui.home.songs_busy = true;
    self.ui.home.songs_token += 1;
    self.ui.home.songs_asked = Some(song_mixes::Asked {
      token: self.ui.home.songs_token,
      day: today,
      refresh: count,
      quiet: false,
    });
  }

  /// A reply for an older request, another day, or too few songs changes nothing.
  pub(crate) fn song_mixes_ready(&mut self, token: u64, mut mixes: SongMixes) -> Vec<Effect> {
    if token != self.ui.home.songs_token {
      return Vec::new();
    }
    self.ui.home.songs_busy = false;
    let wanted = std::mem::take(&mut self.ui.home.radio_wanted);
    mixes.tracks.retain(|track| !self.data.is_blocked(track));
    mixes.trim();
    if mixes.day.as_deref() != Some(self.today().as_str()) || mixes.tracks.len() < SONG_MIX_MIN {
      let picked = !self.data.starter_artists.is_empty();
      self.ui.home.starter.failed = picked;
      let nothing = wanted && self.song_tracks().is_empty();
      if nothing && mixes.source.as_deref() == Some(SOURCE_TASTE) {
        return vec![toast_effect(NOTHING_YET)];
      }
      if nothing || (picked && self.starter_card_shown()) {
        return vec![toast_effect("Couldn't load recommendations")];
      }
      return Vec::new();
    }
    self.data.song_mixes = Some(mixes);
    let mut effects = vec![self.data_changed()];
    if wanted {
      effects.extend(self.play_my_wave());
    }
    effects
  }

  /// The data was replaced (import): what is being fetched for the old one is dropped.
  pub(crate) fn drop_pending_mixes(&mut self) {
    self.ui.home.songs_busy = false;
    self.ui.home.radio_wanted = false;
    self.ui.home.songs_token += 1;
    self.ui.home.mixes_next = None;
    self.ui.home.mixes_stale = self.ui.home.mixes_busy;
    self.ui.home.starter.reset();
  }

  /// End of a home request. After a network return, the last one asks again for what is still missing.
  pub(crate) fn home_settled(&mut self) -> Vec<Effect> {
    let home = &mut self.ui.home;
    if !home.reload || home.trending_loading || home.mixes_busy || home.songs_busy {
      return Vec::new();
    }
    home.reload = false;
    if home.offline {
      return Vec::new();
    }
    self.home_loads()
  }

  /// Dislike = skip the current track, except in a jam (the queue is shared).
  fn skip_current_if_newly_blocked(
    &mut self,
    was_current_blocked: bool,
    blocked: fn(&UserData, &Track) -> bool,
  ) -> Vec<Effect> {
    if was_current_blocked || self.jam.is_some() || !self.is_current_blocked(blocked) {
      return Vec::new();
    }
    let was_playing = self.playback.is_playing;
    let mut effects = self.go_next(false, None);
    // Nothing left to play (everything is blocked): the audio engine must stop.
    if was_playing && !self.playback.is_playing {
      effects.push(Effect::AudioPause);
      effects.push(self.state_effect(false));
    }
    effects
  }

  /// Removes from the home lists ("For you", trends, daily mixes) what the block has just excluded.
  fn purge_blocked_from_home(&mut self) {
    self.now_purge();
    let data = &self.data;
    self
      .ui
      .home
      .trending
      .retain(|track| !data.is_blocked(track));
    if let Some(mut songs) = self.data.song_mixes.take() {
      songs.tracks.retain(|track| !self.data.is_blocked(track));
      songs.trim();
      self.data.song_mixes = Some(songs);
    }
    if let Some(mut mixes) = self.data.daily_mixes.take() {
      for mix in &mut mixes.mixes {
        mix.tracks.retain(|track| !self.data.is_blocked(track));
        mix
          .artists
          .retain(|name| !self.data.is_artist_blocked(name));
      }
      // Same threshold as at generation: a reduced mix does not stay shown (and cached) all day.
      mixes.mixes.retain(|mix| mix.tracks.len() >= MIX_MIN_TRACKS);
      self.data.daily_mixes = Some(mixes);
    }
  }

  /// Blocks or unblocks an artist. Blocking removes its tracks from liked tracks and the home, stops its following
  /// and moves to the next track if the current track is theirs.
  fn block_artist(&mut self, name: &str) -> Vec<Effect> {
    let was_current_blocked = self.is_current_blocked(UserData::is_blocked);
    let favorites = self.data.favorites.len();
    let blocked = self.data.toggle_block_artist(name);
    let text = self
      .i18n
      .t(if blocked {
        "Blocked artist \"{name}\""
      } else {
        "Unblocked artist \"{name}\""
      })
      .replace("{name}", name.trim());
    let mut effects = vec![self.data_changed(), toast_effect(&text)];
    if blocked {
      if self.data.favorites.len() != favorites {
        self.entered_rows(Screen::Liked);
      }
      self.purge_blocked_from_home();
      effects.extend(self.skip_current_if_newly_blocked(was_current_blocked, UserData::is_blocked));
    }
    effects
  }

  fn remove_local(&mut self, tracks: &[Track]) -> Vec<Effect> {
    let removal = self.data.remove_local_files(tracks);
    let mut effects = vec![self.data_changed()];
    if !removal.is_empty() {
      let message = self.i18n.t("Removed from Local Files");
      effects.extend(self.offer_undo(Undo::LocalFiles(removal), &message));
    }
    effects
  }

  /// Context menu entries of a track (`openTrackContextMenu`).
  fn track_menu(
    &self,
    track: &Track,
    list: Option<(ListId, usize)>,
  ) -> Vec<MenuItem<crate::app::Message>> {
    let command = |label: &str, icon: &'static str, command: TrackCommand| {
      MenuItem::new(
        self.i18n.t(label),
        crate::app::Message::Ui(UiMessage::Track(Box::new(track.clone()), command)),
      )
      .icon(icon)
    };
    let favorite = self.data.is_favorite(track);
    let pinned_to_sidebar = self.data.is_pinned_to_sidebar(track);
    let mut items = vec![
      command(
        if favorite {
          "Remove from Favorites"
        } else {
          "Favorite"
        },
        if favorite {
          icons::CTX_FAV_FILLED
        } else {
          icons::CTX_FAV
        },
        TrackCommand::ToggleFavorite,
      )
      .active(favorite),
      command(
        "Add to playlist",
        icons::CTX_PLAYLIST,
        TrackCommand::AddToPlaylist,
      ),
      command("Add to queue", icons::CTX_QUEUE, TrackCommand::AddToQueue),
      command(
        if pinned_to_sidebar {
          "Unpin from sidebar"
        } else {
          "Pin to sidebar"
        },
        if pinned_to_sidebar {
          icons::CTX_PIN_FILLED
        } else {
          icons::CTX_PIN
        },
        TrackCommand::PinToSidebar,
      )
      .active(pinned_to_sidebar),
    ];
    items.insert(
      3,
      if self.jam.is_some() {
        command("Play next", icons::NEXT, TrackCommand::PlayNext)
      } else {
        command("Start radio", icons::RADIO, TrackCommand::StartRadio)
      },
    );
    if self.jam.is_none() {
      items.insert(2, command("Play next", icons::NEXT, TrackCommand::PlayNext));
    }
    if let Some(scope) = self.pin_scope() {
      let pinned = self.data.is_pinned(&scope, track);
      items.push(
        command(
          if pinned { "Unpin" } else { "Pin to top" },
          if pinned {
            icons::CTX_PIN_FILLED
          } else {
            icons::CTX_PIN
          },
          TrackCommand::PinToTop(scope),
        )
        .active(pinned),
      );
    }
    if stream::has_versions(track, &self.data.platform) {
      items.push(command(
        "Choose another version",
        icons::CTX_QUEUE,
        TrackCommand::ChooseVersion,
      ));
    }
    items.push(command("Share link", icons::CTX_SHARE, TrackCommand::Share));
    items.push(command(
      "Create an image",
      icons::IMAGE,
      TrackCommand::ShareImage,
    ));
    items.push(command(
      "Download",
      icons::CTX_DOWNLOAD,
      TrackCommand::Download,
    ));
    items.push(command(
      "Change banner",
      icons::CTX_BANNER,
      TrackCommand::Art,
    ));
    items.push(command(
      "Rename track",
      icons::CTX_RENAME,
      TrackCommand::Rename,
    ));
    let removal = match list {
      Some((ListId::Playlist, _)) if !self.open_list_is_smart(ListId::Playlist) => Some(command(
        "Remove from playlist",
        icons::CTX_TRASH,
        TrackCommand::RemoveFromPlaylist,
      )),
      Some((ListId::Queue, index)) => Some(command(
        "Remove from queue",
        icons::CTX_X,
        TrackCommand::RemoveFromQueue(index),
      )),
      Some((ListId::Local, _)) => Some(command(
        "Remove from Riff",
        icons::CTX_TRASH,
        TrackCommand::RemoveLocal,
      )),
      _ => None,
    };
    if let Some(row) = self.proposed_by(list) {
      items.extend([
        command("Why this song?", icons::MUSIC_NOTE, TrackCommand::Why(row)).divider_before(),
        command("Not now", icons::HISTORY, TrackCommand::NotNow),
        command("Less like this", icons::MIX_DISLIKE, TrackCommand::Less),
      ]);
    }
    items.extend(removal.map(|item| item.danger().divider_before()));
    items.push(
      command(
        if self.data.is_track_blocked(track) {
          "Unblock track"
        } else {
          "Block track"
        },
        icons::CTX_BLOCK,
        TrackCommand::BlockTrack,
      )
      .danger()
      .divider_before(),
    );
    if let Some(artist) = track.artist.as_deref().filter(|artist| !artist.is_empty()) {
      items.push(
        command(
          if self.data.is_artist_blocked(artist) {
            "Unblock artist"
          } else {
            "Block artist"
          },
          icons::CTX_BLOCK_ARTIST,
          TrackCommand::BlockArtist,
        )
        .danger(),
      );
    }
    items
  }

  pub(crate) fn open_modal(&mut self, modal: Modal) -> Vec<Effect> {
    if matches!(modal, Modal::AddToPlaylist { .. }) {
      self.entered_picks();
    }
    self.ui.modal = Some(modal);
    vec![Effect::FocusOverlay]
  }

  fn close_modal(&mut self) -> Vec<Effect> {
    // The waiting action is dropped; a running install goes on.
    if self.ui.modal == Some(Modal::Tools) {
      let back = self.ui.manage.tools.ask.take().and_then(|ask| ask.back);
      return self.leave_tools_window(back);
    }
    // `closeConnected`: the audio card stays shown for 200 ms (`connectedCollapse`).
    if self.overlay_motion.enabled && self.ui.modal == Some(Modal::Audio) {
      self.now = std::time::Instant::now();
      self.ui.audio.motion.close(self.now);
    }
    self.ui.modal = None;
    self.restore_focus_effects()
  }

  /// Closes the open window. `true` if it existed (Escape).
  pub(crate) fn dismiss_modal(&mut self) -> Option<Vec<Effect>> {
    self.ui.modal.is_some().then(|| self.close_modal())
  }

  fn selected_tracks(&self) -> Vec<Track> {
    let Some(list) = self.ui.selection_list else {
      return Vec::new();
    };
    (0..self.list_len(list))
      .filter_map(|index| self.list_track(list, index))
      .filter(|track| {
        self
          .ui
          .selection
          .contains(&track.canonical_id(&self.data.platform))
      })
      .cloned()
      .collect()
  }

  /// Escape clears the selection (`clearTrackSelection`).
  pub(crate) fn clear_selection(&mut self) -> bool {
    let had = !self.ui.selection.is_empty();
    self.ui.selection.clear();
    self.ui.selection_anchor = None;
    self.ui.selection_list = None;
    had
  }

  fn select_row(&mut self, list: ListId, index: usize) {
    if self.ui.selection_list != Some(list) {
      self.clear_selection();
      self.ui.selection_list = Some(list);
    }
    let platform = self.platform();
    let anchor = self
      .ui
      .selection_anchor
      .filter(|_| self.ui.modifiers.shift());
    if let Some(anchor) = anchor {
      for at in anchor.min(index)..=anchor.max(index) {
        if let Some(track) = self.list_track(list, at) {
          self.ui.selection.insert(track.canonical_id(&platform));
        }
      }
    } else if let Some(key) = self
      .list_track(list, index)
      .map(|track| track.canonical_id(&platform))
      && !self.ui.selection.remove(&key)
    {
      self.ui.selection.insert(key);
    }
    self.ui.selection_anchor = Some(index);
    if self.ui.selection.is_empty() {
      self.ui.selection_list = None;
    }
  }

  fn reorder(&mut self, list: ListId, from: usize, to: usize) -> Vec<Effect> {
    fn apply(tracks: &mut Vec<Track>, order: Vec<usize>, from: usize, to: usize) {
      let mut items: Vec<Option<Track>> = std::mem::take(tracks).into_iter().map(Some).collect();
      let mut sorted: Vec<Track> = order
        .into_iter()
        .filter_map(|index| items[index].take())
        .collect();
      track_sort::move_item(&mut sorted, from, to);
      *tracks = sorted;
    }
    match list {
      ListId::Queue => {
        if self.jam.is_some() {
          let Some(uid) = self.jam_queue_uid(from) else {
            return Vec::new();
          };
          let to = u32::try_from(to).unwrap_or(u32::MAX);
          return self.jam_divert(Op::Move { uid, to }).unwrap_or_default();
        }
        self.player.move_in_queue(from, to);
        Vec::new()
      }
      ListId::Favorites if self.ui.favorites_query.trim().is_empty() => {
        let order = self.ui.favorites_order.clone();
        self.data.favorites_sort = SortMode::Manual;
        apply(&mut self.data.favorites, order, from, to);
        vec![self.data_changed()]
      }
      ListId::Playlist
        if self.ui.playlist_query.trim().is_empty() && !self.open_list_is_smart(list) =>
      {
        let order = self.ui.playlist_order.clone();
        let Some(id) = self.ui.playlist_id.clone() else {
          return Vec::new();
        };
        self.data.playlist_sort = SortMode::Manual;
        if let Some(playlist) = self.data.playlist_mut(&id) {
          apply(&mut playlist.tracks, order, from, to);
        }
        vec![self.data_changed()]
      }
      _ => Vec::new(),
    }
  }

  /// Sidebar menu entry: move.
  pub(crate) fn sidebar_order(&self) -> Vec<String> {
    let mut order: Vec<String> = self
      .data
      .sidebar_order
      .iter()
      .filter(|id| DEFAULT_SIDEBAR_ORDER.contains(&id.as_str()))
      .cloned()
      .collect();
    for id in DEFAULT_SIDEBAR_ORDER {
      if !order.iter().any(|known| known == id) {
        order.push(id.to_string());
      }
    }
    order
  }

  /// Sidebar screens, in the chosen order.
  #[must_use]
  pub fn sidebar_screens(&self) -> Vec<(String, Screen)> {
    self
      .sidebar_order()
      .into_iter()
      .map(|id| {
        let screen = match id.as_str() {
          "favorites" => Screen::Liked,
          "albums" => Screen::Albums,
          "local" => Screen::Library,
          "history" => Screen::History,
          _ => Screen::Home,
        };
        (id, screen)
      })
      .collect()
  }

  /// When "My files" opens: blocklist, re-reading of missing metadata.
  pub(crate) fn on_show(&mut self, screen: Screen) -> Vec<Effect> {
    self.ui.card_hover = None;
    if screen == Screen::Home {
      self.now_home_shown();
    }
    match screen {
      Screen::Home if self.ui.home.started => {
        self.retry_for_you();
        vec![Effect::CheckNetwork]
      }
      Screen::Explore => {
        self.explore_opened();
        let mut effects = vec![Effect::CheckNetwork];
        effects.extend(self.explore_loads());
        effects
      }
      Screen::Mood => {
        self.explore_opened();
        Vec::new()
      }
      Screen::Library => {
        self.data.drop_removed_local_files();
        self.refresh_orders();
        if self.ui.local_rescanned {
          return Vec::new();
        }
        self.ui.local_rescanned = true;
        let paths = self.data.local_files_to_rescan();
        if paths.is_empty() {
          Vec::new()
        } else {
          vec![Effect::RescanLocal(paths)]
        }
      }
      Screen::Listening => {
        self.ask_habits();
        self.refresh_listening();
        Vec::new()
      }
      // The proxy may have refused a request since the start.
      Screen::Settings => {
        self.ui.manage.storage.system_proxy = riff_core::net::system_proxy::shared().notice();
        Vec::new()
      }
      _ => Vec::new(),
    }
  }

  /// Hover background of a track row: `background-color 140ms ease` restarts from the current value.
  fn fade_row(&mut self, list: ListId, index: usize, hovered: bool) {
    self.now = std::time::Instant::now();
    self.ui.row_fade.set(
      (list, index),
      if hovered { 1.0 } else { 0.0 },
      self.now,
      crate::motion::ROW_HOVER,
    );
  }

  /// The track of a row, if its stream can be prepared ahead.
  fn preparable(&self, list: ListId, index: usize) -> Option<&Track> {
    self
      .list_track(list, index)
      .filter(|track| track.url.is_some() && !track.is_local())
  }

  /// Prepares the stream of the row the pointer rests on. A row entered since the delay started gets the time it
  /// has left; off the rows, the delay stops.
  fn row_rested(&mut self, now: Instant) -> Vec<Effect> {
    self.ui.hover_rest.pending = false;
    let (Some((list, index)), Some(since)) = (self.ui.row_hover, self.ui.hover_rest.since) else {
      return Vec::new();
    };
    let left = HOVER_REST.saturating_sub(now.saturating_duration_since(since));
    if !left.is_zero() {
      self.ui.hover_rest.pending = true;
      return vec![Effect::HoverRest(left)];
    }
    if self.ui.press.is_some() {
      return Vec::new();
    }
    let Some(effect) = self
      .preparable(list, index)
      .filter(|track| !self.offline_has(track))
      .map(|track| prefetch_effect(track, &self.data.platform))
    else {
      return Vec::new();
    };
    let prepared = &mut self.ui.hover_rest.prepared;
    prepared.retain(|at| now.saturating_duration_since(*at) < Duration::from_secs(60));
    if prepared.len() >= HOVER_PREPARED_PER_MINUTE {
      return Vec::new();
    }
    prepared.push_back(now);
    vec![effect]
  }

  /// Screen messages.
  pub fn update_ui(&mut self, message: UiMessage) -> Vec<Effect> {
    if self.blind_link(&message) {
      return self.update_blind(BlindMessage::Show);
    }
    match message {
      UiMessage::Reply(tag, result) => {
        let home = matches!(tag, ReplyTag::Charts { .. });
        let described = self.neighbours_describe(&tag, &result);
        let mut effects = self.reply(tag, result);
        effects.extend(described);
        if home {
          effects.extend(self.home_settled());
        }
        effects
      }
      UiMessage::Rules(message) => self.update_rules(message),
      UiMessage::SaveDue(generation) => {
        if generation == self.data_generation {
          let mut effects = self.refresh_stale_rule_lists();
          let path = crate::user_data::user_data_path();
          let generation = riff_core::persist::Store::for_path(&path).generation();
          effects.push(Effect::WriteUserData(
            Box::new(self.data.clone()),
            path,
            generation,
          ));
          effects
        } else {
          Vec::new()
        }
      }
      UiMessage::RowPressed(list, index) => {
        self.ui.row_focus = Some(RowFocus {
          list,
          index,
          held: false,
        });
        self.ui.press = Some(RowPress {
          list,
          from: index,
          over: index,
        });
        Vec::new()
      }
      UiMessage::RowEntered(list, index) => {
        self.ui.row_hover = Some((list, index));
        self.fade_row(list, index, true);
        if let Some(press) = &mut self.ui.press
          && press.list == list
        {
          press.over = index;
          return Vec::new();
        }
        self.ui.hover_rest.since = Some(self.now);
        if self.ui.hover_rest.pending || self.preparable(list, index).is_none() {
          return Vec::new();
        }
        self.ui.hover_rest.pending = true;
        vec![Effect::HoverRest(HOVER_REST)]
      }
      UiMessage::RowRested(now) => self.row_rested(now),
      UiMessage::RowLeft(list, index) => {
        // A row earlier in the tree may have received the entry before this exit.
        if self.ui.row_hover == Some((list, index)) {
          self.ui.row_hover = None;
        }
        self.fade_row(list, index, false);
        Vec::new()
      }
      UiMessage::RowReleased => {
        let Some(press) = self.ui.press.take() else {
          return Vec::new();
        };
        if press.over != press.from && press.list.can_reorder() {
          return self.reorder(press.list, press.from, press.over);
        }
        self.row_activated(press.list, press.over)
      }
      UiMessage::MouseReleased => {
        self.ui.press = None;
        self.ui.prefs.order_drag = None;
        Vec::new()
      }
      UiMessage::PanelMoved => {
        let controls = &mut self.ui.panel_controls;
        controls.hovered = true;
        controls.last_move = Some(std::time::Instant::now());
        if controls.visible {
          Vec::new()
        } else {
          self.show_panel_controls()
        }
      }
      UiMessage::PanelLeft => {
        let controls = &mut self.ui.panel_controls;
        controls.hovered = false;
        if !controls.visible {
          return Vec::new();
        }
        controls.generation += 1;
        vec![Effect::PanelControlsTimer(
          controls.generation,
          tokens::right_panel::CONTROLS_AFTER_LEAVE,
        )]
      }
      UiMessage::PanelControlsDue(generation) => {
        let controls = &mut self.ui.panel_controls;
        if generation != controls.generation {
          return Vec::new();
        }
        let after_move = tokens::right_panel::CONTROLS_AFTER_MOVE;
        if controls.hovered {
          let elapsed = controls.last_move.map_or(after_move, |at| at.elapsed());
          if elapsed < after_move {
            return vec![Effect::PanelControlsTimer(generation, after_move - elapsed)];
          }
        }
        controls.visible = false;
        Vec::new()
      }
      UiMessage::CoverHover(hovered) => {
        self.visuals.shape.hovered = hovered;
        Vec::new()
      }
      UiMessage::ControlHover(key, hovered) => {
        self.now = std::time::Instant::now();
        self.ui.controls.set(key, hovered, self.now);
        Vec::new()
      }
      UiMessage::ControlGone(key) => {
        self.ui.controls.forget(key);
        Vec::new()
      }
      UiMessage::Touch(key, press) => {
        self.now = std::time::Instant::now();
        match press {
          Some((origin, size)) => {
            self.ui.controls.press(key, self.now);
            self.ui.controls.ripple(key, origin, size, self.now);
          }
          None => self.ui.controls.release(key, self.now),
        }
        Vec::new()
      }
      UiMessage::PressedElsewhere => {
        self.ui.search.close_panel();
        Vec::new()
      }
      UiMessage::RowActivated(list, index) => self.row_activated(list, index),
      UiMessage::RowMenu(list, index, position) => {
        let Some(track) = self.list_track(list, index).cloned() else {
          return Vec::new();
        };
        let items = self.track_menu(&track, Some((list, index)));
        self.update(crate::app::Message::OpenMenu(Box::new(Menu {
          position,
          items,
        })))
      }
      UiMessage::CurrentMenu(position) => {
        let Some(track) = self.player.current.clone() else {
          return Vec::new();
        };
        // The masked track has no action of its own: only the controls the bar had no room for.
        let mut items = if is_masked(&track) && self.blind_active() {
          Vec::new()
        } else {
          let mut items = self.track_menu(&track, None);
          items.push(crate::screens::playbar::private_entry(self));
          items
        };
        items.extend(crate::screens::playbar::hidden_control_entries(self));
        if items.is_empty() {
          return self.blind_unavailable().unwrap_or_default();
        }
        self.update(crate::app::Message::OpenMenu(Box::new(Menu {
          position,
          items,
        })))
      }
      UiMessage::RowCommand(list, index, command) => self
        .list_track(list, index)
        .cloned()
        .map_or_else(Vec::new, |track| self.track_command(track, command)),
      UiMessage::CurrentCommand(command) => self
        .player
        .current
        .clone()
        .map_or_else(Vec::new, |track| self.track_command(track, command)),
      UiMessage::Track(track, command) => self.track_command(*track, command),
      UiMessage::Modifiers(modifiers) => {
        self.ui.modifiers = modifiers;
        Vec::new()
      }
      UiMessage::ListScrolled(list, offset, height) => {
        let mut state = self.ui.list(list);
        state.scrolled(offset, height);
        self.ui.lists.insert(list, state);
        Vec::new()
      }
      UiMessage::ClearSelection => {
        self.clear_selection();
        Vec::new()
      }
      UiMessage::SelectAll => {
        if let Some(list) = self.ui.selection_list {
          let platform = self.platform();
          let all: Vec<String> = (0..self.list_len(list))
            .filter_map(|index| {
              self
                .list_track(list, index)
                .map(|track| track.canonical_id(&platform))
            })
            .collect();
          if all.iter().all(|key| self.ui.selection.contains(key)) {
            self.clear_selection();
          } else {
            self.ui.selection.extend(all);
          }
        }
        Vec::new()
      }
      UiMessage::SelectionToPlaylist => {
        let tracks = self.selected_tracks();
        self.open_modal(Modal::AddToPlaylist { tracks })
      }
      UiMessage::SelectionToFavorites => {
        let tracks = self.selected_tracks();
        let added = self.data.add_favorites(&tracks, self.clock.ms());
        self.clear_selection();
        vec![
          self.data_changed(),
          toast_effect(&self.i18n.count(
            added,
            "Added 1 track to favorites",
            "Added {count} tracks to favorites",
          )),
        ]
      }
      UiMessage::SelectionRemove => self.selection_remove(),
      UiMessage::SearchInput(text) => self.search_typed(text),
      UiMessage::SearchSubmit => self.submit_search(),
      UiMessage::SearchEnter => self.search_enter(),
      UiMessage::SearchEscape => {
        self.ui.search.close_panel();
        Vec::new()
      }
      UiMessage::SearchMove(down) if self.ui.search.panel_shown() => self.move_selection(down),
      UiMessage::SearchMove(down) => {
        self.loose_row_key(if down { RowKey::Down } else { RowKey::Up })
      }
      UiMessage::LooseRowKey(key) => self.loose_row_key(key),
      UiMessage::ListKey(list, key, shown) => self.list_key(list, key, shown),
      UiMessage::ListFocus(list, focused, shown) => {
        self.list_focus_changed(list, focused, shown);
        Vec::new()
      }
      UiMessage::SearchClear => {
        self.ui.search.input.clear();
        self.ui.search.link_run += 1;
        self.ui.search.close_panel();
        self.leave_search()
      }
      UiMessage::SearchFocus => {
        self.open_search_panel();
        Vec::new()
      }
      UiMessage::LibraryOpen(index) => self.open_library_line(index),
      UiMessage::SuggestionOpen(index) => self.open_suggestion(index),
      UiMessage::LinkPlaylistOpen => self.open_linked_playlist(),
      UiMessage::SuggestConsent(allowed) => self.suggest_consent(allowed),
      UiMessage::SuggestDue(token) => self.suggest_due(token),
      UiMessage::HistoryHover(index) => {
        self.ui.search.hover = index;
        Vec::new()
      }
      UiMessage::SetPlatform(platform) => {
        self.data.platform = platform;
        let mut effects = vec![self.data_changed()];
        if !self.ui.search.input.trim().is_empty() {
          effects.extend(self.open_search(self.ui.search.input.clone()));
        }
        effects
      }
      UiMessage::SetSearchFilter(filter) => self.set_search_filter(filter),
      UiMessage::SearchEnd => self.search_more(),
      UiMessage::SearchRetry => self.retry_search(),
      UiMessage::SearchScrolled(offset, height) => {
        let top = crate::screens::search::list_top(self);
        let mut state = self.ui.list(ListId::Search);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::Search, state);
        Vec::new()
      }
      UiMessage::SearchCardHover(filter, index, entered) => {
        let search = &mut self.ui.search;
        if entered {
          search.card_hover = Some((filter, index));
        } else if search.card_hover == Some((filter, index)) {
          search.card_hover = None;
        }
        Vec::new()
      }
      UiMessage::SearchStripScrolled(filter, offset) => {
        let search = &mut self.ui.search;
        let Some(strip) = filter.strip() else {
          return Vec::new();
        };
        // The cards shift between the slots of the row: the widget states no longer match the cards.
        if crate::screens::search::strip_start(offset)
          != crate::screens::search::strip_start(search.strips[strip])
        {
          search.card_hover = None;
        }
        search.strips[strip] = offset;
        Vec::new()
      }
      UiMessage::CardHover(grid, index, entered) => {
        if entered {
          self.ui.card_hover = Some((grid, index));
        } else if self.ui.card_hover == Some((grid, index)) {
          self.ui.card_hover = None;
        }
        Vec::new()
      }
      UiMessage::SavedAlbumsScrolled {
        offset,
        width,
        height,
      } => {
        self.ui.saved_albums_view = Some(crate::ui::GridViewport {
          offset,
          width,
          height,
        });
        Vec::new()
      }
      UiMessage::SavedAlbumsResized { width, height } => {
        self.ui.saved_albums_size = Some(iced::Size::new(width, height));
        Vec::new()
      }
      UiMessage::LocalAlbumsResized(width) => {
        self.ui.local_albums_width = Some(width);
        Vec::new()
      }
      UiMessage::PlaylistsScrolled {
        offset,
        width,
        height,
      } => {
        self.ui.playlists_view = Some(crate::ui::GridViewport {
          offset,
          width,
          height,
        });
        Vec::new()
      }
      UiMessage::PlaylistsResized { width, height } => {
        self.ui.playlists_size = Some(iced::Size::new(width, height));
        Vec::new()
      }
      UiMessage::LocalAlbumsScrolled(offset) => {
        if crate::screens::search::strip_start(offset)
          != crate::screens::search::strip_start(self.ui.local_albums_scroll)
          && matches!(self.ui.card_hover, Some((crate::ui::CardGrid::Local, _)))
        {
          self.ui.card_hover = None;
        }
        self.ui.local_albums_scroll = offset;
        Vec::new()
      }
      UiMessage::LocalScrolled(offset, height) => {
        let has_albums = !self.ui.local_albums.is_empty();
        let top = crate::screens::library::list_top(has_albums);
        let mut state = self.ui.list(ListId::Local);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::Local, state);
        Vec::new()
      }
      UiMessage::FavoritesScrolled(offset, height) => {
        let top = crate::screens::liked::list_top();
        let mut state = self.ui.list(ListId::Favorites);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::Favorites, state);
        Vec::new()
      }
      UiMessage::AlbumScrolled(offset, height, narrow) => {
        let top = crate::screens::album::list_top(narrow);
        let mut state = self.ui.list(ListId::Album);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::Album, state);
        Vec::new()
      }
      UiMessage::PlaylistScrolled(offset, height) => {
        let top = crate::screens::playlist_detail::list_top();
        let mut state = self.ui.list(ListId::Playlist);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::Playlist, state);
        Vec::new()
      }
      UiMessage::PlaylistSortOpen(open) => {
        self.ui.playlist_sort_open = open;
        Vec::new()
      }
      UiMessage::HistoryScrolled(offset, height) => {
        let top = crate::screens::history::list_top();
        let mut state = self.ui.list(ListId::History);
        state.scrolled((offset - top).max(0.0), height);
        self.ui.lists.insert(ListId::History, state);
        Vec::new()
      }
      UiMessage::CopySearchError => {
        let search = &self.ui.search;
        let report = format!(
          "Search Error: {}
Query: {}
Platform: {}

{}",
          search.page().error.as_deref().unwrap_or_default(),
          search.query,
          self.data.platform,
          riff_core::maintenance::diagnostics(env!("CARGO_PKG_VERSION")),
        );
        vec![
          Effect::CopyText(report.trim().to_string()),
          toast_effect_kind(
            "Copied error & diagnostics to clipboard",
            ToastKind::Success,
          ),
        ]
      }
      UiMessage::HistoryOpen(index) => self.open_history_entry(index),
      UiMessage::HistoryRemove(index) => {
        let key = self
          .data
          .search_history_matching(&self.ui.search.input)
          .get(index)
          .and_then(|entry| entry.key.clone());
        self.data.search_history.retain(|entry| entry.key != key);
        let effects = vec![self.data_changed()];
        self.ui.search.selected = None;
        self.refresh_search_panel();
        effects
      }
      UiMessage::HistoryClear => {
        self.data.search_history.clear();
        self.ui.search.close_panel();
        self.refresh_search_panel();
        vec![self.data_changed()]
      }
      UiMessage::OpenSearchArtist(hit) => {
        if !self.settings.private_listening {
          self
            .data
            .record_search_artist(&hit.name, hit.avatar, false, self.clock.ms());
        }
        let mut effects = vec![self.data_changed()];
        effects.extend(self.show_artist(&hit.name, Some(hit.id)));
        effects
      }
      UiMessage::FocusSearch => {
        self.ui.search.hover = None;
        self.open_search_panel();
        vec![Effect::FocusId(crate::screens::chrome::SEARCH_ID)]
      }
      // `#btn-regen-mixes`: new mixes, then a new "For you" row, if none is running.
      UiMessage::HomeRefresh => {
        let mut effects = vec![Effect::CheckNetwork];
        // "For you" is drawn here: it needs no network.
        if !self.ui.home.offline {
          effects.extend(self.generate_mixes(true));
        }
        match self.ytm_song_mixes() {
          Some(effect) => effects.push(effect),
          None => self.generate_song_mixes(true),
        }
        effects
      }
      UiMessage::SongMixesReady { token, mixes } => {
        let mut effects = self.song_mixes_ready(token, *mixes);
        effects.extend(self.home_settled());
        effects
      }
      UiMessage::CheckNetwork => vec![Effect::CheckNetwork],
      UiMessage::NetworkStatus(online) => {
        let returned = online && self.ui.home.offline;
        let changed = online == self.ui.home.offline;
        self.ui.home.offline = !online;
        if changed && self.ui.home.started {
          self.now_force();
        }
        let mut effects = self.tools_network_known(online);
        if returned && self.ui.home.started {
          let home = &mut self.ui.home;
          home.reload = home.trending_loading || home.mixes_busy || home.songs_busy;
          effects.extend(self.home_loads());
        }
        if returned && self.screen == Screen::Explore {
          effects.extend(self.explore_loads());
        }
        if returned {
          effects.extend(self.offline_network_returned());
        }
        effects
      }
      UiMessage::HomeHover(row, index, entered) => {
        self.now = std::time::Instant::now();
        self.ui.home.lift.set(
          (row, index),
          if entered { 1.0 } else { 0.0 },
          self.now,
          crate::motion::CARD,
        );
        let key = Some((row, index));
        if entered {
          self.ui.home.hover = key;
        } else if self.ui.home.hover == key {
          // A card earlier in the tree may have received the entry before this exit.
          self.ui.home.hover = None;
        }
        Vec::new()
      }
      UiMessage::Now(message) => self.now_message(message),
      UiMessage::HomeRowScrolled(row, offset) => {
        if let Some(slot) = row.index() {
          self.ui.home.scroll[slot] = offset;
        }
        Vec::new()
      }
      UiMessage::SpotifyPromoClose => self.dismiss_spotify_promo(),
      UiMessage::StarterInput(_)
      | UiMessage::StarterSearch
      | UiMessage::StarterPick(_)
      | UiMessage::StarterRemove(_)
      | UiMessage::StarterCreate
      | UiMessage::StarterDismiss => self.starter_update(message),
      UiMessage::SpotifyPromoOpen => {
        let mut effects = self.dismiss_spotify_promo();
        self.show_settings_category(Category::Integrations.key());
        effects.extend(self.update(Message::Navigate(Screen::Settings)));
        effects
      }
      UiMessage::OpenMix(index) => self.open_mix(index),
      UiMessage::PlayMix(index) => self.play_mix(index),
      UiMessage::RateMix(like) => self.rate_mix(like),
      UiMessage::MixReady {
        day,
        id,
        title,
        artists,
        tracks,
      } => {
        let tracks: Vec<Track> = tracks
          .into_iter()
          .filter(|track| !self.data.is_blocked(track))
          .collect();
        if self.ui.home.mixes_stale || tracks.len() < MIX_MIN_TRACKS {
          return Vec::new();
        }
        let mix = DailyMix {
          id: Some(id),
          title: Some(title),
          artists,
          tracks,
          ..DailyMix::default()
        };
        if let Some(next) = &mut self.ui.home.mixes_next {
          if next.day.as_deref() == Some(day.as_str()) {
            next.mixes.push(mix);
          }
          return Vec::new();
        }
        let mixes = self
          .data
          .daily_mixes
          .get_or_insert_with(DailyMixes::default);
        if mixes.day.as_deref() != Some(day.as_str()) {
          *mixes = DailyMixes {
            day: Some(day),
            mixes: Vec::new(),
          };
        }
        mixes.mixes.push(mix);
        // `renderMadeForYou` on each mix received: all reserved cards are recreated.
        self.recreate_made_spinners();
        vec![self.data_changed()]
      }
      UiMessage::MixesDone => {
        self.ui.home.mixes_busy = false;
        self.ui.home.mixes_planned = 0;
        let mut effects = Vec::new();
        if let Some(mut next) = self.ui.home.mixes_next.take() {
          // A block may have arrived since a mix was received.
          for mix in &mut next.mixes {
            mix.tracks.retain(|track| !self.data.is_blocked(track));
          }
          next.mixes.retain(|mix| mix.tracks.len() >= MIX_MIN_TRACKS);
          if !next.mixes.is_empty() {
            self.data.daily_mixes = Some(next);
            effects.push(self.data_changed());
          }
        }
        // `renderMadeForYou` in the `finally` of `generateDailyMixes`.
        self.recreate_made_spinners();
        if std::mem::take(&mut self.ui.home.mixes_stale) {
          effects.extend(self.generate_mixes(false));
        }
        effects.extend(self.home_settled());
        effects
      }
      UiMessage::OpenAlbum(album) => self.open_album(*album, None, Vec::new()),
      UiMessage::OpenSavedAlbum(index) => self
        .data
        .saved_albums
        .get(index)
        .cloned()
        .map_or_else(Vec::new, |album| self.open_album(album, None, Vec::new())),
      UiMessage::OpenArtistAlbum(shelf, index) => self
        .ui
        .artist
        .lists(shelf)
        .get(index)
        .cloned()
        .map_or_else(Vec::new, |album| self.open_album(album, None, Vec::new())),
      UiMessage::OpenLocalAlbum(name) => self.open_local_album(&name),
      UiMessage::ToggleSaveAlbum => {
        if self.ui.album.shared.is_some() {
          return self.save_shared_list();
        }
        let album = self.ui.album.album.clone();
        // A link without tracks has nothing to keep.
        if self.ui.album.tracks.is_empty() && (album.title.is_none() || album.is_linked()) {
          return Vec::new();
        }
        self.data.toggle_saved_album(&album);
        vec![self.data_changed()]
      }
      UiMessage::OpenSharedList(list) => self.open_shared_list(*list),
      UiMessage::OpenArtist(name) => self.open_artist(&name),
      UiMessage::ArtistToggleExpanded => self.toggle_artist_songs(),
      UiMessage::ArtistToggleVideos => {
        self.ui.artist.videos_expanded = !self.ui.artist.videos_expanded;
        self.entered_rows(Screen::Artist);
        Vec::new()
      }
      UiMessage::ArtistShelfToggle(shelf) => self.toggle_artist_shelf(shelf),
      UiMessage::ArtistStripScrolled(shelf, offset) => {
        let strip = &mut self.ui.artist.strips[shelf as usize];
        // The cards shift between the slots of the row: the widget states no longer match the cards.
        if crate::screens::search::strip_start(offset)
          != crate::screens::search::strip_start(*strip)
        {
          self.ui.card_hover = None;
        }
        *strip = offset;
        Vec::new()
      }
      UiMessage::OpenRelatedArtist(hit) => self.show_artist(&hit.name, Some(hit.id)),
      UiMessage::Explore(message) => self.update_explore(message),
      UiMessage::ArtistRetry => {
        let (name, id) = (self.ui.artist.name.clone(), self.ui.artist.ytm_id.clone());
        self.show_artist(&name, id)
      }
      UiMessage::ArtistFollow => {
        let view = self.ui.artist.clone();
        // A page opened by a link has no name before its answer.
        if view.name.is_empty() {
          return Vec::new();
        }
        let followed = self.data.toggle_follow(
          &view.name,
          view.avatar.as_deref(),
          Some(view.fans).filter(|fans| *fans > 0.0),
        );
        if followed {
          self
            .data
            .update_artist_meta(&view.name, None, None, view.ytm_id.as_deref());
        }
        let text = self
          .i18n
          .t(if followed {
            "Following {name}"
          } else {
            "Unfollowed {name}"
          })
          .replace("{name}", &view.name);
        vec![self.data_changed(), toast_effect(&text)]
      }
      UiMessage::ArtistBlock => {
        let name = self.ui.artist.name.clone();
        self.block_artist(&name)
      }
      UiMessage::ArtistBio => {
        let (title, body) = (self.ui.artist.name.clone(), self.ui.artist.bio.clone());
        self.open_modal(Modal::Biography { title, body })
      }
      UiMessage::OpenRelease(rgid) => {
        let query = self
          .data
          .new_releases
          .iter()
          .find(|release| release.rgid == rgid)
          .map(|release| format!("{} {}", release.artist, release.title));
        self.data.dismiss_release(&rgid);
        let mut effects = vec![self.data_changed()];
        if let Some(query) = query {
          self.ui.search.input.clone_from(&query);
          effects.extend(self.open_search(query));
        }
        effects
      }
      UiMessage::DismissReleases => {
        self.data.new_releases.clear();
        vec![self.data_changed()]
      }
      UiMessage::OpenFollowedArtist(index) => {
        let name = self
          .data
          .followed_artists()
          .get(index)
          .map(|artist| artist.name.clone());
        name.map_or_else(Vec::new, |name| self.open_artist(&name))
      }
      UiMessage::FavoritesQuery(query) => {
        self.ui.favorites_query = query;
        self.refresh_orders();
        self.entered_rows(Screen::Liked);
        Vec::new()
      }
      UiMessage::LocalQuery(query) => {
        self.ui.local_query = query;
        self.refresh_orders();
        self.entered_rows(Screen::Library);
        Vec::new()
      }
      UiMessage::PlaylistQuery(query) => {
        self.ui.playlist_query = query;
        self.refresh_orders();
        self.entered_rows(Screen::PlaylistDetail);
        Vec::new()
      }
      UiMessage::SetFavoritesSort(mode) => {
        self.ui.playlist_sort_open = false;
        self.data.favorites_sort = mode;
        self.entered_rows(Screen::Liked);
        vec![self.data_changed()]
      }
      UiMessage::SetPlaylistSort(mode) => {
        self.ui.playlist_sort_open = false;
        self.data.playlist_sort = mode;
        self.entered_rows(Screen::PlaylistDetail);
        vec![self.data_changed()]
      }
      UiMessage::PickFiles => vec![Effect::PickFiles],
      UiMessage::PickFolder => vec![Effect::PickFolder],
      UiMessage::LocalPicked(paths, false) => vec![Effect::ScanLocal(paths)],
      UiMessage::LocalPicked(folders, true) => {
        let mut effects = self.follow_folders(&folders);
        effects.extend(self.read_added_folders(folders));
        effects
      }
      UiMessage::LocalFound(tracks) => {
        let (added, left_out) = self.data.merge_local_files(tracks);
        let mut effects = vec![self.data_changed()];
        if added > 0 {
          effects.push(self.added_toast(added));
        }
        if left_out {
          effects.push(self.local_limit_toast());
        }
        effects
      }
      UiMessage::LocalRescanned(tracks) => {
        self.data.apply_rescan(tracks);
        vec![self.data_changed()]
      }
      UiMessage::ClearHistory => {
        self.data.history.clear();
        self.entered_rows(Screen::History);
        let mut effects = vec![self.data_changed()];
        effects.extend(self.clear_listening());
        // Its keys name the tracks heard.
        if !self.loudness.is_empty() {
          self.loudness = loudness::Loudness::default();
          effects.push(self.loudness_write());
        }
        effects
      }
      UiMessage::ListeningPeriod(period) => {
        self.ui.listening.period = period;
        self.refresh_listening();
        self.entered_rows(Screen::Listening);
        Vec::new()
      }
      UiMessage::ClearListening => self.clear_listening(),
      UiMessage::ProposeAgain(id) => self.propose_again(&id),
      UiMessage::ClearQueue => {
        if self.jam.is_some() {
          return self.jam_divert(Op::Clear).unwrap_or_default();
        }
        let saved = self.player.clear_queue();
        if saved.is_empty() {
          return Vec::new();
        }
        let message = self.i18n.t("Queue cleared");
        self.offer_undo(Undo::Queue(Box::new(saved)), &message)
      }
      UiMessage::OpenPlaylist(id) => {
        if self.release_ends_drag(&id) {
          Vec::new()
        } else {
          self.open_playlist(id)
        }
      }
      UiMessage::NewPlaylist => self.open_modal(Modal::CreatePlaylist {
        name: String::new(),
        tracks: Vec::new(),
      }),
      UiMessage::Folder(message) => self.update_folders(message),
      UiMessage::ModalName(text) => {
        if let Some(Modal::Rules(draft)) = &mut self.ui.modal {
          draft.name = text;
        } else if let Some(
          Modal::CreatePlaylist { name, .. }
          | Modal::MoveToFolder { name, .. }
          | Modal::RenameFolder { name, .. },
        ) = &mut self.ui.modal
        {
          *name = text;
        }
        Vec::new()
      }
      UiMessage::ModalTitle(text) => {
        if let Some(Modal::Rename { title, .. }) = &mut self.ui.modal {
          *title = text;
        }
        Vec::new()
      }
      UiMessage::ModalArtist(text) => {
        if let Some(Modal::Rename { artist, .. }) = &mut self.ui.modal {
          *artist = text;
        }
        Vec::new()
      }
      UiMessage::ModalConfirm => self.modal_confirm(),
      UiMessage::ModalChoose(id) => self.modal_choose(&id),
      UiMessage::ModalClose => self.close_modal(),
      // Not under a menu, nor in the compact window, which draws no modal.
      UiMessage::ShowShortcuts if self.menu.is_none() && !self.compact_layout() => {
        self.open_modal(Modal::Shortcuts)
      }
      UiMessage::ShowShortcuts => Vec::new(),
      UiMessage::ChooseVersion(video) => self.choose_version(video.as_deref()),
      UiMessage::PlaylistRename(name) => {
        if let Some(id) = self.ui.playlist_id.clone()
          && let Some(playlist) = self.data.playlist_mut(&id)
        {
          playlist.name = Some(name);
          return vec![self.data_changed()];
        }
        Vec::new()
      }
      UiMessage::PlaylistDescription(text) => {
        if let Some(id) = self.ui.playlist_id.clone()
          && let Some(playlist) = self.data.playlist_mut(&id)
        {
          playlist.description = Some(text);
          return vec![self.data_changed()];
        }
        Vec::new()
      }
      UiMessage::List(list, command) => self.list_command(*list, command),
      UiMessage::ListMenu(list, position) => self.list_menu(*list, position),
      UiMessage::FavoritesRename(name) => {
        self.data.liked_name = Some(name);
        vec![self.data_changed()]
      }
      UiMessage::FavoritesDescription(text) => {
        self.data.liked_description = Some(text);
        vec![self.data_changed()]
      }
      UiMessage::FavoritesPickCover => vec![Effect::PickFavoritesCover],
      UiMessage::FavoritesCoverPicked(path) => {
        if let Some(path) = path {
          self.data.liked_cover = Some(path.to_string_lossy().to_string());
          return vec![self.data_changed()];
        }
        Vec::new()
      }
      UiMessage::CoverMenu(position) => {
        let liked = self.screen == Screen::Liked;
        let custom = if liked {
          self.data.liked_custom_cover().is_some()
        } else {
          self
            .ui
            .playlist_id
            .as_deref()
            .and_then(|id| self.data.playlist(id))
            .is_some_and(|playlist| {
              playlist
                .cover
                .as_deref()
                .is_some_and(|cover| !cover.trim().is_empty())
            })
        };
        let item = |label: &str, message: UiMessage| {
          MenuItem::new(self.i18n.t(label), crate::app::Message::Ui(message))
        };
        let mut items = vec![item(
          "Change cover",
          if liked {
            UiMessage::FavoritesPickCover
          } else {
            UiMessage::PlaylistPickCover
          },
        )];
        if custom {
          items.push(item("Reset cover", UiMessage::CoverReset));
        }
        self.update(crate::app::Message::OpenMenu(Box::new(Menu {
          position,
          items,
        })))
      }
      UiMessage::CoverReset => {
        if self.screen == Screen::Liked {
          self.data.liked_cover = None;
        } else if let Some(id) = self.ui.playlist_id.clone()
          && let Some(playlist) = self.data.playlist_mut(&id)
        {
          playlist.cover = None;
        } else {
          return Vec::new();
        }
        vec![self.data_changed()]
      }
      UiMessage::PlaylistDelete => self.confirm_playlist_delete(),
      UiMessage::PlaylistDeleted(id) => {
        let deleted = self.data.delete_playlist(&id);
        if self.player.scope.as_deref() == Some(format!("pl:{id}").as_str()) {
          self.player.scope = None;
        }
        self.ui.playlist_id = None;
        let mut effects = vec![self.data_changed()];
        if let Some(deleted) = deleted {
          let message = self.i18n.t("Playlist deleted");
          effects.extend(self.offer_undo(Undo::Playlist(Box::new(deleted)), &message));
        }
        effects.extend(self.update(crate::app::Message::Navigate(Screen::Home)));
        effects
      }
      UiMessage::PlaylistPickCover => self
        .ui
        .playlist_id
        .clone()
        .map_or_else(Vec::new, |id| vec![Effect::PickPlaylistCover(id)]),
      UiMessage::PlaylistCoverPicked(id, path) => {
        if let Some(path) = path
          && let Some(playlist) = self.data.playlist_mut(&id)
        {
          playlist.cover = Some(path.to_string_lossy().to_string());
          return vec![self.data_changed()];
        }
        Vec::new()
      }
      UiMessage::PlaylistExported(result) => match result {
        Ok(_) => vec![toast_effect_kind("Exported 1 playlist", ToastKind::Success)],
        Err(reason) => vec![toast_effect_kind(&reason, ToastKind::Error)],
      },
      UiMessage::SidebarTab(tab) => {
        self.entered_sidebar();
        self.ui.sidebar_tab = tab;
        self.ui.sidebar_hover = None;
        self.ui.sidebar_scroll = 0.0;
        vec![Effect::SidebarFeedTop]
      }
      UiMessage::SidebarPlayTrack(track) => self.play_sidebar_track(*track),
      UiMessage::SidebarRowEntered(index) => {
        self.ui.sidebar_hover = Some(index);
        Vec::new()
      }
      UiMessage::SidebarRowLeft(index) => {
        // A row earlier in the tree may have received the entry before this exit.
        if self.ui.sidebar_hover == Some(index) {
          self.ui.sidebar_hover = None;
        }
        Vec::new()
      }
      UiMessage::SidebarFeedScrolled(offset) => {
        self.ui.sidebar_scroll = offset;
        Vec::new()
      }
      UiMessage::ExpandPlayer => {
        self.open_expanded();
        Vec::new()
      }
      UiMessage::CollapsePlayer => {
        self.close_expanded();
        Vec::new()
      }
      // The letter L over the expanded player: the column is under it.
      UiMessage::Side(view) if self.ui.expanded.open => {
        self.update(crate::app::Message::Ui(UiMessage::ExpandedSide(view)))
      }
      UiMessage::Side(view) => self.toggle_side(view),
      UiMessage::ExpandedSide(view) => {
        self.close_expanded();
        if self.side_shown() == view {
          Vec::new()
        } else {
          self.toggle_side(view)
        }
      }
      UiMessage::SidebarMenu(id, position) => {
        let item = |label: &str, message: UiMessage| {
          MenuItem::new(self.i18n.t(label), crate::app::Message::Ui(message))
        };
        let items = vec![
          item("Move up", UiMessage::SidebarMove(id.clone(), -1)),
          item("Move down", UiMessage::SidebarMove(id, 1)),
          item("Reset", UiMessage::SidebarReset),
        ];
        self.update(crate::app::Message::OpenMenu(Box::new(Menu {
          position,
          items,
        })))
      }
      UiMessage::SidebarMove(id, delta) => {
        let mut order = self.sidebar_order();
        if let Some(from) = order.iter().position(|known| *known == id) {
          let to = from.saturating_add_signed(delta as isize);
          track_sort::move_item(&mut order, from, to);
        }
        self.data.sidebar_order = order;
        vec![self.data_changed()]
      }
      UiMessage::SidebarReset => {
        self.data.sidebar_order.clear();
        vec![
          self.data_changed(),
          toast_effect("Sidebar & home layout reset to default"),
        ]
      }
      UiMessage::SidebarDragStart => {
        self.ui.sidebar_drag = Some(SidebarDrag {
          start_width: self.data.sidebar_width,
          start_x: None,
        });
        Vec::new()
      }
      UiMessage::SidebarDragMoved(x) => {
        if let Some(drag) = &mut self.ui.sidebar_drag {
          match drag.start_x {
            None => drag.start_x = Some(x),
            Some(start) => {
              self.data.sidebar_width = library::snap_sidebar_width(
                drag.start_width as f32 + (x - start) / crate::theme::tokens::ZOOM,
              )
            }
          }
        }
        Vec::new()
      }
      UiMessage::SidebarDragEnd => {
        if self.ui.sidebar_drag.take().is_some() {
          vec![self.data_changed()]
        } else {
          Vec::new()
        }
      }
      UiMessage::SidebarToggle => {
        self.ui.sidebar_drag = None;
        self.data.sidebar_width = if self.data.sidebar_width > library::SIDEBAR_COLLAPSED_WIDTH {
          library::SIDEBAR_COLLAPSED_WIDTH
        } else {
          library::SIDEBAR_DEFAULT_WIDTH
        };
        vec![self.data_changed()]
      }
      UiMessage::SidebarEdgeHover(hovered) => {
        self.ui.sidebar_edge_hovered = hovered;
        Vec::new()
      }
      UiMessage::FileDropped(path) => {
        self.ui.dropped.push(path);
        self.ui.drop_generation += 1;
        vec![Effect::DropTimer(self.ui.drop_generation)]
      }
      UiMessage::DropFlush(generation) => {
        if generation != self.ui.drop_generation {
          return Vec::new();
        }
        let paths = std::mem::take(&mut self.ui.dropped);
        let mut effects = self.update(crate::app::Message::Navigate(Screen::Library));
        effects.push(Effect::ScanDropped(paths));
        effects
      }
      UiMessage::DroppedSorted(folders, files) => {
        let mut effects = self.follow_folders(&folders);
        if !files.is_empty() {
          effects.push(Effect::ScanLocal(files));
        }
        effects.extend(self.read_added_folders(folders));
        effects
      }
      UiMessage::RefreshFolders(asked) => self.refresh_folders(asked),
      UiMessage::FoldersMenu(position) => self.folders_menu(position),
      UiMessage::UnfollowFolder(folder) => self.unfollow_folder(&folder),
      UiMessage::FoldersRead {
        added,
        changed,
        missing,
        truncated,
      } => self.folders_read(added, changed, missing, truncated),
      UiMessage::FocusSaved(ordinal) => {
        self.ui.saved_focus = ordinal;
        Vec::new()
      }
    }
  }

  fn row_activated(&mut self, list: ListId, index: usize) -> Vec<Effect> {
    let modifiers = self.ui.modifiers;
    // "Next up" has no multiple selection.
    if list != ListId::Queue && (modifiers.control() || modifiers.shift() || modifiers.command()) {
      self.select_row(list, index);
      return Vec::new();
    }
    self.play_row(list, index)
  }

  pub(crate) fn selection_remove(&mut self) -> Vec<Effect> {
    let list = self.ui.selection_list;
    if list.is_some_and(|list| self.open_list_is_smart(list)) {
      return Vec::new();
    }
    let tracks = self.selected_tracks();
    self.clear_selection();
    match list {
      Some(ListId::Local) => self.remove_local(&tracks),
      Some(ListId::Playlist) => self.remove_playlist_tracks(&tracks),
      _ => Vec::new(),
    }
  }

  pub(crate) fn leave_search(&mut self) -> Vec<Effect> {
    self.ui.search.query.clear();
    self.ui.search.token += 1;
    // No reply of this query is awaited any more.
    for page in &mut self.ui.search.pages {
      // Nothing came: not an empty result.
      page.asked &= !page.loading;
      page.loading = false;
      page.loading_more = false;
      page.next = SearchNext::End;
    }
    let mut effects = vec![Effect::AbortSearch];
    if self.screen == Screen::Search {
      effects.extend(self.update(crate::app::Message::Navigate(Screen::Home)));
    }
    effects
  }

  /// Escape in the search field, or on the results.
  pub(crate) fn escape_search(&mut self) -> Option<Vec<Effect>> {
    if self.ui.search.history_open {
      self.ui.search.close_panel();
      return Some(Vec::new());
    }
    if self.screen == Screen::Search {
      self.ui.search.input.clear();
      return Some(self.leave_search());
    }
    None
  }

  pub(crate) fn open_history_entry(&mut self, index: usize) -> Vec<Effect> {
    let Some(entry) = self
      .data
      .search_history_matching(&self.ui.search.input)
      .get(index)
      .map(|entry| (*entry).clone())
    else {
      return Vec::new();
    };
    self.ui.search.close_panel();
    self.ui.search.link_run += 1;
    match entry.kind.as_deref() {
      Some("track") if entry.track.is_some() => {
        let Some(track) = entry.track else {
          return Vec::new();
        };
        if !self.settings.private_listening {
          self.data.record_search_track(&track, self.clock.ms());
        }
        if self.jam.is_some() {
          return self.jam_play_now(vec![track]);
        }
        self.start_track_radio(track)
      }
      Some("artist") => {
        let name = entry.title.unwrap_or_default();
        self.ui.search.input.clear();
        let verified = entry
          .extra
          .get("verified")
          .and_then(Value::as_bool)
          .unwrap_or(false);
        if !self.settings.private_listening {
          self
            .data
            .record_search_artist(&name, entry.thumb, verified, self.clock.ms());
        }
        let mut effects = vec![self.data_changed()];
        effects.extend(self.open_artist(&name));
        effects
      }
      _ => {
        let query = entry.query.or(entry.title).unwrap_or_default();
        self.ui.search.input.clone_from(&query);
        self.open_search(query)
      }
    }
  }

  fn open_mix(&mut self, index: usize) -> Vec<Effect> {
    let Some((album, tracks, grid)) = self.mix_album(index) else {
      return Vec::new();
    };
    let grid = if grid.len() >= 4 { grid } else { Vec::new() };
    self.open_album(album, Some(tracks), grid)
  }

  /// A daily mix as an album, with its playable tracks and the covers of its mosaic.
  pub(crate) fn mix_album(&self, index: usize) -> Option<(SavedAlbum, Vec<Track>, Vec<String>)> {
    let mut mix = self
      .data
      .daily_mixes
      .as_ref()
      .and_then(|mixes| mixes.mixes.get(index))
      .cloned()?;
    // A mix kept for the day may contain a track blocked since.
    mix.tracks.retain(|track| !self.data.is_blocked(track));
    let mut seen = HashSet::new();
    let grid: Vec<String> = mix
      .tracks
      .iter()
      .filter_map(Track::thumb_url)
      .filter(|url| seen.insert(url.clone()))
      .take(4)
      .collect();
    let album = SavedAlbum {
      track_count: Some(mix.tracks.len() as f64),
      cover: grid.first().cloned(),
      ..mix_summary(&mix, index)
    };
    Some((album, mix.tracks, grid))
  }

  /// Playing a mix from its card. Scope `mix:<id>`: never in `shuffle_lists` (the playbar toggle
  /// only remembers known scopes), so the queue follows the mix order without touching the global shuffle.
  fn play_mix(&mut self, index: usize) -> Vec<Effect> {
    let Some(mix) = self
      .data
      .daily_mixes
      .as_ref()
      .and_then(|mixes| mixes.mixes.get(index))
    else {
      return Vec::new();
    };
    let scope = format!(
      "mix:{}",
      mix
        .id
        .clone()
        .unwrap_or_else(|| format!("daily-mix-{}", index + 1))
    );
    let tracks = mix
      .tracks
      .iter()
      .filter(|track| !self.data.is_blocked(track))
      .cloned()
      .collect();
    self.play_all(tracks, scope, false)
  }

  fn rate_mix(&mut self, like: bool) -> Vec<Effect> {
    let album = self.ui.album.album.clone();
    let tracks = self.ui.album.tracks.clone();
    self.data.rate_mix(
      album.id.as_deref().unwrap_or(""),
      album.artist.as_deref(),
      &tracks,
      like,
      self.clock.ms(),
    );
    let (text, kind) = if like {
      ("Glad you like this mix!", ToastKind::Success)
    } else {
      ("Thanks, we will play this less", ToastKind::Info)
    };
    vec![self.data_changed(), toast_effect_kind(text, kind)]
  }

  fn open_local_album(&mut self, name: &str) -> Vec<Effect> {
    let (album, tracks) = self.local_album(name);
    self.open_album(album, Some(tracks), Vec::new())
  }

  /// The local files of this album name, in track order.
  pub(crate) fn local_album(&self, name: &str) -> (SavedAlbum, Vec<Track>) {
    let mut tracks: Vec<Track> = self
      .data
      .local_files
      .iter()
      .filter(|track| track.album.as_deref().map(str::trim) == Some(name))
      .cloned()
      .collect();
    let number = |track: &Track| {
      track
        .extra
        .get("trackNumber")
        .and_then(Value::as_i64)
        .unwrap_or(0)
    };
    tracks.sort_by_key(number);
    let album = SavedAlbum {
      id: Some(format!("local_alb_{name}")),
      title: Some(name.to_string()),
      artist: tracks.first().and_then(|track| track.artist.clone()),
      cover: tracks.iter().find_map(Track::thumb_url),
      kind: Some("Local Album".to_string()),
      track_count: Some(tracks.len() as f64),
      ..SavedAlbum::default()
    };
    (album, tracks)
  }

  pub(crate) fn open_playlist(&mut self, id: String) -> Vec<Effect> {
    if self.data.playlist(&id).is_none() {
      return Vec::new();
    }
    self.ui.playlist_id = Some(id);
    self.ui.playlist_query.clear();
    self.ui.playlist_sort_open = false;
    self.ui.lists.remove(&ListId::Playlist);
    self.ui.forget_row_focus();
    let mut effects = Vec::new();
    if self.open_list_is_smart(ListId::Playlist) {
      effects = self.refresh_rule_lists();
    }
    self.refresh_orders();
    effects.extend(self.update(crate::app::Message::Navigate(Screen::PlaylistDetail)));
    // Already on a playlist detail: `Navigate` returns early, `openPlaylistDetail` calls `renderTracks` back.
    self.entered_rows(Screen::PlaylistDetail);
    effects
  }

  fn modal_confirm(&mut self) -> Vec<Effect> {
    let Some(modal) = self.ui.modal.clone() else {
      return Vec::new();
    };
    match modal {
      Modal::CreatePlaylist { name, tracks } => {
        let now = self.clock.ms();
        let unique = self.next_unique();
        let Some(id) = self.data.create_playlist(&name, tracks, now, unique) else {
          return Vec::new();
        };
        let mut effects = self.close_modal();
        effects.push(self.data_changed());
        effects.extend(self.open_playlist(id));
        effects
      }
      Modal::Rename {
        track,
        title,
        artist,
      } => {
        self
          .data
          .rename_track(&track, &title, &artist, self.clock.ms());
        let platform = self.platform();
        let (new_title, new_artist) = (title.trim().to_string(), artist.trim().to_string());
        let apply = |entry: &mut Track| {
          if entry.is_same(&track, &platform) {
            entry.title = Some(if new_title.is_empty() {
              "Untitled track".to_string()
            } else {
              new_title.clone()
            });
            entry.artist = Some(if new_artist.is_empty() {
              "Unknown artist".to_string()
            } else {
              new_artist.clone()
            });
          }
        };
        self.player.queue.iter_mut().for_each(&apply);
        self.ui.search.tracks_mut().for_each(&apply);
        self.ui.album.tracks.iter_mut().for_each(&apply);
        self.ui.artist.tracks.iter_mut().for_each(&apply);
        self.ui.artist.videos.iter_mut().for_each(&apply);
        self.ui.listening.tracks.iter_mut().for_each(&apply);
        self.ui.home.now.tracks_mut().for_each(&apply);
        if let Some(current) = &mut self.player.current {
          apply(current);
        }
        let mut effects = self.close_modal();
        effects.push(self.data_changed());
        effects.push(self.state_effect(self.playback.is_playing));
        effects.push(toast_effect("Track info updated"));
        effects
      }
      Modal::MoveToFolder { playlist, name } => self.file_in_new_folder(&playlist, &name),
      Modal::RenameFolder { id, name } => self.confirm_folder_rename(&id, &name),
      Modal::AddToPlaylist { .. }
      | Modal::Biography { .. }
      | Modal::Shortcuts
      | Modal::Audio
      | Modal::Tools
      | Modal::Download
      | Modal::TrackArt(_)
      | Modal::Import(_)
      | Modal::ListenDevice
      | Modal::ImportReport(_)
      | Modal::Versions { .. }
      | Modal::ShareCard(_) => self.close_modal(),
      Modal::Rules(draft) => self.save_rules(*draft),
    }
  }

  fn modal_choose(&mut self, id: &str) -> Vec<Effect> {
    if let Some(Modal::MoveToFolder { playlist, .. }) = &self.ui.modal {
      let playlist = playlist.clone();
      return self.file_playlist(&playlist, Some(id));
    }
    let Some(Modal::AddToPlaylist { tracks }) = self.ui.modal.clone() else {
      return Vec::new();
    };
    self.data.add_to_playlist(id, &tracks, self.clock.ms());
    self.keep_listen(&tracks);
    let name = self
      .data
      .playlist(id)
      .and_then(|playlist| playlist.name.clone())
      .unwrap_or_default();
    self.clear_selection();
    let mut effects = self.close_modal();
    effects.push(self.data_changed());
    let text = self
      .i18n
      .count(
        tracks.len(),
        "Added to \"{name}\"",
        "Added {count} tracks to \"{name}\"",
      )
      .replace("{name}", &name);
    effects.push(toast_effect_kind(&text, ToastKind::Success));
    effects
  }

  fn confirm_playlist_delete(&mut self) -> Vec<Effect> {
    let Some(id) = self.ui.playlist_id.clone() else {
      return Vec::new();
    };
    let name = self
      .data
      .playlist(&id)
      .and_then(|playlist| playlist.name.clone())
      .unwrap_or_default();
    let dialog = crate::widgets::dialog::Dialog {
      title: self.i18n.t("Delete playlist"),
      body: self
        .i18n
        .t("Delete playlist \"{name}\"?")
        .replace("{name}", &name),
      cancel: self.i18n.t("Cancel"),
      confirm: Some(self.i18n.t("Delete")),
    };
    self.update(crate::app::Message::OpenDialog(
      dialog,
      Some(Box::new(crate::app::Message::Ui(
        UiMessage::PlaylistDeleted(id),
      ))),
    ))
  }

  fn reply(&mut self, tag: ReplyTag, result: Result<Value, String>) -> Vec<Effect> {
    match tag {
      ReplyTag::Lyrics { .. }
      | ReplyTag::LyricsWords { .. }
      | ReplyTag::LyricsTranslated { .. }
      | ReplyTag::LyricsSaved { .. } => self.lyrics_reply(&tag, result),
      ReplyTag::Charts { token } => self.charts_reply(token, result),
      ReplyTag::StarterSearch { token } => {
        self.starter_reply(token, result);
        Vec::new()
      }
      ReplyTag::Moods { token } => {
        self.moods_reply(token, result);
        Vec::new()
      }
      ReplyTag::NewAlbums { token } => {
        self.new_albums_reply(token, result);
        Vec::new()
      }
      ReplyTag::Mood { run } => {
        self.mood_reply(run, result);
        Vec::new()
      }
      ReplyTag::Search { token, filter } => self.search_reply(token, filter, result),
      ReplyTag::Versions { token } => self.versions_reply(token, result),
      ReplyTag::SearchMore { token, filter } => {
        self.search_more_reply(token, filter, result);
        Vec::new()
      }
      ReplyTag::AlbumTracks { run } => self.album_reply(run, result),
      ReplyTag::SharedTracks { run } => self.shared_reply(run, result),
      ReplyTag::Suggest { token } => {
        self.suggest_reply(token, result);
        Vec::new()
      }
      ReplyTag::LinkSong {
        run,
        track_gen,
        radio,
      } => self.link_reply(run, track_gen, radio, result),
      ReplyTag::AlbumMore { run } => self.album_more_reply(run, result),
      ReplyTag::Artist { run } => self.artist_reply(run, result),
      ReplyTag::ArtistSongs { run } => self.artist_songs_reply(run, result),
      ReplyTag::ArtistReleases { run, shelf } => {
        self.artist_releases_reply(run, shelf, result);
        Vec::new()
      }
      ReplyTag::ListTracks {
        list,
        command,
        ticket,
      } => self.list_reply(*list, command, ticket, result),
      ReplyTag::ArtistMeta { name } => {
        let value = result.unwrap_or_default();
        let artist = &value["artist"];
        let text = |key: &str| artist[key].as_str().filter(|value| !value.is_empty());
        let avatar = text("avatar").map(str::to_string);
        let fans = artist["fans"].as_f64().filter(|fans| *fans > 0.0);
        self
          .data
          .update_artist_meta(&name, avatar, fans, text("id").filter(|_| is_sure(artist)));
        vec![self.data_changed()]
      }
      ReplyTag::Downloaded { token } => {
        self.downloaded_reply(token, result);
        Vec::new()
      }
      ReplyTag::TrackCover { token } => {
        let cover = result.unwrap_or_default()["cover"]
          .as_str()
          .filter(|cover| !cover.is_empty())
          .map(str::to_string);
        if token == self.player.token
          && let (Some(cover), Some(current)) = (cover, &mut self.player.current)
          && self
            .cover_fallback
            .as_ref()
            .is_none_or(|(_, failed)| *failed != cover)
        {
          current.thumbnail = Some(cover.clone());
          if self.follows_cover() {
            return vec![Effect::FetchCover(cover)];
          }
        }
        Vec::new()
      }
      ReplyTag::RadioRefill(generation) => self.radio_reply(result, generation),
      ReplyTag::Releases => self.releases_reply(result),
      ReplyTag::Manage(reply) => self.manage_reply(reply, result),
      ReplyTag::Ignored => Vec::new(),
    }
  }
}

/// What names a daily mix as an album: the card at `index` and its page.
pub(crate) fn mix_summary(mix: &DailyMix, index: usize) -> SavedAlbum {
  SavedAlbum {
    id: Some(
      mix
        .id
        .clone()
        .unwrap_or_else(|| format!("daily-mix-{}", index + 1)),
    ),
    title: Some(
      mix
        .title
        .clone()
        .unwrap_or_else(|| format!("Daily Mix {}", index + 1)),
    ),
    kind: Some("Daily Mix".to_string()),
    artist: Some(if mix.artists.is_empty() {
      "Daily Mix".to_string()
    } else {
      mix.artists.join(", ")
    }),
    ..SavedAlbum::default()
  }
}

/// Tracks of an album, asked from the core by its YouTube Music id when known, or by title and artist. `all`:
/// every page of a long list, not only the first.
pub(crate) fn album_tracks_request(tag: ReplyTag, album: &SavedAlbum, all: bool) -> Effect {
  let part = |value: &Option<String>| value.clone().unwrap_or_default();
  let id = part(album.ytm_id.as_ref().map_or(&album.id, |_| &album.ytm_id));
  let title = part(&album.title);
  let artist = part(&album.artist);
  let mut query = pairs(&[("id", &id), ("title", &title), ("artist", &artist)]);
  if all {
    query.extend(pairs(&[("all", "1")]));
  }
  get_json(tag, "/api/ytm/album", query)
}

/// The first page of all the songs of an artist.
pub(crate) fn songs_request(tag: ReplyTag, id: &str) -> Effect {
  get_json(tag, "/api/ytm/album", pairs(&[("id", id)]))
}

/// Tracks of the artist page: YouTube Music may give a song without its duration or its album.
pub(crate) fn artist_tracks(value: &Value) -> Vec<Track> {
  let mut tracks = tracks_of(value);
  for track in &mut tracks {
    track.duration = track.duration.filter(|seconds| *seconds > 0.0);
    track.album = track.album.take().filter(|album| !album.is_empty());
  }
  tracks
}

/// Albums or playlists of a shelf of the artist page.
fn lists_of(value: &Value) -> Vec<SavedAlbum> {
  value
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(list_of)
    .collect()
}

/// The artist is not one of several namesakes: the id may be kept for the followed artist of this name.
fn is_sure(artist: &Value) -> bool {
  artist["isSure"].as_bool() != Some(false)
}

fn releases_more(value: &Value) -> Option<ReleasesMore> {
  Some(ReleasesMore {
    id: value["id"].as_str()?.to_string(),
    params: value["params"].as_str()?.to_string(),
    loaded: false,
  })
}

/// The reply to [`album_tracks_request`] if it holds tracks, otherwise why it does not.
pub(crate) fn album_payload(result: Result<Value, String>) -> Result<Value, String> {
  let value = result?;
  let found = success(&value)
    && value["tracks"]
      .as_array()
      .is_some_and(|tracks| !tracks.is_empty());
  if found {
    return Ok(value);
  }
  Err(
    value["error"]
      .as_str()
      .unwrap_or("Failed to load album tracks")
      .to_string(),
  )
}

/// Audio error text for the log: URLs reduced to the host, local file path omitted.
fn audio_error_text(err: &AudioError) -> String {
  match err {
    AudioError::Source(_) => "source: cannot open (detail omitted)".to_string(),
    other => riff_core::logging::redact_urls(&other.to_string()),
  }
}

/// Rows whose click plays the sound alone, followed by its radio.
fn starts_radio(list: ListId) -> bool {
  matches!(
    list,
    ListId::Search
      | ListId::Artist
      | ListId::ArtistVideos
      | ListId::Trending
      | ListId::Recent
      | ListId::History
      | ListId::Pinned
      | ListId::SongMixes
  )
}

pub(crate) fn toast_effect(text: &str) -> Effect {
  toast_effect_kind(text, ToastKind::Info)
}

pub(crate) fn toast_effect_kind(text: &str, kind: ToastKind) -> Effect {
  Effect::Toast(text.to_string(), kind)
}

pub(crate) fn prefetch_effect(track: &Track, platform: &str) -> Effect {
  let chosen = stream::chosen_lookup(track);
  let track = chosen.as_ref().unwrap_or(track);
  get_json(
    ReplyTag::Ignored,
    "/api/prefetch",
    pairs(&[
      ("url", track.url.as_deref().unwrap_or("")),
      ("id", track.id.as_deref().unwrap_or("")),
      ("platform", track.platform.as_deref().unwrap_or(platform)),
    ]),
  )
}

fn strip_tags(html: &str) -> String {
  let mut out = String::with_capacity(html.len());
  let mut inside = false;
  for character in html.chars() {
    match character {
      '<' => inside = true,
      '>' if inside => inside = false,
      _ if !inside => out.push(character),
      _ => {}
    }
  }
  out
}

#[must_use]
pub(crate) fn tab_title(tab: SidebarTab) -> &'static str {
  match tab {
    SidebarTab::Playlists => "Playlists",
    SidebarTab::Albums => "Albums",
  }
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "artist_page_tests.rs"]
mod artist_page_tests;
