//! The mixes of the home: the moment of the day, what is on repeat, what is worth hearing again, then one Daily Mix per
//! world of the listener, all chosen by the recommendation engine on this computer. Nothing is asked of any service,
//! not even a cover.

use crate::app::{App, Effect};
use crate::library::split_artists;
use crate::listen_log::MAX_KEY;
use crate::prefs::DAILY_MIXES;
use crate::refusals::Slot;
use crate::screens::Screen;
use crate::taste::{MIXES, NOW, Songs, Wanted, song_id};
use crate::user_data::{DailyMix, DailyMixes, Track};
use crate::visuals::state::quiet_url;
use riff_taste::{Mixes, Pick, SongId, Usage, Why, WorldMix};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Songs of a mix.
pub const MIX_LIMIT: usize = 20;
/// A mix with fewer songs is not kept.
pub const MIX_MIN_TRACKS: usize = 8;
/// Names of worlds kept from one day to the next, and songs kept with each.
const MAX_NAMES: usize = 12;
const MAX_NAME_SONGS: usize = 200;
/// Artists in the name of a world, and under the card of another mix.
const NAME_ARTISTS: usize = 2;
const CARD_ARTISTS: usize = 3;
/// Kept in a mix: the covers of its card, and whether its world has no lyrics.
const MOSAIC: &str = "mosaic";
const NO_LYRICS: &str = "noLyrics";
/// Id of the mix of the part of the day.
const MOMENT: &str = "mix-moment";

/// The name a world was given, and its songs, by which it is known again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldName {
  pub artists: Vec<String>,
  pub songs: Vec<SongId>,
}

impl WorldName {
  pub(crate) fn to_json(&self) -> Value {
    let songs: Vec<&str> = self.songs.iter().map(SongId::as_str).collect();
    json!({ "artists": self.artists, "songs": songs })
  }

  /// The names of `taste.json`: what is unreadable is left out, and the world named again.
  pub(crate) fn read_all(value: Option<&Value>) -> Vec<Self> {
    let texts = |value: &Value, most: usize| -> Vec<String> {
      let texts = value.as_array().into_iter().flatten();
      texts
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty() && text.chars().count() <= MAX_KEY)
        .take(most)
        .map(str::to_string)
        .collect()
    };
    let names = value.and_then(Value::as_array).into_iter().flatten();
    names
      .filter_map(|name| {
        let artists = texts(&name["artists"], NAME_ARTISTS);
        let songs = texts(&name["songs"], MAX_NAME_SONGS);
        let songs: Vec<SongId> = songs.iter().map(|id| SongId::new(id)).collect();
        (!artists.is_empty() && !songs.is_empty()).then_some(Self { artists, songs })
      })
      .take(MAX_NAMES)
      .collect()
  }
}

