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

/// A result with a real title and artist. The YouTube searches fill in "untitled" and "Unknown Artist" when
/// they no longer understand the answer: this says nothing about the track.
#[must_use]
pub fn is_readable(candidate: &Value) -> bool {
  let is_real = |key: &str, filler: &str| {
    candidate
      .get(key)
      .and_then(Value::as_str)
      .is_some_and(|text| !text.trim().is_empty() && text != filler)
  };
  is_real("title", "untitled") && is_real("artist", "Unknown Artist")
}

/// What the sources said while resolving one track.
#[derive(Debug, Default)]
pub struct Verdict {
  answered: AtomicBool,
  accepted: AtomicBool,
}

impl Verdict {
  /// YouTube answered with results. SoundCloud alone does not hold enough music to say "not found".
  pub fn answer(&self) {
    self.answered.store(true, Ordering::Relaxed);
  }

  /// The requested track, or a result that matches it, is being resolved.
  pub fn accept(&self) {
    self.accepted.store(true, Ordering::Relaxed);
  }

  /// YouTube answered, and no result of any source is the track.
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
#[must_use]
pub fn norm_text(s: &str) -> String {
  strip_symbols(&fold_letters(s))
}

/// Lowercase, Latin accents and apostrophes dropped, stylized letters read. Other symbols are kept.
#[must_use]
pub fn fold_letters(s: &str) -> String {
  let mut plain = String::with_capacity(s.len());
  let mut chars = s.chars().flat_map(char::to_lowercase).peekable();
  while let Some(c) = chars.next() {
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
      // P!nk, Ke$ha, A$AP.
      '!' if chars.peek().is_some_and(|next| next.is_alphabetic()) => plain.push('i'),
      '$' if chars.peek().is_some_and(|next| next.is_alphabetic()) => plain.push('s'),
      // Accents written as separate characters, and apostrophes inside a word.
      '\u{300}'..='\u{36f}' | '\'' | '’' => {}
      _ => plain.push(c),
    }
  }
  plain
}

/// "2", "two" and "II" are the same number.
fn number_of(word: &str) -> Option<String> {
  const NAMES: [(&str, &str); 12] = [
    ("one", "i"),
    ("two", "ii"),
    ("three", "iii"),
    ("four", "iv"),
    ("five", "v"),
    ("six", "vi"),
    ("seven", "vii"),
    ("eight", "viii"),
    ("nine", "ix"),
    ("ten", "x"),
    ("eleven", "xi"),
    ("twelve", "xii"),
  ];
  if word.bytes().any(|b| b.is_ascii_digit()) {
    return Some(word.trim_start_matches('0').to_string());
  }
  let at = NAMES
    .iter()
    .position(|(name, roman)| *name == word || *roman == word)?;
  Some((at + 1).to_string())
}

/// Words that are written, left out or translated at will.
const SMALL_WORDS: [&str; 12] = [
  "the", "a", "an", "and", "n", "et", "le", "la", "les", "l", "und", "y",
];

fn words(text: &str) -> HashSet<String> {
  let all = || text.split(' ').filter(|word| !word.is_empty());
  let written = |word: &str| number_of(word).unwrap_or_else(|| word.to_string());
  let kept: HashSet<String> = all()
    .filter(|word| !SMALL_WORDS.contains(word))
    .map(written)
    .collect();
  if kept.is_empty() {
    all().map(written).collect()
  } else {
    kept
  }
}

/// Additions that do not make another recording: guests, remasters, video labels...
/// `in_brackets`: after a dash, "From..." and "With..." can be the title itself.
fn is_neutral(addition: &str, in_brackets: bool) -> bool {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(
      r"(?x)^(
        (feat|ft|featuring|prod)\ .+
        | (\d{4}\ )?(digital(ly)?\ )?remaster(ed)?(\ (version|edition))?(\ \d{4})?
        | \d{4}\ (mix|version|edit)
        | (mono|stereo|single|album|original|radio|main|clean|explicit|deluxe|bonus|standard)
          (\ (version|mix|edit|edition|track))?
        | (official|officiel|music|lyrics?|video|audio|clip|visuali[sz]er|hd|hq|4k|mv|with
          |remaster(ed)?|\d{4}|\ )+
      )$",
    )
    .expect("regex")
  });
  re.is_match(addition)
    || in_brackets && (addition.starts_with("with ") || addition.starts_with("from "))
}

/// A normalized title: `main`, and `full` with the additions that count.
struct Title {
  main: String,
  full: String,
  /// All the additions that count are in brackets.
  bracketed: bool,
}

