use super::tools::{Tool, note_launch};
use super::*;
use crate::net::system_proxy::{self, SystemProxy};
use crate::net::{Family, Yt};
use std::future::Future;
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

#[cfg(feature = "replay")]
thread_local! {
  static RUNS: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Arguments of the runs started by this thread since the last call, for tests.
#[cfg(feature = "replay")]
#[must_use]
pub fn take_runs() -> Vec<Vec<String>> {
  RUNS.with(|runs| std::mem::take(&mut *runs.borrow_mut()))
}

/// YouTube took the connection for a robot's.
pub(super) fn is_bot_refusal(message: &str) -> bool {
  message.to_ascii_lowercase().contains("not a bot")
}

/// The network of that address family is gone, YouTube said nothing.
fn is_unreachable(message: &str) -> bool {
  let message = message.to_ascii_lowercase();
  [
    "unreachable",
    "no route to host",
    "getaddrinfo",
    "failed to resolve",
    "timed out",
  ]
  .iter()
  .any(|cause| message.contains(cause))
}

/// The target, last argument, is on YouTube: the other services do not refuse per family, and may lack IPv6.
fn asks_youtube(args: &[String]) -> bool {
  args.last().is_some_and(|target| {
    target.starts_with("ytsearch")
      || Url::parse(target).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
          host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com")
        })
      })
  })
}

/// Proxy yt-dlp goes through. No `Debug`: it may hold credentials.
enum Route {
  Direct,
  /// Given through the variables of the process.
  System(Url),
}

/// The proxy typed in Riff takes every target; that of the machine, the one it serves, last argument.
fn route(system: Option<&SystemProxy>, args: &[String]) -> Route {
  let target = args.last().map_or("", String::as_str);
  let own = system.is_some_and(SystemProxy::own);
  let target = if own || target.starts_with("ytsearch") {
    system_proxy::YOUTUBE
  } else if target.starts_with("scsearch") {
    "https://soundcloud.com/"
  } else {
    target
  };
  Url::parse(target)
    .ok()
    .and_then(|target| system?.for_url(&target))
    .map_or(Route::Direct, Route::System)
}

/// The proxy goes in variables, never in arguments, which other programs can read.
fn set_proxy_env(cmd: &mut Command, route: &Route) {
  for name in [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
  ] {
    cmd.env_remove(name);
  }
  // Set after the removals: Windows does not tell the case of names apart.
  if let Route::System(proxy) = route {
    cmd
      .env_remove("NO_PROXY")
      .env_remove("no_proxy")
      .env("HTTPS_PROXY", proxy.as_str())
      .env("HTTP_PROXY", proxy.as_str());
  }
}

/// For a yt-dlp run outside [`execute_yt_dlp`], its self-update: the proxy typed in Riff applies there too.
pub(super) fn set_own_proxy(cmd: &mut Command, system: Option<&SystemProxy>) {
  if let Some(typed) = system.filter(|proxy| proxy.own()) {
    set_proxy_env(cmd, &route(Some(typed), &[]));
  }
}

// Runs on the preferred address family, then once on the other one, in the time left, if YouTube took the first for a
// robot's or if IPv6 is gone. `ipv4_only`: behind a proxy the family changes nothing for YouTube.
async fn across_families<F, Fut>(
  yt: &Yt,
  ipv4_only: bool,
  timeout_ms: u64,
  mut run: F,
) -> Result<String, String>
where
  F: FnMut(Family, u64) -> Fut,
  Fut: Future<Output = Result<String, String>>,
{
  if ipv4_only {
    return run(Family::V4, timeout_ms).await;
  }
  let first = yt.preferred();
  let started = tokio::time::Instant::now();
  let refusal = match run(first, timeout_ms).await {
    Err(message)
      if is_bot_refusal(&message) || (first == Family::V6 && is_unreachable(&message)) =>
    {
      message
    }
    done => return done,
  };
  // 0 means no timeout: nothing left is not the same.
  let left = timeout_ms.saturating_sub(started.elapsed().as_millis() as u64);
  if timeout_ms > 0 && left == 0 {
    return Err(refusal);
  }
  match run(first.other(), left).await {
    Ok(output) => {
      yt.prefer(first.other());
      Ok(output)
    }
    // Said about the video: it tells more than the refusal. Anything else (no such network) does not.
    Err(message) if stream::yt_dlp_refusal(&message).is_some() => Err(message),
    Err(_) => Err(refusal),
  }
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
  let route = route(core.net.system_proxy.as_deref(), args);
  if !has_flag(args, "--ffmpeg-location")
    && let Some(ff) = paths::resolve_binary("ffmpeg")
    && let Some(dir) = ff.parent()
  {
    final_args.push("--ffmpeg-location".into());
    final_args.push(dir.to_string_lossy().into_owned());
  }
  let ipv4_only = !matches!(route, Route::Direct) || !asks_youtube(args);
  across_families(&core.net.yt, ipv4_only, timeout_ms, |family, timeout_ms| {
    let mut run_args = final_args.clone();
    if !has_flag(args, "--force-ipv4") && !has_flag(args, "--force-ipv6") {
      run_args.push(match family {
        Family::V4 => "--force-ipv4".into(),
        Family::V6 => "--force-ipv6".into(),
      });
    }
    if !has_flag(args, "--geo-bypass") {
      run_args.push("--geo-bypass".into());
    }
    run_args.extend(args.iter().cloned());
    run_once(core, &bin, run_args, args, &route, timeout_ms, quiet)
  })
  .await
}

