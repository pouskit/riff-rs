//! Pipe to the core and the audio engine, without an HTTP server.

use bytes::Bytes;
use iced::futures::StreamExt;
use riff_audio::{AudioError, Engine, EngineConfig, Event};
use riff_core::core::{Core, CoreConfig};
use riff_core::dispatch;
use riff_core::error::CoreError;
use riff_core::reply::{Method, Params, Reply};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use url::Url;

/// Largest body [`Backend::reply_bytes`] accepts. It serves images, never audio: local playback
/// reads files through [`Backend::resolve_url`] and `Reply::File` without this function.
pub const MAX_REPLY_BYTES: u64 = 64 * 1024 * 1024;

fn read_file_range(path: &Path, range: Option<(u64, u64)>) -> Result<Vec<u8>, BackendError> {
  let read_error = |err: io::Error| BackendError::Read(err.to_string());
  let mut file = File::open(path).map_err(read_error)?;
  let wanted = match range {
    Some((start, end)) => {
      file.seek(SeekFrom::Start(start)).map_err(read_error)?;
      end
        .checked_sub(start)
        .map_or(0, |gap| gap.saturating_add(1))
    }
    None => file.metadata().map_err(read_error)?.len(),
  };
  if wanted > MAX_REPLY_BYTES {
    return Err(BackendError::TooLarge);
  }
  let mut bytes = Vec::new();
  file
    .take(wanted.min(MAX_REPLY_BYTES) + u64::from(range.is_none()))
    .read_to_end(&mut bytes)
    .map_err(read_error)?;
  if bytes.len() as u64 > MAX_REPLY_BYTES {
    return Err(BackendError::TooLarge);
  }
  Ok(bytes)
}

/// Prefix of local URLs: resolved by [`Backend::resolve_url`], never over the network.
pub const LOCAL_BASE_URL: &str = "riff://local";
const LOCAL_SCHEME: &str = "riff";
const LOCAL_HOST: &str = "local";

/// Routes the core emits as URLs: the image routes and the local audio files.
pub const RESOLVABLE_PATHS: [&str; 5] = [
  "/api/image-proxy",
  "/api/local-thumbnail",
  "/api/brand-icon",
  "/api/local-track",
  "/api/downloaded-track",
];

/// Rewrites to [`LOCAL_BASE_URL`] a URL of Riff's local server that remains in imported data.
#[must_use]
pub fn local_url(url: &str) -> String {
  for host in ["http://127.0.0.1", "http://localhost"] {
    if let Some(rest) = url
      .strip_prefix(host)
      .and_then(|rest| rest.strip_prefix(':'))
      && let Some((port, path)) = rest.split_once('/')
      && !port.is_empty()
      && port.bytes().all(|byte| byte.is_ascii_digit())
    {
      return format!("{LOCAL_BASE_URL}/{path}");
    }
  }
  url.to_string()
}

/// Errors from the pipe to the core.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
  #[error("URL locale invalide : {0}")]
  BadUrl(String),
  #[error("HTTP {0}")]
  Status(u16),
  #[error("the response contains no bytes")]
  NotBytes,
  #[error("read failed: {0}")]
  Read(String),
  #[error("the response is over the {} MiB limit", MAX_REPLY_BYTES / (1024 * 1024))]
  TooLarge,
  #[error(transparent)]
  Core(#[from] CoreError),
}

/// Core et moteur audio de l'application.
pub struct Backend {
  pub core: Arc<Core>,
  pub engine: Engine,
}

impl Backend {
  /// Creates the core and the engine.
  ///
  /// # Errors
  /// The engine control thread did not start.
  pub fn new() -> Result<(Self, Receiver<Event>), AudioError> {
    Self::with_config(CoreConfig::default())
  }