impl Title {
  /// `artist`: normalized, taken off titles written "Artist - Title".
  fn read(raw: &str, artist: &str) -> Self {
    static RE_TRACK: OnceLock<Regex> = OnceLock::new();
    static RE_GROUP: OnceLock<Regex> = OnceLock::new();
    static RE_DASH: OnceLock<Regex> = OnceLock::new();
    // Track number of a file name: "01 Title", but not "99 Problems".
    let re_track = RE_TRACK.get_or_init(|| Regex::new(r"^\s*0\d[\s._-]+").expect("regex"));
    let re_group =
      RE_GROUP.get_or_init(|| Regex::new(r"[(\[【]([^()\[\]【】]*)[)\]】]").expect("regex"));
    let re_dash = RE_DASH.get_or_init(|| Regex::new(r"\s[-–—|]\s").expect("regex"));
    let raw = re_track.replace(raw, "");
    let groups: Vec<String> = re_group
      .captures_iter(&raw)
      .map(|group| norm_text(&group[1]))
      .filter(|group| !group.is_empty())
      .collect();
    let outside = re_group.replace_all(&raw, " ");
    let mut parts: Vec<String> = re_dash.split(&outside).map(norm_text).collect();
    parts.retain(|part| !part.is_empty());
    if parts.len() > 1 && !artist.is_empty() {
      let named = parts.clone();
      parts.retain(|part| part != artist);
      if parts.is_empty() {
        parts = named;
      }
    }
    let mut parts = parts.into_iter();
    let mut groups = groups.into_iter();
    let main = parts.next().or_else(|| groups.next()).unwrap_or_default();
    let after_dash: Vec<String> = parts.filter(|part| !is_neutral(part, false)).collect();
    let bracketed = after_dash.is_empty();
    let full = std::iter::once(main.clone())
      .chain(after_dash)
      .chain(groups.filter(|group| !is_neutral(group, true)))
      .collect::<Vec<_>>()
      .join(" ");
    Self {
      main,
      full,
      bracketed,
    }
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

/// Two spellings of a word: "remaster" and "remastered", "colour" and "color".
fn is_spelling(a: &str, b: &str) -> bool {
  let common = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
  common >= 4 && common * 10 >= a.chars().count().max(b.chars().count()) * 7
}

/// One title has all the numbers of the other, as many times.
fn numbers_agree(a: &str, b: &str) -> bool {
  let numbers = |text: &str| text.split(' ').filter_map(number_of).collect::<Vec<_>>();
  let left_out = |from: Vec<String>, mut all: Vec<String>| {
    from.into_iter().any(|number| {
      let at = all.iter().position(|other| *other == number);
      at.map(|at| all.swap_remove(at)).is_none()
    })
  };
  !left_out(numbers(a), numbers(b)) || !left_out(numbers(b), numbers(a))
}

/// 55: same title; 40: same song, other version; 35: nearly the same words; `None`: another title.
/// `close`: the lengths are known and nearly equal.
fn score_title(wanted: &Title, found: &Title, artist: &str, close: bool) -> Option<f64> {
  let artist = words(artist);
  let want = words(&wanted.full);
  let strip = |text| {
    let all = words(text);
    let kept: HashSet<String> = all
      .iter()
      .filter(|word| {
        want.contains(*word) || !(artist.contains(*word) || VIDEO_WORDS.contains(&word.as_str()))
      })
      .cloned()
      .collect();
    if kept.is_empty() { all } else { kept }
  };
  let find = strip(&found.full);
  if want == find {
    return Some(55.0);
  }
  let same_main = words(&wanted.main) == strip(&found.main);
  let is_version = |title: &Title| {
    title.full == title.main || MODIFIERS.iter().any(|m| has_phrase(&title.full, m))
  };
  if same_main && is_version(wanted) && is_version(found) {
    return Some(40.0);
  }
  let missing: Vec<&String> = want.difference(&find).collect();
  let added: Vec<&String> = find.difference(&want).collect();
  let is_number = |word: &&String| number_of(word).is_some();
  // "No. 1" is not "No. 2", nor "Suite No. 1: I" "Suite No. 1: III".
  if !numbers_agree(&wanted.full, &found.full) {
    return None;
  }
  // "Escape" and "Escape (The Piña Colada Song)".
  let alias = |plain: &Title, longer: &Title, extra: &[&String]| {
    plain.full == plain.main && longer.bracketed && !extra.iter().any(is_number)
  };
  if same_main && (close || alias(wanted, found, &added) || alias(found, wanted, &missing)) {
    return Some(40.0);
  }
  // A word replaced by another is another title, unless it is a spelling.
  let replaced = !missing.is_empty()
    && !added.is_empty()
    && !missing
      .iter()
      .all(|word| added.iter().any(|other| is_spelling(word, other)));
  if replaced {
    return None;
  }
  let common = (want.len() - missing.len()) as f64;
  let near = common / want.len() as f64 >= 0.75 && common / find.len() as f64 >= 0.75;
  near.then_some(35.0)
}

/// The names of an artist field, without what a channel adds to them.
fn artist_names(artist: &str) -> Vec<String> {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(r"(?i)[,;&/|+·•]|\b(?:feat|ft|featuring|vs|with|and|et|x)\b\.?").expect("regex")
  });
  const LABELS: [&str; 7] = [
    "the", "official", "officiel", "topic", "channel", "music", "band",
  ];
  re.split(artist)
    .map(|name| {
      let name = norm_text(name);
      let name = name.strip_suffix("vevo").unwrap_or(&name).trim();
      let kept: Vec<&str> = name
        .split(' ')
        .filter(|word| !LABELS.contains(word))
        .collect();
      if kept.is_empty() {
        name.to_string()
      } else {
        kept.join(" ")
      }
    })
    .filter(|name| !name.is_empty())
    .collect()
}

