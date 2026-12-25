use super::matching::{Verdict, Wanted};
use super::playback::downloads_dir;
use super::soundcloud::normalize_soundcloud_url;
use super::stream::{
  YT_EXTRACTOR_ARGS, download_names, find_video, invalidate_downloads_index, sanitize_filename,
  search_page,
};
use super::tools::{Tool, note_launch};
use super::ytdlp::{TreeKill, allowed_target, execute_yt_dlp};
use super::*;
use crate::core::DownloadOutcome;
use crate::reply::Reply;
use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::process::Command;
use tokio::sync::watch;

const VALID_FORMATS: [&str; 6] = ["mp3", "m4a", "flac", "opus", "wav", "ogg"];
const MAX_ENCODE_BYTES: u64 = 500 * 1024 * 1024;
const YT_DLP_DOWNLOAD_TIMEOUT_MS: u64 = 60_000;
const FOLDER_READ_TIMEOUT: Duration = Duration::from_secs(10);

static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
  format!("{}_{}", now_millis(), SEQ.fetch_add(1, Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Safeguards: temporary files removed even if the client drops the connection
// ---------------------------------------------------------------------------

struct TempFile(Option<PathBuf>);

impl TempFile {
  fn path(&self) -> Option<&Path> {
    self.0.as_deref()
  }

  fn keep(mut self) {
    self.0 = None;
  }
}

/// Deletes a temporary file. On Windows, a process that was just killed may hold it for a moment more.
fn remove_temp(path: PathBuf) {
  let gone = |path: &Path| match fs::remove_file(path) {
    Ok(()) => true,
    Err(err) => err.kind() == std::io::ErrorKind::NotFound,
  };
  if gone(&path) {
    return;
  }
  std::thread::spawn(move || {
    for _ in 0..20 {
      std::thread::sleep(Duration::from_millis(100));
      if gone(&path) {
        return;
      }
    }
  });
}

impl Drop for TempFile {
  fn drop(&mut self) {
    if let Some(p) = self.0.take() {
      remove_temp(p);
    }
  }
}

/// Files of one run of yt-dlp, all named `<stem>.<something>`: removed at the end, except `keep`.
struct PartialFiles {
  dir: PathBuf,
  prefix: String,
  keep: Option<String>,
}

impl PartialFiles {
  fn new(dir: &Path, stem: &str) -> Self {
    Self {
      dir: dir.to_path_buf(),
      prefix: format!("{stem}."),
      keep: None,
    }
  }
}

impl Drop for PartialFiles {
  fn drop(&mut self) {
    for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
      let name = entry.file_name().to_string_lossy().into_owned();
      if name.starts_with(&self.prefix) && self.keep.as_deref() != Some(name.as_str()) {
        remove_temp(entry.path());
      }
    }
  }
}

/// Age from which a file of `.tmp` belongs to a run that a crash or a power cut stopped.
const STALE_TMP: Duration = Duration::from_secs(24 * 3_600);

/// Removes what interrupted runs left in `.tmp`. Only names made here: the folder may hold something else.
fn sweep_tmp(dir: &Path) {
  static OURS: OnceLock<Regex> = OnceLock::new();
  let ours =
    OURS.get_or_init(|| Regex::new(r"^(?:raw|dl|encode|render|cover)_\d+[_.]").expect("regex"));
  for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
    let stale = entry.metadata().is_ok_and(|meta| {
      meta.is_file()
        && meta
          .modified()
          .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE_TMP))
    });
    if stale && ours.is_match(&entry.file_name().to_string_lossy()) {
      let _ = fs::remove_file(entry.path());
    }
  }
}

/// Moves a finished file to `wanted`, or to the first free `name (2).ext`, `name (3).ext`... The folder is by default
/// the one of the browser: what is already there may be anything, so nothing is ever replaced.
fn publish(finished: TempFile, wanted: &Path) -> Result<PathBuf, String> {
  let error = |e: std::io::Error| format!("could not write the file: {e}");
  let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
  let ext = wanted.extension().unwrap_or_default().to_string_lossy();
  for n in 1..1_000 {
    let to = match n {
      1 => wanted.to_path_buf(),
      _ => wanted.with_file_name(format!("{stem} ({n}).{ext}")),
    };
    // Takes the name first: two downloads that end together never share it.
    match File::create_new(&to) {
      Ok(_) => {}
      Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
      Err(e) => return Err(error(e)),
    }
    if let Some(from) = finished.path()
      && let Err(e) = crate::persist::rename_retry(from, &to)
    {
      let _ = fs::remove_file(&to);
      return Err(error(e));
    }
    finished.keep();
    return Ok(to);
  }
  Err("no free file name".to_string())
}

fn name_of(path: &Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default()
}

// One download per key: identical calls wait for the result of the first.
struct DownloadGuard<'a> {
  core: &'a Core,
  key: String,
  tx: watch::Sender<DownloadOutcome>,
  rx: watch::Receiver<DownloadOutcome>,
}

impl DownloadGuard<'_> {
  fn finish(&self, status: u16, body: &Value) {
    self.tx.send_replace(Some((status, body.clone())));
  }
}

impl Drop for DownloadGuard<'_> {
  fn drop(&mut self) {
    if self.tx.borrow().is_none() {
      self.tx.send_replace(Some((
        500,
        json!({ "success": false, "error": "Download ended without a result" }),
      )));
    }
    if let Ok(mut map) = self.core.playback.download_inflight.lock()
      && map.get(&self.key).is_some_and(|r| r.same_channel(&self.rx))
    {
      map.remove(&self.key);
    }
  }
}

enum Registration<'a> {
  Leader(DownloadGuard<'a>),
  Waiter(watch::Receiver<DownloadOutcome>),
}

