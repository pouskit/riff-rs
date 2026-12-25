//! Artist, album and playlist pages of YouTube Music, anonymous.

use super::link_album::{self, LinkFailure, LinkedAlbum, LinkedTrack};
use super::matching::{album_score, is_nobody, norm_text};
use super::search::{YtmFailure, ytm_browse_more, ytm_browse_request, ytm_filtered_search};
use super::ytm_items::{self, YtmArtist, YtmArtistPage, YtmCollection, YtmItem, YtmMore, YtmTrack};
use crate::core::Core;
use crate::discovery::{YtmUnreachable, find_song_on_ytm};
use crate::library::find_cached_file;
use crate::reply::{CoreResult, Params, json_response};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::OnceLock;

/// Characters kept of a name or a title of the request.
pub(super) const MAX_FIELD_CHARS: usize = 300;
/// Artist pages kept in memory.
const CACHE_MAX_ENTRIES: usize = 35;
/// Above this monthly audience an artist is shown as verified.
const VERIFIED_FANS: u64 = 12_000;
/// Tracks of a whole album or playlist.
const MAX_TRACKS: usize = 500;
/// Tracks that follow the first page of a list.
const MAX_FOLLOWING_TRACKS: usize = 400;
/// Pages followed for one list: a page of a few tracks cannot multiply the requests.
const MAX_FOLLOWING_PAGES: usize = 8;

pub(super) enum PageError {
  NotFound,
  Failed(YtmFailure),
}

impl From<YtmFailure> for PageError {
  fn from(failure: YtmFailure) -> Self {
    Self::Failed(failure)
  }
}

fn field(params: &Params, key: &str) -> String {
  params.query.get(key).map_or_else(String::new, |value| {
    value.trim().chars().take(MAX_FIELD_CHARS).collect()
  })
}

pub(super) fn refused(error: &str) -> CoreResult {
  json_response(400, &json!({ "success": false, "error": error }))
}

pub(super) fn failed(core: &Core, failure: PageError, missing: &str) -> CoreResult {
  let (status, body) = match failure {
    PageError::NotFound => (
      404,
      json!({ "success": false, "notFound": true, "error": missing }),
    ),
    PageError::Failed(YtmFailure::Offline) => (
      503,
      json!({ "success": false, "offline": true, "error": core.net.offline_error() }),
    ),
    PageError::Failed(YtmFailure::Refused) => (
      502,
      json!({ "success": false, "error": "YouTube Music request failed" }),
    ),
  };
  json_response(status, &body)
}

/// Not kept with the pages: a download may finish meanwhile.
pub(super) fn mark_cached(value: &mut Value, key: &str) {
  let tracks = value.get_mut(key).and_then(Value::as_array_mut);
  for track in tracks.into_iter().flatten() {
    let cached = track["id"]
      .as_str()
      .is_some_and(|id| find_cached_file(id).is_some());
    track["isCached"] = Value::Bool(cached);
  }
}

// ----------------------------------------------------------------------- artist

/// A name without what a channel adds to it.
fn clean_name(raw: &str) -> String {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r"(?i) - Topic|VEVO|Official|Records").expect("regex"));
  let raw: String = raw.chars().take(MAX_FIELD_CHARS).collect();
  re.replace_all(&raw, "").trim().to_string()
}

/// A name compared without case, accents nor punctuation.
fn plain_name(name: &str) -> String {
  let plain = norm_text(name);
  if plain.is_empty() {
    // Only symbols, such as "!!!".
    name.trim().to_lowercase()
  } else {
    plain
  }
}

