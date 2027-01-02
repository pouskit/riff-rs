//! Screen state and interface messages. The logic lives in `update.rs`, the views in `screens/`.

use crate::explore::{ExploreMessage, ExploreState, ExploreStrip, MoodState};
use crate::library_search::LibraryHit;
use crate::search_bar::Card;
use crate::stream::{Playable, Prepared, ResolveError};
use crate::track_sort::SortCache;
use crate::user_data::{AlbumKind, SavedAlbum, SongMixes, SortMode, Track};
use crate::widgets::list::VirtualList;
use crate::widgets::list_focus::{RowKey, Shown};
use iced::Point;
use iced::keyboard::Modifiers;
use riff_core::services::shared_list::SharedList;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Drag from the edge of the sidebar. `start_x` is known on the first move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidebarDrag {
  pub start_width: u32,
  pub start_x: Option<f32>,
}

/// Track row step: box and gap of `.tracks-list`.
pub const ROW_HEIGHT: f32 = crate::theme::tokens::track_row::PITCH;
const INITIAL_LIST_HEIGHT: f32 = 600.0;

/// Displayed track list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListId {
  Favorites,
  History,
  Queue,
  Local,
  Playlist,
  Search,
  Album,
  Artist,
  ArtistVideos,
  Trending,
  Recent,
  SongMixes,
  /// Top tracks of the "Your listening" page.
  Listening,
  /// The row of the moment, on the home.
  Now,
}

impl ListId {
  /// Identifier of the `scrollable`.
  #[must_use]
  pub const fn scroll_id(self) -> &'static str {
    match self {
      Self::Favorites => "list-favorites",
      Self::History => "list-history",
      Self::Queue => "list-queue",
      Self::Local => "list-local",
      Self::Playlist => "list-playlist",
      Self::Search => "list-search",
      Self::Album => "list-album",
      Self::Artist => "list-artist",
      Self::ArtistVideos => "list-artist-videos",
      Self::Trending => "list-trending",
      Self::Recent => "list-recent",
      Self::SongMixes => "list-song-mixes",
      Self::Listening => "list-listening",
      Self::Now => "list-now",
    }
  }

  /// Identifier of the stop of Tab around the rows (`widgets/list_focus.rs`).
  #[must_use]
  pub const fn focus_id(self) -> &'static str {
    match self {
      Self::Favorites => "keys-favorites",
      Self::History => "keys-history",
      Self::Queue => "keys-queue",
      Self::Local => "keys-local",
      Self::Playlist => "keys-playlist",
      Self::Search => "keys-search",
      Self::Album => "keys-album",
      Self::Artist => "keys-artist",
      Self::ArtistVideos => "keys-artist-videos",
      Self::Trending => "keys-trending",
      Self::Recent => "keys-recent",
      Self::SongMixes => "keys-song-mixes",
      Self::Listening => "keys-listening",
      Self::Now => "keys-now",
    }
  }

  /// Drag and drop reorders this list.
  #[must_use]
  pub const fn can_reorder(self) -> bool {
    matches!(self, Self::Favorites | Self::Playlist | Self::Queue)
  }
}

/// Tab of the search results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchFilter {
  #[default]
  All,
  Songs,
  Videos,
  Albums,
  Artists,
  Playlists,
}

impl SearchFilter {
  /// The `filter` of `/api/ytm/search`.
  #[must_use]
  pub const fn query(self) -> &'static str {
    match self {
      Self::All => "all",
      Self::Songs => "songs",
      Self::Videos => "videos",
      Self::Albums => "albums",
      Self::Artists => "artists",
      Self::Playlists => "playlists",
    }
  }

  /// Rank among the card rows of the All tab, if the tab has cards.
  #[must_use]
  pub const fn strip(self) -> Option<usize> {
    match self {
      Self::Albums => Some(0),
      Self::Artists => Some(1),
      Self::Playlists => Some(2),
      Self::All | Self::Songs | Self::Videos => None,
    }
  }
}

/// What follows the rows of a results page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SearchNext {
  #[default]
  End,
  /// The first page of the songs, after the All results.
  Songs,
  /// Continuation token of `/api/ytm/search`.
  Token(String),
  /// `/api/search` by offset (SoundCloud, YouTube).
  Offset,
}

/// An artist among the results.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtistHit {
  pub id: String,
  pub name: String,
  pub avatar: Option<String>,
  /// Monthly audience, 0 when unknown.
  pub fans: u64,
}

/// The best result, shown big on the All tab.
#[derive(Debug, Clone, PartialEq)]
pub enum SearchTop {
  /// The first track of the page.
  Track {
    video: bool,
  },
  Artist(ArtistHit),
  /// An album or a playlist, told apart by its `kind`.
  List(Box<SavedAlbum>),
}

/// Results of one tab.
#[derive(Debug, Clone, Default)]
pub struct SearchPage {
  /// Requested for the current query.
  pub asked: bool,
  pub tracks: Vec<Track>,
  /// Tracks above "More songs" on the All tab, the one of the big card included; 0 for a plain list.
  pub head: usize,
  pub top: Option<SearchTop>,
  /// Ids of the tracks of the All tab that are videos: a song and its video have the same title.
  pub videos: HashSet<String>,
  pub albums: Vec<SavedAlbum>,
  pub artists: Vec<ArtistHit>,
  pub playlists: Vec<SavedAlbum>,
  pub next: SearchNext,
  pub loading: bool,
  pub loading_more: bool,
  pub error: Option<String>,
  /// The following page failed: it waits for "Retry".
  pub more_failed: bool,
}