fn register<'a>(core: &'a Core, key: &str) -> Registration<'a> {
  let Ok(mut map) = core.playback.download_inflight.lock() else {
    let (tx, rx) = watch::channel(None);
    return Registration::Leader(DownloadGuard {
      core,
      key: key.to_string(),
      tx,
      rx,
    });
  };
  if let Some(rx) = map.get(key) {
    return Registration::Waiter(rx.clone());
  }
  let (tx, rx) = watch::channel(None);
  map.insert(key.to_string(), rx.clone());
  Registration::Leader(DownloadGuard {
    core,
    key: key.to_string(),
    tx,
    rx,
  })
}

// ---------------------------------------------------------------------------
// Files already downloaded
// ---------------------------------------------------------------------------

/// For each track, the file of `dir` that its download in `format` would write.
fn present_files(dir: &Path, format: &str, tracks: &[Value]) -> Vec<Option<String>> {
  let ext = pick_format(format);
  let files: HashMap<String, String> = fs::read_dir(dir)
    .into_iter()
    .flatten()
    .flatten()
    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
    .map(|entry| {
      let name = entry.file_name().to_string_lossy().into_owned();
      (name.to_lowercase(), name)
    })
    .collect();
  tracks
    .iter()
    .map(|track| {
      let text = |key: &str| track.get(key).and_then(Value::as_str).unwrap_or("");
      download_names(text("artist"), text("title"), &ext)
        .iter()
        .find_map(|name| files.get(&name.to_lowercase()).cloned())
    })
    .collect()
}

/// Reads a folder apart from the async threads; empty if it takes longer than `limit` (network, OneDrive).
async fn read_within(
  limit: Duration,
  read: impl FnOnce() -> Vec<Option<String>> + Send + 'static,
) -> Vec<Option<String>> {
  match tokio::time::timeout(limit, tokio::task::spawn_blocking(read)).await {
    Ok(Ok(files)) => files,
    _ => Vec::new(),
  }
}

/// Route `/api/downloaded`: `{ "format": "mp3", "tracks": [{ "title", "artist" }] }` to
/// `{ "files": [name or null] }`, in the same order.
pub async fn downloaded(params: Params) -> CoreResult {
  if params.body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let body: &[u8] = if params.body.is_empty() {
    b"{}"
  } else {
    &params.body
  };
  let mut payload = match serde_json::from_slice::<Value>(body) {
    Ok(value) => value,
    Err(err) => {
      return json_response(400, &json!({ "success": false, "error": err.to_string() }));
    }
  };
  let tracks = match payload.get_mut("tracks").map(Value::take) {
    Some(Value::Array(tracks)) => tracks,
    _ => Vec::new(),
  };
  let files = if tracks.is_empty() {
    Vec::new()
  } else {
    let format = value_to_string(payload.get("format"));
    read_within(FOLDER_READ_TIMEOUT, move || {
      present_files(&downloads_dir(), &format, &tracks)
    })
    .await
  };
  json_response(200, &json!({ "files": files }))
}

// ---------------------------------------------------------------------------
// Parameters, folders, cover
// ---------------------------------------------------------------------------

// JavaScript parseFloat: reads the numeric prefix.
fn parse_float_prefix(s: &str) -> Option<f64> {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re =
    RE.get_or_init(|| Regex::new(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?").expect("regex"));
  re.find(s.trim_start())?.as_str().parse::<f64>().ok()
}

fn parse_time(query: &HashMap<String, String>, key: &str) -> Option<f64> {
  let raw = query.get(key)?;
  if raw.is_empty() {
    return None;
  }
  parse_float_prefix(raw).map(|n| n.max(0.0))
}

fn bitrate_for(quality: &str) -> &'static str {
  match quality {
    "2" => "256k",
    "4" => "192k",
    "5" => "128k",
    _ => "320k",
  }
}

fn pick_format(format: &str) -> String {
  let f = format.to_lowercase();
  if VALID_FORMATS.contains(&f.as_str()) {
    f
  } else {
    "mp3".to_string()
  }
}

// (output folder, .tmp folder). `customDir` replaces the downloads folder if it exists or can be created.
fn resolve_dirs(custom_dir: &str) -> (PathBuf, PathBuf) {
  let mut dir = downloads_dir();
  if !custom_dir.is_empty() {
    let custom = PathBuf::from(custom_dir);
    if !custom.exists() {
      let _ = fs::create_dir_all(&custom);
    }
    if custom.exists() {
      dir = custom;
    }
  }
  let tmp = dir.join(".tmp");
  if !tmp.exists() {
    let _ = fs::create_dir_all(&tmp);
  }
  sweep_tmp(&tmp);
  (dir, tmp)
}

/// Addresses to try, from best size to worst. Deliberate deviation from Riff: `hqdefault.jpg` is 480 x 360.
fn cover_candidates(thumb: &str) -> Vec<String> {
  let upgraded = upgrade_artwork_url(thumb);
  let target = if upgraded.is_empty() {
    thumb.to_string()
  } else {
    upgraded
  };
  match target
    .strip_suffix("/hqdefault.jpg")
    .filter(|_| target.contains("ytimg.com/"))
  {
    Some(base) => vec![
      format!("{base}/maxresdefault.jpg"),
      format!("{base}/sddefault.jpg"),
      target.clone(),
    ],
    None => vec![target],
  }
}

async fn fetch_cover(core: &Core, url: &str, cover: &Path) -> bool {
  let Ok(parsed) = url::Url::parse(url) else {
    return false;
  };
  let Ok(resp) = core
    .net
    .images_for(&parsed)
    .get(url)
    .timeout(Duration::from_secs(10))
    .send()
    .await
  else {
    return false;
  };
  if !resp.status().is_success() {
    return false;
  }
  let Ok(bytes) = resp.bytes().await else {
    return false;
  };
  if bytes.len() < 32 || fs::write(cover, &bytes).is_err() {
    let _ = fs::remove_file(cover);
    return false;
  }
  true
}

async fn download_cover_temp(core: &Core, thumb: &str, tmp_dir: &Path) -> TempFile {
  let cover = tmp_dir.join(format!("cover_{}.jpg", unique_suffix()));
  for target in cover_candidates(thumb) {
    let lower = target.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
      if fetch_cover(core, &target, &cover).await {
        return TempFile(Some(cover));
      }
    } else if Path::new(&target).exists() && fs::copy(&target, &cover).is_ok() {
      return TempFile(Some(cover));
    }
  }
  TempFile(None)
}