/// The name of each world, and the names to keep. A world takes the name it has the most songs of; a name goes to one
/// world, the one with the most of its songs. `fresh` names a world that takes none.
fn name_worlds(
  saved: &[WorldName],
  worlds: &[WorldMix],
  blocked: impl Fn(&str) -> bool,
  fresh: impl Fn(&[SongId]) -> Vec<String>,
) -> (Vec<Vec<String>>, Vec<WorldName>) {
  let members: Vec<HashSet<&SongId>> = worlds
    .iter()
    .map(|world| world.members.iter().collect())
    .collect();
  let mut shared: Vec<(usize, usize, usize)> = Vec::new();
  for (world, members) in members.iter().enumerate() {
    for (name, held) in saved.iter().enumerate() {
      let count = held.songs.iter().filter(|id| members.contains(id)).count();
      if count > 0 {
        shared.push((count, world, name));
      }
    }
  }
  shared.sort_by_key(|&(count, world, name)| (std::cmp::Reverse(count), world, name));
  let mut taken = vec![false; saved.len()];
  let mut given: Vec<Option<Vec<String>>> = vec![None; worlds.len()];
  for (_, world, name) in shared {
    let (Some(given), Some(taken), Some(held)) =
      (given.get_mut(world), taken.get_mut(name), saved.get(name))
    else {
      continue;
    };
    if given.is_some() || *taken {
      continue;
    }
    let artists: Vec<String> = held
      .artists
      .iter()
      .filter(|artist| !blocked(artist))
      .cloned()
      .collect();
    *taken = true;
    *given = (!artists.is_empty()).then_some(artists);
  }
  let names: Vec<Vec<String>> = given
    .into_iter()
    .zip(worlds)
    .map(|(given, world)| given.unwrap_or_else(|| fresh(&world.members)))
    .collect();
  let mut kept: Vec<WorldName> = names
    .iter()
    .zip(worlds)
    .filter(|(artists, _)| !artists.is_empty())
    .map(|(artists, world)| WorldName {
      artists: artists.clone(),
      songs: world.members.iter().take(MAX_NAME_SONGS).cloned().collect(),
    })
    .collect();
  // A world away today, offline for one, finds its name again: without the songs now in another.
  for (held, _) in saved.iter().zip(&taken).filter(|(_, taken)| !**taken) {
    let songs: Vec<SongId> = held
      .songs
      .iter()
      .filter(|id| members.iter().all(|members| !members.contains(id)))
      .cloned()
      .collect();
    if songs.len() >= MIX_MIN_TRACKS {
      kept.push(WorldName {
        artists: held.artists.clone(),
        songs,
      });
    }
  }
  kept.truncate(MAX_NAMES);
  (names, kept)
}

/// The first `most` distinct names.
fn distinct<'a>(names: impl Iterator<Item = &'a str>, most: usize) -> Vec<String> {
  let mut seen = HashSet::new();
  names
    .filter(|name| seen.insert(name.to_lowercase()))
    .take(most)
    .map(str::to_string)
    .collect()
}

/// The main artist of a song, `None` for no name.
fn main_artist(artist: &str) -> Option<String> {
  if artist.trim().is_empty() || artist.eq_ignore_ascii_case("unknown artist") {
    return None;
  }
  split_artists(artist).into_iter().next()
}

/// The mixes of the home, as it holds them.
#[derive(Debug, Clone, Default)]
pub struct MixRow {
  /// Answered while the cards were under the eyes: shown at the next visit.
  next: Option<DailyMixes>,
  /// With the day, which draw: "Refresh" asks for another one.
  pub draw: u32,
  /// The next answer is shown at once.
  forced: bool,
  /// When the home was last opened, in ms.
  opened: Option<i64>,
  /// To be asked once "Right now" is answered: its songs are left out of the mixes.
  due: bool,
  /// The day and the part of it the last question was asked in.
  asked: Option<(String, Slot)>,
}

/// The covers of a mix card: four for a mosaic, else one. Remote ones show only if already on the disk.
pub(crate) fn mix_covers(mix: &DailyMix) -> Vec<String> {
  let kept: Vec<String> = mix
    .extra
    .get(MOSAIC)
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .take(4)
    .map(str::to_string)
    .collect();
  let urls = if kept.is_empty() {
    mix.tracks.iter().filter_map(Track::thumb_url).collect()
  } else {
    kept
  };
  let mut seen = HashSet::new();
  let covers = urls.into_iter().filter(|url| seen.insert(url.clone()));
  covers.take(4).map(quiet_url).collect()
}

/// Takes songs out of a mix.
pub(crate) fn mix_without(mix: &mut DailyMix, gone: impl Fn(&Track) -> bool) {
  let before = mix.tracks.len();
  mix.tracks.retain(|track| !gone(track));
  // The covers of the card may be those of what just left.
  if mix.tracks.len() != before {
    mix.extra.remove(MOSAIC);
  }
}

/// Whether the card says the mix has no lyrics.
pub(crate) fn without_lyrics(mix: &DailyMix) -> bool {
  mix.extra.get(NO_LYRICS) == Some(&Value::Bool(true))
}

