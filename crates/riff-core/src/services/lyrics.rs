use super::matching::norm_text;
use super::ytm_lyrics;
use super::ytm_radio::is_video_id;
use super::*;
use crate::core::{LyricsCacheEntry, MAX_BODY_BYTES};
use crate::persist;
use std::future::Future;
use std::pin::pin;
use std::sync::LazyLock;
use tokio::time::{sleep, timeout};

const UA_MOZ: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
const UA_LRCLIB: &str = "devsize/2.0";
const LRCLIB_SEARCH: &str = "https://lrclib.net/api/search";
/// Cap on a lyrics source response body: a Genius page is the largest.
const MAX_RESPONSE_BYTES: u64 = 2 * MAX_BODY_BYTES as u64;
const LRCLIB_TIMEOUT_MS: u64 = 4_000;
/// lrclib alone until then: YouTube refuses the connection after too many requests.
const YTM_HEAD_START: Duration = Duration::from_millis(700);
const RACE_BUDGET: Duration = Duration::from_secs(4);
const GENIUS_BUDGET: Duration = Duration::from_secs(6);
/// Duration gap up to which synced lyrics belong to this version, then to a close one.
const SURE_GAP_SECONDS: f64 = 3.0;
const NEAR_GAP_SECONDS: f64 = 8.0;
const MAX_RESULTS: usize = 100;

macro_rules! re {
  ($name:ident, $pat:expr) => {
    static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).expect("regex lyrics"));
  };
}

re!(RE_BRACKETS, r"\[.*?\]|\(.*?\)");
re!(
  RE_TITLE_NOISE,
  r"(?i)\b(?:official\s*(?:music\s*)?video|official\s*audio|lyrics|hd|4k|remastered|visualizer|clip\s*officiel|video\s*clip)\b"
);
re!(RE_FEAT, r"(?i)\s+(?:feat\.|ft\.|featuring\s).*$");
re!(RE_SPACES, r"\s+");
re!(
  RE_ARTIST_NOISE,
  r"(?i)\s*-\s*topic\b|vevo\b|\b(?:records|official)\b"
);
re!(RE_SYNCED, r"\[\d{2}:\d{2}");
re!(
  RE_TIME_TAG,
  r"(?:\[\d+:\d+(?:[.:]\d+)?\]|<\d+:\d+(?:\.\d+)?>)[ \t]*"
);
re!(RE_FEAT_PAREN, r"(?i)\s*\(feat\.[^)]*\)");
re!(RE_FEAT_BRACKET, r"(?i)\s*\[feat\.[^\]]*\]");
re!(RE_FEATURING, r"(?i)\s*\(featuring[^)]*\)");
re!(RE_FEAT_BARE, r"(?i)\s*feat\.\S+");
re!(RE_REMASTER, r"(?i)\s*-\s*remaster(?:ed)?(?:\s*\d+)?");
re!(RE_LIVE_PAREN, r"(?i)\s*\(live[^)]*\)");
re!(RE_LIVE_BRACKET, r"(?i)\s*\[live[^\]]*\]");
re!(
  RE_INSTRUMENTAL_TITLE,
  r"(?i)(?-u:\b)(?:instrumental|type\s+beat)(?-u:\b)"
);
re!(
  RE_EXPLICIT,
  r"(?i)(?-u:\b)(?:fuck|fucking|fucked|fucker|fucks|shit|bitch|bitches|bitching|asshole|cunt|nigger|nigga|dick|pussy)(?-u:\b)|ху[йеяёюи]|пизд|залуп|муда[кч]|мудил|г[ао]ндон|дерьм|дроч|(?:^|[^а-яё])(?:бля[а-яё]*|сук[аиуео]|суч[екьяа][а-яё]*)|(?:^|[^а-яё])(?:[её]б[а-яё]+|[её]б(?-u:\b)|(?:вы|за|на|до|по|пере|про|разъ|раз|съ|въ|под|от|у)[её]б[а-яё]*)"
);
re!(RE_YRC_WORD, r"\((\d+),(\d+)(?:,\d+)?\)([^(]*)");
re!(RE_YRC_LINE, r"^\[(\d+),(\d+)\](.*)$");
re!(RE_CJK, r"[\x{4e00}-\x{9fa5}\x{3040}-\x{30ff}]");
re!(RE_BR, r"(?i)<br\s*/?>");
re!(RE_TAGS, r"<[^>]+>");
re!(RE_ENT_DEC, r"&#(\d+);");
re!(RE_ENT_HEX, r"(?i)&#x([0-9a-f]+);");
re!(RE_GENIUS_SECTION, r"(?i)\[[^\]]*\]");
re!(RE_NEWLINES3, r"\n{3,}");
re!(RE_CONTRIBUTORS, r"(?i)^\d*\s*Contributors");
re!(RE_LYRICS_LINE, r"(?i)^\[?.*Lyrics\]?$");

fn s(v: Option<&Value>) -> &str {
  v.and_then(Value::as_str).unwrap_or("")
}

fn clean_query(title: &str, artist: &str) -> String {
  let mut q = format!("{title} {artist}");
  for re in [
    &RE_FEAT_PAREN,
    &RE_FEAT_BRACKET,
    &RE_FEATURING,
    &RE_FEAT_BARE,
    &RE_REMASTER,
    &RE_LIVE_PAREN,
    &RE_LIVE_BRACKET,
  ] {
    q = re.replace_all(&q, "").into_owned();
  }
  RE_SPACES.replace_all(&q, " ").trim().to_string()
}

/// Name sent to a source: the noise goes, every letter stays.
fn clean_name(name: &str, noise: &[&Regex]) -> String {
  let mut text = RE_BRACKETS.replace_all(name, "").into_owned();
  for re in noise {
    text = re.replace_all(&text, "").into_owned();
  }
  let text = RE_SPACES.replace_all(&text, " ");
  let text = text.trim().trim_end_matches(['-', '|']).trim_end();
  if text.is_empty() {
    name.trim().to_string()
  } else {
    text.to_string()
  }
}

