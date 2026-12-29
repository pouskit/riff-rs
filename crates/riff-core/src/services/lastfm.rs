use super::*;
use crate::secrets::SecretName;
use md5::Md5;
use serde::{Deserialize, Serialize};

const LASTFM_UA: &str = "Riff-Desktop-Player/43.0";
const API: &str = "https://ws.audioscrobbler.com/2.0/";
/// `user.getRecentTracks` gives 200 rows a page at most.
const PAGE_ROWS: usize = 200;
const PAGE_MAX_BYTES: u64 = 4 * 1024 * 1024;
const BETWEEN_PAGES: Duration = Duration::from_millis(300);
const RETRY_WAITS: [Duration; 3] = [
  Duration::from_secs(5),
  Duration::from_secs(20),
  Duration::from_secs(60),
];
const MAX_NAME: usize = 300;
const DAY_S: i64 = 86_400;
/// Told when the account has to be connected again, as Last.fm does of a dead session.
const NO_SESSION: i64 = 9;

fn lastfm_sign(params: &[(String, String)], secret: &str) -> String {
  let mut sorted: Vec<&(String, String)> = params
    .iter()
    .filter(|(k, _)| k != "format" && k != "callback")
    .collect();
  sorted.sort_by(|a, b| a.0.cmp(&b.0));
  let mut sig = String::new();
  for (k, v) in sorted {
    sig.push_str(k);
    sig.push_str(v);
  }
  sig.push_str(secret);
  let mut hasher = Md5::new();
  hasher.update(sig.as_bytes());
  let mut hex = String::with_capacity(32);
  for b in hasher.finalize() {
    hex.push_str(&format!("{b:02x}"));
  }
  hex
}

fn lastfm_error(message: &str) -> Value {
  json!({ "error": 1, "message": message })
}

/// The signature, then the format that it leaves out.
fn signed(mut params: Vec<(String, String)>, api_key: &str, secret: &str) -> String {
  params.push(("api_key".to_string(), api_key.to_string()));
  let sig = lastfm_sign(&params, secret);
  params.push(("api_sig".to_string(), sig));
  params.push(("format".to_string(), "json".to_string()));
  url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(params.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    .finish()
}

async fn call_lastfm(
  client: &Http,
  params: Vec<(String, String)>,
  api_key: &str,
  secret: &str,
  post: bool,
) -> Value {
  if api_key.is_empty() || secret.is_empty() {
    return lastfm_error("Last.fm API key and secret are not configured");
  }
  let body = signed(params, api_key, secret);
  let request = if post {
    client
      .post(API)
      .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
      .body(body)
  } else {
    client.get(format!("{API}?{body}"))
  };
  let resp = match request
    .header(header::USER_AGENT, LASTFM_UA)
    .timeout(Duration::from_secs(10))
    .send()
    .await
  {
    Ok(r) => r,
    Err(e) if e.is_timeout() => return lastfm_error("Last.fm request timeout"),
    Err(e) => return lastfm_error(&e.to_string()),
  };
  match resp.bytes().await {
    Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
      .unwrap_or_else(|_| lastfm_error("Invalid Last.fm response")),
    Err(e) => lastfm_error(&e.to_string()),
  }
}

fn str_field(body: &Value, key: &str) -> String {
  value_to_string(body.get(key))
}

/// One listen of the account, at the second it started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scrobble {
  pub artist: String,
  pub title: String,
  /// Seconds UTC.
  pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecentPage {
  pages: u64,
  total: u64,
  listens: Vec<Scrobble>,
}

/// Why a page was not given. `code`: that of Last.fm, 0 without one. `passing`: worth asking again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Refused {
  code: i64,
  passing: bool,
}

/// A number, or the text of one.
fn count(value: Option<&Value>) -> Option<u64> {
  match value? {
    Value::String(text) => text.trim().parse().ok(),
    other => other.as_u64(),
  }
}

/// A name, plain or under `#text` or `name`.
fn name(value: Option<&Value>) -> String {
  let text = value.and_then(|value| {
    value
      .as_str()
      .or_else(|| value.get("#text")?.as_str())
      .or_else(|| value.get("name")?.as_str())
  });
  text.unwrap_or("").trim().chars().take(MAX_NAME).collect()
}

/// `None`: the track playing, which has no date yet, or a row that cannot be used.
fn scrobble(row: &Value, now_s: i64) -> Option<Scrobble> {
  let at = i64::try_from(count(row.get("date")?.get("uts"))?).ok()?;
  let playing = row
    .get("@attr")
    .is_some_and(|attr| is_truthy(attr.get("nowplaying")));
  let (artist, title) = (name(row.get("artist")), name(row.get("name")));
  let dated = at > 0 && at <= now_s.saturating_add(DAY_S);
  (dated && !playing && !artist.is_empty() && !title.is_empty()).then_some(Scrobble {
    artist,
    title,
    at,
  })
}

