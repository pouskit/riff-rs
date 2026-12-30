use super::matching::{
  MIN_MATCH_SCORE, Verdict, Wanted, best_match, first_artist_part, is_readable,
  score_imported_candidate, strip_symbols,
};
use super::playback::{downloads_dir, is_playable};
use super::search::direct_youtube_search;
use super::youtube::{Refusal, YtStream};
use super::*;
use futures_util::future::{join, join_all, select_ok};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{OnceCell, watch};

pub type InflightValue = Option<Option<YtStream>>;

const STREAM_CACHE_TTL_MS: u64 = 7_200_000;
const STREAM_CACHE_MAX: usize = 35;
// The same order as `soundcloud::ranked_transcodings`: AAC 160 in HLS, then the MP3.
const SC_AUDIO_FORMAT: &str = "hls_aac_160k/http_mp3_128/bestaudio[ext=mp3][protocol^=http][protocol!=http_dash_segments]/bestaudio[ext=m4a][protocol^=http]/bestaudio[acodec^=mp4a]/bestaudio[protocol=https]/bestaudio/18/best";
const SC_FILE_FORMAT: &str = "http_mp3_128/bestaudio[ext=mp3][protocol^=http][protocol!=http_dash_segments]/bestaudio[ext=m4a][protocol^=http]/bestaudio[acodec^=mp4a]/bestaudio[protocol=https]/bestaudio/18/best";
// Deliberate deviation from Riff (server.js:3021, `bestaudio/best`): the engine does not decode Opus, yet `bestaudio` picks
// format 251 (WebM, Opus) for YouTube. We prefer progressive m4a (AAC), without HLS or DASH, the rest last.
const YT_DLP_AUDIO_FORMAT: &str = "bestaudio[ext=m4a][protocol^=http][protocol!=http_dash_segments]/bestaudio[ext=m4a]/18/bestaudio/best";
pub const YT_EXTRACTOR_ARGS: &str = "youtube:player_client=default,ios_producer";

// ---------------------------------------------------------------------------
// Stream URL cache, ongoing resolutions, preloading
// ---------------------------------------------------------------------------

fn stream_cache_get(core: &Core, key: &str) -> Option<(u64, Value)> {
  let guard = core.caches.stream_url_cache.lock().ok()?;
  guard.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

// Signed SoundCloud URLs carry `expires` (Unix seconds): a cache entry that expires within
// less than `EXPIRY_MARGIN_MS` must no longer be served.
const EXPIRY_MARGIN_MS: u64 = 600_000;

fn expires_soon(data: &Value, now_ms: u64) -> bool {
  let Some(raw) = data.get("rawStreamUrl").and_then(Value::as_str) else {
    return false;
  };
  let Some(query) = raw.split_once('?').map(|(_, query)| query) else {
    return false;
  };
  query
    .split('&')
    .find_map(|pair| pair.strip_prefix("expires="))
    .and_then(|value| value.parse::<u64>().ok())
    .is_some_and(|secs| secs.saturating_mul(1000) < now_ms.saturating_add(EXPIRY_MARGIN_MS))
}

fn stream_cache_set(core: &Core, key: &str, data: &Value) {
  if let Ok(mut guard) = core.caches.stream_url_cache.lock() {
    guard.retain(|(k, _)| k != key);
    if guard.len() >= STREAM_CACHE_MAX {
      guard.remove(0);
    }
    guard.push((key.to_string(), (now_millis(), data.clone())));
  }
}

fn stream_cache_delete(core: &Core, key: &str) {
  if let Ok(mut guard) = core.caches.stream_url_cache.lock() {
    guard.retain(|(k, _)| k != key);
  }
}

// One resolution per key at a time: concurrent calls wait for the result of the first.
struct InflightGuard<'a> {
  core: &'a Core,
  key: String,
  tx: watch::Sender<InflightValue>,
  rx: watch::Receiver<InflightValue>,
}

impl InflightGuard<'_> {
  fn resolve(&self, stream: Option<YtStream>) {
    self.tx.send_replace(Some(stream));
  }
}

impl Drop for InflightGuard<'_> {
  fn drop(&mut self) {
    if let Ok(mut map) = self.core.playback.stream_inflight.lock()
      && map.get(&self.key).is_some_and(|r| r.same_channel(&self.rx))
    {
      map.remove(&self.key);
    }
  }
}

fn register_inflight<'a>(core: &'a Core, key: &str) -> InflightGuard<'a> {
  let (tx, rx) = watch::channel(None);
  if let Ok(mut map) = core.playback.stream_inflight.lock() {
    map.insert(key.to_string(), rx.clone());
  }
  InflightGuard {
    core,
    key: key.to_string(),
    tx,
    rx,
  }
}

// None: nothing in progress for this key. Some(None): the ongoing resolution failed.
async fn wait_inflight(core: &Core, key: &str) -> Option<Option<YtStream>> {
  let mut rx = core
    .playback
    .stream_inflight
    .lock()
    .ok()?
    .get(key)
    .cloned()?;
  let result = match rx.wait_for(|v| v.is_some()).await {
    Ok(g) => (*g).clone().flatten(),
    Err(_) => None,
  };
  Some(result)
}

fn local_track_url(base: &str, id: &str) -> String {
  format!("{base}/api/local-track?id={}", encode_uri_component(id))
}

/// yt-dlp format of a SoundCloud track. `file_first`: a shared link or a retry takes a file, not HLS segments.
fn sc_format(file_first: bool) -> &'static str {
  if file_first {
    SC_FILE_FORMAT
  } else {
    SC_AUDIO_FORMAT
  }
}

// Deliberate deviation from Riff: for a track that is not SoundCloud (YouTube, Deezer, iTunes), a SoundCloud
// `.m3u8` stream found by search is discarded so that resolution continues (yt-dlp, search). riff-rs can play
// SoundCloud HLS AAC fMP4, but does not substitute SoundCloud for a YouTube track.
fn drop_hls(url: Option<String>) -> Option<String> {
  url.filter(|u| !u.contains(".m3u8"))
}

fn proxied_url(base: &str, raw: &str) -> String {
  format!("{base}/api/audio-proxy?url={}", encode_uri_component(raw))
}

fn stream_data(base: &str, raw: &str, resolved_id: Option<&str>, loudness: Option<f64>) -> Value {
  let is_hls = raw.contains(".m3u8");
  let proxied = proxied_url(base, raw);
  let mut data = json!({
    "success": true,
    "isLocal": false,
    "streamUrl": if is_hls { raw.to_string() } else { proxied.clone() },
    "rawStreamUrl": raw,
    "proxyUrl": proxied,
    "isHls": is_hls
  });
  if let Some(obj) = data.as_object_mut() {
    if let Some(id) = resolved_id {
      obj.insert("resolvedId".to_string(), json!(id));
    }
    if let Some(lkfs) = loudness {
      obj.insert("loudness".to_string(), json!(lkfs));
    }
  }
  data
}

/// The two qualities, as they enter the cache keys and reach YouTube: any other value, from an older version or
/// absent, is the best.
fn quality_key(quality: &str) -> &'static str {
  if quality == "low" { "low" } else { "high" }
}

/// Quality of the last playback asked for, `high` before any.
pub fn last_quality(core: &Core) -> &'static str {
  if core.playback.low_quality.load(Ordering::Relaxed) {
    "low"
  } else {
    "high"
  }
}