fn sanitize_for_lyrics(title: &str, artist: &str) -> (String, String) {
  (
    clean_name(title, &[&RE_REMASTER, &RE_TITLE_NOISE, &RE_FEAT]),
    clean_name(artist, &[&RE_ARTIST_NOISE]),
  )
}

/// Title and artist to look for, best guess first. A video uploaded by someone else is often named "Artist - Title",
/// and its artist is then the channel.
fn readings(title: &str, artist: &str) -> Vec<(String, String)> {
  let (title, artist) = sanitize_for_lyrics(title, artist);
  let split = [" - ", " \u{2013} ", " \u{2014} "]
    .iter()
    .find_map(|dash| title.split_once(dash))
    .map(|(left, right)| (right.trim().to_string(), left.trim().to_string()))
    .filter(|(right, left)| !right.is_empty() && !left.is_empty());
  match split {
    None => vec![(title, artist)],
    Some(split) if norm_text(&split.1) == norm_text(&artist) => vec![split],
    Some(split) => vec![(title, artist), split],
  }
}

fn is_synced(text: &str) -> bool {
  RE_SYNCED.is_match(text)
}

pub fn is_lyrics_explicit(lyrics: &str) -> bool {
  !lyrics.is_empty() && RE_EXPLICIT.is_match(lyrics)
}

/// Same title, and the same artist or one that includes the other: case, accents and punctuation aside.
fn names_match(title: &str, artist: &str, found_title: &str, found_artist: &str) -> bool {
  let (title, artist) = sanitize_for_lyrics(title, artist);
  let (found_title, found_artist) = sanitize_for_lyrics(found_title, found_artist);
  let words = |name: &str| {
    let words = norm_text(name);
    if words.is_empty() {
      name.trim().to_lowercase()
    } else {
      words
    }
  };
  let joined = |name: &str| words(name).replace(' ', "");
  if title.is_empty() || joined(&title) != joined(&found_title) {
    return false;
  }
  if artist.is_empty() || found_artist.is_empty() {
    return false;
  }
  let padded = |name: &str| format!(" {} ", words(name));
  let (wanted, found) = (padded(&artist), padded(&found_artist));
  joined(&artist) == joined(&found_artist) || wanted.contains(&found) || found.contains(&wanted)
}

async fn get_text(
  client: &Http,
  url: &str,
  ua: &str,
  referer: Option<&str>,
  timeout_ms: u64,
) -> Option<(u16, String)> {
  let mut req = client
    .get(url)
    .header(header::USER_AGENT, ua)
    .max_bytes(MAX_RESPONSE_BYTES)
    .timeout(Duration::from_millis(timeout_ms));
  if let Some(r) = referer {
    req = req.header(header::REFERER, r);
  }
  let resp = req.send().await.ok()?;
  let status = resp.status().as_u16();
  let bytes = resp.bytes().await.ok()?;
  Some((status, String::from_utf8_lossy(&bytes).into_owned()))
}

async fn get_json_2xx(
  client: &Http,
  url: &str,
  ua: &str,
  referer: Option<&str>,
  timeout_ms: u64,
) -> Option<Value> {
  let (status, body) = get_text(client, url, ua, referer, timeout_ms).await?;
  if !(200..300).contains(&status) {
    return None;
  }
  serde_json::from_str(&body).ok()
}

#[derive(Debug, Clone, PartialEq)]
struct Found {
  text: String,
  source: Option<String>,
}

impl Found {
  /// `None` for a text that is empty or badly decoded.
  fn new(text: &str, source: Option<&str>) -> Option<Self> {
    (!text.trim().is_empty() && !text.contains('\u{FFFD}')).then(|| Self {
      text: text.to_string(),
      source: source.map(str::to_string),
    })
  }
}

/// Answer of one source.
#[derive(Debug, Clone, PartialEq)]
enum Verdict {
  /// Synced lyrics of this version: no need to wait for anything else.
  Sure(Found),
  Instrumental,
  Unsure {
    near: Option<Found>,
    plain: Option<Found>,
  },
  /// No usable answer: says nothing about the song.
  Unreachable,
}

impl Verdict {
  const NOTHING: Self = Self::Unsure {
    near: None,
    plain: None,
  };
}

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
  /// `settled`: asking again would not give better. Otherwise a source that did not answer may still have synced lyrics.
  Text {
    found: Found,
    settled: bool,
  },
  Instrumental,
  /// `answered`: every source asked has answered, so there are no lyrics to find.
  Nothing {
    answered: bool,
  },
}

fn strip_times(lrc: &str) -> String {
  RE_TIME_TAG.replace_all(lrc, "").trim().to_string()
}

