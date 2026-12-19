use super::service::{CATEGORIES, NowPlaying, Service};
use super::{ThemePreferences, portable_playlist, portable_track};
use crate::app::{App, Effect, Message};
use crate::user_data::{Playlist, Track};
use iced::widget::{button, checkbox, column, row, text, text_input};
use iced::{Element, Fill, Task};
use iroh::EndpointId;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Default)]
pub struct SyncUi {
  path: Option<PathBuf>,
  service: Option<Arc<Service>>,
  input: String,
  invite: Option<(String, Option<String>)>,
  qr: Option<Rc<iced::widget::qr_code::Data>>,
  status: Option<String>,
  busy: bool,
  exchange: bool,
}

#[derive(Debug, Clone)]
pub enum Action {
  Tick,
  CreateInvite,
  Input(String),
  Pair,
  OpenQr,
  ReadQr(Result<Option<String>, String>),
  Invited(Result<(String, Option<String>), String>),
  Paired(Result<(), String>),
  Exchanged(Result<usize, String>),
  CopyInvite,
  Toggle(usize, bool),
  Unlink(EndpointId),
  Continue(EndpointId),
}

pub fn state() -> SyncUi {
  let path = riff_core::paths::state_dir()
    .join("device-sync")
    .join("state.json");
  let mut ui = SyncUi {
    path: Some(path.clone()),
    ..Default::default()
  };
  if path.is_file() {
    match Service::open(path) {
      Ok(service) => ui.service = Some(service),
      Err(error) => ui.status = Some(error),
    }
  }
  ui
}

impl SyncUi {
  pub fn count_play(&mut self) {
    if let Some(service) = &self.service
      && let Err(error) = service.count_play()
    {
      self.status = Some(error);
    }
  }

  pub fn active(&self) -> bool {
    self.service.is_some()
  }

  fn service(&mut self) -> Option<Arc<Service>> {
    if self.service.is_none() {
      match Service::open(self.path.clone()?) {
        Ok(service) => self.service = Some(service),
        Err(error) => self.status = Some(error),
      }
    }
    self.service.clone()
  }
}

