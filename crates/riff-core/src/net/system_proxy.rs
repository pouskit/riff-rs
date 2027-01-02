//! Proxy of the process, the single source for the clients of Riff, yt-dlp and the account page: the one typed in
//! Riff, else the one of the machine (environment variables, then the system settings, in the order of reqwest).
//! Fixed once per process: a change needs a restart of Riff.

use crate::logging;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderValue, Uri};
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use std::fmt;
use std::net::Ipv6Addr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::TcpStream;
use url::Url;

/// Address asked to know whether the proxy serves YouTube.
pub(crate) const YOUTUBE: &str = "https://www.youtube.com/";

/// Longest address read from the settings, in bytes.
const MAX_TYPED: usize = 2048;

/// Where every request goes when the typed address cannot be read: it fails at once, without DNS. Never direct.
const BLOCKED: &str = "http://127.0.0.1:0";

const UNREADABLE: &str = "The proxy address cannot be read";
const CREDENTIALS: &str = "The proxy asks for a user name and a password";
const SILENT: &str = "The proxy does not answer";

/// Settings as read from the machine. No `Debug`: the addresses may hold credentials.
#[derive(Default)]
pub struct Settings {
  /// `ALL_PROXY`, `HTTP_PROXY`, `HTTPS_PROXY` and `NO_PROXY`, in either case.
  pub all_proxy: String,
  pub http_proxy: String,
  pub https_proxy: String,
  pub no_proxy: String,
  /// Windows `ProxyEnable`, `ProxyServer`, `ProxyOverride` and `AutoConfigURL`.
  pub enabled: bool,
  pub server: String,
  pub bypass: String,
  pub script: String,
}

impl Settings {
  fn read() -> Self {
    let variable = |upper: &str, lower: &str| {
      std::env::var(upper)
        .or_else(|_| std::env::var(lower))
        .unwrap_or_default()
    };
    Self {
      all_proxy: variable("ALL_PROXY", "all_proxy"),
      http_proxy: variable("HTTP_PROXY", "http_proxy"),
      https_proxy: variable("HTTPS_PROXY", "https_proxy"),
      no_proxy: variable("NO_PROXY", "no_proxy"),
      ..Self::registry()
    }
  }

  #[cfg(windows)]
  fn registry() -> Self {
    let Ok(key) = windows_registry::CURRENT_USER
      .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    else {
      return Self::default();
    };
    let text = |name| key.get_string(name).unwrap_or_default();
    Self {
      enabled: key.get_u32("ProxyEnable").unwrap_or(0) != 0,
      server: text("ProxyServer"),
      bypass: text("ProxyOverride"),
      script: text("AutoConfigURL"),
      ..Self::default()
    }
  }

  #[cfg(not(windows))]
  fn registry() -> Self {
    Self::default()
  }

  fn script_only(&self) -> bool {
    !self.enabled && !self.script.trim().is_empty()
  }
}

/// What the settings page and the log say about the proxy. Never holds credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
  /// `host:port` of the proxy serving YouTube.
  InUse(String),
  /// `host:port` of a proxy that did not answer.
  Silent(String),
  /// The last request through the proxy was refused for want of credentials.
  Credentials,
  /// The address typed in Riff cannot be read: nothing goes out.
  Unreadable,
  /// Automatic proxy script without a fixed proxy: Riff cannot read it.
  Script,
}

/// What the last request through the proxy told of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
  Fine,
  Credentials,
  Silent,
}

pub struct SystemProxy {
  matcher: Matcher,
  hosts: Vec<String>,
  script: bool,
  /// Typed in Riff, not read from the machine.
  own: bool,
  unreadable: bool,
  state: AtomicU8,
}

impl fmt::Debug for SystemProxy {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("SystemProxy")
      .field("hosts", &self.hosts)
      .field("script", &self.script)
      .field("own", &self.own)
      .field("unreadable", &self.unreadable)
      .finish_non_exhaustive()
  }
}