// Preloading: resolves the stream URL (without yt-dlp) so that the play click is instant.
pub async fn prefetch_track(
  core: &Core,
  track_url: &str,
  track_id: &str,
  platform: &str,
  quality: &str,
) {
  let quality = quality_key(quality);
  let track_url = soundcloud::normalize_soundcloud_url(track_url);
  let mut clean_id = clean_track_id(track_id);
  if clean_id.is_empty()
    && let Some((_, after)) = track_url.split_once("v=")
  {
    clean_id = clean_track_id(after.split('&').next().unwrap_or(""));
  }
  let key_src = if clean_id.is_empty() {
    track_url.as_str()
  } else {
    clean_id.as_str()
  };
  if key_src.is_empty() {
    return;
  }
  let cache_key = format!("{}_{quality}", key_src.to_lowercase());
  {
    let Ok(mut set) = core.playback.prefetching.lock() else {
      return;
    };
    if set.len() > 2 || set.contains(&cache_key) {
      return;
    }
    let in_flight = core
      .playback
      .stream_inflight
      .lock()
      .map(|m| m.contains_key(&cache_key))
      .unwrap_or(true);
    if in_flight || stream_cache_get(core, &cache_key).is_some() {
      return;
    }
    set.insert(cache_key.clone());
  }
  let guard = register_inflight(core, &cache_key);
  let stream = if platform == "soundcloud" || track_url.contains("soundcloud.com") {
    let src = soundcloud::sc_stream_source(&track_url, &clean_id);
    let verdict = Verdict::default();
    soundcloud::fetch_direct_sc_stream(core, src, "", Wanted::default(), &verdict, false)
      .await
      .map(YtStream::from)
  } else if !clean_id.is_empty() && !youtube::extract_yt_id_from_any(&clean_id).is_empty() {
    youtube::fetch_direct_yt_stream(core, &clean_id, quality)
      .await
      .ok()
  } else {
    None
  };
  if let Some(found) = &stream {
    let data = stream_data(core.local_base_url(), &found.url, None, found.loudness);
    stream_cache_set(core, &cache_key, &data);
    if !clean_id.is_empty() {
      stream_cache_set(core, &format!("{clean_id}_{quality}"), &data);
    }
  }
  guard.resolve(stream);
  drop(guard);
  if let Ok(mut set) = core.playback.prefetching.lock() {
    set.remove(&cache_key);
  }
}

// ---------------------------------------------------------------------------
// Local files: metadata and downloads folder
// ---------------------------------------------------------------------------

/// Artist or title part of a file name, in UTF-16 units: `artist - title.flac` stays under the 255 of Windows.
const MAX_NAME_UNITS: usize = 120;

/// `s` without what Windows refuses in a file name, at full length.
fn clean_filename(s: &str) -> String {
  let base = if s.is_empty() { "track" } else { s };
  let cleaned: String = base
    .chars()
    .filter(|c| !"<>:\"/\\|?*".contains(*c) && (c.is_whitespace() || !c.is_control()))
    .collect();
  cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn sanitize_filename(s: &str) -> String {
  let name = clean_filename(s);
  let mut units = 0;
  let cut: String = name
    .chars()
    .take_while(|c| {
      units += c.len_utf16();
      units <= MAX_NAME_UNITS
    })
    .collect();
  cut.trim_end().to_string()
}

/// `Artist - Title` of a downloaded file. `clean`: `sanitize_filename`, or `clean_filename` before 1.1.
fn download_stem(clean: fn(&str) -> String, artist: &str, title: &str) -> String {
  let artist = if artist.is_empty() {
    "unknown artist"
  } else {
    artist
  };
  let title = if title.is_empty() { "untitled" } else { title };
  format!("{} - {}", clean(artist), clean(title))
}

/// Name of the file a download writes (numbered if taken), then the one a version before 1.1 gave it.
pub(super) fn download_names(artist: &str, title: &str, ext: &str) -> [String; 2] {
  [sanitize_filename, clean_filename]
    .map(|clean| format!("{}.{ext}", download_stem(clean, artist, title)))
}

fn find_cached_file_by_meta(core: &Core, title: &str, artist: &str) -> Option<PathBuf> {
  if title.is_empty() {
    return None;
  }
  let target_title = title.to_lowercase().trim().to_string();
  let target_artist = artist.to_lowercase().trim().to_string();
  let index = core.library.track_metadata_index.lock().ok()?;
  for (cid, meta) in index.iter() {
    let m_title = meta.get("title").and_then(Value::as_str).unwrap_or("");
    if m_title.is_empty() || m_title.to_lowercase().trim() != target_title {
      continue;
    }
    let m_artist = meta.get("artist").and_then(Value::as_str).unwrap_or("");
    let m_artist_l = m_artist.to_lowercase().trim().to_string();
    if artist.is_empty()
      || m_artist.is_empty()
      || m_artist_l == target_artist
      || m_artist_l.contains(&target_artist)
    {
      for ext in [".opus", ".webm", ".m4a", ".mp3"] {
        let fp = paths::tracks_dir().join(format!("{cid}{ext}"));
        if fp.exists() {
          return Some(fp);
        }
      }
    }
  }
  None
}

/// Longest wait for the downloads folder: a network drive that does not answer holds a reading for some 20 s on
/// Windows, and the track is then played online.
const DOWNLOADS_WAIT: Duration = Duration::from_secs(1);

static DOWNLOADS_INDEX: Mutex<(u64, Option<HashMap<String, String>>)> = Mutex::new((0, None));

// A download or an encoding just added a file: the index is rebuilt at the next search.
pub fn invalidate_downloads_index() {
  if let Ok(mut g) = DOWNLOADS_INDEX.lock() {
    *g = (0, None);
  }
}

fn find_downloaded_file(title: &str, artist: &str) -> Option<String> {
  if title.is_empty() && artist.is_empty() {
    return None;
  }
  let mut guard = DOWNLOADS_INDEX.lock().ok()?;
  if guard.1.is_none() || now_millis().saturating_sub(guard.0) > 15_000 {
    *guard = (now_millis(), Some(index_downloads(&downloads_dir())));
  }
  downloaded_name(guard.1.as_ref()?, title, artist)
}

fn index_downloads(dir: &Path) -> HashMap<String, String> {
  let mut map = HashMap::new();
  for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
    if !entry.file_type().is_ok_and(|t| t.is_file()) {
      continue;
    }
    let name = entry.file_name().to_string_lossy().into_owned();
    let p = Path::new(&name);
    if !is_playable(p) {
      continue;
    }
    let stem = p
      .file_stem()
      .and_then(|s| s.to_str())
      .unwrap_or("")
      .to_lowercase();
    if !stem.is_empty() {
      map.insert(stem, name);
    }
  }
  map
}

fn downloaded_name(index: &HashMap<String, String>, title: &str, artist: &str) -> Option<String> {
  let key = |clean| download_stem(clean, artist, title).to_lowercase();
  // Names were not cut before 1.1.
  index
    .get(&key(sanitize_filename))
    .or_else(|| index.get(&key(clean_filename)))
    .cloned()
}

