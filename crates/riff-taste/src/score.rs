//! The note of a known song: its signals, each times its weight.

use crate::card::{Artist, Card, Common, HALF, Habit, lift};
use crate::facts::Usage;
use crate::learn::{Model, PACES, Rival};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, Serializer};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
  Plays30,
  Plays180,
  Burst3,
  Regular,
  JustHeard,
  Heard3,
  Heard12,
  Due,
  Once,
  Liked,
  Skipped,
  Hour,
  Week,
  Device,
  ArtistBurst,
  WorldDevice,
  WorldHour,
  SameWorld,
  SameArtist,
  SessionArtist,
  Follows,
  Together,
}

pub(crate) const SIGNALS: usize = 22;

/// Each signal, its name on disk, and the weights it starts from at home and after a song.
const TABLE: [(Signal, &str, f64, f64); SIGNALS] = [
  (Signal::Plays30, "plays_30d", 1.6, 1.4),
  (Signal::Plays180, "plays_180d", 0.4, 0.65),
  (Signal::Burst3, "burst_3d", 0.6, 0.0),
  (Signal::Regular, "regular", 1.6, 1.25),
  (Signal::JustHeard, "just_heard", 0.9, 0.2),
  (Signal::Heard3, "heard_3d_ago", 1.0, 0.7),
  (Signal::Heard12, "heard_12d_ago", -0.1, -0.1),
  (Signal::Due, "due", 0.4, 0.6),
  (Signal::Once, "once", -0.3, -0.1),
  (Signal::Liked, "liked", 0.4, 0.4),
  (Signal::Skipped, "skipped", 3.0, 3.0),
  (Signal::Hour, "hour", 1.5, 1.5),
  (Signal::Week, "week", 0.6, 0.4),
  (Signal::Device, "device", 1.0, 1.0),
  (Signal::ArtistBurst, "artist_burst", 0.4, 0.45),
  (Signal::WorldDevice, "world_device", 1.0, 1.0),
  (Signal::WorldHour, "world_hour", 0.2, 0.3),
  (Signal::SameWorld, "same_world", 0.0, 1.5),
  (Signal::SameArtist, "same_artist", 0.0, 1.0),
  (Signal::SessionArtist, "session_artist", 0.0, 0.5),
  (Signal::Follows, "follows", 0.0, 0.8),
  (Signal::Together, "together", 0.0, 0.5),
];

const USAGES: [(Usage, &str); 2] = [(Usage::Home, "home"), (Usage::Next, "next")];

impl Signal {
  pub const ALL: [Self; SIGNALS] = {
    let mut all = [Self::Plays30; SIGNALS];
    let mut i = 0;
    while i < SIGNALS {
      all[i] = TABLE[i].0;
      i += 1;
    }
    all
  };

  /// Its name on disk, which never changes.
  #[must_use]
  pub const fn name(self) -> &'static str {
    TABLE[self as usize].1
  }
}

/// Latest date read from a file: the year 3000.
const MAX_MS: f64 = 32_503_680_000_000.0;
/// Above what the losses and the spreads can reach.
const MAX_LOSS: f64 = 1e4;
const MAX_SPREAD: f64 = 1e9;

/// What is learned: for each usage, one model that moves slowly and one that moves fast, the one that errs less
/// serving. Weights stay between -5 and 5. Read by name: an unknown one is ignored, and a missing or unreadable
/// value keeps its start.
#[derive(Debug, Clone, PartialEq)]
pub struct Weights {
  /// By usage, then as [`PACES`].
  models: [[Model; 2]; 2],
  /// When the last choice learned was made, in milliseconds since 1970; 0 before the first one.
  pub learned: i64,
}

impl Default for Weights {
  fn default() -> Self {
    Self {
      models: USAGES.map(|(usage, _)| PACES.each_ref().map(|pace| Model::new(start(usage), pace))),
      learned: 0,
    }
  }
}

fn start(usage: Usage) -> [f64; SIGNALS] {
  TABLE.map(|(_, _, home, next)| match usage {
    Usage::Home => home,
    Usage::Next => next,
  })
}

impl Weights {
  const fn serving(&self, usage: Usage) -> &Model {
    let [steady, quick] = &self.models[usage as usize];
    if quick.loss < steady.loss {
      quick
    } else {
      steady
    }
  }

  #[must_use]
  pub const fn get(&self, signal: Signal, usage: Usage) -> f64 {
    self.serving(usage).weights[signal as usize]
  }

  pub(crate) fn score(&self, signals: &[f64; SIGNALS], usage: Usage) -> f64 {
    self.serving(usage).score(signals)
  }

  /// Both models learn from the same choice.
  pub(crate) fn learn(&mut self, usage: Usage, chosen: &[f64; SIGNALS], rivals: &[Rival]) {
    for (model, pace) in self.models[usage as usize].iter_mut().zip(&PACES) {
      model.learn(pace, chosen, rivals);
    }
  }
}