/// Why a service was not reached: a proxy in the way is not a dead network.
#[must_use]
pub fn offline_error(proxy: Option<&SystemProxy>) -> &'static str {
  proxy
    .and_then(SystemProxy::trouble)
    .unwrap_or("Offline: no internet connection")
}

/// Whether `error` says that the proxy is in the way, as [`SystemProxy::trouble`] words it.
#[must_use]
pub fn is_trouble(error: &str) -> bool {
  [UNREADABLE, CREDENTIALS, SILENT].contains(&error)
}

static SHARED: OnceLock<Arc<SystemProxy>> = OnceLock::new();

/// Fixes the proxy of the process, before its first client: the address typed in Riff, else that of the machine.
pub fn start(own: Option<&str>) {
  let mut first = false;
  SHARED.get_or_init(|| {
    first = true;
    announced(own.map_or_else(SystemProxy::detect, SystemProxy::typed))
  });
  if !first {
    logging::log_entry(
      "WARN",
      "proxy chosen after the first network client: restart Riff to apply it",
    );
  }
}

/// The proxy of the process: that of the machine, read on the first call, unless [`start`] came first.
#[must_use]
pub fn shared() -> Arc<SystemProxy> {
  Arc::clone(SHARED.get_or_init(|| announced(SystemProxy::detect())))
}

fn announced(proxy: SystemProxy) -> Arc<SystemProxy> {
  match proxy.notice() {
    Some(Notice::InUse(label)) => {
      let origin = if proxy.own {
        "proxy set in Riff"
      } else {
        "system proxy"
      };
      logging::log_entry("NET", &format!("{origin} in use: {label}"));
    }
    Some(Notice::Unreadable) => logging::log_entry(
      "WARN",
      "the proxy address set in Riff cannot be read: nothing goes out",
    ),
    Some(Notice::Script) => logging::log_entry(
      "WARN",
      "automatic proxy script (PAC) not supported, no fixed system proxy",
    ),
    Some(Notice::Silent(_) | Notice::Credentials) | None => {}
  }
  Arc::new(proxy)
}

/// `scheme://[user:password@]host:port` of a typed address. `None` if it is not a proxy address.
fn parse_typed(address: &str) -> Option<String> {
  let address = address.trim();
  if address.len() > MAX_TYPED || address.chars().any(|c| c.is_whitespace() || c.is_control()) {
    return None;
  }
  let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
  let (scheme, default_port) = match scheme.to_ascii_lowercase().as_str() {
    "http" => ("http", 80),
    "https" => ("https", 443),
    "socks4" => ("socks4", 1080),
    "socks4a" => ("socks4a", 1080),
    // The proxy resolves the names, as for yt-dlp: else each one would reach the local DNS.
    "socks5" | "socks5h" => ("socks5h", 1080),
    _ => return None,
  };
  let rest = rest.strip_suffix('/').unwrap_or(rest);
  // The last `@`: a password may hold one, a host cannot.
  let (user, server) = match rest.rsplit_once('@') {
    Some((user, server)) => (Some(user), server),
    None => (None, rest),
  };
  let (host, port) = if let Some(bracketed) = server.strip_prefix('[') {
    let (ip, after) = bracketed.split_once(']')?;
    ip.parse::<Ipv6Addr>().ok()?;
    let port = match after {
      "" => None,
      _ => Some(after.strip_prefix(':')?),
    };
    (server.get(..ip.len() + 2)?, port)
  } else {
    let (host, port) = match server.split_once(':') {
      Some((host, port)) => (host, Some(port)),
      None => (server, None),
    };
    let named = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    if host.is_empty() || !host.bytes().all(named) {
      return None;
    }
    (host, port)
  };
  let port = match port {
    None => default_port,
    Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => {
      port.parse::<u16>().ok().filter(|port| *port != 0)?
    }
    Some(_) => return None,
  };
  let credentials = user.map_or_else(String::new, |user| {
    let (user, password) = user.split_once(':').unwrap_or((user, ""));
    format!("{}:{}@", encode(&decode(user)), encode(&decode(password)))
  });
  Some(format!("{scheme}://{credentials}{host}:{port}"))
}