/// Verdict of a lrclib result list. `None`: nothing usable for this title and artist.
fn choose_lrclib(list: &[Value], title: &str, artist: &str, duration: f64) -> Option<Verdict> {
  let matches: Vec<&Value> = list
    .iter()
    .take(MAX_RESULTS)
    .filter(|item| {
      names_match(
        title,
        artist,
        s(item.get("trackName")),
        s(item.get("artistName")),
      )
    })
    .collect();
  let gap = |item: &Value| {
    if duration <= 0.0 {
      return 0.0;
    }
    item
      .get("duration")
      .and_then(Value::as_f64)
      .map_or(f64::INFINITY, |found| (found - duration).abs())
  };
  // The closest duration among the results that have this field; the first one on a tie.
  let closest = |field: &str, wanted: fn(&str) -> bool| {
    matches
      .iter()
      .filter(|item| wanted(s(item.get(field))))
      .filter_map(|item| Some((gap(item), Found::new(s(item.get(field)), Some("LRCLIB"))?)))
      .min_by(|a, b| a.0.total_cmp(&b.0))
  };
  let synced = closest("syncedLyrics", is_synced);
  let plain = closest("plainLyrics", |_| true).map(|(_, found)| found);
  match synced {
    Some((gap, found)) if gap <= SURE_GAP_SECONDS => Some(Verdict::Sure(found)),
    Some((gap, found)) if gap <= NEAR_GAP_SECONDS => Some(Verdict::Unsure {
      near: Some(found),
      plain,
    }),
    // Another version: its times would be shifted.
    Some((_, found)) => Some(Verdict::Unsure {
      near: None,
      plain: plain.or_else(|| Found::new(&strip_times(&found.text), Some("LRCLIB"))),
    }),
    None if plain.is_some() => Some(Verdict::Unsure { near: None, plain }),
    None => matches
      .iter()
      .min_by(|a, b| gap(a).total_cmp(&gap(b)))
      .filter(|item| is_truthy(item.get("instrumental")))
      .map(|_| Verdict::Instrumental),
  }
}

async fn fetch_lrclib(client: &Http, title: &str, artist: &str, duration: f64) -> Verdict {
  let readings = readings(title, artist);
  let by_fields = readings.iter().map(|(title, artist)| {
    let url = format!(
      "{LRCLIB_SEARCH}?track_name={}&artist_name={}",
      encode_uri_component(title),
      encode_uri_component(artist)
    );
    (url, title, artist)
  });
  let by_words = readings.last().map(|(title, artist)| {
    let words = format!("{artist} {title}");
    let url = format!("{LRCLIB_SEARCH}?q={}", encode_uri_component(words.trim()));
    (url, title, artist)
  });
  for (url, title, artist) in by_fields.chain(by_words) {
    let answer = get_json_2xx(client, &url, UA_LRCLIB, None, LRCLIB_TIMEOUT_MS).await;
    let Some(list) = answer.as_ref().and_then(Value::as_array) else {
      return Verdict::Unreachable;
    };
    if let Some(verdict) = choose_lrclib(list, title, artist, duration) {
      return verdict;
    }
  }
  Verdict::NOTHING
}

async fn fetch_youtube_music(core: &Core, video_id: &str) -> Verdict {
  let Ok(lyrics) = ytm_lyrics::fetch(core, video_id).await else {
    return Verdict::Unreachable;
  };
  match lyrics {
    Some(lyrics) if lyrics.synced => {
      Found::new(&lyrics.text, lyrics.source.as_deref()).map_or(Verdict::NOTHING, Verdict::Sure)
    }
    lyrics => Verdict::Unsure {
      near: None,
      plain: lyrics.and_then(|l| Found::new(&l.text, l.source.as_deref())),
    },
  }
}

/// `primary` starts alone; `secondary` after [`YTM_HEAD_START`], or as soon as `primary` ends without sure lyrics.
/// The first sure answer wins and drops the other. Otherwise the best of what arrived within [`RACE_BUDGET`].
async fn race(
  primary: impl Future<Output = Verdict>,
  secondary: Option<impl Future<Output = Verdict>>,
) -> Outcome {
  let has_secondary = secondary.is_some();
  let mut primary = pin!(primary);
  let mut secondary = pin!(async move {
    match secondary {
      Some(future) => future.await,
      None => Verdict::NOTHING,
    }
  });
  let mut head_start = pin!(sleep(YTM_HEAD_START));
  let mut budget = pin!(sleep(RACE_BUDGET));
  let (mut first, mut second) = (None, None);
  let mut started = false;
  while first.is_none() || (has_secondary && second.is_none()) {
    let (verdict, slot) = tokio::select! {
      biased;
      verdict = &mut primary, if first.is_none() => {
        started = true;
        (verdict, &mut first)
      }
      verdict = &mut secondary, if started && has_secondary && second.is_none() => (verdict, &mut second),
      () = &mut head_start, if !started => {
        started = true;
        continue;
      }
      () = &mut budget => break,
    };
    match verdict {
      Verdict::Sure(found) => {
        return Outcome::Text {
          found,
          settled: true,
        };
      }
      Verdict::Instrumental => return Outcome::Instrumental,
      verdict => *slot = Some(verdict),
    }
  }
  let answered = matches!(first, Some(Verdict::Unsure { .. }))
    && (!has_secondary || matches!(second, Some(Verdict::Unsure { .. })));
  let reserves = |verdict| match verdict {
    Some(Verdict::Unsure { near, plain }) => (near, plain),
    _ => (None, None),
  };
  let (near, first_plain) = reserves(first);
  let (_, second_plain) = reserves(second);
  // Untimed text of YouTube Music comes before the other one: it was found by the exact video.
  let settled = answered || near.is_some();
  near
    .or(second_plain)
    .or(first_plain)
    .map_or(Outcome::Nothing { answered }, |found| Outcome::Text {
      found,
      settled,
    })
}

fn netease_duration_secs(song: &Value) -> f64 {
  let dt = song.get("dt").and_then(Value::as_f64).filter(|d| *d != 0.0);
  let d = dt
    .or_else(|| song.get("duration").and_then(Value::as_f64))
    .unwrap_or(0.0);
  d / 1000.0
}

async fn netease_get(client: &Http, url: &str) -> Option<Value> {
  let (status, body) = get_text(client, url, UA_MOZ, Some("https://music.163.com"), 8000).await?;
  if status != 200 {
    return None;
  }
  serde_json::from_str(&body).ok()
}

fn norm_simple_cjk(text: &str) -> String {
  text
    .to_lowercase()
    .chars()
    .filter(|c| {
      c.is_ascii_digit()
        || c.is_ascii_lowercase()
        || ('\u{0400}'..='\u{04ff}').contains(c)
        || ('\u{4e00}'..='\u{9fa5}').contains(c)
    })
    .collect()
}

