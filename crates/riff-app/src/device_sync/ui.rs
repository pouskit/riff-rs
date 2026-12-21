use super::service::{
  CATEGORIES, Incoming, NowPlaying, PlaybackCommand, PlaybackInput, RemoteControl, Service,
};
use super::transport::Response;
use super::{ThemePreferences, portable_playlist, portable_track};
use crate::app::{App, Effect, Message};
use crate::audio_prefs::Sound;
use crate::ui::PlayerMessage;
use crate::user_data::{Playlist, Track};

use crate::theme::{fonts, icons};
use iced::Task;
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Border, Color, Element, Fill, Theme};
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
  pub(crate) service: Option<Arc<Service>>,
  pub(crate) input: String,
  pub(crate) invite: Option<(String, Option<String>)>,
  pub(crate) qr: Option<Rc<iced::widget::qr_code::Data>>,
  pub(crate) status: Option<String>,
  pub(crate) busy: bool,
  exchange: bool,
  pub panel: bool,
  pub panel_motion: crate::motion::PanelMotion,
  nearby: Vec<super::lan::Nearby>,
  scanning: bool,
  scan_at: Option<std::time::Instant>,
  remote: Option<(EndpointId, RemoteControl)>,
  poll: Option<EndpointId>,
  control_busy: bool,
  control_error: Option<String>,
  pending_track: Option<NowPlaying>,
  last_sound: Option<Sound>,
  lan_wait: Option<EndpointId>,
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
  Paired(Result<Option<String>, String>),
  Exchanged(Result<usize, String>),
  CopyInvite,
  Toggle(usize, bool),
  Unlink(EndpointId),
  Continue(EndpointId),
  TogglePanel,
  OpenSettings,
  Pulse,
  Nearby(Result<Vec<super::lan::Nearby>, String>),
  LanTransfer(EndpointId),
  AnswerOffer(EndpointId, bool),
  Transfer(EndpointId),
  Transferred(EndpointId, Option<NowPlaying>, Result<Response, String>),
  Release,
  Released(Result<Response, String>),
  Reclaim,
  Parallel(bool),
  Polled(EndpointId, Result<Response, String>),
  CommandSent(Result<Response, String>),
}

pub fn state() -> SyncUi {
  let path = riff_core::paths::state_dir()
    .join("device-sync")
    .join("state.json");
  let mut ui = SyncUi {
    path: Some(path.clone()),
    ..Default::default()
  };
  match Service::open(path) {
    Ok(service) => ui.service = Some(service),
    Err(error) => ui.status = Some(error),
  }
  ui
}

impl SyncUi {
  fn set_panel(&mut self, open: bool, now: std::time::Instant) {
    self.panel_motion.set_open(self.panel, open, now);
    self.panel = open;
  }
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

  pub fn pulse_needed(&self) -> bool {
    self.panel || self.service.is_some()
  }

