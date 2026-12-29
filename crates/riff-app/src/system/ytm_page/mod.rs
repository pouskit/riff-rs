//! Account page: YouTube Music in a WebView2, visible to sign in, never shown to read or rate songs.
//!
//! The session stays in the browser profile: Riff never reads its cookies. The page itself sends the requests
//! (`page.js`), Riff reads the raw answers. Each page lives on its own thread (STA, Win32 message loop); dropping its
//! handle closes it. No log carries a URL, a video id or an account.

mod hosts;
mod win32;

use crate::account_worker::{Opener, Page, PageError, Request};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

const HOME: &str = "https://music.youtube.com/";
const SCRIPT: &str = include_str!("page.js");
/// Longer than the wait of `page.js`, which says itself that the page changed.
const READY_TIMEOUT: Duration = Duration::from_secs(40);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Left to the browser to write the new session to its profile.
const SAVE_DELAY: Duration = Duration::from_secs(3);
/// Largest message read from the page.
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ACCOUNT_BYTES: usize = 256;

/// Window state: one of these values, or the HWND once the window exists.
const OPENING: isize = 0;
const CLOSED: isize = -1;

/// Lowest runtime accepted. Not the lowest that works: the one already asked by the former sign-in window.
const MIN_RUNTIME: [u32; 4] = [101, 0, 1210, 39];
/// Size of the sign-in window in logical pixels (96 DPI).
const WINDOW_SIZE: (i32, i32) = (480, 720);

/// Variables read by the WebView2 loader that could expose the session (remote debugging port, foreign profile
/// or browser). Never removed: `remove_var` races with other threads.
const BLOCKING_VARIABLES: [&str; 3] = [
  "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
  "WEBVIEW2_USER_DATA_FOLDER",
  "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
  /// Sign-in: shown on the monitor of this window (HWND).
  Visible {
    near: Option<isize>,
  },
  Hidden,
}

#[derive(Debug)]
struct Shared {
  window: AtomicIsize,
}

/// What a page says to its owner.
#[derive(Debug, PartialEq)]
enum FromPage {
  /// YouTube Music is loaded. `account` is a fingerprint, empty if signed out or unknown.
  Ready {
    signed: bool,
    account: String,
  },
  /// The page has no network manager any more.
  Changed,
  Answer {
    n: u64,
    result: Result<Value, PageError>,
  },
  Consent,
  /// Google shows its refusal in the window.
  Rejected,
  Ended(PageError),
}

/// Profile of the account page, under the session folder (never the data folder, which can be shared or synchronized).
#[must_use]
pub fn profile_dir() -> PathBuf {
  riff_core::paths::session_dir().join(riff_core::paths::ACCOUNT_SESSION_DIR_NAME)
}

/// Deletes the session. The browser processes release the folder a moment after the page is closed. Blocking.
///
/// # Errors
/// The last error if the folder is still there after 10 s.
pub fn delete_profile() -> std::io::Result<()> {
  let dir = profile_dir();
  let mut tries = 0;
  loop {
    match std::fs::remove_dir_all(&dir) {
      Ok(()) => return Ok(()),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
      Err(error) if tries >= 40 => return Err(error),
      Err(_) => {
        tries += 1;
        std::thread::sleep(Duration::from_millis(250));
      }
    }
  }
}

/// Closes the page when dropped.
struct Window(Arc<Shared>);

impl Drop for Window {
  fn drop(&mut self) {
    win32::request_close(&self.0);
  }
}

/// Closes the sign-in window without waiting. Harmless once it is closed.
#[derive(Debug, Clone)]
pub struct SignInCancel(Arc<Shared>);

impl SignInCancel {
  pub fn cancel(&self) {
    win32::request_close(&self.0);
  }
}

struct Open {
  window: Window,
  requests: Sender<String>,
  events: UnboundedReceiver<FromPage>,
}

