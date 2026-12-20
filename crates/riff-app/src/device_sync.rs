//! Durable change records for device-to-device library synchronization.

pub mod lan;
pub mod service;
pub mod transport;
pub mod ui;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn portable_track(track: &crate::user_data::Track) -> Option<crate::user_data::Track> {
  if track.is_local() {
    return None;
  }
  let url = track.url.as_deref().and_then(|raw| {
    let url = url::Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
      return None;
    }
    match host {
      "www.youtube.com" | "music.youtube.com" | "youtube.com" | "youtu.be" => {
        let id = riff_core::services::youtube::extract_yt_id_from_any(raw);
        (!id.is_empty()).then(|| format!("https://www.youtube.com/watch?v={id}"))
      }
      "soundcloud.com" | "www.soundcloud.com" => {
        Some(format!("https://soundcloud.com{}", url.path()))
      }
      _ => None,
    }
  });
  let id = track
    .id
    .as_ref()
    .filter(|id| {
      !id.is_empty()
        && id.len() <= 128
        && id
          .bytes()
          .all(|c| c.is_ascii_alphanumeric() || b"-_:".contains(&c))
    })
    .cloned();
  let platform = match (track.platform.as_deref(), url.as_deref(), id.as_deref()) {
    (Some("soundcloud"), _, _) => "soundcloud",
    (_, Some(url), _) if url.starts_with("https://soundcloud.com/") => "soundcloud",
    (Some("ytmusic"), _, _) => "ytmusic",
    (_, Some(_), _) => "youtube",
    (_, _, Some(id)) if crate::user_data::is_youtube_id(id) => "youtube",
    _ => return None,
  };
  if id.is_none() && url.is_none() {
    return None;
  }
  Some(crate::user_data::Track {
    id,
    url,
    title: track.title.clone(),
    artist: track.artist.clone(),
    album: track.album.clone(),
    platform: Some(platform.to_owned()),
    duration: track
      .duration
      .filter(|duration| duration.is_finite() && *duration >= 0.0),
    added_at: track.added_at,
    played_at: track.played_at,
    ..Default::default()
  })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ThemePreferences {
  mode: crate::settings::ThemeMode,
  accent: String,
  brightness: u8,
  intensity: u8,
}

impl ThemePreferences {
  fn from_settings(settings: &crate::settings::NativeSettings) -> Self {
    Self {
      mode: settings.theme_mode,
      accent: settings.theme_accent.clone(),
      brightness: settings.theme_brightness,
      intensity: settings.theme_intensity,
    }
  }

  fn valid(&self) -> bool {
    self.accent.len() == 7
      && self.accent.starts_with('#')
      && self
        .accent
        .bytes()
        .skip(1)
        .all(|byte| byte.is_ascii_hexdigit())
      && self.brightness <= 100
      && self.intensity <= 100
  }
}

fn portable_playlist(playlist: &crate::user_data::Playlist) -> crate::user_data::Playlist {
  crate::user_data::Playlist {
    id: playlist.id.clone(),
    name: playlist.name.clone(),
    description: playlist.description.clone(),
    tracks: playlist.tracks.iter().filter_map(portable_track).collect(),
    ..Default::default()
  }
}

/// Ordered logical revision. The device identifier breaks ties between concurrent edits.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Revision {
  counter: u64,
  device: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Record<T> {
  revision: Revision,
  /// A deletion is retained so a device that was offline cannot restore the item.
  value: Option<T>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Records<T> {
  clock: u64,
  records: BTreeMap<String, Record<T>>,
}

impl<T> Default for Records<T> {
  fn default() -> Self {
    Self {
      clock: 0,
      records: BTreeMap::new(),
    }
  }
}

impl<T> Records<T> {
  fn retain(&mut self, keep: impl Fn(&str) -> bool) {
    self.records.retain(|key, _| keep(key));
  }

  /// Records a local update or deletion. A clock exhausted by invalid data is never wrapped.
  pub fn change(&mut self, device: &str, id: String, value: Option<T>) -> bool {
    let Some(counter) = self.clock.checked_add(1) else {
      return false;
    };
    self.clock = counter;
    self.records.insert(
      id,
      Record {
        revision: Revision {
          counter,
          device: device.to_owned(),
        },
        value,
      },
    );
    true
  }

  /// Applies newer records and advances the logical clock past observed revisions.
  pub fn merge(&mut self, incoming: Self) -> bool {
    let mut changed = false;
    for (id, record) in incoming.records {
      self.clock = self.clock.max(record.revision.counter);
      if self
        .records
        .get(&id)
        .is_none_or(|current| record.revision > current.revision)
      {
        self.records.insert(id, record);
        changed = true;
      }
    }
    changed
  }

  pub fn items(&self) -> impl Iterator<Item = (&str, &T)> {
    self
      .records
      .iter()
      .filter_map(|(id, record)| record.value.as_ref().map(|value| (id.as_str(), value)))
  }
}

#[cfg(test)]
mod tests {
  use super::Records;

  #[test]
  fn an_offline_device_cannot_restore_a_deleted_item() {
    let mut online = Records::default();
    assert!(online.change("a", "track".into(), Some("old")));
    let mut offline = online.clone();
    assert!(online.change("a", "track".into(), None));
    assert!(offline.merge(online.clone()));
    assert_eq!(offline.items().count(), 0);
    assert!(!online.merge(offline));
  }

  #[test]
  fn concurrent_edits_converge_independently_of_exchange_order() {
    let mut left = Records::default();
    let mut right = Records::default();
    assert!(left.change("a", "playlist".into(), Some("first")));
    assert!(right.change("b", "playlist".into(), Some("second")));
    left.merge(right.clone());
    right.merge(left.clone());
    assert_eq!(left, right);
    assert_eq!(left.items().next(), Some(("playlist", &"second")));
  }
}