/// Search results.
#[derive(Debug, Clone, Default)]
pub struct SearchState {
  pub input: String,
  pub query: String,
  pub token: u64,
  pub filter: SearchFilter,
  /// One page per tab for `query`, in the order of [`SearchFilter`].
  pub pages: [SearchPage; 6],
  /// A list of `/api/search` (SoundCloud, YouTube), without tabs.
  pub plain: bool,
  /// `query` is in the history.
  pub recorded: bool,
  pub history_open: bool,
  /// Panel line under the pointer (`.sh-row:hover`), in [`SearchState::panel_rows`].
  pub hover: Option<usize>,
  /// Panel line chosen with the arrows, in [`SearchState::panel_rows`].
  pub selected: Option<usize>,
  /// What the library holds for `input`.
  pub library: Vec<(LibraryHit, Card)>,
  /// History lines shown for `input`.
  pub history: Vec<Card>,
  /// Ideas of YouTube for `input`.
  pub suggestions: Vec<String>,
  /// The panel asks whether YouTube may be asked for ideas.
  pub ask: bool,
  /// Stale waits and answers carry an older token.
  pub suggest_token: u64,
  /// Playlist of the linked video that plays, offered alone in the panel.
  pub open_list: Option<String>,
  /// A linked title asked before another one, or before a search, is dropped.
  pub link_run: u64,
  /// Cover of the first result in place of the magnifier (`.search-icon-cover`, `setSearchIconCover`).
  pub icon_cover: Option<String>,
  /// Result card under the pointer (`.search-album-card:hover`): the tab of its kind and its rank.
  pub card_hover: Option<(SearchFilter, usize)>,
  /// Horizontal scrolling of the card rows (`updateRowFade`), see [`SearchFilter::strip`].
  pub strips: [f32; 3],
}

impl SearchState {
  /// The tab on screen: a plain list has only the first one.
  #[must_use]
  pub const fn shown(&self) -> SearchFilter {
    if self.plain {
      SearchFilter::All
    } else {
      self.filter
    }
  }

  #[must_use]
  pub const fn page(&self) -> &SearchPage {
    &self.pages[self.shown() as usize]
  }

  pub const fn page_mut(&mut self, filter: SearchFilter) -> &mut SearchPage {
    &mut self.pages[filter as usize]
  }

  /// Every track held, whatever the tab: an edit of a track reaches all of them.
  pub fn tracks_mut(&mut self) -> impl Iterator<Item = &mut Track> {
    self
      .pages
      .iter_mut()
      .flat_map(|page| page.tracks.iter_mut())
  }
}

/// Home rows (`#sp-made`, `#sp-quick`, `#sp-trend`, `#sp-artists`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeRow {
  Made,
  Quick,
  Trending,
  Artists,
  Releases,
  Songs,
  Now,
  /// The songs of the charts, on the Explore page.
  Chart,
}

impl HomeRow {
  /// Identifier of the horizontal `scrollable`.
  #[must_use]
  pub const fn scroll_id(self) -> &'static str {
    match self {
      Self::Made => "home-made",
      Self::Quick => "home-quick",
      Self::Trending => "home-trending",
      Self::Artists => "home-artists",
      Self::Releases => "home-releases",
      Self::Songs => "home-songs",
      Self::Now => "home-now",
      Self::Chart => "explore-chart",
    }
  }

  /// Index into `HomeState::scroll`; `#sp-quick` is a grid that does not scroll.
  #[must_use]
  pub const fn index(self) -> Option<usize> {
    match self {
      Self::Made => Some(0),
      Self::Quick => None,
      Self::Trending => Some(1),
      Self::Artists => Some(2),
      Self::Releases => Some(3),
      Self::Songs => Some(4),
      Self::Chart => Some(5),
      Self::Now => Some(6),
    }
  }
}

/// Accueil.
#[derive(Debug, Clone, Default)]
pub struct HomeState {
  pub trending: Vec<Track>,
  /// The charts are being asked: the "Trending now" row shows a loading indicator.
  pub trending_loading: bool,
  pub started: bool,
  /// Card under the pointer (`.sp-card:hover`).
  pub hover: Option<(HomeRow, usize)>,
  /// Cover lift on hover: `transform 180ms ease` of `.sp-card-cover`, one track per card.
  pub lift: crate::motion::Tracks<(HomeRow, usize)>,
  /// Horizontal offset of the rows `#sp-made`, `#sp-trend`, `#sp-artists`: edge fades (`updateRowFade`).
  pub scroll: [f32; 7],
  /// The rows of songs and mixes the page shows, at the index of their `scroll`: their covers are asked for.
  pub on_screen: [bool; 7],
  /// No network at all: the online rows are hidden, their data kept.
  pub offline: bool,
  /// Songs of "For you" being fetched; only the reply carrying `songs_token` is taken.
  pub songs_busy: bool,
  pub songs_token: u64,
  pub songs_asked: Option<crate::song_mixes::Asked>,
  /// "Radio" was asked with an empty row: it plays when its songs arrive.
  pub radio_wanted: bool,
  pub mixes: crate::daily_mixes::MixRow,
  /// The network came back while requests were in flight: what they did not bring is asked once more.
  pub reload: bool,
  /// Card that asks a new listener for artists.
  pub starter: crate::starter::StarterState,
  pub now: crate::now_row::NowRow,
}