impl App {
  /// Asks for the mixes; after "Right now" if it is being asked, nothing while their section is hidden.
  pub(crate) fn mixes_ask(&mut self) {
    if !self.home_section_shown(DAILY_MIXES) {
      self.ui.home.mixes.due = false;
      return;
    }
    self.ui.home.mixes.due = self.taste_waits(NOW);
    if self.ui.home.mixes.due {
      return;
    }
    let wanted = Wanted {
      places: MIX_LIMIT,
      usage: Usage::Home,
      songs: Songs::Mixes,
      hidden: self.now_songs().cloned().collect(),
      discover: false,
      draw: self.ui.home.mixes.draw,
    };
    self.ui.home.mixes.asked = Some((self.today(), self.slot()));
    if !self.ask_taste(MIXES, wanted) {
      self.ui.home.mixes.forced = false;
    }
  }

  /// Asks, and shows the answer as soon as it comes.
  pub(crate) fn mixes_force(&mut self) {
    self.ui.home.mixes.forced = true;
    self.mixes_ask();
  }

  /// The day or the part of it changed since the last question, or none was asked.
  fn mixes_stale(&self) -> bool {
    let asked = self.ui.home.mixes.asked.as_ref();
    asked.is_none_or(|(day, slot)| *day != self.today() || *slot != self.slot())
  }

  pub(crate) fn mixes_ask_if_stale(&mut self) {
    if self.ui.home.started && self.mixes_stale() {
      self.mixes_ask();
    }
  }

  /// A mix holds a song "Right now" shows.
  fn mixes_share(&self) -> bool {
    let now: HashSet<&SongId> = self.now_songs().collect();
    let shown = self.data.daily_mixes.iter();
    let mut mixes = shown
      .chain(&self.ui.home.mixes.next)
      .flat_map(|mixes| &mixes.mixes);
    mixes.any(|mix| {
      let mut tracks = mix.tracks.iter();
      tracks.any(|track| now.contains(&song_id(track, &self.data.platform)))
    })
  }

  /// "Right now" was answered, or never will be.
  pub(crate) fn mixes_after_now(&mut self) {
    if self.ui.home.mixes.due || self.mixes_share() {
      self.mixes_ask();
    }
  }

  /// The home comes on screen: what waited is shown, and old or repeating mixes are asked again.
  pub(crate) fn mixes_home_shown(&mut self) -> Vec<Effect> {
    let next = self.ui.home.mixes.next.take();
    self.ui.home.mixes.opened = Some(self.clock.ms());
    let effects = next.map_or_else(Vec::new, |next| self.mixes_show(next));
    if self.ui.home.started && (self.mixes_stale() || self.mixes_share()) {
      self.mixes_ask();
    }
    effects
  }

  /// The listens were cleared or replaced: nothing of the old mixes stays.
  pub(crate) fn mixes_reset(&mut self) {
    self.data.daily_mixes = None;
    self.mixes_replaced();
  }

  /// The data was replaced: what waited was made from the old one.
  pub(crate) fn mixes_replaced(&mut self) {
    let row = &mut self.ui.home.mixes;
    row.next = None;
    row.asked = None;
    if self.ui.home.started {
      self.mixes_force();
    }
  }

  /// The engine has answered the mixes, or never will.
  pub(crate) fn mixes_answered(&mut self, answered: bool) -> Vec<Effect> {
    match self.taste_mixes(MIXES).filter(|_| answered) {
      Some(mixes) => self.mixes_take(&mixes),
      None => {
        self.ui.home.mixes.forced = false;
        Vec::new()
      }
    }
  }

  /// Shows the mixes of an answer at once when nobody has read the old ones, else at the next visit.
  fn mixes_take(&mut self, answer: &Mixes) -> Vec<Effect> {
    let (mixes, mut effects) = self.mixes_built(answer);
    let now = self.clock.ms();
    let watched = self.screen == Screen::Home
      && self
        .data
        .daily_mixes
        .as_ref()
        .is_some_and(|shown| !shown.mixes.is_empty());
    // The cards of another day or of another part of it are wrong, read or not.
    let outdated = self.data.daily_mixes.as_ref().is_some_and(|shown| {
      let moment = |all: &DailyMixes| {
        let mut mixes = all.mixes.iter();
        let found = mixes.find(|mix| mix.id.as_deref() == Some(MOMENT));
        found.and_then(|mix| mix.title.clone())
      };
      shown.day != mixes.day || moment(shown).is_some_and(|title| Some(title) != moment(&mixes))
    });
    let row = &mut self.ui.home.mixes;
    let soon = row
      .opened
      .is_some_and(|at| (0..crate::now_row::SOON_MS).contains(&now.saturating_sub(at)));
    if std::mem::take(&mut row.forced) || soon || outdated || !watched {
      row.next = None;
      effects.extend(self.mixes_show(mixes));
    } else {
      row.next = Some(mixes);
    }
    effects
  }