/// The artist called `name`; `hint` is one of their titles, to tell namesakes apart. False: one of several namesakes,
/// taken for want of better, whose id must not be kept.
async fn find_artist(core: &Core, name: &str, hint: &str) -> Result<(YtmArtist, bool), PageError> {
  let doc = ytm_filtered_search(core, name, "artists").await?;
  let page = ytm_items::parse_search(&doc);
  let found: Vec<YtmArtist> = page
    .top
    .into_iter()
    .chain(page.items)
    .filter_map(|item| match item {
      YtmItem::Artist(artist) => Some(artist),
      _ => None,
    })
    .collect();
  let wanted = plain_name(name);
  let namesakes: Vec<&YtmArtist> = found
    .iter()
    .filter(|artist| plain_name(&artist.name) == wanted)
    .collect();
  if namesakes.len() > 1
    && !hint.is_empty()
    && let Ok(songs) = ytm_filtered_search(core, &format!("{name} {hint}"), "songs").await
    && let Some(id) = ytm_items::linked_artist(&songs, |linked| plain_name(linked) == wanted)
  {
    let known = namesakes.iter().find(|artist| artist.id == id);
    let artist = known.map_or_else(
      || YtmArtist {
        id,
        name: name.to_string(),
        avatar: String::new(),
        fans: 0,
      },
      |artist| (*artist).clone(),
    );
    return Ok((artist, true));
  }
  if let Some(artist) = namesakes.first() {
    return Ok(((*artist).clone(), namesakes.len() == 1));
  }
  // Every word of a name of at least two words: one is not enough to guess.
  let words: Vec<&str> = wanted.split(' ').collect();
  found
    .iter()
    .find(|artist| {
      let name = plain_name(&artist.name);
      words.len() > 1
        && words
          .iter()
          .all(|word| name.split(' ').any(|other| other == *word))
    })
    .map(|artist| (artist.clone(), true))
    .ok_or(PageError::NotFound)
}

fn artist_json(id: &str, page: &YtmArtistPage) -> Value {
  let tracks = |list: &[YtmTrack]| list.iter().map(YtmTrack::to_json).collect::<Vec<_>>();
  let more = |more: &Option<YtmMore>| {
    more.as_ref().map_or(
      Value::Null,
      |more| json!({ "id": more.id, "params": more.params }),
    )
  };
  json!({
    "id": id,
    "name": page.name,
    "bio": page.bio,
    "avatar": page.avatar,
    "banner": page.banner,
    "fans": page.fans,
    "isVerified": page.fans > VERIFIED_FANS,
    "radioId": page.radio_id,
    "songsId": page.songs_id,
    "tracks": tracks(&page.tracks),
    "albums": page.albums.iter().map(|list| list.to_json()).collect::<Vec<_>>(),
    "singles": page.singles.iter().map(|list| list.to_json()).collect::<Vec<_>>(),
    "videos": tracks(&page.videos),
    "playlists": page.playlists.iter().map(|list| list.to_json()).collect::<Vec<_>>(),
    "related": page.related.iter().map(YtmArtist::to_json).collect::<Vec<_>>(),
    "albumsMore": more(&page.albums_more),
    "singlesMore": more(&page.singles_more)
  })
}

fn cached_page(core: &Core, key: &str) -> Option<Value> {
  let guard = core.caches.artist_cache.lock().ok()?;
  let (_, cached) = guard.iter().find(|(k, _)| k == key)?;
  Some(cached.clone())
}

/// Keeps the last [`CACHE_MAX_ENTRIES`] pages of artists and discographies.
fn keep_page(core: &Core, key: String, value: Value) {
  if let Ok(mut guard) = core.caches.artist_cache.lock() {
    guard.retain(|(k, _)| *k != key);
    if guard.len() >= CACHE_MAX_ENTRIES {
      guard.remove(0);
    }
    guard.push((key, value));
  }
}

async fn artist_page(core: &Core, id: &str, name: &str, hint: &str) -> Result<Value, PageError> {
  let key = if id.is_empty() {
    format!("name:{name}::{hint}").to_lowercase()
  } else {
    format!("id:{id}")
  };
  if let Some(cached) = cached_page(core, &key) {
    return Ok(cached);
  }
  let (id, sure) = if id.is_empty() {
    let (artist, sure) = find_artist(core, name, hint).await?;
    (artist.id, sure)
  } else {
    (id.to_string(), true)
  };
  let doc = ytm_browse_request(core, &id, None).await?;
  let page = ytm_items::parse_artist(&doc).ok_or(PageError::NotFound)?;
  let mut value = artist_json(&id, &page);
  value["isSure"] = Value::Bool(sure);
  let listed = !page.tracks.is_empty() || !page.albums.is_empty() || !page.singles.is_empty();
  if listed {
    keep_page(core, key, value.clone());
  }
  Ok(value)
}