fn by_name(values: &[f64; SIGNALS]) -> BTreeMap<&'static str, f64> {
  let named = Signal::ALL.into_iter().zip(values);
  named.map(|(signal, v)| (signal.name(), *v)).collect()
}

/// `home` and `next` hold the weights of the steady model, as before there were two. The rest is under the name of
/// each pace.
impl Serialize for Weights {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(serde::Serialize)]
    struct Learned {
      loss: f64,
      spread: BTreeMap<&'static str, f64>,
      #[serde(skip_serializing_if = "Option::is_none")]
      weights: Option<BTreeMap<&'static str, f64>>,
    }
    let mut file = serializer.serialize_map(Some(USAGES.len() + PACES.len() + 1))?;
    for (usage, name) in USAGES {
      file.serialize_entry(name, &by_name(&self.models[usage as usize][0].weights))?;
    }
    for (i, pace) in PACES.iter().enumerate() {
      let learned: BTreeMap<&str, Learned> = USAGES
        .iter()
        .map(|&(usage, name)| {
          let model = &self.models[usage as usize][i];
          let learned = Learned {
            loss: model.loss,
            spread: by_name(&model.spread),
            weights: (i > 0).then(|| by_name(&model.weights)),
          };
          (name, learned)
        })
        .collect();
      file.serialize_entry(pace.name, &learned)?;
    }
    file.serialize_entry("learned", &self.learned)?;
    file.end()
  }
}

/// Whatever a damaged file may hold.
enum Node {
  Number(f64),
  Map(Vec<(String, Node)>),
  Other,
}

impl Node {
  /// The last value under this name.
  fn entry(&self, name: &str) -> Option<&Self> {
    match self {
      Self::Map(entries) => entries.iter().rev().find(|e| e.0 == name).map(|e| &e.1),
      _ => None,
    }
  }

  fn number(&self) -> Option<f64> {
    match self {
      Self::Number(value) if value.is_finite() => Some(*value),
      _ => None,
    }
  }

  /// The weights of a block, those it does not tell as they were.
  fn weights(&self, weights: &mut [f64; SIGNALS]) {
    for (signal, weight) in Signal::ALL.into_iter().zip(weights) {
      if let Some(value) = self.entry(signal.name()).and_then(Self::number) {
        *weight = value.clamp(-5.0, 5.0);
      }
    }
  }
}

struct Reader;

impl<'de> Visitor<'de> for Reader {
  type Value = Node;

  fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("weights")
  }

  fn visit_f64<E>(self, v: f64) -> Result<Node, E> {
    Ok(Node::Number(v))
  }

  fn visit_i64<E>(self, v: i64) -> Result<Node, E> {
    Ok(Node::Number(v as f64))
  }

  fn visit_u64<E>(self, v: u64) -> Result<Node, E> {
    Ok(Node::Number(v as f64))
  }

  fn visit_bool<E>(self, _: bool) -> Result<Node, E> {
    Ok(Node::Other)
  }

  fn visit_str<E>(self, _: &str) -> Result<Node, E> {
    Ok(Node::Other)
  }

  fn visit_unit<E>(self) -> Result<Node, E> {
    Ok(Node::Other)
  }

  fn visit_none<E>(self) -> Result<Node, E> {
    Ok(Node::Other)
  }

  fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
    deserializer.deserialize_any(self)
  }

  fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    Ok(Node::Other)
  }

  fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
    let mut entries = Vec::new();
    while let Some(entry) = map.next_entry::<String, Node>()? {
      entries.push(entry);
    }
    Ok(Node::Map(entries))
  }
}

impl<'de> Deserialize<'de> for Node {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    deserializer.deserialize_any(Reader)
  }
}

impl<'de> Deserialize<'de> for Weights {
  fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let mut read = Self::default();
    let file = Node::deserialize(deserializer)?;
    for (usage, name) in USAGES {
      for (model, pace) in read.models[usage as usize].iter_mut().zip(&PACES) {
        if let Some(block) = file.entry(name) {
          block.weights(&mut model.weights);
        }
        let Some(learned) = file.entry(pace.name).and_then(|p| p.entry(name)) else {
          continue;
        };
        if let Some(block @ Node::Map(_)) = learned.entry("weights") {
          model.weights = start(usage);
          block.weights(&mut model.weights);
        }
        for (signal, spread) in Signal::ALL.into_iter().zip(&mut model.spread) {
          let value = learned.entry("spread").and_then(|s| s.entry(signal.name()));
          // Never far under its base, which only a damaged file can tell.
          let told = value.and_then(Node::number);
          if let Some(value) = told.filter(|v| (pace.base / 2.0..=MAX_SPREAD).contains(v)) {
            *spread = value;
          }
        }
        let loss = learned.entry("loss").and_then(Node::number);
        model.loss = loss.filter(|v| (0.0..=MAX_LOSS).contains(v)).unwrap_or(0.0);
      }
    }
    let learned = file.entry("learned").and_then(Node::number);
    read.learned = learned
      .filter(|v| (0.0..=MAX_MS).contains(v))
      .map_or(0, |v| v as i64);
    Ok(read)
  }
}