async fn run_once(
  core: &Core,
  bin: &Path,
  final_args: Vec<String>,
  args: &[String],
  route: &Route,
  timeout_ms: u64,
  quiet: bool,
) -> Result<String, String> {
  #[cfg(feature = "replay")]
  RUNS.with(|runs| runs.borrow_mut().push(final_args.clone()));
  let mut cmd = Command::new(bin);
  cmd.args(&final_args).stdin(std::process::Stdio::null());
  // On Windows TreeKill kills the whole tree (parent first = orphaned child).
  #[cfg(not(windows))]
  cmd.kill_on_drop(true);
  set_proxy_env(&mut cmd, route);
  #[cfg(windows)]
  cmd.creation_flags(0x0800_0000);

  cmd
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
  let spawned = cmd.spawn();
  note_launch(core, Tool::YtDlp, spawned.is_ok());
  let child = spawned.map_err(|e| {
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
  let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
  // yt-dlp may quote the proxy: its credentials reach neither the log nor the error.
  if matches!(route, Route::System(proxy) if !proxy.username().is_empty() || proxy.password().is_some())
  {
    stderr = logging::redact_urls(&stderr);
  }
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

#[cfg(test)]
mod family_tests {
  use super::*;

  const BOT: &str = "ERROR: [youtube] x: Sign in to confirm you\u{2019}re not a bot.";

  /// Families asked, in order, and the result, when each run answers in turn.
  async fn runs(
    yt: &Yt,
    ipv4_only: bool,
    answers: &[Result<&str, &str>],
  ) -> (Vec<Family>, Result<String, String>) {
    let mut asked = Vec::new();
    let result = across_families(yt, ipv4_only, 10_000, |family, left| {
      assert!(left <= 10_000);
      let answer = answers
        .get(asked.len())
        .copied()
        .unwrap_or(Err("too many runs"));
      asked.push(family);
      std::future::ready(answer.map(str::to_string).map_err(str::to_string))
    })
    .await;
    (asked, result)
  }

  #[tokio::test]
  async fn a_robot_refusal_is_retried_once_on_the_other_family_then_preferred() {
    let yt = Yt::default();
    let (asked, result) = runs(&yt, false, &[Err(BOT), Ok("url")]).await;
    assert_eq!(asked, [Family::V4, Family::V6]);
    assert_eq!(result.as_deref(), Ok("url"));
    assert_eq!(yt.preferred(), Family::V6);
    let (asked, _) = runs(&yt, false, &[Err(BOT), Err(BOT)]).await;
    assert_eq!(asked, [Family::V6, Family::V4]);
    assert_eq!(yt.preferred(), Family::V6, "a failure changes nothing");
  }

  #[tokio::test]
  async fn a_failed_retry_keeps_the_refusal_unless_it_speaks_of_the_video() {
    let yt = Yt::default();
    let (_, result) = runs(&yt, false, &[Err(BOT), Err("Network is unreachable")]).await;
    assert_eq!(result, Err(BOT.to_string()));
    let (_, result) = runs(&yt, false, &[Err(BOT), Err("Private video")]).await;
    assert_eq!(result, Err("Private video".to_string()));
  }

  #[tokio::test]
  async fn other_failures_and_proxies_run_once() {
    let yt = Yt::default();
    let (asked, _) = runs(&yt, false, &[Err("Video unavailable")]).await;
    assert_eq!(asked, [Family::V4]);
    yt.prefer(Family::V6);
    let (asked, _) = runs(&yt, true, &[Err(BOT)]).await;
    assert_eq!(asked, [Family::V4]);
  }

  #[tokio::test]
  async fn a_lost_ipv6_falls_back_to_ipv4_then_keeps_it() {
    let yt = Yt::default();
    let lost = "Failed to establish a new connection: [Errno 65] No route to host";
    let (asked, _) = runs(&yt, false, &[Err(lost)]).await;
    assert_eq!(asked, [Family::V4], "a dead network is not a lost IPv6");
    yt.prefer(Family::V6);
    let (asked, result) = runs(&yt, false, &[Err(lost), Ok("url")]).await;
    assert_eq!(asked, [Family::V6, Family::V4]);
    assert_eq!(result.as_deref(), Ok("url"));
    assert_eq!(yt.preferred(), Family::V4);
  }

  #[test]
  fn only_youtube_targets_follow_the_family() {
    let asks = |target: &str| asks_youtube(&["--".to_string(), target.to_string()]);
    for target in [
      "https://www.youtube.com/watch?v=abc",
      "https://music.youtube.com/playlist?list=x",
      "https://youtu.be/abc",
      "ytsearch1:a b",
    ] {
      assert!(asks(target), "{target}");
    }
    for target in [
      "https://soundcloud.com/a/b",
      "scsearch1:a b",
      "https://notyoutube.com/x",
      "--version",
    ] {
      assert!(!asks(target), "{target}");
    }
    assert!(!asks_youtube(&[]));
  }

  #[tokio::test(start_paused = true)]
  async fn no_retry_without_time_left() {
    let yt = Yt::default();
    let mut count = 0;
    let result = across_families(&yt, false, 1_000, |_, _| {
      count += 1;
      async {
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        Err(BOT.to_string())
      }
    })
    .await;
    assert_eq!((count, result), (1, Err(BOT.to_string())));
  }
}

#[cfg(test)]
mod system_proxy_tests {
  use super::*;
  use crate::net::system_proxy::Settings;

  const PROXY: &str = "http://user:secret@proxy.test:8080/";

  fn machine(no_proxy: &str) -> SystemProxy {
    SystemProxy::new(&Settings {
      https_proxy: PROXY.to_string(),
      no_proxy: no_proxy.to_string(),
      ..Settings::default()
    })
  }

  fn args(target: &str) -> Vec<String> {
    vec!["--".to_string(), target.to_string()]
  }

  /// Variables changed for the process: a value set, or none when removed.
  fn variables(route: &Route) -> Vec<(String, Option<String>)> {
    let mut cmd = Command::new("yt-dlp");
    set_proxy_env(&mut cmd, route);
    let mut changed: Vec<(String, Option<String>)> = cmd
      .as_std()
      .get_envs()
      .map(|(key, value)| {
        (
          key.to_string_lossy().into_owned(),
          value.map(|value| value.to_string_lossy().into_owned()),
        )
      })
      .collect();
    changed.sort();
    changed
  }

  /// The six variables removed, `set` ones apart. Windows does not tell the case of names apart.
  fn expected(set: &[&str], also: &[&str]) -> Vec<(String, Option<String>)> {
    let mut names = vec!["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"];
    names.extend(
      also
        .iter()
        .copied()
        .filter(|name| !name.starts_with(char::is_lowercase)),
    );
    if cfg!(not(windows)) {
      names.extend(["all_proxy", "http_proxy", "https_proxy"]);
      names.extend(
        also
          .iter()
          .copied()
          .filter(|name| name.starts_with(char::is_lowercase)),
      );
    }
    let mut changed: Vec<(String, Option<String>)> = names
      .into_iter()
      .map(|name| {
        let value = set.contains(&name).then(|| PROXY.to_string());
        (name.to_string(), value)
      })
      .collect();
    changed.sort();
    changed
  }

  #[test]
  fn the_system_proxy_goes_to_the_process_through_its_variables() {
    let machine = machine("");
    for target in [
      "ytsearch1:a b",
      "scsearch1:a b",
      "https://www.youtube.com/watch?v=x",
    ] {
      let route = route(Some(&machine), &args(target));
      assert!(matches!(route, Route::System(_)), "{target}");
      assert_eq!(
        variables(&route),
        expected(&["HTTPS_PROXY", "HTTP_PROXY"], &["NO_PROXY", "no_proxy"]),
        "{target}"
      );
    }
  }

  #[test]
  fn the_proxy_typed_in_riff_goes_through_the_variables_whatever_the_target() {
    let typed = SystemProxy::typed("user:secret@proxy.test:8080");
    for target in [
      "ytsearch1:a b",
      "scsearch1:a b",
      "https://www.youtube.com/watch?v=x",
      "http://127.0.0.1/x",
      "--version",
    ] {
      let route = route(Some(&typed), &args(target));
      assert_eq!(
        variables(&route),
        expected(&["HTTPS_PROXY", "HTTP_PROXY"], &["NO_PROXY", "no_proxy"]),
        "{target}"
      );
    }
  }

  #[test]
  fn the_self_update_takes_the_typed_proxy_only() {
    let typed = SystemProxy::typed("user:secret@proxy.test:8080");
    let machine = machine("");
    let changed = |system: Option<&SystemProxy>| {
      let mut cmd = Command::new("yt-dlp");
      set_own_proxy(&mut cmd, system);
      cmd.as_std().get_envs().count()
    };
    assert_eq!(
      changed(Some(&typed)),
      expected(&["HTTPS_PROXY", "HTTP_PROXY"], &["NO_PROXY", "no_proxy"]).len()
    );
    // Left to itself, yt-dlp reads the proxy of the machine.
    assert_eq!(changed(Some(&machine)), 0);
    assert_eq!(changed(None), 0);
  }

  #[test]
  fn without_a_proxy_for_the_target_the_variables_are_removed() {
    let excluded = machine("youtube.com");
    for (system, target) in [
      (None, "ytsearch1:a"),
      (Some(&excluded), "ytsearch1:a"),
      (Some(&excluded), "--version"),
    ] {
      let route = route(system, &args(target));
      assert!(matches!(route, Route::Direct), "{target}");
      assert_eq!(variables(&route), expected(&[], &[]), "{target}");
    }
  }
}
