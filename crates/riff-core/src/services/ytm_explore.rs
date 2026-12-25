//! Explore pages of YouTube Music, anonymous: the charts of a country, moods and genres, new albums.
//!
//! The documents are untrusted: a bounded number of entries is read, at fixed paths. Types are read from `pageType`,
//! never from a translated word.

use super::search::{YtmFailure, ytm_explore_request};
use super::ytm_items::{self, YtmArtist, YtmItem, YtmList};
use super::ytm_pages::{self, PageError, failed, mark_cached, refused};
use super::ytm_radio::{client_context_in, is_country, language_of, path};
use crate::core::Core;
use crate::reply::{CoreResult, Params, json_response};
use crate::util::now_millis;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::future::Future;

/// The charts of the world, also given to a country that has none.
const WORLD: &str = "ZZ";
const MOOD_PAGE: &str = "FEmusic_moods_and_genres_category";
const TRENDING_PREFIX: &str = "VLOLAK5uy_";

const MAX_COUNTRIES: usize = 100;
/// Entries read to find the countries: the list holds others.
const MAX_MUTATIONS: usize = 4 * MAX_COUNTRIES;
const MAX_PLAYLISTS: usize = 10;
const MAX_ARTISTS: usize = 40;
const MAX_MOODS: usize = 60;
const MAX_ROWS: usize = 20;
const MAX_ROW_ITEMS: usize = 50;
const MAX_ALBUMS: usize = 200;
const MAX_PARAMS_LEN: usize = 200;

const TTL_MS: u64 = 12 * 3600 * 1000;
/// A mood holds a few hundred playlists: some of the last pages are enough.
const CACHE_MAX_ENTRIES: usize = 16;

fn param<'a>(params: &'a Params, key: &str) -> &'a str {
  params.query.get(key).map_or("", String::as_str)
}

/// The country asked, empty when it is not a country code.
fn country(params: &Params) -> &str {
  Some(param(params, "country"))
    .filter(|code| is_country(code))
    .unwrap_or_default()
}

fn is_mood_params(params: &str) -> bool {
  !params.is_empty()
    && params.len() <= MAX_PARAMS_LEN
    && params
      .bytes()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'%' | b'=' | b'-'))
}

fn cached(core: &Core, key: &str) -> Option<Value> {
  let guard = core.caches.explore_cache.lock().ok()?;
  let (_, (at, body)) = guard.iter().find(|(known, _)| known == key)?;
  (now_millis().saturating_sub(*at) < TTL_MS).then(|| body.clone())
}

fn keep(core: &Core, key: String, body: Value) {
  if let Ok(mut guard) = core.caches.explore_cache.lock() {
    guard.retain(|(known, _)| *known != key);
    if guard.len() >= CACHE_MAX_ENTRIES {
      guard.remove(0);
    }
    guard.push((key, (now_millis(), body)));
  }
}

/// The answer kept under `key`, else that of `load`, which says whether it is worth keeping.
async fn served(
  core: &Core,
  key: String,
  load: impl Future<Output = Result<(Value, bool), PageError>>,
) -> CoreResult {
  let mut body = match cached(core, &key) {
    Some(body) => body,
    None => match load.await {
      Ok((body, whole)) => {
        if whole {
          keep(core, key, body.clone());
        }
        body
      }
      Err(failure) => return failed(core, failure, "Page not found"),
    },
  };
  mark_cached(&mut body, "tracks");
  json_response(200, &body)
}

async fn browse(core: &Core, request: Value, hl: &str, gl: &str) -> Result<Value, PageError> {
  let mut body = json!({ "context": client_context_in(hl, gl) });
  if let (Some(body), Value::Object(request)) = (body.as_object_mut(), request) {
    body.extend(request);
  }
  Ok(ytm_explore_request(core, &body).await?)
}

/// A page with nothing in it is a page that could not be read.
fn unreadable() -> PageError {
  PageError::Failed(YtmFailure::Refused)
}

fn sections(doc: &Value) -> impl Iterator<Item = &Value> {
  ytm_items::single_column(doc)
    .into_iter()
    .flatten()
    .take(MAX_ROWS)
}

fn entries(node: Option<&Value>) -> impl Iterator<Item = &Value> {
  node.and_then(Value::as_array).into_iter().flatten()
}

/// The cards of a carousel or of a grid.
fn cards_of(section: &Value) -> impl Iterator<Item = &Value> {
  let cards = path(section, &["musicCarouselShelfRenderer", "contents"])
    .or_else(|| path(section, &["gridRenderer", "items"]));
  entries(cards)
}