/// The moment of a question, in the units of the cards.
pub(crate) struct At {
  /// Hours since the origin of the engine.
  pub t: f64,
  pub decay: [f64; 3],
  /// Day of the listener, which turns in the middle of their quiet hours.
  pub day: i64,
  cases: [u8; 3],
  usual: [f64; 3],
}

impl At {
  pub fn new(t: f64, day: i64, hour: u8, rest: bool, common: &Common) -> Self {
    let cases = [hour, u8::from(rest), 0];
    Self {
      t,
      decay: HALF.map(|half| (-t / half).exp2()),
      day,
      cases,
      usual: Habit::ALL.map(|habit| common.usual(habit, cases[habit as usize], t)),
    }
  }

  /// Hour on the clock of the listener.
  pub const fn hour(&self) -> u8 {
    self.cases[Habit::Hour as usize]
  }
}

/// What followed the current song in the past, by group: the value of the songs that came next, and among the ten
/// that came after, with their sums.
#[derive(Default)]
pub(crate) struct Links {
  pub next: BTreeMap<u32, f64>,
  pub around: BTreeMap<u32, f64>,
  pub next_total: f64,
  pub around_total: f64,
}

/// What the session says of a song.
pub(crate) struct Session<'a> {
  pub links: &'a Links,
  /// Share of this song in all listens.
  pub share: f64,
  pub same_artist: bool,
  pub artist_heard: bool,
}

pub(crate) struct Subject<'a> {
  pub group: u32,
  pub card: &'a Card,
  pub artist: Artist,
  pub liked: bool,
  pub session: Option<Session<'a>>,
  /// Shares of its world.
  pub world: [f64; 3],
}

pub(crate) fn signals(song: &Subject, at: &At, common: &Common) -> [f64; SIGNALS] {
  use Signal as S;
  let mut x = [0.0; SIGNALS];
  let mut set = |signal: S, value: f64| x[signal as usize] = value;
  let card = song.card;
  let [c3, c30, c180] = std::array::from_fn(|i| card.plays(i, at.decay[i]));
  let base = (0.15 + c30).ln();
  set(S::Plays30, base);
  set(S::Plays180, (0.15 + c180).ln() - base);
  set(S::Burst3, ((0.15 + 8.0 * c3).ln() - base).clamp(-2.0, 2.0));
  if card.listens > 0 {
    let days = at.day.saturating_sub(card.day).max(0);
    if days < 14 {
      let window = card.seen & ((1 << (14 - days)) - 1);
      set(S::Regular, f64::from(window.count_ones()) / 14.0);
    }
    let since = (at.t - card.last).max(0.0);
    // e^(-h/288), whose powers give the two shorter ones.
    let slow = (-since / 288.0).exp();
    let fourth = slow * slow * slow * slow;
    set(S::Heard12, slow);
    set(S::Heard3, fourth);
    set(S::JustHeard, fourth.powi(6));
    set(S::Due, 1.0 - (-since / card.gap_ln.exp()).exp());
    set(S::Once, f64::from(u8::from(card.listens == 1)));
  }
  set(S::Liked, f64::from(u8::from(song.liked)));
  if card.skips > 0.0 {
    let skips = card.skips * at.decay[1];
    set(S::Skipped, ((c30 + 1.0) / (c30 + skips + 1.0)).ln());
  }
  for (habit, signal) in Habit::ALL.into_iter().zip([S::Hour, S::Week, S::Device]) {
    let proof = f64::from(card.habit[habit as usize]);
    if proof > 0.0 {
      let (near, all) = card.around(habit, at.cases[habit as usize], at.t, common);
      set(signal, proof * lift(near, all, at.usual[habit as usize]));
    }
  }
  let burst = song.artist.burst * at.decay[0];
  let month = song.artist.month * at.decay[1];
  set(
    S::ArtistBurst,
    ((0.5 + 8.0 * burst) / (0.5 + month)).ln().clamp(-2.0, 2.0),
  );
  set(S::WorldDevice, song.world[0]);
  set(S::WorldHour, song.world[1]);
  set(S::SameWorld, song.world[2]);
  if let Some(session) = &song.session {
    set(S::SameArtist, f64::from(u8::from(session.same_artist)));
    set(S::SessionArtist, f64::from(u8::from(session.artist_heard)));
    let links = session.links;
    let after = |counts: &BTreeMap<u32, f64>, total: f64, smoothing: f64| {
      let count = counts.get(&song.group).copied().unwrap_or(0.0);
      let q = session.share;
      ((count + smoothing * q) / ((total + smoothing) * q))
        .ln()
        .max(-0.5)
    };
    set(S::Follows, after(&links.next, links.next_total, 3.0));
    set(S::Together, after(&links.around, links.around_total, 10.0));
  }
  x
}