/// The answer of `user.getRecentTracks`; `None` if it is not one.
fn recent_page(body: &Value, now_s: i64) -> Option<RecentPage> {
  let recent = body.get("recenttracks")?;
  let attr = recent.get("@attr")?;
  let rows = match recent.get("track") {
    Some(Value::Array(rows)) => rows.as_slice(),
    // A page of one row.
    Some(one @ Value::Object(_)) => std::slice::from_ref(one),
    _ => &[],
  };
  Some(RecentPage {
    pages: count(attr.get("totalPages"))?,
    total: count(attr.get("total")).unwrap_or(0),
    listens: rows
      .iter()
      .filter_map(|row| scrobble(row, now_s))
      .take(PAGE_ROWS)
      .collect(),
  })
}

fn answer(status: u16, body: &[u8], now_s: i64) -> Result<RecentPage, Refused> {
  let busy = status == 429 || (500..=504).contains(&status);
  let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
  if let Some(error) = body.get("error") {
    let code = count(Some(error))
      .and_then(|code| i64::try_from(code).ok())
      .unwrap_or(0);
    return Err(Refused {
      code,
      passing: busy || matches!(code, 8 | 11 | 16 | 29),
    });
  }
  (status == 200)
    .then(|| recent_page(&body, now_s))
    .flatten()
    .ok_or(Refused {
      code: 0,
      passing: busy,
    })
}

/// `ask`, again after each of `waits` as long as its error passes.
async fn retried<T, F: Future<Output = Result<T, Refused>>>(
  waits: &[Duration],
  mut ask: impl FnMut() -> F,
) -> Result<T, Refused> {
  let mut waits = waits.iter();
  loop {
    match ask().await {
      Err(refused) if refused.passing => match waits.next() {
        Some(&wait) => tokio::time::sleep(wait).await,
        None => return Err(refused),
      },
      done => return done,
    }
  }
}

/// One try. Its errors say nothing of the address, which carries the session.
async fn ask_page(client: &Http, url: &str) -> Result<RecentPage, Refused> {
  const UNREACHED: Refused = Refused {
    code: 0,
    passing: true,
  };
  let response = client
    .get(url)
    .header(header::USER_AGENT, LASTFM_UA)
    .timeout(Duration::from_secs(10))
    .max_bytes(PAGE_MAX_BYTES)
    .send()
    .await
    .map_err(|_| UNREACHED)?;
  let status = response.status().as_u16();
  let body = response.bytes().await.map_err(|error| Refused {
    passing: !matches!(error, net::Error::TooLarge { .. }),
    ..UNREACHED
  })?;
  answer(status, &body, (now_millis() / 1000) as i64)
}

/// One page of the listens of `user` between `from` and `to`, newest first.
async fn history(core: &Core, payload: &Value, api_key: &str, secret: &str) -> Value {
  let session = core
    .auth
    .secrets
    .get(SecretName::LastfmSession)
    .ok()
    .flatten()
    .unwrap_or_default();
  let user = str_field(payload, "user").trim().to_string();
  let page = count(payload.get("page")).unwrap_or(1).max(1);
  let failed = |code: i64| {
    json!({
      "success": false,
      "page": page,
      "pages": 0,
      "total": 0,
      "listens": [],
      "code": code,
      "error": format!("Last.fm did not give the history (error {code})"),
    })
  };
  if session.is_empty() || user.is_empty() || api_key.is_empty() || secret.is_empty() {
    return failed(NO_SESSION);
  }
  let pair = |k: &str, v: String| (k.to_string(), v);
  let mut params = vec![
    pair("method", "user.getRecentTracks".into()),
    pair("user", user),
    pair("limit", PAGE_ROWS.to_string()),
    pair("page", page.to_string()),
    pair("sk", session),
  ];
  for key in ["from", "to"] {
    if let Some(at) = count(payload.get(key)).filter(|&at| at > 0) {
      params.push(pair(key, at.to_string()));
    }
  }
  let url = format!("{API}?{}", signed(params, api_key, secret));
  // The next page is asked for as soon as this one is read.
  if page > 1 {
    tokio::time::sleep(BETWEEN_PAGES).await;
  }
  match retried(&RETRY_WAITS, || ask_page(&core.net.http_client, &url)).await {
    Ok(read) => json!({
      "success": true,
      "page": page,
      "pages": read.pages,
      "total": read.total,
      "listens": read.listens,
      "code": 0,
      "error": "",
    }),
    Err(refused) => failed(refused.code),
  }
}