/// Percent-decoded, `+` and `&` kept as they are.
fn decode(text: &str) -> String {
  let pair = format!("k={}", text.replace('+', "%2B").replace('&', "%26"));
  url::form_urlencoded::parse(pair.as_bytes())
    .next()
    .map(|(_, value)| value.into_owned())
    .unwrap_or_default()
}

impl SystemProxy {
  fn detect() -> Self {
    let settings = Settings::read();
    // `hyper-util` reads nothing in a `ProxyServer` written per protocol: everything would go direct.
    if settings.enabled && settings.server.contains('=') {
      Self::new(&settings)
    } else {
      Self::from_matcher(Matcher::from_system(), settings.script_only())
    }
  }

  /// The rules of `hyper-util` applied to the given settings.
  #[must_use]
  pub fn new(settings: &Settings) -> Self {
    let registry = |scheme| {
      settings
        .enabled
        .then(|| per_scheme(&settings.server, scheme))
        .flatten()
    };
    // As in `hyper-util`: a variable wins over the registry value of the same protocol.
    let pick = |variable: &str, scheme| {
      if variable.is_empty() {
        registry(scheme).unwrap_or_default().to_string()
      } else {
        variable.to_string()
      }
    };
    let excluded = if settings.no_proxy.is_empty() && settings.enabled {
      bypass_list(&settings.bypass)
    } else {
      settings.no_proxy.clone()
    };
    let matcher = Matcher::builder()
      .all(settings.all_proxy.as_str())
      .http(pick(&settings.http_proxy, "http"))
      .https(pick(&settings.https_proxy, "https"))
      .no(excluded)
      .build_lossy();
    Self::from_matcher(matcher, settings.script_only())
  }

  /// The proxy typed in Riff: it serves everything, without any exclusion.
  #[must_use]
  pub fn typed(address: &str) -> Self {
    let through = |address: &str| {
      let mut proxy = Self::from_matcher(Matcher::builder().all(address).build_lossy(), false);
      proxy.own = true;
      proxy
    };
    parse_typed(address)
      .map(|address| through(&address))
      // `Url` refuses some hosts the matcher takes: no proxy for a request would mean a direct one.
      .filter(|proxy| proxy.hosts.len() == 2)
      .unwrap_or_else(|| Self {
        unreadable: true,
        ..through(BLOCKED)
      })
  }

  /// Whether `address` can be used as a proxy typed in Riff.
  #[must_use]
  pub fn readable(address: &str) -> bool {
    !Self::typed(address).unreadable
  }

  fn from_matcher(matcher: Matcher, script: bool) -> Self {
    let mut proxy = Self {
      matcher,
      hosts: Vec::new(),
      script,
      own: false,
      unreadable: false,
      state: AtomicU8::new(State::Fine as u8),
    };
    // The matcher does not expose its proxies: ask each for a name no exclusion list holds.
    proxy.hosts = ["http", "https"]
      .into_iter()
      .filter_map(|scheme| proxy.intercept(scheme, "probe.invalid"))
      .filter_map(|address| address.host_str().map(str::to_string))
      .collect();
    proxy
  }

  fn intercept(&self, scheme: &str, host: &str) -> Option<Url> {
    let target = Uri::builder()
      .scheme(scheme)
      .authority(host)
      .path_and_query("/")
      .build()
      .ok()?;
    with_credentials(&self.matcher.intercept(&target)?)
  }

  /// Address of the proxy of a request to `url`, credentials included.
  #[must_use]
  pub fn for_url(&self, url: &Url) -> Option<Url> {
    self.intercept(url.scheme(), url.host_str()?)
  }

  #[must_use]
  pub fn in_use(&self) -> bool {
    !self.hosts.is_empty()
  }

  #[must_use]
  pub fn host_of_proxy(&self, name: &str) -> bool {
    let name = name.trim_end_matches('.');
    self
      .hosts
      .iter()
      .any(|host| host.trim_end_matches('.').eq_ignore_ascii_case(name))
  }

