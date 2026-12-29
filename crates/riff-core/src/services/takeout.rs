//! Google Takeout files (listening history, playlist CSV), the way in without a connected account, and the names of
//! their songs: a history holds them, mixed with translated words; a playlist gives video ids only.

use super::ytm_radio::{USER_AGENT, client_context, is_video_id, panel_video, song_of};
use crate::core::Core;
use crate::net::Http;
use crate::reply::{CoreResult, Params, json_response};
use crate::util::strip_youtube_topic;
use reqwest::header;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;

/// Largest file read.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Most songs of a playlist file, and named in one request.
pub const MAX_SONGS: usize = 2_000;
/// Most dates of a history kept one by one, the latest ones.
const MAX_TIMES: usize = 200_000;
/// Songs from which what their titles share is the sentence around them, and not chance.
const MIN_TITLES: usize = 20;
/// Longest title or artist kept.
const MAX_TEXT: usize = 300;
/// Most cells looked at in a CSV line.
const MAX_CELLS: usize = 64;

const QUEUE_URL: &str = "https://music.youtube.com/youtubei/v1/music/get_queue?prettyPrint=false";
const BATCH: usize = 50;
const REQUEST_GAP: Duration = Duration::from_millis(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(180);
/// One dead id fails its whole batch, which is then split: bounds the extra requests.
const MAX_REQUESTS: usize = 400;
/// This many dead ids and not one song: the service itself no longer answers.
const MAX_DEAD_FIRST: usize = 10;
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;

/// Song of the listening history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listened {
  pub id: String,
  /// Number of listens in the file.
  pub plays: u64,
  /// First and last listen, in ms.
  pub first: i64,
  pub last: i64,
  /// Date of each listen, oldest first; the oldest of a huge file are left out.
  pub times: Vec<i64>,
}

