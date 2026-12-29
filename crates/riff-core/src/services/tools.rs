use super::ytdlp::set_own_proxy;
use super::*;
use crate::net::system_proxy::SystemProxy;
use crate::persist;
use sha2::Sha256;
use std::collections::VecDeque;
use std::io::{Read, Write};
use tokio::process::Command;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Riff/43.1";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UPDATE_STAMP: &str = ".ytdlp-update-stamp";
const PROXY_PROBE: &str = "https://www.youtube.com/generate_204";
const PROXY_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROXY_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const PROXY_CHECK_PAUSE: Duration = Duration::from_secs(5);

/// A program Riff can download into `<data>/bin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
  YtDlp,
  Ffmpeg,
}

impl Tool {
  pub const ALL: [Self; 2] = [Self::YtDlp, Self::Ffmpeg];

  #[must_use]
  pub const fn name(self) -> &'static str {
    match self {
      Self::YtDlp => "yt-dlp",
      Self::Ffmpeg => "ffmpeg",
    }
  }

  #[must_use]
  pub fn from_name(name: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|tool| tool.name() == name)
  }

  /// Download size in MB (latest releases, 2026-12-23). `None`: no build for this system.
  #[must_use]
  pub fn download_size_mb(self, os: &str, arch: &str) -> Option<u32> {
    let arm = arch == "aarch64";
    Some(match (self, os) {
      (Self::YtDlp, "windows") if arm => 22,
      (Self::YtDlp, "windows") if arch == "x86" => 18,
      (Self::YtDlp, "windows") => 23,
      (Self::YtDlp, "macos") => 37,
      (Self::YtDlp, _) if arm => 40,
      (Self::YtDlp, _) => 41,
      (Self::Ffmpeg, "windows") if arm => 66,
      (Self::Ffmpeg, "windows") => 92,
      (Self::Ffmpeg, "linux") if arm => 54,
      (Self::Ffmpeg, "linux") => 65,
      (Self::Ffmpeg, _) => return None,
    })
  }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolState {
  Installed,
  /// Never installed.
  #[default]
  Missing,
  /// Riff installed it, it is not there any more.
  Gone,
  /// Empty file, or the last launch failed.
  Broken,
}

impl ToolState {
  #[must_use]
  pub const fn name(self) -> &'static str {
    match self {
      Self::Installed => "installed",
      Self::Missing => "missing",
      Self::Gone => "gone",
      Self::Broken => "broken",
    }
  }

  #[must_use]
  pub fn from_name(name: &str) -> Option<Self> {
    [Self::Installed, Self::Missing, Self::Gone, Self::Broken]
      .into_iter()
      .find(|state| state.name() == name)
  }
}

#[derive(Clone)]
pub struct ToolsState {
  status: String,
  tool: String,
  percent: u64,
  error: String,
  ffmpeg_error: String,
  queue: VecDeque<Tool>,
  running: bool,
  launch_failed: [bool; 2],
}

impl Default for ToolsState {
  fn default() -> Self {
    Self::new()
  }
}

impl ToolsState {
  pub fn new() -> Self {
    Self {
      status: "idle".into(),
      tool: String::new(),
      percent: 0,
      error: String::new(),
      ffmpeg_error: String::new(),
      queue: VecDeque::new(),
      running: false,
      launch_failed: [false; 2],
    }
  }

  /// Queues tools behind the running install. `true`: nothing runs, the caller starts the install.
  fn enqueue(&mut self, tools: &[Tool]) -> bool {
    if !self.running {
      self.error.clear();
      self.ffmpeg_error.clear();
      self.tool.clear();
    }
    for &tool in tools {
      let current = self.running && self.tool == tool.name();
      if !current && !self.queue.contains(&tool) {
        self.queue.push_back(tool);
      }
    }
    if self.running {
      return false;
    }
    self.running = !self.queue.is_empty();
    self.status = if self.running { "downloading" } else { "done" }.into();
    self.running
  }

  fn take_next(&mut self) -> Option<Tool> {
    let next = self.queue.pop_front();
    match next {
      Some(tool) => {
        self.tool = tool.name().into();
        self.percent = 0;
      }
      None => {
        self.running = false;
        self.status = if self.error.is_empty() {
          "done"
        } else {
          "error"
        }
        .into();
      }
    }
    next
  }

  fn progress(&self) -> Value {
    json!({
      "status": self.status,
      "tool": self.tool,
      "percent": self.percent,
      "error": self.error,
      "ffmpegError": self.ffmpeg_error
    })
  }
}

fn set_state(core: &Core, f: impl FnOnce(&mut ToolsState)) {
  if let Ok(mut g) = core.tools.lock() {
    f(&mut g);
  }
}

/// Folder of the tools Riff downloads.
#[must_use]
pub fn bin_dir() -> PathBuf {
  paths::resolve_data_dir().join("bin")
}

fn exe_name(name: &str) -> String {
  if cfg!(windows) {
    format!("{name}.exe")
  } else {
    name.to_string()
  }
}

fn mark_path(bin: &Path, tool: Tool) -> PathBuf {
  bin.join(format!(".{}-installed", tool.name()))
}

/// Remembers what was installed, one file name per line: a file missing later was removed by someone else.
fn write_mark(bin: &Path, tool: Tool, files: &[String]) {
  if let Err(e) = persist::write_atomic(&mark_path(bin, tool), files.join("\n").as_bytes()) {
    logging::log_entry("WARN", &format!("{} mark not written: {e}", tool.name()));
  }
}

fn read_mark(bin: &Path, tool: Tool) -> Option<String> {
  let mut text = String::new();
  let _ = File::open(mark_path(bin, tool))
    .ok()?
    .take(16 * 1024)
    .read_to_string(&mut text);
  Some(text)
}

fn state_in(bin: &Path, tool: Tool, found: Option<&Path>, launch_failed: bool) -> ToolState {
  let mark = read_mark(bin, tool);
  let Some(path) = found else {
    return if mark.is_some() {
      ToolState::Gone
    } else {
      ToolState::Missing
    };
  };
  let ours = path.parent() == Some(bin);
  if ours && mark.is_some_and(|files| files.lines().any(|name| !bin.join(name).is_file())) {
    ToolState::Gone
  } else if launch_failed || fs::metadata(path).is_ok_and(|meta| meta.len() == 0) {
    ToolState::Broken
  } else {
    ToolState::Installed
  }
}