/// Starts the thread of a page. Checks the PC first: no window on any error. `title` is only seen on a visible one.
fn open(place: Place, title: String) -> Result<Open, PageError> {
  if let Some(variable) = blocking_variable(|name| std::env::var_os(name)) {
    tracing::warn!(variable, "account page refused: WebView2 variable set");
    return Err(PageError::Environment(variable));
  }
  if crate::system::startup::sender().is_none() {
    return Err(PageError::SecondaryInstance);
  }
  check_runtime(win32::runtime_version().as_deref())?;
  let shared = Arc::new(Shared {
    window: AtomicIsize::new(OPENING),
  });
  let (requests, inbox) = std::sync::mpsc::channel();
  let (sender, events) = tokio::sync::mpsc::unbounded_channel();
  let thread_shared = Arc::clone(&shared);
  std::thread::Builder::new()
    .name(super::YTM_PAGE_THREAD.into())
    .spawn(move || {
      let result = catch_unwind(AssertUnwindSafe(|| {
        win32::run(
          place,
          &title,
          profile_dir(),
          &thread_shared,
          &inbox,
          &sender,
        )
      }))
      .unwrap_or_else(|_| Err(PageError::WebView("panic".into())));
      thread_shared.window.store(CLOSED, Ordering::SeqCst);
      let _ = sender.send(FromPage::Ended(result.err().unwrap_or(PageError::Closed)));
    })
    .map_err(|_| PageError::WebView("thread could not start".into()))?;
  Ok(Open {
    window: Window(shared),
    requests,
    events,
  })
}

/// Opens the sign-in window. The future gives the fingerprint of the account, maybe empty; dropping it closes the
/// window.
///
/// # Errors
/// Any [`PageError`] that prevents the window from opening.
pub fn sign_in(
  near: Option<isize>,
  title: String,
) -> Result<
  (
    SignInCancel,
    impl Future<Output = Result<String, PageError>> + Send + use<>,
  ),
  PageError,
> {
  let page = open(Place::Visible { near }, title)?;
  let cancel = SignInCancel(Arc::clone(&page.window.0));
  Ok((cancel, async move {
    let Open {
      window,
      requests: _requests,
      mut events,
    } = page;
    let result = tokio::time::timeout(SIGN_IN_TIMEOUT, signed_in(&mut events))
      .await
      .unwrap_or(Err(PageError::TimedOut));
    if result.is_ok() {
      tokio::time::sleep(SAVE_DELAY).await;
    }
    drop(window);
    result
  }))
}

async fn signed_in(events: &mut UnboundedReceiver<FromPage>) -> Result<String, PageError> {
  let mut rejected = false;
  loop {
    match events.recv().await {
      Some(FromPage::Ready {
        signed: true,
        account,
      }) => return Ok(account),
      Some(FromPage::Rejected) => rejected = true,
      Some(FromPage::Ended(PageError::Closed)) | None if rejected => {
        return Err(PageError::SignInRefused);
      }
      Some(FromPage::Ended(error)) => return Err(error),
      None => return Err(PageError::Closed),
      Some(_) => {}
    }
  }
}

/// Opens hidden pages for the queue.
pub struct HiddenPages;

pub struct HiddenPage {
  _window: Window,
  shared: Arc<Shared>,
  requests: Sender<String>,
  events: UnboundedReceiver<FromPage>,
  sent: u64,
  account: String,
}

impl Opener for HiddenPages {
  type Page = HiddenPage;

  async fn open(&self) -> Result<HiddenPage, PageError> {
    // The runtime version is read from the registry and the disk.
    let page = tokio::task::spawn_blocking(|| open(Place::Hidden, String::new()))
      .await
      .map_err(|_| PageError::WebView("open".into()))??;
    let mut events = page.events;
    let account = tokio::time::timeout(READY_TIMEOUT, ready(&mut events))
      .await
      .unwrap_or(Err(PageError::TimedOut))?;
    Ok(HiddenPage {
      shared: Arc::clone(&page.window.0),
      _window: page.window,
      requests: page.requests,
      events,
      sent: 0,
      account,
    })
  }
}

async fn ready(events: &mut UnboundedReceiver<FromPage>) -> Result<String, PageError> {
  loop {
    return match events.recv().await {
      Some(FromPage::Ready {
        signed: true,
        account,
      }) => Ok(account),
      Some(FromPage::Ready { signed: false, .. }) => Err(PageError::SignedOut),
      Some(FromPage::Changed) => Err(PageError::Changed),
      Some(FromPage::Consent) => Err(PageError::Consent),
      Some(FromPage::Ended(error)) => Err(error),
      None => Err(PageError::Closed),
      Some(FromPage::Answer { .. } | FromPage::Rejected) => continue,
    };
  }
}

async fn answer(events: &mut UnboundedReceiver<FromPage>, sent: u64) -> Result<Value, PageError> {
  loop {
    match events.recv().await {
      Some(FromPage::Answer { n, result }) if n == sent => return result,
      Some(FromPage::Answer { .. }) => {}
      Some(FromPage::Ready { signed: false, .. }) => return Err(PageError::SignedOut),
      Some(FromPage::Consent) => return Err(PageError::Consent),
      Some(FromPage::Ended(error)) => return Err(error),
      // Loaded again: the request went away with the former page.
      Some(_) => return Err(PageError::WebView("page reloaded".into())),
      None => return Err(PageError::Closed),
    }
  }
}