// ---------------------------------------------------------------------------
// ffmpeg
// ---------------------------------------------------------------------------

struct FfmpegJob<'a> {
  input: &'a Path,
  cover: Option<&'a Path>,
  ext: &'a str,
  bitrate: &'a str,
  title: &'a str,
  artist: &'a str,
  start: Option<f64>,
  end: Option<f64>,
  /// The audio is already in the requested format: no re-encoding. Deliberate deviation from Riff.
  copy_audio: bool,
  out: &'a Path,
}

/// The input is already in the `ext` format.
fn same_format(input: &Path, ext: &str) -> bool {
  input
    .extension()
    .and_then(|found| found.to_str())
    .is_some_and(|found| found.eq_ignore_ascii_case(ext))
}

fn ffmpeg_args(j: &FfmpegJob) -> Vec<String> {
  let s = |v: &str| v.to_string();
  let mut a = vec![s("-y")];
  if let Some(start) = j.start {
    a.extend([s("-ss"), start.to_string()]);
  }
  if let Some(end) = j.end {
    a.extend([s("-to"), end.to_string()]);
  }
  a.extend([s("-i"), j.input.to_string_lossy().into_owned()]);
  if let Some(cover) = j.cover
    && matches!(j.ext, "mp3" | "m4a" | "flac")
  {
    a.extend([
      s("-i"),
      cover.to_string_lossy().into_owned(),
      s("-map"),
      s("0:a:0"),
      s("-map"),
      s("1:v:0"),
      s("-c:v"),
      s("mjpeg"),
    ]);
    if j.ext == "mp3" {
      a.extend([
        s("-id3v2_version"),
        s("3"),
        s("-metadata:s:v"),
        s("title=Album cover"),
        s("-metadata:s:v"),
        s("comment=Cover (front)"),
      ]);
    } else {
      a.extend([s("-disposition:v:0"), s("attached_pic")]);
    }
  }
  if j.copy_audio {
    a.extend([s("-c:a"), s("copy")]);
  } else if matches!(j.ext, "mp3" | "m4a" | "opus" | "ogg") {
    a.extend([s("-b:a"), s(j.bitrate)]);
  }
  a.extend([
    s("-metadata"),
    format!("title={}", j.title),
    s("-metadata"),
    format!("artist={}", j.artist),
    j.out.to_string_lossy().into_owned(),
  ]);
  a
}

/// Re-embeds cover and tags into a file already in the requested format.
fn cover_embed_args(
  input: &Path,
  cover: &Path,
  ext: &str,
  bitrate: &str,
  title: &str,
  artist: &str,
  out: &Path,
) -> Vec<String> {
  ffmpeg_args(&FfmpegJob {
    input,
    cover: Some(cover),
    ext,
    bitrate,
    title,
    artist,
    start: None,
    end: None,
    copy_audio: true,
    out,
  })
}

// The process is killed if the future is dropped (client gone).
async fn run_ffmpeg(core: Option<&Core>, bin: &Path, args: &[String]) -> Result<(), String> {
  let mut cmd = Command::new(bin);
  cmd
    .args(args)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());
  // On Windows TreeKill kills the whole tree (parent first = orphaned child).
  #[cfg(not(windows))]
  cmd.kill_on_drop(true);
  #[cfg(windows)]
  cmd.creation_flags(0x0800_0000);
  let spawned = cmd.spawn();
  if let Some(core) = core {
    note_launch(core, Tool::Ffmpeg, spawned.is_ok());
  }
  let child = spawned.map_err(|e| e.to_string())?;
  let mut tree_kill = TreeKill(child.id());
  let out = child.wait_with_output().await;
  tree_kill.disarm();
  let out = out.map_err(|e| e.to_string())?;
  if out.status.success() {
    return Ok(());
  }
  let stderr = String::from_utf8_lossy(&out.stderr);
  let lines: Vec<&str> = stderr.lines().collect();
  logging::log_entry(
    "WARN",
    &format!(
      "ffmpeg failed: {}",
      lines[lines.len().saturating_sub(5)..].join(" | ")
    ),
  );
  Err(format!(
    "ffmpeg exited with code {}",
    out.status.code().unwrap_or(-1)
  ))
}

fn success_body(raw: bool, temp_name: &str, filename: &str, dir: &Path) -> Value {
  if raw {
    json!({ "success": true, "tempName": temp_name })
  } else {
    json!({ "success": true, "filename": filename, "directory": dir.to_string_lossy() })
  }
}

// ---------------------------------------------------------------------------
// /api/download
// ---------------------------------------------------------------------------

struct DownloadReq {
  title: String,
  artist: String,
  ext: String,
  quality: String,
  start: Option<f64>,
  end: Option<f64>,
  raw: bool,
  clean_id: String,
  /// Empty: the track is searched by its name.
  target_url: String,
  /// Seconds, 0 if unknown.
  duration: f64,
  thumb: String,
  custom_dir: String,
}