/// Local read: no process is launched and no request is sent.
#[must_use]
pub fn tool_state(core: &Core, tool: Tool) -> ToolState {
  let launch_failed = core
    .tools
    .lock()
    .is_ok_and(|g| g.launch_failed[tool as usize]);
  state_in(
    &bin_dir(),
    tool,
    paths::resolve_binary(tool.name()).as_deref(),
    launch_failed,
  )
}

/// Outcome of the last start of a tool's process.
pub(super) fn note_launch(core: &Core, tool: Tool, started: bool) {
  set_state(core, |s| s.launch_failed[tool as usize] = !started);
}

pub async fn tools_status(core: &Core) -> CoreResult {
  let st = core
    .tools
    .lock()
    .map(|g| g.clone())
    .unwrap_or_else(|_| ToolsState::new());
  let [yt_dlp, ffmpeg] = Tool::ALL.map(|tool| tool_state(core, tool));
  let step = if st.tool.is_empty() {
    String::new()
  } else {
    format!("downloading {}", st.tool)
  };
  let installed = |state| state == ToolState::Installed;
  json_response(
    200,
    &json!({
      "ytDlp": installed(yt_dlp),
      "ytdlp": installed(yt_dlp),
      "ffmpeg": installed(ffmpeg),
      "percent": st.percent,
      "step": step,
      "error": st.error,
      "progress": st.progress(),
      "ffmpegOptional": cfg!(target_os = "macos"),
      "ffmpegError": st.ffmpeg_error,
      "states": { "yt-dlp": yt_dlp.name(), "ffmpeg": ffmpeg.name() }
    }),
  )
}

/// `tools`: comma separated names; absent, every tool that is not installed.
pub async fn tools_install(core: &Arc<Core>, params: Params) -> CoreResult {
  let wanted: Vec<Tool> = params.query.get("tools").map_or_else(
    || Tool::ALL.to_vec(),
    |names| names.split(',').filter_map(Tool::from_name).collect(),
  );
  let missing: Vec<Tool> = wanted
    .into_iter()
    .filter(|tool| tool_state(core, *tool) != ToolState::Installed)
    .collect();
  let start = core.tools.lock().is_ok_and(|mut g| g.enqueue(&missing));
  if start {
    tokio::spawn(install_queued(core.clone()));
  }
  json_response(200, &json!({ "started": true }))
}

pub async fn proxy_test(method: Method, params: Params) -> CoreResult {
  let body = &params.body;
  if method != Method::Post {
    return text_response(404, "Not found");
  }
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let payload = serde_json::from_slice::<Value>(body).unwrap_or_else(|_| json!({}));
  let proxy_url = value_to_string(payload.get("proxyUrl"));
  let t0 = now_millis();
  match probe_proxy(&proxy_url, PROXY_PROBE).await {
    Ok(()) => json_response(
      200,
      &json!({ "success": true, "pingMs": now_millis().saturating_sub(t0) }),
    ),
    Err(error) => json_response(200, &json!({ "success": false, "error": error })),
  }
}

/// Asks `target` through the proxy at `address` only: the way Riff would take, with nothing to install.
async fn probe_proxy(address: &str, target: &str) -> Result<(), &'static str> {
  let proxy = Arc::new(SystemProxy::typed(address));
  let sent = Http::through(Arc::clone(&proxy))
    .get(target)
    .timeout(PROXY_PROBE_TIMEOUT)
    .send()
    .await;
  match sent {
    Ok(answer) if answer.status().is_success() => Ok(()),
    _ => Err(proxy.trouble().unwrap_or("Proxy test failed")),
  }
}

// ---------------------------------------------------------------------------
// Installation of yt-dlp and ffmpeg in <data>\bin
// ---------------------------------------------------------------------------

fn yt_dlp_asset(os: &str, arch: &str) -> &'static str {
  match (os, arch) {
    ("windows", "aarch64") => "yt-dlp_arm64.exe",
    ("windows", "x86") => "yt-dlp_x86.exe",
    ("windows", _) => "yt-dlp.exe",
    ("macos", _) => "yt-dlp_macos",
    (_, "aarch64") => "yt-dlp_linux_aarch64",
    _ => "yt-dlp_linux",
  }
}

// The shared Windows build is less than half the size of the static one.
fn ffmpeg_asset(os: &str, arch: &str) -> Option<String> {
  let a = if arch == "aarch64" { "arm64" } else { "64" };
  match os {
    "windows" => Some(format!("ffmpeg-master-latest-win{a}-gpl-shared.zip")),
    "linux" => Some(format!("ffmpeg-master-latest-linux{a}-gpl.tar.xz")),
    _ => None,
  }
}

fn expected_hash(sums: &str, file_name: &str) -> Option<String> {
  static RE: OnceLock<Regex> = OnceLock::new();
  let re =
    RE.get_or_init(|| Regex::new(r"(?i)^([a-f0-9]{64})\s+\*?(?:\./)?(.+)$").expect("regex sha"));
  sums.lines().find_map(|line| {
    let c = re.captures(line.trim())?;
    (c[2].trim() == file_name).then(|| c[1].to_lowercase())
  })
}

fn download_client() -> Http {
  Http::tools(UA)
}

fn make_command(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> Command {
  let mut c = Command::new(program);
  c.args(args)
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
  #[cfg(windows)]
  c.creation_flags(CREATE_NO_WINDOW);
  c
}

async fn run_command(mut cmd: Command, label: &str, timeout_ms: u64) -> Result<(), String> {
  cmd
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());
  let child = cmd.spawn().map_err(|e| {
    logging::log_entry("ERROR", &format!("{label} spawn error: {e}"));
    e.to_string()
  })?;
  let out = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output())
    .await
    .map_err(|_| format!("{label} timed out"))?
    .map_err(|e| e.to_string())?;
  if out.status.success() {
    return Ok(());
  }
  let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
  let tail: Vec<&str> = stderr.lines().collect();
  let tail = tail[tail.len().saturating_sub(20)..].join("\n");
  logging::log_entry(
    "ERROR",
    &format!("{label} exited with {:?}: {tail}", out.status.code()),
  );
  if stderr.is_empty() {
    Err(format!(
      "{label} exited with {}",
      out.status.code().unwrap_or(-1)
    ))
  } else {
    Err(stderr)
  }
}