pub(super) fn is_nobody(artist: &str) -> bool {
  matches!(
    norm_text(artist).as_str(),
    "" | "unknown artist" | "various artists" | "various"
  )
}

/// 45: same artist; 32: named in the title only, for the same length; 0: nothing to compare; -35: another artist.
fn score_artist(wanted: &str, found: &str, found_title: &str, close: bool) -> f64 {
  if is_nobody(wanted) {
    return 0.0;
  }
  let (want, find) = (artist_names(wanted), artist_names(found));
  let same = |a: &str, b: &str| {
    // One word is not enough: "Prince" is not "Prince Royce".
    let inside = |part: &str, whole: &str| part.contains(' ') && has_phrase(whole, part);
    a.replace(' ', "") == b.replace(' ', "") || inside(a, b) || inside(b, a)
  };
  let whole = norm_text(wanted) == norm_text(found);
  if !is_nobody(found) && (whole || want.iter().any(|a| find.iter().any(|b| same(a, b)))) {
    return 45.0;
  }
  let title = norm_text(found_title);
  let named =
    |name: &String| has_phrase(&title, name) && !has_phrase(&title, &format!("by {name}"));
  if close && want.iter().any(named) {
    32.0
  } else if is_nobody(found) {
    0.0
  } else {
    -35.0
  }
}

/// An album title without what does not make another album: remaster and explicit notes, guests, and the
/// "- Single" or "- EP" of some stores. "Deluxe", "Live" or "Remixes" stay.
fn album_words(title: &str) -> HashSet<String> {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(
      r"(?ix)
        \s* [(\[] \s* (
          (\d{4}\s+)? (digital(ly)?\s+)? remaster(ed)? (\s+(version|edition))? (\s+\d{4})?
          | explicit | clean (\s+version)? | (feat|ft)\b [^)\]]*
        ) \s* [)\]]
        | \s+ [-–—] \s+ (single | ep | remaster(ed)? (\s+\d{4})?) \s* $",
    )
    .expect("regex")
  });
  let plain = norm_text(&re.replace_all(title, " "));
  if plain.is_empty() {
    // Only symbols, such as "÷".
    HashSet::from([title.trim().to_lowercase()])
  } else {
    words(&plain)
  }
}

/// How well an album found answers the one asked for, `None` when it is another. Unlike a song, an edition is
/// another album. Higher: the artist is confirmed.
pub(super) fn album_score(
  title: &str,
  artist: &str,
  found_title: &str,
  found_artist: &str,
) -> Option<f64> {
  let score = score_artist(artist, found_artist, found_title, false);
  (album_words(title) == album_words(found_title) && score >= 0.0).then_some(score)
}