/// The output is `<stem>.<ext>` in `dir`. The folder goes through `--paths`: in the template, yt-dlp would read the
/// `%` of its name as a field.
fn yt_dlp_args(r: &DownloadReq, dir: &Path, stem: &str, target: &str) -> Vec<String> {
  let s = |v: &str| v.to_string();
  let mut a = vec![
    s("--no-playlist"),
    s("--no-warnings"),
    s("-x"),
    s("--audio-format"),
    r.ext.clone(),
    s("--audio-quality"),
    r.quality.clone(),
    s("--embed-metadata"),
    s("--paths"),
    dir.to_string_lossy().into_owned(),
    s("-o"),
    format!("{stem}.%(ext)s"),
    s("--extractor-args"),
    s(YT_EXTRACTOR_ARGS),
  ];
  if !r.raw && matches!(r.ext.as_str(), "mp3" | "m4a" | "flac" | "opus" | "ogg") {
    a.extend([s("--embed-thumbnail"), s("--convert-thumbnails"), s("jpg")]);
  }
  if r.start.is_some() || r.end.is_some() {
    let start = r.start.unwrap_or(0.0);
    let to = match r.end {
      Some(e) if e != 0.0 => format!(" -to {e}"),
      _ => String::new(),
    };
    // Deviation from Riff, which gives `ffmpeg:`: the thumbnail fails there and the tags pass re-cuts the audio (5 s gave 2.97 s).
    a.extend([
      s("--postprocessor-args"),
      format!("ExtractAudio:-ss {start}{to}"),
    ]);
  }
  a.extend([s("--"), s(target)]);
  a
}

async fn perform_download(core: &Core, r: &DownloadReq) -> (u16, Value) {
  let (downloads, tmp_dir) = resolve_dirs(&r.custom_dir);
  let cover = if !r.thumb.is_empty() && !r.raw {
    download_cover_temp(core, &r.thumb, &tmp_dir).await
  } else {
    TempFile(None)
  };

  let clean_title = sanitize_filename(if r.title.is_empty() {
    "untitled"
  } else {
    &r.title
  });
  let clean_artist = sanitize_filename(if r.artist.is_empty() {
    "unknown artist"
  } else {
    &r.artist
  });
  // Everything is made in `.tmp` under a neutral name, then moved: the title only ever names the final file.
  let stem = format!("{}_{}", if r.raw { "raw" } else { "dl" }, unique_suffix());
  let temp_name = format!("{stem}.{}", r.ext);
  let produced = tmp_dir.join(&temp_name);
  let [name, _] = download_names(&r.artist, &r.title, &r.ext);
  let out_path = downloads.join(name);
  // A raw file stays in `.tmp`: the caller asks for it by name.
  let finish = |file: TempFile| {
    let filename = if r.raw {
      file.keep();
      String::new()
    } else {
      let filename = name_of(&publish(file, &out_path)?);
      invalidate_downloads_index();
      filename
    };
    Ok::<_, String>(success_body(r.raw, &temp_name, &filename, &downloads))
  };
  let meta_title = if r.title.is_empty() {
    clean_title.as_str()
  } else {
    r.title.as_str()
  };
  let meta_artist = if r.artist.is_empty() {
    clean_artist.as_str()
  } else {
    r.artist.as_str()
  };
  let bitrate = bitrate_for(&r.quality);

  // File already in cache: simple ffmpeg transcode, no network.
  if !r.clean_id.is_empty()
    && let Some(cached) = find_cached_file(&r.clean_id)
    && let Some(ffmpeg) = paths::resolve_binary("ffmpeg")
  {
    let made = TempFile(Some(produced.clone()));
    let args = ffmpeg_args(&FfmpegJob {
      input: &cached,
      cover: cover.path(),
      ext: &r.ext,
      bitrate,
      title: meta_title,
      artist: meta_artist,
      start: r.start,
      end: r.end,
      copy_audio: same_format(&cached, &r.ext),
      out: &produced,
    });
    if run_ffmpeg(Some(core), &ffmpeg, &args).await.is_ok()
      && let Ok(body) = finish(made)
    {
      return (200, body);
    }
  }

  let wanted = Wanted {
    title: &r.title,
    artist: &r.artist,
    duration: r.duration,
  };
  let failed = |msg: &str| {
    let what = if r.title.is_empty() {
      &r.target_url
    } else {
      &r.title
    };
    logging::log_entry("ERROR", &format!("Download failure: {what} ({msg})"));
    (500, json!({ "success": false, "error": msg }))
  };
  let verdict = Verdict::default();
  let target_url = if !r.target_url.is_empty() {
    r.target_url.clone()
  } else if let Some(url) = find_video(core, wanted, &verdict).await {
    url
  } else if verdict.not_found() {
    let (status, mut body) = failed("Not found on YouTube Music");
    body["notFound"] = Value::Bool(true);
    return (status, body);
  } else {
    return failed("could not search for the track");
  };

  let mut partial = PartialFiles::new(&tmp_dir, &stem);

  let primary = yt_dlp_args(r, &tmp_dir, &stem, &target_url);
  let mut result = execute_yt_dlp(core, &primary, YT_DLP_DOWNLOAD_TIMEOUT_MS, false).await;
  let mut first_err = String::new();

  if let Err(err) = &result {
    first_err = err.clone();
    logging::log_entry(
      "ERROR",
      &format!(
        "Download primary failed: {}: {err}",
        if r.title.is_empty() {
          &target_url
        } else {
          &r.title
        }
      ),
    );
    static RE_RETRY: OnceLock<Regex> = OnceLock::new();
    let re_retry = RE_RETRY.get_or_init(|| {
      Regex::new(r"(?i)403|not a bot|sign in to confirm|drm protected").expect("regex")
    });
    static RE_SC: OnceLock<Regex> = OnceLock::new();
    let re_sc = RE_SC.get_or_init(|| Regex::new(r"(?i)soundcloud\.com|scsearch").expect("regex"));
    if re_retry.is_match(err) && (!r.title.is_empty() || !r.artist.is_empty()) {
      let q = if !r.artist.is_empty() && !r.title.is_empty() {
        format!("{} - {}", r.artist, r.title)
      } else if r.title.is_empty() {
        r.artist.clone()
      } else {
        r.title.clone()
      };
      let fallback = if re_sc.is_match(&target_url) {
        format!("ytsearch1:{q} audio")
      } else {
        format!("scsearch1:{q}")
      };
      if let Some(page) = search_page(core, &fallback, wanted, &verdict).await {
        result = execute_yt_dlp(
          core,
          &yt_dlp_args(r, &tmp_dir, &stem, &page),
          YT_DLP_DOWNLOAD_TIMEOUT_MS,
          false,
        )
        .await;
        if let Err(e) = &result {
          logging::log_entry(
            "ERROR",
            &format!("Download fallback retry failed: {fallback}: {e}"),
          );
        }
      }
    }
    if result.is_err() {
      result = execute_yt_dlp(core, &primary, YT_DLP_DOWNLOAD_TIMEOUT_MS, false).await;
    }
  }

  if let Err(e) = result {
    return failed(if e.is_empty() { &first_err } else { &e });
  }
  if !produced.is_file() {
    return failed("yt-dlp produced no file");
  }
  let made = TempFile(Some(produced.clone()));

  // Re-embeds the cover if needed.
  if !r.raw
    && let Some(cover_path) = cover.path()
    && matches!(r.ext.as_str(), "mp3" | "m4a" | "flac")
    && let Some(ffmpeg) = paths::resolve_binary("ffmpeg")
  {
    let with_cover = tmp_dir.join(format!("{stem}.cover.{}", r.ext));
    let args = cover_embed_args(
      &produced,
      cover_path,
      &r.ext,
      bitrate,
      meta_title,
      meta_artist,
      &with_cover,
    );
    if run_ffmpeg(Some(core), &ffmpeg, &args).await.is_ok() {
      let _ = fs::rename(&with_cover, &produced);
    }
  }
  match finish(made) {
    Ok(body) => {
      partial.keep = r.raw.then(|| temp_name.clone());
      (200, body)
    }
    Err(msg) => failed(&msg),
  }
}