fn make_clean_search_query(artist: &str, title: &str) -> String {
  static RE_TOPIC: OnceLock<Regex> = OnceLock::new();
  static RE_VEVO: OnceLock<Regex> = OnceLock::new();
  static RE_FEAT: OnceLock<Regex> = OnceLock::new();
  static RE_NOISE: OnceLock<Regex> = OnceLock::new();
  let re_topic = RE_TOPIC.get_or_init(|| Regex::new(r"(?i)\s*-\s*Topic$").expect("regex"));
  let re_vevo = RE_VEVO.get_or_init(|| Regex::new(r"(?i)\bVEVO$").expect("regex"));
  let re_feat = RE_FEAT.get_or_init(|| {
    Regex::new(r"(?i)\s*[(\[]\s*(?:feat\.?|ft\.?|prod\.?|featuring)[^)]*[)\]]").expect("regex")
  });
  let re_noise = RE_NOISE.get_or_init(|| {
    Regex::new(r"(?i)\s*[(\[]\s*(?:official\s*(?:music\s*)?(?:video|audio|lyric\s*video|visualizer)|lyrics?\s*video|lyrics?|visualizer|hd|hq|4k|mv|clip)\s*[)\]]")
      .expect("regex")
  });
  let a = re_topic.replace(artist, "");
  let a = re_vevo.replace(&a, "");
  let clean_a = strip_symbols(&first_artist_part(&a));
  let t = re_feat.replace_all(title, "");
  let t = re_noise.replace_all(&t, "");
  let clean_t = strip_symbols(&t);
  format!("{clean_a} {clean_t}").trim().to_string()
}

// ---------------------------------------------------------------------------
// /api/stream-info
// ---------------------------------------------------------------------------

struct StreamReq {
  track_url: String,
  track_id: String,
  platform: String,
  title: String,
  artist: String,
  duration: f64,
  for_share: bool,
  force_yt_dlp: bool,
  fresh: bool,
  quality: String,
  query_q: String,
}

fn first_http_lines(raw: &str) -> Vec<String> {
  raw
    .trim()
    .lines()
    .map(|l| l.trim().to_string())
    .filter(|l| l.starts_with("http"))
    .collect()
}

// Like `first_http_lines`, without `.m3u8` streams: a YouTube track does not switch to an HLS.
fn non_hls_http_lines(raw: &str) -> Vec<String> {
  let mut lines = first_http_lines(raw);
  lines.retain(|l| !l.contains(".m3u8"));
  lines
}

// yt-dlp clients tried in order for the `forceYtDlp` retry. `ios_producer` plays the videos "made for kids" too
// (measured on 2026-12-23). Measured on 2026-11-16: `tv_simply` returns a URL that answers 206 to open ranges,
// `web_embedded` too but not always; the default client (`TVHTML5`) answers 403. Volatile: the
// `youtube::accept_stream_url` probe decides, this order only sets the attempts.
const YT_DLP_PLAYER_CLIENTS: [Option<&str>; 4] = [
  Some("ios_producer"),
  Some("tv_simply"),
  Some("web_embedded"),
  None,
];
// Total budget of the attempts, under the 20 s timeout of `stream_info`. A yt-dlp attempt lasts about 4 s.
const YT_DLP_BUDGET_MS: u64 = 17_000;
const YT_DLP_ATTEMPT_MAX_MS: u64 = 15_000;
const YT_DLP_ATTEMPT_MIN_MS: u64 = 3_000;

fn yt_dlp_stream_args(v_url: &str, player_client: Option<&str>) -> Vec<String> {
  let mut args = args_of(&[
    "--no-config",
    "-g",
    "--no-warnings",
    "--no-playlist",
    "--socket-timeout",
    "10",
    "--retries",
    "2",
  ]);
  if let Some(client) = player_client {
    args.push("--extractor-args".to_string());
    args.push(format!("youtube:player_client={client}"));
  }
  args.extend(args_of(&["-f", YT_DLP_AUDIO_FORMAT, "--", v_url]));
  args
}

fn yt_dlp_stream_attempts(v_url: &str) -> Vec<Vec<String>> {
  YT_DLP_PLAYER_CLIENTS
    .iter()
    .map(|client| yt_dlp_stream_args(v_url, *client))
    .collect()
}

// Title, channel and duration of a yt-dlp search result, as one JSON line: a title cannot add lines to the output.
const YT_DLP_META_PRINT: &str = "%(.{title,channel,uploader,duration})j";

// The metadata line apart from the other lines; `NA` is what yt-dlp prints for a missing field.
fn split_search_output(raw: &str) -> (Option<Value>, Vec<&str>) {
  let mut meta = None;
  let mut lines = Vec::new();
  for line in raw.lines().map(str::trim) {
    if line.starts_with('{') {
      meta = meta.or_else(|| serde_json::from_str::<Value>(line).ok());
    } else if !line.is_empty() && line != "NA" {
      lines.push(line);
    }
  }
  (meta, lines)
}

// A result whose title is unknown cannot be checked: refused when a title is wanted.
fn accept_search_result(meta: Option<&Value>, wanted: Wanted, verdict: &Verdict) -> bool {
  if !wanted.is_known() {
    verdict.accept();
    return true;
  }
  let field = |k: &str| {
    meta
      .and_then(|m| m.get(k))
      .and_then(Value::as_str)
      .filter(|s| !s.is_empty() && *s != "NA")
  };
  let Some(title) = field("title") else {
    return false;
  };
  verdict.answer();
  let candidate = json!({
    "title": title,
    // Not empty: an empty artist would match every artist.
    "artist": strip_youtube_topic(
      field("channel").or_else(|| field("uploader")).unwrap_or("unknown artist"),
    ),
    "duration": meta.and_then(|m| m.get("duration")),
  });
  let ok = wanted.accepts(std::slice::from_ref(&candidate));
  if ok {
    verdict.accept();
  }
  ok
}

fn yt_dlp_search_args(target: &str) -> Vec<String> {
  args_of(&[
    "--no-config",
    "-g",
    "--print",
    YT_DLP_META_PRINT,
    "--no-warnings",
    "--no-playlist",
    "--socket-timeout",
    "8",
    "--retries",
    "1",
    "--extractor-args",
    YT_EXTRACTOR_ARGS,
    "-f",
    YT_DLP_AUDIO_FORMAT,
    "--",
    target,
  ])
}

fn yt_dlp_share_args(target: &str) -> Vec<String> {
  args_of(&[
    "--no-config",
    "--no-warnings",
    "--no-playlist",
    "--extractor-args",
    YT_EXTRACTOR_ARGS,
    "--print",
    YT_DLP_META_PRINT,
    "--print",
    "%(webpage_url)s\n%(url)s",
    "-f",
    "bestaudio[ext=m4a]/bestaudio",
    "--",
    target,
  ])
}

fn yt_dlp_page_args(target: &str) -> Vec<String> {
  args_of(&[
    "--no-config",
    "--no-warnings",
    "--no-playlist",
    "--extractor-args",
    YT_EXTRACTOR_ARGS,
    "--print",
    YT_DLP_META_PRINT,
    "--print",
    "%(webpage_url)s",
    "--",
    target,
  ])
}

/// Page of the first result of a yt-dlp search (`ytsearch1:`, `scsearch1:`), if it is the wanted track.
pub(super) async fn search_page(
  core: &Core,
  target: &str,
  wanted: Wanted<'_>,
  verdict: &Verdict,
) -> Option<String> {
  let raw = ytdlp::execute_yt_dlp(core, &yt_dlp_page_args(target), 20_000, false)
    .await
    .ok()?;
  let (meta, lines) = split_search_output(&raw);
  let page = lines.into_iter().find(|line| line.starts_with("http"))?;
  accept_search_result(meta.as_ref(), wanted, verdict).then(|| page.to_string())
}

