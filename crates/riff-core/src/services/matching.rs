//! Does a search result match the wanted track?

use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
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

/// Lowercase words without symbols nor Latin accents: tags and imports often leave them out.
fn norm_text(s: &str) -> String {
  let mut plain = String::with_capacity(s.len());
  for c in s.chars().flat_map(char::to_lowercase) {
    match c {
      'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => plain.push('a'),
      'ç' => plain.push('c'),
      'è' | 'é' | 'ê' | 'ë' => plain.push('e'),
      'ì' | 'í' | 'î' | 'ï' => plain.push('i'),
      'ñ' => plain.push('n'),
      'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => plain.push('o'),
      'ù' | 'ú' | 'û' | 'ü' => plain.push('u'),
      'ý' | 'ÿ' => plain.push('y'),
      'æ' => plain.push_str("ae"),
      'œ' => plain.push_str("oe"),
      'ß' => plain.push_str("ss"),
      // Accents written as separate characters, and apostrophes inside a word.
      '\u{300}'..='\u{36f}' | '\'' | '’' => {}
      _ => plain.push(c),
    }
  }
  strip_symbols(&plain)
}

fn words(text: &str) -> HashSet<&str> {
  text.split(' ').filter(|word| !word.is_empty()).collect()
}

/// Additions that do not make another recording: guests, remasters, video labels...
fn is_neutral(addition: &str) -> bool {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(
      r"(?x)^(
        (feat|ft|featuring|with|prod|from)\ .+
        | (\d{4}\ )?(digital(ly)?\ )?remaster(ed)?(\ (version|edition))?(\ \d{4})?
        | (mono|stereo|single|album|original|radio|main|clean|explicit|deluxe|bonus|standard)
          (\ (version|mix|edit|edition|track))?
        | (official|officiel|music|lyrics?|video|audio|clip|visuali[sz]er|hd|hq|4k|mv|with
          |remaster(ed)?|\d{4}|\ )+
      )$",
    )
    .expect("regex")
  });
  re.is_match(addition)
}

/// A normalized title: `main`, and `full` with the additions that count.
struct Title {
  main: String,
  full: String,
}

impl Title {
  /// `artist`: normalized, taken off titles written "Artist - Title".
  fn read(raw: &str, artist: &str) -> Self {
    static RE_GROUP: OnceLock<Regex> = OnceLock::new();
    static RE_DASH: OnceLock<Regex> = OnceLock::new();
    let re_group =
      RE_GROUP.get_or_init(|| Regex::new(r"[(\[【]([^()\[\]【】]*)[)\]】]").expect("regex"));
    let re_dash = RE_DASH.get_or_init(|| Regex::new(r"\s[-–—|]\s").expect("regex"));
    let groups: Vec<String> = re_group
      .captures_iter(raw)
      .map(|group| norm_text(&group[1]))
      .collect();
    let outside = re_group.replace_all(raw, " ");
    let mut parts: Vec<String> = re_dash.split(&outside).map(norm_text).collect();
    parts.retain(|part| !part.is_empty());
    if parts.len() > 1 && !artist.is_empty() {
      let named = parts.clone();
      parts.retain(|part| part != artist);
      if parts.is_empty() {
        parts = named;
      }
    }
    let mut parts = parts.into_iter().chain(groups);
    let main = parts.next().unwrap_or_default();
    let additions: Vec<String> = parts
      .filter(|part| !part.is_empty() && !is_neutral(part))
      .collect();
    let full = std::iter::once(main.clone())
      .chain(additions)
      .collect::<Vec<_>>()
      .join(" ");
    Self { main, full }
  }
}

/// First artist of a list. Deliberate difference from Riff: feat/ft only split as whole words
/// (Riff split "Daft Punk" into "Da" and "Taylor Swift" into "Taylor Swi").
pub(super) fn first_artist_part(artist: &str) -> String {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r"(?i)[,;&/]|\bfeat\b\.?|\bft\b\.?").expect("regex"));
  re.split(artist).next().unwrap_or(artist).to_string()
}

/// Words of a video title that say nothing about the song.
const VIDEO_WORDS: [&str; 12] = [
  "official", "officiel", "music", "video", "audio", "lyrics", "lyric", "clip", "hd", "hq", "mv",
  "4k",
];

/// Another version, or someone else's.
const MODIFIERS: [&str; 20] = [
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
  "edit",
  "originally performed",
  "in the style of",
  "made famous",
];

/// Length the searches give when the source has none.
const DEFAULT_DURATION: f64 = 180.0;

fn has_phrase(text: &str, phrase: &str) -> bool {
  format!(" {text} ").contains(&format!(" {phrase} "))
}

