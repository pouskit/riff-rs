//! Single network client of the core. No request goes anywhere else: `clippy.toml` forbids building a client outside this file.
//!
//! The check happens at two levels, because neither is enough alone:
//! - on the URL, at each hop (a literal IP never goes through the DNS resolver);
//! - on the resolved address, in the resolver (a public name can point to a private address).

pub mod allowlist;
#[cfg(feature = "replay")]
pub mod replay;
pub mod system_proxy;

use crate::logging;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode, redirect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use system_proxy::{State, SystemProxy};
use url::{Host, Url};

const MAX_REDIRECTS: usize = 5;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Under the total time of the test of an address: a proxy that never answers is told apart from a slow site.
const PROXY_TRIAL_TIMEOUT: Duration = Duration::from_secs(6);
const TOOLS_TIMEOUT: Duration = Duration::from_secs(25);
const SERVICE_MAX_BYTES: u64 = 64 * 1024 * 1024;
const IMAGE_MAX_BYTES: u64 = 10 * 1024 * 1024;
const LOCAL_MAX_BYTES: u64 = 16 * 1024 * 1024;
const STREAM_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const VISITOR_TTL: Duration = Duration::from_secs(6 * 3600);

/// Address family of a connection. YouTube refuses per family, and a stream URL only answers the one that asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
  V4,
  V6,
}

impl Family {
  #[must_use]
  pub fn of(ip: IpAddr) -> Self {
    if ip.is_ipv4() { Self::V4 } else { Self::V6 }
  }

  #[must_use]
  pub fn other(self) -> Self {
    match self {
      Self::V4 => Self::V6,
      Self::V6 => Self::V4,
    }
  }

  #[must_use]
  pub fn label(self) -> &'static str {
    match self {
      Self::V4 => "ipv4",
      Self::V6 => "ipv6",
    }
  }

  fn unspecified(self) -> IpAddr {
    match self {
      Self::V4 => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
      Self::V6 => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }
  }
}

/// Family a stream URL was issued to (`ip` parameter of googlevideo).
#[must_use]
pub fn family_of(url: &Url) -> Option<Family> {
  url
    .query_pairs()
    .find(|(key, _)| key == "ip")
    .and_then(|(_, value)| value.parse().ok())
    .map(Family::of)
}

/// What a client is allowed to contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
  /// Hosts of [`allowlist`] only, redirects included.
  Service,
  /// Any public host: private addresses refused, 10 MB at most, `image/*` type.
  PublicImage,
  /// Private network and loopback only, never a public host.
  Local,
}

impl Profile {
  const fn label(self) -> &'static str {
    match self {
      Self::Service => "service",
      Self::PublicImage => "public-image",
      Self::Local => "local",
    }
  }
}

/// Reason for a refusal by the network policy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Blocked {
  #[error("unsupported scheme")]
  Scheme,
  #[error("missing host")]
  NoHost,
  #[error("private address refused: {0}")]
  PrivateAddress(String),
  #[error("host not allowed: {0}")]
  HostNotAllowed(String),
  #[error("public host refused by the local profile: {0}")]
  NotLocal(String),
  #[error("too many redirects")]
  TooManyRedirects,
}