// A URL the `Service` profile would refuse never reaches yt-dlp: empty, the title is searched instead.
fn download_target(client: &Http, track_url: &str) -> String {
  allowed_target(client, track_url)
    .filter(|url| !url.contains("deezer.com"))
    .unwrap_or_default()
}

pub async fn download(core: &Core, params: Params) -> CoreResult {
  let query = &params.query;
  let get = |k: &str| query.get(k).cloned().unwrap_or_default();
  let track_url = normalize_soundcloud_url(&clean_url(&get("url")));
  let title = get("title");
  let artist = get("artist");
  if track_url.is_empty() && (title.is_empty() || artist.is_empty()) {
    return json_response(
      400,
      &json!({ "success": false, "error": "missing track information" }),
    );
  }

  let raw = matches!(get("raw").as_str(), "1" | "true");
  let ext = if raw {
    "wav".to_string()
  } else {
    pick_format(&get("format").if_empty_str("mp3"))
  };
  let quality = {
    let q = get("quality").if_empty_str("0");
    if q.chars().all(|c| c.is_ascii_digit()) {
      q
    } else {
      "0".to_string()
    }
  };
  let (start, end) = (parse_time(query, "start"), parse_time(query, "end"));

  let clean_title = sanitize_filename(if title.is_empty() { "untitled" } else { &title });
  let clean_artist = sanitize_filename(if artist.is_empty() {
    "unknown artist"
  } else {
    &artist
  });
  let target_url = download_target(&core.net.http_client, &track_url);

  let mut clean_id = clean_track_id(&get("id"));
  if clean_id.is_empty() && !target_url.is_empty() {
    static RE_VID: OnceLock<Regex> = OnceLock::new();
    let re = RE_VID.get_or_init(|| {
      Regex::new(r"(?:v=|/embed/|/watch/|youtu\.be/|/v/)([a-zA-Z0-9_-]{11})").expect("regex")
    });
    if let Some(c) = re.captures(&target_url) {
      clean_id = clean_track_id(&c[1]);
    }
  }

  let req = DownloadReq {
    title,
    artist,
    ext,
    quality,
    start,
    end,
    raw,
    clean_id,
    target_url,
    duration: get("duration")
      .parse::<f64>()
      .ok()
      .filter(|secs| secs.is_finite())
      .unwrap_or(0.0),
    thumb: get("thumbnail"),
    custom_dir: get("customDir"),
  };

  let respond = |status: u16, body: &Value| json_response(status, body);

  if req.raw {
    let (status, body) = perform_download(core, &req).await;
    return respond(status, &body);
  }

  let key = json!([
    if req.clean_id.is_empty() {
      req.target_url.as_str()
    } else {
      req.clean_id.as_str()
    },
    clean_artist,
    clean_title,
    req.ext,
    req.quality,
    req.start,
    req.end
  ])
  .to_string();

  match register(core, &key) {
    Registration::Waiter(mut rx) => {
      let outcome = match rx.wait_for(|v| v.is_some()).await {
        Ok(g) => (*g).clone(),
        Err(_) => None,
      }
      .unwrap_or_else(|| {
        (
          500,
          json!({ "success": false, "error": "Download ended without a result" }),
        )
      });
      respond(outcome.0, &outcome.1)
    }
    Registration::Leader(guard) => {
      let (status, body) = perform_download(core, &req).await;
      guard.finish(status, &body);
      respond(status, &body)
    }
  }
}

trait IfEmptyStr {
  fn if_empty_str(self, fallback: &str) -> String;
}

impl IfEmptyStr for String {
  fn if_empty_str(self, fallback: &str) -> String {
    if self.is_empty() {
      fallback.to_string()
    } else {
      self
    }
  }
}