/// The radio list of the artist called `name`, from their page; `None` when the name does not tell them apart.
pub(crate) async fn artist_radio(core: &Core, name: &str) -> Option<String> {
  let name = clean_name(name);
  if name.is_empty() {
    return None;
  }
  let page = artist_page(core, "", &name, "").await.ok()?;
  page["radioId"]
    .as_str()
    .filter(|id| page["isSure"] == true && ytm_items::is_radio_id(id))
    .map(str::to_string)
}

/// The page of the artist of this id; `None` when it cannot be read.
pub(crate) async fn artist_by_id(core: &Core, id: &str) -> Option<Value> {
  artist_page(core, id, "", "").await.ok()
}

/// `/api/ytm/artist`: the page of an artist, by id or by name; `brief=1`: what a search tells of them.
pub async fn artist(core: &Core, params: Params) -> CoreResult {
  let brief = field(&params, "brief") == "1";
  let id = Some(field(&params, "id"))
    .filter(|id| !brief && ytm_items::is_artist_id(id))
    .unwrap_or_default();
  let name = clean_name(params.query.get("name").map_or("", String::as_str));
  if id.is_empty() && name.is_empty() {
    return refused("Missing artist name");
  }
  let found = if brief {
    find_artist(core, &name, "").await.map(|(artist, sure)| {
      let mut value = artist.to_json();
      value["isSure"] = Value::Bool(sure);
      value
    })
  } else {
    artist_page(core, &id, &name, &field(&params, "hintTrack")).await
  };
  match found {
    Ok(mut artist) => {
      mark_cached(&mut artist, "tracks");
      mark_cached(&mut artist, "videos");
      json_response(200, &json!({ "success": true, "artist": artist }))
    }
    Err(failure) => failed(core, failure, "Artist not found"),
  }
}

/// `/api/ytm/artist/releases`: all the albums or all the singles of an artist.
pub async fn releases(core: &Core, params: Params) -> CoreResult {
  let id = field(&params, "id");
  let more = params.query.get("params").map_or("", |value| value.trim());
  if !ytm_items::is_releases_id(&id) || !ytm_items::is_search_token(more) {
    return refused("Invalid releases id");
  }
  let key = format!("releases:{id}:{more}");
  let answer = |items: Value| json_response(200, &json!({ "success": true, "items": items }));
  if let Some(items) = cached_page(core, &key) {
    return answer(items);
  }
  match ytm_browse_request(core, &id, Some(more)).await {
    Ok(doc) => {
      let items: Vec<Value> = ytm_items::parse_releases(&doc)
        .iter()
        .map(YtmItem::to_json)
        .collect();
      let listed = !items.is_empty();
      let items = Value::Array(items);
      if listed {
        keep_page(core, key, items.clone());
      }
      answer(items)
    }
    Err(failure) => failed(core, failure.into(), ""),
  }
}

// ------------------------------------------------------------------------ album

/// The next tracks of a list, `room` at most, and the token of the page that failed if one did.
async fn following_tracks(
  core: &Core,
  mut token: Option<String>,
  room: usize,
) -> (Vec<YtmTrack>, Option<String>) {
  let mut tracks = Vec::new();
  for _ in 0..MAX_FOLLOWING_PAGES {
    let Some(next) = token.take() else {
      break;
    };
    let Ok(doc) = ytm_browse_more(core, &next).await else {
      return (tracks, Some(next));
    };
    let (more, following) = ytm_items::parse_more_tracks(&doc);
    if more.is_empty() {
      break;
    }
    tracks.extend(more);
    if tracks.len() >= room {
      break;
    }
    token = following;
  }
  tracks.truncate(room);
  (tracks, None)
}

pub(super) async fn open(core: &Core, id: &str) -> Result<YtmCollection, PageError> {
  let page = ytm_items::parse_browse(&ytm_browse_request(core, id, None).await?);
  if page.tracks.is_empty() {
    return Err(PageError::NotFound);
  }
  Ok(page)
}