fn parse_yrc_words(rest: &str) -> Vec<Value> {
  let mut words: Vec<Value> = Vec::new();
  let mut cur: Option<(String, f64, f64)> = None;
  let push = |words: &mut Vec<Value>, w: (String, f64, f64)| {
    let text = w.0.trim().to_string();
    if !text.is_empty() {
      words.push(json!({ "text": text, "start": w.1, "end": w.2 }));
    }
  };
  for cap in RE_YRC_WORD.captures_iter(rest) {
    let start_ms: f64 = cap[1].parse().unwrap_or(0.0);
    let dur_ms: f64 = cap[2].parse().unwrap_or(0.0);
    let raw = cap[3].to_string();
    let start = start_ms / 1000.0;
    let end = (start_ms + dur_ms) / 1000.0;
    let is_cjk = RE_CJK.is_match(&raw);

    if let Some(w) = cur.take_if(|w| is_cjk || RE_CJK.is_match(&w.0)) {
      push(&mut words, w);
    }
    match cur.as_mut() {
      None => cur = Some((raw.clone(), start, end)),
      Some(w) => {
        w.0.push_str(&raw);
        w.2 = w.2.max(end);
      }
    }
    if (raw.chars().any(char::is_whitespace) || is_cjk)
      && let Some(w) = cur.take()
    {
      push(&mut words, w);
    }
  }
  if let Some(w) = cur {
    push(&mut words, w);
  }
  words
}

fn parse_yrc(yrc: &str) -> Vec<Value> {
  let mut lines = Vec::new();
  for raw in yrc.split('\n') {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
      continue;
    }
    let Some(m) = RE_YRC_LINE.captures(trimmed) else {
      continue;
    };
    let start_ms: f64 = m[1].parse().unwrap_or(0.0);
    let dur_ms: f64 = m[2].parse().unwrap_or(0.0);
    let words = parse_yrc_words(&m[3]);
    if words.is_empty() {
      continue;
    }
    let full = words
      .iter()
      .map(|w| s(w.get("text")))
      .collect::<Vec<_>>()
      .join(" ")
      .trim()
      .to_string();
    if !full.is_empty()
      && !full.starts_with("作词")
      && !full.starts_with("作曲")
      && !full.starts_with("制作人")
    {
      lines.push(json!({
        "start": start_ms / 1000.0,
        "end": (start_ms + dur_ms) / 1000.0,
        "text": full,
        "words": words
      }));
    }
  }
  lines
}

async fn fetch_netease_words(
  client: &Http,
  title: &str,
  artist: &str,
  target: f64,
) -> Option<Vec<Value>> {
  let q = encode_uri_component(&clean_query(title, artist));
  let url = format!("https://music.163.com/api/search/get?s={q}&type=1&limit=5");
  let target_artists: Vec<String> = artist
    .split([',', '&', '/', '+'])
    .map(norm_simple_cjk)
    .filter(|a| !a.is_empty())
    .collect();
  let norm_title = norm_simple_cjk(title);
  let j = netease_get(client, &url).await?;
  let songs = j.pointer("/result/songs").and_then(Value::as_array)?;
  let matched = songs.iter().find(|song| {
    if target > 0.0 && (netease_duration_secs(song) - target).abs() > 3.0 {
      return false;
    }
    let cand_title = norm_simple_cjk(s(song.get("name")));
    if norm_title.is_empty()
      || cand_title.is_empty()
      || (!norm_title.contains(&cand_title) && !cand_title.contains(&norm_title))
    {
      return false;
    }
    let cand_artists: Vec<String> = song
      .get("artists")
      .and_then(Value::as_array)
      .map(|arr| {
        arr
          .iter()
          .map(|a| norm_simple_cjk(s(a.get("name"))))
          .filter(|a| !a.is_empty())
          .collect()
      })
      .unwrap_or_default();
    target_artists.is_empty()
      || cand_artists.iter().any(|ca| {
        target_artists
          .iter()
          .any(|ta| ca.contains(ta.as_str()) || ta.contains(ca.as_str()))
      })
  })?;
  let id = value_to_string(matched.get("id"));
  let lyric_url = format!("https://music.163.com/api/song/lyric?id={id}&lv=1&kv=1&tv=-1&yv=1");
  let lj = netease_get(client, &lyric_url).await?;
  let lines = parse_yrc(s(lj.pointer("/yrc/lyric")));
  (!lines.is_empty()).then_some(lines)
}

fn decode_entities(text: &str) -> String {
  let mut t = text
    .replace("&amp;", "&")
    .replace("&lt;", "<")
    .replace("&gt;", ">")
    .replace("&quot;", "\"")
    .replace("&#039;", "'")
    .replace("&#39;", "'")
    .replace("&apos;", "'")
    .replace("&nbsp;", " ");
  t = RE_ENT_DEC
    .replace_all(&t, |c: &regex::Captures| {
      c[1]
        .parse::<u32>()
        .ok()
        .and_then(char::from_u32)
        .map(String::from)
        .unwrap_or_default()
    })
    .into_owned();
  RE_ENT_HEX
    .replace_all(&t, |c: &regex::Captures| {
      u32::from_str_radix(&c[1], 16)
        .ok()
        .and_then(char::from_u32)
        .map(String::from)
        .unwrap_or_default()
    })
    .into_owned()
}