  /// `host:port` of the proxy of a request to `target`, never its credentials.
  #[must_use]
  pub fn label(&self, target: &Url) -> Option<String> {
    let proxy = self.for_url(target)?;
    let host = proxy.host_str()?;
    Some(match proxy.port_or_known_default() {
      Some(port) => format!("{host}:{port}"),
      None => host.to_string(),
    })
  }

  /// Typed in Riff.
  #[must_use]
  pub fn own(&self) -> bool {
    self.own
  }

  fn state(&self) -> State {
    match self.state.load(Ordering::Relaxed) {
      state if state == State::Credentials as u8 => State::Credentials,
      state if state == State::Silent as u8 => State::Silent,
      _ => State::Fine,
    }
  }

  pub(crate) fn set_state(&self, state: State) {
    self.state.store(state as u8, Ordering::Relaxed);
  }

  /// Why nothing gets through this proxy, if it is known.
  #[must_use]
  pub fn trouble(&self) -> Option<&'static str> {
    if self.unreadable {
      return Some(UNREADABLE);
    }
    match self.state() {
      State::Fine => None,
      State::Credentials => Some(CREDENTIALS),
      State::Silent => Some(SILENT),
    }
  }

  #[must_use]
  pub fn notice(&self) -> Option<Notice> {
    if self.unreadable {
      return Some(Notice::Unreadable);
    }
    let state = self.state();
    if state == State::Credentials {
      return Some(Notice::Credentials);
    }
    let youtube = Url::parse(YOUTUBE).ok()?;
    match self.label(&youtube) {
      Some(label) if state == State::Silent => Some(Notice::Silent(label)),
      Some(label) => Some(Notice::InUse(label)),
      None => self.script.then_some(Notice::Script),
    }
  }

  /// Opens a connection to the proxy of YouTube and keeps what it tells. `true` without such a proxy.
  pub async fn answers(&self, timeout: Duration) -> bool {
    if self.unreadable {
      return false;
    }
    let Some(proxy) = Url::parse(YOUTUBE)
      .ok()
      .and_then(|youtube| self.for_url(&youtube))
    else {
      return true;
    };
    let Some(host) = proxy.host_str() else {
      return false;
    };
    // Only a SOCKS address has no default port in `Url`.
    let port = proxy.port_or_known_default().unwrap_or(1080);
    let connected = TcpStream::connect((host.trim_matches(['[', ']']), port));
    let answered = matches!(tokio::time::timeout(timeout, connected).await, Ok(Ok(_)));
    if answered {
      // A password asked for meanwhile still stands: a connection says nothing of it.
      let _ = self.state.compare_exchange(
        State::Silent as u8,
        State::Fine as u8,
        Ordering::Relaxed,
        Ordering::Relaxed,
      );
    } else {
      self.set_state(State::Silent);
    }
    answered
  }

  /// Argument that gives the typed proxy to the browser of the account page, without its credentials.
  #[must_use]
  pub fn browser_argument(&self) -> Option<String> {
    // Not the port 0 of `BLOCKED`: should Chromium reject it, the page would go direct.
    if self.unreadable {
      return Some("--proxy-server=http://127.0.0.1:1".to_string());
    }
    if !self.own {
      return None;
    }
    let proxy = self.for_url(&Url::parse(YOUTUBE).ok()?)?;
    // Chromium knows neither suffix, and leaves the names to a SOCKS proxy anyway.
    let scheme = match proxy.scheme() {
      "socks5h" => "socks5",
      "socks4a" => "socks4",
      scheme => scheme,
    };
    let host = proxy.host_str()?;
    let port = proxy.port_or_known_default()?;
    Some(format!("--proxy-server={scheme}://{host}:{port}"))
  }
}