// ---------------------------------------------------------------------------
// /api/encode: receives a WAV (up to 500 MB) as a stream, without loading it in memory
// ---------------------------------------------------------------------------

fn fail(status: u16, error: &str) -> CoreResult {
  json_response(status, &json!({ "success": false, "error": error }))
}

/// The WAV arrives as a stream to avoid loading it in memory: hence this separate parameter rather than `Params`.
pub async fn encode(
  core: &Core,
  method: Method,
  query: HashMap<String, String>,
  mut stream: BoxStream<'static, Result<Bytes, String>>,
) -> CoreResult {
  if method != Method::Post {
    return text_response(404, "Not found");
  }
  let get = |k: &str| query.get(k).cloned().unwrap_or_default();
  let source_name = get("name");
  let (_, tmp_dir) = resolve_dirs(&get("customDir"));
  let render_path = tmp_dir.join(format!("render_{}.wav", unique_suffix()));
  let render_guard = TempFile(Some(render_path.clone()));

  let mut file = match File::create(&render_path) {
    Ok(f) => f,
    Err(e) => return fail(400, &e.to_string()),
  };
  let mut received: u64 = 0;
  while let Some(chunk) = stream.next().await {
    let chunk = match chunk {
      Ok(c) => c,
      Err(e) => return fail(400, &e),
    };
    received += chunk.len() as u64;
    if received > MAX_ENCODE_BYTES {
      return fail(413, "WAV exceeds 300MB limit");
    }
    if let Err(e) = file.write_all(&chunk) {
      return fail(400, &e.to_string());
    }
  }
  drop(file);

  // The source WAV (rendered by /api/download?raw=1) is deleted in all cases once ffmpeg has started.
  static RE_WAV: OnceLock<Regex> = OnceLock::new();
  let re_wav = RE_WAV.get_or_init(|| Regex::new(r"^[A-Za-z0-9_ .\-]+\.wav$").expect("regex"));
  let _source_guard = TempFile(
    re_wav
      .is_match(&source_name)
      .then(|| tmp_dir.join(&source_name)),
  );
  let request = EncodeFile {
    input: render_path.clone(),
    title: get("title"),
    artist: get("artist"),
    format: get("format"),
    quality: get("quality"),
    thumbnail: get("thumbnail"),
    custom_dir: get("customDir"),
    start: None,
    end: None,
  };
  let _ = &render_guard;
  match encode_file(core, &request).await {
    Ok(done) => json_response(
      200,
      &json!({ "success": true, "filename": done.filename, "directory": done.directory.to_string_lossy() }),
    ),
    Err(e) => fail(500, &e),
  }
}

/// Encoding of a file already on disk.
#[derive(Debug, Clone, Default)]
pub struct EncodeFile {
  pub input: PathBuf,
  pub title: String,
  pub artist: String,
  /// Requested format. Empty or unknown: `mp3`.
  pub format: String,
  /// Riff quality: `0`, `2`, `4` or `5`. Empty: `0`.
  pub quality: String,
  /// Cover: address or local path. Empty: none.
  pub thumbnail: String,
  /// Output folder. Empty: download folder.
  pub custom_dir: String,
  /// Cut, in seconds.
  pub start: Option<f64>,
  pub end: Option<f64>,
}

/// Fichier produit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
  pub filename: String,
  pub directory: PathBuf,
}

/// Encodes `input` with ffmpeg, tags and cover. `input` stays in place: it belongs to the caller.
///
/// # Errors
/// ffmpeg not found or failing.
pub async fn encode_file(core: &Core, request: &EncodeFile) -> Result<Encoded, String> {
  let title = request.title.clone().if_empty_str("untitled");
  let artist = request.artist.clone().if_empty_str("unknown artist");
  let ext = pick_format(&request.format.clone().if_empty_str("mp3"));
  let bitrate = bitrate_for(&request.quality.clone().if_empty_str("0"));
  let (downloads, tmp_dir) = resolve_dirs(&request.custom_dir);
  let cover = if request.thumbnail.is_empty() {
    TempFile(None)
  } else {
    download_cover_temp(core, &request.thumbnail, &tmp_dir).await
  };
  let [name, _] = download_names(&artist, &title, &ext);
  let out_path = downloads.join(name);
  let produced = tmp_dir.join(format!("encode_{}.{ext}", unique_suffix()));
  let Some(ffmpeg) = paths::resolve_binary("ffmpeg") else {
    return Err("ffmpeg not found".to_string());
  };
  let made = TempFile(Some(produced.clone()));
  let trimmed = request.start.is_some() || request.end.is_some();
  let args = ffmpeg_args(&FfmpegJob {
    input: &request.input,
    cover: cover.path(),
    ext: &ext,
    bitrate,
    title: &title,
    artist: &artist,
    start: request.start,
    end: request.end,
    // A lossless format is cut to the sample by rewriting it, losing nothing.
    copy_audio: same_format(&request.input, &ext)
      && !(trimmed && matches!(ext.as_str(), "wav" | "flac")),
    out: &produced,
  });
  let done = run_ffmpeg(Some(core), &ffmpeg, &args)
    .await
    .and_then(|()| publish(made, &out_path));
  match done {
    Ok(written) => {
      invalidate_downloads_index();
      Ok(Encoded {
        filename: name_of(&written),
        directory: downloads,
      })
    }
    Err(e) => {
      logging::log_entry("ERROR", &format!("Encode failure: {title} ({e})"));
      Err(e)
    }
  }
}

pub fn is_valid_tmp_wav_name(name: &str) -> bool {
  if name.contains('/') || name.contains('\\') || name.contains("..") {
    return false;
  }
  let Some(stem) = name.strip_suffix(".wav") else {
    return false;
  };
  if stem.is_empty() {
    return false;
  }
  stem
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ' || c == '.' || c == '-')
}