/// Album page.
#[derive(Debug, Clone, Default)]
pub struct AlbumView {
  pub album: SavedAlbum,
  pub tracks: Vec<Track>,
  pub grid_covers: Vec<String>,
  pub loading: bool,
  pub error: Option<String>,
  pub run: u64,
  /// The tracks that follow the first page are on their way.
  pub loading_more: bool,
  /// The playlist of a shared link: it is kept as a playlist, never as a saved album.
  pub shared: Option<SharedList>,
  /// The local playlist `shared` was kept as.
  pub kept: Option<String>,
}

impl AlbumView {
  /// Daily mix: neither recording nor clickable artist.
  #[must_use]
  pub fn is_mix(&self) -> bool {
    self.album.list_kind() == AlbumKind::Mix
  }
}

/// "Your listening" page: computed when it opens, on a period change and on each counted listen, never in `view`.
#[derive(Debug, Clone, Default)]
pub struct ListeningView {
  pub period: crate::listen_months::Period,
  pub minutes: u64,
  pub plays: u64,
  pub learned: crate::reasons::Learned,
  /// Top tracks, the rows of `ListId::Listening`, and the listens of each.
  pub tracks: Vec<Track>,
  pub track_plays: Vec<u64>,
  pub artists: Vec<(String, u64)>,
}

/// Card row of the artist page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtistShelf {
  Albums,
  Singles,
  Playlists,
  Related,
}

/// Where the whole list of albums or singles of an artist is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasesMore {
  pub id: String,
  pub params: String,
  /// The grid holds the whole list.
  pub loaded: bool,
}

/// Artist page.
#[derive(Debug, Clone, Default)]
pub struct ArtistView {
  pub name: String,
  /// YouTube Music id of the artist.
  pub ytm_id: Option<String>,
  /// List of the radio of the artist.
  pub radio_id: Option<String>,
  /// List of all the songs.
  pub songs_id: Option<String>,
  /// "Popular Songs": those of the page, all of them once asked, or the known ones of an artist not found.
  pub tracks: Vec<Track>,
  /// `tracks` holds the whole list of songs.
  pub all_songs: bool,
  /// "Show all" is waiting for the songs.
  pub songs_loading: bool,
  pub albums: Vec<SavedAlbum>,
  pub singles: Vec<SavedAlbum>,
  pub videos: Vec<Track>,
  pub playlists: Vec<SavedAlbum>,
  pub related: Vec<ArtistHit>,
  pub albums_more: Option<ReleasesMore>,
  pub singles_more: Option<ReleasesMore>,
  /// Albums and singles shown as a grid instead of a row.
  pub grids: [bool; 2],
  /// Scroll of each card row, in the order of [`ArtistShelf`].
  pub strips: [f32; 4],
  pub bio: String,
  pub banner: Option<String>,
  pub avatar: Option<String>,
  pub fans_line: String,
  pub fans: f64,
  pub verified: bool,
  pub expanded: bool,
  pub videos_expanded: bool,
  pub loading: bool,
  pub run: u64,
  pub failed: bool,
  /// The failure was the network: "Try again".
  pub retry: bool,
}

/// Rows of "Popular Songs" and of "Videos" before "Show all".
pub const ARTIST_ROWS: usize = 5;

impl ArtistView {
  /// Number of songs shown: 5, or all.
  #[must_use]
  pub fn visible_tracks(&self) -> usize {
    if self.expanded {
      self.tracks.len()
    } else {
      self.tracks.len().min(ARTIST_ROWS)
    }
  }

  #[must_use]
  pub fn visible_videos(&self) -> usize {
    if self.videos_expanded {
      self.videos.len()
    } else {
      self.videos.len().min(ARTIST_ROWS)
    }
  }

  #[must_use]
  pub fn grid(&self, shelf: ArtistShelf) -> bool {
    match shelf {
      ArtistShelf::Albums | ArtistShelf::Singles => self.grids[shelf as usize],
      ArtistShelf::Playlists | ArtistShelf::Related => false,
    }
  }

  /// The lists of a shelf of cards; the related artists are not lists.
  #[must_use]
  pub fn lists(&self, shelf: ArtistShelf) -> &[SavedAlbum] {
    match shelf {
      ArtistShelf::Albums => &self.albums,
      ArtistShelf::Singles => &self.singles,
      ArtistShelf::Playlists => &self.playlists,
      ArtistShelf::Related => &[],
    }
  }

  #[must_use]
  pub fn more(&self, shelf: ArtistShelf) -> Option<&ReleasesMore> {
    match shelf {
      ArtistShelf::Albums => self.albums_more.as_ref(),
      ArtistShelf::Singles => self.singles_more.as_ref(),
      ArtistShelf::Playlists | ArtistShelf::Related => None,
    }
  }
}

/// Cards outside search: "Albums" view, album row of "My files", or a shelf of an artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardGrid {
  Saved,
  Local,
  Artist(ArtistShelf),
  /// A row of the Explore page.
  Explore(ExploreStrip),
  /// A row of the page of a mood.
  Mood(usize),
}

/// Sidebar library tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarTab {
  #[default]
  Playlists,
  Albums,
}