/// Request error. The message never contains the URL (path and parameters may carry tokens).
#[derive(Debug, thiserror::Error)]
pub enum Error {
  #[error(transparent)]
  Blocked(#[from] Blocked),
  #[error("invalid url")]
  InvalidUrl,
  #[error("response larger than {limit} bytes")]
  TooLarge { limit: u64 },
  #[error("response is not an image")]
  NotImage,
  #[error("invalid json: {0}")]
  Decode(#[from] serde_json::Error),
  #[error("{0}")]
  Request(reqwest::Error),
  /// The proxy refused the tunnel of an HTTPS request, or the SOCKS handshake, for want of credentials.
  #[error("{0}")]
  ProxyAuth(reqwest::Error),
  /// Fixture missing, unreadable or rejected at recording. The message carries the URL: reserved for tests.
  #[cfg(feature = "replay")]
  #[error("replay: {0}")]
  Replay(String),
}

impl Error {
  /// True if the request timed out.
  #[must_use]
  pub fn is_timeout(&self) -> bool {
    matches!(self, Self::Request(e) | Self::ProxyAuth(e) if e.is_timeout())
  }

  /// True if the connection failed.
  #[must_use]
  pub fn is_connect(&self) -> bool {
    matches!(self, Self::Request(e) | Self::ProxyAuth(e) if e.is_connect())
  }

  /// True if sending the request failed.
  #[must_use]
  pub fn is_request(&self) -> bool {
    matches!(self, Self::Request(e) | Self::ProxyAuth(e) if e.is_request())
  }

  /// True if the network policy refused the request.
  #[must_use]
  pub fn is_blocked(&self) -> bool {
    matches!(self, Self::Blocked(_))
  }

  /// What the failure of a request sent through a proxy tells of it. `None`: nothing, as when the proxy answered
  /// that it cannot reach the site.
  fn proxy_state(&self) -> Option<State> {
    match self {
      Self::ProxyAuth(_) => Some(State::Credentials),
      Self::Request(e) => (e.is_connect() && e.is_timeout() || chain_ends_with(e, &UNANSWERED))
        .then_some(State::Silent),
      _ => None,
    }
  }
}

// Messages of `hyper-util` 0.1.21 (`client/legacy/connect`), whose error types `reqwest` does not expose. The tests
// of this module raise each one with a local server.
const REFUSED_CREDENTIALS: [&str; 3] = [
  "proxy authorization required",
  "credentials not accepted",
  "server does not support user/pass authentication",
];
const UNANSWERED: [&str; 6] = [
  "failed to create underlying connection",
  "tcp connect error",
  "dns error",
  "tunnel error: unexpected end of file",
  "io error establishing tunnel",
  "io error during SOCKS handshake",
];

fn chain_ends_with(err: &reqwest::Error, endings: &[&str]) -> bool {
  let first: &(dyn std::error::Error + 'static) = err;
  std::iter::successors(Some(first), |current| current.source()).any(|current| {
    let text = current.to_string();
    endings.iter().any(|ending| text.ends_with(ending))
  })
}

impl From<reqwest::Error> for Error {
  // The resolver and redirects signal a refusal by a `Blocked` buried in the reqwest error chain.
  fn from(err: reqwest::Error) -> Self {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(current) = source {
      if let Some(blocked) = current.downcast_ref::<Blocked>() {
        return Self::Blocked(blocked.clone());
      }
      source = current.source();
    }
    if chain_ends_with(&err, &REFUSED_CREDENTIALS) {
      Self::ProxyAuth(err.without_url())
    } else {
      Self::Request(err.without_url())
    }
  }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
  let [a, b, c, _] = ip.octets();
  ip.is_loopback()
    || ip.is_private()
    || ip.is_link_local()
    || ip.is_broadcast()
    || ip.is_multicast()
    || a == 0
    || a >= 240
    || (a == 100 && (64..128).contains(&b))
    || (a == 192 && b == 0 && c == 0)
}

// Embedded IPv4: mapped `::ffff:0:0/96`, compatible `::/96`, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
  let s = ip.segments();
  let from = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
  match s {
    [0, 0, 0, 0, 0, 0xffff, hi, lo]
    | [0, 0, 0, 0, 0, 0, hi, lo]
    | [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(from(hi, lo)),
    [0x2002, hi, lo, ..] => Some(from(hi, lo)),
    _ => None,
  }
}

/// True for any address that is not public: loopback, private networks, link-local, CGNAT, multicast,
/// unspecified, and the IPv6 forms that embed such an IPv4 address.
#[must_use]
pub fn is_blocked_ip(ip: IpAddr) -> bool {
  match ip {
    IpAddr::V4(v4) => is_blocked_v4(v4),
    IpAddr::V6(v6) => {
      v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
        || v6.is_multicast()
        || embedded_v4(v6).is_some_and(is_blocked_v4)
    }
  }
}

fn is_localhost(domain: &str) -> bool {
  let d = domain.trim_end_matches('.').to_ascii_lowercase();
  d == "localhost" || d.ends_with(".localhost")
}

/// Applies a profile policy to a URL (at each hop, redirects included).
fn check_url(profile: Profile, allowed: fn(&str) -> bool, url: &Url) -> Result<(), Blocked> {
  if !matches!(url.scheme(), "http" | "https") {
    return Err(Blocked::Scheme);
  }
  let host = url.host().ok_or(Blocked::NoHost)?;
  let literal = match &host {
    Host::Ipv4(ip) => Some(IpAddr::V4(*ip)),
    Host::Ipv6(ip) => Some(IpAddr::V6(*ip)),
    Host::Domain(_) => None,
  };
  let name = host.to_string();
  let private = literal.map_or_else(|| is_localhost(&name), is_blocked_ip);
  match profile {
    Profile::Local if private => Ok(()),
    Profile::Local => Err(Blocked::NotLocal(name)),
    _ if private => Err(Blocked::PrivateAddress(name)),
    Profile::PublicImage => Ok(()),
    Profile::Service if literal.is_none() && allowed(&name) => Ok(()),
    Profile::Service => Err(Blocked::HostNotAllowed(name)),
  }
}

/// Logs a contacted host if `RIFF_NET_LOG=1`. Never the path or the parameters.
fn record(label: &str, host: &str) {
  if std::env::var("RIFF_NET_LOG").is_ok_and(|v| v == "1") {
    logging::log_entry("NET", &format!("{label} {host}"));
  }
}

/// Logs the traffic of an external process (yt-dlp), which escapes this client.
pub fn record_external(host: &str) {
  record("external", host);
}

fn record_url(profile: Profile, url: &Url) {
  record(profile.label(), url.host_str().unwrap_or(""));
}

struct SystemResolver;

impl Resolve for SystemResolver {
  fn resolve(&self, name: Name) -> Resolving {
    Box::pin(async move {
      let addrs: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
      Ok(Box::new(addrs.into_iter()) as Addrs)
    })
  }
}

/// Removes non-public addresses from a resolution. Fails if none remains. The name of the proxy keeps its own: it is
/// usually on the private network, and [`check_url`] refuses it as a destination.
struct PublicOnlyResolver {
  inner: Arc<dyn Resolve>,
  allowed: fn(&str) -> bool,
  proxy: Option<Arc<SystemProxy>>,
}

impl Resolve for PublicOnlyResolver {
  fn resolve(&self, name: Name) -> Resolving {
    let inner = Arc::clone(&self.inner);
    let is_proxy = !(self.allowed)(name.as_str())
      && self
        .proxy
        .as_ref()
        .is_some_and(|proxy| proxy.host_of_proxy(name.as_str()));
    Box::pin(async move {
      let host = name.as_str().to_string();
      let kept: Vec<SocketAddr> = inner
        .resolve(name)
        .await?
        .filter(|a| is_proxy || !is_blocked_ip(a.ip()))
        .collect();
      if kept.is_empty() {
        return Err(
          Box::new(Blocked::PrivateAddress(host)) as Box<dyn std::error::Error + Send + Sync>
        );
      }
      Ok(Box::new(kept.into_iter()) as Addrs)
    })
  }
}

#[derive(Clone)]
struct Inner {
  client: reqwest::Client,
  profile: Profile,
  allowed: fn(&str) -> bool,
  max_bytes: u64,
  images_only: bool,
  /// Proxy of the process, told whether it lets the requests of this client through.
  proxy: Option<Arc<SystemProxy>>,
  /// Replacement transport: if present, `send` reads fixtures instead of opening a connection.
  #[cfg(feature = "replay")]
  replay: Option<replay::Replay>,
}

/// Client build settings.
struct Config {
  profile: Profile,
  allowed: fn(&str) -> bool,
  max_bytes: u64,
  follow_redirects: bool,
  /// Proxy of the process, for the clients that take it.
  proxy: Option<Arc<SystemProxy>>,
  /// Responses of another type than `image/*` are refused.
  images_only: bool,
  /// Connections from this family only.
  family: Option<Family>,
  http1_only: bool,
  connect_timeout: Duration,
  idle_timeout: Option<Duration>,
  user_agent: Option<&'static str>,
  resolver: Arc<dyn Resolve>,
  #[cfg(test)]
  overrides: Vec<(&'static str, SocketAddr)>,
}

impl Config {
  fn new(profile: Profile) -> Self {
    Self {
      profile,
      allowed: allowlist::is_allowed,
      max_bytes: SERVICE_MAX_BYTES,
      follow_redirects: true,
      proxy: None,
      images_only: profile == Profile::PublicImage,
      family: None,
      http1_only: false,
      connect_timeout: CONNECT_TIMEOUT,
      idle_timeout: Some(IDLE_TIMEOUT),
      user_agent: None,
      resolver: Arc::new(SystemResolver),
      #[cfg(test)]
      overrides: Vec::new(),
    }
  }

  fn service(proxy: Arc<SystemProxy>) -> Self {
    Self {
      proxy: Some(proxy),
      ..Self::new(Profile::Service)
    }
  }

  /// A YouTube client, held to one address family unless the proxy serves YouTube: the address it then sees is the
  /// way out of the proxy, and a socket bound to IPv6 cannot reach an IPv4 proxy.
  fn service_on(family: Family, proxy: Arc<SystemProxy>) -> Self {
    let proxy = Url::parse(system_proxy::YOUTUBE)
      .is_ok_and(|youtube| proxy.for_url(&youtube).is_some())
      .then_some(proxy);
    Self {
      family: proxy.is_none().then_some(family),
      proxy,
      ..Self::new(Profile::Service)
    }
  }

  fn stream(family: Family, proxy: Arc<SystemProxy>) -> Self {
    Self {
      follow_redirects: false,
      http1_only: true,
      ..Self::service_on(family, proxy)
    }
  }

  fn covers(proxy: Arc<SystemProxy>) -> Self {
    Self {
      allowed: allowlist::is_cover_host,
      max_bytes: IMAGE_MAX_BYTES,
      images_only: true,
      ..Self::service(proxy)
    }
  }
}

/// HTTP client of the core. Cloning is free.
#[derive(Clone)]
pub struct Http {
  inner: Arc<Inner>,
}

impl Http {
  // Only place in the repository that builds a reqwest client: `clippy.toml` forbids it everywhere else so that every
  // request goes through the policy of this module. Failure = TLS unavailable, the core can do nothing without network
  // (the old fallback on `Client::new` panicked in this same case).
  #[allow(clippy::disallowed_methods)]
  fn build(config: Config) -> Self {
    let Config {
      profile,
      allowed,
      max_bytes,
      follow_redirects,
      proxy,
      images_only,
      family,
      http1_only,
      connect_timeout,
      idle_timeout,
      user_agent,
      resolver,
      ..
    } = config;
    let policy = if follow_redirects {
      redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
          return attempt.error(Blocked::TooManyRedirects);
        }
        match check_url(profile, allowed, attempt.url()) {
          Ok(()) => {
            record_url(profile, attempt.url());
            attempt.follow()
          }
          Err(blocked) => attempt.error(blocked),
        }
      })
    } else {
      redirect::Policy::none()
    };
    let mut builder = reqwest::ClientBuilder::new()
      .redirect(policy)
      .referer(false)
      .connect_timeout(connect_timeout);
    // Only the clients limited to a list of hosts: a proxy resolves the names itself, outside the address filter.
    let proxy = proxy.filter(|proxy| profile == Profile::Service && proxy.in_use());
    if profile != Profile::Local {
      builder = builder.dns_resolver(Arc::new(PublicOnlyResolver {
        inner: resolver,
        allowed,
        proxy: proxy.clone(),
      }));
    }
    builder = match proxy.clone() {
      Some(proxy) => builder.proxy(reqwest::Proxy::custom(move |url| proxy.for_url(url))),
      None => builder.no_proxy(),
    };
    if let Some(family) = family {
      builder = builder.local_address(family.unspecified());
    }
    if http1_only {
      builder = builder.http1_only();
    }
    if let Some(idle) = idle_timeout {
      builder = builder.read_timeout(idle);
    }
    if let Some(ua) = user_agent {
      builder = builder.user_agent(ua);
    }
    #[cfg(test)]
    for (domain, addr) in &config.overrides {
      builder = builder.resolve(domain, *addr);
    }
    let client = builder
      .build()
      .expect("TLS unavailable: network client cannot be built");
    Self {
      inner: Arc::new(Inner {
        client,
        profile,
        allowed,
        max_bytes,
        images_only,
        proxy,
        #[cfg(feature = "replay")]
        replay: replay::Replay::from_env(),
      }),
    }
  }

  /// Replaces the network transport with a fixture replay. The profile policy still applies first.
  #[cfg(feature = "replay")]
  #[must_use]
  pub fn with_replay(&self, replay: replay::Replay) -> Self {
    Self {
      inner: Arc::new(Inner {
        replay: Some(replay),
        ..(*self.inner).clone()
      }),
    }
  }

  /// `Service` profile. Keeps the proxy: the host check is enough for the allowlist.
  #[must_use]
  pub fn service() -> Self {
    Self::build(Config::service(system_proxy::shared()))
  }

  /// [`Http::service`] over HTTP/1.1 only: Google Translate answers 429 to this client over HTTP/2 (seen 2026-12-25).
  #[must_use]
  pub fn translate() -> Self {
    Self::build(Config {
      http1_only: true,
      ..Config::service(system_proxy::shared())
    })
  }

  /// `Service` profile for YouTube streams: one address family without a proxy (googlevideo URLs are bound to the IP
  /// that requested them), no automatic redirect (the caller revalidates each hop).
  #[must_use]
  pub fn stream(family: Family) -> Self {
    Self::build(Config::stream(family, system_proxy::shared()))
  }

  /// Like [`Http::service`], from one address family only when no proxy serves YouTube.
  #[must_use]
  pub fn service_on(family: Family) -> Self {
    Self::build(Config::service_on(family, system_proxy::shared()))
  }

  /// `Service` profile through `proxy` only, to try an address before Riff takes it.
  pub(crate) fn through(proxy: Arc<SystemProxy>) -> Self {
    Self::build(Config {
      connect_timeout: PROXY_TRIAL_TIMEOUT,
      ..Config::service(proxy)
    })
  }

  /// Covers of the known image hosts through the given proxy, which `PublicImage` never takes.
  pub(crate) fn covers(proxy: Arc<SystemProxy>) -> Self {
    Self::build(Config::covers(proxy))
  }

  /// `PublicImage` profile. No proxy: a proxy would resolve the name itself, outside the address filter.
  #[must_use]
  pub fn public_image() -> Self {
    Self::build(Config {
      max_bytes: IMAGE_MAX_BYTES,
      ..Config::new(Profile::PublicImage)
    })
  }

  /// `Local` profile. No idle timeout: a local stream (SSE) can stay silent for a long time.
  #[must_use]
  pub fn local() -> Self {
    Self::build(Config {
      max_bytes: LOCAL_MAX_BYTES,
      idle_timeout: None,
      ..Config::new(Profile::Local)
    })
  }

  /// `Service` profile restricted to GitHub origins, to download yt-dlp and ffmpeg.
  #[must_use]
  pub fn tools(user_agent: &'static str) -> Self {
    Self::build(Config {
      allowed: allowlist::is_tool_origin,
      connect_timeout: TOOLS_TIMEOUT,
      idle_timeout: Some(TOOLS_TIMEOUT),
      user_agent: Some(user_agent),
      ..Config::service(system_proxy::shared())
    })
  }

  /// Checks that a URL passes the policy of this client, without sending anything.
  ///
  /// # Errors
  /// [`Blocked`] if the URL is refused.
  pub fn check(&self, url: &Url) -> Result<(), Blocked> {
    check_url(self.inner.profile, self.inner.allowed, url)
  }

  #[must_use]
  pub fn get(&self, url: impl AsRef<str>) -> RequestBuilder {
    self.request(Method::GET, url)
  }

  #[must_use]
  pub fn post(&self, url: impl AsRef<str>) -> RequestBuilder {
    self.request(Method::POST, url)
  }

  #[must_use]
  pub fn request(&self, method: Method, url: impl AsRef<str>) -> RequestBuilder {
    let url = Url::parse(url.as_ref()).map_err(|_| Error::InvalidUrl);
    let inner = url
      .as_ref()
      .ok()
      .map(|u| self.inner.client.request(method, u.clone()));
    RequestBuilder {
      http: self.clone(),
      url,
      inner,
      explicit_timeout: false,
      streaming: false,
      max_bytes: self.inner.max_bytes,
    }
  }
}

/// One client per address family, built on first use: a family that is never needed costs no memory.
struct PerFamily {
  clients: [OnceLock<Http>; 2],
  build: fn(Family) -> Http,
}

impl PerFamily {
  fn new(build: fn(Family) -> Http) -> Self {
    Self {
      clients: [OnceLock::new(), OnceLock::new()],
      build,
    }
  }