impl Page for HiddenPage {
  async fn ask(&mut self, request: &Request) -> Result<Value, PageError> {
    self.sent += 1;
    let message = json!({ "n": self.sent, "path": request.path(), "body": request.body() });
    self
      .requests
      .send(message.to_string())
      .map_err(|_| PageError::Closed)?;
    win32::wake(&self.shared);
    tokio::time::timeout(ANSWER_TIMEOUT, answer(&mut self.events, self.sent))
      .await
      .unwrap_or(Err(PageError::TimedOut))
  }

  fn account(&self) -> &str {
    &self.account
  }
}

/// Same fingerprint as the former sync, so that its markers stay valid.
fn fingerprint(raw: &str) -> String {
  if raw.is_empty() || raw.len() > MAX_ACCOUNT_BYTES {
    return String::new();
  }
  Sha256::digest(raw.as_bytes())
    .iter()
    .take(8)
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

/// Message of `page.js`. Anything else, or from another page, is ignored.
fn read_message(source: &str, text: &str) -> Option<FromPage> {
  if https_host(source).as_deref() != Some("music.youtube.com") || text.len() > MAX_MESSAGE_BYTES {
    return None;
  }
  let mut message: Value = serde_json::from_str(text).ok()?;
  if let Some(ready) = message.get("ready").and_then(Value::as_bool) {
    if !ready {
      return Some(FromPage::Changed);
    }
    let raw = message.get("account").and_then(Value::as_str).unwrap_or("");
    return Some(FromPage::Ready {
      signed: message.get("signed").and_then(Value::as_bool)?,
      account: fingerprint(raw),
    });
  }
  let n = message.get("n")?.as_u64()?;
  let result = match message.get("error").and_then(Value::as_str) {
    None => Ok(message.get_mut("data")?.take()),
    Some("changed") => Err(PageError::Changed),
    Some(_) => Err(
      match message.get("code").and_then(Value::as_u64).unwrap_or(0) {
        401 => PageError::SignedOut,
        403 | 429 => PageError::Refused,
        code => PageError::Http(u16::try_from(code).unwrap_or(0)),
      },
    ),
  };
  Some(FromPage::Answer { n, result })
}

/// Host of an `https` URL without credentials or explicit port, in lowercase (IDN as punycode).
fn https_host(u: &str) -> Option<String> {
  let url = url::Url::parse(u).ok()?;
  let plain = url.scheme() == "https"
    && url.username().is_empty()
    && url.password().is_none()
    && url.port().is_none();
  match url.host() {
    Some(url::Host::Domain(host)) if plain => Some(host.to_ascii_lowercase()),
    _ => None,
  }
}

/// Main-frame navigation: allowed or not, and what it says about the session.
fn navigate(place: Place, u: &str) -> (bool, Option<FromPage>) {
  let Some(host) = https_host(u) else {
    return (false, None);
  };
  let path = url::Url::parse(u).map_or_else(|_| String::new(), |url| url.path().to_string());
  match place {
    Place::Hidden if hosts::consent(&host) => (false, Some(FromPage::Consent)),
    // Google asks who signs in. Its other pages only renew the session, then come back.
    Place::Hidden if host.starts_with("accounts.google.") && path.contains("/signin/") => (
      false,
      Some(FromPage::Ready {
        signed: false,
        account: String::new(),
      }),
    ),
    Place::Hidden => (hosts::allowed(&host), None),
    Place::Visible { .. } if hosts::allowed(&host) => {
      let rejected = path.contains("/signin/rejected");
      (true, rejected.then_some(FromPage::Rejected))
    }
    Place::Visible { .. } => {
      open_in_browser(u);
      (false, None)
    }
  }
}

/// Opens a refused page or a new-window request of the sign-in window in the default browser. Logs the host only.
fn open_in_browser(u: &str) {
  if riff_core::os::open_https_in_browser(u) {
    let host = https_host(u).unwrap_or_default();
    tracing::info!(%host, "sign-in page opened in the browser");
  }
}

fn blocking_variable(read: impl Fn(&str) -> Option<OsString>) -> Option<&'static str> {
  BLOCKING_VARIABLES
    .into_iter()
    .find(|name| read(name).is_some())
}