// Shown to the user (translation keys): the details, which may quote the network answer, go to the log.
const DOWNLOAD_FAILED: &str = "The download failed. Check your connection.";
const BAD_CHECKSUM: &str = "The downloaded file is damaged (checksum mismatch).";
const WRITE_FAILED: &str =
  "Riff could not write in its tools folder. An antivirus may be blocking it.";
const UNPACK_FAILED: &str = "The archive could not be unpacked.";
const NO_FFMPEG_BUILD: &str = "No ffmpeg build for this system. Install ffmpeg with your package manager (for macOS: brew install ffmpeg).";

/// `(message for the user, detail for the log)`.
type InstallError = (&'static str, String);

fn failed(shown: &'static str) -> impl Fn(String) -> InstallError {
  move |detail| (shown, detail)
}

// On 2026-11-02: 39 MB for the largest yt-dlp, 192 MB for the largest ffmpeg archive.
const MAX_BINARY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: u64 = 1024 * 1024;
const MAX_BUNDLE_FILES: usize = 64;
const MAX_BUNDLE_BYTES: u64 = 1024 * 1024 * 1024;
const YT_DLP_CHECK_INTERVAL_MS: u64 = 24 * 3600 * 1000;

fn yt_dlp_check_due(enabled: bool, last_check: Option<u64>, now: u64) -> bool {
  enabled && last_check.is_none_or(|last| last > now || now - last >= YT_DLP_CHECK_INTERVAL_MS)
}

// `:` is a Windows drive (`C:`) or a hidden NTFS stream (`a.exe:b`). Both separators are tested whatever the OS.
fn is_safe_archive_path(name: &str) -> bool {
  !name.starts_with(['/', '\\'])
    && !name.contains([':', '\0'])
    && !name.split(['/', '\\']).any(|part| part == "..")
}

async fn command_stdout(mut cmd: Command, label: &str, timeout_ms: u64) -> Result<String, String> {
  cmd
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());
  let child = cmd.spawn().map_err(|e| e.to_string())?;
  let out = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait_with_output())
    .await
    .map_err(|_| format!("{label} timed out"))?
    .map_err(|e| e.to_string())?;
  if !out.status.success() {
    return Err(format!(
      "{label} exited with {}",
      out.status.code().unwrap_or(-1)
    ));
  }
  Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn get_text(client: &Http, url: &str) -> Result<String, String> {
  let resp = client
    .get(url)
    .timeout(Duration::from_secs(25))
    .max_bytes(MAX_CHECKSUMS_BYTES)
    .send()
    .await
    .map_err(|e| e.to_string())?;
  if !resp.status().is_success() {
    return Err(format!("HTTP {} for {url}", resp.status().as_u16()));
  }
  resp.text().await.map_err(|e| e.to_string())
}

fn hash_file(path: &Path) -> Result<String, String> {
  hash_reader(File::open(path).map_err(|e| e.to_string())?)
}