pub fn update(app: &mut App, action: Action) -> (Task<Message>, Vec<Effect>) {
  let task = match action {
    Action::Input(code) => {
      if code.len() <= 4096 {
        app.sync.input = code;
      }
      Task::none()
    }
    Action::CreateInvite if !app.sync.busy => {
      let Some(service) = app.sync.service() else {
        return (Task::none(), Vec::new());
      };
      app.sync.busy = true;
      app.sync.invite = None;
      app.sync.qr = None;
      app.sync.status = None;
      Task::perform(async move { service.invite().await }, |result| {
        Message::DeviceSync(Action::Invited(result))
      })
    }
    Action::Pair if !app.sync.busy && !app.sync.input.trim().is_empty() => {
      let Some(service) = app.sync.service() else {
        return (Task::none(), Vec::new());
      };
      let code = app.sync.input.clone();
      app.sync.busy = true;
      app.sync.status = None;
      Task::perform(async move { service.pair(&code).await }, |result| {
        Message::DeviceSync(Action::Paired(result))
      })
    }
    Action::OpenQr if !app.sync.busy => {
      app.sync.busy = true;
      Task::perform(read_qr(), |result| {
        Message::DeviceSync(Action::ReadQr(result))
      })
    }
    Action::ReadQr(result) => {
      app.sync.busy = false;
      match result {
        Ok(Some(code)) => {
          app.sync.input = code;
          return update(app, Action::Pair);
        }
        Ok(None) => {}
        Err(error) => app.sync.status = Some(error),
      }
      Task::none()
    }
    Action::Invited(result) => {
      app.sync.busy = false;
      match result {
        Ok(invite) => {
          app.sync.qr = iced::widget::qr_code::Data::new(&invite.0)
            .ok()
            .map(Rc::new);
          app.sync.invite = Some(invite);
        }
        Err(error) => app.sync.status = Some(error),
      }
      Task::none()
    }
    Action::Paired(result) => {
      app.sync.busy = false;
      match result {
        Ok(()) => {
          app.sync.input.clear();
          app.sync.status = Some("Device linked.".into());
          return update(app, Action::Tick);
        }
        Err(error) => app.sync.status = Some(error),
      }
      Task::none()
    }
    Action::CopyInvite => app
      .sync
      .invite
      .as_ref()
      .map_or_else(Task::none, |(invite, _)| {
        iced::clipboard::write(invite.clone())
      }),
    Action::Toggle(index, enabled) if index < CATEGORIES.len() => {
      if let Some(service) = app.sync.service() {
        app.sync.status = service.configure(index, enabled).err();
      }
      Task::none()
    }
    Action::Unlink(id) => {
      if let Some(service) = &app.sync.service {
        app.sync.status = service.unlink(id).err();
      }
      Task::none()
    }
    Action::Continue(id) => {
      let playing = app
        .sync
        .service
        .as_ref()
        .and_then(|service| service.devices().into_iter().find(|peer| peer.0 == id)?.2);
      if let Some(playing) = playing
        && app.jam.is_none()
      {
        app.player.radio = false;
        app.player.my_wave = false;
        app.replace_queue(playing.track.clone(), vec![playing.track], 0, None);
        let duration = Duration::try_from_secs_f64(playing.seconds).unwrap_or_default();
        return (Task::none(), app.start_current_at(duration));
      }
      Task::none()
    }
    Action::Exchanged(result) => {
      app.sync.exchange = false;
      if !app.sync.busy {
        app.sync.status = Some(match result {
          Ok(0) => "No linked devices reachable.".into(),
          Ok(1) => "Synced with 1 device.".into(),
          Ok(count) => format!("Synced with {count} devices."),
          Err(error) => error,
        });
      }
      return (Task::none(), reconcile(app));
    }
    Action::Tick => {
      let effects = reconcile(app);
      if app.sync.invite.is_some()
        && let Some(service) = &app.sync.service
        && !service.invite_is_active()
      {
        app.sync.invite = None;
        app.sync.qr = None;
      }
      if !app.sync.exchange
        && let Some(service) = app.sync.service.clone()
        && !service.devices().is_empty()
      {
        app.sync.exchange = true;
        let task = Task::perform(async move { service.sync().await }, |result| {
          Message::DeviceSync(Action::Exchanged(result))
        });
        return (task, effects);
      }
      return (Task::none(), effects);
    }
    _ => Task::none(),
  };
  (task, Vec::new())
}

async fn read_qr() -> Result<Option<String>, String> {
  let Some(file) = rfd::AsyncFileDialog::new()
    .add_filter("QR code image", &["png", "jpg", "jpeg"])
    .pick_file()
    .await
  else {
    return Ok(None);
  };
  let path = file.path().to_owned();
  tokio::task::spawn_blocking(move || {
    let mut reader = image::ImageReader::open(path).map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let pixels = reader
      .decode()
      .map_err(|error| error.to_string())?
      .to_luma8();
    let mut image = rqrr::PreparedImage::prepare(pixels);
    image
      .detect_grids()
      .into_iter()
      .filter_map(|grid| grid.decode().ok().map(|(_, code)| code))
      .find(|code| super::transport::Pairing::decode(code).is_some())
      .map(Some)
      .ok_or_else(|| "No Corrode music pairing code was found in the image".to_string())
  })
  .await
  .map_err(|error| error.to_string())?
}