fn extract_genius_lyrics(html: &str) -> String {
  const MARKER: &str = "data-lyrics-container=\"true\"";
  let mut lyrics = String::new();
  let mut rest = html;
  while let Some((_, tag)) = rest.split_once(MARKER) {
    let Some((_, content)) = tag.split_once('>') else {
      break;
    };
    // The container ends at the first `</div>` that no nested `<div` accounts for.
    let mut depth = 1usize;
    let mut opens = content.match_indices("<div").peekable();
    let end = content.match_indices("</div>").find(|&(close, _)| {
      while opens.next_if(|&(open, _)| open < close).is_some() {
        depth += 1;
      }
      depth -= 1;
      depth == 0
    });
    let Some((block, after)) = end.and_then(|(close, _)| content.split_at_checked(close)) else {
      break;
    };
    if !lyrics.is_empty() {
      lyrics.push('\n');
    }
    lyrics.push_str(block);
    rest = after;
  }
  let text = RE_BR.replace_all(&lyrics, "\n");
  let text = RE_TAGS.replace_all(&text, "");
  let text = decode_entities(&text);
  let text = RE_GENIUS_SECTION
    .replace_all(&text, |c: &regex::Captures| {
      let inner = c[0].strip_prefix('[').unwrap_or(&c[0]).to_lowercase();
      let keep = ["instrumental", "music", "intro", "outro", "solo"]
        .iter()
        .any(|w| {
          inner.strip_prefix(w).is_some_and(|rest| {
            rest
              .chars()
              .next()
              .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'))
          })
        });
      if keep {
        c[0].to_string()
      } else {
        String::new()
      }
    })
    .into_owned();
  let text = RE_NEWLINES3.replace_all(&text, "\n\n");
  let kept: Vec<&str> = text
    .split('\n')
    .map(str::trim)
    .filter(|l| {
      if RE_CONTRIBUTORS.is_match(l) {
        return false;
      }
      let low = l.to_lowercase();
      if low.ends_with("lyrics") && !l.contains(' ') && l.encode_utf16().count() < 30 {
        return false;
      }
      !(RE_LYRICS_LINE.is_match(l) && low.contains("lyrics") && !l.contains('['))
    })
    .collect();
  kept.join("\n").trim().to_string()
}

/// First hit with the same title and artist.
fn genius_song_url<'a>(hits: &'a [Value], readings: &[(String, String)]) -> Option<&'a str> {
  hits
    .iter()
    .take(MAX_RESULTS)
    .filter_map(|hit| hit.get("result"))
    .filter(|result| {
      readings.iter().any(|(title, artist)| {
        names_match(
          title,
          artist,
          s(result.get("title")),
          s(result.get("artist_names")),
        )
      })
    })
    .map(|result| s(result.get("url")))
    .find(|url| !url.is_empty())
}

async fn fetch_genius(client: &Http, title: &str, artist: &str) -> Verdict {
  let readings = readings(title, artist);
  let query = match readings.as_slice() {
    [_, (title, artist)] => clean_query(title, artist),
    _ => clean_query(title, artist),
  };
  let search = format!(
    "https://genius.com/api/search/song?q={}",
    encode_uri_component(&query)
  );
  let answer = get_json_2xx(client, &search, UA_MOZ, None, 8000).await;
  let Some(hits) = answer
    .as_ref()
    .and_then(|json| json.pointer("/response/sections/0/hits"))
    .and_then(Value::as_array)
  else {
    return Verdict::Unreachable;
  };
  let Some(song_url) = genius_song_url(hits, &readings) else {
    return Verdict::NOTHING;
  };
  let Some((200, html)) = get_text(client, song_url, UA_MOZ, None, 8000).await else {
    return Verdict::Unreachable;
  };
  Verdict::Unsure {
    near: None,
    plain: Found::new(&extract_genius_lyrics(&html), Some("Genius")),
  }
}

fn legacy_custom_path(title: &str, artist: &str) -> PathBuf {
  let sanitize = |v: &str, fallback: &str| {
    let base = if v.is_empty() { fallback } else { v };
    base
      .chars()
      .map(|c| {
        if c.is_ascii_alphanumeric() || c == '_' || c.is_whitespace() || c == '-' {
          c
        } else {
          '_'
        }
      })
      .collect::<String>()
  };
  let name = format!(
    "{}_{}.lrc",
    sanitize(artist, "unknown"),
    sanitize(title, "untitled")
  )
  .to_lowercase();
  let name = RE_SPACES.replace_all(&name, "_").into_owned();
  paths::custom_lyrics_dir().join(name)
}

fn legacy_fetched_path(title: &str, artist: &str) -> PathBuf {
  let clean = |v: &str| {
    v.chars()
      .map(|c| {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
          c
        } else {
          '_'
        }
      })
      .collect::<String>()
      .to_lowercase()
  };
  paths::resolve_data_dir()
    .join("lyrics")
    .join(format!("{}___{}.lrc", clean(artist), clean(title)))
}

fn lyrics_json(lyrics: &str, is_custom: bool, source: Option<&str>) -> CoreResult {
  let mut body = json!({
    "success": true,
    "lyrics": lyrics,
    "isCustom": is_custom,
    "isExplicit": is_lyrics_explicit(lyrics)
  });
  if let (Some(source), Some(fields)) = (source, body.as_object_mut()) {
    fields.insert("source".to_string(), Value::from(source));
  }
  json_response(200, &body)
}

fn instrumental_json() -> CoreResult {
  json_response(
    200,
    &json!({ "success": true, "instrumental": true, "syncedLyrics": "", "plainLyrics": "" }),
  )
}

fn cache_lyrics(core: &Core, key: &str, entry: LyricsCacheEntry) {
  if let Ok(mut g) = core.caches.lyrics_cache.lock() {
    g.insert(key.to_string(), entry);
  }
}

fn text_entry(text: &str, is_custom: bool, source: Option<&str>) -> LyricsCacheEntry {
  LyricsCacheEntry {
    text: text.to_string(),
    is_custom,
    instrumental: false,
    source: source.map(str::to_string),
  }
}