fn hash_reader(mut reader: impl std::io::Read) -> Result<String, String> {
  let mut hasher = Sha256::new();
  let mut buf = [0u8; 64 * 1024];
  loop {
    let n = match reader.read(&mut buf) {
      Ok(0) => break,
      Ok(n) => n,
      Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
      Err(e) => return Err(e.to_string()),
    };
    hasher.update(&buf[..n]);
  }
  let digest = hasher.finalize();
  Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

enum DownloadFailure {
  /// No point retrying: origin refused or file too large.
  Fatal(String),
  Retry(String),
}

fn network_failure(err: &net::Error) -> DownloadFailure {
  if err.is_blocked() || matches!(err, net::Error::TooLarge { .. }) {
    DownloadFailure::Fatal(err.to_string())
  } else {
    DownloadFailure::Retry(err.to_string())
  }
}

async fn try_download(
  core: &Core,
  client: &Http,
  url: &str,
  dest: &Path,
  existing: u64,
  max_bytes: u64,
) -> Result<(), DownloadFailure> {
  let retry = |e: std::io::Error| DownloadFailure::Retry(e.to_string());
  let mut req = client.get(url).streaming().max_bytes(max_bytes);
  if existing > 0 {
    req = req.header(header::RANGE, format!("bytes={existing}-"));
  }
  let mut resp = req.send().await.map_err(|e| network_failure(&e))?;
  let status = resp.status().as_u16();
  if status != 200 && status != 206 {
    return Err(DownloadFailure::Retry(format!("HTTP {status} for {url}")));
  }
  let partial = status == 206;
  let mut done = if partial { existing } else { 0 };
  let total = resp.content_length().filter(|n| *n > 0).map(|n| n + done);
  if total.is_some_and(|t| t > max_bytes) {
    return Err(DownloadFailure::Fatal(format!(
      "download larger than {max_bytes} bytes"
    )));
  }
  let mut opts = fs::OpenOptions::new();
  opts.create(true);
  if partial {
    opts.append(true);
  } else {
    opts.write(true).truncate(true);
  }
  let mut file = opts.open(dest).map_err(retry)?;
  while let Some(chunk) = resp.chunk().await.map_err(|e| network_failure(&e))? {
    file.write_all(&chunk).map_err(retry)?;
    done += chunk.len() as u64;
    if done > max_bytes {
      return Err(DownloadFailure::Fatal(format!(
        "download larger than {max_bytes} bytes"
      )));
    }
    if let Some(t) = total {
      set_state(core, |s| s.percent = (done * 100 / t).min(99));
    }
  }
  set_state(core, |s| s.percent = 100);
  Ok(())
}

// Resume by Range (5 attempts). Returns the SHA-256 of the file.
async fn download_file(
  core: &Core,
  client: &Http,
  url: &str,
  dest: &Path,
  max_bytes: u64,
) -> Result<String, String> {
  let _ = fs::remove_file(dest);
  let mut last_err = "Download failed".to_string();
  for attempt in 0..5u64 {
    let existing = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    match try_download(core, client, url, dest, existing, max_bytes).await {
      Ok(()) => return hash_file(dest),
      Err(DownloadFailure::Fatal(e)) => {
        let _ = fs::remove_file(dest);
        return Err(e);
      }
      Err(DownloadFailure::Retry(e)) => {
        last_err = e;
        tokio::time::sleep(Duration::from_millis(1200 * (attempt + 1))).await;
      }
    }
  }
  Err(last_err)
}

#[cfg(unix)]
fn make_executable(path: &Path) {
  use std::os::unix::fs::PermissionsExt;
  let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) {}

async fn install_yt_dlp(core: &Core, client: &Http) -> Result<(), InstallError> {
  let asset = yt_dlp_asset(std::env::consts::OS, std::env::consts::ARCH);
  let base = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
  let sums = get_text(client, &format!("{base}/SHA2-256SUMS"))
    .await
    .map_err(failed(DOWNLOAD_FAILED))?;
  let want = expected_hash(&sums, asset).ok_or_else(|| {
    (
      DOWNLOAD_FAILED,
      format!("No checksum published for {asset}"),
    )
  })?;
  let bin = bin_dir();
  let file_name = exe_name("yt-dlp");
  let target = bin.join(&file_name);
  let tmp = PathBuf::from(format!("{}.download", target.display()));
  let got = download_file(
    core,
    client,
    &format!("{base}/{asset}"),
    &tmp,
    MAX_BINARY_BYTES,
  )
  .await
  .map_err(failed(DOWNLOAD_FAILED))?;
  if got != want {
    let _ = fs::remove_file(&tmp);
    return Err((BAD_CHECKSUM, "yt-dlp checksum mismatch".into()));
  }
  make_executable(&tmp);
  persist::rename_retry(&tmp, &target).map_err(|e| (WRITE_FAILED, e.to_string()))?;
  write_mark(&bin, Tool::YtDlp, &[file_name]);
  Ok(())
}

// Through a temporary name: a file under its final name is always whole.
fn copy_in_place(source: &Path, dest: &Path) -> Result<(), String> {
  let part = PathBuf::from(format!("{}.part", dest.display()));
  let done = fs::copy(source, &part).and_then(|_| {
    make_executable(&part);
    persist::rename_retry(&part, dest)
  });
  done.map_err(|e| {
    let _ = fs::remove_file(&part);
    format!("{}: {e}", dest.display())
  })
}

/// Copies ffmpeg, ffprobe and, under Windows, the libraries next to them from the unpacked archive. Returns their
/// names. Libraries first and `ffmpeg` last: an interrupted copy never leaves it without what it loads.
fn install_bundle(work: &Path, bin: &Path, os: &str) -> Result<Vec<String>, InstallError> {
  let exe = |name: &str| {
    if os == "windows" {
      format!("{name}.exe")
    } else {
      name.to_string()
    }
  };
  let (ffmpeg, ffprobe) = (exe("ffmpeg"), exe("ffprobe"));
  let found = find_file(work, &ffmpeg).ok_or_else(|| {
    (
      UNPACK_FAILED,
      format!("{ffmpeg} not found inside the archive"),
    )
  })?;
  let source = found.parent().unwrap_or(work);
  let mut names = Vec::new();
  if os == "windows" {
    let entries = fs::read_dir(source).map_err(|e| (UNPACK_FAILED, e.to_string()))?;
    for entry in entries.flatten() {
      let name = entry.file_name().to_string_lossy().into_owned();
      // `file_type` does not follow symbolic links, which could point outside the archive.
      if entry.file_type().is_ok_and(|t| t.is_file()) && name.to_ascii_lowercase().ends_with(".dll")
      {
        names.push(name);
      }
    }
    names.sort();
  }
  names.extend([ffprobe.clone(), ffmpeg.clone()]);
  let mut total = 0u64;
  for name in &names {
    let meta = fs::symlink_metadata(source.join(name))
      .ok()
      .filter(std::fs::Metadata::is_file)
      .ok_or_else(|| {
        (
          UNPACK_FAILED,
          format!("{name} not found inside the archive"),
        )
      })?;
    total = total.saturating_add(meta.len());
  }
  if names.len() > MAX_BUNDLE_FILES || total > MAX_BUNDLE_BYTES {
    let detail = format!("archive too large: {} files, {total} bytes", names.len());
    return Err((UNPACK_FAILED, detail));
  }
  // A former copy must not stay next to half of the new libraries.
  for name in [&ffmpeg, &ffprobe] {
    match fs::remove_file(bin.join(name)) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
        return Err((WRITE_FAILED, format!("{name}: {e}")));
      }
      _ => {}
    }
  }
  for name in &names {
    copy_in_place(&source.join(name), &bin.join(name)).map_err(failed(WRITE_FAILED))?;
  }
  Ok(names)
}

fn find_file(dir: &Path, file_name: &str) -> Option<PathBuf> {
  for entry in fs::read_dir(dir).ok()?.flatten() {
    let path = entry.path();
    if entry.file_type().is_ok_and(|t| t.is_dir()) {
      if let Some(hit) = find_file(&path, file_name) {
        return Some(hit);
      }
    } else if entry.file_name().to_string_lossy() == file_name
      && entry.file_type().is_ok_and(|t| t.is_file())
    {
      // A symbolic link in the archive could point to a file outside the extraction folder.
      return Some(path);
    }
  }
  None
}

// Windows bsdtar (System32) also reads zips and is much faster than Expand-Archive.
// Run from the archive folder with a relative name (an absolute "C:" is taken for a host by GNU tar).
fn windows_tar_command(archive: &Path, args: &[&str]) -> Command {
  let sys_tar = Path::new(r"C:\Windows\System32\tar.exe");
  let tar = if sys_tar.exists() {
    sys_tar
  } else {
    Path::new("tar.exe")
  };
  let file_name = archive
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  let mut full_args = vec!["-f", file_name.as_str()];
  full_args.extend_from_slice(args);
  let mut cmd = make_command(tar, &full_args);
  if let Some(parent) = archive.parent() {
    cmd.current_dir(parent);
  }
  cmd
}

async fn list_archive(archive: &Path) -> Result<String, String> {
  let archive_s = archive.to_string_lossy().into_owned();
  if !cfg!(windows) {
    return command_stdout(make_command("tar", &["-tf", &archive_s]), "tar", 60_000).await;
  }
  if let Ok(listing) =
    command_stdout(windows_tar_command(archive, &["-t"]), "tar.exe", 60_000).await
  {
    return Ok(listing);
  }
  let script = format!(
    "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[IO.Compression.ZipFile]::OpenRead('{}'); $z.Entries.FullName; $z.Dispose()",
    archive_s.replace('\'', "''")
  );
  command_stdout(
    make_command(
      "powershell.exe",
      &["-NoProfile", "-NonInteractive", "-Command", &script],
    ),
    "powershell.exe",
    60_000,
  )
  .await
}

