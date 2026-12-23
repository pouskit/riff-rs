use super::*;
use std::path::Path;
use tokio::process::Command;

/// Session file of the versions that sent the cookies of the account, in clear or sealed.
const COOKIE_FILE: &str = "yt-cookies.txt";

/// `yt-cookies.txt`, or a temporary copy of it left by a crash.
fn is_cookie_file(name: &str) -> bool {
  name == COOKIE_FILE
    || name.ends_with(".tmp")
      && [".yt-cookies-", "yt-cookies.browser.", "yt-cookies.txt."]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Exact names, regular files only, no recursion. True if the session file itself was deleted.
fn remove_cookies_in(dir: &Path) -> bool {
  let Ok(entries) = fs::read_dir(dir) else {
    return false;
  };
  let mut session = false;
  for entry in entries.flatten() {
    let name = entry.file_name();
    let Some(name) = name.to_str().filter(|name| is_cookie_file(name)) else {
      continue;
    };
    if !fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_file()) {
      continue;
    }
    match fs::remove_file(entry.path()) {
      Ok(()) => session |= name == COOKIE_FILE,
      Err(error) => logging::log_entry(
        "WARN",
        &format!("former YouTube session not deleted: {error}"),
      ),
    }
  }
  session
}

fn remove_former_session_in(session: &Path, data: &Path) -> bool {
  let found = [session, &session.join("tmp"), data].map(remove_cookies_in);
  // Browser data of the former sign-in window.
  let _ = fs::remove_dir_all(session.join("WebView2"));
  found.contains(&true)
}

/// Deletes the YouTube cookies kept by an earlier version: Riff no longer sends any. True if a session was deleted.
/// The file the user picked for the import is not touched.
pub fn remove_former_session() -> bool {
  remove_former_session_in(&paths::session_dir(), &paths::resolve_data_dir())
}

// yt-dlp.exe (PyInstaller) launches a child process, and so does an ffmpeg.exe that is a package manager shim
// (Chocolatey, Scoop): killing the parent is not enough, the tree is killed synchronously (the parent must still
// exist for /T to find the child).
pub(super) struct TreeKill(pub(super) Option<u32>);

impl TreeKill {
  pub(super) fn disarm(&mut self) {
    self.0 = None;
  }
}

impl Drop for TreeKill {
  fn drop(&mut self) {
    #[cfg(windows)]
    if let Some(pid) = self.0.take() {
      use std::os::windows::process::CommandExt;
      let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    }
  }
}

fn has_flag(args: &[String], flag: &str) -> bool {
  args.iter().any(|a| a == flag)
}