fn instrumental_entry() -> LyricsCacheEntry {
  LyricsCacheEntry {
    text: String::new(),
    is_custom: false,
    instrumental: true,
    source: None,
  }
}

/// A file of the disk cache, unless it is missing, too large or badly decoded.
fn read_cached(path: &Path) -> Option<String> {
  fs::metadata(path)
    .ok()
    .filter(|meta| meta.len() <= MAX_RESPONSE_BYTES)?;
  let text = fs::read_to_string(path).ok()?;
  (!text.contains('\u{FFFD}')).then_some(text)
}

/// Lyrics written with their source on the first line: `[src:LRCLIB]`.
fn read_fetched(path: &Path) -> Option<Found> {
  let disk = read_cached(path)?;
  let (head, text) = disk.split_once('\n')?;
  let source = head.strip_prefix("[src:")?.strip_suffix(']')?;
  Found::new(text, Some(source).filter(|name| !name.is_empty()))
}

fn write_fetched(path: &Path, found: &Found) {
  let source = found.source.as_deref().unwrap_or("");
  let disk = format!("[src:{source}]\n{}", found.text);
  if let Err(err) = persist::write_atomic(path, disk.as_bytes()) {
    tracing::warn!(path = %path.display(), error = %err, "writing lyrics cache");
  }
}

pub async fn lyrics(core: &Core, params: Params) -> CoreResult {
  let query = &params.query;
  let title = query.get("title").map(String::as_str).unwrap_or("");
  let artist = query.get("artist").map(String::as_str).unwrap_or("");
  let allow_online = query.get("online").map(String::as_str) != Some("0");
  let video_id = query
    .get("id")
    .map(String::as_str)
    .filter(|id| is_video_id(id));
  let duration = query
    .get("duration")
    .and_then(|d| d.trim().parse::<f64>().ok())
    .filter(|d| (0.0..86_400.0).contains(d))
    .unwrap_or(0.0);
  // The version asked for: the video, otherwise its duration.
  let version = video_id.map_or_else(|| format!("{duration:.0}"), str::to_string);
  let cache_key = format!("{}:{version}", format!("{artist}:{title}").to_lowercase());

  let cached = core
    .caches
    .lyrics_cache
    .lock()
    .ok()
    .and_then(|g| g.get(&cache_key).cloned());
  if let Some(c) = cached {
    if c.instrumental {
      return instrumental_json();
    }
    if !c.text.contains('\u{FFFD}') {
      return lyrics_json(&c.text, c.is_custom, c.source.as_deref());
    }
    if let Ok(mut g) = core.caches.lyrics_cache.lock() {
      g.remove(&cache_key);
    }
  }

  let key = lyrics_key(title, artist);
  let ascii_only = title.is_ascii() && artist.is_ascii();

  let mut custom_path = paths::custom_lyrics_dir().join(format!("{key}.lrc"));
  if !custom_path.exists() && ascii_only {
    let legacy = legacy_custom_path(title, artist);
    if legacy.exists() {
      custom_path = legacy;
    }
  }
  if custom_path.exists()
    && let Ok(text) = fs::read_to_string(&custom_path)
  {
    cache_lyrics(core, &cache_key, text_entry(&text, true, None));
    return lyrics_json(&text, true, None);
  }

  if RE_INSTRUMENTAL_TITLE.is_match(title) {
    cache_lyrics(core, &cache_key, instrumental_entry());
    return instrumental_json();
  }

  let lyrics_dir = paths::resolve_data_dir().join("lyrics");
  let fetched_path = lyrics_dir.join(format!("{key}-{version}.lrc"));
  let reply = |found: &Found| {
    let source = found.source.as_deref();
    cache_lyrics(core, &cache_key, text_entry(&found.text, false, source));
    lyrics_json(&found.text, false, source)
  };
  if let Some(found) = read_fetched(&fetched_path) {
    return reply(&found);
  }
  // A file of the former chain, sometimes of another version: the last resort, never removed.
  let old_file = || {
    let mut path = lyrics_dir.join(format!("{key}.lrc"));
    if !path.exists() && ascii_only {
      path = legacy_fetched_path(title, artist);
    }
    read_cached(&path)
  };

  if !allow_online {
    return lyrics_json(&old_file().unwrap_or_default(), false, None);
  }

  let client = &core.net.http_client;
  let mut outcome = race(
    fetch_lrclib(client, title, artist, duration),
    video_id.map(|id| fetch_youtube_music(core, id)),
  )
  .await;
  if let Outcome::Nothing { answered } = outcome {
    outcome = match timeout(GENIUS_BUDGET, fetch_genius(client, title, artist)).await {
      Ok(Verdict::Unsure {
        plain: Some(found), ..
      }) => Outcome::Text {
        found,
        settled: answered,
      },
      Ok(Verdict::Unsure { .. }) => Outcome::Nothing { answered },
      _ => Outcome::Nothing { answered: false },
    };
  }

  match outcome {
    Outcome::Instrumental => {
      cache_lyrics(core, &cache_key, instrumental_entry());
      instrumental_json()
    }
    Outcome::Text {
      found,
      settled: true,
    } => {
      write_fetched(&fetched_path, &found);
      reply(&found)
    }
    Outcome::Text { found, .. } => lyrics_json(&found.text, false, found.source.as_deref()),
    Outcome::Nothing { answered } => {
      let text = old_file().unwrap_or_default();
      // A network failure is not "no lyrics": the next play asks again.
      if answered {
        cache_lyrics(core, &cache_key, text_entry(&text, false, None));
      }
      lyrics_json(&text, false, None)
    }
  }
}