  fn with_clients(build: fn(Family) -> Http, v4: Http, v6: Http) -> Self {
    Self {
      clients: [OnceLock::from(v4), OnceLock::from(v6)],
      build,
    }
  }

  fn get(&self, family: Family) -> &Http {
    self.clients[family as usize].get_or_init(|| (self.build)(family))
  }
}

/// YouTube streams: clients, the family that last worked (in memory only) and the anonymous identifier of each.
pub struct Yt {
  clients: PerFamily,
  v6_preferred: AtomicBool,
  visitors: [Mutex<Option<(Instant, String)>>; 2],
}

impl Default for Yt {
  fn default() -> Self {
    Self::from_clients(PerFamily::new(Http::stream))
  }
}

impl Yt {
  fn from_clients(clients: PerFamily) -> Self {
    Self {
      clients,
      v6_preferred: AtomicBool::new(false),
      visitors: [Mutex::new(None), Mutex::new(None)],
    }
  }

  /// With the given clients, for tests.
  #[must_use]
  pub fn with_clients(v4: Http, v6: Http) -> Self {
    Self::from_clients(PerFamily::with_clients(Http::stream, v4, v6))
  }

  #[must_use]
  pub fn get(&self, family: Family) -> &Http {
    self.clients.get(family)
  }

  /// Client of a URL to read: a googlevideo one answers the family it was issued to, anything else goes over IPv4.
  #[must_use]
  pub fn for_url(&self, url: &Url) -> &Http {
    let googlevideo = url
      .host_str()
      .is_some_and(|host| host.ends_with("googlevideo.com"));
    self.get(if googlevideo {
      self.family_of(url)
    } else {
      Family::V4
    })
  }

  /// Family of a stream URL: the one it names, else the preferred one.
  #[must_use]
  pub fn family_of(&self, url: &Url) -> Family {
    family_of(url).unwrap_or_else(|| self.preferred())
  }