/// The id of the album of this title and artist.
async fn find_album(core: &Core, title: &str, artist: &str) -> Result<String, PageError> {
  if title.is_empty() {
    return Err(PageError::NotFound);
  }
  let query = if is_nobody(artist) {
    title.to_string()
  } else {
    format!("{artist} {title}")
  };
  let doc = ytm_filtered_search(core, &query, "albums").await?;
  let mut best: Option<(f64, String)> = None;
  for item in ytm_items::parse_search(&doc).items {
    if let YtmItem::Album(found) = item
      && let Some(score) = album_score(title, artist, &found.title, &found.artist)
      && best.as_ref().is_none_or(|(top, _)| score > *top)
    {
      best = Some((score, found.id));
    }
  }
  best.map(|(_, id)| id).ok_or(PageError::NotFound)
}

/// What the request asks to open.
struct Wanted {
  id: String,
  title: String,
  artist: String,
  /// Every page of the list, not only the first.
  all: bool,
}

async fn album_page(core: &Core, wanted: &Wanted) -> Result<Value, PageError> {
  let Wanted {
    id,
    title,
    artist,
    all,
  } = wanted;
  let direct = ytm_items::is_collection_id(id);
  let mut opened = None;
  if direct {
    match open(core, id).await {
      Ok(page) => opened = Some((id.clone(), page)),
      // An album may have moved: looked up by its name. A playlist has no other way in.
      Err(failure)
        if id.starts_with("VL") || matches!(failure, PageError::Failed(YtmFailure::Offline)) =>
      {
        return Err(failure);
      }
      Err(_) => {}
    }
  }
  let (id, mut page) = match opened {
    Some(opened) => opened,
    None => {
      let id = find_album(core, title, artist).await?;
      let page = open(core, &id).await?;
      (id, page)
    }
  };
  if *all {
    let room = MAX_TRACKS.saturating_sub(page.tracks.len());
    let (more, left) = following_tracks(core, page.continuation.take(), room).await;
    let last = page.tracks.last().map_or(0, |(number, _)| *number);
    page.tracks.extend((last.saturating_add(1)..).zip(more));
    page.continuation = left;
  }

  let is_album = id.starts_with("MPRE");
  let or = |found: String, asked: &str| {
    if found.is_empty() {
      asked.to_string()
    } else {
      found
    }
  };
  let title = or(page.title, title);
  let artist = or(page.artist, artist);
  let cover = page.cover;
  let tracks: Vec<Value> = page
    .tracks
    .into_iter()
    .map(|(no, mut track)| {
      if track.thumbnail.is_empty() {
        track.thumbnail.clone_from(&cover);
      }
      // The author of a playlist is not the artist of its tracks.
      if is_album {
        track.album.clone_from(&title);
        if track.artist.is_empty() {
          track.artist.clone_from(&artist);
        }
      }
      let mut value = track.to_json();
      value["no"] = json!(no);
      value["disc"] = json!(1);
      value["durationMs"] = json!(track.duration * 1000);
      value
    })
    .collect();
  Ok(json!({
    "success": true,
    "album": {
      "id": id,
      "title": title,
      "artist": artist,
      "year": page.year,
      "cover": cover,
      "trackCount": tracks.len()
    },
    "tracks": tracks,
    "continuation": page.continuation
  }))
}

/// The album of a link is known to its service but not to YouTube Music: its page keeps its name.
fn absent(wanted: &Wanted) -> CoreResult {
  json_response(
    404,
    &json!({
      "success": false,
      "notFound": true,
      "error": "This album is not on YouTube Music",
      "album": { "title": wanted.title, "artist": wanted.artist }
    }),
  )
}

/// What a link says when its service gives nothing to look for. `dead`: the service knows no such page.
fn unresolved(core: &Core, failure: LinkFailure, dead: &'static str) -> CoreResult {
  match failure {
    LinkFailure::Offline => failed(core, PageError::Failed(YtmFailure::Offline), ""),
    LinkFailure::Unknown => failed(core, PageError::NotFound, dead),
    LinkFailure::Unread => json_response(
      502,
      &json!({
        "success": false,
        "error": "The service of this link did not answer. Try again later."
      }),
    ),
  }
}

