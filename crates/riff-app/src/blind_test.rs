//! Blind test: the draw, the four answers and the points. Everything here is pure; the game is in `game.rs`.

mod game;

pub use game::{BlindMessage, BlindTest, Choice, MASK_PLATFORM, Outcome, Phase, is_masked};

use crate::library::{clean_artist_name, split_artists, strip_featuring};
use crate::stream::local_path;
use crate::user_data::Track;
use std::collections::HashSet;
use std::time::Duration;

pub const EXTRACTS: usize = 10;
pub const EXTRACT: Duration = Duration::from_secs(10);
/// The right answer stays on screen this long before the next extract.
pub const REVEAL: Duration = Duration::from_secs(4);
pub const ANSWERS: usize = 4;
/// Shorter, or of unknown length: a third of it in, there may not be an extract left.
pub const MIN_DURATION_SECS: f64 = 45.0;
/// Extracts that cannot be played in a row before the game gives up.
pub const MAX_FAILURES: u32 = 5;
const BASE_POINTS: u32 = 500;
const SPEED_POINTS: u32 = 500;

/// A track of the list that can be drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
  pub track: Track,
  /// Lowercase, cleaned: two answers never share one.
  artists: Vec<String>,
  title: String,
}

impl Candidate {
  fn new(track: &Track) -> Option<Self> {
    let title = strip_featuring(track.title.as_deref()?)
      .trim()
      .to_lowercase();
    let artist = track.artist.as_deref()?.trim();
    let long = track
      .duration
      .is_some_and(|secs| secs.is_finite() && secs >= MIN_DURATION_SECS);
    if title.is_empty() || artist.is_empty() || !long {
      return None;
    }
    if track.is_local() && local_path(track).is_none() {
      return None;
    }
    let mut artists: Vec<String> = split_artists(artist)
      .iter()
      .map(|name| clean_artist_name(name).to_lowercase())
      .filter(|name| !name.is_empty())
      .collect();
    if artists.is_empty() {
      artists.push(artist.to_lowercase());
    }
    Some(Self {
      track: track.clone(),
      artists,
      title,
    })
  }

  fn clashes(&self, other: &Self) -> bool {
    self.title == other.title
      || self
        .artists
        .iter()
        .any(|artist| other.artists.contains(artist))
  }
}

/// Why a list cannot be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
  FewArtists,
  FewTracks,
}

fn shuffle<T>(list: &mut [T], random: &mut dyn FnMut(usize) -> usize) {
  for index in (1..list.len()).rev() {
    list.swap(index, random(index + 1).min(index));
  }
}

/// Three wrong answers for `right`, taken in `order`.
fn wrong_answers(pool: &[Candidate], right: usize, order: &[usize]) -> Option<Vec<usize>> {
  let mut picked = vec![right];
  for &other in order {
    let candidate = pool.get(other)?;
    if picked
      .iter()
      .all(|&taken| pool.get(taken).is_some_and(|t| !t.clashes(candidate)))
    {
      picked.push(other);
      if picked.len() == ANSWERS {
        picked.remove(0);
        return Some(picked);
      }
    }
  }
  None
}

/// Those with the fewest artists first: a collaboration taken early can leave no room for the fourth answer.
fn fewest_artists_first(pool: &[Candidate], order: &mut [usize]) {
  order.sort_by_key(|&index| pool.get(index).map_or(0, |c| c.artists.len()));
}

/// What a list gives a game.
#[derive(Debug, Clone, PartialEq)]
pub struct Draw {
  /// Every playable track: where the answers come from.
  pub pool: Vec<Candidate>,
  /// Indexes in `pool` that can be an extract, shuffled: the first [`EXTRACTS`] are played, the rest replaces
  /// those that fail.
  pub order: Vec<usize>,
}

pub fn draw(
  tracks: &[Track],
  blocked: &dyn Fn(&Track) -> bool,
  random: &mut dyn FnMut(usize) -> usize,
) -> Result<Draw, Refusal> {
  let mut seen = HashSet::new();
  let pool: Vec<Candidate> = tracks
    .iter()
    .filter(|track| !blocked(track))
    .filter_map(Candidate::new)
    .filter(|c| seen.insert((c.artists.clone(), c.title.clone())))
    .collect();
  let titles: HashSet<&str> = pool.iter().map(|c| c.title.as_str()).collect();
  if titles.len() < ANSWERS {
    return Err(Refusal::FewTracks);
  }
  let mut fewest: Vec<usize> = (0..pool.len()).collect();
  fewest_artists_first(&pool, &mut fewest);
  // A track that cannot get its three wrong answers stays one for the others, and is never an extract.
  let mut order: Vec<usize> = (0..pool.len())
    .filter(|&right| wrong_answers(&pool, right, &fewest).is_some())
    .collect();
  if order.len() < ANSWERS {
    return Err(Refusal::FewArtists);
  }
  shuffle(&mut order, random);
  Ok(Draw { pool, order })
}

/// The four answers of the extract `right`, as indexes in `pool`, the right one at a random place.
pub fn answers(
  pool: &[Candidate],
  right: usize,
  random: &mut dyn FnMut(usize) -> usize,
) -> Option<[usize; ANSWERS]> {
  let mut order: Vec<usize> = (0..pool.len()).filter(|&i| i != right).collect();
  shuffle(&mut order, random);
  let mut picked = wrong_answers(pool, right, &order)
    .or_else(|| {
      fewest_artists_first(pool, &mut order);
      wrong_answers(pool, right, &order)
    })
    // The very order [`draw`] accepted the extract on.
    .or_else(|| {
      order.sort_unstable();
      fewest_artists_first(pool, &mut order);
      wrong_answers(pool, right, &order)
    })?;
  picked.insert(random(ANSWERS).min(ANSWERS - 1), right);
  picked.try_into().ok()
}

/// A right answer is worth 500, and up to 500 more the sooner it comes within the extract.
#[must_use]
pub fn points(right: bool, elapsed: Duration) -> u32 {
  if !right {
    return 0;
  }
  let extract = EXTRACT.as_millis();
  let left = extract - elapsed.as_millis().min(extract);
  let speed = u128::from(SPEED_POINTS) * left / extract;
  BASE_POINTS + u32::try_from(speed).unwrap_or(0)
}

/// Where an extract begins: a third of the way in.
#[must_use]
pub fn start_of(track: &Track) -> Duration {
  track
    .duration
    .and_then(|secs| Duration::try_from_secs_f64(secs / 3.0).ok())
    .unwrap_or(Duration::ZERO)
}

#[cfg(test)]
#[path = "blind_test_tests.rs"]
mod tests;