/// 55: same title; 40: same song, other version; 35: nearly the same words; `None`: another title.
fn score_title(wanted: &Title, found: &Title, artist: &str) -> Option<f64> {
  let artist = words(artist);
  let strip = |text| -> HashSet<&str> {
    let (all, wanted) = (words(text), words(&wanted.full));
    let kept: HashSet<&str> = all
      .iter()
      .copied()
      .filter(|word| {
        wanted.contains(word) || !(artist.contains(word) || VIDEO_WORDS.contains(word))
      })
      .collect();
    if kept.is_empty() { all } else { kept }
  };
  let (want, find) = (words(&wanted.full), strip(&found.full));
  if want == find {
    return Some(55.0);
  }
  // "No. 1" is not "No. 2".
  let numbers = |set: &HashSet<&str>| -> HashSet<String> {
    set
      .iter()
      .filter(|word| word.bytes().all(|b| b.is_ascii_digit()))
      .map(ToString::to_string)
      .collect()
  };
  let is_version = |title: &Title| {
    title.full == title.main || MODIFIERS.iter().any(|m| has_phrase(&title.full, m))
  };
  if words(&wanted.main) == strip(&found.main) && is_version(wanted) && is_version(found) {
    return Some(40.0);
  }
  let (want_numbers, find_numbers) = (numbers(&want), numbers(&find));
  if !want_numbers.is_subset(&find_numbers) && !find_numbers.is_subset(&want_numbers) {
    return None;
  }
  let common = want.intersection(&find).count() as f64;
  let near = common / want.len() as f64 >= 0.8 && common / find.len() as f64 >= 0.75;
  near.then_some(35.0)
}

/// 45: same artist; 32: named in the title only; 0: nothing to compare; -35: another artist.
fn score_artist(wanted: &str, found: &str, found_title: &str) -> f64 {
  if wanted.is_empty() || wanted == "unknown artist" {
    return 0.0;
  }
  let (want, find) = (words(wanted), words(found));
  if !find.is_empty()
    && (want.is_subset(&find)
      || find.is_subset(&want)
      || wanted.replace(' ', "") == found.replace(' ', ""))
  {
    45.0
  } else if want.is_subset(&words(found_title)) && !has_phrase(found_title, &format!("by {wanted}"))
  {
    32.0
  } else if find.is_empty() {
    0.0
  } else {
    -35.0
  }
}