  /// Like [`Backend::new`], with a core configuration. Its URL prefix is always [`LOCAL_BASE_URL`].
  ///
  /// # Errors
  /// The engine control thread did not start.
  pub fn with_config(config: CoreConfig) -> Result<(Self, Receiver<Event>), AudioError> {
    let core = Core::new(CoreConfig {
      local_base_url: LOCAL_BASE_URL.to_string(),
      ..config
    });
    let (engine, events) = Engine::new(EngineConfig::default())?;
    Ok((Self { core, engine }, events))
  }

  /// Calls a core operation: `POST` if `body` is given, otherwise `GET`. Unknown path: HTTP 404.
  ///
  /// # Errors
  /// Error returned by the operation.
  pub async fn call(
    &self,
    path: &str,
    query: HashMap<String, String>,
    body: Option<Bytes>,
  ) -> Result<Reply, BackendError> {
    let method = if body.is_some() {
      Method::Post
    } else {
      Method::Get
    };
    let params = Params {
      query,
      body: body.unwrap_or_default(),
      ..Params::default()
    };
    match dispatch::call(&self.core, method, path, params).await {
      Some(result) => Ok(result?),
      None => Ok(Reply::Text {
        status: 404,
        text: "Not found".to_string(),
      }),
    }
  }

  /// Reads the full body of a response: image, file or stream, up to [`MAX_REPLY_BYTES`].
  ///
  /// # Errors
  /// Status other than 2xx, response without bytes, unreadable or oversized body.
  pub async fn reply_bytes(reply: Reply) -> Result<Bytes, BackendError> {
    let status = reply.status();
    if !(200..300).contains(&status) {
      return Err(BackendError::Status(status));
    }
    match reply {
      Reply::Bytes { body, .. } if body.len() as u64 > MAX_REPLY_BYTES => {
        Err(BackendError::TooLarge)
      }
      Reply::Bytes { body, .. } => Ok(body),
      Reply::File { path, range, .. } => {
        let bytes = tokio::task::spawn_blocking(move || read_file_range(&path, range))
          .await
          .map_err(|err| BackendError::Read(err.to_string()))??;
        Ok(bytes.into())
      }
      Reply::Stream { mut body, .. } => {
        let mut bytes = Vec::new();
        while let Some(chunk) = body.next().await {
          let chunk = chunk?;
          if (bytes.len() + chunk.len()) as u64 > MAX_REPLY_BYTES {
            return Err(BackendError::TooLarge);
          }
          bytes.extend_from_slice(&chunk);
        }
        Ok(bytes.into())
      }
      Reply::Json { .. } | Reply::Text { .. } => Err(BackendError::NotBytes),
    }
  }

  /// Resolves a `riff://local/<path>?<query>` URL returned by the core. Only the routes of
  /// [`RESOLVABLE_PATHS`] answer: a URL from imported data can never reach a write route.
  ///
  /// # Errors
  /// URL with another scheme or host, path outside the list, or error returned by the operation.
  pub async fn resolve_url(&self, url: &str) -> Result<Reply, BackendError> {
    let parsed = Url::parse(url).map_err(|_| BackendError::BadUrl(url.to_string()))?;
    if parsed.scheme() != LOCAL_SCHEME || parsed.host_str() != Some(LOCAL_HOST) {
      return Err(BackendError::BadUrl(url.to_string()));
    }
    if !RESOLVABLE_PATHS.contains(&parsed.path()) {
      return Err(BackendError::BadUrl(url.to_string()));
    }
    let query = parsed.query_pairs().into_owned().collect();
    self.call(parsed.path(), query, None).await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_imported_local_url_keeps_its_path_in_any_script() {
    assert_eq!(
      local_url("http://127.0.0.1:5/é/日"),
      format!("{LOCAL_BASE_URL}/é/日")
    );
    assert_eq!(
      local_url("http://localhost:5/"),
      format!("{LOCAL_BASE_URL}/")
    );
    for other in ["", "é日", "http://127.0.0.1:é/日", "http://127.0.0.1:5"] {
      assert_eq!(local_url(other), other);
    }
  }
}