  pub fn remote_playback(&self) -> Option<&RemoteControl> {
    self.remote.as_ref().map(|(_, playback)| playback)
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

fn current(app: &App) -> Option<NowPlaying> {
  let mut track = portable_track(app.player.current.as_ref()?)?;
  if let Some(duration) = app.playback.duration {
    track.duration = Some(duration.as_secs_f64());
  }
  Some(NowPlaying {
    track,
    seconds: app.playback.position.as_secs_f64(),
  })
}

fn begin(app: &mut App, position: NowPlaying) -> Vec<Effect> {
  if app.jam.is_some() {
    return Vec::new();
  }
  app.player.radio = false;
  app.player.my_wave = false;
  app.replace_queue(position.track.clone(), vec![position.track], 0, None);
  app.start_current_at(Duration::try_from_secs_f64(position.seconds).unwrap_or_default())
}

fn pause_local(app: &mut App) -> Vec<Effect> {
  if app.player.loading {
    return app.cancel_loading_for_handoff();
  }
  if app.playback.is_playing {
    return app.toggle_play();
  }
  Vec::new()
}

fn pulse(app: &mut App) -> (Task<Message>, Vec<Effect>) {
  let mut tasks = Vec::new();
  let mut effects = Vec::new();
  if app.sync.panel
    && !app.sync.scanning
    && app
      .sync
      .scan_at
      .is_none_or(|at| at.elapsed() >= Duration::from_secs(8))
  {
    app.sync.scanning = true;
    app.sync.scan_at = Some(std::time::Instant::now());
    tasks.push(Task::perform(super::lan::scan(), |result| {
      Message::DeviceSync(Action::Nearby(result))
    }));
  }
  if let Some(service) = app.sync.service.clone() {
    let audible = app.playback.is_playing && !app.player.loading;
    let sound = super::service::shared_sound(app.ui.audio.live);
    service.publish_sound(sound);
    let yield_playback = service.publish_playback(
      current(app),
      audible,
      app.jam.is_none() && app.sync.remote.is_none() && !app.sync.control_busy,
    );
    let remote_only = audible && app.sync.remote.is_some() && !service.concurrent();
    if (yield_playback || remote_only) && app.jam.is_none() {
      effects.extend(pause_local(app));
    }
    for command in service.drain_commands() {
      match command {
        Incoming::Start(position) => effects.extend(begin(app, position)),
        Incoming::Stop => effects.extend(pause_local(app)),
        Incoming::Input(input) => match input {
          PlaybackInput::Toggle => {
            effects.extend(app.update(Message::Player(PlayerMessage::TogglePlay)))
          }
          PlaybackInput::Next => effects.extend(app.update(Message::Player(PlayerMessage::Next))),
          PlaybackInput::Previous => {
            effects.extend(app.update(Message::Player(PlayerMessage::Prev)))
          }
          PlaybackInput::Seek(seconds) if seconds.is_finite() => {
            app.ui.seek_preview = Some(seconds.clamp(0.0, app.duration_secs().max(0.0) as f32));
            effects.extend(app.update(Message::Player(PlayerMessage::SeekRelease)));
          }
          PlaybackInput::Seek(_) => {}
          PlaybackInput::Track(position) => effects.extend(begin(app, position)),
          PlaybackInput::Sound(sound) => {
            effects.extend(app.move_sound_to(local_volume(app, sound), false));
          }
        },
      }
    }
    if !app.sync.control_busy
      && app.sync.poll.is_none()
      && let Some((id, _)) = &app.sync.remote
    {
      let id = *id;
      app.sync.poll = Some(id);
      let track = app.sync.pending_track.take();
      let changed_sound = (app.sync.last_sound != Some(sound)).then_some(sound);
      app.sync.last_sound = Some(sound);
      tasks.push(Task::perform(
        async move {
          if let Some(track) = track {
            service
              .control(id, PlaybackCommand::Input(PlaybackInput::Track(track)))
              .await?;
          }
          if let Some(sound) = changed_sound {
            service
              .control(id, PlaybackCommand::Input(PlaybackInput::Sound(sound)))
              .await?;
          }
          service
            .control(id, PlaybackCommand::Status)
            .await
            .map(|mut response| {
              if changed_sound.is_some()
                && let Response::ControlState { state: Some(state) } = &mut response
              {
                state.sound = None;
              }
              response
            })
        },
        move |result| Message::DeviceSync(Action::Polled(id, result)),
      ));
    }
  }
  (Task::batch(tasks), effects)
}

pub fn forward_player(app: &mut App, message: &Message) -> Option<Task<Message>> {
  let id = app.sync.remote.as_ref()?.0;
  let service = app.sync.service.clone()?;
  let different_track = app
    .sync
    .remote_playback()
    .and_then(|state| state.position.as_ref())
    .zip(app.player.current.as_ref())
    .is_some_and(|(remote, local)| !remote.track.is_same(local, &app.data.platform));
  let input = match message {
    Message::Player(PlayerMessage::TogglePlay) => PlaybackInput::Toggle,
    Message::Player(PlayerMessage::Next) if different_track => PlaybackInput::Next,
    Message::Player(PlayerMessage::Prev) if different_track => PlaybackInput::Previous,
    Message::Player(PlayerMessage::Prev) => {
      let position = app.sync.remote.as_ref()?.1.position.as_ref()?.seconds;
      if position <= crate::player::PREVIOUS_RESTART_AFTER.as_secs_f64() {
        app.playback.position = Duration::ZERO;
        return None;
      }
      PlaybackInput::Seek(0.0)
    }
    Message::Player(PlayerMessage::SeekRelease) => PlaybackInput::Seek(app.ui.seek_preview.take()?),
    Message::Player(PlayerMessage::SeekBy(delta)) => {
      let position = app.sync.remote.as_ref()?.1.position.as_ref()?.seconds as f32;
      PlaybackInput::Seek(position + delta)
    }
    _ => return None,
  };
  Some(Task::perform(
    async move { service.control(id, PlaybackCommand::Input(input)).await },
    |result| Message::DeviceSync(Action::CommandSent(result)),
  ))
}

pub fn redirect_tracks(app: &mut App, effects: &mut Vec<Effect>) {
  if app.sync.remote.is_none() {
    return;
  }
  effects.retain(|effect| {
    let Effect::ResolveTrack { track, start, .. } = effect else {
      return true;
    };
    if let Some(track) = portable_track(track) {
      app.sync.pending_track = Some(NowPlaying {
        track,
        seconds: start.as_secs_f64(),
      });
    } else {
      app.sync.control_error = Some("This track cannot be played on the remote device.".into());
    }
    app.player.loading = false;
    app.player.crossfade_pending = false;
    false
  });
}

fn set_nickname(app: &mut App, name: String) -> Vec<Effect> {
  if app.settings.nickname == name {
    return Vec::new();
  }
  app.update(Message::Settings(crate::prefs::SettingsMessage::SetText(
    crate::prefs::TextKey::Nickname,
    name,
  )))
}

fn local_volume(app: &App, sound: Sound) -> Sound {
  Sound {
    volume: app.ui.audio.live.volume,
    ..sound
  }
  .clamped()
}

pub(crate) fn label(app: &App, english: &'static str, french: &'static str) -> String {
  if app.i18n.lang().starts_with("fr") {
    french.to_owned()
  } else {
    app.i18n.t(english)
  }
}

pub fn devices_label(app: &App) -> String {
  label(app, "Devices", "Appareils")
}

pub fn panel(app: &App) -> Element<'_, Message> {
  let action = Message::DeviceSync;
  let mut linked = column![].spacing(4);
  let peers = app
    .sync
    .service
    .as_ref()
    .map_or_else(Vec::new, |service| service.devices());
  if peers.is_empty() {
    linked = linked.push(device_row(
      icons::SET_INTEGRATIONS,
      label(app, "No linked devices", "Aucun appareil synchronisé"),
      None,
      false,
      None,
    ));
  }
  for (id, name, _) in peers {
    let online = app
      .sync
      .service
      .as_ref()
      .is_some_and(|service| service.is_online(id));
    let active = app
      .sync
      .remote
      .as_ref()
      .is_some_and(|(remote, _)| *remote == id);
    let availability = if active {
      label(app, "Controlling", "En train de contrôler")
    } else if online {
      label(app, "Online", "En ligne")
    } else {
      label(app, "Offline", "Hors ligne")
    };
    linked = linked.push(device_row(
      icons::MINI_PLAYER,
      name,
      Some(availability),
      active,
      (online && !app.sync.control_busy && app.sync.remote.is_none())
        .then_some(action(Action::Transfer(id))),
    ));
  }
  let mut nearby = column![].spacing(4);
  if app.sync.nearby.is_empty() {
    let message = if app.sync.scanning {
      label(app, "Looking for devices…", "Recherche d’appareils…")
    } else {
      label(app, "No devices found", "Aucun appareil détecté")
    };
    nearby = nearby.push(device_row(icons::RADIO, message, None, false, None));
  }
  for device in &app.sync.nearby {
    let id = device.peer.addr.id;
    let active = app
      .sync
      .remote
      .as_ref()
      .is_some_and(|(remote, _)| *remote == id);
    let detail = if active {
      Some(label(app, "Controlling", "En train de contrôler"))
    } else if app.sync.lan_wait == Some(id) {
      Some(label(
        app,
        "Waiting for permission…",
        "En attente d’autorisation…",
      ))
    } else {
      device
        .peer
        .addr
        .ip_addrs()
        .next()
        .map(|addr| addr.ip().to_string())
    };
    nearby = nearby.push(device_row(
      icons::MINI_PLAYER,
      device.peer.name.clone(),
      detail,
      active,
      (!app.sync.control_busy && app.sync.remote.is_none())
        .then_some(action(Action::LanTransfer(id))),
    ));
  }
  let mut list = column![
    device_section(
      label(app, "Linked devices", "Appareils synchronisés"),
      linked
    ),
    device_section(
      label(
        app,
        "Devices on the local network",
        "Appareils sur le réseau local"
      ),
      nearby
    ),
  ]
  .spacing(18);
  if let Some(error) = &app.sync.control_error {
    list = list.push(
      text(error)
        .size(13)
        .style(|theme: &Theme| iced::widget::text::Style {
          color: Some(theme.extended_palette().danger.base.color),
        }),
    );
  }
  let card = container(
    column![
      row![
        device_badge(icons::MINI_PLAYER, true),
        text(devices_label(app)).font(fonts::BOLD).size(22),
        space().width(Fill),
        button(icons::glyph_px(icons::CLOSE, 16.0))
          .padding(8)
          .style(|theme, status| device_button_style(theme, status, false))
          .on_press(action(Action::TogglePanel))
      ]
      .spacing(10)
      .align_y(iced::Alignment::Center),
      scrollable(list).height(Fill),
      button(
        row![
          icons::glyph_px(icons::SETTINGS, 16.0),
          text(label(app, "Sync settings", "Paramètres de synchronisation"))
            .size(13)
            .font(fonts::MEDIUM),
          space().width(Fill),
          icons::glyph_px(icons::SET_ARROW, 14.0),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
      )
      .padding([10, 12])
      .width(Fill)
      .style(|theme, status| device_button_style(theme, status, false))
      .on_press(action(Action::OpenSettings)),
    ]
    .spacing(14),
  )
  .padding(16)
  .width(300)
  .height(Fill)
  .style(|theme: &Theme| {
    container::Style::default()
      .background(theme.extended_palette().background.weak.color)
      .border(Border::default().rounded(18))
  })
  .into();
  crate::screens::queue_panel::sliding_card(
    card,
    app.sync.panel_motion.pose(app.now),
    app.sync.panel,
  )
}

pub fn banner(app: &App) -> Option<Element<'_, Message>> {
  let service = app.sync.service.as_ref()?;
  let (message, action) = if let Some((id, _)) = &app.sync.remote {
    let device = service.control_name(*id)?;
    let prefix = label(app, "Playing on", "En train de jouer sur");
    (format!("{prefix} {device}"), Action::Release)
  } else {
    let device = service.control_name(service.controller()?)?;
    let prefix = label(app, "Music controlled by", "Musique contrôlée par");
    (format!("{prefix} {device}"), Action::Reclaim)
  };
  let banner = container(
    row![
      device_badge(icons::MINI_PLAYER, true),
      text(message).font(fonts::MEDIUM).size(14),
      space().width(Fill),
      button(text(label(
        app,
        "Take back control",
        "Reprendre le contrôle"
      )))
      .padding([7, 12])
      .style(|theme, status| device_button_style(theme, status, true))
      .on_press_maybe((!app.sync.control_busy).then_some(Message::DeviceSync(action)))
    ]
    .spacing(12)
    .align_y(iced::Alignment::Center),
  )
  .padding([5, 10])
  .width(Fill)
  .style(|theme: &Theme| {
    container::Style::default()
      .background(theme.extended_palette().background.strong.color)
      .border(Border::default().rounded(14))
  });
  Some(container(banner).padding([4, 12]).width(Fill).into())
}

pub fn consent(app: &App) -> Option<Element<'_, Message>> {
  let (id, name) = app.sync.service.as_ref()?.offer()?;
  let prompt = label(
    app,
    "Allow playback control from",
    "Autoriser le contrôle de la lecture par",
  );
  let action = |allow| Message::DeviceSync(Action::AnswerOffer(id, allow));
  let card = container(
    column![
      text(format!("{prompt} {name} ?"))
        .font(fonts::BOLD)
        .size(20),
      text(label(
        app,
        "Playback only. Your library stays private.",
        "Lecture uniquement. Ta bibliothèque reste privée."
      ))
      .size(14),
      row![
        button(text(label(app, "Decline", "Refuser")))
          .padding([8, 14])
          .style(|theme, status| device_button_style(theme, status, false))
          .on_press(action(false)),
        button(text(label(app, "Allow", "Autoriser")))
          .padding([8, 14])
          .style(|theme, status| device_button_style(theme, status, true))
          .on_press(action(true)),
      ]
      .spacing(10)
    ]
    .spacing(14),
  )
  .padding(24)
  .max_width(420)
  .style(|theme: &Theme| {
    container::Style::default()
      .background(theme.extended_palette().background.strong.color)
      .border(Border::default().rounded(18))
  });
  Some(
    iced::widget::opaque(
      container(card)
        .center(Fill)
        .style(|_| container::Style::default().background(Color::from_rgba(0.0, 0.0, 0.0, 0.48))),
    )
    .into(),
  )
}