// Runs yt-dlp with the same options as Riff. The process is killed on timeout
// expiry or if the future is dropped (kill_on_drop).
pub async fn execute_yt_dlp(
  core: &Core,
  args: &[String],
  timeout_ms: u64,
  quiet: bool,
) -> Result<String, String> {
  let bin = paths::resolve_binary("yt-dlp").ok_or_else(|| {
    "yt-dlp not found. Put yt-dlp and ffmpeg into the bin folder next to the app, or add them to PATH."
      .to_string()
  })?;

  let mut final_args: Vec<String> = if has_flag(args, "--no-config") {
    Vec::new()
  } else {
    vec!["--no-config".into()]
  };
  let proxy = core
    .net
    .server_active_proxy
    .lock()
    .map(|g| g.trim().to_string())
    .unwrap_or_default();
  let has_proxy = args
    .iter()
    .any(|a| a == "--proxy" || a.starts_with("--proxy="));
  if !has_proxy && !proxy.is_empty() {
    final_args.push("--proxy".into());
    final_args.push(proxy);
  }
  if !has_flag(args, "--ffmpeg-location")
    && let Some(ff) = paths::resolve_binary("ffmpeg")
    && let Some(dir) = ff.parent()
  {
    final_args.push("--ffmpeg-location".into());
    final_args.push(dir.to_string_lossy().into_owned());
  }
  if !has_flag(args, "--force-ipv4") {
    final_args.push("--force-ipv4".into());
  }
  if !has_flag(args, "--geo-bypass") {
    final_args.push("--geo-bypass".into());
  }
  final_args.extend(args.iter().cloned());

  let mut cmd = Command::new(&bin);
  cmd.args(&final_args).stdin(std::process::Stdio::null());
  // On Windows TreeKill kills the whole tree (parent first = orphaned child).
  #[cfg(not(windows))]
  cmd.kill_on_drop(true);
  if !has_proxy && final_args.iter().all(|a| a != "--proxy") {
    for k in [
      "HTTP_PROXY",
      "HTTPS_PROXY",
      "ALL_PROXY",
      "http_proxy",
      "https_proxy",
      "all_proxy",
    ] {
      cmd.env_remove(k);
    }
  }
  #[cfg(windows)]
  cmd.creation_flags(0x0800_0000);

  cmd
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
  let child = cmd.spawn().map_err(|e| {
    logging::log_entry("ERROR", &format!("yt-dlp spawn error: {e}"));
    e.to_string()
  })?;
  let mut tree_kill = TreeKill(child.id());
  let fut = child.wait_with_output();
  let result = if timeout_ms > 0 {
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
      Ok(r) => r,
      Err(_) => return Err(format!("yt-dlp timed out after {timeout_ms}ms")),
    }
  } else {
    fut.await
  };
  tree_kill.disarm();
  let output = result.map_err(|e| e.to_string())?;

  if output.status.success() {
    return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
  }
  let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
  let snippet: String = stderr.chars().take(300).collect();
  let first = args.iter().take(3).cloned().collect::<Vec<_>>().join(" ");
  if !quiet {
    logging::log_entry("WARN", &format!("yt-dlp failed: {first} - {snippet}"));
  }
  if stderr.is_empty() {
    Err(format!(
      "yt-dlp exited with code {}",
      output.status.code().unwrap_or(-1)
    ))
  } else {
    Err(stderr)
  }
}

/// `url` as it may be given to yt-dlp: it does its own traffic, outside the network client, so only URLs the
/// `Service` profile would accept reach it, written the way they were understood here. No credentials.
pub fn allowed_target(client: &Http, url: &str) -> Option<String> {
  let parsed = Url::parse(url).ok()?;
  let plain = parsed.username().is_empty() && parsed.password().is_none();
  (plain && client.check(&parsed).is_ok()).then(|| parsed.into())
}

#[cfg(test)]
mod target_tests {
  use super::*;

  #[test]
  fn only_service_urls_reach_yt_dlp() {
    let client = Http::service();
    for url in [
      "https://www.youtube.com/watch?v=abc",
      "https://soundcloud.com/a/b",
    ] {
      assert_eq!(allowed_target(&client, url).as_deref(), Some(url));
    }
    for url in [
      "http://192.168.1.1/",
      "http://127.0.0.1:9/x",
      "https://evil.example/a",
      "https://user:pw@soundcloud.com/a/b",
      "file:///C:/a",
      "--exec=calc",
      "",
      "not a url",
    ] {
      assert_eq!(allowed_target(&client, url), None, "{url}");
    }
  }
}

#[cfg(test)]
mod former_session_tests {
  use super::*;

  #[test]
  fn only_the_former_session_goes() {
    let root = std::env::temp_dir().join(format!("riff-former-{}", std::process::id()));
    let (session, data) = (root.join("session"), root.join("data"));
    let gone = [
      session.join("yt-cookies.txt"),
      session.join("tmp/.yt-cookies-1-2-3.tmp"),
      session.join("WebView2/EBWebView/Cookies"),
      data.join("yt-cookies.txt"),
      data.join("yt-cookies.browser.42.tmp"),
    ];
    let kept = [
      session.join("WebView2-account/EBWebView/Cookies"),
      session.join("spotify-auth.dpapi"),
      data.join("user-data.json"),
      data.join("my-yt-cookies.txt"),
      data.join("yt-cookies.txt.bak"),
    ];
    for file in gone.iter().chain(&kept) {
      fs::create_dir_all(file.parent().unwrap()).unwrap();
      fs::write(file, "x").unwrap();
    }
    assert!(remove_former_session_in(&session, &data));
    assert!(gone.iter().all(|file| !file.exists()));
    assert!(kept.iter().all(|file| file.exists()));
    assert!(!remove_former_session_in(&session, &data), "said once");
    fs::remove_dir_all(&root).unwrap();
    assert!(!remove_former_session_in(&session, &data), "no folder");
  }
}