pub async fn lyrics_words(core: &Core, params: Params) -> CoreResult {
  let query = &params.query;
  let title = query.get("title").map(String::as_str).unwrap_or("");
  let artist = query.get("artist").map(String::as_str).unwrap_or("");
  let duration = query
    .get("duration")
    .and_then(|d| d.trim().parse::<f64>().ok())
    .unwrap_or(0.0);
  match fetch_netease_words(&core.net.http_client, title, artist, duration).await {
    Some(lines) if !lines.is_empty() => {
      json_response(200, &json!({ "success": true, "lines": lines }))
    }
    _ => json_response(200, &json!({ "success": false, "lines": [] })),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn cleaning_keeps_letters_of_every_script() {
    for (title, artist) in [
      ("On brûlera", "Pomme"),
      ("Innerbloom", "RÜFÜS DU SOL"),
      ("BIRDS OF A FEATHER", "Billie Eilish"),
      ("L'odeur de l'essence", "Orelsan"),
      ("Группа крови", "Кино"),
      ("打上花火", "米津玄師"),
      ("Defeat the 4kids shd", "Lyricsmith"),
    ] {
      assert_eq!(
        sanitize_for_lyrics(title, artist),
        (title.to_string(), artist.to_string())
      );
    }
  }

  #[test]
  fn cleaning_removes_the_noise_around_the_names() {
    for (title, artist, clean) in [
      ("Song (feat. X) [Official Video]", "Band - Topic", "Song"),
      ("Song feat. Someone", "BandVEVO", "Song"),
      ("Song ft. Someone Else", "Band Official", "Song"),
      ("Song - Remastered 2011", "Band", "Song"),
      ("Song - Official Video", "Band", "Song"),
      ("Song 4K", "Band Records", "Song"),
    ] {
      assert_eq!(
        sanitize_for_lyrics(title, artist),
        (clean.to_string(), "Band".to_string()),
        "{title}"
      );
    }
    assert_eq!(sanitize_for_lyrics("(Intro)", "Official").0, "(Intro)");
    assert_eq!(sanitize_for_lyrics("(Intro)", "Official").1, "Official");
  }

  #[test]
  fn a_video_named_artist_then_title_is_read_both_ways() {
    let read = |title: &str, artist: &str| readings(title, artist);
    let pair = |title: &str, artist: &str| (title.to_string(), artist.to_string());
    assert_eq!(
      read("Daft Punk - Get Lucky (slowed + reverb)", "Music_SSL"),
      [
        pair("Daft Punk - Get Lucky", "Music_SSL"),
        pair("Get Lucky", "Daft Punk")
      ]
    );
    assert_eq!(
      read("PNL \u{2013} Au DD [Clip Officiel]", "PNL"),
      [pair("Au DD", "PNL")]
    );
    assert_eq!(read("Au DD", "PNL"), [pair("Au DD", "PNL")]);
    assert_eq!(read("Anti-Hero", "X"), [pair("Anti-Hero", "X")]);
    assert_eq!(read(" - ", "X").len(), 1);
  }

  fn item(duration: f64, synced: &str, plain: &str) -> Value {
    json!({
      "trackName": "L'aventurier", "artistName": "Indochine", "duration": duration,
      "instrumental": false, "syncedLyrics": synced, "plainLyrics": plain
    })
  }

  fn choose(list: &[Value], duration: f64) -> Option<Verdict> {
    choose_lrclib(list, "L'aventurier", "Indochine", duration)
  }

  fn found(text: &str) -> Found {
    Found::new(text, Some("LRCLIB")).expect("text")
  }

  fn plain(text: &str) -> Verdict {
    Verdict::Unsure {
      near: None,
      plain: Some(found(text)),
    }
  }

  #[test]
  fn the_closest_duration_wins_over_the_first_result() {
    let list = [
      item(393.0, "[00:01.00] long", ""),
      item(231.0, "[00:02.00] short", ""),
    ];
    assert_eq!(
      choose(&list, 232.0),
      Some(Verdict::Sure(found("[00:02.00] short")))
    );
  }

  #[test]
  fn the_duration_gap_decides_how_far_the_times_are_trusted() {
    let lrc = "[00:01.00] a\n[00:02.00] <00:02.10> b";
    for (gap, expected) in [
      (2.0, Verdict::Sure(found(lrc))),
      (
        6.0,
        Verdict::Unsure {
          near: Some(found(lrc)),
          plain: None,
        },
      ),
      (40.0, plain("a\nb")),
    ] {
      assert_eq!(
        choose(&[item(232.0 + gap, lrc, "")], 232.0),
        Some(expected),
        "{gap}"
      );
    }
    assert_eq!(
      choose(&[item(272.0, lrc, "written")], 232.0),
      Some(plain("written"))
    );
  }

  #[test]
  fn with_an_unknown_duration_the_first_synced_result_is_sure() {
    let list = [
      item(100.0, "", "plain"),
      item(393.0, "[00:01.00] first", ""),
      item(232.0, "[00:02.00] second", ""),
    ];
    assert_eq!(
      choose(&list, 0.0),
      Some(Verdict::Sure(found("[00:01.00] first")))
    );
  }

  #[test]
  fn a_result_of_another_title_or_artist_is_left_out() {
    let mut other_artist = item(232.0, "[00:01.00] a", "");
    other_artist["artistName"] = json!("Somebody");
    let mut other_title = item(232.0, "[00:01.00] a", "");
    other_title["trackName"] = json!("L'aventurier du dimanche");
    assert_eq!(choose(&[other_artist, other_title], 232.0), None);
    assert_eq!(choose(&[json!(1), json!({})], 232.0), None);
    assert_eq!(choose(&[], 232.0), None);
  }

  #[test]
  fn names_match_without_case_accents_nor_punctuation() {
    let matches = |title, artist, found_title, found_artist| {
      names_match(title, artist, found_title, found_artist)
    };
    assert!(matches("On brûlera", "Pomme", "ON BRULERA!", "pomme"));
    assert!(matches(
      "L’aventurier",
      "Indochine",
      "L'Aventurier",
      "Indochine"
    ));
    assert!(matches(
      "Innerbloom",
      "RÜFÜS DU SOL",
      "Innerbloom",
      "Rufus Du Sol"
    ));
    assert!(matches("Song (feat. B)", "A", "Song", "A, B"));
    assert!(matches("Song", "A & B", "Song", "B"));
    assert!(matches("Группа крови", "Кино", "Группа крови", "КИНО"));
    assert!(matches("打上花火", "米津玄師", "打上花火", "米津玄師"));
    assert!(!matches("Song", "U2", "Song", "U23"));
    assert!(!matches("Song", "", "Song", "A"));
    assert!(!matches("打上花火", "米津玄師", "花火", "米津玄師"));
  }

  #[test]
  fn an_instrumental_result_counts_only_if_no_other_has_text() {
    let mut instrumental = item(232.0, "", "");
    instrumental["instrumental"] = json!(true);
    assert_eq!(
      choose(std::slice::from_ref(&instrumental), 232.0),
      Some(Verdict::Instrumental)
    );
    assert_eq!(
      choose(&[instrumental, item(300.0, "", "words")], 232.0),
      Some(plain("words"))
    );
  }

  async fn after(millis: u64, verdict: Verdict) -> Verdict {
    sleep(Duration::from_millis(millis)).await;
    verdict
  }

  /// Runs a race and tells when the second source was started, in milliseconds.
  async fn run(
    first: (u64, Verdict),
    second: Option<(u64, Verdict)>,
  ) -> (Outcome, Option<u64>, u64) {
    let start = tokio::time::Instant::now();
    let started = std::cell::Cell::new(None);
    let millis = || start.elapsed().as_millis() as u64;
    let (started_ref, millis_ref) = (&started, &millis);
    let second = second.map(|(delay, verdict)| async move {
      started_ref.set(Some(millis_ref()));
      after(delay, verdict).await
    });
    let outcome = race(after(first.0, first.1), second).await;
    (outcome, started.get(), millis())
  }

  fn text(value: &str) -> Outcome {
    Outcome::Text {
      found: found(value),
      settled: true,
    }
  }

  fn unsettled(value: &str) -> Outcome {
    Outcome::Text {
      found: found(value),
      settled: false,
    }
  }

  #[tokio::test(start_paused = true)]
  async fn a_sure_first_source_in_time_never_starts_the_second() {
    let outcome = run(
      (300, Verdict::Sure(found("a"))),
      Some((1, Verdict::Sure(found("b")))),
    )
    .await;
    assert_eq!(outcome, (text("a"), None, 300));
  }

  #[tokio::test(start_paused = true)]
  async fn a_slow_first_source_lets_the_second_win() {
    let outcome = run(
      (3000, Verdict::Sure(found("a"))),
      Some((400, Verdict::Sure(found("b")))),
    )
    .await;
    assert_eq!(outcome, (text("b"), Some(700), 1100));
  }

  #[tokio::test(start_paused = true)]
  async fn an_unsure_first_source_starts_the_second_at_once() {
    let outcome = run(
      (200, plain("a")),
      Some((500, Verdict::Sure(found("[00:01.00] b")))),
    )
    .await;
    assert_eq!(outcome, (text("[00:01.00] b"), Some(200), 700));
  }

  #[tokio::test(start_paused = true)]
  async fn the_reserves_go_close_synced_then_second_then_first() {
    let near = Verdict::Unsure {
      near: Some(found("near")),
      plain: None,
    };
    let (outcome, ..) = run((100, near), Some((100, plain("b")))).await;
    assert_eq!(outcome, text("near"));
    let (outcome, ..) = run((100, plain("a")), Some((100, plain("b")))).await;
    assert_eq!(outcome, text("b"));
    let (outcome, ..) = run((100, plain("a")), Some((100, Verdict::Unreachable))).await;
    assert_eq!(outcome, unsettled("a"));
  }

  #[tokio::test(start_paused = true)]
  async fn nothing_in_four_seconds_ends_the_race() {
    let late = || Verdict::Sure(found("late"));
    let outcome = run((60_000, late()), Some((60_000, late()))).await;
    assert_eq!(
      outcome,
      (Outcome::Nothing { answered: false }, Some(700), 4000)
    );
    let (outcome, ..) = run((100, plain("a")), Some((60_000, late()))).await;
    assert_eq!(outcome, unsettled("a"));
  }

  #[tokio::test(start_paused = true)]
  async fn nothing_is_an_answer_only_if_every_source_gave_one() {
    for (first, second, answered) in [
      (Verdict::NOTHING, None, true),
      (Verdict::NOTHING, Some(Verdict::NOTHING), true),
      (Verdict::NOTHING, Some(Verdict::Unreachable), false),
      (Verdict::Unreachable, Some(Verdict::NOTHING), false),
      (Verdict::Unreachable, None, false),
    ] {
      let (outcome, ..) = run((100, first), second.map(|v| (100, v))).await;
      assert_eq!(outcome, Outcome::Nothing { answered });
    }
  }

  #[test]
  fn a_genius_page_gives_its_containers_whatever_the_script() {
    let page = concat!(
      r#"<div data-lyrics-container="true">é<br/>[Refrain é]<br/><div>日</div> fin</div>"#,
      r#"<p>日</p><div data-lyrics-container="true">[Intro 日]<br/>é日</div>é"#,
    );
    assert_eq!(extract_genius_lyrics(page), "é\n\n日 fin\n[Intro 日]\né日");
    for nothing in [
      "",
      "é日",
      r#"data-lyrics-container="true""#,
      r#"<div data-lyrics-container="true">é"#,
      r#"<div data-lyrics-container="true"><div>日</div>"#,
    ] {
      assert_eq!(extract_genius_lyrics(nothing), "", "{nothing}");
    }
  }
}