/// YouTube page of a track known by its name only.
pub(super) async fn find_video(
  core: &Core,
  wanted: Wanted<'_>,
  verdict: &Verdict,
) -> Option<String> {
  if !wanted.is_known() {
    return None;
  }
  let query = make_clean_search_query(wanted.artist, wanted.title);
  let (ytm, yt) = join(
    search::ytmusic_search(core, &query, 3500, 0, false),
    direct_youtube_search(&core.net.http_client, &query, false, 12),
  )
  .await;
  let candidates: Vec<Value> = ytm.into_iter().chain(yt).collect();
  if !candidates.iter().any(is_readable) {
    let target = format!(
      "ytsearch1:{} {} official audio",
      wanted.artist, wanted.title
    );
    return search_page(core, &target, wanted, verdict).await;
  }
  verdict.answer();
  let id = best_match(wanted.title, wanted.artist, wanted.duration, &candidates)?
    .get("id")
    .and_then(Value::as_str)
    .filter(|id| !id.is_empty())?;
  verdict.accept();
  Some(format!("https://www.youtube.com/watch?v={id}"))
}

/// yt-dlp message for a video kept for signed-in users: age, account.
fn needs_yt_auth(msg: &str) -> bool {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(r"(?i)confirm your age|Sign in to confirm|age-restricted|LOGIN_REQUIRED")
      .expect("regex")
  });
  re.is_match(msg)
}

/// What a yt-dlp message says of the refusal, if it is one.
pub(super) fn yt_dlp_refusal(msg: &str) -> Option<Refusal> {
  // First: "Sign in to confirm you're not a bot" is not about an account.
  if ytdlp::is_bot_refusal(msg) {
    Some(Refusal::Refused)
  } else if needs_yt_auth(msg) {
    Some(Refusal::SignedIn)
  } else if is_gone(msg) {
    Some(Refusal::Gone)
  } else {
    None
  }
}

/// yt-dlp message for a video that will not come back: removed, private, blocked in this country.
fn is_gone(msg: &str) -> bool {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| {
    Regex::new(r"(?i)video (?:is )?(?:unavailable|not available)|has been removed|private video|video is private|account .*terminated")
      .expect("regex")
  });
  re.is_match(msg)
}

fn args_of(list: &[&str]) -> Vec<String> {
  list.iter().map(|s| s.to_string()).collect()
}

// State shared by the concurrent resolutions of a same request.
struct Resolver<'a> {
  core: &'a Core,
  quality: &'a str,
  force_yt_dlp: bool,
  audio_format: &'a str,
  q: &'a str,
  search_q: &'a str,
  wanted: Wanted<'a>,
  verdict: Verdict,
  /// Requested YouTube video, empty when the track is known by its name.
  video_id: &'a str,
  /// YouTube refuses this connection: nothing else is asked to it.
  refused: AtomicBool,
  signed_in: AtomicBool,
  /// YouTube no longer has the requested video.
  gone: AtomicBool,
  network: AtomicBool,
  /// A shared link or a retry after a failure: SoundCloud gives its MP3 first.
  file_first: bool,
  /// The SoundCloud search by name, once for each order of the streams: AAC first, MP3 first.
  sc_found: [OnceCell<Option<String>>; 2],
  failed_ids: Mutex<HashSet<String>>,
}

impl Resolver<'_> {
  fn sc_query(&self) -> &str {
    if self.q.is_empty() {
      self.search_q
    } else {
      self.q
    }
  }

  /// `keep_hls`: the requested track is SoundCloud, whose stream may be HLS; otherwise an HLS found by search
  /// is discarded, so the MP3 is asked first.
  async fn sc_search_stream(&self, keep_hls: bool) -> Option<String> {
    let file_first = !keep_hls || self.file_first;
    let search = || {
      soundcloud::fetch_direct_sc_stream(
        self.core,
        "",
        self.sc_query(),
        self.wanted,
        &self.verdict,
        file_first,
      )
    };
    let url = self.sc_found[usize::from(file_first)]
      .get_or_init(search)
      .await
      .clone();
    if keep_hls { url } else { drop_hls(url) }
  }

  fn refused(&self) -> bool {
    self.refused.load(Ordering::Relaxed)
  }

  /// YouTube did not answer on any address family: yt-dlp would only retry until the deadline.
  fn unreachable(&self) -> bool {
    self.network.load(Ordering::Relaxed)
  }

  /// Keeps why `vid` could not be played. A candidate of the search says nothing of the requested video.
  fn note(&self, vid: &str, refusal: Refusal) {
    let requested = self.video_id.is_empty() || self.video_id == vid;
    let flag = match refusal {
      Refusal::Refused => &self.refused,
      Refusal::SignedIn if requested => &self.signed_in,
      Refusal::Gone if requested => &self.gone,
      Refusal::Network => &self.network,
      _ => return,
    };
    flag.store(true, Ordering::Relaxed);
  }

  /// `kind` of the failed response.
  fn failure_kind(&self) -> Option<&'static str> {
    let set = |flag: &AtomicBool| flag.load(Ordering::Relaxed);
    if self.refused() {
      Some("refused")
    } else if set(&self.signed_in) {
      Some("signedIn")
    } else if set(&self.gone) {
      Some("gone")
    } else if self.verdict.not_found() {
      Some("notFound")
    } else {
      set(&self.network).then_some("network")
    }
  }

  async fn yt_dlp_stream(&self, cand_id: &str) -> Option<String> {
    let vid = youtube::extract_yt_id_from_any(cand_id);
    if vid.is_empty() {
      return None;
    }
    let v_url = format!("https://www.youtube.com/watch?v={vid}");
    let started = std::time::Instant::now();
    for args in yt_dlp_stream_attempts(&v_url) {
      if self.core.net.proxy_trouble().is_some() {
        break;
      }
      let left = YT_DLP_BUDGET_MS.saturating_sub(started.elapsed().as_millis() as u64);
      if left < YT_DLP_ATTEMPT_MIN_MS {
        break;
      }
      match ytdlp::execute_yt_dlp(self.core, &args, left.min(YT_DLP_ATTEMPT_MAX_MS), true).await {
        Ok(raw) => {
          if let Some(url) = non_hls_http_lines(&raw).into_iter().next()
            && youtube::accept_stream_url(self.core, &url, "yt-dlp").await
          {
            return Some(url);
          }
        }
        Err(msg) => {
          if let Some(refusal) = yt_dlp_refusal(&msg) {
            self.note(&vid, refusal);
            break;
          }
        }
      }
    }
    None
  }

  async fn yt_candidate_stream(&self, cand_id: &str) -> Option<YtStream> {
    let vid = youtube::extract_yt_id_from_any(cand_id);
    if vid.is_empty() {
      return None;
    }
    // yt-dlp would get the same answer about this video.
    let mut hopeless = false;
    if !self.force_yt_dlp && !self.refused() {
      match youtube::fetch_direct_yt_stream(self.core, &vid, self.quality).await {
        Ok(s) => return Some(s),
        Err(refusal) => {
          self.note(&vid, refusal);
          hopeless = matches!(
            refusal,
            Refusal::SignedIn | Refusal::Gone | Refusal::Network
          );
        }
      }
    }
    if !self.sc_query().is_empty()
      && let Some(s) = self.sc_search_stream(false).await
    {
      return Some(s.into());
    }
    if hopeless || self.refused() {
      return None;
    }
    self.yt_dlp_stream(cand_id).await.map(YtStream::from)
  }

  async fn sc_candidate_stream(&self, cand_url: &str, cand_id: &str) -> Option<String> {
    let src = soundcloud::sc_stream_source(cand_url, cand_id);
    if !src.is_empty() {
      self.verdict.accept();
    }
    let direct = soundcloud::fetch_direct_sc_stream(
      self.core,
      src,
      "",
      Wanted::default(),
      &self.verdict,
      self.file_first,
    );
    if let Some(s) = direct.await {
      return Some(s);
    }
    if self.core.net.proxy_trouble().is_some() {
      return None;
    }
    let target = ytdlp::allowed_target(&self.core.net.http_client, cand_url)?;
    let args = args_of(&[
      "--no-config",
      "-g",
      "--no-warnings",
      "--no-playlist",
      "--socket-timeout",
      "8",
      "--retries",
      "1",
      "-f",
      self.audio_format,
      "--",
      &target,
    ]);
    let raw = ytdlp::execute_yt_dlp(self.core, &args, 10_000, false)
      .await
      .ok()?;
    first_http_lines(&raw).into_iter().find(|l| {
      let low = l.to_lowercase();
      !(low.contains("preview") || low.contains("drm") || low.contains("cf-preview-media"))
    })
  }

  // YouTube Music + YouTube search, ranks the candidates and resolves the best in parallel.
  async fn search_candidates_stream(
    &self,
    title: &str,
    artist: &str,
    duration: f64,
  ) -> Result<(YtStream, Option<String>), ()> {
    let (ytm, yt) = join(
      search::ytmusic_search(self.core, self.search_q, 3500, 0, false),
      direct_youtube_search(&self.core.net.http_client, self.search_q, false, 12),
    )
    .await;
    let mut seen: HashSet<String> = HashSet::new();
    let mut candidates: Vec<Value> = Vec::new();
    for cand in ytm.into_iter().chain(yt) {
      let Some(id) = cand
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
      else {
        continue;
      };
      let failed = self
        .failed_ids
        .lock()
        .map(|f| f.contains(&id))
        .unwrap_or(false);
      if !failed && seen.insert(id) {
        candidates.push(cand);
      }
    }
    if candidates.iter().any(is_readable) {
      self.verdict.answer();
    }
    let target_title = if title.is_empty() {
      self.search_q
    } else {
      title
    };
    let mut ranked: Vec<(f64, Value)> = candidates
      .into_iter()
      .map(|c| {
        (
          score_imported_candidate(target_title, artist, duration, &c),
          c,
        )
      })
      .collect();
    if self.wanted.is_known() {
      ranked.retain(|(score, _)| *score >= MIN_MATCH_SCORE);
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    ranked.truncate(3);
    if ranked.is_empty() {
      return Err(());
    }
    self.verdict.accept();
    let ids: Vec<String> = ranked
      .iter()
      .map(|(_, c)| {
        c.get("id")
          .and_then(Value::as_str)
          .unwrap_or("")
          .to_string()
      })
      .collect();
    if let Ok(mut failed) = self.failed_ids.lock() {
      failed.extend(ids.iter().cloned());
    }
    let results = join_all(ids.iter().map(|id| async move {
      self
        .yt_candidate_stream(id)
        .await
        .map(|stream| (stream, Some(id.clone())))
    }))
    .await;
    results.into_iter().flatten().next().ok_or(())
  }
}