/// `/api/ytm/link-track`: the YouTube Music song of a track link of Deezer or Spotify, never another one.
pub async fn link_track(core: &Core, params: Params) -> CoreResult {
  let Some(link) = LinkedTrack::parse(&field(&params, "id")) else {
    return refused("Invalid track id");
  };
  let (title, artist, seconds) = match link_album::resolve_track(core, &link).await {
    Ok(found) => found,
    Err(failure) => return unresolved(core, failure, "This track link leads nowhere"),
  };
  match find_song_on_ytm(core, &artist, &title, seconds, 5).await {
    Ok(Some(mut track)) => {
      // A result of the backup search does not name its platform.
      track["platform"] = Value::from("youtube");
      json_response(200, &json!({ "success": true, "tracks": [track] }))
    }
    Ok(None) => json_response(
      404,
      &json!({
        "success": false,
        "notFound": true,
        "error": "Not found on YouTube Music: {title}",
        "title": title
      }),
    ),
    Err(YtmUnreachable) => failed(core, PageError::Failed(YtmFailure::Refused), ""),
  }
}

/// `/api/ytm/album`: an album or a playlist by its YouTube Music id, or an album by its title and artist. An album
/// link of Deezer or Spotify is read at its service for both, any other foreign id is never sent anywhere.
pub async fn album(core: &Core, params: Params) -> CoreResult {
  let mut wanted = Wanted {
    id: field(&params, "id"),
    title: field(&params, "title"),
    artist: field(&params, "artist"),
    all: field(&params, "all") == "1",
  };
  if wanted.id.is_empty() && wanted.title.is_empty() {
    return refused("Invalid album id");
  }
  let link = LinkedAlbum::parse(&wanted.id);
  if link.is_none() && link_album::is_foreign(&wanted.id) {
    return refused("Invalid album id");
  }
  if wanted.id.starts_with("VL") && !ytm_items::is_collection_id(&wanted.id) {
    return failed(core, PageError::NotFound, "Failed to load album");
  }
  let what = if link.is_some() || ytm_items::is_collection_id(&wanted.id) {
    wanted.id.clone()
  } else {
    format!("{}\n{}", wanted.artist, wanted.title)
  };
  let key = format!("ytm_album:{}:{what}", wanted.all);
  let mut found = match core.get_album_cache(&key) {
    Some(cached) => cached,
    None => {
      if let Some(link) = &link {
        match link_album::resolve(core, link).await {
          Ok(named) => (wanted.title, wanted.artist) = named,
          Err(failure) => return unresolved(core, failure, "This album link leads nowhere"),
        }
      }
      match album_page(core, &wanted).await {
        Ok(found) => {
          // A list cut by a failure is asked again.
          if !(wanted.all && !found["continuation"].is_null()) {
            core.set_album_cache(&key, found.clone());
          }
          found
        }
        Err(PageError::NotFound) if link.is_some() => return absent(&wanted),
        Err(failure) => return failed(core, failure, "Failed to load album"),
      }
    }
  };
  mark_cached(&mut found, "tracks");
  json_response(200, &found)
}

/// `/api/ytm/playlist`: the tracks that follow the first page of a list.
pub async fn playlist(core: &Core, params: Params) -> CoreResult {
  let token = params
    .query
    .get("continuation")
    .map_or("", |value| value.trim());
  if !ytm_items::is_search_token(token) {
    return refused("Invalid continuation token");
  }
  let (tracks, left) = following_tracks(core, Some(token.to_string()), MAX_FOLLOWING_TRACKS).await;
  let tracks: Vec<Value> = tracks
    .iter()
    .map(|track| {
      let mut value = track.to_json();
      // A row of a long album names no artist: the caller knows the one of the album.
      if track.artist.is_empty() {
        value["artist"] = json!("");
      }
      value
    })
    .collect();
  let mut body = json!({ "success": true, "tracks": tracks, "complete": left.is_none() });
  mark_cached(&mut body, "tracks");
  json_response(200, &body)
}