/// `major.minor.build.patch`, optionally followed by a space and a channel name (`beta`, `dev`, `canary`).
fn parse_runtime_version(text: &str) -> Option<[u32; 4]> {
  let numbers = text.split_once(' ').map_or(text, |(numbers, _)| numbers);
  let mut parts = numbers.split('.');
  let mut version = [0u32; 4];
  for slot in &mut version {
    let part = parts.next()?;
    if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
      return None;
    }
    *slot = part.parse().ok()?;
  }
  parts.next().is_none().then_some(version)
}

fn check_runtime(found: Option<&str>) -> Result<(), PageError> {
  let Some(found) = found else {
    return Err(PageError::RuntimeMissing);
  };
  if parse_runtime_version(found).is_some_and(|version| version >= MIN_RUNTIME) {
    return Ok(());
  }
  Err(PageError::RuntimeTooOld)
}

/// Outer rectangle `[x, y, width, height]` of the window: 480 x 720 logical at `dpi`, at most the work area,
/// centered in it. `work` is `[left, top, right, bottom]`.
fn window_rect(work: [i32; 4], dpi: u32) -> [i32; 4] {
  let dpi = if dpi == 0 { 96 } else { dpi.min(960) };
  let scale = |logical: i32| logical.saturating_mul(dpi as i32) / 96;
  let [left, top, right, bottom] = work;
  let (area_w, area_h) = (
    right.saturating_sub(left).max(1),
    bottom.saturating_sub(top).max(1),
  );
  let width = scale(WINDOW_SIZE.0).min(area_w);
  let height = scale(WINDOW_SIZE.1).min(area_h);
  [
    left + (area_w - width) / 2,
    top + (area_h - height) / 2,
    width,
    height,
  ]
}

#[cfg(test)]
mod tests {
  use super::*;

  const VISIBLE: Place = Place::Visible { near: None };

  fn signed_out() -> FromPage {
    FromPage::Ready {
      signed: false,
      account: String::new(),
    }
  }

  #[test]
  fn any_webview2_variable_blocks_sign_in() {
    assert_eq!(blocking_variable(|_| None), None);
    for name in BLOCKING_VARIABLES {
      let found = blocking_variable(|asked| (asked == name).then(|| OsString::from("")));
      assert_eq!(found, Some(name));
    }
    let unrelated = blocking_variable(|asked| (asked == "WEBVIEW2_OTHER").then(OsString::new));
    assert_eq!(unrelated, None);
  }

  #[test]
  fn runtime_version_threshold() {
    assert!(check_runtime(Some("101.0.1210.39")).is_ok());
    assert!(check_runtime(Some("101.0.1210.40")).is_ok());
    assert!(check_runtime(Some("131.0.2903.70 beta")).is_ok());
    assert!(check_runtime(Some("101.0.1211.0")).is_ok());
    for old in ["101.0.1210.38", "100.9999.9999.9999", "86.0.616.0"] {
      assert!(
        check_runtime(Some(old)) == Err(PageError::RuntimeTooOld),
        "{old}"
      );
    }
    assert_eq!(check_runtime(None), Err(PageError::RuntimeMissing));
  }

  #[test]
  fn window_is_scaled_clamped_and_centered() {
    assert_eq!(window_rect([0, 0, 1920, 1040], 96), [720, 160, 480, 720]);
    assert_eq!(window_rect([0, 0, 3840, 2120], 192), [1440, 340, 960, 1440]);
    assert_eq!(window_rect([-1280, 0, 0, 680], 96), [-880, 0, 480, 680]);
    assert_eq!(window_rect([0, 0, 1920, 1040], 0), [720, 160, 480, 720]);
    assert_eq!(window_rect([10, 10, 10, 10], u32::MAX), [10, 10, 1, 1]);
  }

  #[test]
  fn the_hidden_page_never_answers_for_the_user() {
    let go = |u: &str| navigate(Place::Hidden, u);
    assert_eq!(go(HOME), (true, None));
    assert_eq!(
      go("https://consent.youtube.com/m?continue=x"),
      (false, Some(FromPage::Consent))
    );
    assert_eq!(
      go("https://accounts.google.com/v3/signin/identifier?x=y"),
      (false, Some(signed_out()))
    );
    // Renewal of the session: goes through and comes back.
    assert!(go("https://accounts.google.com/ServiceLogin?passive=true").0);
    assert!(go("https://accounts.youtube.com/accounts/SetSID").0);
    for u in [
      "https://example.com/",
      "http://music.youtube.com/",
      "about:blank",
      "https://music.youtube.com:444/",
    ] {
      assert_eq!(go(u), (false, None), "{u}");
    }
  }