pub fn devices_button(app: &App) -> Element<'_, Message> {
  let selected = app.sync.panel;
  button(
    row![
      icons::glyph_px(icons::MINI_PLAYER, 17.0),
      text(devices_label(app)).font(fonts::MEDIUM).size(12),
    ]
    .spacing(6)
    .align_y(iced::Alignment::Center),
  )
  .padding([6, 9])
  .style(move |theme, status| device_button_style(theme, status, selected))
  .on_press(Message::DeviceSync(Action::TogglePanel))
  .into()
}

fn device_section(title: String, rows: iced::widget::Column<'_, Message>) -> Element<'_, Message> {
  column![
    text(title).font(fonts::BOLD).size(14),
    container(rows)
      .padding(5)
      .width(Fill)
      .style(|theme: &Theme| container::Style::default()
        .background(theme.extended_palette().background.base.color)
        .border(Border::default().rounded(14))),
  ]
  .spacing(8)
  .into()
}

fn device_badge(icon: &'static str, active: bool) -> Element<'static, Message> {
  container(icons::glyph_px(icon, 17.0))
    .center(34)
    .style(move |theme: &Theme| {
      let palette = theme.extended_palette();
      let pair = if active {
        palette.primary.weak
      } else {
        palette.background.strong
      };
      container::Style::default()
        .background(pair.color)
        .color(pair.text)
        .border(Border::default().rounded(12))
    })
    .into()
}

fn device_row(
  icon: &'static str,
  name: String,
  detail: Option<String>,
  active: bool,
  action: Option<Message>,
) -> Element<'static, Message> {
  let mut labels = column![text(name).font(fonts::MEDIUM).size(14)]
    .spacing(3)
    .width(Fill);
  if let Some(detail) = detail {
    labels = labels.push(
      text(detail)
        .size(12)
        .style(|theme: &Theme| iced::widget::text::Style {
          color: Some(theme.extended_palette().secondary.base.color),
        }),
    );
  }
  let mut content = row![device_badge(icon, active), labels]
    .spacing(10)
    .align_y(iced::Alignment::Center);
  if action.is_some() {
    content = content.push(icons::glyph_px(icons::SET_ARROW, 14.0));
  }
  if let Some(action) = action {
    button(content)
      .padding(7)
      .width(Fill)
      .style(move |theme, status| device_button_style(theme, status, active))
      .on_press(action)
      .into()
  } else {
    container(content).padding(7).width(Fill).into()
  }
}

fn device_button_style(theme: &Theme, status: button::Status, selected: bool) -> button::Style {
  let palette = theme.extended_palette();
  let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
  let pair = if selected {
    palette.primary.weak
  } else if hot {
    palette.background.strong
  } else {
    palette.background.weak
  };
  button::Style {
    background: Some(pair.color.into()),
    text_color: if status == button::Status::Disabled {
      Color {
        a: 0.6,
        ..pair.text
      }
    } else {
      pair.text
    },
    border: Border::default().rounded(12),
    ..Default::default()
  }
}

pub fn update(app: &mut App, action: Action) -> (Task<Message>, Vec<Effect>) {
  let task = match action {
    Action::AnswerOffer(id, allow) => {
      if let Some(service) = &app.sync.service {
        service.answer_offer(id, allow);
      }
      Task::none()
    }
    Action::LanTransfer(id)
      if !app.sync.control_busy && app.sync.remote.is_none() && app.jam.is_none() =>
    {
      let Some(device) = app
        .sync
        .nearby
        .iter()
        .find(|device| device.peer.addr.id == id)
        .cloned()
      else {
        return (Task::none(), Vec::new());
      };
      let position = current(app);
      let Some(service) = app.sync.service() else {
        return (Task::none(), Vec::new());
      };
      app.sync.control_busy = true;
      app.sync.control_error = None;
      app.sync.lan_wait = Some(id);
      let offered = position.clone();
      Task::perform(
        async move { service.request_lan(device, offered).await },
        move |result| Message::DeviceSync(Action::Transferred(id, position.clone(), result)),
      )
    }
    Action::OpenSettings => {
      app.sync.set_panel(false, app.now);
      return (
        Task::none(),
        app.update(Message::Settings(
          crate::prefs::SettingsMessage::OpenCategory(crate::prefs::Category::Sync),
        )),
      );
    }
    Action::TogglePanel => {
      app.now = std::time::Instant::now();
      app.sync.set_panel(!app.sync.panel, app.now);
      if app.sync.panel {
        app.sync.scan_at = None;
        return update(app, Action::Pulse);
      }
      Task::none()
    }
    Action::Nearby(result) => {
      app.sync.scanning = false;
      match result {
        Ok(devices) => app.sync.nearby = devices,
        Err(error) => app.sync.control_error = Some(error),
      }
      Task::none()
    }
    Action::Parallel(enabled) => {
      if let Some(service) = app.sync.service() {
        app.sync.status = service.set_concurrent(enabled).err();
      }
      Task::none()
    }
    Action::Transfer(id) if !app.sync.control_busy && app.sync.remote.is_none() => {
      let Some(service) = app.sync.service.clone() else {
        return (Task::none(), Vec::new());
      };
      if app.jam.is_some() || service.controller().is_some() || !service.enabled()[4] {
        app.sync.control_error = Some(
          "Leave the Jam or active remote session, and enable Now playing to transfer playback."
            .into(),
        );
        return (Task::none(), Vec::new());
      }
      let Some(position) = current(app) else {
        app.sync.control_error =
          Some("Choose a streamable track before selecting a device.".into());
        return (Task::none(), Vec::new());
      };
      app.sync.control_busy = true;
      app.sync.control_error = None;
      let command = PlaybackCommand::Start(position.clone());
      Task::perform(
        async move { service.control(id, command).await },
        move |result| Message::DeviceSync(Action::Transferred(id, Some(position.clone()), result)),
      )
    }
    Action::Transferred(id, position, result) => {
      app.sync.control_busy = false;
      app.sync.lan_wait = None;
      match result {
        Ok(Response::Controlled { .. }) => {
          app.sync.last_sound = None;
          app.sync.pending_track = None;
          app.sync.remote = Some((
            id,
            RemoteControl {
              playing: position.is_some(),
              position,
              sound: None,
            },
          ));
          return (Task::none(), pause_local(app));
        }
        Err(error) => app.sync.control_error = Some(error),
        _ => {}
      }
      Task::none()
    }
    Action::Release if !app.sync.control_busy => {
      let (Some((id, _)), Some(service)) = (&app.sync.remote, app.sync.service.clone()) else {
        return (Task::none(), Vec::new());
      };
      let id = *id;
      app.sync.control_busy = true;
      Task::perform(
        async move { service.control(id, PlaybackCommand::Stop).await },
        |result| Message::DeviceSync(Action::Released(result)),
      )
    }
    Action::Released(result) => {
      app.sync.control_busy = false;
      match result {
        Ok(Response::Controlled { position }) => {
          let previous = app.sync.remote.take();
          let position = position.or_else(|| previous.and_then(|(_, state)| state.position));
          if let Some(position) = position {
            return (Task::none(), begin(app, position));
          }
        }
        Err(error) => app.sync.control_error = Some(error),
        _ => {}
      }
      Task::none()
    }
    Action::Reclaim => {
      if let Some(service) = &app.sync.service {
        service.reclaim();
      }
      Task::none()
    }
    Action::Polled(id, result) => {
      app.sync.poll = None;
      if !app.sync.control_busy
        && let Some((remote, state)) = &mut app.sync.remote
        && *remote == id
      {
        match result {
          Ok(Response::ControlState { state: Some(next) }) => {
            let sound = next.sound;
            *state = next;
            if let Some(sound) = sound
              && app.sync.last_sound == Some(super::service::shared_sound(app.ui.audio.live))
            {
              let sound = super::service::shared_sound(sound);
              app.sync.last_sound = Some(sound);
              let target = local_volume(app, sound);
              return (Task::none(), app.move_sound_to(target, false));
            }
          }
          Ok(Response::ControlState { state: None }) => {
            app.sync.remote = None;
          }
          Err(error) => {
            app.sync.remote = None;
            app.sync.control_error = Some(error);
          }
          _ => {}
        }
      }
      Task::none()
    }
    Action::CommandSent(result) => {
      if let Err(error) = result {
        app.sync.control_error = Some(error);
      }
      Task::none()
    }
    Action::Pulse => return pulse(app),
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
      let effects = reconcile(app);
      return (
        Task::perform(async move { service.invite().await }, |result| {
          Message::DeviceSync(Action::Invited(result))
        }),
        effects,
      );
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
        Ok(profile) => {
          app.sync.input.clear();
          app.sync.status = Some("Device linked.".into());
          let mut effects = profile.map_or_else(Vec::new, |name| set_nickname(app, name));
          let (task, more) = update(app, Action::Tick);
          effects.extend(more);
          return (task, effects);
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
      if app
        .sync
        .remote
        .as_ref()
        .is_some_and(|(remote, _)| *remote == id)
      {
        app.sync.remote = None;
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
  let playing = current(app);
  let data = &app.data;
  let mut snapshot = BTreeMap::new();
  let name: String = app
    .settings
    .nickname
    .chars()
    .filter(|c| !c.is_control())
    .take(64)
    .collect();
  snapshot.insert("profile/name".into(), json!(name.trim()));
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
  if let Some(name) = merged.get("profile/name").and_then(Value::as_str)
    && app.settings.nickname.trim() != name
  {
    effects.extend(set_nickname(app, name.to_owned()));
  }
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