// Nothing is extracted if a single entry leaves the target folder (zip slip).
async fn extract_archive(archive: &Path, work: &Path) -> Result<(), String> {
  let listing = list_archive(archive)
    .await
    .map_err(|e| format!("Could not read archive: {e}"))?;
  if let Some(bad) = listing.lines().find(|name| !is_safe_archive_path(name)) {
    return Err(format!("Archive refused, unsafe path: {bad}"));
  }
  let archive_s = archive.to_string_lossy().into_owned();
  let work_s = work.to_string_lossy().into_owned();
  if !cfg!(windows) {
    return run_command(
      make_command("tar", &["-xf", &archive_s, "-C", &work_s]),
      "tar",
      600_000,
    )
    .await;
  }
  if let Err(first) = run_command(
    windows_tar_command(archive, &["-x", "-C", &work_s]),
    "tar.exe",
    600_000,
  )
  .await
  {
    let script = format!(
      "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
      archive_s.replace('\'', "''"),
      work_s.replace('\'', "''")
    );
    run_command(
      make_command(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
      ),
      "powershell.exe",
      600_000,
    )
    .await
    .map_err(|e| format!("Failed to extract archive: {first}; {e}"))?;
  }
  Ok(())
}

async fn install_ffmpeg(core: &Core, client: &Http) -> Result<(), InstallError> {
  let Some(asset) = ffmpeg_asset(std::env::consts::OS, std::env::consts::ARCH) else {
    return Err((NO_FFMPEG_BUILD, NO_FFMPEG_BUILD.into()));
  };
  let base = "https://github.com/yt-dlp/FFmpeg-Builds/releases/latest/download";
  let sums = get_text(client, &format!("{base}/checksums.sha256"))
    .await
    .map_err(failed(DOWNLOAD_FAILED))?;
  let want = expected_hash(&sums, &asset).ok_or_else(|| {
    (
      DOWNLOAD_FAILED,
      format!("No checksum published for {asset}"),
    )
  })?;
  let archive = std::env::temp_dir().join(format!("riff-{asset}"));
  let got = download_file(
    core,
    client,
    &format!("{base}/{asset}"),
    &archive,
    MAX_ARCHIVE_BYTES,
  )
  .await
  .map_err(failed(DOWNLOAD_FAILED))?;
  if got != want {
    let _ = fs::remove_file(&archive);
    return Err((BAD_CHECKSUM, "ffmpeg checksum mismatch".into()));
  }
  let work = std::env::temp_dir().join(format!(
    "riff-ffmpeg-{}-{}",
    std::process::id(),
    now_millis()
  ));
  let result = async {
    fs::create_dir_all(&work).map_err(|e| (UNPACK_FAILED, e.to_string()))?;
    extract_archive(&archive, &work)
      .await
      .map_err(failed(UNPACK_FAILED))?;
    let bin = bin_dir();
    let names = install_bundle(&work, &bin, std::env::consts::OS)?;
    write_mark(&bin, Tool::Ffmpeg, &names);
    Ok(())
  }
  .await;
  let _ = fs::remove_dir_all(&work);
  let _ = fs::remove_file(&archive);
  result
}

/// Installs the queued tools one after the other; the failure of one does not stop the next.
async fn install_queued(core: Arc<Core>) {
  let _ = fs::create_dir_all(bin_dir());
  let client = download_client();
  while let Some(tool) = core.tools.lock().ok().and_then(|mut g| g.take_next()) {
    let result = match tool {
      Tool::YtDlp => install_yt_dlp(&core, &client).await,
      Tool::Ffmpeg => install_ffmpeg(&core, &client).await,
    };
    match result {
      Ok(()) => note_launch(&core, tool, true),
      Err((shown, detail)) => {
        logging::log_entry(
          "ERROR",
          &format!("Tool download failed: {}: {detail}", tool.name()),
        );
        set_state(&core, |s| {
          if tool == Tool::Ffmpeg && cfg!(target_os = "macos") {
            s.ffmpeg_error = shown.into();
          } else if s.error.is_empty() {
            s.error = shown.into();
          }
        });
      }
    }
  }
}

/// Notes the time of this check for the next launches.
fn write_stamp(stamp: &Path) {
  let _ = persist::write_atomic(stamp, now_millis().to_string().as_bytes());
}

/// Checks for an update of the yt-dlp installed in `<data>/bin`: the only automatic request of Riff.
/// At most once per 24 h, even on failure, can be disabled (`ytdlpAutoUpdate` in `config.json`).
/// To call after the first screen, never at core startup.
pub async fn update_yt_dlp_if_managed(core: Arc<Core>) {
  let Some(bin) = paths::resolve_binary("yt-dlp") else {
    return;
  };
  let dir = bin_dir();
  if bin.parent() != Some(dir.as_path()) {
    return;
  }
  let stamp = dir.join(UPDATE_STAMP);
  let last_check = fs::read_to_string(&stamp)
    .ok()
    .and_then(|text| text.trim().parse::<u64>().ok());
  if !yt_dlp_check_due(config::yt_dlp_auto_update(), last_check, now_millis()) {
    return;
  }
  write_stamp(&stamp);
  net::record_external("github.com");
  let bin_s = bin.to_string_lossy().into_owned();
  let mut update = make_command(&bin, &["-U"]);
  set_own_proxy(&mut update, core.net.system_proxy.as_deref());
  if let Err(e) = run_command(update, &bin_s, 120_000).await {
    logging::log_entry("ERROR", &format!("yt-dlp update failed: {e}"));
    return;
  }
  if !bin.exists() {
    logging::log_entry("WARN", "yt-dlp disappeared after self-update, reinstalling");
    if let Err((_, e)) = install_yt_dlp(&core, &download_client()).await {
      logging::log_entry("ERROR", &format!("yt-dlp reinstall failed: {e}"));
    }
  }
}