fn with_credentials(intercept: &Intercept) -> Option<Url> {
  let mut proxy = Url::parse(&intercept.uri().to_string()).ok()?;
  let credentials = match intercept.raw_auth() {
    Some((user, password)) => Some((user.to_string(), password.to_string())),
    None => intercept.basic_auth().and_then(decode_basic),
  };
  if let Some((user, password)) = credentials {
    proxy.set_username(&encode(&user)).ok()?;
    proxy.set_password(Some(&encode(&password))).ok()?;
  }
  Some(proxy)
}

fn decode_basic(header: &HeaderValue) -> Option<(String, String)> {
  let encoded = header.to_str().ok()?.strip_prefix("Basic ")?;
  let text = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
  let (user, password) = text.split_once(':')?;
  Some((user.to_string(), password.to_string()))
}

/// Percent-encodes all that could be read otherwise: `Url` keeps a literal `%`, decoded by whoever reads the address.
fn encode(text: &str) -> String {
  url::form_urlencoded::byte_serialize(text.as_bytes())
    .collect::<String>()
    .replace('+', "%20")
}

/// Entry of a Windows `ProxyServer` for one protocol: `host:port` for all, or `http=host:port;https=host:port`.
#[must_use]
pub fn per_scheme<'a>(server: &'a str, scheme: &str) -> Option<&'a str> {
  let value = if server.contains('=') {
    server
      .split(';')
      .filter_map(|entry| entry.split_once('='))
      .find(|(name, _)| name.trim().eq_ignore_ascii_case(scheme))?
      .1
  } else {
    server
  };
  Some(value.trim()).filter(|value| !value.is_empty())
}

/// Windows `ProxyOverride` as a `NO_PROXY` list, as `hyper-util` normalizes it. `<local>` is ignored.
#[must_use]
pub fn bypass_list(value: &str) -> String {
  value
    .split(';')
    .map(str::trim)
    .filter(|entry| !entry.is_empty() && !entry.eq_ignore_ascii_case("<local>"))
    .map(|entry| wildcard_to_cidr(entry).unwrap_or_else(|| entry.replace("*.", "")))
    .collect::<Vec<_>>()
    .join(",")
}

/// `192.168.*` as `192.168.0.0/16`.
fn wildcard_to_cidr(entry: &str) -> Option<String> {
  let parts: Vec<&str> = entry.split('.').collect();
  let fixed = parts.iter().position(|part| *part == "*")?;
  if fixed == 0 || fixed > 3 || parts[fixed..].iter().any(|part| *part != "*") {
    return None;
  }
  let mut octets = [0u8; 4];
  for (octet, part) in octets.iter_mut().zip(&parts[..fixed]) {
    *octet = part.parse().ok()?;
  }
  let [a, b, c, d] = octets;
  Some(format!("{a}.{b}.{c}.{d}/{}", fixed * 8))
}