/// Title and artist of songs, by video id.
pub type Names = HashMap<String, (String, String)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Takeout {
  /// `watch-history.json`: YouTube Music songs, the most heard first, then the last heard.
  History {
    songs: Vec<Listened>,
    /// Read in the file itself. Empty when it is too short, or tells them in a way not understood.
    names: Names,
  },
  /// Playlist CSV: video ids in the order of the file.
  Playlist(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TakeoutError {
  #[error("This file is not a YouTube Music history or playlist from Google Takeout.")]
  Unknown,
  #[error("This file has no YouTube Music song.")]
  Empty,
}

/// Reads a file chosen by the user.
///
/// # Errors
/// See [`TakeoutError`].
pub fn parse(bytes: &[u8]) -> Result<Takeout, TakeoutError> {
  let text = std::str::from_utf8(bytes).map_err(|_| TakeoutError::Unknown)?;
  let text = text.trim_start_matches('\u{feff}').trim_start();
  if text.starts_with(['[', '{']) {
    history(text)
  } else {
    playlist(text)
  }
}

fn music_video_id(entry: &Value) -> Option<String> {
  let url = url::Url::parse(entry.get("titleUrl")?.as_str()?).ok()?;
  // The service name is a brand, not translated. Older entries only have the host.
  let music = entry.get("header").and_then(Value::as_str) == Some("YouTube Music")
    || url.host_str() == Some("music.youtube.com");
  let id = url
    .query_pairs()
    .find(|(key, _)| key == "v")?
    .1
    .into_owned();
  (music && is_video_id(&id)).then_some(id)
}

fn history(text: &str) -> Result<Takeout, TakeoutError> {
  if crate::util::too_many_values(text) {
    return Err(TakeoutError::Unknown);
  }
  let entries = serde_json::from_str::<Vec<Value>>(text).map_err(|_| TakeoutError::Unknown)?;
  if !entries.is_empty() && entries.iter().all(|entry| entry.get("time").is_none()) {
    return Err(TakeoutError::Unknown);
  }
  let mut songs: HashMap<String, Listened> = HashMap::new();
  let mut lines: HashMap<String, (&str, &str)> = HashMap::new();
  for entry in &entries {
    let Some(id) = music_video_id(entry) else {
      continue;
    };
    if let Some(line) = line_of(entry) {
      lines.entry(id.clone()).or_insert(line);
    }
    let Some(at) = entry
      .get("time")
      .and_then(Value::as_str)
      .and_then(|time| time.parse::<jiff::Timestamp>().ok())
      .map(jiff::Timestamp::as_millisecond)
      .filter(|at| *at > 0)
    else {
      continue;
    };
    let song = songs.entry(id.clone()).or_insert(Listened {
      id,
      plays: 0,
      first: at,
      last: at,
      times: Vec::new(),
    });
    song.plays += 1;
    song.first = song.first.min(at);
    song.last = song.last.max(at);
    song.times.push(at);
  }
  let mut songs: Vec<Listened> = songs.into_values().collect();
  songs.sort_by(|a, b| {
    (b.plays, b.last)
      .cmp(&(a.plays, a.last))
      .then_with(|| a.id.cmp(&b.id))
  });
  for song in &mut songs {
    song.times.sort_unstable();
  }
  keep_latest_times(&mut songs, MAX_TIMES);
  if songs.is_empty() {
    return Err(TakeoutError::Empty);
  }
  Ok(Takeout::History {
    songs,
    names: names_in(&lines),
  })
}

/// Title line and channel of an entry. A removed video has no channel left.
fn line_of(entry: &Value) -> Option<(&str, &str)> {
  let title = entry.get("title")?.as_str()?;
  let channel = entry.get("subtitles")?.get(0)?.get("name")?.as_str()?;
  Some((title, channel))
}

/// What nine lines out of ten start with.
fn shared<I: Iterator<Item = char>>(lines: impl Iterator<Item = I>) -> String {
  let mut left: Vec<I> = lines.collect();
  let most = left.len() * 9;
  let mut start = String::new();
  loop {
    let mut next: HashMap<char, Vec<I>> = HashMap::new();
    for mut line in left {
      if let Some(c) = line.next() {
        next.entry(c).or_default().push(line);
      }
    }
    match next.into_iter().find(|(_, lines)| lines.len() * 10 >= most) {
      Some((c, lines)) if most > 0 => {
        start.push(c);
        left = lines;
      }
      _ => return start,
    }
  }
}

fn letters(name: &str) -> String {
  let kept = name.chars().filter(|c| c.is_alphanumeric());
  kept.flat_map(char::to_lowercase).collect()
}

/// The artists the file names in full, by their letters: a clip only has its channel, "TaylorSwiftVEVO" or "Queen
/// Official".
fn artists_in(lines: &HashMap<String, (&str, &str)>) -> HashMap<String, String> {
  let mut artists: HashMap<String, String> = HashMap::new();
  for (_, channel) in lines.values() {
    let Some(name) = channel.trim().strip_suffix(" - Topic") else {
      continue;
    };
    let name = name.trim().to_string();
    let known = artists
      .entry(letters(&name))
      .or_insert_with(|| name.clone());
    // The same whatever the order of the lines.
    if name < *known {
      *known = name;
    }
  }
  artists.remove("");
  artists
}

/// The names of the songs. Their titles come inside a sentence in the language of the account ("Watched X",
/// "X angesehen"), which is what the titles of the file share at both ends.
fn names_in(lines: &HashMap<String, (&str, &str)>) -> Names {
  if lines.len() < MIN_TITLES {
    return Names::new();
  }
  let titles = || lines.values().map(|line| line.0);
  let before = shared(titles().map(str::chars));
  let after: String = shared(titles().map(|title| title.chars().rev()))
    .chars()
    .rev()
    .collect();
  // Bare titles, or a file in several languages: there is no telling which.
  if before.is_empty() && after.is_empty() {
    return Names::new();
  }
  let cut = |text: &str| text.trim().chars().take(MAX_TEXT).collect::<String>();
  let artists = artists_in(lines);
  let artist_of = |channel: &str| {
    let bare = channel.strip_suffix("VEVO").unwrap_or(channel).trim();
    let known = |name: &str| artists.get(&letters(name)).cloned();
    let short = bare.strip_suffix("Official").unwrap_or(bare);
    known(bare)
      .or_else(|| known(short))
      .unwrap_or_else(|| strip_youtube_topic(bare))
  };
  let name = |&(title, channel): &(&str, &str)| {
    let title = cut(title.strip_prefix(&*before)?.strip_suffix(&*after)?);
    let artist = cut(&artist_of(channel.trim()));
    let address = title.starts_with("https://") || title.starts_with("http://");
    (!title.is_empty() && !artist.is_empty() && !address).then_some((title, artist))
  };
  lines
    .iter()
    .filter_map(|(id, line)| Some((id.clone(), name(line)?)))
    .collect()
}

/// Drops the oldest dates past `max` in all. The counts stay those of the file.
fn keep_latest_times(songs: &mut [Listened], max: usize) {
  let mut all: Vec<i64> = songs.iter().flat_map(|song| &song.times).copied().collect();
  let Some(excess) = all.len().checked_sub(max).filter(|&excess| excess > 0) else {
    return;
  };
  let cut = *all.select_nth_unstable(excess).1;
  // Dates equal to the cut: only as many as there is room for.
  let mut ties = max - all.iter().filter(|&&at| at > cut).count();
  for song in songs {
    song.times.retain(|&at| {
      let kept = at > cut || (at == cut && ties > 0);
      if at == cut && kept {
        ties -= 1;
      }
      kept
    });
  }
}

/// The column with the most video ids is the right one: names of columns and files are translated. A column name
/// can look like an id (`Identifiant`), so once a line with an id has a date, lines without one are left out.
fn playlist(text: &str) -> Result<Takeout, TakeoutError> {
  let cells = |line: &str| -> Vec<String> {
    line
      .split(',')
      .take(MAX_CELLS)
      .map(|cell| cell.trim().trim_matches('"').to_string())
      .collect()
  };
  let mut lines: Vec<Vec<String>> = text
    .lines()
    .map(cells)
    .filter(|line| line.iter().any(|cell| is_video_id(cell)))
    .collect();
  if lines
    .iter()
    .any(|line| line.iter().any(|cell| is_date(cell)))
  {
    lines.retain(|line| line.iter().any(|cell| is_date(cell)));
  }
  let column = (0..MAX_CELLS)
    .rev()
    .max_by_key(|&column| {
      lines
        .iter()
        .filter(|line| line.get(column).is_some_and(|cell| is_video_id(cell)))
        .count()
    })
    .filter(|_| !lines.is_empty())
    .ok_or(TakeoutError::Unknown)?;
  let mut seen = HashSet::new();
  let ids: Vec<String> = lines
    .into_iter()
    .filter_map(|line| line.into_iter().nth(column))
    .filter(|cell| is_video_id(cell) && seen.insert(cell.clone()))
    .take(MAX_SONGS)
    .collect();
  Ok(Takeout::Playlist(ids))
}

/// Starts like `2026-12-01`.
fn is_date(cell: &str) -> bool {
  cell.len() >= 10
    && cell.bytes().take(10).enumerate().all(|(index, byte)| {
      if matches!(index, 4 | 7) {
        byte == b'-'
      } else {
        byte.is_ascii_digit()
      }
    })
}

/// Body of the request that names songs.
#[must_use]
pub fn queue_body(ids: &[String]) -> Value {
  json!({ "context": client_context(), "videoIds": ids })
}

enum Batch {
  Songs(Vec<Value>),
  /// At least one id no longer exists.
  Missing,
  Failed,
}

async fn ask(client: &Http, ids: &[String]) -> Batch {
  let sent = client
    .post(QUEUE_URL)
    .header(header::CONTENT_TYPE, "application/json")
    .header(header::ORIGIN, "https://music.youtube.com")
    .header(header::USER_AGENT, USER_AGENT)
    .timeout(REQUEST_TIMEOUT)
    .max_bytes(MAX_RESPONSE_BYTES)
    .json(&queue_body(ids))
    .send()
    .await;
  let Ok(response) = sent else {
    return Batch::Failed;
  };
  match response.status().as_u16() {
    200..=299 => {}
    400 | 404 => return Batch::Missing,
    _ => return Batch::Failed,
  }
  let Ok(doc) = response.json::<Value>().await else {
    return Batch::Failed;
  };
  doc
    .get("queueDatas")
    .and_then(Value::as_array)
    .map_or(Batch::Failed, |rows| {
      Batch::Songs(
        rows
          .iter()
          .take(BATCH)
          .filter_map(|row| song_of(panel_video(row.get("content")?)?))
          .collect(),
      )
    })
}

/// Songs of these ids, in their order, without an account. The flag is false if a failure or a bound left ids out.
pub async fn name_songs(core: &Core, ids: &[String]) -> (Vec<Value>, bool) {
  name_songs_within(core, ids, MAX_REQUESTS).await
}

async fn name_songs_within(core: &Core, ids: &[String], max_requests: usize) -> (Vec<Value>, bool) {
  let started = Instant::now();
  let mut waiting: Vec<&[String]> = ids.chunks(BATCH).rev().collect();
  let mut songs = Vec::new();
  let mut requests = 0;
  let mut dead = 0;
  while let Some(batch) = waiting.pop() {
    if requests >= max_requests || started.elapsed() >= TOTAL_TIMEOUT {
      return (songs, false);
    }
    if requests > 0 {
      tokio::time::sleep(REQUEST_GAP).await;
    }
    requests += 1;
    match ask(&core.net.http_client, batch).await {
      Batch::Songs(found) => songs.extend(found),
      Batch::Missing if batch.len() > 1 => {
        let (left, right) = batch.split_at(batch.len() / 2);
        waiting.push(right);
        waiting.push(left);
      }
      Batch::Missing => {
        dead += 1;
        if songs.is_empty() && dead >= MAX_DEAD_FIRST {
          return (songs, false);
        }
      }
      Batch::Failed => return (songs, false),
    }
  }
  (songs, true)
}

/// Route `/api/ytm-songs`: `{ "ids": [...], "maxRequests": n }`, the second one for ids written by someone else.
pub async fn ytm_songs(core: &Core, params: Params) -> CoreResult {
  let body = Some(&params.body)
    .filter(|body| body.len() <= MAX_BODY_BYTES)
    .and_then(|body| serde_json::from_slice::<Value>(body).ok())
    .unwrap_or_default();
  let ids: Vec<String> = body["ids"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .filter(|id| is_video_id(id))
    .take(MAX_SONGS)
    .map(str::to_string)
    .collect();
  let max_requests = body["maxRequests"]
    .as_u64()
    .and_then(|max| usize::try_from(max).ok())
    .map_or(MAX_REQUESTS, |max| max.clamp(1, MAX_REQUESTS));
  if ids.is_empty() {
    return json_response(400, &json!({ "success": false, "error": "no video id" }));
  }
  let (tracks, complete) = name_songs_within(core, &ids, max_requests).await;
  json_response(
    200,
    &json!({ "success": true, "tracks": tracks, "complete": complete }),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  fn entry(header: &str, url: &str, time: &str) -> Value {
    json!({ "header": header, "title": "Vous avez regardé X", "titleUrl": url, "time": time })
  }

  #[test]
  fn the_history_keeps_music_and_counts_listens() {
    let music = |id: &str, time: &str| {
      entry(
        "YouTube Music",
        &format!("https://music.youtube.com/watch?v={id}"),
        time,
      )
    };
    let file = json!([
      music("aaaaaaaaaaa", "2026-12-03T10:00:00.000Z"),
      music("bbbbbbbbbbb", "2026-12-02T10:00:00Z"),
      music("aaaaaaaaaaa", "2026-12-01T10:00:00.5Z"),
      entry("YouTube", "https://www.youtube.com/watch?v=ccccccccccc", "2026-12-04T10:00:00Z"),
      entry("YouTube Music", "https://music.youtube.com/watch?v=short", "2026-12-04T10:00:00Z"),
      music("ddddddddddd", "yesterday"),
      { "header": "YouTube Music", "title": "deleted", "time": "2026-12-04T10:00:00Z" },
      null, 3
    ]);
    let Ok(Takeout::History { songs, .. }) = parse(file.to_string().as_bytes()) else {
      panic!("history")
    };
    let short: Vec<(&str, u64)> = songs.iter().map(|s| (s.id.as_str(), s.plays)).collect();
    assert_eq!(short, [("aaaaaaaaaaa", 2), ("bbbbbbbbbbb", 1)]);
    assert!(songs[0].first < songs[1].last && songs[1].last < songs[0].last);
  }

  #[test]
  fn the_history_keeps_every_date_with_the_most_heard_first() {
    let music = |id: &str, time: &str| {
      entry(
        "YouTube Music",
        &format!("https://music.youtube.com/watch?v={id}"),
        time,
      )
    };
    let file = json!([
      music("aaaaaaaaaaa", "2026-12-03T10:00:00Z"),
      music("bbbbbbbbbbb", "2026-12-02T10:00:00Z"),
      music("bbbbbbbbbbb", "2026-12-01T10:00:00Z"),
      music("ccccccccccc", "2026-12-04T10:00:00Z"),
    ]);
    let Ok(Takeout::History { songs, .. }) = parse(file.to_string().as_bytes()) else {
      panic!("history")
    };
    let ids: Vec<&str> = songs.iter().map(|song| song.id.as_str()).collect();
    assert_eq!(ids, ["bbbbbbbbbbb", "ccccccccccc", "aaaaaaaaaaa"]);
    assert_eq!(songs[0].times, [songs[0].first, songs[0].last]);
  }

  #[test]
  fn only_the_latest_dates_are_kept_and_the_counts_stay_whole() {
    let song = |id: &str, times: &[i64]| Listened {
      id: id.into(),
      plays: times.len() as u64,
      first: times[0],
      last: times[times.len() - 1],
      times: times.to_vec(),
    };
    let mut songs = vec![
      song("aaaaaaaaaaa", &[1, 4, 5]),
      song("bbbbbbbbbbb", &[2, 3]),
    ];
    keep_latest_times(&mut songs, 3);
    assert_eq!(songs[0].times, [4, 5]);
    assert_eq!(songs[1].times, [3]);
    assert_eq!((songs[0].plays, songs[1].plays, songs[1].first), (3, 2, 2));
  }

  #[test]
  fn a_history_is_not_cut_at_the_songs_of_one_request() {
    let rows: Vec<Value> = (0..MAX_SONGS + 10)
      .map(|n| {
        entry(
          "YouTube Music",
          &format!("https://music.youtube.com/watch?v={n:011}"),
          "2026-12-01T10:00:00Z",
        )
      })
      .collect();
    let Ok(Takeout::History { songs, .. }) = parse(Value::from(rows).to_string().as_bytes()) else {
      panic!("history")
    };
    assert_eq!(songs.len(), MAX_SONGS + 10);
  }

  /// A title of its own for each number: what they share is only what the file puts around them.
  fn title(n: usize) -> String {
    let letter = |n: usize| char::from(b'a' + (n % 26) as u8);
    format!("{}{} {}", letter(n * 7), n * 31, letter(n * 11 + 3))
  }

  fn named(n: usize, sentence: &str, channel: &str) -> Value {
    json!({
      "header": "YouTube Music",
      "title": sentence,
      "titleUrl": format!("https://music.youtube.com/watch?v={n:011}"),
      "subtitles": [{ "name": channel, "url": "https://www.youtube.com/channel/x" }],
      "time": "2026-12-01T10:00:00Z",
    })
  }

  fn names_of(rows: Vec<Value>) -> Names {
    match parse(Value::from(rows).to_string().as_bytes()) {
      Ok(Takeout::History { names, .. }) => names,
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn the_file_names_its_songs_in_any_language() {
    for (before, after) in [
      ("Watched ", ""),
      ("Vous avez regardé\u{a0}", ""),
      ("", " angesehen"),
      ("Je hebt ", " bekeken"),
      ("Вы посмотрели видео \"", "\""),
      ("「", "」を視聴しました"),
    ] {
      let rows = (0..40)
        .map(|n| {
          let channel = ["Les Lunes - Topic", "Sud"][n % 2];
          named(n, &format!("{before}{}{after}", title(n)), channel)
        })
        .collect();
      let names = names_of(rows);
      assert_eq!(names.len(), 40, "{before}|{after}");
      for (n, artist) in [(0, "Les Lunes"), (39, "Sud")] {
        let expected = (title(n), artist.to_string());
        assert_eq!(
          names.get(&format!("{n:011}")),
          Some(&expected),
          "{before}|{after}"
        );
      }
    }
  }

  #[test]
  fn a_clip_takes_the_name_its_artist_has_elsewhere_in_the_file() {
    let channels = [
      ("Clair Obscur - Topic", "Clair Obscur"),
      ("ClairObscurVEVO", "Clair Obscur"),
      ("Clair Obscur Official", "Clair Obscur"),
      ("NordVEVO", "Nord"),
      ("Sud Official", "Sud Official"),
      ("!!! - Topic", "!!!"),
      ("???", "???"),
    ];
    let rows = (0..42).map(|n| named(n, &format!("Watched {}", title(n)), channels[n % 7].0));
    let names = names_of(rows.collect());
    for (n, (channel, artist)) in channels.iter().enumerate() {
      assert_eq!(names[&format!("{n:011}")].1, *artist, "{channel}");
    }
  }

  #[test]
  fn words_that_many_titles_share_stay_in_them() {
    let of = |n: usize| match n % 3 {
      0 => title(n),
      _ => format!("The {}", title(n)),
    };
    let names = names_of(
      (0..60)
        .map(|n| named(n, &format!("Watched {}", of(n)), "Sud"))
        .collect(),
    );
    assert_eq!(names["00000000001"].0, of(1));
    assert_eq!(names["00000000003"].0, of(3));
  }

  #[test]
  fn a_removed_video_and_another_kind_of_line_have_no_name() {
    let mut rows: Vec<Value> = (0..60)
      .map(|n| named(n, &format!("Watched {}", title(n)), "Sud"))
      .collect();
    let gone = "Watched https://music.youtube.com/watch?v=00000000060";
    rows.push(named(60, gone, "Sud"));
    rows.push(entry(
      "YouTube Music",
      "https://music.youtube.com/watch?v=00000000061",
      "2026-12-01T10:00:00Z",
    ));
    rows.push(named(62, "Viewed a post", "Sud"));
    rows.push(named(63, "Watched ", "Sud"));
    rows.push(named(64, "Watched Aube", "  "));
    let mut odd = named(65, "Watched Aube", "Sud");
    odd["title"] = json!(12);
    let mut odder = named(66, "Watched Aube", "Sud");
    odder["subtitles"] = json!({ "name": "Sud" });
    rows.extend([odd, odder]);
    let long = "é".repeat(10_000);
    rows.push(named(67, &format!("Watched {long}"), &long));
    let names = names_of(rows);
    assert_eq!(names.len(), 61);
    let (title, artist) = &names["00000000067"];
    assert_eq!((title.chars().count(), artist.chars().count()), (300, 300));
  }

  #[test]
  fn too_few_titles_or_nothing_in_common_give_no_name() {
    let few = (0..19).map(|n| named(n, &format!("Watched {}", title(n)), "Sud"));
    assert!(names_of(few.collect()).is_empty());
    let bare = (0..60).map(|n| named(n, &title(n), "Sud"));
    assert!(names_of(bare.collect()).is_empty());
    // One song heard a hundred times is one title.
    let one = (0..100).map(|_| named(1, "Watched Aube", "Sud"));
    assert!(names_of(one.collect()).is_empty());
  }

  #[test]
  fn a_history_of_too_many_values_is_refused() {
    let entry = r#"{"header":"YouTube Music","titleUrl":"https://www.youtube.com/watch?v=dQw4w9WgXcQ","time":"2026-01-01T00:00:00Z"}"#;
    assert!(parse(format!("[{entry}]").as_bytes()).is_ok());
    let bomb = format!("[{entry}{}]", ",0".repeat(4_000_001));
    assert!(parse(bomb.as_bytes()).is_err());
  }

  #[test]
  fn a_playlist_is_read_whatever_the_language_and_the_preamble() {
    let old = "Identifiant,Titre\r\nPLx,\"Titres, aimés\"\r\n\r\nID vidéo,Heure\r\ndQw4w9WgXcQ,2026-12-01\r\n9bZkp7q19f0,2026-12-02\r\ndQw4w9WgXcQ,2026-12-03\r\n";
    assert_eq!(
      parse(old.as_bytes()),
      Ok(Takeout::Playlist(vec![
        "dQw4w9WgXcQ".into(),
        "9bZkp7q19f0".into()
      ]))
    );
    let new = "\u{feff}Date,\"Video ID\"\n2026-12-01,\"dQw4w9WgXcQ\"\n";
    assert_eq!(
      parse(new.as_bytes()),
      Ok(Takeout::Playlist(vec!["dQw4w9WgXcQ".into()]))
    );
  }

  #[test]
  fn other_files_are_refused() {
    let many = ",".repeat(200_000);
    for bytes in [
      &b""[..],
      b"[",
      b"{\"a\":1}",
      b"[1,2]",
      b"[{\"title\":\"x\"}]",
      b"\xff\xfe\x00",
      b"hello, world",
      many.as_bytes(),
    ] {
      assert_eq!(parse(bytes), Err(TakeoutError::Unknown));
    }
    assert_eq!(parse(b"[]"), Err(TakeoutError::Empty));
    let deep = "[".repeat(100_000);
    assert_eq!(parse(deep.as_bytes()), Err(TakeoutError::Unknown));
  }

  #[test]
  fn a_huge_playlist_is_cut() {
    let file: String = (0..MAX_SONGS + 10).map(|n| format!("{n:011}\n")).collect();
    let Ok(Takeout::Playlist(ids)) = parse(file.as_bytes()) else {
      panic!("playlist")
    };
    assert_eq!(ids.len(), MAX_SONGS);
  }
}
