//! Explore page and page of a mood: what they ask the core for, and what it answers.

use crate::app::{App, Effect};
use crate::i18n::I18n;
use crate::prefs::TRENDING;
use crate::screens::Screen;
use crate::search_results::{artist_of, list_of};
use crate::ui::{ArtistHit, HomeRow, ReplyTag};
use crate::update::{TRENDING_FRESH_MS, get_json, pairs, tracks_of};
use crate::user_data::{SavedAlbum, TrackCache};
use riff_core::services::matching::norm_text;
use riff_core::services::ytm_radio::is_video_id;
use serde_json::Value;

/// The charts of the world: also shown to a country without any.
pub const WORLD: &str = "ZZ";

/// Countries the charts exist for, with their English names, and the world.
pub const COUNTRIES: [(&str, &str); 69] = [
  (WORLD, "Worldwide"),
  ("AE", "United Arab Emirates"),
  ("AR", "Argentina"),
  ("AT", "Austria"),
  ("AU", "Australia"),
  ("BE", "Belgium"),
  ("BO", "Bolivia"),
  ("BR", "Brazil"),
  ("CA", "Canada"),
  ("CH", "Switzerland"),
  ("CL", "Chile"),
  ("CO", "Colombia"),
  ("CR", "Costa Rica"),
  ("CZ", "Czechia"),
  ("DE", "Germany"),
  ("DK", "Denmark"),
  ("DO", "Dominican Republic"),
  ("EC", "Ecuador"),
  ("EE", "Estonia"),
  ("EG", "Egypt"),
  ("ES", "Spain"),
  ("FI", "Finland"),
  ("FR", "France"),
  ("GB", "United Kingdom"),
  ("GT", "Guatemala"),
  ("HK", "Hong Kong"),
  ("HN", "Honduras"),
  ("HU", "Hungary"),
  ("ID", "Indonesia"),
  ("IE", "Ireland"),
  ("IL", "Israel"),
  ("IN", "India"),
  ("IS", "Iceland"),
  ("IT", "Italy"),
  ("JP", "Japan"),
  ("KE", "Kenya"),
  ("KR", "South Korea"),
  ("LU", "Luxembourg"),
  ("MX", "Mexico"),
  ("MY", "Malaysia"),
  ("NG", "Nigeria"),
  ("NI", "Nicaragua"),
  ("NL", "Netherlands"),
  ("NO", "Norway"),
  ("NZ", "New Zealand"),
  ("PA", "Panama"),
  ("PE", "Peru"),
  ("PH", "Philippines"),
  ("PL", "Poland"),
  ("PT", "Portugal"),
  ("PY", "Paraguay"),
  ("RO", "Romania"),
  ("RS", "Serbia"),
  ("RU", "Russia"),
  ("SA", "Saudi Arabia"),
  ("SE", "Sweden"),
  ("SG", "Singapore"),
  ("SV", "El Salvador"),
  ("TH", "Thailand"),
  ("TR", "Turkey"),
  ("TW", "Taiwan"),
  ("TZ", "Tanzania"),
  ("UA", "Ukraine"),
  ("UG", "Uganda"),
  ("US", "United States"),
  ("UY", "Uruguay"),
  ("VN", "Vietnam"),
  ("ZA", "South Africa"),
  ("ZW", "Zimbabwe"),
];

/// Bounds of what is read from the core, as it bounds what it sends.
const MAX_PLAYLISTS: usize = 10;
const MAX_ARTISTS: usize = 40;
const MAX_GROUPS: usize = 20;
const MAX_TILES: usize = 60;
const MAX_ROWS: usize = 20;
const MAX_ROW_ITEMS: usize = 50;
const MAX_ALBUMS: usize = 200;
const MAX_TRACKS: usize = 100;

/// An entry of the list of countries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountryChoice {
  pub code: &'static str,
  pub label: String,
}

impl std::fmt::Display for CountryChoice {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.write_str(&self.label)
  }
}

/// The list of countries, in the language of the interface and in the order of the displayed names.
#[must_use]
pub fn country_choices(i18n: &I18n) -> Vec<CountryChoice> {
  let mut choices: Vec<CountryChoice> = COUNTRIES
    .iter()
    .map(|(code, name)| CountryChoice {
      code,
      label: i18n.t(name),
    })
    .collect();
  choices.sort_by_cached_key(|choice| norm_text(&choice.label));
  choices
}