pub async fn stream_info(core: &Arc<Core>, params: Params) -> CoreResult {
  let query = &params.query;
  let get = |k: &str| query.get(k).map(String::as_str).unwrap_or("").to_string();
  let timeout_sec = get("timeout")
    .trim()
    .parse::<i64>()
    .ok()
    .map(|n| n.clamp(5, 30))
    .unwrap_or(20) as u64;
  let req = StreamReq {
    track_url: clean_url(&get("url")),
    track_id: get("id"),
    platform: if get("platform").is_empty() {
      "ytmusic".to_string()
    } else {
      get("platform")
    },
    title: get("title"),
    artist: get("artist"),
    duration: get("duration")
      .trim()
      .parse::<f64>()
      .ok()
      .filter(|d| d.is_finite())
      .unwrap_or(0.0),
    for_share: get("forShare") == "1",
    force_yt_dlp: get("forceYtDlp") == "1",
    fresh: get("fresh") == "1",
    quality: quality_key(&get("quality")).to_string(),
    query_q: get("q").trim().to_string(),
  };
  match tokio::time::timeout(
    Duration::from_secs(timeout_sec),
    resolve_stream_info(core, req),
  )
  .await
  {
    Ok(resp) => resp,
    // The dropped future kills the running yt-dlp processes (kill_on_drop).
    Err(_) => {
      let error = core
        .net
        .proxy_trouble()
        .unwrap_or("Stream resolution timed out");
      json_response(504, &json!({ "success": false, "error": error }))
    }
  }
}