fn title_of(section: &Value) -> String {
  let header = path(
    section,
    &[
      "musicCarouselShelfRenderer",
      "header",
      "musicCarouselShelfBasicHeaderRenderer",
    ],
  )
  .or_else(|| path(section, &["gridRenderer", "header", "gridHeaderRenderer"]));
  ytm_items::text_of(header.and_then(|header| header.get("title")))
}

/// The album or playlist of a card.
fn list_card(card: &Value) -> Option<YtmItem> {
  ytm_items::parse_two_row(card.get("musicTwoRowItemRenderer")?, "")
}

/// The first `room` lists that `pick` takes among the cards, without the same id twice.
fn lists<'a>(
  cards: impl Iterator<Item = &'a Value>,
  room: usize,
  pick: fn(YtmItem) -> Option<YtmList>,
) -> Vec<Value> {
  let mut seen = HashSet::new();
  cards
    .filter_map(|card| pick(list_card(card)?))
    .filter(|list| seen.insert(list.id.clone()))
    .take(room)
    .map(|list| list.to_json())
    .collect()
}

fn playlist(item: YtmItem) -> Option<YtmList> {
  match item {
    YtmItem::Playlist(list) => Some(list),
    _ => None,
  }
}

fn album(item: YtmItem) -> Option<YtmList> {
  match item {
    YtmItem::Album(list) => Some(list),
    _ => None,
  }
}

// ----------------------------------------------------------------------- charts

/// The countries the page offers, and the one it shows.
fn countries(doc: &Value) -> (Vec<&str>, &str) {
  let mutations = path(doc, &["frameworkUpdates", "entityBatchUpdate", "mutations"]);
  let mut codes = Vec::new();
  let mut shown = WORLD;
  let mut seen = HashSet::new();
  for mutation in entries(mutations).take(MAX_MUTATIONS) {
    let Some(choice) = path(mutation, &["payload", "musicFormBooleanChoice"]) else {
      continue;
    };
    let Some(code) = choice
      .get("opaqueToken")
      .and_then(Value::as_str)
      .filter(|code| is_country(code))
    else {
      continue;
    };
    if choice.get("selected").and_then(Value::as_bool) == Some(true) {
      shown = code;
    }
    if codes.len() < MAX_COUNTRIES && seen.insert(code) {
      codes.push(code);
    }
  }
  (codes, shown)
}

fn artists(doc: &Value) -> Vec<Value> {
  let mut seen = HashSet::new();
  sections(doc)
    .flat_map(cards_of)
    .filter_map(|row| {
      let row = row.get("musicResponsiveListItemRenderer")?;
      match ytm_items::parse_row(row, "")? {
        YtmItem::Artist(artist) => Some(artist),
        _ => None,
      }
    })
    .filter(|artist| seen.insert(artist.id.clone()))
    .take(MAX_ARTISTS)
    .map(|artist| YtmArtist::to_json(&artist))
    .collect()
}

/// The tracks of the trending playlist, else of the first one, with their rank.
async fn chart_tracks(core: &Core, playlists: &[Value]) -> Vec<Value> {
  let trending = playlists
    .iter()
    .find(|list| {
      list["id"]
        .as_str()
        .is_some_and(|id| id.starts_with(TRENDING_PREFIX))
    })
    .or_else(|| playlists.first());
  let Some(id) = trending.and_then(|list| list["id"].as_str()) else {
    return Vec::new();
  };
  let Ok(page) = ytm_pages::open(core, id).await else {
    return Vec::new();
  };
  page
    .tracks
    .iter()
    .map(|(rank, track)| {
      let mut value = track.to_json();
      value["no"] = json!(rank);
      value
    })
    .collect()
}

async fn charts_page(core: &Core, country: &str, hl: &str) -> Result<(Value, bool), PageError> {
  let request = json!({
    "browseId": "FEmusic_charts",
    "formData": { "selectedValues": [if country.is_empty() { WORLD } else { country }] }
  });
  let gl = if country == WORLD { "" } else { country };
  let doc = browse(core, request, hl, gl).await?;
  let playlists = lists(sections(&doc).flat_map(cards_of), MAX_PLAYLISTS, playlist);
  let artists = artists(&doc);
  if playlists.is_empty() && artists.is_empty() {
    return Err(unreadable());
  }
  let (countries, shown) = countries(&doc);
  let tracks = chart_tracks(core, &playlists).await;
  let whole = !tracks.is_empty();
  let body = json!({
    "success": true,
    "country": shown,
    "countries": countries,
    "playlists": playlists,
    "artists": artists,
    "tracks": tracks
  });
  Ok((body, whole))
}