/// What the right column shows. `Jam` needs no track: it lives in [`Ui::side_tool`], closed on each launch and never
/// written to disk. `Sound` is a tab of the expanded player only: elsewhere it has its window, [`Modal::Audio`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidePanel {
  Closed,
  Next,
  Lyrics,
  Sound,
  Jam,
}

/// Fields of the Jam view of the right column, never written to disk.
#[derive(Debug, Clone, Default)]
pub struct JamPanel {
  /// Invitation code to join.
  pub code: String,
  /// Name entered; empty: saved or default name.
  pub name: String,
  /// Code of an invite link not asked about yet.
  pub invite: Option<crate::jam::code::JamCode>,
}

/// Input or information window.
#[derive(Debug, Clone, PartialEq)]
pub enum Modal {
  /// Sound settings, above the playback bar.
  Audio,
  CreatePlaylist {
    name: String,
    tracks: Vec<Track>,
  },
  AddToPlaylist {
    tracks: Vec<Track>,
  },
  /// "Move to folder" of a playlist. `name`: of the folder to create.
  MoveToFolder {
    playlist: String,
    name: String,
  },
  RenameFolder {
    id: String,
    name: String,
  },
  Biography {
    title: String,
    body: String,
  },
  Tools,
  Download,
  Import(crate::manage::ImportKind),
  /// "Where did you mostly listen?" before a Takeout history.
  ListenDevice,
  /// Report of an import from Riff or from a `.rfacc` account: key names only, never values.
  ImportReport(Box<crate::import_report::ImportReport>),
  /// "Choose another version". `token`: the search of another opening is ignored.
  Versions {
    track: Box<Track>,
    token: u64,
    found: VersionList,
  },
  /// "Create an image": a card to copy or to save.
  ShareCard(Box<crate::share_card::window::ShareWindow>),
  /// "Keyboard shortcuts", drawn from `shortcuts::GROUPS`.
  Shortcuts,
  /// Editor of a smart playlist.
  Rules(Box<crate::rule_lists::RulesDraft>),
}

/// Results offered by the version window.
#[derive(Debug, Clone, PartialEq)]
pub enum VersionList {
  Loading,
  Failed(String),
  Found(Vec<Track>),
}

/// See [`Ui::row_focus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowFocus {
  pub list: ListId,
  pub index: usize,
  /// The list has the keyboard: the ring shows.
  pub held: bool,
}

/// Press on a row, waiting for its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowPress {
  pub list: ListId,
  pub from: usize,
  pub over: usize,
}

/// Track commands, from a row, a menu or the playbar.
#[derive(Debug, Clone, PartialEq)]
pub enum TrackCommand {
  ToggleFavorite,
  AddToPlaylist,
  AddToQueue,
  /// Only in a jam: right after the current track.
  PlayNext,
  StartRadio,
  Share,
  /// "Create an image" of the track.
  ShareImage,
  Download,
  RemoveFromPlaylist,
  RemoveFromQueue(usize),
  RemoveLocal,
  BlockTrack,
  BlockArtist,
  OpenArtist(String),
  ChooseVersion,
  /// "Why this song?" of a song proposed in this row.
  Why(crate::taste::Row),
  NotNow,
  Less,
}

/// Result of the autoplay preparation: the radio of the last track of the queue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoplayFound {
  pub tracks: Vec<Track>,
  /// Next page of the radio, if the core gave one.
  pub continuation: Option<String>,
  /// Track the radio started from.
  pub seed: Option<Track>,
}

impl From<Vec<Track>> for AutoplayFound {
  fn from(tracks: Vec<Track>) -> Self {
    Self {
      tracks,
      ..Self::default()
    }
  }
}

impl From<Vec<Track>> for Box<AutoplayFound> {
  fn from(tracks: Vec<Track>) -> Self {
    Box::new(tracks.into())
  }
}

/// Player messages.
#[derive(Debug, Clone)]
pub enum PlayerMessage {
  TogglePlay,
  Next,
  Prev,
  ToggleShuffle,
  ToggleRepeat,
  SeekPreview(f32),
  SeekRelease,
  SeekBy(f32),
  Volume(f32),
  VolumeBy(f32),
  ToggleMute,
  Resolved {
    token: u64,
    start: Duration,
    crossfade: Option<u32>,
    result: Result<Playable, ResolveError>,
  },
  /// Reply of [`crate::app::Effect::ResolveNext`].
  NextResolved {
    id: u64,
    result: Result<Playable, ResolveError>,
  },
  /// Reply of [`crate::app::Effect::Prepare`].
  Prepared {
    id: u64,
    result: Result<Prepared, ResolveError>,
  },
  AutoplayReady(Box<AutoplayFound>),
  PlayMyWave,
  /// Launch resume, when the window has not started it yet.
  Resume,
  /// New resume attempt for this token.
  ResumeRetry(u64),
  /// The computer woke from sleep.
  Woke,
  /// New resolution of the failed track, if this token is still current.
  ResolveRetry {
    token: u64,
    start: Duration,
    crossfade: Option<u32>,
  },
}

/// A whole list of tracks, as named by the buttons and menus that play or queue it.
#[derive(Debug, Clone, PartialEq)]
pub enum ListRef {
  Album(Box<SavedAlbum>),
  /// Playlist id.
  Playlist(String),
  Liked,
  Local,
  History,
  /// Name of the open artist page.
  Artist(String),
}

