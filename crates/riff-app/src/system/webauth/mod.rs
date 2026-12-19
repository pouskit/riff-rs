//! Sign-in in a WebView2 window: waits for named cookies, seals them (DPAPI) and returns an opaque blob.
//!
//! The window lives on its own thread (STA, Win32 message loop, InPrivate WebView2). The caller never blocks:
//! the result comes through a `oneshot`, cancellation is a posted `WM_CLOSE`. Cookie values never leave that
//! thread in clear, and no log or error carries a value or a full URL.

mod cookies;
mod win32;
pub mod youtube;

use riff_core::cookie_jar::CookieJar;
use riff_core::secrets::{self, SealError};
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;
use zeroize::Zeroizing;

/// What a service needs from a sign-in. Presets are `const` values in the service's file.
#[derive(Debug, Clone, Copy)]
pub struct LoginRequest {
  /// `[a-z0-9-]`: DPAPI entropy `riff-rs/webauth/<purpose>` and log label.
  pub purpose: &'static str,
  /// Window title (English).
  pub title: &'static str,
  /// First page: `https`, host allowed by `allowed_hosts` or `allowed_extra`.
  pub start_url: &'static str,
  /// URLs whose cookies are read (`GetCookies`).
  pub cookie_urls: &'static [&'static str],
  /// Names to wait for: every group must have one of its names (AND of ORs).
  pub required: &'static [&'static [&'static str]],
  /// Domains kept with their subdomains. Every other cookie is dropped, never sealed.
  pub keep_domains: &'static [&'static str],
  /// Exact hosts the window may navigate to. No wildcard.
  pub allowed_hosts: &'static [&'static str],
  /// Extra host rule of the preset. Receives a lowercase ASCII host.
  pub allowed_extra: Option<fn(&str) -> bool>,
  pub extraction: Extraction,
  /// Time left to the user to sign in.
  pub timeout: Duration,
  /// HWND of the Riff window: the sign-in window opens on its monitor.
  pub near: Option<isize>,
}

/// What is taken from the window once signed in.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extraction {
  /// The cookies of `cookie_urls`, filtered by `keep_domains`, as a sealed Netscape jar.
  Cookies,
}

/// Netscape jar sealed for `purpose`. Opaque: `Debug` shows the size only.
pub struct SealedCookies {
  purpose: &'static str,
  blob: Vec<u8>,
}

impl fmt::Debug for SealedCookies {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "SealedCookies({} bytes)", self.blob.len())
  }
}

impl SealedCookies {
  /// Sealed bytes, to be written as is.
  #[must_use]
  pub fn bytes(&self) -> &[u8] {
    &self.blob
  }

  /// Value of the first cookie named `name`, zeroed when dropped.
  ///
  /// # Errors
  /// Any [`SealError`] of [`secrets::unseal`]; [`SealError::Unreadable`] if the jar is not UTF-8.
  pub fn cookie(&self, name: &str) -> Result<Option<Zeroizing<String>>, SealError> {
    let plain = secrets::unseal(self.purpose, &self.blob)?;
    let text = std::str::from_utf8(&plain).map_err(|_| SealError::Unreadable)?;
    Ok(
      CookieJar::parse(text)
        .cookies()
        .iter()
        .find(|c| c.name == name)
        .map(|c| c.value.clone()),
    )
  }
}