fn reconcile(app: &mut App) -> Vec<Effect> {
  let Some(service) = app.sync.service.clone() else {
    return Vec::new();
  };
  let playing = app
    .player
    .current
    .as_ref()
    .and_then(portable_track)
    .map(|track| NowPlaying {
      track,
      seconds: app.playback.position.as_secs_f64(),
    });
  let data = &app.data;
  let mut snapshot = BTreeMap::new();
  for track in &data.favorites {
    if let Some(copy) = portable_track(track) {
      snapshot.insert(
        format!("favorite/{}", copy.canonical_id(&data.platform)),
        json!(copy),
      );
    }
  }
  for track in &data.history {
    if let Some(copy) = portable_track(track) {
      let id = copy.canonical_id(&data.platform);
      snapshot.insert(
        format!("history/{id}/{}", copy.played_at.unwrap_or_default()),
        json!(copy),
      );
    }
  }
  for list in &data.playlists {
    if let Some(id) = list.id.as_deref() {
      snapshot.insert(format!("playlist/{id}"), json!(portable_playlist(list)));
    }
  }
  snapshot.insert(
    "theme/appearance".into(),
    json!(ThemePreferences::from_settings(&app.settings)),
  );
  let merged = match service.reconcile(snapshot, playing) {
    Ok(merged) => merged,
    Err(error) => {
      app.sync.status = Some(error);
      return Vec::new();
    }
  };
  let enabled = service.enabled();
  let previous = (
    app.data.favorites.clone(),
    app.data.history.clone(),
    app.data.playlists.clone(),
  );
  if enabled[1] {
    merge_tracks(&mut app.data.favorites, &merged, "favorite/", |track| {
      format!("favorite/{}", track.canonical_id(&app.data.platform))
    });
  }
  if enabled[2] {
    merge_tracks(&mut app.data.history, &merged, "history/", |track| {
      format!(
        "history/{}/{}",
        track.canonical_id(&app.data.platform),
        track.played_at.unwrap_or_default()
      )
    });
    app
      .data
      .history
      .sort_by_key(|track| std::cmp::Reverse(track.played_at));
  }
  if enabled[0] {
    app.data.playlists.retain_mut(|playlist| {
      let Some(id) = playlist.id.as_ref() else {
        return true;
      };
      let Some(remote) = merged.get(&format!("playlist/{id}")) else {
        return playlist.tracks.iter().any(|track| track.is_local());
      };
      if let Ok(remote) = serde_json::from_value::<Playlist>(remote.clone()) {
        let remote = portable_playlist(&remote);
        if remote.id.as_ref() == Some(id) && remote != portable_playlist(playlist) {
          playlist.name = remote.name;
          playlist.description = remote.description;
          let mut incoming = remote.tracks.into_iter();
          let mut tracks = playlist
            .tracks
            .iter()
            .filter_map(|track| {
              if portable_track(track).is_some() {
                incoming.next()
              } else {
                Some(track.clone())
              }
            })
            .collect::<Vec<_>>();
          tracks.extend(incoming);
          playlist.tracks = tracks;
        }
      }
      true
    });
    for (key, value) in merged
      .iter()
      .filter(|(key, _)| key.starts_with("playlist/"))
    {
      let Some(id) = key.strip_prefix("playlist/") else {
        continue;
      };
      if !app
        .data
        .playlists
        .iter()
        .any(|list| list.id.as_deref() == Some(id))
        && let Ok(list) = serde_json::from_value::<Playlist>(value.clone())
        && list.id.as_deref() == Some(id)
      {
        app.data.playlists.push(portable_playlist(&list));
      }
    }
  }
  let mut effects = Vec::new();
  if app.data.favorites != previous.0
    || app.data.history != previous.1
    || app.data.playlists != previous.2
  {
    effects.push(app.data_changed());
  }
  if let Some(theme) = merged.get("theme/appearance")
    && let Ok(theme) = serde_json::from_value::<ThemePreferences>(theme.clone())
    && theme.valid()
    && ThemePreferences::from_settings(&app.settings) != theme
  {
    app.settings.theme_accent = theme.accent;
    app.settings.theme_brightness = theme.brightness;
    app.settings.theme_intensity = theme.intensity;
    effects.extend(app.update(Message::SetThemeMode(theme.mode)));
  }
  effects
}