/// What a button or a menu entry does with a whole list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListCommand {
  Play,
  Shuffle,
  PlayNext,
  AddToQueue,
  Radio,
  /// Albums only: saves or removes.
  Save,
  DownloadAll,
  Export,
  /// Playlists only: the link that shares it.
  CopyLink,
}

impl ListCommand {
  /// Starts something: only the latest of these waiting for its tracks is honored.
  #[must_use]
  pub const fn starts(self) -> bool {
    matches!(self, Self::Play | Self::Shuffle | Self::Radio)
  }
}

/// JSON responses from the core, per request.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplyTag {
  /// The charts of a country: the Explore page and the "Trending now" row of the home.
  Charts {
    token: u64,
  },
  /// Artists searched from the home card.
  StarterSearch {
    token: u64,
  },
  Moods {
    token: u64,
  },
  NewAlbums {
    token: u64,
  },
  /// The page of the mood opened by this request.
  Mood {
    run: u64,
  },
  Search {
    token: u64,
    filter: SearchFilter,
  },
  /// The rows following those of a tab.
  SearchMore {
    token: u64,
    filter: SearchFilter,
  },
  AlbumTracks {
    run: u64,
  },
  /// The tracks of a shared playlist.
  SharedTracks {
    run: u64,
  },
  /// Ideas for the typed text.
  Suggest {
    token: u64,
  },
  /// The title of a pasted video link, then its radio or not. `track_gen`: nothing else started since.
  LinkSong {
    run: u64,
    track_gen: u64,
    radio: bool,
  },
  Artist {
    run: u64,
  },
  /// All the songs of the artist page, for "Show all".
  ArtistSongs {
    run: u64,
  },
  ArtistReleases {
    run: u64,
    shelf: ArtistShelf,
  },
  /// The tracks that follow the first page of the open album.
  AlbumMore {
    run: u64,
  },
  /// Tracks of an album that is not open, then `command`. `ticket`: the request number and the
  /// [`crate::player::PlayerState::track_gen`] of a command that starts something.
  ListTracks {
    list: Box<ListRef>,
    command: ListCommand,
    ticket: Option<(u64, u64)>,
  },
  ArtistMeta {
    name: String,
  },
  TrackCover {
    token: u64,
  },
  /// Which files of the downloads folder the download window would write again.
  Downloaded {
    token: u64,
  },
  Manage(crate::manage::ManageReply),
  /// Search of the version window opened with this token.
  Versions {
    token: u64,
  },
  /// Next tracks of the radio (of a track or "For you") of this generation.
  RadioRefill(u64),
  /// Songs for "Refresh" of "Next up", for the queue of this generation.
  Renewal(u64),
  /// New releases of followed artists.
  Releases,
  /// Liked songs of YouTube Music.
  Lyrics {
    token: u64,
  },
  LyricsWords {
    token: u64,
  },
  LyricsTranslated {
    token: u64,
  },
  LyricsSaved {
    success_message: &'static str,
  },
  Ignored,
}