  #[must_use]
  pub fn preferred(&self) -> Family {
    if self.v6_preferred.load(Ordering::Relaxed) {
      Family::V6
    } else {
      Family::V4
    }
  }

  pub fn prefer(&self, family: Family) {
    self
      .v6_preferred
      .store(family == Family::V6, Ordering::Relaxed);
  }

  #[must_use]
  pub fn visitor_data(&self, family: Family) -> Option<String> {
    let cached = self.visitors[family as usize].lock().ok()?;
    cached
      .as_ref()
      .filter(|(at, _)| at.elapsed() < VISITOR_TTL)
      .map(|(_, data)| data.clone())
  }

  pub fn set_visitor_data(&self, family: Family, data: Option<String>) {
    if let Ok(mut cached) = self.visitors[family as usize].lock() {
      *cached = data.map(|data| (Instant::now(), data));
    }
  }
}

/// YouTube Music search after a refusal: clients that impose a family, and the one that then answered, separate
/// from the playback one since YouTube refuses per service.
pub struct YtSearch {
  clients: PerFamily,
  answered: Mutex<Option<Family>>,
}

impl Default for YtSearch {
  fn default() -> Self {
    Self {
      clients: PerFamily::new(Http::service_on),
      answered: Mutex::new(None),
    }
  }
}

impl YtSearch {
  /// With the given clients, for tests.
  #[must_use]
  pub fn with_clients(v4: Http, v6: Http) -> Self {
    Self {
      clients: PerFamily::with_clients(Http::service_on, v4, v6),
      answered: Mutex::new(None),
    }
  }

  #[must_use]
  pub fn get(&self, family: Family) -> &Http {
    self.clients.get(family)
  }

  #[must_use]
  pub fn answered(&self) -> Option<Family> {
    self.answered.lock().ok().and_then(|family| *family)
  }

  pub fn set_answered(&self, family: Option<Family>) {
    if let Ok(mut answered) = self.answered.lock() {
      *answered = family;
    }
  }
}

/// Request under construction. The policy applies on send.
pub struct RequestBuilder {
  http: Http,
  url: Result<Url, Error>,
  inner: Option<reqwest::RequestBuilder>,
  explicit_timeout: bool,
  streaming: bool,
  max_bytes: u64,
}

impl RequestBuilder {
  fn map(mut self, f: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Self {
    self.inner = self.inner.take().map(f);
    self
  }

  #[must_use]
  pub fn header<K, V>(self, key: K, value: V) -> Self
  where
    HeaderName: TryFrom<K>,
    <HeaderName as TryFrom<K>>::Error: Into<http::Error>,
    HeaderValue: TryFrom<V>,
    <HeaderValue as TryFrom<V>>::Error: Into<http::Error>,
  {
    self.map(|r| r.header(key, value))
  }

  #[must_use]
  pub fn body(self, body: impl Into<reqwest::Body>) -> Self {
    self.map(|r| r.body(body))
  }

  #[must_use]
  pub fn json<T: Serialize + ?Sized>(self, json: &T) -> Self {
    self.map(|r| r.json(json))
  }

  #[must_use]
  pub fn bearer_auth(self, token: impl std::fmt::Display) -> Self {
    self.map(|r| r.bearer_auth(token))
  }

  /// Total request timeout, body included. 30 s if unspecified.
  #[must_use]
  pub fn timeout(mut self, timeout: Duration) -> Self {
    self.explicit_timeout = true;
    self.map(|r| r.timeout(timeout))
  }

  /// Long body read as it streams: no total timeout, only the client idle timeout applies.
  #[must_use]
  pub fn streaming(mut self) -> Self {
    self.streaming = true;
    self.max_bytes = STREAM_MAX_BYTES;
    self
  }

  /// Cap on the response body size.
  #[must_use]
  pub fn max_bytes(mut self, limit: u64) -> Self {
    self.max_bytes = limit;
    self
  }

  /// Copy for a retry. `None` if the body cannot be copied.
  #[must_use]
  pub fn try_clone(&self) -> Option<Self> {
    let url = match &self.url {
      Ok(u) => Ok(u.clone()),
      Err(_) => Err(Error::InvalidUrl),
    };
    let inner = match &self.inner {
      Some(r) => Some(r.try_clone()?),
      None => None,
    };
    Some(Self {
      http: self.http.clone(),
      url,
      inner,
      explicit_timeout: self.explicit_timeout,
      streaming: self.streaming,
      max_bytes: self.max_bytes,
    })
  }

  /// Applies the network policy then sends the request.
  ///
  /// # Errors
  /// [`Error::Blocked`] if the policy refuses the target or a redirect hop, [`Error::NotImage`] for a
  /// successful response without `image/*` type in the `PublicImage` profile, [`Error::Request`] for a transport error.
  pub async fn send(self) -> Result<Response, Error> {
    let url = self.url?;
    self.http.check(&url)?;
    let inner = self.inner.ok_or(Error::InvalidUrl)?;
    let profile = self.http.inner.profile;
    record_url(profile, &url);
    let inner = if self.explicit_timeout || self.streaming {
      inner
    } else {
      inner.timeout(DEFAULT_TIMEOUT)
    };
    let request = inner.build()?;
    #[cfg(feature = "replay")]
    let response = match &self.http.inner.replay {
      Some(replay) => {
        replay
          .execute(&self.http.inner.client, request, self.max_bytes)
          .await
      }
      None => self
        .http
        .inner
        .client
        .execute(request)
        .await
        .map_err(Error::from),
    };
    #[cfg(not(feature = "replay"))]
    let response = self
      .http
      .inner
      .client
      .execute(request)
      .await
      .map_err(Error::from);
    if let Some(proxy) = &self.http.inner.proxy
      && proxy.for_url(&url).is_some()
    {
      let state = match &response {
        // A plain HTTP request is answered by the proxy itself, without a tunnel.
        Ok(answer)
          if url.scheme() == "http"
            && answer.status() == StatusCode::PROXY_AUTHENTICATION_REQUIRED =>
        {
          Some(State::Credentials)
        }
        Ok(_) => Some(State::Fine),
        Err(error) => error.proxy_state(),
      };
      if let Some(state) = state {
        proxy.set_state(state);
      }
    }
    let response = response?;
    if self.http.inner.images_only
      && response.status().is_success()
      && !is_image(response.headers())
    {
      return Err(Error::NotImage);
    }
    Ok(Response {
      inner: response,
      max_bytes: self.max_bytes,
      read: 0,
    })
  }
}

fn is_image(headers: &HeaderMap) -> bool {
  headers
    .get(reqwest::header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .is_some_and(|t| {
      t.trim_start()
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("image/"))
    })
}

/// Response whose body cannot exceed the request cap.
pub struct Response {
  inner: reqwest::Response,
  max_bytes: u64,
  read: u64,
}

impl Response {
  #[must_use]
  pub fn status(&self) -> StatusCode {
    self.inner.status()
  }

  #[must_use]
  pub fn headers(&self) -> &HeaderMap {
    self.inner.headers()
  }

  /// Address the response came from: the proxy if there is one.
  #[must_use]
  pub fn remote_addr(&self) -> Option<SocketAddr> {
    self.inner.remote_addr()
  }

  /// Final URL, after redirects.
  #[must_use]
  pub fn url(&self) -> &Url {
    self.inner.url()
  }

  #[must_use]
  pub fn content_length(&self) -> Option<u64> {
    self.inner.content_length()
  }

  /// Next chunk of the body.
  ///
  /// # Errors
  /// [`Error::TooLarge`] beyond the cap, [`Error::Request`] for a transport error.
  pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
    let Some(chunk) = self.inner.chunk().await? else {
      return Ok(None);
    };
    self.read = self.read.saturating_add(chunk.len() as u64);
    if self.read > self.max_bytes {
      return Err(Error::TooLarge {
        limit: self.max_bytes,
      });
    }
    Ok(Some(chunk))
  }