pub async fn tmp_file(params: Params) -> CoreResult {
  let query = &params.query;
  let file_name = query.get("name").map(String::as_str).unwrap_or("");
  if !is_valid_tmp_wav_name(file_name) {
    return json_response(
      400,
      &json!({ "success": false, "error": "Invalid file name" }),
    );
  }
  let downloads_dir = config::resolve_download_dir().unwrap_or_else(paths::default_download_dir);
  let _ = fs::create_dir_all(&downloads_dir);
  let file_path = downloads_dir.join(".tmp").join(file_name);
  let Ok(meta) = fs::metadata(&file_path) else {
    return json_response(404, &json!({ "success": false, "error": "File not found" }));
  };
  if !meta.is_file() {
    return json_response(404, &json!({ "success": false, "error": "File not found" }));
  }
  let Ok(bytes) = fs::read(&file_path) else {
    return json_response(404, &json!({ "success": false, "error": "File not found" }));
  };
  Ok(Reply::Bytes {
    status: 200,
    content_type: "audio/wav".to_string(),
    body: Bytes::from(bytes),
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_float_like_js() {
    assert_eq!(parse_float_prefix("12.5abc"), Some(12.5));
    assert_eq!(parse_float_prefix("  7"), Some(7.0));
    assert_eq!(parse_float_prefix(".5"), Some(0.5));
    assert_eq!(parse_float_prefix("abc"), None);
  }

  #[test]
  fn mp3_cover_args_keep_original_order() {
    let out = PathBuf::from("o.mp3");
    let input = PathBuf::from("i.opus");
    let cover = PathBuf::from("c.jpg");
    let a = ffmpeg_args(&FfmpegJob {
      input: &input,
      cover: Some(&cover),
      ext: "mp3",
      bitrate: "320k",
      title: "T",
      artist: "A",
      start: Some(1.5),
      end: Some(9.0),
      copy_audio: false,
      out: &out,
    });
    assert_eq!(
      a.join(" "),
      "-y -ss 1.5 -to 9 -i i.opus -i c.jpg -map 0:a:0 -map 1:v:0 -c:v mjpeg -id3v2_version 3 -metadata:s:v title=Album cover -metadata:s:v comment=Cover (front) -b:a 320k -metadata title=T -metadata artist=A o.mp3"
    );
  }

  #[test]
  fn yt_dlp_args_trim_and_cover() {
    let r = DownloadReq {
      title: "T".into(),
      artist: "A".into(),
      ext: "mp3".into(),
      quality: "0".into(),
      start: Some(5.0),
      end: Some(0.0),
      raw: false,
      clean_id: String::new(),
      target_url: "https://x".into(),
      duration: 0.0,
      thumb: String::new(),
      custom_dir: String::new(),
    };
    let a = yt_dlp_args(&r, Path::new("tmp"), "dl_1", "https://x");
    assert_eq!(a[0], "--no-playlist");
    assert!(
      a.windows(2)
        .any(|w| w == ["--postprocessor-args", "ExtractAudio:-ss 5"])
    );
    assert!(a.contains(&"--embed-thumbnail".to_string()));
    assert_eq!(a[a.len() - 2..], ["--", "https://x"]);
  }
}

#[cfg(test)]
mod partial_tests {
  use super::*;
  use crate::test_temp::TempDir;

  fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    names.sort();
    names
  }

  /// "X - Song" used to take the finished "X - Song (Live)" of another download with it.
  #[test]
  fn a_download_removes_only_its_own_leftovers() {
    let dir = TempDir::new("partial-files");
    for name in [
      "dl_1.webm.part",
      "dl_1.jpg",
      "dl_1.mp3",
      "dl_10.mp3",
      "other.mp3",
    ] {
      fs::write(dir.join(name), "x").unwrap();
    }
    let mut partial = PartialFiles::new(&dir, "dl_1");
    partial.keep = Some("dl_1.mp3".to_string());
    drop(partial);
    assert_eq!(names(&dir), ["dl_1.mp3", "dl_10.mp3", "other.mp3"]);
    drop(PartialFiles::new(&dir, "dl_1"));
    assert_eq!(names(&dir), ["dl_10.mp3", "other.mp3"]);
  }

  /// A crash or a power cut in the middle of a download: nothing else would ever remove these files.
  #[test]
  fn old_leftovers_go_but_not_the_files_of_the_user() {
    let dir = TempDir::new("tmp-sweep");
    let old = std::time::SystemTime::now() - Duration::from_secs(25 * 3_600);
    for name in [
      "dl_1766_0.webm.part",
      "raw_1766_1.wav",
      "render_1766.wav",
      "encode_1766_2.mp3",
      "cover_1766_3.jpg",
      "cover_art.jpg",
      "notes.txt",
    ] {
      let file = File::create(dir.join(name)).unwrap();
      file.set_modified(old).unwrap();
    }
    fs::write(dir.join("dl_1767_0.mp3"), "running").unwrap();
    sweep_tmp(&dir);
    assert_eq!(names(&dir), ["cover_art.jpg", "dl_1767_0.mp3", "notes.txt"]);
  }

  /// yt-dlp expands `%(uploader)s` or a lone `%` of a template: neither the title nor the folder is part of it.
  #[test]
  fn the_output_template_holds_neither_the_title_nor_the_folder() {
    let r = DownloadReq {
      title: "%(uploader)s 100%".into(),
      artist: "$USERNAME".into(),
      ext: "mp3".into(),
      quality: "0".into(),
      start: None,
      end: None,
      raw: false,
      clean_id: String::new(),
      target_url: "https://x".into(),
      duration: 0.0,
      thumb: String::new(),
      custom_dir: String::new(),
    };
    let args = yt_dlp_args(&r, Path::new("D:/100% hits/.tmp"), "dl_1", "https://x");
    let after = |flag: &str| {
      let at = args.iter().position(|arg| arg == flag).unwrap();
      args[at + 1].clone()
    };
    assert_eq!(after("-o"), "dl_1.%(ext)s");
    assert_eq!(after("--paths"), "D:/100% hits/.tmp");
    assert!(
      !args
        .iter()
        .any(|arg| arg.contains("uploader") || arg.contains("USERNAME"))
    );
  }
}

#[cfg(test)]
#[path = "download_fixture_tests.rs"]
mod fixture_tests;

#[cfg(test)]
mod downloaded_tests {
  use super::*;
  use crate::test_temp::TempDir;

  fn check(files: &[&str], format: &str, tracks: Value) -> Vec<Option<String>> {
    let dir = TempDir::new("downloaded");
    for name in files {
      fs::write(dir.join(name), "x").unwrap();
    }
    present_files(&dir, format, tracks.as_array().unwrap())
  }

  fn one(file: &str, artist: &str, title: &str) -> Option<String> {
    check(
      &[file],
      "mp3",
      json!([{ "artist": artist, "title": title }]),
    )[0]
      .clone()
  }

  #[test]
  fn only_the_titles_in_the_folder_are_found_in_order() {
    let tracks = json!([
      { "artist": "A", "title": "One" },
      { "artist": "A", "title": "Two" },
      { "artist": "A", "title": "Three" },
    ]);
    assert_eq!(
      check(&["A - Two.mp3", "A - Three (2).mp3"], "mp3", tracks),
      [None, Some("A - Two.mp3".to_string()), None]
    );
  }

  #[test]
  fn a_file_of_another_format_is_missing() {
    let tracks = json!([{ "artist": "A", "title": "T" }]);
    assert_eq!(check(&["A - T.mp3"], "flac", tracks.clone()), [None]);
    // An unknown format writes an MP3.
    assert!(check(&["A - T.mp3"], "exe", tracks)[0].is_some());
  }

  #[test]
  fn the_case_does_not_count() {
    assert_eq!(
      one("daft punk - AERODYNAMIC.MP3", "Daft Punk", "Aerodynamic").as_deref(),
      Some("daft punk - AERODYNAMIC.MP3")
    );
  }

  #[test]
  fn a_long_name_is_found_cut_or_as_before() {
    let title = "t".repeat(150);
    assert!(one(&format!("A - {}.mp3", "t".repeat(120)), "A", &title).is_some());
    assert!(one(&format!("A - {title}.mp3"), "A", &title).is_some());
    assert!(one(&format!("A - {}.mp3", "t".repeat(119)), "A", &title).is_none());
  }

  #[test]
  fn the_characters_windows_refuses_are_left_out() {
    assert!(one("ACDC - Live.mp3", "AC/DC", "<Live?>:*|\"\\").is_some());
  }

  #[test]
  fn absent_or_mistyped_fields_are_empty() {
    let tracks = json!([{}, { "artist": 3, "title": ["x"] }, null, "text"]);
    let found = check(&["unknown artist - untitled.mp3"], "mp3", tracks);
    assert_eq!(found.len(), 4);
    assert!(found.iter().all(Option::is_some));
  }

  #[test]
  fn without_a_readable_folder_everything_is_missing() {
    let dir = TempDir::new("downloaded-absent");
    let tracks = [json!({ "artist": "A", "title": "T" })];
    assert_eq!(present_files(&dir.join("absent"), "mp3", &tracks), [None]);
    fs::write(dir.join("file"), "x").unwrap();
    assert_eq!(present_files(&dir.join("file"), "mp3", &tracks), [None]);
    fs::create_dir(dir.join("A - T.mp3")).unwrap();
    assert_eq!(present_files(&dir, "mp3", &tracks), [None]);
  }

  #[tokio::test]
  async fn a_folder_too_slow_to_answer_is_given_up() {
    let slow = read_within(Duration::from_millis(10), || {
      std::thread::sleep(Duration::from_millis(200));
      vec![Some("late".to_string())]
    });
    assert!(slow.await.is_empty());
  }

  async fn call(body: impl Into<Bytes>) -> (u16, Value) {
    let params = Params {
      body: body.into(),
      ..Params::default()
    };
    match downloaded(params).await.unwrap() {
      Reply::Json { status, body } => (status, body),
      other => (other.status(), Value::Null),
    }
  }

  #[tokio::test]
  async fn an_empty_wrong_or_oversized_body_is_answered_without_panic() {
    for body in ["", "{}", "[1]", "null", r#"{"format":1,"tracks":"x"}"#] {
      let (status, reply) = call(body).await;
      assert_eq!((status, &reply["files"]), (200, &json!([])), "{body}");
    }
    assert_eq!(call("{").await.0, 400);
    assert_eq!(call(vec![0xff, 0xfe]).await.0, 400);
    assert_eq!(call(vec![b' '; MAX_BODY_BYTES + 1]).await.0, 413);
  }
}

#[cfg(test)]
mod target_tests {
  use super::*;

  #[test]
  fn an_unlisted_url_falls_back_to_a_search() {
    let client = Http::service();
    let target = |url: &str| download_target(&client, url);
    assert_eq!(
      target("https://www.youtube.com/watch?v=abc"),
      "https://www.youtube.com/watch?v=abc"
    );
    // What yt-dlp receives is what was checked, not another reading of the same text.
    assert_eq!(
      target("https://www.youtube.com\\@192.168.1.1/x"),
      "https://www.youtube.com/@192.168.1.1/x"
    );
    for url in [
      "https://user:pw@www.youtube.com/watch?v=abc",
      "http://192.168.1.1/x",
      "https://evil.example/x",
      "--exec=calc",
      "",
      "https://www.deezer.com/track/1",
    ] {
      assert_eq!(target(url), "", "{url}");
    }
  }
}
