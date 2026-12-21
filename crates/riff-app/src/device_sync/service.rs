//! Persistent devices and the sync listener. Only paired endpoint identities can exchange data.

use super::Records;
use super::transport::{self, Pairing, Request, Response};
use crate::audio_prefs::Sound;
use crate::jam::transport::Room;
use crate::user_data::Track;
use iroh::endpoint::IncomingAddr;
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use tokio::task::JoinSet;

pub const CATEGORIES: [&str; 6] = [
  "Playlists",
  "Favorites",
  "History",
  "Listening stats",
  "Now playing",
  "Theme",
];
const INVITE_LIFETIME: Duration = Duration::from_secs(90);
const RELAY_WAIT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Peer {
  pub name: String,
  pub addr: EndpointAddr,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NowPlaying {
  pub track: Track,
  pub seconds: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PlaybackInput {
  Toggle,
  Next,
  Previous,
  Seek(f32),
  Track(NowPlaying),
  Sound(Sound),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum PlaybackCommand {
  Start(NowPlaying),
  Input(PlaybackInput),
  Stop,
  Status,
  Update {
    track: Option<NowPlaying>,
    sound: Option<Sound>,
  },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteControl {
  pub position: Option<NowPlaying>,
  pub playing: bool,
  #[serde(default)]
  pub sound: Option<Sound>,
}

struct Offer {
  peer: EndpointId,
  name: String,
  position: Option<NowPlaying>,
  expires: Instant,
  decision: Option<bool>,
}

#[derive(Debug)]
pub enum Incoming {
  Start(NowPlaying),
  Input(PlaybackInput),
  Stop,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Packet {
  records: Records<Value>,
  playing: Option<NowPlaying>,
  #[serde(default)]
  audible: bool,
  #[serde(default)]
  concurrent: bool,
}

#[derive(Serialize, Deserialize)]
struct Save {
  identity: [u8; 32],
  peers: Vec<Peer>,
  enabled: [bool; 6],
  records: Records<Value>,
  baseline: BTreeMap<String, Value>,
  #[serde(default)]
  concurrent: bool,
}

struct State {
  save: Save,
  invite: Option<(Room, Instant)>,
  playing: Option<NowPlaying>,
  remote_playing: BTreeMap<EndpointId, NowPlaying>,
  online: BTreeMap<EndpointId, (Instant, bool, bool)>,
  controller: Option<EndpointId>,
  controller_seen: Instant,
  accepts_control: bool,
  sound: Option<Sound>,
  offer: Option<Offer>,
  lan_target: Option<Peer>,
  lan_controller: Option<(EndpointId, String)>,
  incoming: VecDeque<Incoming>,
  audible: bool,
}

pub struct Service {
  path: PathBuf,
  state: Mutex<State>,
  endpoint: OnceCell<Endpoint>,
}

impl std::fmt::Debug for Service {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.debug_struct("Service").finish_non_exhaustive()
  }
}

impl Service {
  pub fn open(path: PathBuf) -> Result<Arc<Self>, String> {
    let save = match std::fs::read(&path) {
      Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string())?,
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
        let mut identity = [0; 32];
        getrandom::fill(&mut identity).map_err(|error| error.to_string())?;
        Save {
          identity,
          peers: Vec::new(),
          enabled: [true, true, true, true, true, false],
          records: Records::default(),
          baseline: BTreeMap::new(),
          concurrent: false,
        }
      }
      Err(error) => return Err(error.to_string()),
    };
    let service = Arc::new(Self {
      path,
      state: Mutex::new(State {
        save,
        invite: None,
        playing: None,
        remote_playing: BTreeMap::new(),
        online: BTreeMap::new(),
        controller: None,
        controller_seen: Instant::now(),
        accepts_control: true,
        sound: None,
        offer: None,
        lan_target: None,
        lan_controller: None,
        incoming: VecDeque::new(),
        audible: false,
      }),
      endpoint: OnceCell::new(),
    });
    service.persist(&service.state.lock().unwrap().save)?;
    Ok(service)
  }

  fn persist(&self, save: &Save) -> Result<(), String> {
    #[cfg(unix)]
    if let Some(parent) = self.path.parent() {
      use std::os::unix::fs::DirBuilderExt;
      std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec(save).map_err(|error| error.to_string())?;
    riff_core::persist::write_atomic(&self.path, &bytes).map_err(|error| error.to_string())
  }

  async fn endpoint(self: &Arc<Self>) -> Result<&Endpoint, String> {
    self
      .endpoint
      .get_or_try_init(|| async {
        let identity = self.state.lock().unwrap().save.identity;
        let endpoint = transport::bind(identity).await?;
        tokio::spawn(Self::listen(Arc::downgrade(self), endpoint.clone()));
        Ok(endpoint)
      })
      .await
  }

  async fn listen(service: std::sync::Weak<Self>, endpoint: Endpoint) {
    let mut connections = JoinSet::new();
    loop {
      tokio::select! {
        incoming = endpoint.accept() => {
          let Some(incoming) = incoming else { break };
          if connections.len() >= 8 {
            incoming.refuse();
            continue;
          }
          let Some(service) = service.upgrade() else { break };
          connections.spawn(async move {
            let on_lan = matches!(incoming.remote_addr(), IncomingAddr::Ip(address) if super::lan::local(address.ip()));
            let Ok(Ok(connection)) = tokio::time::timeout(Duration::from_secs(10), incoming).await else { return };
            let _ = transport::serve(connection, async |peer, request| service.receive(peer, request, on_lan)).await;
          });
        }
        _ = connections.join_next(), if !connections.is_empty() => {}
      }
    }
  }

  fn receive(&self, peer: EndpointId, request: Request, on_lan: bool) -> Response {
    let mut state = self.state.lock().unwrap();
    match request {
      Request::Pair { token, name, addr } if addr.id == peer => {
        let valid = state.invite.is_some_and(|(active, expires)| {
          expires > Instant::now()
            && Room::from_hex(&token).is_some_and(|token| active.ct_eq(&token))
        });
        if !valid
          || self
            .add_peer(
              &mut state,
              Peer {
                name: clean_name(&name),
                addr,
              },
            )
            .is_err()
        {
          return Response::Refused;
        }
        state.invite = None;
        Response::Paired {
          name: device_name(),
          profile: state
            .save
            .records
            .items()
            .find(|(key, _)| *key == "profile/name")
            .and_then(|(_, value)| value.as_str())
            .map(str::to_owned),
        }
      }
      Request::LanOffer {
        name,
        token,
        position,
      } if on_lan
        && state.accepts_control
        && state.controller.is_none()
        && token == super::lan::instance() =>
      {
        let position = match position {
          Some(position) => {
            let Some(position) = valid_position(position) else {
              return Response::Refused;
            };
            Some(position)
          }
          None => None,
        };
        if state
          .offer
          .as_ref()
          .is_some_and(|offer| offer.expires > Instant::now())
        {
          return Response::Refused;
        }
        state.offer = Some(Offer {
          peer,
          name: clean_name(&name),
          position,
          expires: Instant::now() + Duration::from_secs(40),
          decision: None,
        });
        Response::Pending
      }
      Request::LanDecision if on_lan => {
        let Some(offer) = state
          .offer
          .as_ref()
          .filter(|offer| offer.peer == peer && offer.expires > Instant::now())
        else {
          return Response::Refused;
        };
        let Some(allowed) = offer.decision else {
          return Response::Pending;
        };
        let offer = state.offer.take().unwrap();
        if !allowed || !state.accepts_control || state.controller.is_some() {
          return Response::Refused;
        }
        state.controller = Some(peer);
        state.controller_seen = Instant::now();
        state.lan_controller = Some((peer, offer.name));
        if let Some(position) = offer.position {
          state.incoming.push_back(Incoming::Start(position));
        }
        Response::Controlled { position: None }
      }
      Request::Control { command }
        if state.save.peers.iter().any(|entry| entry.addr.id == peer)
          || on_lan
            && state
              .lan_controller
              .as_ref()
              .is_some_and(|(id, _)| *id == peer) =>
      {
        if state.controller == Some(peer) {
          state.controller_seen = Instant::now();
        }
        match command {
          PlaybackCommand::Start(position)
            if state.save.enabled[4] && state.accepts_control && state.controller.is_none() =>
          {
            let Some(position) = valid_position(position) else {
              return Response::Refused;
            };
            if state.incoming.len() >= 16 {
              return Response::Refused;
            }
            state.controller = Some(peer);
            state.controller_seen = Instant::now();
            state.incoming.push_back(Incoming::Start(position));
            Response::Controlled { position: None }
          }
          PlaybackCommand::Input(input)
            if state.controller == Some(peer) && state.incoming.len() < 16 =>
          {
            let input = match input {
              PlaybackInput::Track(position) => {
                let Some(position) = valid_position(position) else {
                  return Response::Refused;
                };
                PlaybackInput::Track(position)
              }
              PlaybackInput::Sound(sound) => PlaybackInput::Sound(shared_sound(sound)),
              input => input,
            };
            state.incoming.push_back(Incoming::Input(input));
            Response::Controlled { position: None }
          }
          PlaybackCommand::Stop if state.controller == Some(peer) => {
            state.controller = None;
            state.lan_controller = None;
            state.incoming.clear();
            state.incoming.push_back(Incoming::Stop);
            Response::Controlled {
              position: state.playing.clone(),
            }
          }
          PlaybackCommand::Status => state.control_state(peer, true),
          PlaybackCommand::Update { track, sound }
            if state.controller == Some(peer) && state.incoming.len() <= 14 =>
          {
            if let Some(position) = track {
              let Some(position) = valid_position(position) else {
                return Response::Refused;
              };
              state
                .incoming
                .push_back(Incoming::Input(PlaybackInput::Track(position)));
            }
            if let Some(sound) = sound {
              state
                .incoming
                .push_back(Incoming::Input(PlaybackInput::Sound(shared_sound(sound))));
            }
            state.control_state(peer, sound.is_none())
          }
          _ => Response::Refused,
        }
      }
      Request::Sync { data } if state.save.peers.iter().any(|entry| entry.addr.id == peer) => {
        if self.merge(&mut state, peer, data).is_err() {
          return Response::Refused;
        }
        match serde_json::to_value(state.packet()) {
          Ok(data) => Response::Sync { data },
          Err(_) => Response::Refused,
        }
      }
      _ => Response::Refused,
    }
  }

  fn add_peer(&self, state: &mut State, peer: Peer) -> Result<(), String> {
    let old = state.save.peers.clone();
    state
      .save
      .peers
      .retain(|entry| entry.addr.id != peer.addr.id);
    state.save.peers.push(peer);
    if let Err(error) = self.persist(&state.save) {
      state.save.peers = old;
      return Err(error);
    }
    Ok(())
  }

  fn merge(&self, state: &mut State, peer: EndpointId, data: Value) -> Result<(), String> {
    let mut packet: Packet = serde_json::from_value(data).map_err(|e| e.to_string())?;
    packet.records.records.retain(|key, record| {
      if !allowed(&state.save.enabled, key) || key.len() > 512 {
        return false;
      }
      let Some(value) = record.value.take() else {
        return true;
      };
      record.value = portable_value(key, value);
      record.value.is_some()
    });
    let mut records = state.save.records.clone();
    if records.merge(packet.records) {
      std::mem::swap(&mut records, &mut state.save.records);
      if let Err(error) = self.persist(&state.save) {
        state.save.records = records;
        return Err(error);
      }
    }
    state.remote_playing.remove(&peer);
    state
      .online
      .insert(peer, (Instant::now(), packet.audible, packet.concurrent));
    if state.save.enabled[4]
      && let Some(playing) = packet.playing
      && playing.seconds.is_finite()
      && playing.seconds >= 0.0
      && let Some(track) = super::portable_track(&playing.track)
    {
      state
        .remote_playing
        .insert(peer, NowPlaying { track, ..playing });
    }
    Ok(())
  }

  pub async fn invite(self: &Arc<Self>) -> Result<(String, Option<String>), String> {
    let endpoint = self.endpoint().await?;
    let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
    let token = Room::random().map_err(|error| error.to_string())?;
    self.state.lock().unwrap().invite = Some((token, Instant::now() + INVITE_LIFETIME));
    let pairing = Pairing {
      addr: endpoint.addr(),
      token,
    };
    let short = transport::publish(endpoint, &pairing).await.ok();
    Ok((pairing.encode(), short))
  }

  pub async fn pair(self: &Arc<Self>, code: &str) -> Result<Option<String>, String> {
    let endpoint = self.endpoint().await?;
    let pairing = transport::lookup(endpoint, code).await?;
    if pairing.addr.id == endpoint.id() {
      return Err("This code belongs to this device".to_string());
    }
    if pairing.addr.relay_urls().next().is_some() {
      let _ = tokio::time::timeout(RELAY_WAIT, endpoint.online()).await;
    }
    let response = transport::exchange(
      endpoint,
      pairing.addr.clone(),
      Request::Pair {
        token: pairing.token.to_hex(),
        name: device_name(),
        addr: endpoint.addr(),
      },
    )
    .await?;
    let Response::Paired { name, profile } = response else {
      return Err("The other device refused the pairing request".into());
    };
    self.add_peer(
      &mut self.state.lock().unwrap(),
      Peer {
        name: clean_name(&name),
        addr: pairing.addr,
      },
    )?;
    Ok(
      profile
        .and_then(|name| portable_value("profile/name", Value::String(name)))
        .and_then(|name| name.as_str().map(str::to_owned)),
    )
  }

  pub async fn sync(self: &Arc<Self>) -> Result<usize, String> {
    let (peers, data) = {
      let state = self.state.lock().unwrap();
      if state.save.peers.is_empty() {
        return Ok(0);
      }
      (
        state.save.peers.clone(),
        serde_json::to_value(state.packet()).map_err(|e| e.to_string())?,
      )
    };
    let endpoint = self.endpoint().await?;
    let replies = iced::futures::future::join_all(peers.into_iter().map(|peer| {
      let request = Request::Sync { data: data.clone() };
      async move {
        let id = peer.addr.id;
        (id, transport::exchange(endpoint, peer.addr, request).await)
      }
    }))
    .await;
    let mut state = self.state.lock().unwrap();
    let mut count = 0;
    for (peer, reply) in replies {
      if !state.save.peers.iter().any(|entry| entry.addr.id == peer) {
        continue;
      }
      match reply {
        Ok(Response::Sync { data }) => {
          self.merge(&mut state, peer, data)?;
          count += 1;
        }
        Err(error) if error == "Sync packet exceeds the size limit" => return Err(error),
        _ => {}
      }
    }
    Ok(count)
  }

  pub fn unlink(&self, id: EndpointId) -> Result<(), String> {
    let mut state = self.state.lock().unwrap();
    let Some(index) = state.save.peers.iter().position(|peer| peer.addr.id == id) else {
      return Ok(());
    };
    let peer = state.save.peers.remove(index);
    if let Err(error) = self.persist(&state.save) {
      state.save.peers.insert(index, peer);
      return Err(error);
    }
    state.remote_playing.remove(&peer.addr.id);
    state.online.remove(&peer.addr.id);
    if state.controller == Some(id) {
      state.controller = None;
      state.incoming.clear();
    }
    Ok(())
  }

  pub fn configure(&self, index: usize, enabled: bool) -> Result<(), String> {
    let mut state = self.state.lock().unwrap();
    let old = state.save.enabled;
    state.save.enabled[index] = enabled;
    if let Err(error) = self.persist(&state.save) {
      state.save.enabled = old;
      return Err(error);
    }
    if index == 4 && !enabled {
      state.controller = None;
      state.incoming.clear();
    }
    Ok(())
  }

  pub fn devices(&self) -> Vec<(EndpointId, String, Option<NowPlaying>)> {
    let state = self.state.lock().unwrap();
    state
      .save
      .peers
      .iter()
      .map(|peer| {
        (
          peer.addr.id,
          peer.name.clone(),
          state
            .remote_playing
            .get(&peer.addr.id)
            .filter(|_| {
              state.save.enabled[4]
                && state
                  .online
                  .get(&peer.addr.id)
                  .is_some_and(|(at, _, _)| at.elapsed() < Duration::from_secs(16))
            })
            .cloned(),
        )
      })
      .collect()
  }

  pub fn enabled(&self) -> [bool; 6] {
    self.state.lock().unwrap().save.enabled
  }

  pub fn concurrent(&self) -> bool {
    self.state.lock().unwrap().save.concurrent
  }

  pub fn set_concurrent(&self, concurrent: bool) -> Result<(), String> {
    let mut state = self.state.lock().unwrap();
    let old = std::mem::replace(&mut state.save.concurrent, concurrent);
    self
      .persist(&state.save)
      .inspect_err(|_| state.save.concurrent = old)
  }

  pub fn is_online(&self, id: EndpointId) -> bool {
    self
      .state
      .lock()
      .unwrap()
      .online
      .get(&id)
      .is_some_and(|(at, _, _)| at.elapsed() < Duration::from_secs(16))
  }

  pub fn controller(&self) -> Option<EndpointId> {
    self.state.lock().unwrap().controller
  }

  pub fn reclaim(&self) {
    let mut state = self.state.lock().unwrap();
    state.controller = None;
    state.incoming.clear();
    state.lan_controller = None;
  }

  pub fn control_name(&self, id: EndpointId) -> Option<String> {
    let state = self.state.lock().unwrap();
    state
      .save
      .peers
      .iter()
      .chain(state.lan_target.iter())
      .find(|peer| peer.addr.id == id)
      .map(|peer| peer.name.clone())
      .or_else(|| {
        state
          .lan_controller
          .as_ref()
          .filter(|(peer, _)| *peer == id)
          .map(|(_, name)| name.clone())
      })
  }

  pub fn offer(&self) -> Option<(EndpointId, String)> {
    let state = self.state.lock().unwrap();
    let offer = state
      .offer
      .as_ref()
      .filter(|offer| offer.expires > Instant::now() && offer.decision.is_none())?;
    Some((offer.peer, offer.name.clone()))
  }

  pub fn answer_offer(&self, id: EndpointId, allow: bool) {
    let mut state = self.state.lock().unwrap();
    if let Some(offer) = state.offer.as_mut().filter(|offer| {
      offer.peer == id && offer.expires > Instant::now() && offer.decision.is_none()
    }) {
      offer.decision = Some(allow);
    }
  }

  pub async fn lan_endpoint(self: &Arc<Self>) -> Result<(EndpointId, u16), String> {
    let endpoint = self.endpoint().await?;
    let port = endpoint
      .bound_sockets()
      .into_iter()
      .find(|socket| socket.is_ipv4())
      .ok_or("No IPv4 playback address")?
      .port();
    Ok((endpoint.id(), port))
  }

  pub fn publish_sound(&self, sound: Sound) {
    self.state.lock().unwrap().sound = Some(sound);
  }

  pub async fn request_lan(
    self: &Arc<Self>,
    nearby: super::lan::Nearby,
    position: Option<NowPlaying>,
  ) -> Result<Response, String> {
    let super::lan::Nearby { peer, token } = nearby;
    let endpoint = self.endpoint().await?;
    let response = transport::exchange(
      endpoint,
      peer.addr.clone(),
      Request::LanOffer {
        name: device_name(),
        token,
        position,
      },
    )
    .await?;
    if !matches!(response, Response::Pending) {
      return Err("The device declined the request.".into());
    }
    let response = tokio::time::timeout(Duration::from_secs(40), async {
      loop {
        tokio::time::sleep(Duration::from_millis(650)).await;
        let response =
          transport::exchange(endpoint, peer.addr.clone(), Request::LanDecision).await?;
        if !matches!(response, Response::Pending) {
          return Ok::<_, String>(response);
        }
      }
    })
    .await
    .map_err(|_| "The request expired.")??;
    if !matches!(response, Response::Controlled { .. }) {
      return Err("The device declined the request.".into());
    }
    self.state.lock().unwrap().lan_target = Some(peer);
    Ok(response)
  }

  pub fn drain_commands(&self) -> Vec<Incoming> {
    self.state.lock().unwrap().incoming.drain(..).collect()
  }

  pub fn publish_playback(
    &self,
    position: Option<NowPlaying>,
    audible: bool,
    allow_control: bool,
  ) -> bool {
    let mut state = self.state.lock().unwrap();
    state.playing = position;
    state.audible = audible;
    state.accepts_control = allow_control;
    if !allow_control
      || (state.controller.is_some() && state.controller_seen.elapsed() >= Duration::from_secs(30))
    {
      state.controller = None;
      state.incoming.clear();
      state.lan_controller = None;
    }
    let id = iroh::SecretKey::from_bytes(&state.save.identity).public();
    audible
      && state.save.enabled[4]
      && !state.save.concurrent
      && state.controller.is_none()
      && state
        .online
        .iter()
        .any(|(peer, (at, playing, concurrent))| {
          *playing && !concurrent && *peer < id && at.elapsed() < Duration::from_secs(16)
        })
  }

  pub async fn control(
    self: &Arc<Self>,
    id: EndpointId,
    command: PlaybackCommand,
  ) -> Result<Response, String> {
    let peer = {
      let state = self.state.lock().unwrap();
      state
        .save
        .peers
        .iter()
        .chain(state.lan_target.iter())
        .find(|peer| peer.addr.id == id)
        .cloned()
        .ok_or("Device is no longer linked")?
    };
    let endpoint = self.endpoint().await?;
    match transport::exchange(endpoint, peer.addr, Request::Control { command }).await? {
      Response::Refused => Err("The device refused playback control.".into()),
      response => Ok(response),
    }
  }

  pub fn invite_is_active(&self) -> bool {
    self
      .state
      .lock()
      .unwrap()
      .invite
      .is_some_and(|(_, expires)| Instant::now() < expires)
  }

  pub fn plays(&self) -> u64 {
    self
      .state
      .lock()
      .unwrap()
      .save
      .records
      .items()
      .filter(|(key, _)| key.starts_with("stats/"))
      .filter_map(|(_, value)| value.as_u64())
      .fold(0, u64::saturating_add)
  }

  pub fn count_play(&self) -> Result<(), String> {
    let mut state = self.state.lock().unwrap();
    if !state.save.enabled[3] {
      return Ok(());
    }
    let identity = iroh::SecretKey::from_bytes(&state.save.identity)
      .public()
      .to_string();
    let key = format!("stats/{identity}");
    let count = state
      .save
      .records
      .items()
      .find(|(id, _)| *id == key)
      .and_then(|(_, value)| value.as_u64())
      .unwrap_or_default();
    let old = state.save.records.clone();
    state
      .save
      .records
      .change(&identity, key, Some(Value::from(count.saturating_add(1))));
    if let Err(error) = self.persist(&state.save) {
      state.save.records = old;
      return Err(error);
    }
    Ok(())
  }

  pub fn reconcile(
    &self,
    mut local: BTreeMap<String, Value>,
    playing: Option<NowPlaying>,
  ) -> Result<BTreeMap<String, Value>, String> {
    let mut state = self.state.lock().unwrap();
    state.playing = playing;
    let enabled = state.save.enabled;
    local.retain(|key, _| allowed(&enabled, key));
    let identity = iroh::SecretKey::from_bytes(&state.save.identity)
      .public()
      .to_string();
    let old_records = state.save.records.clone();
    let old = state.save.baseline.clone();
    for (key, value) in &local {
      if old.get(key) != Some(value) {
        state
          .save
          .records
          .change(&identity, key.clone(), Some(value.clone()));
      }
    }
    for key in old.keys() {
      if allowed(&enabled, key) && !key.starts_with("stats/") && !local.contains_key(key) {
        state.save.records.change(&identity, key.clone(), None);
      }
    }
    let merged: BTreeMap<_, _> = state
      .save
      .records
      .items()
      .filter(|(key, _)| allowed(&enabled, key))
      .map(|(key, value)| (key.to_owned(), value.clone()))
      .collect();
    state.save.baseline.retain(|key, _| !allowed(&enabled, key));
    state.save.baseline.extend(merged.clone());
    if (state.save.records != old_records || state.save.baseline != old)
      && let Err(error) = self.persist(&state.save)
    {
      state.save.records = old_records;
      state.save.baseline = old;
      return Err(error);
    }
    Ok(merged)
  }
}

pub(super) fn shared_sound(sound: Sound) -> Sound {
  Sound {
    volume: 1.0,
    ..sound
  }
  .clamped()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use iroh::endpoint::presets;

  async fn attach(service: &Arc<Service>) -> Endpoint {
    let identity = service.state.lock().unwrap().save.identity;
    let endpoint = Endpoint::builder(presets::Minimal)
      .secret_key(iroh::SecretKey::from_bytes(&identity))
      .clear_ip_transports()
      .bind_addr("127.0.0.1:0")
      .unwrap()
      .alpns(vec![b"corrode-music/device-sync/1".to_vec()])
      .bind()
      .await
      .unwrap();
    service.endpoint.set(endpoint.clone()).unwrap();
    tokio::spawn(Service::listen(Arc::downgrade(service), endpoint.clone()));
    endpoint
  }

  #[tokio::test]
  async fn a_lan_guest_needs_consent_and_cannot_sync_the_library() {
    let root = TempDir::new("lan-playback-consent");
    let host = Service::open(root.join("host.json")).unwrap();
    let guest = Service::open(root.join("guest.json")).unwrap();
    let host_endpoint = attach(&host).await;
    let guest_endpoint = attach(&guest).await;
    let guest_id = guest_endpoint.id();
    let exchange = |request| transport::exchange(&guest_endpoint, host_endpoint.addr(), request);
    let offer = |token| Request::LanOffer {
      name: "Guest".into(),
      token,
      position: None,
    };
    assert!(matches!(
      host.receive(
        guest_id,
        offer(crate::device_sync::lan::instance().into()),
        false
      ),
      Response::Refused
    ));
    assert!(matches!(
      exchange(offer("invalid".into())).await.unwrap(),
      Response::Refused
    ));
    assert!(matches!(
      exchange(offer(crate::device_sync::lan::instance().into()))
        .await
        .unwrap(),
      Response::Pending
    ));
    assert!(matches!(
      exchange(Request::LanDecision).await.unwrap(),
      Response::Pending
    ));
    assert_eq!(host.offer(), Some((guest_id, "Guest".into())));
    assert!(matches!(
      exchange(Request::Control {
        command: PlaybackCommand::Status
      })
      .await
      .unwrap(),
      Response::Refused
    ));
    host.answer_offer(guest_id, true);
    assert!(matches!(
      host.receive(guest_id, Request::LanDecision, false),
      Response::Refused
    ));
    assert!(matches!(
      exchange(Request::LanDecision).await.unwrap(),
      Response::Controlled { .. }
    ));
    assert!(matches!(
      exchange(Request::Sync {
        data: json_packet()
      })
      .await
      .unwrap(),
      Response::Refused
    ));
    assert!(host.devices().is_empty());
    assert!(matches!(
      exchange(Request::Control {
        command: PlaybackCommand::Input(PlaybackInput::Sound(Sound {
          pitch: 3.0,
          ..Default::default()
        }))
      })
      .await
      .unwrap(),
      Response::Controlled { .. }
    ));
    assert!(
      matches!(host.drain_commands().as_slice(), [Incoming::Input(PlaybackInput::Sound(sound))] if sound.pitch == 3.0)
    );
    host.reclaim();
    assert!(matches!(
      exchange(Request::Control {
        command: PlaybackCommand::Input(PlaybackInput::Toggle)
      })
      .await
      .unwrap(),
      Response::Refused
    ));
    host_endpoint.close().await;
    guest_endpoint.close().await;
  }

  #[tokio::test]
  async fn paired_devices_catch_up_and_reject_sync_after_unlinking() {
    let root = TempDir::new("device-sync-service");
    let a_path = root.join("a").join("state.json");
    let a = Service::open(a_path.clone()).unwrap();
    let b = Service::open(root.join("b").join("state.json")).unwrap();
    let endpoint_a = attach(&a).await;
    let endpoint_b = attach(&b).await;
    let token = Room::random().unwrap();
    a.state.lock().unwrap().invite = Some((token, Instant::now() + INVITE_LIFETIME));
    let code = Pairing {
      addr: endpoint_a.addr(),
      token,
    }
    .encode();
    let request = Request::Sync {
      data: json_packet(),
    };
    a.reconcile(
      BTreeMap::from([("profile/name".into(), Value::from("Alice"))]),
      None,
    )
    .unwrap();
    assert!(matches!(
      transport::exchange(&endpoint_b, endpoint_a.addr(), request.clone())
        .await
        .unwrap(),
      Response::Refused
    ));
    assert!(matches!(
      transport::exchange(
        &endpoint_b,
        endpoint_a.addr(),
        Request::Control {
          command: PlaybackCommand::Status,
        },
      )
      .await
      .unwrap(),
      Response::Refused
    ));
    assert_eq!(b.pair(&code).await.unwrap().as_deref(), Some("Alice"));
    assert_eq!(a.devices().len(), 1);
    assert_eq!(Service::open(a_path).unwrap().devices().len(), 1);
    let key = "favorite/youtube:dQw4w9WgXcQ".to_string();
    let track = Track {
      id: Some("dQw4w9WgXcQ".into()),
      platform: Some("youtube".into()),
      ..Default::default()
    };
    let value = serde_json::to_value(&track).unwrap();
    a.reconcile(
      BTreeMap::from([
        (key.clone(), value.clone()),
        ("profile/name".into(), Value::from("Alice")),
      ]),
      Some(NowPlaying {
        track,
        seconds: 37.5,
      }),
    )
    .unwrap();
    a.count_play().unwrap();
    a.count_play().unwrap();
    b.configure(3, false).unwrap();
    b.sync().await.unwrap();
    assert_eq!(
      b.reconcile(BTreeMap::new(), None).unwrap().get(&key),
      Some(&value)
    );
    assert_eq!(b.devices()[0].2.as_ref().unwrap().seconds, 37.5);
    assert_eq!(b.plays(), 0);
    let position = b.devices()[0].2.clone().unwrap();
    assert!(matches!(
      b.control(endpoint_a.id(), PlaybackCommand::Start(position.clone()))
        .await,
      Ok(Response::Controlled { .. })
    ));
    assert!(matches!(a.drain_commands().as_slice(), [Incoming::Start(at)] if at == &position));
    assert_eq!(a.controller(), Some(endpoint_b.id()));
    assert!(matches!(
      a.receive(
        endpoint_b.id(),
        Request::Control {
          command: PlaybackCommand::Update {
            track: Some(position.clone()),
            sound: Some(Sound {
              pitch: 2.0,
              ..Default::default()
            })
          }
        },
        false
      ),
      Response::ControlState {
        state: Some(RemoteControl { sound: None, .. })
      }
    ));
    assert!(matches!(a.drain_commands().as_slice(),
      [Incoming::Input(PlaybackInput::Track(track)), Incoming::Input(PlaybackInput::Sound(sound))]
      if track == &position && sound.pitch == 2.0));
    assert!(matches!(
      b.control(
        endpoint_a.id(),
        PlaybackCommand::Input(PlaybackInput::Seek(19.0))
      )
      .await,
      Ok(Response::Controlled { .. })
    ));
    assert!(
      matches!(a.drain_commands().as_slice(), [Incoming::Input(PlaybackInput::Seek(seconds))] if *seconds == 19.0)
    );
    a.reclaim();
    assert!(matches!(
      b.control(endpoint_a.id(), PlaybackCommand::Status).await,
      Ok(Response::ControlState { state: None })
    ));
    b.control(endpoint_a.id(), PlaybackCommand::Start(position))
      .await
      .unwrap();
    assert!(matches!(
      b.control(endpoint_a.id(), PlaybackCommand::Stop).await,
      Ok(Response::Controlled { position: Some(_) })
    ));
    assert!(matches!(a.drain_commands().as_slice(), [Incoming::Stop]));
    a.publish_playback(None, true, true);
    b.publish_playback(None, true, true);
    b.sync().await.unwrap();
    assert_eq!(
      a.publish_playback(None, true, true),
      endpoint_a.id() > endpoint_b.id()
    );
    assert_eq!(
      b.publish_playback(None, true, true),
      endpoint_b.id() > endpoint_a.id()
    );
    b.set_concurrent(true).unwrap();
    b.sync().await.unwrap();
    assert!(!a.publish_playback(None, true, true));
    assert!(!b.publish_playback(None, true, true));
    assert!(
      Service::open(root.join("b").join("state.json"))
        .unwrap()
        .concurrent()
    );
    b.configure(3, true).unwrap();
    b.sync().await.unwrap();
    assert_eq!(b.plays(), 2);
    a.reconcile(BTreeMap::new(), None).unwrap();
    b.sync().await.unwrap();
    assert!(
      !b.reconcile(BTreeMap::from([(key.clone(), value)]), None)
        .unwrap()
        .contains_key(&key)
    );
    a.unlink(endpoint_b.id()).unwrap();
    assert!(matches!(
      transport::exchange(&endpoint_b, endpoint_a.addr(), request)
        .await
        .unwrap(),
      Response::Refused
    ));
    endpoint_a.close().await;
    endpoint_b.close().await;
  }

  fn json_packet() -> Value {
    serde_json::to_value(Packet::default()).unwrap()
  }
}

impl State {
  fn control_state(&self, peer: EndpointId, include_sound: bool) -> Response {
    Response::ControlState {
      state: (self.controller == Some(peer)).then(|| RemoteControl {
        position: self.playing.clone(),
        playing: self.audible,
        sound: self.sound.filter(|_| include_sound),
      }),
    }
  }

  fn packet(&self) -> Packet {
    let mut records = self.save.records.clone();
    records.retain(|key| allowed(&self.save.enabled, key));
    Packet {
      records,
      playing: self.playing.clone().filter(|_| self.save.enabled[4]),
      audible: self.audible && self.save.enabled[4],
      concurrent: self.save.concurrent,
    }
  }
}

fn allowed(enabled: &[bool; 6], key: &str) -> bool {
  match key.split_once('/') {
    Some(("playlist", _)) => enabled[0],
    Some(("favorite", _)) => enabled[1],
    Some(("history", _)) => enabled[2],
    Some(("stats", _)) => enabled[3],
    Some(("theme", _)) => enabled[5],
    Some(("profile", "name")) => true,
    _ => false,
  }
}

fn portable_value(key: &str, value: Value) -> Option<Value> {
  let (category, id) = key.split_once('/')?;
  match category {
    "playlist" => {
      let playlist: crate::user_data::Playlist = serde_json::from_value(value).ok()?;
      if playlist.id.as_deref() != Some(id) {
        return None;
      }
      serde_json::to_value(super::portable_playlist(&playlist)).ok()
    }
    "favorite" | "history" => {
      let track: Track = serde_json::from_value(value).ok()?;
      let track = super::portable_track(&track)?;
      let canonical = track.canonical_id("youtube");
      let expected = if category == "history" {
        format!("{canonical}/{}", track.played_at.unwrap_or_default())
      } else {
        canonical
      };
      (expected == id)
        .then(|| serde_json::to_value(track).ok())
        .flatten()
    }
    "stats" => value.as_u64().map(Value::from),
    "profile" if id == "name" => {
      let name: String = value
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
      Some(Value::String(name.trim().to_owned()))
    }
    "theme" if id == "appearance" => {
      let theme = serde_json::from_value::<super::ThemePreferences>(value).ok()?;
      if !theme.valid() {
        return None;
      }
      serde_json::to_value(theme).ok()
    }
    _ => None,
  }
}

fn clean_name(name: &str) -> String {
  let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
  if name.trim().is_empty() {
    "Device".into()
  } else {
    name
  }
}

pub(super) fn device_name() -> String {
  std::env::var("COMPUTERNAME")
    .or_else(|_| std::env::var("HOSTNAME"))
    .map_or_else(|_| "Corrode music device".into(), |name| clean_name(&name))
}

fn valid_position(position: NowPlaying) -> Option<NowPlaying> {
  if !position.seconds.is_finite() || !(0.0..=604_800.0).contains(&position.seconds) {
    return None;
  }
  Some(NowPlaying {
    track: super::portable_track(&position.track)?,
    ..position
  })
}