/// Screen messages.
#[derive(Debug, Clone)]
pub enum UiMessage {
  Reply(ReplyTag, Result<Value, String>),
  SaveDue(u64),
  Rules(crate::rule_lists::RulesMessage),
  // Track rows.
  RowPressed(ListId, usize),
  RowEntered(ListId, usize),
  RowLeft(ListId, usize),
  /// The delay of [`HoverRest`] rang, at this instant.
  RowRested(Instant),
  RowReleased,
  MouseReleased,
  PressedElsewhere,
  RowActivated(ListId, usize),
  RowMenu(ListId, usize, Point),
  RowCommand(ListId, usize, TrackCommand),
  CurrentCommand(TrackCommand),
  CurrentMenu(Point),
  Track(Box<Track>, TrackCommand),
  Modifiers(Modifiers),
  ListScrolled(ListId, f32, f32),
  ClearSelection,
  SelectAll,
  SelectionToPlaylist,
  SelectionToFavorites,
  SelectionRemove,
  // Recherche.
  SearchInput(String),
  SearchSubmit,
  /// Enter in the search field.
  SearchEnter,
  /// Escape taken by the search field.
  SearchEscape,
  /// Arrow down (`true`) or up in the search panel.
  SearchMove(bool),
  /// An arrow or the like typed outside a list.
  LooseRowKey(RowKey),
  /// The same typed in a list, or sent on to it.
  ListKey(ListId, RowKey, Shown),
  /// The list has taken or lost the keyboard.
  ListFocus(ListId, bool, Shown),
  ShowShortcuts,
  SearchClear,
  SearchFocus,
  HistoryHover(Option<usize>),
  SetPlatform(String),
  SetSearchFilter(SearchFilter),
  /// Scrolled results page: offset and visible height (`#main-content` scroll).
  SearchScrolled(f32, f32),
  /// The end of the results page came near the screen.
  SearchEnd,
  SearchRetry,
  /// The search on screen, on another platform.
  SearchOn(String),
  /// A past search run again.
  SearchAgain(String),
  /// Pointer entered (`true`) or left (`false`) a result card.
  SearchCardHover(SearchFilter, usize, bool),
  /// Scrolled card row of the All tab.
  SearchStripScrolled(SearchFilter, f32),
  /// Pointer entered (`true`) or left (`false`) a card of the "Albums" and "My files" views.
  CardHover(CardGrid, usize, bool),
  /// Scrolled "My files" page: offset and visible height.
  LocalScrolled(f32, f32),
  /// Scrolled "Liked tracks" page: offset and visible height.
  FavoritesScrolled(f32, f32),
  /// Scrolled "Album detail" page: offset, visible height and narrow layout.
  AlbumScrolled(f32, f32, bool),
  /// Wheel turned over the column of the album, which stays in place: pixels the page moves by.
  AlbumWheel(f32),
  /// Scrolled playlist detail page: offset and visible height.
  PlaylistScrolled(f32, f32),
  /// Playlist sort menu open or closed.
  PlaylistSortOpen(bool),
  /// Scrolled "History" page: offset and visible height.
  HistoryScrolled(f32, f32),
  /// Scrolled album row of "My files" (`updateRowFade`).
  LocalAlbumsScrolled(f32),
  /// Width of the album row of "My files", reported whether its content scrolls or not.
  LocalAlbumsResized(f32),
  /// Scrolled "Playlists" page: vertical offset and size of the viewport.
  PlaylistsScrolled {
    offset: f32,
    width: f32,
    height: f32,
  },
  /// Size of the "Playlists" page, reported whether its content scrolls or not.
  PlaylistsResized {
    width: f32,
    height: f32,
  },
  /// Scrolled "Albums" page: vertical offset and size of the viewport.
  SavedAlbumsScrolled {
    offset: f32,
    width: f32,
    height: f32,
  },
  /// Size of the "Albums" page, reported whether its content scrolls or not.
  SavedAlbumsResized {
    width: f32,
    height: f32,
  },
  /// Button "Copy error & diagnostics".
  CopySearchError,
  HistoryOpen(usize),
  HistoryRemove(usize),
  HistoryClear,
  /// A library line of the search panel.
  LibraryOpen(usize),
  SuggestionOpen(usize),
  /// "Open the whole playlist".
  LinkPlaylistOpen,
  /// The answer to "Also suggest from YouTube while typing?".
  SuggestConsent(bool),
  /// The pause after the last keystroke is over.
  SuggestDue(u64),
  OpenSearchArtist(Box<ArtistHit>),
  FocusSearch,
  // Accueil.
  HomeRefresh,
  Now(crate::now_row::NowMessage),
  /// Pointer entered (`true`) or left (`false`) a home card.
  HomeHover(HomeRow, usize, bool),
  /// Scrolled card row (`updateRowFade`).
  HomeRowScrolled(HomeRow, f32),
  /// The page shows this row now, or no longer.
  HomeRowSeen(HomeRow, bool),
  /// Spotify import box: "Open Integrations" button and close icon.
  SpotifyPromoOpen,
  SpotifyPromoClose,
  /// Typed in the artist field of the home card: asks nothing.
  StarterInput(String),
  StarterSearch,
  /// Result of this rank.
  StarterPick(usize),
  /// Picked artist of this rank.
  StarterRemove(usize),
  StarterCreate,
  StarterDismiss,
  OpenMix(usize),
  /// "Play" button of a home mix card: plays in order, without opening the page.
  PlayMix(usize),
  RateMix(bool),
  SongMixesReady {
    token: u64,
    mixes: Box<SongMixes>,
  },
  CheckNetwork,
  NetworkStatus(bool),
  // Pages.
  OpenAlbum(Box<SavedAlbum>),
  OpenSavedAlbum(usize),
  OpenArtistAlbum(ArtistShelf, usize),
  OpenLocalAlbum(String),
  /// The page of the playlist of a shared link.
  OpenSharedList(Box<SharedList>),
  ToggleSaveAlbum,
  OpenArtist(String),
  ArtistToggleExpanded,
  ArtistToggleVideos,
  /// "Show all" of the albums or singles, and "Show less".
  ArtistShelfToggle(ArtistShelf),
  ArtistStripScrolled(ArtistShelf, f32),
  OpenRelatedArtist(Box<ArtistHit>),
  /// The Explore page and the page of a mood.
  Explore(ExploreMessage),
  ArtistRetry,
  ArtistFollow,
  ArtistBlock,
  ArtistBio,
  OpenFollowedArtist(usize),
  /// Card of a new release (release group ID): searches it and removes the entry.
  OpenRelease(String),
  DismissReleases,
  // Filters and sorts.
  FavoritesQuery(String),
  LocalQuery(String),
  PlaylistQuery(String),
  SetFavoritesSort(SortMode),
  SetPlaylistSort(SortMode),
  // Fichiers locaux.
  PickFiles,
  PickFolder,
  LocalPicked(Vec<std::path::PathBuf>, bool),
  /// Tracks of the files picked or dropped.
  LocalFound(Vec<Track>),
  LocalRescanned(Vec<Track>),
  ClearHistory,
  ListeningPeriod(crate::listen_months::Period),
  /// "Clear" of the "Your listening" page, once confirmed.
  ClearListening,
  /// A song turned away may be proposed again.
  ProposeAgain(riff_taste::SongId),
  /// "Refresh" of "Next up".
  RenewQueue,
  // Playlists.
  OpenPlaylist(String),
  NewPlaylist,
  /// Folders of the sidebar.
  Folder(crate::folders::FolderMessage),
  ModalName(String),
  ModalConfirm,
  ModalChoose(String),
  ModalClose,
  /// Version window: video to play for the track, `None` for the automatic resolution.
  ChooseVersion(Option<String>),
  PlaylistRename(String),
  PlaylistDescription(String),
  List(Box<ListRef>, ListCommand),
  /// Context menu of a list, at this position.
  ListMenu(Box<ListRef>, Point),
  /// Name, description and poster of liked tracks, editable like those of a playlist.
  FavoritesRename(String),
  FavoritesDescription(String),
  FavoritesPickCover,
  FavoritesCoverPicked(Option<std::path::PathBuf>),
  PlaylistDeleted(String),
  PlaylistPickCover,
  PlaylistCoverPicked(String, Option<std::path::PathBuf>),
  /// Right click on the page poster (open playlist or liked tracks): choose an image, or go back to the default poster.
  CoverMenu(Point),
  /// Goes back to the default poster of the displayed page.
  CoverReset,
  PlaylistExported(Result<String, String>),
  // Sidebar.
  SidebarTab(SidebarTab),
  /// `.sb-lib-row` library row under the pointer (index in the feed).
  SidebarRowEntered(usize),
  SidebarRowLeft(usize),
  /// Library feed scrolling (`fade-top`).
  SidebarFeedScrolled(f32),
  SidebarMenu(String, Point),
  SidebarMove(String, i32),
  SidebarReset,
  SidebarDragStart,
  SidebarDragMoved(f32),
  SidebarDragEnd,
  SidebarToggle,
  SidebarEdgeHover(bool),
  // Expanded player.
  ExpandPlayer,
  CollapsePlayer,
  /// Queue or lyrics button, tab of the column: shows this view, or closes the column if it is already shown.
  Side(SidePanel),
  /// Pointer entered or left the playbar cover.
  CoverHover(bool),
  /// Pointer entered (`true`) or left a round playbar button, identified by its glyph.
  ControlHover(crate::motion::ControlKey, bool),
  /// The element of this key left the view under the pointer (list reloaded, category changed, instance replaced in place): no
  /// exit event will come; its hover, press and ripples are forgotten without transition (`motion::ControlHover::forget`).
  ControlGone(crate::motion::ControlKey),
  /// Press on a button (`pointerdown`, with the click point relative to the button and its size) or release (`pointerup`): sets
  /// the `.pressed` class and the ripple.
  Touch(crate::motion::ControlKey, Option<(iced::Point, iced::Size)>),
  /// Pointer in `#right-panel`: shows the controls (`showRpControls`).
  PanelMoved,
  PanelLeft,
  /// Expiry of the command cache, for this generation.
  PanelControlsDue(u64),
  FileDropped(std::path::PathBuf),
  DropFlush(u64),
  /// What was dropped on the window: folders, then audio files.
  DroppedSorted(Vec<std::path::PathBuf>, Vec<std::path::PathBuf>),
  /// Reads the followed folders again. `true`: asked by "Refresh".
  RefreshFolders(bool),
  /// Menu of the followed folders.
  FoldersMenu(iced::Point),
  UnfollowFolder(String),
  /// What a reading of folders found.
  FoldersRead {
    added: Vec<Track>,
    changed: Vec<Track>,
    missing: Vec<String>,
    truncated: bool,
  },
  FocusSaved(Option<usize>),
}