/// `/api/ytm/charts`: the charts of a country, of the world without one.
pub async fn charts(core: &Core, params: Params) -> CoreResult {
  let (country, hl) = (country(&params), param(&params, "hl"));
  let key = format!("charts|{country}|{}", language_of(hl));
  served(core, key, charts_page(core, country, hl)).await
}

// ------------------------------------------------------------------------ moods

fn mood_tile(entry: &Value) -> Option<Value> {
  let button = entry.get("musicNavigationButtonRenderer")?;
  let endpoint = path(button, &["clickCommand", "browseEndpoint"])?;
  if endpoint.get("browseId")?.as_str()? != MOOD_PAGE {
    return None;
  }
  let params = endpoint
    .get("params")?
    .as_str()
    .filter(|params| is_mood_params(params))?;
  let title = ytm_items::text_of(button.get("buttonText"));
  // ARGB, 0 when unusable.
  let color = path(button, &["solid", "leftStripeColor"])
    .and_then(Value::as_u64)
    .and_then(|color| u32::try_from(color).ok())
    .unwrap_or(0);
  (!title.is_empty()).then(|| json!({ "title": title, "params": params, "color": color }))
}

async fn moods_page(core: &Core, country: &str, hl: &str) -> Result<(Value, bool), PageError> {
  let request = json!({ "browseId": "FEmusic_moods_and_genres" });
  let doc = browse(core, request, hl, country).await?;
  let mut room = MAX_MOODS;
  let groups: Vec<Value> = sections(&doc)
    .filter_map(|section| {
      let items: Vec<Value> = cards_of(section).filter_map(mood_tile).take(room).collect();
      room -= items.len();
      (!items.is_empty()).then(|| json!({ "title": title_of(section), "items": items }))
    })
    .collect();
  if groups.is_empty() {
    return Err(unreadable());
  }
  Ok((json!({ "success": true, "groups": groups }), true))
}

/// `/api/ytm/moods`: the moods and genres, by group.
pub async fn moods(core: &Core, params: Params) -> CoreResult {
  let (country, hl) = (country(&params), param(&params, "hl"));
  let key = format!("moods|{country}|{}", language_of(hl));
  served(core, key, moods_page(core, country, hl)).await
}

async fn mood_page(
  core: &Core,
  mood: &str,
  country: &str,
  hl: &str,
) -> Result<(Value, bool), PageError> {
  let request = json!({ "browseId": MOOD_PAGE, "params": mood });
  let doc = browse(core, request, hl, country).await?;
  let rows: Vec<Value> = sections(&doc)
    .filter_map(|section| {
      let playlists = lists(cards_of(section), MAX_ROW_ITEMS, playlist);
      (!playlists.is_empty()).then(|| json!({ "title": title_of(section), "playlists": playlists }))
    })
    .collect();
  if rows.is_empty() {
    return Err(unreadable());
  }
  let title = ytm_items::text_of(path(&doc, &["header", "musicHeaderRenderer", "title"]));
  Ok((
    json!({ "success": true, "title": title, "sections": rows }),
    true,
  ))
}

/// `/api/ytm/mood`: the rows of playlists of a mood or a genre.
pub async fn mood(core: &Core, params: Params) -> CoreResult {
  let mood = param(&params, "params");
  if !is_mood_params(mood) {
    return refused("Invalid mood");
  }
  let (country, hl) = (country(&params), param(&params, "hl"));
  let key = format!("mood|{country}|{}|{mood}", language_of(hl));
  served(core, key, mood_page(core, mood, country, hl)).await
}

// ------------------------------------------------------------------- new albums

async fn albums_page(core: &Core, country: &str) -> Result<(Value, bool), PageError> {
  let request = json!({ "browseId": "FEmusic_new_releases_albums" });
  // In English: "Album", "Single" and "EP" are read as such, the app translates them.
  let doc = browse(core, request, "en", country).await?;
  let albums = lists(sections(&doc).flat_map(cards_of), MAX_ALBUMS, album);
  if albums.is_empty() {
    return Err(unreadable());
  }
  Ok((json!({ "success": true, "albums": albums }), true))
}

/// `/api/ytm/new-albums`: the albums, EPs and singles just released.
pub async fn new_albums(core: &Core, params: Params) -> CoreResult {
  let country = country(&params);
  let key = format!("new-albums|{country}");
  served(core, key, albums_page(core, country)).await
}