pub async fn lastfm(core: &Core, method: Method, path: &str, params: Params) -> CoreResult {
  let body = &params.body;
  let payload: Value = if method == Method::Post && body.len() <= 100_000 {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
  } else {
    json!({})
  };
  let payload = if payload.is_object() {
    payload
  } else {
    json!({})
  };

  let custom_key = str_field(&payload, "apiKey").trim().to_string();
  let custom_secret = str_field(&payload, "apiSecret").trim().to_string();
  // No default key in the code: custom pair from the UI, otherwise environment variables.
  let (api_key, api_secret) = if !custom_key.is_empty() && !custom_secret.is_empty() {
    (custom_key, custom_secret)
  } else {
    let env_key = std::env::var("RIFF_LASTFM_KEY").unwrap_or_default();
    let env_secret = std::env::var("RIFF_LASTFM_SECRET").unwrap_or_default();
    if env_key.is_empty() || env_secret.is_empty() {
      // Secret saved by the Last.fm window: never in a plaintext file.
      let stored = core
        .auth
        .secrets
        .get(SecretName::LastfmApiSecret)
        .ok()
        .flatten()
        .unwrap_or_default();
      (crate::secrets::lastfm_api_key(), stored)
    } else {
      (env_key, env_secret)
    }
  };
  let client = &core.net.http_client;
  let pair = |k: &str, v: String| (k.to_string(), v);
  let message = |r: &Value| value_to_string(r.get("message"));
  let session_of = |r: &Value| {
    let key = value_to_string(r.get("session").and_then(|s| s.get("key")));
    let name = value_to_string(r.get("session").and_then(|s| s.get("name")));
    (key, name)
  };

  let out = match path {
    "/api/lastfm/history" => history(core, &payload, &api_key, &api_secret).await,
    "/api/lastfm/token" => {
      let r = call_lastfm(
        client,
        vec![pair("method", "auth.getToken".into())],
        &api_key,
        &api_secret,
        false,
      )
      .await;
      let token = value_to_string(r.get("token"));
      let auth_url = if token.is_empty() {
        String::new()
      } else {
        format!(
          "https://www.last.fm/api/auth/?api_key={}&token={}",
          encode_uri_component(&api_key),
          encode_uri_component(&token)
        )
      };
      json!({ "success": !token.is_empty(), "token": token, "authUrl": auth_url, "error": message(&r) })
    }
    "/api/lastfm/session" => {
      let r = call_lastfm(
        client,
        vec![
          pair("method", "auth.getSession".into()),
          pair("token", str_field(&payload, "token")),
        ],
        &api_key,
        &api_secret,
        false,
      )
      .await;
      let (key, name) = session_of(&r);
      json!({ "success": !key.is_empty(), "sessionKey": key, "username": name, "error": message(&r) })
    }
    "/api/lastfm/mobile-session" => {
      let r = call_lastfm(
        client,
        vec![
          pair("method", "auth.getMobileSession".into()),
          pair(
            "username",
            str_field(&payload, "username").trim().to_string(),
          ),
          pair("password", str_field(&payload, "password")),
        ],
        &api_key,
        &api_secret,
        true,
      )
      .await;
      let (key, name) = session_of(&r);
      json!({ "success": !key.is_empty(), "sessionKey": key, "username": name, "error": message(&r) })
    }
    "/api/lastfm/now-playing" | "/api/lastfm/scrobble" => {
      let scrobble = path.ends_with("scrobble");
      let session_key = if is_truthy(payload.get("sk")) {
        str_field(&payload, "sk")
      } else {
        core
          .auth
          .secrets
          .get(SecretName::LastfmSession)
          .ok()
          .flatten()
          .unwrap_or_default()
      };
      if session_key.is_empty()
        || !is_truthy(payload.get("artist"))
        || !is_truthy(payload.get("track"))
      {
        return json_response(
          200,
          &json!({ "success": false, "error": "Missing sk/artist/track" }),
        );
      }
      let idx = |k: &str| {
        if scrobble {
          format!("{k}[0]")
        } else {
          k.to_string()
        }
      };
      let mut params = vec![
        pair(
          "method",
          if scrobble {
            "track.scrobble"
          } else {
            "track.updateNowPlaying"
          }
          .to_string(),
        ),
        pair("sk", session_key),
        pair(&idx("artist"), str_field(&payload, "artist")),
        pair(&idx("track"), str_field(&payload, "track")),
      ];
      if scrobble {
        let ts = if is_truthy(payload.get("timestamp")) {
          str_field(&payload, "timestamp")
        } else {
          (now_millis() / 1000).to_string()
        };
        params.push(pair("timestamp[0]", ts));
      }
      if is_truthy(payload.get("album")) {
        params.push(pair(&idx("album"), str_field(&payload, "album")));
      }
      let duration = normalize_number_value(payload.get("duration"));
      if let Some(d) = duration.as_f64()
        && d > 0.0
      {
        params.push(pair(&idx("duration"), format!("{}", d.round() as i64)));
      }
      let r = call_lastfm(client, params, &api_key, &api_secret, true).await;
      json!({ "success": !is_truthy(r.get("error")), "data": r, "error": message(&r) })
    }
    _ => return text_response(404, "Not found"),
  };
  json_response(200, &out)
}

#[cfg(test)]
#[path = "lastfm_tests.rs"]
mod tests;