/// Right panel controls (`.rp-controls-visible`): visible while the pointer moves in the panel.
#[derive(Debug, Clone, Default)]
pub struct PanelControls {
  pub visible: bool,
  pub hovered: bool,
  pub last_move: Option<Instant>,
  /// Only the expiry of the latest generation takes effect.
  pub generation: u64,
}

/// Viewport of a scrolled page, as reported by its scrollable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridViewport {
  pub offset: f32,
  pub width: f32,
  pub height: f32,
}

/// Stream preparation on hover: only for a row the pointer rests on, and not too many.
#[derive(Debug, Clone, Default)]
pub struct HoverRest {
  /// When the pointer entered the last row.
  pub since: Option<Instant>,
  /// One delay at most is pending: a message per crossed row would rebuild the view.
  pub pending: bool,
  /// Preparations of the last minute.
  pub prepared: VecDeque<Instant>,
}

/// Screen state, excluding saved data.
#[derive(Debug, Clone, Default)]
pub struct Ui {
  pub search: SearchState,
  pub home: HomeState,
  pub album: AlbumView,
  pub artist: ArtistView,
  pub explore: ExploreState,
  pub mood: MoodState,
  pub listening: ListeningView,
  /// Number of the last share window.
  pub share_token: u64,
  /// One card image at a time, even once its window is closed.
  pub share_busy: bool,
  pub playlist_id: Option<String>,
  /// Token of the last version window.
  pub versions_token: u64,
  /// Number of the last list command that starts something.
  pub list_ticket: u64,
  pub favorites_query: String,
  pub local_query: String,
  pub playlist_query: String,
  /// Playlist detail sort menu open (or the "Liked tracks" page sort menu, which has the same header).
  pub playlist_sort_open: bool,
  /// Display order of sorted and filtered lists: indices into the data.
  pub favorites_order: Vec<usize>,
  pub local_order: Vec<usize>,
  pub local_albums: Vec<crate::screens::library::LocalAlbum>,
  pub playlist_order: Vec<usize>,
  pub favorites_sorted: SortCache,
  pub playlist_sorted: SortCache,
  pub lists: HashMap<ListId, VirtualList>,
  /// Track row under the pointer (`.track-row:hover`).
  pub row_hover: Option<(ListId, usize)>,
  pub hover_rest: HoverRest,
  /// Animated hover background of track rows: one track per row, 0 at rest and 1 when hovered.
  pub row_fade: crate::motion::Tracks<(ListId, usize)>,
  /// Row the arrow keys are on. Kept once the list has lost the keyboard: the next arrow starts again from it.
  pub row_focus: Option<RowFocus>,
  /// Changes when a page shows other rows: its list drops the focus.
  pub list_epoch: u64,
  pub press: Option<RowPress>,
  pub modifiers: Modifiers,
  pub selection: HashSet<String>,
  pub selection_anchor: Option<usize>,
  pub selection_list: Option<ListId>,
  pub modal: Option<Modal>,
  pub sidebar_tab: SidebarTab,
  /// Library row under the pointer (`.sb-lib-row:hover`).
  pub sidebar_hover: Option<usize>,
  /// Vertical scrolling of the library feed, in screen pixels.
  pub sidebar_scroll: f32,
  /// Expanded player (cover, queue and bar controls over the whole window).
  pub expanded: crate::screens::expanded_player::ExpandedPlayer,
  pub jam_panel: JamPanel,
  /// `Jam` while the right column shows it, in front of the view kept in the settings.
  pub side_tool: Option<SidePanel>,
  pub sidebar_drag: Option<SidebarDrag>,
  pub playlist_drag: Option<crate::folders::PlaylistDrag>,
  pub sidebar_edge_hovered: bool,
  pub seek_preview: Option<f32>,
  pub autoplay_found: Option<AutoplayFound>,
  pub autoplay_waiting: bool,
  pub autoplay_loading: bool,
  pub radio_loading: bool,
  pub radio_waiting: bool,
  pub next: crate::what_follows::Next,
  pub mix: crate::shuffle::Mix,
  /// Fade to apply when autoplay or radio has found the next track.
  pub waiting_crossfade: Option<u32>,
  pub local_rescanned: bool,
  /// Card under the pointer (`.search-album-card:hover`) in "Albums" or "My files".
  pub card_hover: Option<(CardGrid, usize)>,
  /// Horizontal scrolling of the album row of "My files".
  pub local_albums_scroll: f32,
  /// Width of the album row of "My files" as laid out, `None` until the row is shown.
  pub local_albums_width: Option<f32>,
  /// Last scroll event of the "Playlists" page; `None` until the page reports one.
  pub playlists_view: Option<GridViewport>,
  /// Size of the "Playlists" page as laid out, `None` until the page is shown.
  pub playlists_size: Option<iced::Size>,
  /// Last scroll event of the "Albums" page; `None` until the page reports one.
  pub saved_albums_view: Option<GridViewport>,
  /// Size of the "Albums" page as laid out, `None` until the page is shown.
  pub saved_albums_size: Option<iced::Size>,
  pub folder_reading: crate::followed_folders::FolderReading,
  /// Local files the last reading did not find: their rows are greyed. Never saved.
  pub local_missing: std::collections::HashSet<String>,
  pub dropped: Vec<std::path::PathBuf>,
  pub drop_generation: u64,
  /// Ordinal of the widget that had focus before the overlay.
  pub saved_focus: Option<usize>,
  /// Settings page.
  pub prefs: crate::prefs::SettingsUi,
  /// Code editor open (plugin or theme).
  pub editor: Option<crate::code_editor::CodeEditor>,
  /// Theme editor open.
  pub theme_editor: Option<crate::theme_editor::ThemeDraft>,
  /// "Sound" view and current audio output.
  pub audio: crate::audio_prefs::AudioUi,
  /// Management screens.
  pub manage: crate::manage::ManageUi,
  /// Download window.
  pub download: crate::download_ui::DownloadUi,
  /// Animated hover of the round playbar buttons (`.btn-icon-pill`, `.control-btn`).
  pub controls: crate::motion::ControlHover,
  pub panel_controls: PanelControls,
}