  /// Whole body in memory.
  ///
  /// # Errors
  /// Voir [`Response::chunk`].
  pub async fn bytes(mut self) -> Result<Bytes, Error> {
    if self
      .inner
      .content_length()
      .is_some_and(|n| n > self.max_bytes)
    {
      return Err(Error::TooLarge {
        limit: self.max_bytes,
      });
    }
    let mut body = Vec::new();
    while let Some(chunk) = self.chunk().await? {
      body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
  }

  /// Body as text, decoded according to the `Content-Type` charset (same rules as reqwest).
  ///
  /// # Errors
  /// Voir [`Response::chunk`].
  pub async fn text(self) -> Result<String, Error> {
    let headers = self.inner.headers().clone();
    let body = self.bytes().await?;
    let mut rebuilt = http::Response::new(body);
    *rebuilt.headers_mut() = headers;
    Ok(reqwest::Response::from(rebuilt).text().await?)
  }

  /// Body decoded from JSON.
  ///
  /// # Errors
  /// See [`Response::chunk`]; [`Error::Decode`] if the JSON is invalid.
  pub async fn json<T: DeserializeOwned>(self) -> Result<T, Error> {
    Ok(serde_json::from_slice(&self.bytes().await?)?)
  }

  /// Body as it streams. Stops on [`Error::TooLarge`] beyond the cap.
  pub fn bytes_stream(self) -> impl Stream<Item = Result<Bytes, Error>> {
    let limit = self.max_bytes;
    let mut read = 0u64;
    self.inner.bytes_stream().map(move |chunk| {
      let chunk = chunk?;
      read = read.saturating_add(chunk.len() as u64);
      if read > limit {
        return Err(Error::TooLarge { limit });
      }
      Ok(chunk)
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use system_proxy::Notice;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::TcpListener;

  fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
  }

  fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
  }

  #[test]
  fn private_and_special_addresses_are_blocked() {
    for s in [
      "127.0.0.1",
      "127.255.0.1",
      "10.0.0.1",
      "172.16.0.1",
      "172.31.255.255",
      "192.168.1.1",
      "169.254.169.254",
      "100.64.0.1",
      "100.127.255.255",
      "0.0.0.0",
      "0.1.2.3",
      "255.255.255.255",
      "224.0.0.1",
      "240.0.0.1",
      "::1",
      "::",
      "fc00::1",
      "fd12::1",
      "fe80::1",
      "ff02::1",
      "::ffff:127.0.0.1",
      "::ffff:10.0.0.1",
      "::ffff:169.254.169.254",
      "::127.0.0.1",
      "64:ff9b::7f00:1",
      "2002:7f00:1::",
    ] {
      assert!(is_blocked_ip(ip(s)), "{s} should be blocked");
    }
  }

  #[test]
  fn public_addresses_are_accepted() {
    for s in [
      "8.8.8.8",
      "93.184.216.34",
      "172.32.0.1",
      "100.128.0.1",
      "2606:4700:4700::1111",
      "::ffff:8.8.8.8",
      "64:ff9b::808:808",
    ] {
      assert!(!is_blocked_ip(ip(s)), "{s} should be accepted");
    }
  }

  #[test]
  fn public_image_refuses_private_literals_whatever_their_spelling() {
    let allow = allowlist::is_allowed;
    for s in [
      "http://127.0.0.1/",
      "http://10.0.0.1/",
      "http://169.254.169.254/latest/meta-data",
      "http://[::1]/",
      "http://[::ffff:127.0.0.1]/",
      "http://localhost/",
      "http://LOCALHOST./",
      "http://a.localhost/",
      "http://2130706433/",
      "http://0x7f.0.0.1/",
      "http://0177.0.0.1/",
    ] {
      assert!(
        check_url(Profile::PublicImage, allow, &url(s)).is_err(),
        "{s} should be refused"
      );
    }
    assert_eq!(
      check_url(
        Profile::PublicImage,
        allow,
        &url("https://93.184.216.34/a.jpg")
      ),
      Ok(())
    );
    assert_eq!(
      check_url(
        Profile::PublicImage,
        allow,
        &url("https://images.example/a.jpg")
      ),
      Ok(())
    );
    assert_eq!(
      check_url(
        Profile::PublicImage,
        allow,
        &url("ftp://images.example/a.jpg")
      ),
      Err(Blocked::Scheme)
    );
  }

  #[test]
  fn service_refuses_unlisted_hosts_and_private_literals() {
    let allow = allowlist::is_allowed;
    assert_eq!(
      check_url(
        Profile::Service,
        allow,
        &url("https://api.deezer.com/search")
      ),
      Ok(())
    );
    assert_eq!(
      check_url(Profile::Service, allow, &url("https://evil.example/")),
      Err(Blocked::HostNotAllowed("evil.example".to_string()))
    );
    assert!(check_url(Profile::Service, allow, &url("http://127.0.0.1:38472/x")).is_err());
    assert!(check_url(Profile::Service, allow, &url("http://93.184.216.34/x")).is_err());
  }

  #[test]
  fn local_accepts_only_private_targets() {
    let allow = allowlist::is_allowed;
    for s in [
      "http://127.0.0.1:9/",
      "http://[::1]:9/",
      "http://localhost:9/",
      "http://192.168.1.2:1080/",
    ] {
      assert_eq!(check_url(Profile::Local, allow, &url(s)), Ok(()), "{s}");
    }
    for s in ["https://8.8.8.8/", "https://api.deezer.com/"] {
      assert!(
        matches!(
          check_url(Profile::Local, allow, &url(s)),
          Err(Blocked::NotLocal(_))
        ),
        "{s}"
      );
    }
  }

  struct StaticResolver(Vec<SocketAddr>);

  impl Resolve for StaticResolver {
    fn resolve(&self, _name: Name) -> Resolving {
      let addrs = self.0.clone();
      Box::pin(async move { Ok(Box::new(addrs.into_iter()) as Addrs) })
    }
  }

  fn addr(s: &str) -> SocketAddr {
    SocketAddr::new(ip(s), 0)
  }

  async fn resolve_with(addrs: &[&str]) -> Result<Vec<SocketAddr>, String> {
    let inner = Arc::new(StaticResolver(addrs.iter().map(|a| addr(a)).collect()));
    let resolver = PublicOnlyResolver {
      inner,
      allowed: allowlist::is_allowed,
      proxy: None,
    };
    let resolved = resolver.resolve("host.example".parse().unwrap()).await;
    resolved.map(Iterator::collect).map_err(|e| e.to_string())
  }

  #[tokio::test]
  async fn a_name_resolving_only_to_private_addresses_is_refused() {
    for private in [
      "127.0.0.1",
      "10.0.0.1",
      "169.254.169.254",
      "::1",
      "::ffff:127.0.0.1",
    ] {
      let err = resolve_with(&[private]).await.unwrap_err();
      assert!(err.contains("private address refused"), "{private} : {err}");
    }
  }

  #[tokio::test]
  async fn a_public_resolution_is_accepted_and_private_entries_are_dropped() {
    assert_eq!(
      resolve_with(&["93.184.216.34"]).await.unwrap(),
      vec![addr("93.184.216.34")]
    );
    assert_eq!(
      resolve_with(&["10.0.0.1", "93.184.216.34", "::1"])
        .await
        .unwrap(),
      vec![addr("93.184.216.34")]
    );
  }

  /// The test resolver returns private addresses: the request must fail with `Blocked`, without contacting anything.
  #[tokio::test]
  async fn a_request_to_a_domain_resolving_to_private_is_blocked() {
    let http = Http::build(Config {
      resolver: Arc::new(StaticResolver(vec![addr("127.0.0.1")])),
      ..Config::new(Profile::PublicImage)
    });
    let err = http
      .get("http://rebind.example/a.jpg")
      .send()
      .await
      .err()
      .unwrap();
    assert!(
      matches!(&err, Error::Blocked(Blocked::PrivateAddress(h)) if h == "rebind.example"),
      "{err:?}"
    );
  }

  /// Serves raw responses in order, one per connection. Returns the port.
  async fn serve(responses: Vec<String>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      for response in responses {
        let Ok((mut stream, _)) = listener.accept().await else {
          return;
        };
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
      }
    });
    port
  }