  fn mixes_show(&mut self, mixes: DailyMixes) -> Vec<Effect> {
    if self.data.daily_mixes.as_ref() == Some(&mixes) {
      return Vec::new();
    }
    self.data.daily_mixes = Some(mixes);
    vec![self.data_changed()]
  }

  /// The cards of an answer, named, with their tracks; what was learned of the names is kept.
  fn mixes_built(&mut self, answer: &Mixes) -> (DailyMixes, Vec<Effect>) {
    let tracks: HashMap<SongId, Track> = self
      .taste_list(MIXES)
      .iter()
      .map(|one| (one.pick.song.clone(), one.track.clone()))
      .collect();
    let slot = self
      .ui
      .home
      .mixes
      .asked
      .as_ref()
      .map_or_else(|| self.slot(), |asked| asked.1);
    let moment = match slot {
      Slot::Morning => "Morning mix",
      Slot::Afternoon => "Afternoon mix",
      Slot::Evening => "Evening mix",
      Slot::Night => "Night mix",
    };
    let mut mixes = Vec::new();
    for (id, title, picks) in [
      (MOMENT, moment, &answer.moment),
      ("mix-repeat", "On repeat", &answer.repeat),
      ("mix-again", "Rediscover", &answer.again),
    ] {
      if let Some(mut mix) = self.mix_of(picks, &tracks) {
        let artists = mix.tracks.iter().filter_map(|track| {
          let artist = track.artist.as_deref()?;
          main_artist(artist)
        });
        let artists: Vec<String> = artists.collect();
        mix.artists = distinct(artists.iter().map(String::as_str), CARD_ARTISTS);
        (mix.id, mix.title) = (Some(id.to_string()), Some(title.to_string()));
        mixes.push(mix);
      }
    }
    let (names, kept) = name_worlds(
      &self.taste.worlds,
      &answer.worlds,
      |artist| self.data.is_artist_blocked(artist),
      |members| self.world_artists(members),
    );
    let mut number = 0;
    for (world, artists) in answer.worlds.iter().zip(names) {
      if let Some(mut mix) = self.mix_of(&world.picks, &tracks) {
        number += 1;
        mix.artists = artists;
        mix.id = Some(format!("daily-mix-{number}"));
        mix.title = Some(format!("Daily Mix {number}"));
        if world.beats {
          mix.extra.insert(NO_LYRICS.to_string(), Value::Bool(true));
        }
        mixes.push(mix);
      }
    }
    let mut effects = Vec::new();
    if !answer.worlds.is_empty() {
      effects.extend(self.taste_named(kept));
    }
    let day = self
      .ui
      .home
      .mixes
      .asked
      .as_ref()
      .map_or_else(|| self.today(), |asked| asked.0.clone());
    let mixes = DailyMixes {
      day: Some(day),
      mixes,
    };
    (mixes, effects)
  }