/// Whether the proxy of YouTube takes a connection. Asked twice: a local proxy often starts along with Riff at
/// sign-in.
pub async fn proxy_check(core: &Core) -> CoreResult {
  let alive = match &core.net.system_proxy {
    Some(proxy) => {
      proxy.answers(PROXY_CHECK_TIMEOUT).await || {
        tokio::time::sleep(PROXY_CHECK_PAUSE).await;
        proxy.answers(PROXY_CHECK_TIMEOUT).await
      }
    }
    None => true,
  };
  json_response(200, &json!({ "alive": alive }))
}

#[cfg(test)]
mod tests {
  use super::*;

  /// SHA-256 of "abc" (FIPS 180-4, annex B.1).
  const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

  /// Local proxy that answers one request with `reply` and hands over what it was asked.
  async fn proxy_saying(reply: &'static str) -> (u16, tokio::sync::oneshot::Receiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let mut buf = [0u8; 4096];
      let n = stream.read(&mut buf).await.unwrap_or(0);
      let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
      let _ = stream.write_all(reply.as_bytes()).await;
      let _ = stream.shutdown().await;
    });
    (port, rx)
  }

  #[tokio::test]
  async fn the_proxy_test_asks_youtube_through_the_typed_address_only() {
    const PAGE: &str = "http://www.youtube.com/generate_204";
    for (reply, result) in [
      (
        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
        Ok(()),
      ),
      (
        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
        Err("Proxy test failed"),
      ),
      (
        "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n",
        Err("The proxy asks for a user name and a password"),
      ),
    ] {
      let (port, seen) = proxy_saying(reply).await;
      let address = format!("u:secret@127.0.0.1:{port}");
      assert_eq!(probe_proxy(&address, PAGE).await, result);
      let head = seen.await.unwrap();
      assert!(head.starts_with(&format!("GET {PAGE} HTTP/1.1")), "{head}");
    }
    // The real page is asked for through a tunnel: the proxy resolves its name.
    let (port, seen) = proxy_saying("HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
    let refused = probe_proxy(&format!("127.0.0.1:{port}"), PROXY_PROBE).await;
    assert_eq!(refused, Err("Proxy test failed"));
    assert!(
      seen
        .await
        .unwrap()
        .starts_with("CONNECT www.youtube.com:443 ")
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    for (address, error) in [
      (format!("127.0.0.1:{port}"), "The proxy does not answer"),
      (
        "not a proxy".to_string(),
        "The proxy address cannot be read",
      ),
      (String::new(), "The proxy address cannot be read"),
    ] {
      assert_eq!(
        probe_proxy(&address, PROXY_PROBE).await,
        Err(error),
        "{address}"
      );
    }
  }

  #[test]
  fn hash_file_matches_the_known_digest() {
    let dir = crate::test_temp::TempDir::new("core-hash-file");
    let path = dir.join("abc.bin");
    std::fs::write(&path, b"abc").unwrap();
    assert_eq!(hash_file(&path).as_deref(), Ok(ABC_SHA256));
    assert!(hash_file(&dir.join("absent.bin")).is_err());
  }

  #[test]
  fn hash_reader_retries_after_an_interruption() {
    struct Flaky<'a> {
      interrupted: bool,
      rest: &'a [u8],
    }
    impl std::io::Read for Flaky<'_> {
      fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !std::mem::replace(&mut self.interrupted, true) {
          return Err(std::io::ErrorKind::Interrupted.into());
        }
        self.rest.read(buf)
      }
    }
    let reader = Flaky {
      interrupted: false,
      rest: b"abc",
    };
    assert_eq!(hash_reader(reader).as_deref(), Ok(ABC_SHA256));
  }

  #[test]
  fn the_yt_dlp_check_is_due_at_most_once_per_day_and_can_be_disabled() {
    let day = 24 * 3600 * 1000;
    let now = 10 * day;
    assert!(yt_dlp_check_due(true, None, now));
    assert!(!yt_dlp_check_due(false, None, now));
    assert!(!yt_dlp_check_due(true, Some(now - day + 1), now));
    assert!(yt_dlp_check_due(true, Some(now - day), now));
    assert!(!yt_dlp_check_due(false, Some(now - day), now));
    // Clock set back: the file is in the future, the check does not stay blocked.
    assert!(yt_dlp_check_due(true, Some(now + day), now));
  }

  #[test]
  fn asset_names_follow_the_system() {
    let ffmpeg = |os, arch| ffmpeg_asset(os, arch);
    assert_eq!(
      ffmpeg("windows", "x86_64").as_deref(),
      Some("ffmpeg-master-latest-win64-gpl-shared.zip")
    );
    assert_eq!(
      ffmpeg("windows", "aarch64").as_deref(),
      Some("ffmpeg-master-latest-winarm64-gpl-shared.zip")
    );
    assert_eq!(
      ffmpeg("linux", "x86_64").as_deref(),
      Some("ffmpeg-master-latest-linux64-gpl.tar.xz")
    );
    assert_eq!(
      ffmpeg("linux", "aarch64").as_deref(),
      Some("ffmpeg-master-latest-linuxarm64-gpl.tar.xz")
    );
    assert_eq!(ffmpeg("macos", "aarch64"), None);
    assert_eq!(yt_dlp_asset("windows", "x86_64"), "yt-dlp.exe");
    assert_eq!(yt_dlp_asset("windows", "aarch64"), "yt-dlp_arm64.exe");
    assert_eq!(yt_dlp_asset("windows", "x86"), "yt-dlp_x86.exe");
    assert_eq!(yt_dlp_asset("macos", "aarch64"), "yt-dlp_macos");
    assert_eq!(yt_dlp_asset("linux", "aarch64"), "yt-dlp_linux_aarch64");
    assert_eq!(yt_dlp_asset("linux", "x86_64"), "yt-dlp_linux");
    assert_eq!(Tool::Ffmpeg.download_size_mb("windows", "x86_64"), Some(92));
    assert_eq!(
      Tool::Ffmpeg.download_size_mb("windows", "aarch64"),
      Some(66)
    );
    assert_eq!(Tool::Ffmpeg.download_size_mb("macos", "aarch64"), None);
    assert_eq!(Tool::YtDlp.download_size_mb("windows", "x86_64"), Some(23));
    assert_eq!(Tool::YtDlp.download_size_mb("macos", "aarch64"), Some(37));
  }

  #[test]
  fn a_tool_is_missing_gone_broken_or_installed() {
    let bin = crate::test_temp::TempDir::new("core-tool-state");
    let tool = bin.join("yt-dlp");
    let state = |found: Option<&Path>, failed| state_in(&bin, Tool::YtDlp, found, failed);
    assert_eq!(state(None, false), ToolState::Missing);
    write_mark(&bin, Tool::YtDlp, &["yt-dlp".to_string()]);
    assert_eq!(state(None, false), ToolState::Gone);
    fs::write(&tool, b"").unwrap();
    assert_eq!(state(Some(&tool), false), ToolState::Broken);
    fs::write(&tool, b"binary").unwrap();
    assert_eq!(state(Some(&tool), false), ToolState::Installed);
    assert_eq!(state(Some(&tool), true), ToolState::Broken);
    // `yt-dlp -U` puts another file at the same place.
    fs::remove_file(&tool).unwrap();
    fs::write(&tool, b"newer binary").unwrap();
    assert_eq!(state(Some(&tool), false), ToolState::Installed);
    // A copy of the user, outside Riff's folder, does not depend on what Riff installed.
    let elsewhere = crate::test_temp::TempDir::new("core-tool-elsewhere");
    let own = elsewhere.join("yt-dlp");
    fs::write(&own, b"binary").unwrap();
    fs::remove_file(&tool).unwrap();
    assert_eq!(state(Some(&own), false), ToolState::Installed);
  }

  #[test]
  fn a_library_removed_from_riffs_folder_makes_ffmpeg_gone() {
    let bin = crate::test_temp::TempDir::new("core-tool-library");
    let names = ["avcodec-62.dll", "ffprobe", "ffmpeg"].map(String::from);
    for name in &names {
      fs::write(bin.join(name), b"binary").unwrap();
    }
    write_mark(&bin, Tool::Ffmpeg, &names);
    let found = bin.join("ffmpeg");
    let state = || state_in(&bin, Tool::Ffmpeg, Some(&found), false);
    assert_eq!(state(), ToolState::Installed);
    fs::remove_file(bin.join("avcodec-62.dll")).unwrap();
    assert_eq!(state(), ToolState::Gone);
  }

  #[test]
  fn a_request_during_an_install_is_queued_and_not_lost() {
    let mut state = ToolsState::new();
    assert!(state.enqueue(&[Tool::YtDlp]), "the install starts");
    assert_eq!(state.status, "downloading");
    assert_eq!(state.take_next(), Some(Tool::YtDlp));
    assert!(
      !state.enqueue(&[Tool::YtDlp, Tool::Ffmpeg]),
      "already running"
    );
    assert!(!state.enqueue(&[Tool::Ffmpeg]));
    assert_eq!(state.take_next(), Some(Tool::Ffmpeg));
    assert_eq!(state.take_next(), None);
    assert_eq!(state.status, "done");
    assert!(!state.enqueue(&[]), "nothing to install");
    assert_eq!(state.status, "done");
    assert!(state.enqueue(&[Tool::Ffmpeg]));
  }

  /// `root/bin` as an unpacked shared build, plus files that must stay in the archive.
  fn shared_build(root: &Path) -> PathBuf {
    let top = root.join("ffmpeg-master-latest-win64-gpl-shared");
    for name in [
      "bin/ffmpeg.exe",
      "bin/ffprobe.exe",
      "bin/ffplay.exe",
      "bin/avcodec-62.dll",
      "bin/swscale-9.DLL",
      "include/other.dll",
      "doc/readme.txt",
    ] {
      let path = top.join(name);
      fs::create_dir_all(path.parent().unwrap()).unwrap();
      fs::write(path, name).unwrap();
    }
    top.join("bin")
  }

  fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
      .unwrap()
      .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    names.sort();
    names
  }

  const SHARED_FILES: [&str; 4] = [
    "avcodec-62.dll",
    "ffmpeg.exe",
    "ffprobe.exe",
    "swscale-9.DLL",
  ];

  #[test]
  fn a_shared_build_copies_the_executables_and_their_libraries_only() {
    let dir = crate::test_temp::TempDir::new("core-bundle");
    let (work, bin) = (dir.join("work"), dir.join("bin"));
    let source = shared_build(&work);
    fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(source.join("ffplay.exe"), source.join("link.dll")).unwrap();
    // Creating one takes a privilege under Windows.
    #[cfg(not(unix))]
    drop(source);
    let copied = install_bundle(&work, &bin, "windows").unwrap();
    assert_eq!(
      copied.last().map(String::as_str),
      Some("ffmpeg.exe"),
      "ffmpeg comes last"
    );
    assert!(copied.iter().position(|n| n.ends_with(".dll")) < Some(2));
    assert_eq!(file_names(&bin), SHARED_FILES);
  }

  #[test]
  fn an_interrupted_copy_leaves_no_ffmpeg() {
    let dir = crate::test_temp::TempDir::new("core-bundle-stop");
    let (work, bin) = (dir.join("work"), dir.join("bin"));
    shared_build(&work);
    fs::create_dir_all(bin.join("swscale-9.DLL").join("in the way")).unwrap();
    fs::write(bin.join("ffmpeg.exe"), b"former").unwrap();
    assert!(install_bundle(&work, &bin, "windows").is_err());
    assert!(!bin.join("ffmpeg.exe").exists());
    assert!(file_names(&bin).iter().all(|n| !n.ends_with(".part")));
  }

  #[cfg(any(windows, target_os = "macos"))]
  #[tokio::test]
  async fn a_shared_archive_is_unpacked_and_installed() {
    let dir = test_dir("shared");
    let archive = dir.join("ffmpeg.zip");
    write_zip(
      &archive,
      &[
        "build/bin/ffmpeg.exe",
        "build/bin/ffprobe.exe",
        "build/bin/avcodec-62.dll",
        "build/bin/swscale-9.DLL",
        "build/bin/ffplay.exe",
        "build/LICENSE.txt",
      ],
    );
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    extract_archive(&archive, &dir.join("work")).await.unwrap();
    install_bundle(&dir.join("work"), &bin, "windows").unwrap();
    assert_eq!(file_names(&bin), SHARED_FILES);
  }

  #[test]
  fn unsafe_archive_paths_are_detected() {
    for name in [
      "../evil.exe",
      "..\\evil.exe",
      "a/../../evil.exe",
      "a\\..\\..\\evil.exe",
      "/etc/passwd",
      "\\evil.exe",
      "C:\\evil.exe",
      "C:/evil.exe",
      "..",
      "a/..",
    ] {
      assert!(!is_safe_archive_path(name), "{name} should be refused");
    }
    for name in [
      "ffmpeg-master/bin/ffmpeg.exe",
      "bin\\ffprobe.exe",
      "a..b/c",
      "./bin/ffmpeg",
      "dir/",
    ] {
      assert!(is_safe_archive_path(name), "{name} should be accepted");
    }
  }

  /// Writes a minimal uncompressed zip containing one file per name.
  #[cfg(any(windows, target_os = "macos"))]
  fn write_zip(path: &Path, names: &[&str]) {
    let mut local = Vec::new();
    let mut central = Vec::new();
    let content = b"contenu";
    let mut crc = flate2::Crc::new();
    crc.update(content);
    let crc = crc.sum();
    let size = content.len() as u32;
    for name in names {
      let offset = local.len() as u32;
      let name_len = name.len() as u16;
      local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
      for v in [20u16, 0, 0, 0, 0x21] {
        local.extend_from_slice(&v.to_le_bytes());
      }
      for v in [crc, size, size] {
        local.extend_from_slice(&v.to_le_bytes());
      }
      local.extend_from_slice(&name_len.to_le_bytes());
      local.extend_from_slice(&0u16.to_le_bytes());
      local.extend_from_slice(name.as_bytes());
      local.extend_from_slice(content);

      central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
      for v in [20u16, 20, 0, 0, 0, 0x21] {
        central.extend_from_slice(&v.to_le_bytes());
      }
      for v in [crc, size, size] {
        central.extend_from_slice(&v.to_le_bytes());
      }
      central.extend_from_slice(&name_len.to_le_bytes());
      for v in [0u16, 0, 0, 0] {
        central.extend_from_slice(&v.to_le_bytes());
      }
      central.extend_from_slice(&0u32.to_le_bytes());
      central.extend_from_slice(&offset.to_le_bytes());
      central.extend_from_slice(name.as_bytes());
    }
    let (central_offset, central_size) = (local.len() as u32, central.len() as u32);
    let count = names.len() as u16;
    let mut out = local;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    for v in [0u16, 0, count, count] {
      out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    fs::write(path, out).unwrap();
  }

  #[cfg(any(windows, target_os = "macos"))]
  fn test_dir(name: &str) -> crate::test_temp::TempDir {
    let dir = crate::test_temp::TempDir::new(&format!("tools-test-{name}"));
    fs::create_dir_all(dir.join("work")).unwrap();
    dir
  }

  #[cfg(windows)]
  #[tokio::test]
  async fn a_trapped_archive_is_refused_and_extracts_nothing() {
    for (case, entry) in [
      ("slash", "../evil.exe"),
      ("backslash", "..\\evil.exe"),
      ("absolute", "C:/evil.exe"),
    ] {
      let dir = test_dir(case);
      let archive = dir.join("trap.zip");
      write_zip(&archive, &["bin/ffmpeg.exe", entry]);
      let err = extract_archive(&archive, &dir.join("work"))
        .await
        .expect_err(entry);
      assert!(err.contains("unsafe path"), "{entry} : {err}");
      assert!(
        !dir.join("evil.exe").exists(),
        "{entry}: file written outside the folder"
      );
      assert_eq!(
        fs::read_dir(dir.join("work")).unwrap().count(),
        0,
        "{entry}: nothing must be extracted"
      );
    }
  }

  #[cfg(windows)]
  #[tokio::test]
  async fn a_clean_archive_is_extracted() {
    let dir = test_dir("clean");
    let archive = dir.join("ok.zip");
    write_zip(&archive, &["ffmpeg-master/bin/ffmpeg.exe"]);
    extract_archive(&archive, &dir.join("work")).await.unwrap();
    let found = find_file(&dir.join("work"), "ffmpeg.exe").expect("extracted file");
    assert_eq!(fs::read(found).unwrap(), b"contenu");
  }

  #[test]
  fn tool_downloads_refuse_any_other_origin() {
    let client = download_client();
    let parse = |s: &str| Url::parse(s).unwrap();
    assert!(
      client
        .check(&parse(
          "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
        ))
        .is_ok()
    );
    assert!(
      client
        .check(&parse("https://release-assets.githubusercontent.com/x"))
        .is_ok()
    );
    assert!(
      client
        .check(&parse("https://objects.githubusercontent.com/x"))
        .is_ok()
    );
    assert!(client.check(&parse("https://api.deezer.com/x")).is_err());
    assert!(
      client
        .check(&parse("https://evil.example/yt-dlp.exe"))
        .is_err()
    );
    assert!(client.check(&parse("http://127.0.0.1/yt-dlp.exe")).is_err());
  }

  #[test]
  fn expected_hash_matches_star_and_dot_prefix() {
    let h = "a".repeat(64);
    let sums = format!("{} *yt-dlp.exe\n{} ./yt-dlp_x86.exe\n", h, "B".repeat(64));
    assert_eq!(expected_hash(&sums, "yt-dlp.exe"), Some(h));
    assert_eq!(expected_hash(&sums, "yt-dlp_x86.exe"), Some("b".repeat(64)));
    assert_eq!(expected_hash(&sums, "absent"), None);
  }

  #[test]
  fn the_install_mark_and_the_update_stamp_are_replaced_whole() {
    let bin = crate::test_temp::TempDir::new("core-tool-atomic");
    let paths = [mark_path(&bin, Tool::YtDlp), bin.join(UPDATE_STAMP)];
    for (path, kept) in paths.iter().zip(["kept-mark", "kept-stamp"]) {
      fs::write(path, "1").unwrap();
      fs::hard_link(path, bin.join(kept)).unwrap();
    }
    write_mark(&bin, Tool::YtDlp, &["yt-dlp".to_string()]);
    write_stamp(&paths[1]);
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), "yt-dlp");
    assert!(fs::read_to_string(&paths[1]).unwrap().len() > 1);
    for kept in ["kept-mark", "kept-stamp"] {
      assert_eq!(fs::read_to_string(bin.join(kept)).unwrap(), "1", "{kept}");
    }
  }
}