  fn redirect_to(location: &str) -> String {
    format!(
      "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
  }

  fn ok(content_type: &str, body: &str) -> String {
    format!(
      "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
      body.len()
    )
  }

  /// `ok.example` points to the local test server; the filter only sees the other names.
  async fn image_client_for(responses: Vec<String>) -> (Http, u16) {
    let port = serve(responses).await;
    let overrides = vec![("ok.example", SocketAddr::new(ip("127.0.0.1"), port))];
    (
      Http::build(Config {
        overrides,
        max_bytes: IMAGE_MAX_BYTES,
        ..Config::new(Profile::PublicImage)
      }),
      port,
    )
  }

  #[tokio::test]
  async fn a_redirect_to_a_private_address_is_blocked() {
    let (http, port) = image_client_for(vec![redirect_to("http://127.0.0.1/secret")]).await;
    let err = http
      .get(format!("http://ok.example:{port}/a.jpg"))
      .send()
      .await
      .err()
      .unwrap();
    assert!(err.is_blocked(), "{err:?}");
  }

  #[tokio::test]
  async fn more_than_five_redirects_are_refused_and_five_are_followed() {
    let hop =
      |n: usize, port_hint: &str| redirect_to(&format!("http://ok.example:{port_hint}/{n}"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let p = port.to_string();
    let run = |hops: usize| {
      let mut responses: Vec<String> = (0..hops).map(|n| hop(n, &p)).collect();
      responses.push(ok("image/png", "image"));
      responses
    };
    let (five, six) = (run(5), run(6));
    tokio::spawn(async move {
      for response in five.into_iter().chain(six) {
        let Ok((mut stream, _)) = listener.accept().await else {
          return;
        };
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
      }
    });
    let overrides = vec![("ok.example", SocketAddr::new(ip("127.0.0.1"), port))];
    let http = Http::build(Config {
      overrides,
      ..Config::new(Profile::PublicImage)
    });
    let start = format!("http://ok.example:{port}/start");
    assert_eq!(http.get(&start).send().await.unwrap().status(), 200);
    let err = http.get(&start).send().await.err().unwrap();
    assert!(
      matches!(err, Error::Blocked(Blocked::TooManyRedirects)),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn service_refuses_a_redirect_to_an_unlisted_host() {
    let port = serve(vec![redirect_to("https://evil.example/x")]).await;
    let overrides = vec![("api.deezer.com", SocketAddr::new(ip("127.0.0.1"), port))];
    let http = Http::build(Config {
      overrides,
      ..Config::new(Profile::Service)
    });
    let err = http
      .get(format!("http://api.deezer.com:{port}/"))
      .send()
      .await
      .err()
      .unwrap();
    assert!(
      matches!(&err, Error::Blocked(Blocked::HostNotAllowed(h)) if h == "evil.example"),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn service_sends_nothing_to_an_unlisted_host() {
    let err = Http::service()
      .get("https://evil.example/")
      .send()
      .await
      .err()
      .unwrap();
    assert!(
      matches!(&err, Error::Blocked(Blocked::HostNotAllowed(h)) if h == "evil.example"),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn public_image_refuses_a_response_that_is_not_an_image() {
    let (http, port) = image_client_for(vec![ok("text/html", "<html>")]).await;
    let err = http
      .get(format!("http://ok.example:{port}/a.jpg"))
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::NotImage), "{err:?}");
  }

  #[tokio::test]
  async fn public_image_accepts_an_image_and_passes_errors_through() {
    let (http, port) = image_client_for(vec![
      ok("IMAGE/png", "data"),
      "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
    ])
    .await;
    let target = format!("http://ok.example:{port}/a.jpg");
    assert_eq!(
      http
        .get(&target)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap(),
      Bytes::from_static(b"data")
    );
    assert_eq!(http.get(&target).send().await.unwrap().status(), 404);
  }

  #[tokio::test]
  async fn the_body_is_capped_with_and_without_a_declared_length() {
    let body = "x".repeat(2000);
    let unsized_reply =
      format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n{body}");
    let (http, port) = image_client_for(vec![ok("image/png", &body), unsized_reply]).await;
    let target = format!("http://ok.example:{port}/a.jpg");
    for _ in 0..2 {
      let err = http
        .get(&target)
        .max_bytes(1000)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap_err();
      assert!(matches!(err, Error::TooLarge { limit: 1000 }), "{err:?}");
    }
  }

  #[tokio::test]
  async fn text_decodes_the_declared_charset() {
    let port = serve(vec![
      "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 3\r\nConnection: close\r\n\r\nété".replace("Length: 3", "Length: 5"),
    ])
    .await;
    let text = Http::local()
      .get(format!("http://127.0.0.1:{port}/"))
      .send()
      .await
      .unwrap()
      .text()
      .await
      .unwrap();
    assert_eq!(text, "été");
  }

  #[tokio::test]
  async fn no_referer_is_sent_across_a_redirect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
      let (mut first, _) = listener.accept().await.unwrap();
      let mut buf = [0u8; 4096];
      let _ = first.read(&mut buf).await;
      let reply = redirect_to(&format!("http://127.0.0.1:{port}/next"));
      first.write_all(reply.as_bytes()).await.unwrap();
      first.shutdown().await.unwrap();
      let (mut second, _) = listener.accept().await.unwrap();
      let n = second.read(&mut buf).await.unwrap();
      let _ = tx.send(String::from_utf8_lossy(&buf[..n]).to_lowercase());
      second
        .write_all(ok("text/plain", "ok").as_bytes())
        .await
        .unwrap();
    });
    Http::local()
      .get(format!("http://127.0.0.1:{port}/start"))
      .send()
      .await
      .unwrap();
    let second_request = rx.await.unwrap();
    assert!(second_request.starts_with("get /next"), "{second_request}");
    assert!(!second_request.contains("referer"), "{second_request}");
  }

  /// Proxy of a machine whose `HTTPS_PROXY` and `NO_PROXY` are these.
  fn machine(https_proxy: &str, no_proxy: &str) -> Arc<SystemProxy> {
    Arc::new(SystemProxy::new(&system_proxy::Settings {
      https_proxy: https_proxy.to_string(),
      no_proxy: no_proxy.to_string(),
      ..system_proxy::Settings::default()
    }))
  }

  /// Every name leads to this machine: nothing can leave it.
  fn loopback() -> Arc<dyn Resolve> {
    Arc::new(StaticResolver(vec![addr("127.0.0.1")]))
  }

  /// Local proxy that hands over the head of each request, then refuses it.
  async fn fake_proxy() -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).await.unwrap_or(0);
        let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
        let _ = stream
          .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
          .await;
        let _ = stream.shutdown().await;
      }
    });
    (port, rx)
  }

