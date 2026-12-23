//! Does a search result match the wanted track?

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Below this score, a result is another track and must not be played.
pub const MIN_MATCH_SCORE: f64 = 60.0;

/// Best result for the track, or `None` when none is this track. `duration`: seconds, 0 if unknown.
/// Candidates: `title`, `artist` and `duration` in seconds.
#[must_use]
pub fn best_match<'a>(
  title: &str,
  artist: &str,
  duration: f64,
  candidates: &'a [Value],
) -> Option<&'a Value> {
  candidates
    .iter()
    .map(|candidate| {
      (
        score_imported_candidate(title, artist, duration, candidate),
        candidate,
      )
    })
    .filter(|(score, _)| *score >= MIN_MATCH_SCORE)
    .reduce(|best, next| if next.0 > best.0 { next } else { best })
    .map(|(_, candidate)| candidate)
}

/// The track a caller asked for. Without a title (only a query or an address), any result is accepted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wanted<'a> {
  pub title: &'a str,
  pub artist: &'a str,
  /// Seconds, 0 if unknown.
  pub duration: f64,
}

impl Wanted<'_> {
  #[must_use]
  pub fn is_known(&self) -> bool {
    !self.title.trim().is_empty()
  }

  /// `candidates`: the forms one result can be read as, in the format of [`best_match`].
  #[must_use]
  pub fn accepts(&self, candidates: &[Value]) -> bool {
    !self.is_known() || best_match(self.title, self.artist, self.duration, candidates).is_some()
  }
}

/// What the sources said while resolving one track.
#[derive(Debug, Default)]
pub struct Verdict {
  answered: AtomicBool,
  accepted: AtomicBool,
}

impl Verdict {
  /// A source answered with results.
  pub fn answer(&self) {
    self.answered.store(true, Ordering::Relaxed);
  }

  /// The requested track, or a result that matches it, is being resolved.
  pub fn accept(&self) {
    self.accepted.store(true, Ordering::Relaxed);
  }

  /// Sources answered, and none of their results is the track.
  #[must_use]
  pub fn not_found(&self) -> bool {
    self.answered.load(Ordering::Relaxed) && !self.accepted.load(Ordering::Relaxed)
  }
}

pub(super) fn strip_symbols(s: &str) -> String {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r"[^\p{L}\p{N}\s]").expect("regex"));
  re.replace_all(s, " ")
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}

fn norm_text(s: &str) -> String {
  strip_symbols(&s.to_lowercase())
}

/// First artist of a list. Deliberate difference from Riff: feat/ft only split as whole words
/// (Riff split "Daft Punk" into "Da" and "Taylor Swift" into "Taylor Swi").
pub(super) fn first_artist_part(artist: &str) -> String {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r"(?i)[,;&/]|\bfeat\b\.?|\bft\b\.?").expect("regex"));
  re.split(artist).next().unwrap_or(artist).to_string()
}

#[must_use]
pub fn score_imported_candidate(
  target_title: &str,
  target_artist: &str,
  target_dur: f64,
  cand: &Value,
) -> f64 {
  let cand_title = cand.get("title").and_then(Value::as_str).unwrap_or("");
  if cand_title.is_empty() {
    return -999.0;
  }
  let t_title = norm_text(target_title);
  let c_title = norm_text(cand_title);
  let mut t_artist = norm_text(&first_artist_part(target_artist));
  if t_artist.is_empty() {
    t_artist = norm_text(target_artist);
  }
  let c_artist = norm_text(cand.get("artist").and_then(Value::as_str).unwrap_or(""));
  let c_full = format!("{c_artist} {c_title}");
  if t_title.is_empty() || c_title.is_empty() {
    return -999.0;
  }

  let mut score = 0.0;
  if c_title == t_title {
    score += 55.0;
  } else if c_title.contains(&t_title) || t_title.contains(&c_title) {
    score += 35.0;
  } else {
    let words: Vec<&str> = t_title
      .split(' ')
      .filter(|w| w.chars().count() > 1)
      .collect();
    if !words.is_empty() {
      let hits = words.iter().filter(|w| c_title.contains(*w)).count();
      let ratio = hits as f64 / words.len() as f64;
      if ratio < 0.45 {
        return -500.0;
      }
      score += ratio * 28.0;
    }
  }

  if !t_artist.is_empty() && t_artist != "unknown artist" {
    if c_artist == t_artist || c_artist.contains(&t_artist) || t_artist.contains(&c_artist) {
      score += 45.0;
    } else if c_full.contains(&t_artist) {
      score += 32.0;
    } else {
      score -= 35.0;
    }
  }

  const MODIFIERS: [&str; 18] = [
    "slowed",
    "reverb",
    "sped up",
    "speed up",
    "nightcore",
    "hardstyle",
    "remix",
    "bootleg",
    "mashup",
    "8d",
    "karaoke",
    "instrumental",
    "cover",
    "live",
    "tribute",
    "bass boosted",
    "phonk remix",
    "edit",
  ];
  let norm_target_artist = norm_text(target_artist);
  for m in MODIFIERS {
    let in_target = t_title.contains(m) || norm_target_artist.contains(m);
    let in_cand = c_full.contains(m);
    if in_cand && !in_target {
      score -= 95.0;
    } else if in_cand && in_target {
      score += 22.0;
    }
  }

  let c_dur = cand.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
  if target_dur > 30.0 && c_dur > 30.0 {
    let diff = (target_dur - c_dur).abs();
    if diff <= 3.0 {
      score += 35.0;
    } else if diff <= 8.0 {
      score += 20.0;
    } else if diff <= 15.0 {
      score += 8.0;
    } else if diff > 45.0 {
      score -= 35.0;
    }
  }
  if target_dur > 45.0 && c_dur > 0.0 && c_dur < 35.0 {
    return -500.0;
  }
  score
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn candidate_score_prefers_exact_match_and_penalizes_remix() {
    let exact = json!({ "title": "Get Lucky", "artist": "Daft Punk", "duration": 369 });
    let remix =
      json!({ "title": "Get Lucky (Nightcore remix)", "artist": "Some Channel", "duration": 200 });
    let a = score_imported_candidate("Get Lucky", "Daft Punk", 369.0, &exact);
    let b = score_imported_candidate("Get Lucky", "Daft Punk", 369.0, &remix);
    assert!(a > 100.0 && b < a);
    assert_eq!(
      score_imported_candidate(
        "Get Lucky",
        "Daft Punk",
        369.0,
        &json!({ "title": "Unrelated words here", "artist": "x" })
      ),
      -500.0
    );
  }

  #[test]
  fn another_track_is_never_the_best_match() {
    let other = json!({ "title": "Get Lucky", "artist": "Cover Band", "duration": 251 });
    let right = json!({ "title": "Get Lucky", "artist": "Daft Punk", "duration": 370 });
    assert_eq!(
      best_match(
        "Get Lucky",
        "Daft Punk",
        369.0,
        std::slice::from_ref(&other)
      ),
      None
    );
    let candidates = [other, right];
    assert_eq!(
      best_match("Get Lucky", "Daft Punk", 369.0, &candidates),
      Some(&candidates[1])
    );
  }
}
