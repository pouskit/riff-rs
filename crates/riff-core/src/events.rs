//! Events broadcast by the core.

use crate::core::{Core, MAX_BODY_BYTES};
use crate::reply::{CoreResult, Params, json_response, text_response};
use crate::services::ytm_radio::Panel;
use serde_json::{Value, json};
use std::sync::Arc;

/// Core event. `/api/lyrics-stream` only broadcasts the application state: no variant for lyrics.
#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
  AppState(Value),
  /// A first page of radio just received from YouTube Music.
  Neighbours(Arc<Panel>),
  /// End of a login started by `spotify::start_login`: `error` empty if everything went well.
  SpotifyLogin {
    connected: bool,
    error: String,
  },
}

/// Records the application state and broadcasts it to subscribers.
pub async fn app_state(core: &Core, params: Params) -> CoreResult {
  let body = &params.body;
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let Ok(text) = std::str::from_utf8(body) else {
    return text_response(400, "");
  };
  let Ok(parsed) = serde_json::from_str::<Value>(text) else {
    return text_response(400, "");
  };
  core.publish(CoreEvent::AppState(parsed.clone()));
  if let Ok(mut guard) = core.playback.current_app_state.lock() {
    *guard = parsed;
  }
  json_response(200, &json!({ "success": true }))
}