  #[tokio::test]
  async fn the_resolver_keeps_a_private_address_for_the_proxy_name_only() {
    let resolver = |proxy| PublicOnlyResolver {
      inner: loopback(),
      allowed: allowlist::is_allowed,
      proxy: Some(proxy),
    };
    let named = resolver(machine("proxy.test:1", ""));
    let kept: Vec<SocketAddr> = named
      .resolve("proxy.test".parse().unwrap())
      .await
      .unwrap()
      .collect();
    assert_eq!(kept, [addr("127.0.0.1")]);
    for other in ["host.example", "a.proxy.test", "www.youtube.com"] {
      assert!(
        named.resolve(other.parse().unwrap()).await.is_err(),
        "{other}"
      );
    }
    // A listed name is a destination: never exempted, even as the name of a proxy.
    let listed = resolver(machine("www.youtube.com:1", ""));
    assert!(
      listed
        .resolve("www.youtube.com".parse().unwrap())
        .await
        .is_err()
    );
  }

  #[tokio::test]
  async fn youtube_and_cover_clients_reach_a_proxy_known_by_name() {
    let (port, mut seen) = fake_proxy().await;
    let proxy = machine(&format!("user:secret@proxy.test:{port}"), "");
    let youtube = "https://www.youtube.com/";
    let clients = [
      (Config::service(Arc::clone(&proxy)), youtube),
      (Config::stream(Family::V4, Arc::clone(&proxy)), youtube),
      (Config::stream(Family::V6, Arc::clone(&proxy)), youtube),
      (Config::service_on(Family::V4, Arc::clone(&proxy)), youtube),
      (Config::service_on(Family::V6, Arc::clone(&proxy)), youtube),
      (Config::covers(proxy), "https://i.ytimg.com/vi/x/0.jpg"),
    ];
    for (at, (config, target)) in clients.into_iter().enumerate() {
      let http = Http::build(Config {
        resolver: loopback(),
        ..config
      });
      let err = http.get(target).send().await.err().unwrap();
      assert!(!format!("{err} {err:?}").contains("secret"), "{err:?}");
      let head = seen
        .try_recv()
        .unwrap_or_else(|_| panic!("client {at} went past the proxy: {err:?}"));
      let host = url(target).host_str().unwrap().to_string();
      assert!(
        head.starts_with(&format!("CONNECT {host}:443 HTTP/1.1")),
        "client {at}: {head}"
      );
      // Base64 of `user:secret`.
      assert!(
        head.contains("Basic dXNlcjpzZWNyZXQ="),
        "client {at}: {head}"
      );
    }
  }

  /// `ALL_PROXY=socks5h://...` is common: the greeting of SOCKS 5, not a `CONNECT`.
  #[tokio::test]
  async fn a_socks_proxy_is_spoken_to_in_socks() {
    let (port, mut seen) = fake_proxy().await;
    let http = Http::build(Config {
      resolver: loopback(),
      ..Config::stream(
        Family::V6,
        machine(&format!("socks5h://proxy.test:{port}"), ""),
      )
    });
    let err = http
      .get("https://www.youtube.com/")
      .send()
      .await
      .err()
      .unwrap();
    let head = seen
      .try_recv()
      .unwrap_or_else(|_| panic!("went past the proxy: {err:?}"));
    assert!(head.starts_with('\u{5}'), "{head:?}");
  }