fn merge_tracks(
  list: &mut Vec<Track>,
  merged: &BTreeMap<String, Value>,
  prefix: &str,
  key: impl Fn(&Track) -> String,
) {
  list.retain_mut(|track| {
    let Some(portable) = portable_track(track) else {
      return true;
    };
    let Some(value) = merged.get(&key(&portable)) else {
      return false;
    };
    if let Ok(remote) = serde_json::from_value::<Track>(value.clone())
      && let Some(remote) = portable_track(&remote)
      && key(&remote) == key(&portable)
      && remote != portable
    {
      let mut remote = remote;
      remote.path.clone_from(&track.path);
      remote.is_cached = track.is_cached;
      remote.thumbnail.clone_from(&track.thumbnail);
      remote.cover.clone_from(&track.cover);
      remote.like_source.clone_from(&track.like_source);
      remote.extra.clone_from(&track.extra);
      *track = remote;
    }
    true
  });
  let seen = list
    .iter()
    .filter_map(portable_track)
    .map(|track| key(&track))
    .collect::<std::collections::HashSet<_>>();
  for (id, value) in merged
    .iter()
    .filter(|(id, _)| id.starts_with(prefix) && !seen.contains(*id))
  {
    if let Ok(track) = serde_json::from_value::<Track>(value.clone())
      && let Some(track) = portable_track(&track)
      && key(&track) == *id
    {
      list.push(track);
    }
  }
}

pub fn view(app: &App) -> Element<'_, Message> {
  let sync = &app.sync;
  let action = Message::DeviceSync;
  let mut content = column![
    text("Device sync").size(23),
    text("Link another Corrode music device. Both apps must be open to sync."),
    button("Create pairing code")
      .on_press_maybe((!sync.busy).then_some(action(Action::CreateInvite))),
    row![
      text_input("Pairing code or invitation", &sync.input)
        .on_input(move |code| action(Action::Input(code))),
      button("Link device").on_press_maybe(
        (!sync.busy && !sync.input.trim().is_empty()).then_some(action(Action::Pair))
      ),
    ]
    .spacing(8),
    button("Open pairing QR image").on_press_maybe((!sync.busy).then_some(action(Action::OpenQr))),
  ]
  .spacing(12);
  if let Some((_, short)) = &sync.invite {
    content = content
      .push(text(short.as_deref().unwrap_or(
        "Short code unavailable. Copy the invitation to link.",
      )))
      .push(button("Copy invitation").on_press(action(Action::CopyInvite)));
  }
  if let Some(qr) = &sync.qr {
    content = content.push(iced::widget::qr_code(qr).cell_size(3));
  }
  if let Some(status) = &sync.status {
    content = content.push(text(status));
  }
  let enabled = sync
    .service
    .as_ref()
    .map_or([true, true, true, true, true, false], |s| s.enabled());
  for (index, label) in CATEGORIES.into_iter().enumerate() {
    content = content.push(
      checkbox(enabled[index])
        .label(label)
        .on_toggle(move |value| action(Action::Toggle(index, value))),
    );
  }
  if let Some(service) = &sync.service {
    if enabled[3] {
      content = content.push(text(format!(
        "Recorded plays across devices: {}",
        service.plays()
      )));
    }
    for (id, name, playing) in service.devices() {
      let mut device = column![text(name.clone())].spacing(6);
      if let Some(playing) = playing {
        if let Some(title) = playing.track.title {
          device = device.push(text(title));
        }
        device = device.push(
          button(text(format!("Continue from {name}"))).on_press(action(Action::Continue(id))),
        );
      }
      content = content.push(
        row![
          device.width(Fill),
          button("Unlink").on_press(action(Action::Unlink(id)))
        ]
        .spacing(8),
      );
    }
  }
  content.padding(20).width(Fill).into()
}