#[must_use]
pub fn score_imported_candidate(
  target_title: &str,
  target_artist: &str,
  target_dur: f64,
  cand: &Value,
) -> f64 {
  let text = |key: &str| cand.get(key).and_then(Value::as_str).unwrap_or("");
  let (cand_title, cand_artist) = (text("title"), text("artist"));
  let c_dur = cand
    .get("duration")
    .and_then(Value::as_f64)
    .filter(|&secs| secs != DEFAULT_DURATION)
    .unwrap_or(0.0);
  let gap = (target_dur > 30.0 && c_dur > 30.0).then(|| (target_dur - c_dur).abs());
  let close = gap.is_some_and(|gap| gap <= 3.0);
  let nobody = is_nobody(target_artist);
  let t_artist = if nobody {
    String::new()
  } else {
    norm_text(&first_artist_part(target_artist))
  };
  let wanted = Title::read(target_title, &t_artist);
  let found = Title::read(cand_title, &t_artist);
  let title = if wanted.full.is_empty() {
    // Only symbols, such as "?".
    let same = !cand_title.trim().is_empty() && cand_title.trim() == target_title.trim();
    same.then_some(55.0)
  } else if found.full.is_empty() {
    None
  } else {
    score_title(&wanted, &found, &t_artist, close)
  };
  let Some(mut score) = title else {
    return -500.0;
  };
  let artist = score_artist(target_artist, cand_artist, cand_title, close);
  if nobody && score == 55.0 {
    // The exact title is all there is to compare.
    score += 10.0;
  }
  score += artist;

  let target_text = format!("{} {}", norm_text(target_artist), wanted.full);
  let cand_text = format!("{} {}", norm_text(cand_artist), found.full);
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

  match gap {
    Some(gap) if gap <= 3.0 => score += 35.0,
    Some(gap) if gap <= 8.0 => score += 20.0,
    Some(gap) if gap <= 15.0 => score += 8.0,
    Some(gap) if gap > 45.0 => score -= 35.0,
    _ => {}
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
      (
        "Sonata No. 14 \"Moonlight\": I. Adagio sostenuto",
        "Kempff",
        0.0,
        (
          "Sonata No. 14 \"Moonlight\": III. Presto agitato",
          "Kempff",
          400,
        ),
      ),
      (
        "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude",
        "Yo-Yo Ma",
        150.0,
        (
          "Cello Suite No. 1 in G Major, BWV 1007: III. Prélude",
          "Yo-Yo Ma",
          151,
        ),
      ),
      (
        "Another Brick in the Wall, Part One",
        "Pink Floyd",
        0.0,
        ("Another Brick in the Wall, Part Two", "Pink Floyd", 239),
      ),
      (
        "Le Livre du Voyage Chapitre I",
        "Artiste",
        0.0,
        ("Le Livre du Voyage Chapitre II", "Artiste", 200),
      ),
      (
        "I Knew You Were a Good Girl",
        "Band",
        0.0,
        ("I Knew You Were a Good Boy", "Band", 200),
      ),
      (
        "Yonkers",
        "Tyler, The Creator",
        0.0,
        ("Yonkers", "Tyler Ward", 250),
      ),
      (
        "The Boxer",
        "Simon & Garfunkel",
        0.0,
        ("The Boxer", "Simon Webbe", 250),
      ),
      ("Kiss", "Prince", 0.0, ("Kiss", "Prince Royce", 226)),
      ("Home", "Michael Bublé", 0.0, ("Home", "Michael", 226)),
      (
        "From the Inside",
        "",
        0.0,
        ("Linkin Park - With You", "", 200),
      ),
      (
        "Linkin Park - From the Inside",
        "",
        0.0,
        ("Linkin Park - With You", "", 200),
      ),
      (
        "Someone Like You",
        "Adele",
        285.0,
        ("Adele - Someone Like You", "Some Singer", 280),
      ),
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
      (
        "Another Brick in the Wall, Pt. 2",
        "Pink Floyd",
        0.0,
        ("Another Brick in the Wall (Pt. II)", "Pink Floyd", 239),
      ),
      (
        "Father and Son",
        "Yusuf / Cat Stevens",
        0.0,
        ("Father & Son", "Cat Stevens", 222),
      ),
      (
        "Get Lucky",
        "Pharrell Williams, Daft Punk",
        0.0,
        ("Get Lucky", "Daft Punk", 369),
      ),
      (
        "Yonkers",
        "Tyler, The Creator",
        0.0,
        ("Yonkers", "Tyler, The Creator", 250),
      ),
      (
        "Dog Days Are Over",
        "Florence and the Machine",
        0.0,
        ("Dog Days Are Over", "Florence + The Machine", 252),
      ),
      (
        "Purple Haze",
        "Jimi Hendrix",
        0.0,
        ("Purple Haze", "The Jimi Hendrix Experience", 171),
      ),
      ("봄날", "BTS", 0.0, ("봄날 (Spring Day)", "BTS", 274)),
      (
        "Escape (The Pina Colada Song)",
        "Rupert Holmes",
        0.0,
        ("Escape", "Rupert Holmes", 277),
      ),
      (
        "Come Together - 2019 Mix",
        "The Beatles",
        0.0,
        ("Come Together (Remastered 2009)", "The Beatles", 260),
      ),
      (
        "Love Story",
        "Taylor Swift",
        0.0,
        ("Love Story (Taylor’s Version)", "Taylor Swift", 236),
      ),
      ("01 Halo", "Beyoncé", 0.0, ("Halo", "Beyoncé", 262)),
      ("So What", "Pink", 0.0, ("So What", "P!nk", 215)),
      ("Halo", "Various Artists", 0.0, ("Halo", "Beyoncé", 262)),
      (
        "Rolling in the Deep",
        "Adele",
        0.0,
        ("Rolling in the Deep", "AdeleVEVO", 228),
      ),
      (
        "Rock n Roll",
        "Led Zeppelin",
        0.0,
        ("Rock and Roll", "Led Zeppelin", 220),
      ),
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