  /// The tracks of these picks with the covers of their card, `None` if too few are left.
  fn mix_of(&self, picks: &[Pick], tracks: &HashMap<SongId, Track>) -> Option<DailyMix> {
    let found = picks
      .iter()
      .filter_map(|pick| Some((pick, tracks.get(&pick.song)?)));
    let found: Vec<(&Pick, &Track)> = found.collect();
    if found.len() < MIX_MIN_TRACKS {
      return None;
    }
    // The covers of songs already heard are the likeliest to be on the disk.
    let new = |pick: &Pick| matches!(pick.why, Why::Beside(_) | Why::Library);
    let heard = found.iter().filter(|(pick, _)| !new(pick));
    let never = found.iter().filter(|(pick, _)| new(pick));
    let mut seen = HashSet::new();
    let covers: Vec<String> = heard
      .chain(never)
      .filter_map(|(_, track)| self.cover_of(track))
      .filter(|url| seen.insert(url.clone()))
      .take(4)
      .collect();
    let mut mix = DailyMix {
      tracks: found.into_iter().map(|(_, track)| track.clone()).collect(),
      ..DailyMix::default()
    };
    mix.extra.insert(MOSAIC.to_string(), json!(covers));
    Some(mix)
  }

  /// The two artists of a world the most listened to, its songs being in that order.
  fn world_artists(&self, members: &[SongId]) -> Vec<String> {
    // The log and the reserve answer for most; the library is read only for what they miss.
    let mut told: HashMap<&SongId, String> = members
      .iter()
      .filter_map(|id| {
        let logged = self.journal.log.song(id).map(|song| song.artist.clone());
        let artist = logged.or_else(|| self.reserve.song(id).map(|song| song.artist))?;
        Some((id, artist))
      })
      .collect();
    let data = &self.data;
    let missing: HashMap<&str, &SongId> = members
      .iter()
      .filter(|id| !told.contains_key(id))
      .map(|id| (id.as_str(), id))
      .collect();
    if !missing.is_empty() {
      // Most tracks are told apart by their raw id, which costs nothing to compare.
      let raw: HashSet<&str> = missing
        .keys()
        .filter_map(|id| Some(id.split_once(':')?.1))
        .collect();
      let listed = data.playlists.iter().flat_map(|playlist| &playlist.tracks);
      for track in data.favorites.iter().chain(&data.local_files).chain(listed) {
        if track.id.as_deref().is_some_and(|id| !raw.contains(id)) {
          continue;
        }
        if let Some(&id) = missing.get(song_id(track, &data.platform).as_str()) {
          told
            .entry(id)
            .or_insert_with(|| track.artist.clone().unwrap_or_default());
        }
      }
    }
    // By lowercased name: what it weighs, where it came first, and how it is written.
    let mut artists: HashMap<String, (usize, usize, String)> = HashMap::new();
    for (place, id) in members.iter().enumerate() {
      let Some(artist) = told.get(id).and_then(|artist| main_artist(artist)) else {
        continue;
      };
      if data.is_artist_blocked(&artist) {
        continue;
      }
      let held = artists
        .entry(artist.to_lowercase())
        .or_insert((0, place, artist));
      held.0 += members.len() - place;
    }
    let mut artists: Vec<(usize, usize, String)> = artists.into_values().collect();
    artists.sort_by_key(|&(weight, place, _)| (std::cmp::Reverse(weight), place));
    artists
      .into_iter()
      .take(NAME_ARTISTS)
      .map(|artist| artist.2)
      .collect()
  }

  /// The mixes shown, then those that wait for the next visit.
  pub(crate) fn every_mixes(&mut self) -> impl Iterator<Item = &mut DailyMixes> {
    let next = &mut self.ui.home.mixes.next;
    self.data.daily_mixes.iter_mut().chain(next)
  }

  /// Blocked songs and artists leave at once; a mix too short goes.
  pub(crate) fn mixes_purge(&mut self) {
    let mut shown = self.data.daily_mixes.take();
    let mut next = self.ui.home.mixes.next.take();
    for mixes in shown.iter_mut().chain(&mut next) {
      for mix in &mut mixes.mixes {
        mix_without(mix, |track| self.data.is_blocked(track));
        mix
          .artists
          .retain(|name| !self.data.is_artist_blocked(name));
      }
      mixes.mixes.retain(|mix| mix.tracks.len() >= MIX_MIN_TRACKS);
    }
    self.data.daily_mixes = shown;
    self.ui.home.mixes.next = next;
  }
}

#[cfg(test)]
#[path = "daily_mixes_tests.rs"]
mod tests;