impl Ui {
  /// The page shows other rows: the ring and the focus of its list are gone.
  pub(crate) fn forget_row_focus(&mut self) {
    self.row_focus = None;
    self.list_epoch = self.list_epoch.wrapping_add(1);
  }

  /// The rows of `list` are those of an album: no thumbnail, the numbers of the record. A mix is no record.
  #[must_use]
  pub fn plain_rows(&self, list: ListId) -> bool {
    list == ListId::Album && !self.album.is_mix()
  }

  /// Row step: that of `track_row`, lower in an album (without thumbnail).
  #[must_use]
  pub fn row_height(&self, id: ListId) -> f32 {
    if self.plain_rows(id) {
      crate::theme::tokens::album_detail::ROW_HEIGHT + crate::theme::tokens::track_row::LIST_GAP
    } else if id == ListId::Queue {
      crate::theme::tokens::queue::ROW_HEIGHT + crate::theme::tokens::queue::BODY_GAP
    } else {
      ROW_HEIGHT
    }
  }

  /// Scrolling of a list.
  #[must_use]
  pub fn list(&self, id: ListId) -> VirtualList {
    self
      .lists
      .get(&id)
      .copied()
      .unwrap_or_else(|| VirtualList::new(self.row_height(id), INITIAL_LIST_HEIGHT))
  }
}