  #[test]
  fn a_refused_sign_in_stays_on_screen_and_is_reported() {
    assert_eq!(
      navigate(
        VISIBLE,
        "https://accounts.google.com/v3/signin/rejected?x=y"
      ),
      (true, Some(FromPage::Rejected))
    );
    assert_eq!(
      navigate(VISIBLE, "https://accounts.google.com/v3/signin/identifier"),
      (true, None)
    );
    assert_eq!(navigate(VISIBLE, "javascript:alert(1)"), (false, None));
  }

  #[test]
  fn only_the_music_page_is_listened_to() {
    let ready = r#"{"ready":true,"signed":true,"account":"123||"}"#;
    let Some(FromPage::Ready { signed, account }) = read_message(HOME, ready) else {
      panic!("ready")
    };
    assert!(signed && account.len() == 16 && !account.contains("123"));
    for source in [
      "https://music.youtube.com.evil.com/",
      "https://accounts.google.com/",
      "http://music.youtube.com/",
      "about:blank",
      "",
    ] {
      assert_eq!(read_message(source, ready), None, "{source}");
    }
    for text in [
      "",
      "null",
      "[]",
      "3",
      r#"{"ready":true}"#,
      r#"{"n":-1,"data":1}"#,
      r#"{"n":1}"#,
      r#"{"n":"1","data":1}"#,
    ] {
      assert_eq!(read_message(HOME, text), None, "{text}");
    }
    let long = "x".repeat(MAX_ACCOUNT_BYTES + 1);
    assert_eq!(fingerprint(&long), "");
  }

  #[test]
  fn answers_and_failures_are_typed() {
    let result = |text: &str| match read_message(HOME, text) {
      Some(FromPage::Answer { n: 7, result }) => result,
      other => panic!("{other:?}"),
    };
    assert_eq!(result(r#"{"n":7,"data":{"a":1}}"#), Ok(json!({ "a": 1 })));
    assert_eq!(
      result(r#"{"n":7,"error":"changed"}"#),
      Err(PageError::Changed)
    );
    for (code, error) in [
      (401, PageError::SignedOut),
      (403, PageError::Refused),
      (429, PageError::Refused),
      (500, PageError::Http(500)),
      (0, PageError::Http(0)),
      (99_999, PageError::Http(0)),
    ] {
      let text = json!({ "n": 7, "error": "failed", "code": code }).to_string();
      assert_eq!(result(&text), Err(error), "{code}");
    }
  }

  #[tokio::test]
  async fn a_late_answer_is_not_taken_for_the_current_one() {
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    for n in [1, 2] {
      let result = Ok(json!(n));
      sender.send(FromPage::Answer { n, result }).unwrap();
    }
    assert_eq!(answer(&mut events, 2).await, Ok(json!(2)));
    sender.send(signed_out()).unwrap();
    assert_eq!(answer(&mut events, 3).await, Err(PageError::SignedOut));
    drop(sender);
    assert_eq!(answer(&mut events, 4).await, Err(PageError::Closed));
  }

  #[tokio::test]
  async fn the_sign_in_waits_for_a_signed_page() {
    let run = |list: Vec<FromPage>| async {
      let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
      for event in list {
        sender.send(event).unwrap();
      }
      drop(sender);
      signed_in(&mut events).await
    };
    let signed = || FromPage::Ready {
      signed: true,
      account: "f".into(),
    };
    assert_eq!(
      run(vec![signed_out(), FromPage::Rejected, signed()]).await,
      Ok("f".into())
    );
    assert_eq!(
      run(vec![FromPage::Rejected, FromPage::Ended(PageError::Closed)]).await,
      Err(PageError::SignInRefused)
    );
    assert_eq!(
      run(vec![signed_out(), FromPage::Ended(PageError::Closed)]).await,
      Err(PageError::Closed)
    );
  }

  #[test]
  fn the_script_and_riff_agree_on_the_paths() {
    use crate::account_worker::Verb;
    let list = SCRIPT.split("const PATHS = [").nth(1).unwrap();
    let list = list.split(']').next().unwrap();
    let rate = |verb| Request::Rate(String::new(), verb).path();
    let mut ours = [
      Request::Home.path(),
      rate(Verb::Like),
      rate(Verb::Dislike),
      rate(Verb::Clear),
    ]
    .map(|p| format!("\"{p}\""));
    let mut theirs: Vec<&str> = list.split(", ").collect();
    ours.sort();
    theirs.sort_unstable();
    assert_eq!(theirs, ours);
    assert!(!SCRIPT.contains("updateLikeStatus"));
  }
}