  #[tokio::test]
  async fn a_proxy_that_asks_for_credentials_is_told_apart_from_a_dead_network() {
    let asked = "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let passed = ok("text/plain", "ok");
    let port = serve(vec![
      asked.to_string(),
      passed.clone(),
      asked.to_string(),
      passed,
    ])
    .await;
    let proxy = Arc::new(SystemProxy::new(&system_proxy::Settings {
      all_proxy: format!("user:secret@proxy.test:{port}"),
      ..system_proxy::Settings::default()
    }));
    let http = Http::build(Config {
      resolver: loopback(),
      ..Config::service(Arc::clone(&proxy))
    });
    let asks = Some(Notice::Credentials);
    let used = Some(Notice::InUse(format!("proxy.test:{port}")));
    assert_eq!(proxy.notice(), used);
    let why = || system_proxy::offline_error(Some(&proxy));
    assert_eq!(why(), "Offline: no internet connection");

    // HTTPS: the refusal is that of the `CONNECT`, the request has no status.
    let err = http
      .get("https://www.youtube.com/")
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::ProxyAuth(_)), "{err:?}");
    assert!(err.is_connect(), "{err:?}");
    assert!(!format!("{err} {err:?}").contains("secret"), "{err:?}");
    assert_eq!(proxy.notice(), asks);
    assert_eq!(why(), "The proxy asks for a user name and a password");

    let plain = "http://www.youtube.com/";
    for (status, notice) in [(200, &used), (407, &asks), (200, &used)] {
      assert_eq!(http.get(plain).send().await.unwrap().status(), status);
      assert_eq!(&proxy.notice(), notice, "{status}");
    }
  }

  /// Local proxy that reads each message and answers the next reply, then hangs up.
  async fn script_proxy(replies: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        let replies = replies.clone();
        tokio::spawn(async move {
          let mut buf = [0u8; 4096];
          for reply in replies {
            let _ = stream.read(&mut buf).await;
            let _ = stream.write_all(reply).await;
          }
          let _ = stream.shutdown().await;
        });
      }
    });
    port
  }

  async fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
  }

  fn typed(address: &str) -> Arc<SystemProxy> {
    Arc::new(SystemProxy::typed(address))
  }

  fn through(proxy: &Arc<SystemProxy>) -> Http {
    Http::build(Config {
      resolver: loopback(),
      ..Config::service(Arc::clone(proxy))
    })
  }

  /// Error text of the proxy after a request to `target`, started from `before`.
  async fn told_after(proxy: &Arc<SystemProxy>, before: State, target: &str) -> &'static str {
    proxy.set_state(before);
    let answer = through(proxy).get(target).send().await;
    if let Err(err) = &answer {
      assert!(!format!("{err} {err:?}").contains("secret"), "{err:?}");
    }
    system_proxy::offline_error(Some(proxy))
  }

  const HTTPS: &str = "https://www.youtube.com/";
  const PLAIN: &str = "http://www.youtube.com/";
  const FINE: &str = "Offline: no internet connection";
  const SILENT: &str = "The proxy does not answer";
  const ASKS: &str = "The proxy asks for a user name and a password";

  #[tokio::test]
  async fn a_socks_proxy_that_wants_a_password_says_so() {
    // Method chosen, then refusal of the password; no method at all.
    for (user, replies) in [
      ("u:secret@", vec![&[5u8, 2][..], &[1, 1]]),
      ("", vec![&[5, 0xff][..]]),
    ] {
      let port = script_proxy(replies).await;
      let proxy = typed(&format!("socks5://{user}127.0.0.1:{port}"));
      assert_eq!(told_after(&proxy, State::Fine, HTTPS).await, ASKS, "{user}");
    }
  }

  #[tokio::test]
  async fn a_proxy_that_is_not_there_is_silent() {
    let port = closed_port().await;
    for (scheme, target) in [
      ("http", HTTPS),
      ("http", PLAIN),
      ("https", HTTPS),
      // Not `socks4`: it resolves the site here first, and every name of this test is a refused address.
      ("socks4a", HTTPS),
      ("socks5", HTTPS),
      ("socks5", PLAIN),
    ] {
      let proxy = typed(&format!("{scheme}://u:secret@127.0.0.1:{port}"));
      assert_eq!(
        told_after(&proxy, State::Fine, target).await,
        SILENT,
        "{scheme} {target}"
      );
    }
  }

  #[tokio::test]
  async fn a_proxy_name_without_an_address_is_silent() {
    struct NoSuchName;
    impl Resolve for NoSuchName {
      fn resolve(&self, _: Name) -> Resolving {
        Box::pin(async { Err("no such host".into()) })
      }
    }
    for target in [HTTPS, PLAIN] {
      let proxy = typed("proxy.test:1");
      let http = Http::build(Config {
        resolver: Arc::new(NoSuchName),
        ..Config::service(Arc::clone(&proxy))
      });
      assert!(http.get(target).send().await.is_err());
      assert_eq!(
        system_proxy::offline_error(Some(&proxy)),
        SILENT,
        "{target}"
      );
    }
  }

  #[tokio::test]
  async fn a_proxy_that_hangs_up_or_says_nothing_is_silent() {
    for scheme in ["http", "socks4a", "socks5"] {
      let port = script_proxy(vec![b""]).await;
      let proxy = typed(&format!("{scheme}://127.0.0.1:{port}"));
      assert_eq!(
        told_after(&proxy, State::Fine, HTTPS).await,
        SILENT,
        "{scheme}"
      );
    }
    // Takes the connection, never answers.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
      let mut held = Vec::new();
      while let Ok((stream, _)) = listener.accept().await {
        held.push(stream);
      }
    });
    for scheme in ["http", "socks5"] {
      let proxy = typed(&format!("{scheme}://127.0.0.1:{port}"));
      let http = Http::build(Config {
        connect_timeout: Duration::from_millis(300),
        ..Config::service(Arc::clone(&proxy))
      });
      assert!(http.get(HTTPS).send().await.is_err());
      assert_eq!(
        system_proxy::offline_error(Some(&proxy)),
        SILENT,
        "{scheme}"
      );
    }
  }

  #[tokio::test]
  async fn a_refusal_sent_by_the_proxy_leaves_its_state() {
    let bad_gateway: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
    let established: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";
    for (scheme, replies) in [
      ("http", vec![bad_gateway]),
      // Host unreachable.
      (
        "socks5",
        vec![&[5u8, 0][..], &[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]],
      ),
      ("socks4a", vec![&[0u8, 0x5b, 0, 0, 0, 0, 0, 0][..]]),
      // The tunnel is open, what fails is beyond it.
      ("http", vec![established, b"not TLS"]),
    ] {
      let port = script_proxy(replies.clone()).await;
      let proxy = typed(&format!("{scheme}://127.0.0.1:{port}"));
      for (before, after) in [(State::Fine, FINE), (State::Silent, SILENT)] {
        assert_eq!(
          told_after(&proxy, before, HTTPS).await,
          after,
          "{scheme} {replies:?}"
        );
      }
    }
  }

  #[tokio::test]
  async fn a_silent_proxy_that_comes_back_is_fine_again() {
    let port = closed_port().await;
    let proxy = typed(&format!("127.0.0.1:{port}"));
    assert_eq!(told_after(&proxy, State::Fine, PLAIN).await, SILENT);
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.unwrap();
      let _ = stream.read(&mut [0u8; 4096]).await;
      let _ = stream.write_all(ok("text/plain", "ok").as_bytes()).await;
      let _ = stream.shutdown().await;
    });
    assert_eq!(told_after(&proxy, State::Silent, PLAIN).await, FINE);
  }

  #[tokio::test]
  async fn nothing_goes_out_with_an_unreadable_proxy_address() {
    let witness = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = witness.local_addr().unwrap().port();
    let proxy = typed("u:secret@not a proxy");
    let youtube = "www.youtube.com";
    let configs = [
      (Config::service(Arc::clone(&proxy)), youtube),
      (Config::stream(Family::V4, Arc::clone(&proxy)), youtube),
      (Config::stream(Family::V6, Arc::clone(&proxy)), youtube),
      (Config::service_on(Family::V4, Arc::clone(&proxy)), youtube),
      (Config::service_on(Family::V6, Arc::clone(&proxy)), youtube),
      (Config::covers(Arc::clone(&proxy)), "i.ytimg.com"),
      (
        Config {
          allowed: allowlist::is_tool_origin,
          ..Config::service(Arc::clone(&proxy))
        },
        "github.com",
      ),
    ];
    for (config, host) in configs {
      // A direct connection would reach the witness: every name is this machine.
      let http = Http::build(Config {
        resolver: loopback(),
        ..config
      });
      for scheme in ["http", "https"] {
        let err = http
          .get(format!("{scheme}://{host}:{port}/"))
          .send()
          .await
          .err()
          .unwrap();
        assert!(!err.is_blocked(), "{err:?}");
        assert!(!format!("{err} {err:?}").contains("secret"), "{err:?}");
      }
    }
    let reached = tokio::time::timeout(Duration::from_millis(200), witness.accept()).await;
    assert!(reached.is_err(), "a request went direct");
    assert_eq!(
      system_proxy::offline_error(Some(&proxy)),
      "The proxy address cannot be read"
    );
  }

  #[tokio::test]
  async fn public_image_never_goes_through_the_proxy() {
    let (port, mut seen) = fake_proxy().await;
    let http = Http::build(Config {
      proxy: Some(machine(&format!("proxy.test:{port}"), "")),
      resolver: loopback(),
      ..Config::new(Profile::PublicImage)
    });
    let err = http
      .get("https://i.ytimg.com/a.jpg")
      .send()
      .await
      .err()
      .unwrap();
    assert!(err.is_blocked(), "{err:?}");
    assert!(seen.try_recv().is_err());
  }

  #[test]
  fn youtube_clients_lose_their_family_only_behind_a_proxy() {
    for direct in [machine("", ""), machine("proxy.test:1", "youtube.com")] {
      for config in [
        Config::stream(Family::V6, Arc::clone(&direct)),
        Config::service_on(Family::V6, direct),
      ] {
        assert_eq!(config.family, Some(Family::V6));
        assert!(config.proxy.is_none());
      }
    }
    for config in [
      Config::stream(Family::V6, machine("proxy.test:1", "")),
      Config::service_on(Family::V6, machine("proxy.test:1", "")),
    ] {
      assert_eq!(config.family, None);
      assert!(config.proxy.is_some());
    }
  }

  #[tokio::test]
  async fn the_cover_client_takes_images_of_the_known_hosts_only() {
    let port = serve(vec![ok("text/html", "<html>")]).await;
    let http = Http::build(Config {
      overrides: vec![("i.ytimg.com", SocketAddr::new(ip("127.0.0.1"), port))],
      ..Config::covers(machine("", ""))
    });
    let err = http
      .get(format!("http://i.ytimg.com:{port}/a.jpg"))
      .send()
      .await
      .err()
      .unwrap();
    assert!(matches!(err, Error::NotImage), "{err:?}");
    assert!(http.check(&url("https://api.deezer.com/x")).is_err());
  }

  #[test]
  fn errors_do_not_expose_the_url() {
    let secret = "SENTINELLE";
    let http = Http::local();
    let runtime = tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap();
    // Port 9 closed: the connection fails, the reqwest error would quote the URL without `without_url`.
    let err = runtime
      .block_on(
        http
          .get(format!("http://127.0.0.1:9/?token={secret}"))
          .send(),
      )
      .err()
      .unwrap();
    assert!(!err.to_string().contains(secret), "{err}");
  }

  #[test]
  fn the_family_of_a_stream_url_is_read_from_its_address() {
    let of = |query: &str| {
      family_of(&url(&format!(
        "https://rr1---sn-test.googlevideo.com/videoplayback?{query}"
      )))
    };
    assert_eq!(of("c=X&ip=192.0.2.7"), Some(Family::V4));
    assert_eq!(of("ip=2001:db8::7&c=X"), Some(Family::V6));
    assert_eq!(of("ip=2001%3Adb8%3A%3A7"), Some(Family::V6));
    for wild in [
      "c=X",
      "ip=",
      "ip=999.1.1.1",
      "ip=localhost",
      "ipbits=192.0.2.7",
    ] {
      assert_eq!(of(wild), None, "{wild}");
    }
  }
}