/// Sign-in failure. Never carries a cookie value or a full URL.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
  #[error("Microsoft Edge WebView2 Runtime is missing.")]
  RuntimeMissing,
  #[error("Microsoft Edge WebView2 Runtime {found} is too old.")]
  RuntimeTooOld { found: String },
  #[error("invalid sign-in request: {0}")]
  InvalidRequest(&'static str),
  #[error("Sign-in is disabled: a WebView2 setting on this PC ({0}) could expose the session.")]
  Environment(&'static str),
  /// Another Riff instance serves the local channel: sign-in belongs to it.
  #[error("Sign-in runs in the main Corrode music window.")]
  SecondaryInstance,
  #[error("A sign-in is already in progress.")]
  Busy,
  #[error("Sign-in cancelled.")]
  Cancelled,
  #[error("Sign-in took too long.")]
  TimedOut,
  /// Win32 error code.
  #[error("sign-in window error {0:#010x}")]
  Window(u32),
  /// WebView2 failure: context and HRESULT.
  #[error("WebView2 error: {0}")]
  WebView(String),
  /// Cookie reading failure: context and HRESULT.
  #[error("cookie reading failed: {0}")]
  Cookies(String),
  #[error("sealing failed: {0}")]
  Seal(#[from] SealError),
  #[error("this sign-in is not supported")]
  Unsupported,
}

/// Closes the sign-in window without waiting. Harmless once the sign-in is over.
#[derive(Debug, Clone)]
pub struct LoginCancel(Arc<AtomicIsize>);

impl LoginCancel {
  pub fn cancel(&self) {
    win32::request_close(&self.0);
  }
}

/// Window state shared with [`LoginCancel`]: one of these values, or the HWND once the window exists.
const OPENING: isize = 0;
const CANCELLED: isize = -1;
const FINISHED: isize = -2;

/// Lowest runtime with InPrivate controllers (`SetIsInPrivateModeEnabled`).
const MIN_RUNTIME: [u32; 4] = [101, 0, 1210, 39];
/// Extra time given to the window thread before the caller gives up on it (WebView2 call without answer).
const CALLER_MARGIN: Duration = Duration::from_secs(30);
/// Longest accepted `timeout`.
const MAX_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Size of the window in logical pixels (96 DPI).
const WINDOW_SIZE: (i32, i32) = (480, 720);

/// Variables read by the WebView2 loader that could expose the session (remote debugging port, foreign profile
/// or browser). Never removed: `remove_var` races with other threads.
const BLOCKING_VARIABLES: [&str; 3] = [
  "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
  "WEBVIEW2_USER_DATA_FOLDER",
  "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
];

/// Second-level labels under which a two-label name is a public suffix (`co.uk`, `com.tr`).
const SECOND_LEVEL_SUFFIXES: [&str; 13] = [
  "ac", "co", "com", "edu", "go", "gob", "gov", "mil", "ne", "net", "nic", "or", "org",
];

static BUSY: AtomicBool = AtomicBool::new(false);

/// One sign-in at a time: held by the caller's future, released when it ends or is dropped.
struct BusyGuard;

impl BusyGuard {
  fn acquire() -> Option<Self> {
    BUSY
      .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
      .is_ok()
      .then_some(Self)
  }
}

impl Drop for BusyGuard {
  fn drop(&mut self) {
    BUSY.store(false, Ordering::Release);
  }
}

/// Folder of the WebView2 browser data of the sign-in window, under the session folder (never the data folder).
#[must_use]
pub fn data_dir() -> std::path::PathBuf {
  riff_core::paths::session_dir().join("WebView2")
}

/// Opens the sign-in window on its own thread. Checks the request, the environment, the instance and the runtime
/// first: no window on any error. The future ends at the latest `timeout` + 30 s after the call.
///
/// # Errors
/// [`LoginError::InvalidRequest`], [`LoginError::Environment`], [`LoginError::SecondaryInstance`],
/// [`LoginError::Busy`], [`LoginError::RuntimeMissing`], [`LoginError::RuntimeTooOld`], or
/// [`LoginError::WebView`] if the thread cannot start.
pub fn start(
  req: LoginRequest,
) -> Result<
  (
    LoginCancel,
    impl Future<Output = Result<SealedCookies, LoginError>> + Send,
  ),
  LoginError,
> {
  validate(&req)?;
  if let Some(variable) = blocking_variable(|name| std::env::var_os(name)) {
    tracing::warn!(
      purpose = req.purpose,
      variable,
      "sign-in refused: WebView2 variable set"
    );
    return Err(LoginError::Environment(variable));
  }
  if crate::system::startup::sender().is_none() {
    return Err(LoginError::SecondaryInstance);
  }
  let busy = BusyGuard::acquire().ok_or(LoginError::Busy)?;
  check_runtime(win32::runtime_version().as_deref())?;
  let data_dir = data_dir();
  let state = Arc::new(AtomicIsize::new(OPENING));
  let (tx, rx) = tokio::sync::oneshot::channel();
  let thread_state = Arc::clone(&state);
  std::thread::Builder::new()
    .name("riff-webauth".into())
    .spawn(move || {
      let result = catch_unwind(AssertUnwindSafe(|| {
        win32::run(&req, data_dir, &thread_state)
      }))
      .unwrap_or_else(|_| Err(LoginError::WebView("panic".into())));
      thread_state.store(FINISHED, Ordering::SeqCst);
      match &result {
        Ok(sealed) => tracing::info!(purpose = req.purpose, ?sealed, "sign-in done"),
        Err(error) => tracing::info!(purpose = req.purpose, %error, "sign-in ended"),
      }
      let _ = tx.send(result);
    })
    .map_err(|_| LoginError::WebView("thread could not start".into()))?;
  let cancel = LoginCancel(state);
  let limit = req.timeout.saturating_add(CALLER_MARGIN);
  Ok((cancel.clone(), wait(rx, cancel, busy, limit, req.purpose)))
}

/// Held by the caller's future: however it ends (result, deadline, future dropped), the window is asked to
/// close before `Busy` is freed, so a second sign-in never finds the first window still open.
struct Ending {
  cancel: LoginCancel,
  _busy: BusyGuard,
}

impl Drop for Ending {
  fn drop(&mut self) {
    // Runs before the fields are dropped: `Busy` is freed afterwards. No effect once the thread is done.
    self.cancel.cancel();
  }
}

/// Caller side of a sign-in: the thread's answer, or [`LoginError::TimedOut`] after `limit`.
fn wait(
  rx: tokio::sync::oneshot::Receiver<Result<SealedCookies, LoginError>>,
  cancel: LoginCancel,
  busy: BusyGuard,
  limit: Duration,
  purpose: &'static str,
) -> impl Future<Output = Result<SealedCookies, LoginError>> + Send {
  let ending = Ending {
    cancel,
    _busy: busy,
  };
  async move {
    let _ending = ending;
    match tokio::time::timeout(limit, rx).await {
      Ok(Ok(result)) => result,
      Ok(Err(_)) => Err(LoginError::WebView("sign-in thread ended".into())),
      Err(_) => {
        tracing::warn!(purpose, "sign-in window unresponsive, abandoned");
        Err(LoginError::TimedOut)
      }
    }
  }
}

fn validate(req: &LoginRequest) -> Result<(), LoginError> {
  let invalid = LoginError::InvalidRequest;
  if !valid_purpose(req.purpose) {
    return Err(invalid("purpose"));
  }
  if req.title.is_empty() || req.title.contains('\0') {
    return Err(invalid("title"));
  }
  if req.allowed_hosts.is_empty() || !req.allowed_hosts.iter().all(|h| plain_host(h)) {
    return Err(invalid("allowed_hosts"));
  }
  if !https_host(req.start_url).is_some_and(|host| host_allowed(req, &host)) {
    return Err(invalid("start_url"));
  }
  let cookie_hosts = req
    .cookie_urls
    .iter()
    .map(|u| https_host(u))
    .collect::<Option<Vec<_>>>()
    .filter(|hosts| !hosts.is_empty())
    .ok_or(invalid("cookie_urls"))?;
  let keep_ok = !req.keep_domains.is_empty()
    && req.keep_domains.iter().all(|d| {
      plain_host(d)
        && !public_suffix_only(d)
        && cookie_hosts.iter().any(|host| domain_covers(d, host))
    });
  if !keep_ok {
    return Err(invalid("keep_domains"));
  }
  let required_ok = !req.required.is_empty()
    && req.required.iter().all(|group| {
      !group.is_empty()
        && group
          .iter()
          .all(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic()))
    });
  if !required_ok {
    return Err(invalid("required"));
  }
  if req.timeout.is_zero() || req.timeout > MAX_TIMEOUT {
    return Err(invalid("timeout"));
  }
  match req.extraction {
    Extraction::Cookies => Ok(()),
  }
}

fn valid_purpose(purpose: &str) -> bool {
  !purpose.is_empty()
    && purpose
      .bytes()
      .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Lowercase ASCII domain name: `[a-z0-9-]` labels, no empty label, no wildcard, no `xn--` (IDN) label.
fn plain_host(host: &str) -> bool {
  host.len() <= 253
    && host.split('.').all(|label| {
      !label.is_empty()
        && label.len() <= 63
        && !label.starts_with("xn--")
        && label
          .bytes()
          .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// `com`, `co.uk`, `com.tr`: a name that would cover every site under it. Heuristic: one label, or two labels
/// whose first is a usual second level and whose last is a country code.
fn public_suffix_only(domain: &str) -> bool {
  match domain.split_once('.') {
    None => true,
    Some((second, tld)) => {
      !tld.contains('.') && tld.len() == 2 && SECOND_LEVEL_SUFFIXES.contains(&second)
    }
  }
}

/// `host` is `domain` or one of its subdomains.
fn domain_covers(domain: &str, host: &str) -> bool {
  host
    .strip_suffix(domain)
    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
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

fn host_allowed(req: &LoginRequest, host: &str) -> bool {
  let host = host.to_ascii_lowercase();
  plain_host(&host)
    && (req.allowed_hosts.contains(&host.as_str()) || req.allowed_extra.is_some_and(|f| f(&host)))
}

/// Fate of a main-frame navigation.
#[derive(Debug, PartialEq, Eq)]
enum Navigation {
  /// Shown in the window.
  Allow,
  /// Refused here, handed to the default browser.
  Browser,
  /// Refused (not `https`).
  Ignore,
}

fn classify_navigation(req: &LoginRequest, u: &str) -> Navigation {
  if !url::Url::parse(u).is_ok_and(|url| url.scheme() == "https") {
    return Navigation::Ignore;
  }
  match https_host(u) {
    Some(host) if host_allowed(req, &host) => Navigation::Allow,
    _ => Navigation::Browser,
  }
}

/// Main-frame navigation handler: `true` lets the window load `u`.
fn navigate(req: &LoginRequest, u: &str) -> bool {
  match classify_navigation(req, u) {
    Navigation::Allow => true,
    Navigation::Browser => {
      open_in_browser(u);
      false
    }
    Navigation::Ignore => false,
  }
}

/// Opens a refused page or a new-window request in the default browser. Logs the host only.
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

fn check_runtime(found: Option<&str>) -> Result<(), LoginError> {
  let Some(found) = found else {
    return Err(LoginError::RuntimeMissing);
  };
  if parse_runtime_version(found).is_some_and(|version| version >= MIN_RUNTIME) {
    return Ok(());
  }
  let found: String = found
    .chars()
    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ' ' | '-'))
    .take(32)
    .collect();
  Err(LoginError::RuntimeTooOld { found })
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

/// Seals the jar text. The clear text is zeroed when dropped, on this thread.
fn seal_jar(purpose: &'static str, jar: &CookieJar) -> Result<SealedCookies, LoginError> {
  let text = jar.to_netscape();
  let blob = secrets::seal(purpose, text.as_bytes())?;
  Ok(SealedCookies { purpose, blob })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn request() -> LoginRequest {
    youtube::YOUTUBE
  }

  fn rejected(req: &LoginRequest) -> Option<&'static str> {
    match validate(req) {
      Err(LoginError::InvalidRequest(field)) => Some(field),
      Err(other) => panic!("unexpected error {other:?}"),
      Ok(()) => None,
    }
  }

  #[test]
  fn the_youtube_preset_is_valid() {
    assert_eq!(rejected(&request()), None);
  }

  #[test]
  fn an_http_start_or_cookie_url_is_refused() {
    let req = LoginRequest {
      start_url: "http://music.youtube.com/",
      ..request()
    };
    assert_eq!(rejected(&req), Some("start_url"));
    let req = LoginRequest {
      cookie_urls: &["https://music.youtube.com", "http://www.youtube.com"],
      ..request()
    };
    assert_eq!(rejected(&req), Some("cookie_urls"));
    let req = LoginRequest {
      start_url: "https://user@music.youtube.com/",
      ..request()
    };
    assert_eq!(rejected(&req), Some("start_url"));
    let req = LoginRequest {
      start_url: "https://example.com/",
      ..request()
    };
    assert_eq!(rejected(&req), Some("start_url"));
  }

  #[test]
  fn a_wildcard_or_malformed_allowed_host_is_refused() {
    let cases: [&'static [&'static str]; 7] = [
      &["*.youtube.com"],
      &["music.youtube.com", "*"],
      &["Music.youtube.com"],
      &["music..youtube.com"],
      &[".youtube.com"],
      &["xn--yutube-wqf.com"],
      &[],
    ];
    for hosts in cases {
      let req = LoginRequest {
        allowed_hosts: hosts,
        ..request()
      };
      assert_eq!(rejected(&req), Some("allowed_hosts"), "{hosts:?}");
    }
  }

  #[test]
  fn a_bare_public_suffix_is_never_kept() {
    let cases: [&'static [&'static str]; 4] =
      [&["com"], &["co.uk"], &["com.tr"], &["youtube.com", "com"]];
    for keep in cases {
      let req = LoginRequest {
        keep_domains: keep,
        cookie_urls: &["https://www.youtube.com", "https://www.example.co.uk"],
        ..request()
      };
      assert_eq!(rejected(&req), Some("keep_domains"), "{keep:?}");
    }
    assert!(!public_suffix_only("youtube.com"));
    assert!(!public_suffix_only("google.co.uk"));
  }

  #[test]
  fn a_kept_domain_must_cover_a_cookie_url() {
    let req = LoginRequest {
      keep_domains: &["google.com"],
      ..request()
    };
    assert_eq!(rejected(&req), Some("keep_domains"));
    let req = LoginRequest {
      keep_domains: &["tube.com"],
      ..request()
    };
    assert_eq!(rejected(&req), Some("keep_domains"));
    let req = LoginRequest {
      keep_domains: &[],
      ..request()
    };
    assert_eq!(rejected(&req), Some("keep_domains"));
  }

  #[test]
  fn required_names_cannot_be_empty() {
    let cases: [&'static [&'static [&'static str]]; 4] =
      [&[], &[&[]], &[&["SID"], &[""]], &[&["A B"]]];
    for required in cases {
      let req = LoginRequest {
        required,
        ..request()
      };
      assert_eq!(rejected(&req), Some("required"), "{required:?}");
    }
  }

  #[test]
  fn purpose_and_timeout_are_bounded() {
    for purpose in ["", "YouTube", "you tube", "yt/1"] {
      let req = LoginRequest {
        purpose,
        ..request()
      };
      assert_eq!(rejected(&req), Some("purpose"), "{purpose}");
    }
    for timeout in [Duration::ZERO, MAX_TIMEOUT + Duration::from_secs(1)] {
      let req = LoginRequest {
        timeout,
        ..request()
      };
      assert_eq!(rejected(&req), Some("timeout"));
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
    assert_eq!(
      LoginError::Environment("WEBVIEW2_USER_DATA_FOLDER").to_string(),
      "Sign-in is disabled: a WebView2 setting on this PC (WEBVIEW2_USER_DATA_FOLDER) could expose \
       the session."
    );
  }

  #[test]
  fn navigation_follows_the_exact_host_list() {
    let req = request();
    for allowed in [
      "https://music.youtube.com/",
      "https://accounts.google.com/v3/signin/identifier?x=1",
      "https://ACCOUNTS.GOOGLE.COM/ServiceLogin",
      "https://accounts.google.fr/accounts/SetSID",
      "https://accounts.google.com.tr/accounts/SetSID",
      "https://accounts.google.co.uk/accounts/SetSID",
      "https://Accounts.Google.FR/accounts/SetSID",
      "https://consent.youtube.com/m",
    ] {
      assert_eq!(
        classify_navigation(&req, allowed),
        Navigation::Allow,
        "{allowed}"
      );
    }
    for browser in [
      "https://sites.google.com/view/x",
      "https://www.google.com/",
      "https://support.google.com/accounts",
      "https://accounts.google.com.evil.com/",
      "https://accounts.google.c0m/",
      "https://accounts.google.xn--p1ai/",
      "https://xn--accunts-6ya.google.com/",
      "https://accounts.googIe.com/",
      "https://music.youtube.com:444/",
      "https://user:pw@accounts.google.com/",
      "https://127.0.0.1/",
    ] {
      assert_eq!(
        classify_navigation(&req, browser),
        Navigation::Browser,
        "{browser}"
      );
    }
    for ignored in [
      "http://music.youtube.com/",
      "about:blank",
      "data:text/html,x",
      "javascript:alert(1)",
      "intent://x",
      "not a url",
    ] {
      assert_eq!(
        classify_navigation(&req, ignored),
        Navigation::Ignore,
        "{ignored}"
      );
    }
  }

  #[test]
  fn host_rules_lowercase_before_the_preset_predicate() {
    let req = request();
    assert!(host_allowed(&req, "ACCOUNTS.GOOGLE.FR"));
    assert!(host_allowed(&req, "Music.YouTube.com"));
    assert!(!host_allowed(&req, "accounts.google.fr."));
    assert!(!host_allowed(&req, "accounts.gооgle.fr"));
  }

  #[test]
  fn runtime_version_threshold() {
    assert!(check_runtime(Some("101.0.1210.39")).is_ok());
    assert!(check_runtime(Some("101.0.1210.40")).is_ok());
    assert!(check_runtime(Some("131.0.2903.70 beta")).is_ok());
    assert!(check_runtime(Some("101.0.1211.0")).is_ok());
    for old in ["101.0.1210.38", "100.9999.9999.9999", "86.0.616.0"] {
      assert!(
        matches!(check_runtime(Some(old)), Err(LoginError::RuntimeTooOld { found }) if found == old),
        "{old}"
      );
    }
    assert!(matches!(
      check_runtime(None),
      Err(LoginError::RuntimeMissing)
    ));
  }

  #[test]
  fn hostile_runtime_versions_are_too_old_and_sanitized() {
    let long = "9".repeat(40);
    for hostile in [
      "",
      "101",
      "101.0.1210",
      "101.0.1210.39.1",
      "+101.0.1210.39",
      "101.0.1210.-39",
      "4294967296.0.0.0",
      "101..1210.39",
      "１０１.0.1210.39",
      long.as_str(),
    ] {
      assert_eq!(parse_runtime_version(hostile), None, "{hostile}");
      assert!(matches!(
        check_runtime(Some(hostile)),
        Err(LoginError::RuntimeTooOld { .. })
      ));
    }
    let Err(LoginError::RuntimeTooOld { found }) = check_runtime(Some("1.2\u{1b}[31m\n<x>")) else {
      panic!("expected RuntimeTooOld");
    };
    assert_eq!(found, "1.231mx");
    let Err(LoginError::RuntimeTooOld { found }) = check_runtime(Some(&long)) else {
      panic!("expected RuntimeTooOld");
    };
    assert_eq!(found.len(), 32);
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
  fn sealed_cookies_debug_shows_the_size_only() {
    let sealed = SealedCookies {
      purpose: "youtube",
      blob: b"RIFFSEAL\x01SENTINEL".to_vec(),
    };
    assert_eq!(format!("{sealed:?}"), "SealedCookies(17 bytes)");
    assert_eq!(sealed.bytes().len(), 17);
  }

  #[test]
  fn sealed_cookies_open_with_their_purpose_only() {
    let jar = CookieJar::parse(".youtube.com\tTRUE\t/\tTRUE\t0\tSID\tfake\n");
    let sealed = seal_jar("youtube", &jar).expect("seal");
    assert_eq!(
      sealed
        .cookie("SID")
        .expect("unseal")
        .as_deref()
        .map(String::as_str),
      Some("fake")
    );
    assert_eq!(sealed.cookie("HSID").expect("unseal"), None);
    let other = SealedCookies {
      purpose: "spotify",
      blob: sealed.blob.clone(),
    };
    assert_eq!(other.cookie("SID"), Err(SealError::Unreadable));
  }

  #[test]
  fn dropping_the_future_closes_the_window_then_frees_busy() {
    let busy = BusyGuard::acquire().expect("no sign-in running in tests");
    let state = Arc::new(AtomicIsize::new(OPENING));
    let (_tx, rx) = tokio::sync::oneshot::channel();
    let future = wait(
      rx,
      LoginCancel(Arc::clone(&state)),
      busy,
      Duration::from_secs(1),
      "test",
    );
    assert!(BusyGuard::acquire().is_none());
    drop(future);
    assert_eq!(state.load(Ordering::SeqCst), CANCELLED);
    assert!(BusyGuard::acquire().is_some());
  }

  #[test]
  fn preset_purposes_are_unique() {
    let presets = [youtube::YOUTUBE];
    let mut purposes: Vec<&str> = presets.iter().map(|p| p.purpose).collect();
    purposes.sort_unstable();
    purposes.dedup();
    assert_eq!(purposes.len(), presets.len());
    assert!(presets.iter().all(|p| validate(p).is_ok()));
  }
}