#[must_use]
pub fn score_imported_candidate(
  target_title: &str,
  target_artist: &str,
  target_dur: f64,
  cand: &Value,
) -> f64 {
  let cand_title = cand.get("title").and_then(Value::as_str).unwrap_or("");
  let mut t_artist = norm_text(&first_artist_part(target_artist));
  if t_artist.is_empty() {
    t_artist = norm_text(target_artist);
  }
  let c_artist = norm_text(cand.get("artist").and_then(Value::as_str).unwrap_or(""));
  let wanted = Title::read(target_title, &t_artist);
  let found = Title::read(cand_title, &t_artist);
  let title = if wanted.full.is_empty() {
    // Only symbols, such as "?".
    let same = !cand_title.trim().is_empty() && cand_title.trim() == target_title.trim();
    same.then_some(55.0)
  } else if found.full.is_empty() {
    None
  } else {
    score_title(&wanted, &found, &t_artist)
  };
  let Some(mut score) = title else {
    return -500.0;
  };
  let artist = score_artist(&t_artist, &c_artist, &norm_text(cand_title));
  score += artist;
  if score == 55.0 && (t_artist.is_empty() || t_artist == "unknown artist") {
    // The exact title is all there is to compare.
    score += 10.0;
  }

  let target_text = format!("{} {}", norm_text(target_artist), wanted.full);
  let cand_text = format!("{c_artist} {}", found.full);
  for modifier in MODIFIERS {
    match (
      has_phrase(&target_text, modifier),
      has_phrase(&cand_text, modifier),
    ) {
      (false, true) => score -= 95.0,
      (true, false) => score -= 15.0,
      (true, true) if artist > 0.0 => score += 22.0,
      _ => {}
    }
  }

  let c_dur = cand
    .get("duration")
    .and_then(Value::as_f64)
    .filter(|&secs| secs != DEFAULT_DURATION)
    .unwrap_or(0.0);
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

  fn accepted(title: &str, artist: &str, duration: f64, found: (&str, &str, u32)) -> bool {
    let candidate = json!({ "title": found.0, "artist": found.1, "duration": found.2 });
    best_match(title, artist, duration, &[candidate]).is_some()
  }

  /// Results the searches really give when the wanted track is not there.
  #[test]
  fn other_songs_are_refused() {
    for (title, artist, duration, found) in [
      (
        "Nour El Ein",
        "Amr Diab",
        305.0,
        ("KALAM EL EIN", "AMR DIAB", 312),
      ),
      (
        "Nour El Ein",
        "Amr Diab",
        0.0,
        ("KALAM EL EIN", "AMR DIAB", 312),
      ),
      (
        "Sunday",
        "Pat Boone",
        135.0,
        ("Sunday Morning", "Pat Boone", 140),
      ),
      (
        "Nocturnes, Op. 9: No. 2",
        "Rubinstein",
        0.0,
        ("Nocturnes, Op. 9: No. 1", "Rubinstein", 330),
      ),
      (
        "Symphony No. 5 - I. Allegro",
        "Karajan",
        0.0,
        ("Symphony No. 5 - II. Andante", "Karajan", 600),
      ),
      (
        "Echoes, Pt. 1",
        "Pink Floyd",
        0.0,
        ("Echoes, Pt. 2", "Pink Floyd", 400),
      ),
      (
        "Bohemian Rhapsody",
        "Queen",
        0.0,
        ("Bohemian Rhapsody by Queen", "Various Artists", 344),
      ),
      (
        "No One Knows",
        "Queen",
        0.0,
        ("No One Knows", "Queens of the Stone Age", 278),
      ),
      (
        "Three Little Birds",
        "Bob Marley",
        183.0,
        ("Three Little Birds", "Elisa & Shablo", 184),
      ),
      (
        "Hello",
        "Adele",
        295.0,
        ("Hello (Originally Performed by Adele)", "Karaoke Hits", 295),
      ),
      (
        "Comfortably Numb (Live)",
        "Pink Floyd",
        455.0,
        ("Comfortably Numb (Live)", "Green", 453),
      ),
      (
        "Get Lucky",
        "Daft Punk",
        369.0,
        ("Get Lucky (Live)", "Daft Punk", 369),
      ),
      ("Hello", "Adele", 295.0, ("Hello", "Adele", 31)),
      ("?", "XXXTENTACION", 0.0, ("!", "XXXTENTACION", 100)),
    ] {
      assert!(
        !accepted(title, artist, duration, found),
        "{title}: {found:?}"
      );
    }
  }

  #[test]
  fn the_same_song_is_accepted_however_it_is_written() {
    for (title, artist, duration, found) in [
      (
        "Bohemian Rhapsody - Remastered 2011",
        "Queen",
        354.0,
        ("Bohemian Rhapsody (2011 Remaster)", "Queen", 355),
      ),
      (
        "Bohemian Rhapsody",
        "Queen",
        0.0,
        (
          "Queen – Bohemian Rhapsody (Official Video Remastered)",
          "Queen Official",
          360,
        ),
      ),
      (
        "Get Lucky - Radio Edit",
        "Daft Punk",
        248.0,
        ("Get Lucky (feat. Pharrell Williams)", "Daft Punk", 370),
      ),
      (
        "Désenchantée",
        "Mylène Farmer",
        0.0,
        ("Desenchantee", "Mylene Farmer", 322),
      ),
      (
        "De\u{301}senchante\u{301}e",
        "Myle\u{300}ne Farmer",
        0.0,
        ("Désenchantée", "Mylène Farmer", 322),
      ),
      (
        "Don't Stop Me Now",
        "Queen",
        210.0,
        ("Dont Stop Me Now", "Queen", 211),
      ),
      (
        "夜に駆ける",
        "YOASOBI",
        261.0,
        (
          "YOASOBI「夜に駆ける」 Official Music Video",
          "Ayase / YOASOBI",
          260,
        ),
      ),
      (
        "Sittin' On the Dock of the Bay",
        "Otis Redding",
        0.0,
        ("(Sittin' On) The Dock of the Bay", "Otis Redding", 163),
      ),
      ("99 Problems", "JAY Z", 0.0, ("99 Problems", "JAY-Z", 235)),
      (
        "Halo",
        "Beyoncé feat. Someone",
        0.0,
        ("Halo", "Beyoncé", 262),
      ),
      (
        "Music",
        "Madonna",
        0.0,
        ("Music (Official Video)", "Madonna", 285),
      ),
      (
        "Fix You (Live in Buenos Aires)",
        "Coldplay",
        0.0,
        ("Fix You", "Coldplay", 296),
      ),
      ("Halo", "", 0.0, ("Halo", "Beyoncé", 262)),
      ("Halo", "Beyoncé", 262.0, ("Halo", "", 262)),
      ("Long Song", "Band", 600.0, ("Long Song", "Band", 180)),
      ("?", "XXXTENTACION", 0.0, ("?", "XXXTENTACION", 100)),
    ] {
      assert!(
        accepted(title, artist, duration, found),
        "{title}: {found:?}"
      );
    }
  }

  /// 40 real searches. `good`: the same recording, `null` when in doubt.
  #[test]
  fn real_searches_never_give_a_wrong_track() {
    let cases: Vec<Value> =
      serde_json::from_str(include_str!("../../tests/fixtures/matching.json")).expect("fixture");
    assert_eq!(cases.len(), 40);
    for case in &cases {
      let text = |key: &str| case[key].as_str().expect("text");
      let candidates = case["candidates"].as_array().expect("candidates");
      let duration = case["duration"].as_f64().expect("duration");
      let best = best_match(text("title"), text("artist"), duration, candidates);
      let known = candidates.iter().any(|candidate| candidate["good"] == true);
      match best {
        Some(best) => assert_ne!(best["good"], false, "{}: {best}", text("title")),
        None => assert!(!known, "{} refused", text("title")),
      }
    }
  }
}
