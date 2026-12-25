//! Proxy of the machine, the single source for the clients of Riff and for yt-dlp: environment variables, then the
//! system settings, in the order of reqwest. Read once per process: a change needs a restart of Riff.

use crate::logging;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderValue, Uri};
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use url::Url;

/// Address asked to know whether the proxy serves YouTube.
pub(crate) const YOUTUBE: &str = "https://www.youtube.com/";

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

/// What the settings page and the log say about the proxy of the machine. Never holds credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
  /// `host:port` of the proxy serving YouTube.
  InUse(String),
  /// The last request through the proxy was refused for want of credentials.
  Credentials,
  /// Automatic proxy script without a fixed proxy: Riff cannot read it.
  Script,
}

pub struct SystemProxy {
  matcher: Matcher,
  hosts: Vec<String>,
  script: bool,
  asks_credentials: AtomicBool,
}

impl fmt::Debug for SystemProxy {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("SystemProxy")
      .field("hosts", &self.hosts)
      .field("script", &self.script)
      .finish_non_exhaustive()
  }
}

/// Why a service was not reached: a proxy that asks for credentials is not a dead network.
#[must_use]
pub fn offline_error(proxy: Option<&SystemProxy>) -> &'static str {
  if proxy.is_some_and(SystemProxy::asks_credentials) {
    "The proxy asks for a user name and a password"
  } else {
    "Offline: no internet connection"
  }
}

/// The proxy of this machine, read on the first call.
#[must_use]
pub fn shared() -> Arc<SystemProxy> {
  static SHARED: OnceLock<Arc<SystemProxy>> = OnceLock::new();
  Arc::clone(SHARED.get_or_init(|| {
    let proxy = SystemProxy::detect();
    match proxy.notice() {
      Some(Notice::InUse(label)) => {
        logging::log_entry("NET", &format!("system proxy in use: {label}"));
      }
      Some(Notice::Script) => logging::log_entry(
        "WARN",
        "automatic proxy script (PAC) not supported, no fixed system proxy",
      ),
      Some(Notice::Credentials) | None => {}
    }
    Arc::new(proxy)
  }))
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
      .build();
    Self::from_matcher(matcher, settings.script_only())
  }

  fn from_matcher(matcher: Matcher, script: bool) -> Self {
    let mut proxy = Self {
      matcher,
      hosts: Vec::new(),
      script,
      asks_credentials: AtomicBool::new(false),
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

  #[must_use]
  pub fn asks_credentials(&self) -> bool {
    self.asks_credentials.load(Ordering::Relaxed)
  }

  pub(crate) fn set_asks_credentials(&self, asks: bool) {
    self.asks_credentials.store(asks, Ordering::Relaxed);
  }

  #[must_use]
  pub fn notice(&self) -> Option<Notice> {
    if self.asks_credentials() {
      return Some(Notice::Credentials);
    }
    let youtube = Url::parse(YOUTUBE).ok()?;
    match self.label(&youtube) {
      Some(label) => Some(Notice::InUse(label)),
      None => self.script.then_some(Notice::Script),
    }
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
      .build()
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
}