/// Proxy of an HTTPS request to `host` under these settings.
#[must_use]
pub fn proxy_for(host: &str, settings: &Settings) -> Option<Url> {
  SystemProxy::new(settings).intercept("https", host)
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::net::TcpListener;

  fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
  }

  fn registry(server: &str, bypass: &str) -> Settings {
    Settings {
      enabled: true,
      server: server.to_string(),
      bypass: bypass.to_string(),
      ..Settings::default()
    }
  }

  fn variable(https_proxy: &str) -> Settings {
    Settings {
      https_proxy: https_proxy.to_string(),
      ..Settings::default()
    }
  }

  #[test]
  fn proxy_server_is_read_per_protocol() {
    for (server, http, https) in [
      ("a:1", Some("a:1"), Some("a:1")),
      ("http=a:1;https=b:2", Some("a:1"), Some("b:2")),
      ("https=b:2", None, Some("b:2")),
      ("http=a:1", Some("a:1"), None),
      (" HTTP = a:1 ; https= b:2 ; ", Some("a:1"), Some("b:2")),
      ("", None, None),
      ("   ", None, None),
      ("https=;;=x;ftp", None, None),
    ] {
      assert_eq!(per_scheme(server, "http"), http, "{server:?}");
      assert_eq!(per_scheme(server, "https"), https, "{server:?}");
    }
    for hostile in [
      "https=b:2=c",
      "https=ht tp://x",
      "https=file:///etc/passwd",
      "https=\0\u{202e}:1",
      "=",
    ] {
      assert_eq!(
        proxy_for("www.youtube.com", &registry(hostile, "")),
        None,
        "{hostile:?}"
      );
    }
  }

  #[test]
  fn proxy_override_is_read_as_reqwest_does() {
    assert_eq!(
      bypass_list("*.corp; <local> ;192.168.*; intranet ;"),
      "corp,192.168.0.0/16,intranet"
    );
    assert_eq!(bypass_list("10.*.*.*"), "10.0.0.0/8");
    assert_eq!(bypass_list("<LOCAL>"), "");
    assert_eq!(bypass_list(""), "");
  }

  #[test]
  fn exclusions_and_variables_come_before_the_registry() {
    let settings = registry(
      "http=a.test:1;https=b.test:2",
      "*.corp;<local>;localhost;10.*",
    );
    let of = |host: &str, settings: &Settings| proxy_for(host, settings).map(String::from);
    assert_eq!(
      of("www.youtube.com", &settings).as_deref(),
      Some("http://b.test:2/")
    );
    for host in ["x.corp", "corp", "localhost", "10.1.2.3"] {
      assert_eq!(of(host, &settings), None, "{host}");
    }
    let disabled = Settings {
      enabled: false,
      ..registry("b.test:2", "")
    };
    assert_eq!(of("www.youtube.com", &disabled), None);
    let env = Settings {
      https_proxy: "env.test:3".to_string(),
      no_proxy: "only.this".to_string(),
      ..registry("https=b.test:2", "*.corp")
    };
    assert_eq!(of("x.corp", &env).as_deref(), Some("http://env.test:3/"));
    assert_eq!(of("only.this", &env), None);
  }

  #[test]
  fn credentials_reach_the_proxy_address_and_nothing_else() {
    let settings = variable("http://sentinel%40user:sentinel%25%3A%20%C3%A9@proxy.test:8080");
    let proxy = SystemProxy::new(&settings);
    let youtube = url(YOUTUBE);
    let address = proxy.for_url(&youtube).unwrap();
    assert_eq!(address.host_str(), Some("proxy.test"));
    // Read back as reqwest reads it.
    let read = Matcher::builder()
      .all(address.as_str())
      .build_lossy()
      .intercept(&Uri::from_static(YOUTUBE))
      .unwrap();
    assert_eq!(
      read.basic_auth().unwrap().to_str().unwrap(),
      format!("Basic {}", STANDARD.encode("sentinel@user:sentinel%: é"))
    );
    assert_eq!(proxy.label(&youtube).as_deref(), Some("proxy.test:8080"));
    assert_eq!(
      proxy.notice(),
      Some(Notice::InUse("proxy.test:8080".to_string()))
    );
    assert!(!format!("{proxy:?}").contains("sentinel"), "{proxy:?}");
    let socks = SystemProxy::new(&variable("socks5://u:p@s.test:1080"));
    let address = socks.for_url(&youtube).unwrap();
    assert_eq!((address.username(), address.password()), ("u", Some("p")));
    assert_eq!(socks.label(&youtube).as_deref(), Some("s.test:1080"));
  }

  #[test]
  fn only_the_proxy_names_are_known() {
    let proxy = SystemProxy::new(&registry(
      "http=Web.Proxy.test:1;https=tls.proxy.test:2",
      "*.corp",
    ));
    assert!(proxy.in_use());
    assert!(proxy.host_of_proxy("web.proxy.test"));
    assert!(proxy.host_of_proxy("TLS.proxy.test."));
    assert!(!proxy.host_of_proxy("www.youtube.com"));
    assert!(!proxy.host_of_proxy("proxy.test"));
    let none = SystemProxy::new(&Settings::default());
    assert!(!none.in_use());
    assert_eq!(none.notice(), None);
  }

  #[test]
  fn a_script_without_a_fixed_proxy_is_reported() {
    let script = |enabled| Settings {
      script: "http://wpad.test/proxy.pac".to_string(),
      enabled,
      ..Settings::default()
    };
    assert_eq!(
      SystemProxy::new(&script(false)).notice(),
      Some(Notice::Script)
    );
    assert_eq!(SystemProxy::new(&script(true)).notice(), None);
  }

  const BLOCKED: &str = "http://127.0.0.1:0/";

  fn read_as(address: &str) -> Option<String> {
    SystemProxy::typed(address)
      .for_url(&url(YOUTUBE))
      .map(String::from)
  }

  #[test]
  fn a_typed_address_gets_its_scheme_and_its_default_port() {
    for (typed, read, label) in [
      (
        "proxy.test:8080",
        "http://proxy.test:8080/",
        "proxy.test:8080",
      ),
      (
        " 127.0.0.1:10808 ",
        "http://127.0.0.1:10808/",
        "127.0.0.1:10808",
      ),
      ("http://proxy.test", "http://proxy.test/", "proxy.test:80"),
      (
        "https://proxy.test",
        "https://proxy.test/",
        "proxy.test:443",
      ),
      (
        "HTTP://Proxy_1.test:3128/",
        "http://proxy_1.test:3128/",
        "proxy_1.test:3128",
      ),
      ("socks4://s.test", "socks4://s.test:1080/", "s.test:1080"),
      ("socks4a://s.test:9", "socks4a://s.test:9/", "s.test:9"),
      // The proxy resolves the names, as yt-dlp asks it to: none goes to the local DNS.
      ("socks5://s.test", "socks5h://s.test:1080/", "s.test:1080"),
      (
        "socks5h://[::1]:1081",
        "socks5h://[::1]:1081/",
        "[::1]:1081",
      ),
      ("[fe80::1]", "http://[fe80::1]/", "[fe80::1]:80"),
    ] {
      let proxy = SystemProxy::typed(typed);
      assert_eq!(read_as(typed).as_deref(), Some(read), "{typed:?}");
      assert_eq!(
        proxy.notice(),
        Some(Notice::InUse(label.to_string())),
        "{typed:?}"
      );
      assert!(proxy.own() && SystemProxy::readable(typed), "{typed:?}");
    }
    assert!(!SystemProxy::new(&variable("proxy.test:1")).own());
  }

  #[test]
  fn a_typed_proxy_serves_everything() {
    let proxy = SystemProxy::typed("proxy.test:8080");
    for target in [
      "http://localhost/",
      "http://127.0.0.1/",
      "https://192.168.1.1/",
      "https://printer.local/",
      "https://www.youtube.com/",
      "http://example.com/",
    ] {
      assert!(proxy.for_url(&url(target)).is_some(), "{target}");
    }
  }

  #[test]
  fn an_unreadable_address_never_means_a_direct_connection() {
    let long = format!("{}.test:1", "a".repeat(MAX_TYPED));
    for hostile in [
      "",
      "   ",
      "\"",
      "http://\"",
      "proxy.test:8080\" --no-sandbox",
      "proxy.test:8080 --proxy-bypass-list=*",
      "proxy.test\n:80",
      "proxy.test\0:80",
      "--proxy-server=x",
      "http://--proxy-server=x:1",
      "ftp://proxy.test",
      "file:///etc/passwd",
      "://proxy.test",
      "http://",
      "http://:80",
      "proxy.test:0",
      "proxy.test:65536",
      "proxy.test:+80",
      "proxy.test:",
      "::1",
      "[::1",
      "[not-an-ip]:1",
      "[::1]x",
      "proxy.test/path",
      "proxy.test:1?x",
      "pr\u{f6}xy.test:1",
      "a,b.test:1",
      "http://a.1:80",
      "999.999.999.999:1",
      long.as_str(),
    ] {
      let proxy = SystemProxy::typed(hostile);
      assert!(!SystemProxy::readable(hostile), "{hostile:?}");
      for target in [YOUTUBE, "http://example.com/", "http://localhost/"] {
        assert_eq!(
          proxy.for_url(&url(target)).map(String::from).as_deref(),
          Some(BLOCKED),
          "{hostile:?}"
        );
      }
      assert_eq!(proxy.notice(), Some(Notice::Unreadable), "{hostile:?}");
      assert_eq!(
        proxy.browser_argument().as_deref(),
        Some("--proxy-server=http://127.0.0.1:1"),
        "{hostile:?}"
      );
      assert_eq!(
        offline_error(Some(&proxy)),
        "The proxy address cannot be read"
      );
    }
  }

  #[test]
  fn typed_credentials_reach_the_proxy_and_nothing_else() {
    for typed in [
      "http://sentinel@user:sentinel#%:a/ss?+&@proxy.test:8080",
      "http://sentinel%40user:sentinel%23%25%3Aa%2Fss%3F%2B%26@proxy.test:8080",
    ] {
      let proxy = SystemProxy::typed(typed);
      let address = proxy.for_url(&url(YOUTUBE)).unwrap();
      // Read back as reqwest reads it.
      let read = Matcher::builder()
        .all(address.as_str())
        .build_lossy()
        .intercept(&Uri::from_static(YOUTUBE))
        .unwrap();
      assert_eq!(
        read.basic_auth().unwrap().to_str().unwrap(),
        format!(
          "Basic {}",
          STANDARD.encode("sentinel@user:sentinel#%:a/ss?+&")
        ),
        "{typed}"
      );
      let shown = format!(
        "{proxy:?} {:?} {:?} {:?}",
        proxy.notice(),
        proxy.label(&url(YOUTUBE)),
        proxy.browser_argument()
      );
      assert!(!shown.contains("sentinel"), "{shown}");
    }
  }

  #[test]
  fn the_browser_gets_the_typed_proxy_without_its_credentials() {
    for (typed, argument) in [
      ("u:secret@proxy.test", "http://proxy.test:80"),
      ("https://proxy.test:8443", "https://proxy.test:8443"),
      ("socks5://u:secret@s.test", "socks5://s.test:1080"),
      ("socks5h://s.test:9", "socks5://s.test:9"),
      ("socks4a://s.test", "socks4://s.test:1080"),
      ("socks4://s.test", "socks4://s.test:1080"),
      ("http://[::1]:3128", "http://[::1]:3128"),
    ] {
      assert_eq!(
        SystemProxy::typed(typed).browser_argument(),
        Some(format!("--proxy-server={argument}")),
        "{typed}"
      );
    }
    // The browser reads the proxy of the machine by itself.
    let machine = SystemProxy::new(&variable("proxy.test:1"));
    assert_eq!(machine.browser_argument(), None);
  }

  #[tokio::test]
  async fn a_proxy_answers_or_not_and_may_come_back() {
    let wait = Duration::from_secs(2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let label = format!("127.0.0.1:{port}");
    let proxy = SystemProxy::typed(&format!("socks5://u:secret@127.0.0.1:{port}"));
    assert!(proxy.answers(wait).await);
    assert_eq!(proxy.notice(), Some(Notice::InUse(label.clone())));

    drop(listener);
    assert!(!proxy.answers(wait).await);
    assert_eq!(proxy.notice(), Some(Notice::Silent(label.clone())));
    assert_eq!(offline_error(Some(&proxy)), "The proxy does not answer");

    let _listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    assert!(proxy.answers(wait).await);
    assert_eq!(proxy.notice(), Some(Notice::InUse(label)));
    // Taking a connection says nothing of the password it may want.
    proxy.set_state(State::Credentials);
    assert!(proxy.answers(wait).await);
    assert_eq!(proxy.notice(), Some(Notice::Credentials));
    assert!(!SystemProxy::typed("not a proxy").answers(wait).await);
    assert!(SystemProxy::new(&Settings::default()).answers(wait).await);
  }
}