async fn resolve_stream_info(core: &Core, req: StreamReq) -> CoreResult {
  let base = core.local_base_url();
  let StreamReq {
    mut track_url,
    track_id,
    platform,
    mut title,
    artist,
    duration,
    for_share,
    force_yt_dlp,
    fresh,
    quality,
    query_q,
  } = req;
  core
    .playback
    .low_quality
    .store(quality == "low", Ordering::Relaxed);
  let artist = strip_youtube_topic(&artist);
  // Before a title is guessed from the address: a guess is not a title to check results against.
  let wanted_title = title.clone();
  track_url = soundcloud::normalize_soundcloud_url(&track_url);

  let mut clean_id = clean_track_id(&track_id);
  if clean_id.is_empty()
    && let Some((_, after)) = track_url.split_once("v=")
  {
    clean_id = clean_track_id(after.split('&').next().unwrap_or(""));
  }
  let is_real_yt_id = !youtube::extract_yt_id_from_any(&clean_id).is_empty();
  static RE_SYNTH: OnceLock<Regex> = OnceLock::new();
  let re_synth = RE_SYNTH.get_or_init(|| Regex::new(r"(?i)cand_|dz_|it_|sp_|ym_").expect("regex"));
  if !is_real_yt_id && !track_url.is_empty() && re_synth.is_match(&track_url) {
    track_url.clear();
  }

  let is_sc = platform == "soundcloud" || track_url.contains("soundcloud.com");
  if is_sc && title.is_empty() && artist.is_empty() && !track_url.is_empty() {
    static RE_SLUG: OnceLock<Regex> = OnceLock::new();
    static RE_SEP: OnceLock<Regex> = OnceLock::new();
    let re_slug =
      RE_SLUG.get_or_init(|| Regex::new(r"soundcloud\.com/[^/]+/([^/?#]+)").expect("regex"));
    let re_sep = RE_SEP.get_or_init(|| Regex::new(r"[-_]+").expect("regex"));
    if let Some(c) = re_slug.captures(&track_url)
      && &c[1] != "sets"
    {
      title = re_sep.replace_all(&c[1], " ").trim().to_string();
    }
  }

  let mut cached_file = if clean_id.is_empty() {
    None
  } else {
    find_cached_file(&clean_id)
  };
  if cached_file.is_none()
    && (!title.is_empty() || !artist.is_empty())
    && find_cached_file_by_meta(core, &title, &artist).is_some()
  {
    let id = if clean_id.is_empty() {
      clean_track_id(&title)
    } else {
      clean_id.clone()
    };
    return json_response(
      200,
      &json!({ "success": true, "isLocal": true, "streamUrl": local_track_url(base, &id) }),
    );
  }
  let downloaded_name = {
    let (title, artist) = (title.clone(), artist.clone());
    super::download::read_within(DOWNLOADS_WAIT, move || {
      find_downloaded_file(&title, &artist)
    })
    .await
  };

  if !for_share && let Some(file) = cached_file.take() {
    let stem = file
      .file_stem()
      .and_then(|s| s.to_str())
      .unwrap_or("")
      .to_string();
    let id = if stem.is_empty() {
      clean_id.clone()
    } else {
      stem
    };
    return json_response(
      200,
      &json!({ "success": true, "isLocal": true, "streamUrl": local_track_url(base, &id) }),
    );
  }
  if !for_share && let Some(name) = downloaded_name {
    return json_response(
      200,
      &json!({
        "success": true,
        "isLocal": true,
        "isDownload": true,
        "streamUrl": format!("{base}/api/downloaded-track?name={}", encode_uri_component(&name))
      }),
    );
  }

  let clean_artist = artist.to_lowercase().trim().to_string();
  let clean_title = title.to_lowercase().trim().to_string();
  // Not for a given video: two versions of a song have the same names.
  let meta_key = (!is_real_yt_id && !clean_artist.is_empty() && !clean_title.is_empty())
    .then(|| format!("{clean_artist}::{clean_title}_{quality}"));
  let key_src = [clean_id.as_str(), track_url.as_str(), query_q.as_str()]
    .into_iter()
    .find(|s| !s.is_empty())
    .map(str::to_string)
    .unwrap_or_else(|| format!("{artist}_{title}"));
  let cache_key = format!("{}_{quality}", key_src.to_lowercase());
  let id_key = (!clean_id.is_empty()).then(|| format!("{clean_id}_{quality}"));

  // Deliberate deviation from Riff: `fresh` clears the cache and does not wait for an ongoing resolution (its URL may be the dead one), like `forceYtDlp`, but keeps direct resolution first.
  let uncached = force_yt_dlp || fresh;
  if uncached {
    stream_cache_delete(core, &cache_key);
    if let Some(k) = &id_key {
      stream_cache_delete(core, k);
    }
    if let Some(k) = &meta_key {
      stream_cache_delete(core, k);
    }
  } else if !for_share {
    let hit = [Some(&cache_key), id_key.as_ref(), meta_key.as_ref()]
      .into_iter()
      .flatten()
      .find_map(|k| stream_cache_get(core, k));
    if let Some((ts, data)) = hit
      && now_millis().saturating_sub(ts) < STREAM_CACHE_TTL_MS
      && !expires_soon(&data, now_millis())
    {
      return json_response(200, &data);
    }
  }

  if !uncached && let Some(Some(found)) = wait_inflight(core, &cache_key).await {
    return json_response(200, &stream_data(base, &found.url, None, found.loudness));
  }

  if platform == "youtube"
    && !track_url.starts_with("http")
    && !clean_id.is_empty()
    && is_real_yt_id
  {
    track_url = format!("https://www.youtube.com/watch?v={clean_id}");
  }

  let guard = register_inflight(core, &cache_key);
  let is_yt = platform == "youtube"
    || platform == "ytmusic"
    || track_url.contains("youtube.com")
    || track_url.contains("youtu.be");
  let file_first = for_share || force_yt_dlp;
  let audio_format = if for_share || is_sc {
    sc_format(file_first)
  } else {
    match quality.as_str() {
      "low" => "wa[ext=m4a]/ba[ext=m4a]/18/b/best",
      _ => "ba[ext=m4a]/ba[ext=webm]/ba/18/b/best",
    }
  };
  let artist_prefix = if artist.is_empty() {
    String::new()
  } else {
    format!("{artist} - ")
  };
  let q = {
    let joined = format!("{artist_prefix}{title}").trim().to_string();
    if joined.is_empty() {
      query_q.clone()
    } else {
      joined
    }
  };
  let search_q = {
    let cleaned = make_clean_search_query(&artist, &title);
    if cleaned.is_empty() {
      q.clone()
    } else {
      cleaned
    }
  };
  let resolver = Resolver {
    core,
    quality: &quality,
    force_yt_dlp,
    audio_format,
    q: &q,
    search_q: &search_q,
    wanted: Wanted {
      title: &wanted_title,
      artist: &artist,
      duration,
    },
    verdict: Verdict::default(),
    video_id: if is_real_yt_id { &clean_id } else { "" },
    refused: AtomicBool::new(false),
    signed_in: AtomicBool::new(false),
    gone: AtomicBool::new(false),
    network: AtomicBool::new(false),
    file_first,
    sc_found: Default::default(),
    failed_ids: Mutex::new(HashSet::new()),
  };

  // Success response: caches, releases the waiting calls.
  let respond = |found: &YtStream, resolved_id: Option<&str>| -> CoreResult {
    let url = found.url.as_str();
    guard.resolve(Some(found.clone()));
    let final_id = resolved_id
      .map(str::to_string)
      .filter(|s| !s.is_empty())
      .unwrap_or_else(|| clean_id.clone());
    if for_share {
      let share_web_url = if final_id.is_empty() {
        track_url.clone()
      } else {
        format!("https://www.youtube.com/watch?v={final_id}")
      };
      return json_response(
        200,
        &json!({ "success": true, "streamUrl": url, "shareWebUrl": share_web_url }),
      );
    }
    let data = stream_data(base, url, resolved_id, found.loudness);
    stream_cache_set(core, &cache_key, &data);
    if !final_id.is_empty() && final_id != cache_key {
      stream_cache_set(core, &format!("{final_id}_{quality}"), &data);
    }
    if let Some(k) = &meta_key {
      stream_cache_set(core, k, &data);
    }
    json_response(200, &data)
  };

  if is_sc {
    if let Some(s) = resolver.sc_candidate_stream(&track_url, &clean_id).await {
      return respond(&s.into(), None);
    }
  } else if is_real_yt_id && !clean_id.is_empty() {
    if let Some(s) = resolver.yt_candidate_stream(&clean_id).await {
      return respond(&s, Some(&clean_id));
    }
    // A video that is gone is not a track that exists.
    if !resolver.gone.load(Ordering::Relaxed) {
      resolver.verdict.accept();
    }
    if let Ok(mut f) = resolver.failed_ids.lock() {
      f.insert(clean_id.clone());
    }
  }

  // Refused: SoundCloud has been tried, every YouTube candidate would be refused too.
  if !search_q.is_empty() && !resolver.refused() {
    let failed_any = resolver
      .failed_ids
      .lock()
      .map(|f| !f.is_empty())
      .unwrap_or(false);
    let sc_raced = failed_any || clean_id.is_empty() || !is_real_yt_id;
    let yt_fut = Box::pin(resolver.search_candidates_stream(&title, &artist, duration));
    let best = if sc_raced {
      let sc_fut = Box::pin(async {
        resolver
          .sc_search_stream(is_sc)
          .await
          .map(|u| (YtStream::from(u), None))
          .ok_or(())
      });
      select_ok(vec![
        yt_fut
          as std::pin::Pin<
            Box<
              dyn std::future::Future<Output = Result<(YtStream, Option<String>), ()>> + Send + '_,
            >,
          >,
        sc_fut,
      ])
      .await
      .ok()
      .map(|(m, _)| m)
    } else {
      yt_fut.await.ok()
    };
    if let Some((found, id)) = best {
      return respond(&found, id.as_deref());
    }

    if !sc_raced
      && !resolver.sc_query().is_empty()
      && let Some(u) = resolver.sc_search_stream(is_sc).await
    {
      return respond(&u.into(), None);
    }

    if !resolver.refused() && !resolver.unreachable() && core.net.proxy_trouble().is_none() {
      let target = format!("ytsearch1:{} audio", resolver.sc_query());
      let args = yt_dlp_search_args(&target);
      if let Ok(raw) = ytdlp::execute_yt_dlp(core, &args, 10_000, false).await {
        let (meta, _) = split_search_output(&raw);
        let urls = if accept_search_result(meta.as_ref(), resolver.wanted, &resolver.verdict) {
          non_hls_http_lines(&raw)
        } else {
          Vec::new()
        };
        for url in urls {
          if youtube::verify_stream_playable(core, &url).await {
            return respond(&url.into(), None);
          }
        }
      }
    }
  }

  let mut stream: Option<String> = None;
  let mut share_web_url = String::new();
  if for_share
    && !resolver.refused()
    && !resolver.unreachable()
    && core.net.proxy_trouble().is_none()
    && (!title.is_empty() || !artist.is_empty())
  {
    let target = format!("ytsearch1:{artist_prefix}{title} audio");
    let args = yt_dlp_share_args(&target);
    if let Ok(raw) = ytdlp::execute_yt_dlp(core, &args, 10_000, false).await {
      let (meta, mut lines) = split_search_output(&raw);
      if !accept_search_result(meta.as_ref(), resolver.wanted, &resolver.verdict) {
        lines.clear();
      }
      match lines.as_slice() {
        [web, direct, ..] => {
          share_web_url = web.to_string();
          stream = Some(direct.to_string());
        }
        [one] if one.starts_with("http") => {
          if one.contains("youtube.com") || one.contains("youtu.be") {
            share_web_url = one.to_string();
          } else {
            stream = Some(one.to_string());
          }
        }
        _ => {}
      }
    }
  }
  if for_share && share_web_url.is_empty() {
    if track_url.contains("youtube.com") || track_url.contains("youtu.be") {
      share_web_url = track_url.clone();
    } else if !clean_id.is_empty() && is_yt {
      share_web_url = format!("https://www.youtube.com/watch?v={clean_id}");
    }
  }
  guard.resolve(stream.clone().map(YtStream::from));

  if for_share {
    return json_response(
      200,
      &json!({ "success": true, "streamUrl": stream.unwrap_or_default(), "shareWebUrl": share_web_url }),
    );
  }
  logging::log_entry(
    "ERROR",
    &format!(
      "Stream resolve failed: {}",
      if title.is_empty() { &track_url } else { &title }
    ),
  );
  // Nothing was learnt of the track: the proxy is what to tell.
  let (kind, error) = match core.net.proxy_trouble() {
    Some(trouble) => (Some("network"), trouble),
    None => {
      let kind = resolver.failure_kind();
      let error = match kind {
        Some("refused") => "YouTube refuses this connection for now",
        Some("signedIn") => {
          "YouTube plays this track to signed-in users only, and Riff plays without an account"
        }
        Some("gone") => "No longer available on YouTube",
        Some("notFound") => "Not found on YouTube Music",
        Some("network") => core.net.offline_error(),
        _ => "could not extract audio stream",
      };
      (kind, error)
    }
  };
  let mut body = json!({ "success": false, "error": error });
  if let (Some(kind), Some(body)) = (kind, body.as_object_mut()) {
    body.insert("kind".to_string(), json!(kind));
  }
  json_response(500, &body)
}