/// A row of cards of the Explore page that scrolls sideways.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExploreStrip {
  Charts,
  Albums,
  Artists,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExploreMessage {
  /// Country of the system, `None` when it says none.
  SystemRegion(Option<String>),
  /// Country chosen in the list.
  Country(&'static str),
  /// "Try again".
  Retry,
  /// Tile of a mood, by its rank among all of them.
  OpenMood(usize),
  /// Vertical offset of the Explore page or of the page of a mood.
  Scrolled(f32),
  /// Size of that page.
  Resized {
    width: f32,
    height: f32,
  },
  StripScrolled(ExploreStrip, f32),
  MoodStripScrolled(usize, f32),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Charts {
  /// The country shown, [`WORLD`] when the one asked has no charts.
  pub country: String,
  pub playlists: Vec<SavedAlbum>,
  pub artists: Vec<ArtistHit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoodTile {
  pub title: String,
  pub params: String,
  /// ARGB, 0 when unknown.
  pub color: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoodGroup {
  pub title: String,
  pub tiles: Vec<MoodTile>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistRow {
  pub title: String,
  pub playlists: Vec<SavedAlbum>,
}

/// A part of the Explore page, loaded on its own.
#[derive(Debug, Clone)]
pub struct Block<T> {
  pub data: Option<T>,
  pub loading: bool,
  /// Failure of the last request, when there is nothing to show instead.
  pub error: Option<String>,
  /// Token of the last request: the reply of an older one is dropped.
  pub token: u64,
  /// Time of `data`, 0 while it has to be asked again.
  pub at: i64,
  /// Country and language of the last request.
  pub key: (String, String),
}

impl<T> Default for Block<T> {
  fn default() -> Self {
    Self {
      data: None,
      loading: false,
      error: None,
      token: 0,
      at: 0,
      key: Default::default(),
    }
  }
}

impl<T> Block<T> {
  fn stale(&self, country: &str, lang: &str, now: i64) -> bool {
    !self.loading
      && (self.data.is_none()
        || self.key.0 != country
        || self.key.1 != lang
        || now - self.at >= TRENDING_FRESH_MS)
  }

  fn start(&mut self, country: &str, lang: &str) -> u64 {
    self.token += 1;
    self.loading = true;
    self.error = None;
    self.at = 0;
    self.key = (country.to_string(), lang.to_string());
    self.token
  }

  /// Forgets the data; the replies awaited stay dropped.
  fn reset(&mut self) {
    *self = Self {
      token: self.token + 1,
      ..Self::default()
    };
  }

  /// Nothing to show but a failure.
  #[must_use]
  pub fn failed(&self) -> bool {
    self.data.is_none() && self.error.is_some()
  }

  fn fail(&mut self, reason: String) {
    self.loading = false;
    if self.data.is_none() {
      self.error = Some(reason);
    }
  }

  fn fill(&mut self, data: T, now: i64) {
    self.loading = false;
    self.error = None;
    self.data = Some(data);
    self.at = now;
  }
}

/// State of the Explore page, and what both pages share.
#[derive(Debug, Clone, Default)]
pub struct ExploreState {
  pub charts: Block<Charts>,
  pub moods: Block<Vec<MoodGroup>>,
  pub albums: Block<Vec<SavedAlbum>>,
  /// Country of the system once asked: `Some(None)` when it has none.
  pub system_region: Option<Option<String>>,
  pub region_asked: bool,
  /// The list of countries, built when a page opens.
  pub choices: Vec<CountryChoice>,
  /// Opening number: each one starts at the top, its rows of cards at their start.
  pub view_run: u64,
  /// Vertical offset of the page on screen.
  pub offset: f32,
  /// Size of that page, once laid out.
  pub size: Option<(f32, f32)>,
  /// Offsets of the rows of cards, by [`ExploreStrip`].
  pub strips: [f32; 3],
}

/// Page of a mood or of a genre.
#[derive(Debug, Clone, Default)]
pub struct MoodState {
  /// Token of the request.
  pub run: u64,
  pub title: String,
  pub params: String,
  pub rows: Vec<PlaylistRow>,
  pub loading: bool,
  pub error: Option<String>,
  /// Offset of each row of cards.
  pub strips: Vec<f32>,
}

/// The reply of an explore route, or why there is none.
fn answer(result: Result<Value, String>) -> Result<Value, String> {
  let value = result?;
  if value["success"].as_bool() == Some(true) {
    return Ok(value);
  }
  Err(
    value["error"]
      .as_str()
      .unwrap_or("YouTube Music request failed")
      .to_string(),
  )
}

fn entries(value: &Value, most: usize) -> impl Iterator<Item = &Value> {
  value.as_array().into_iter().flatten().take(most)
}

fn text(value: &Value) -> String {
  value.as_str().unwrap_or_default().to_string()
}

fn lists(value: &Value, most: usize) -> Vec<SavedAlbum> {
  entries(value, most).filter_map(list_of).collect()
}

fn mood_group(value: &Value) -> MoodGroup {
  let tiles = entries(&value["items"], MAX_TILES)
    .map(|item| MoodTile {
      title: text(&item["title"]),
      params: text(&item["params"]),
      color: item["color"]
        .as_u64()
        .and_then(|color| u32::try_from(color).ok())
        .unwrap_or(0),
    })
    .collect();
  MoodGroup {
    title: text(&value["title"]),
    tiles,
  }
}

impl App {
  /// The country chosen, else the one of the system; `None` until the system has answered.
  #[must_use]
  pub fn explore_country(&self) -> Option<String> {
    self.settings.explore_country.clone().or_else(|| {
      let region = self.ui.explore.system_region.as_ref()?;
      Some(region.clone().unwrap_or_else(|| WORLD.to_string()))
    })
  }

  /// The country the selector shows: the one of the charts on screen, else the one asked.
  #[must_use]
  pub fn shown_country(&self) -> &'static str {
    let wanted = match &self.ui.explore.charts.data {
      Some(charts) => Some(charts.country.clone()),
      None => self.explore_country(),
    };
    COUNTRIES
      .iter()
      .find(|(code, _)| wanted.as_deref() == Some(*code))
      .map_or(WORLD, |(code, _)| *code)
  }

  /// No block has anything to show but a failure.
  #[must_use]
  pub fn explore_failed(&self) -> bool {
    let explore = &self.ui.explore;
    self.ui.home.trending.is_empty()
      && explore.charts.failed()
      && explore.moods.failed()
      && explore.albums.failed()
  }

  fn ask_region(&mut self) -> Vec<Effect> {
    if std::mem::replace(&mut self.ui.explore.region_asked, true) {
      Vec::new()
    } else {
      vec![Effect::SystemRegion]
    }
  }

  /// The charts of `country`: the block of the page and the "Trending now" row of the home.
  fn fetch_charts(&mut self, country: &str) -> Effect {
    let cached = self.data.trending_cache.as_ref();
    if cached.and_then(|cache| cache.country.as_deref()) != Some(country) {
      self.ui.home.trending.clear();
    }
    self.ui.home.trending_loading = true;
    let lang = self.settings.ui_lang.clone();
    let token = self.ui.explore.charts.start(country, &lang);
    let query = pairs(&[("country", country), ("hl", &lang)]);
    get_json(ReplyTag::Charts { token }, "/api/ytm/charts", query)
  }

  /// What the home row is missing, or has too old, or from another country.
  pub(crate) fn trending_loads(&mut self) -> Vec<Effect> {
    if !self.home_section_shown(TRENDING) || self.ui.home.trending_loading {
      return Vec::new();
    }
    let Some(country) = self.explore_country() else {
      return self.ask_region();
    };
    let fresh = self.data.trending_cache.as_ref().is_some_and(|cache| {
      cache.country.as_ref() == Some(&country)
        && cache
          .ts
          .is_some_and(|ts| self.clock.ms() - ts < TRENDING_FRESH_MS)
    });
    if fresh && !self.ui.home.trending.is_empty() {
      return Vec::new();
    }
    vec![self.fetch_charts(&country)]
  }

  /// The blocks of the Explore page that are missing or too old.
  pub(crate) fn explore_loads(&mut self) -> Vec<Effect> {
    let Some(country) = self.explore_country() else {
      return self.ask_region();
    };
    let lang = self.settings.ui_lang.clone();
    let now = self.clock.ms();
    let mut effects = Vec::new();
    if self.ui.explore.charts.stale(&country, &lang, now) {
      effects.push(self.fetch_charts(&country));
    }
    // The moods stay the same from one country to another.
    if self.ui.explore.moods.stale("", &lang, now) {
      let token = self.ui.explore.moods.start("", &lang);
      let query = pairs(&[("country", &country), ("hl", &lang)]);
      effects.push(get_json(ReplyTag::Moods { token }, "/api/ytm/moods", query));
    }
    if self.ui.explore.albums.stale(&country, "", now) {
      effects.push(self.fetch_albums(&country));
    }
    effects
  }

  fn fetch_albums(&mut self, country: &str) -> Effect {
    let token = self.ui.explore.albums.start(country, "");
    let query = pairs(&[("country", country)]);
    get_json(ReplyTag::NewAlbums { token }, "/api/ytm/new-albums", query)
  }

  fn fetch_mood(&mut self) -> Effect {
    let country = self.explore_country().unwrap_or_else(|| WORLD.to_string());
    let mood = &mut self.ui.mood;
    mood.run += 1;
    mood.loading = true;
    mood.error = None;
    let query = pairs(&[
      ("params", &mood.params),
      ("country", &country),
      ("hl", &self.settings.ui_lang),
    ]);
    get_json(ReplyTag::Mood { run: mood.run }, "/api/ytm/mood", query)
  }

  /// A spinner of a part that is not there yet is on screen.
  pub(crate) fn explore_spinner_shown(&self) -> bool {
    let explore = &self.ui.explore;
    match self.screen {
      Screen::Explore => {
        let waiting = |missing: bool, error: &Option<String>| missing && error.is_none();
        waiting(explore.charts.data.is_none(), &explore.charts.error)
          || waiting(explore.moods.data.is_none(), &explore.moods.error)
          || waiting(explore.albums.data.is_none(), &explore.albums.error)
      }
      Screen::Mood => self.ui.mood.loading,
      _ => false,
    }
  }

  /// The page on screen starts at its top, its rows of cards at their start.
  pub(crate) fn explore_opened(&mut self) {
    let explore = &mut self.ui.explore;
    explore.view_run += 1;
    explore.offset = 0.0;
    explore.strips = [0.0; 3];
    explore.choices = country_choices(&self.i18n);
    self.ui.mood.strips.fill(0.0);
    if let Some(slot) = HomeRow::Chart.index() {
      self.ui.home.scroll[slot] = 0.0;
    }
    self.ui.home.hover = None;
  }

  pub(crate) fn charts_reply(&mut self, token: u64, result: Result<Value, String>) -> Vec<Effect> {
    if token != self.ui.explore.charts.token {
      return Vec::new();
    }
    self.ui.home.trending_loading = false;
    let value = match answer(result) {
      Ok(value) => value,
      Err(reason) => {
        self.ui.explore.charts.fail(reason);
        return Vec::new();
      }
    };
    let charts = Charts {
      country: text(&value["country"]),
      playlists: lists(&value["playlists"], MAX_PLAYLISTS),
      artists: entries(&value["artists"], MAX_ARTISTS)
        .filter_map(artist_of)
        .filter(|artist| !self.data.is_artist_blocked(&artist.name))
        .collect(),
    };
    self.ui.explore.charts.fill(charts, self.clock.ms());
    let mut tracks = tracks_of(&value["tracks"]);
    tracks.retain(|track| track.id.as_deref().is_some_and(is_video_id));
    tracks.truncate(MAX_TRACKS);
    if tracks.is_empty() {
      // Without its songs the charts are asked again at the next opening.
      self.ui.explore.charts.at = 0;
      return Vec::new();
    }
    self.data.trending_cache = Some(TrackCache {
      ts: Some(self.clock.ms()),
      tracks: tracks.clone(),
      country: Some(self.ui.explore.charts.key.0.clone()),
    });
    tracks.retain(|track| !self.data.is_blocked(track));
    self.ui.home.trending = tracks;
    vec![self.data_changed()]
  }

  pub(crate) fn moods_reply(&mut self, token: u64, result: Result<Value, String>) {
    if token != self.ui.explore.moods.token {
      return;
    }
    match answer(result) {
      Ok(value) => {
        let groups = entries(&value["groups"], MAX_GROUPS)
          .map(mood_group)
          .collect();
        self.ui.explore.moods.fill(groups, self.clock.ms());
      }
      Err(reason) => self.ui.explore.moods.fail(reason),
    }
  }

  pub(crate) fn new_albums_reply(&mut self, token: u64, result: Result<Value, String>) {
    if token != self.ui.explore.albums.token {
      return;
    }
    match answer(result) {
      Ok(value) => {
        let mut albums = lists(&value["albums"], MAX_ALBUMS);
        albums.retain(|album| {
          let artist = album.artist.as_deref().unwrap_or_default();
          !self.data.is_artist_blocked(artist)
        });
        self.ui.explore.albums.fill(albums, self.clock.ms());
      }
      Err(reason) => self.ui.explore.albums.fail(reason),
    }
  }

  pub(crate) fn mood_reply(&mut self, run: u64, result: Result<Value, String>) {
    let mood = &mut self.ui.mood;
    if run != mood.run {
      return;
    }
    mood.loading = false;
    match answer(result) {
      Ok(value) => {
        let title = text(&value["title"]);
        if !title.is_empty() {
          mood.title = title;
        }
        mood.rows = entries(&value["sections"], MAX_ROWS)
          .map(|row| PlaylistRow {
            title: text(&row["title"]),
            playlists: lists(&row["playlists"], MAX_ROW_ITEMS),
          })
          .collect();
        mood.strips = vec![0.0; mood.rows.len()];
      }
      Err(reason) => mood.error = Some(reason),
    }
  }

  fn open_mood(&mut self, index: usize) -> Vec<Effect> {
    let Some(tile) = self
      .ui
      .explore
      .moods
      .data
      .iter()
      .flatten()
      .flat_map(|group| &group.tiles)
      .nth(index)
      .cloned()
    else {
      return Vec::new();
    };
    self.ui.mood = MoodState {
      run: self.ui.mood.run,
      title: tile.title,
      params: tile.params,
      ..MoodState::default()
    };
    let request = self.fetch_mood();
    let mut effects = self.update(crate::app::Message::Navigate(Screen::Mood));
    effects.push(request);
    effects
  }

  pub(crate) fn update_explore(&mut self, message: ExploreMessage) -> Vec<Effect> {
    match message {
      ExploreMessage::SystemRegion(region) => {
        self.ui.explore.system_region = Some(region);
        let mut effects = Vec::new();
        if self.ui.home.started {
          effects.extend(self.trending_loads());
        }
        if self.screen == Screen::Explore {
          effects.extend(self.explore_loads());
        }
        effects
      }
      ExploreMessage::Country(code) => {
        if self.explore_country().as_deref() == Some(code) {
          return Vec::new();
        }
        self.settings.explore_country = Some(code.to_string());
        self.ui.explore.charts.reset();
        self.ui.explore.albums.reset();
        self.ui.explore.strips = [0.0; 3];
        self.ui.home.trending.clear();
        let mut effects = self.save_settings();
        effects.push(self.fetch_charts(code));
        effects.push(self.fetch_albums(code));
        effects
      }
      ExploreMessage::Retry => match self.screen {
        Screen::Mood => vec![self.fetch_mood()],
        _ => self.explore_loads(),
      },
      ExploreMessage::OpenMood(index) => self.open_mood(index),
      ExploreMessage::Scrolled(offset) => {
        self.ui.explore.offset = offset;
        Vec::new()
      }
      ExploreMessage::Resized { width, height } => {
        self.ui.explore.size = Some((width, height));
        Vec::new()
      }
      ExploreMessage::StripScrolled(strip, offset) => {
        self.ui.explore.strips[strip as usize] = offset;
        Vec::new()
      }
      ExploreMessage::MoodStripScrolled(row, offset) => {
        if let Some(known) = self.ui.mood.strips.get_mut(row) {
          *known = offset;
        }
        Vec::new()
      }
    }
  }
}

#[cfg(test)]
#[path = "explore_tests.rs"]
mod tests;