pub async fn prefetch(core: &Arc<Core>, params: Params) -> CoreResult {
  let query = &params.query;
  let get = |k: &str| query.get(k).cloned().unwrap_or_default();
  let (url, id) = (clean_url(&get("url")), get("id"));
  let platform = if get("platform").is_empty() {
    "ytmusic".to_string()
  } else {
    get("platform")
  };
  spawn_prefetch(core, url, id, platform, get("quality"));
  json_response(200, &json!({ "success": true }))
}

pub fn spawn_prefetch(
  core: &Arc<Core>,
  url: String,
  id: String,
  platform: String,
  quality: String,
) {
  let core = Arc::clone(core);
  tokio::spawn(async move {
    prefetch_track(&core, &url, &id, &platform, &quality).await;
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Names were not cut before 1.1: a file downloaded then is still the one of its track.
  #[test]
  fn a_download_with_an_old_long_name_is_still_found() {
    let title = "Symphony ".repeat(16);
    let title = title.trim();
    let of = |stem: String| HashMap::from([(stem.to_lowercase(), "file.mp3".to_string())]);
    let old = of(format!("Artist - {title}"));
    let new = of(format!("Artist - {}", sanitize_filename(title)));
    for index in [&old, &new] {
      assert_eq!(
        downloaded_name(index, title, "Artist").as_deref(),
        Some("file.mp3")
      );
    }
    assert_eq!(downloaded_name(&old, "Symphony", "Artist"), None);
  }

  /// A file the engine cannot read must not hide the online stream, nor a readable file of the same name.
  #[test]
  fn only_playable_downloads_are_indexed() {
    let tmp = crate::test_temp::TempDir::new("downloads é");
    for name in ["A - One.wma", "A - Two.OPUS", "A - Two.wma", "notes.txt"] {
      fs::write(tmp.join(name), "x").expect("write");
    }
    let index = index_downloads(&tmp);
    assert_eq!(downloaded_name(&index, "One", "A"), None);
    assert_eq!(
      downloaded_name(&index, "Two", "A").as_deref(),
      Some("A - Two.OPUS")
    );
    assert_eq!(index.len(), 1);
  }

  #[test]
  fn yt_dlp_asks_soundcloud_for_aac_160k_first_unless_a_file_is_needed() {
    assert!(sc_format(false).starts_with("hls_aac_160k/http_mp3_128/"));
    assert!(sc_format(true).starts_with("http_mp3_128/"));
    assert_eq!(
      sc_format(false),
      format!("hls_aac_160k/{}", sc_format(true))
    );
  }

  #[test]
  fn a_known_loudness_stays_with_an_hls_stream() {
    let data = stream_data("base", "https://cdn/x/playlist.m3u8", None, Some(-9.5));
    assert_eq!(data["isHls"], true);
    assert_eq!(data["loudness"], -9.5);
  }

  #[test]
  fn drop_hls_discards_m3u8_and_keeps_progressive_streams() {
    assert_eq!(drop_hls(None), None);
    assert_eq!(
      drop_hls(Some(
        "https://cf-hls.sndcdn.com/x/playlist.m3u8?sig=1".into()
      )),
      None
    );
    assert_eq!(
      drop_hls(Some("https://cf-media.sndcdn.com/x.mp3".into())).as_deref(),
      Some("https://cf-media.sndcdn.com/x.mp3")
    );
  }

  #[test]
  fn yt_dlp_stream_args_use_the_m4a_selector() {
    let url = "https://www.youtube.com/watch?v=BV4hG61P8FU";
    let args = yt_dlp_stream_args(url, None);
    let at = args.iter().position(|a| a == "-f").expect("-f");
    assert_eq!(args[at + 1], YT_DLP_AUDIO_FORMAT);
    assert!(YT_DLP_AUDIO_FORMAT.starts_with("bestaudio[ext=m4a][protocol^=http]"));
    assert_ne!(args[at + 1], "bestaudio/best");
    assert_eq!(args[at + 2], "--");
    assert_eq!(args[at + 3], url);
    assert!(!args.iter().any(|a| a == "--extractor-args"));
  }

  #[test]
  fn yt_dlp_stream_attempts_try_the_measured_clients_before_the_default_arguments() {
    let url = "https://www.youtube.com/watch?v=BV4hG61P8FU";
    let attempts = yt_dlp_stream_attempts(url);
    let clients: Vec<Option<String>> = attempts
      .iter()
      .map(|args| {
        args
          .iter()
          .position(|a| a == "--extractor-args")
          .map(|at| args[at + 1].clone())
      })
      .collect();
    assert_eq!(
      clients,
      [
        Some("youtube:player_client=ios_producer".to_string()),
        Some("youtube:player_client=tv_simply".to_string()),
        Some("youtube:player_client=web_embedded".to_string()),
        None,
      ]
    );
    for args in &attempts {
      let at = args.iter().position(|a| a == "-f").expect("-f");
      assert_eq!(args[at + 1], YT_DLP_AUDIO_FORMAT);
      assert_eq!(&args[args.len() - 2..], ["--", url]);
    }
    assert_eq!(attempts[3], yt_dlp_stream_args(url, None));
  }

  #[test]
  fn a_robot_refusal_is_told_apart_from_an_account_and_a_removal() {
    for (message, refusal) in [
      (
        "Sign in to confirm you\u{2019}re not a bot",
        Some(Refusal::Refused),
      ),
      ("Sign in to confirm your age", Some(Refusal::SignedIn)),
      (
        "Private video. Sign in if you've been granted access",
        Some(Refusal::Gone),
      ),
      ("Video unavailable", Some(Refusal::Gone)),
      ("Unable to download webpage", None),
    ] {
      assert_eq!(yt_dlp_refusal(message), refusal, "{message}");
    }
  }

  const WANTED: Wanted = Wanted {
    title: "Fake Title",
    artist: "Fake Artist",
    duration: 200.0,
  };

  fn judged(raw: &str, wanted: Wanted) -> (bool, bool) {
    let verdict = Verdict::default();
    let ok = accept_search_result(split_search_output(raw).0.as_ref(), wanted, &verdict);
    (ok, verdict.not_found())
  }

  #[test]
  fn a_yt_dlp_search_result_is_checked_against_the_wanted_track() {
    let right = r#"{"title": "Fake Title", "channel": "Fake Artist - Topic", "duration": 201}"#;
    let other = r#"{"title": "Something Else", "channel": "Nobody", "duration": 201}"#;
    assert_eq!(judged(right, WANTED), (true, false));
    assert_eq!(judged(other, WANTED), (false, true));
    assert_eq!(judged(other, Wanted::default()), (true, false));
  }

  #[test]
  fn an_incomplete_or_hostile_yt_dlp_output_is_refused_without_panic() {
    for raw in [
      "",
      "https://rr.example/a.m4a",
      "NA\nNA",
      "{not json",
      "{}",
      r#"{"title": "NA", "channel": "NA", "duration": "NA"}"#,
      r#"{"title": 3, "channel": [], "duration": {}}"#,
    ] {
      assert_eq!(judged(raw, WANTED), (false, false), "{raw}");
    }
    let no_channel = r#"{"title": "Fake Title"}"#;
    assert_eq!(judged(no_channel, WANTED), (false, true));
  }

  #[test]
  fn the_metadata_line_is_kept_apart_from_the_addresses() {
    let raw = "{\"title\": \"a\\nhttps://evil.example\"}\nhttps://rr.example/a.m4a\nNA\n";
    let (meta, lines) = split_search_output(raw);
    assert_eq!(lines, ["https://rr.example/a.m4a"]);
    assert!(meta.is_some());
    assert_eq!(non_hls_http_lines(raw), ["https://rr.example/a.m4a"]);
  }

  #[test]
  fn yt_dlp_searches_ask_for_the_title_channel_and_duration() {
    for args in [
      yt_dlp_search_args("ytsearch1:x"),
      yt_dlp_share_args("ytsearch1:x"),
      yt_dlp_page_args("ytsearch1:x"),
    ] {
      let at = args.iter().position(|a| a == "--print").expect("--print");
      assert_eq!(args[at + 1], YT_DLP_META_PRINT);
      assert_eq!(&args[args.len() - 2..], ["--", "ytsearch1:x"]);
    }
  }

  #[test]
  fn expires_soon_reads_the_signed_url_expiry() {
    let data = |url: &str| json!({ "rawStreamUrl": url });
    let now = 1_000_000_000_000u64;
    let near = format!(
      "https://cdn.example/p.m3u8?a=1&expires={}&b=2",
      now / 1000 + 300
    );
    let far = format!("https://cdn.example/p.m3u8?expires={}", now / 1000 + 3600);
    assert!(expires_soon(&data(&near), now));
    assert!(!expires_soon(&data(&far), now));
    assert!(!expires_soon(&data("https://cdn.example/a.m4a"), now));
    assert!(!expires_soon(&json!({}), now));
  }

  #[test]
  fn non_hls_http_lines_rejects_m3u8() {
    let raw = "https://a.example/hls/playlist.m3u8?x=1\nnoise\nhttps://rr.example/audio.m4a\n";
    assert_eq!(
      non_hls_http_lines(raw),
      vec!["https://rr.example/audio.m4a".to_string()]
    );
    assert!(non_hls_http_lines("https://a.example/p.m3u8").is_empty());
  }

  #[test]
  fn clean_query_keeps_artist_names_with_ft() {
    assert_eq!(
      make_clean_search_query("Daft Punk - Topic", "Get Lucky (feat. Pharrell Williams)"),
      "Daft Punk Get Lucky"
    );
    assert_eq!(
      make_clean_search_query("Taylor Swift", "Style [Official Video]"),
      "Taylor Swift Style"
    );
    assert_eq!(
      make_clean_search_query("Drake ft. Rihanna", "Take Care"),
      "Drake Take Care"
    );
    assert_eq!(
      make_clean_search_query("Artist VEVO", "Song (HD)"),
      "Artist Song"
    );
  }

  #[test]
  fn a_removed_video_is_told_from_a_passing_failure() {
    for msg in [
      "ERROR: [youtube] abc: Video unavailable. This video has been removed by the uploader",
      "ERROR: [youtube] abc: Private video. Sign in if you've been granted access",
      "ERROR: [youtube] abc: This video is not available",
    ] {
      assert!(is_gone(msg), "{msg}");
    }
    for msg in [
      "ERROR: [youtube] abc: Sign in to confirm you’re not a bot",
      "ERROR: unable to download webpage: HTTP Error 429: Too Many Requests",
      "timeout",
    ] {
      assert!(!is_gone(msg), "{msg}");
    }
  }

  #[test]
  fn youtube_id_extraction() {
    assert_eq!(
      youtube::extract_yt_id_from_any("4D7u5KF7SP8"),
      "4D7u5KF7SP8"
    );
    assert_eq!(
      youtube::extract_yt_id_from_any("https://www.youtube.com/watch?v=4D7u5KF7SP8&t=3"),
      "4D7u5KF7SP8"
    );
    assert_eq!(
      youtube::extract_yt_id_from_any("https://youtu.be/4D7u5KF7SP8"),
      "4D7u5KF7SP8"
    );
    assert_eq!(youtube::extract_yt_id_from_any("dz_1234567890123"), "");
    assert_eq!(youtube::extract_yt_id_from_any("254111945"), "");
  }
}
