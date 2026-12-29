//! What the listener turned away among the songs Riff proposes, kept in `taste.json` for thirty days.

use crate::app::{App, Effect};
use crate::listen_log::MAX_KEY;
use riff_taste::SongId;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const DAYS: i64 = 30;
/// Songs kept at most, the last ones said.
const MAX_SONGS: usize = 2_000;

/// A part of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
  Morning,
  Afternoon,
  Evening,
  Night,
}

impl Slot {
  #[must_use]
  pub const fn of(hour: u8) -> Self {
    match hour {
      5..=11 => Self::Morning,
      12..=17 => Self::Afternoon,
      18..=22 => Self::Evening,
      _ => Self::Night,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
  /// Not proposed in this part of the day.
  NotNow(Slot),
  /// Not proposed at all, nor the songs never heard that are listed beside it.
  Less,
}

impl Refusal {
  const ALL: [Self; 5] = [
    Self::NotNow(Slot::Morning),
    Self::NotNow(Slot::Afternoon),
    Self::NotNow(Slot::Evening),
    Self::NotNow(Slot::Night),
    Self::Less,
  ];

  const fn place(self) -> usize {
    match self {
      Self::NotNow(slot) => slot as usize,
      Self::Less => 4,
    }
  }
}

/// The day each refusal of a song was said: one per part of the day, then "less like this".
type Said = [Option<i64>; 5];

fn holds(day: Option<i64>, today: i64) -> bool {
  day.is_some_and(|day| (0..DAYS).contains(&today.saturating_sub(day)))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refusals(HashMap<SongId, Said>);

impl Refusals {
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }

  fn say(&mut self, id: &SongId, refusal: Refusal, today: i64) {
    self.trim(today);
    self.0.entry(id.clone()).or_default()[refusal.place()] = Some(today);
  }

  fn take_back(&mut self, id: &SongId, refusal: Refusal) {
    if let Some(said) = self.0.get_mut(id) {
      said[refusal.place()] = None;
      if said.iter().all(Option::is_none) {
        self.0.remove(id);
      }
    }
  }

  /// Drops what no longer holds, a clock set back or not, then the oldest songs past the limit.
  fn trim(&mut self, today: i64) {
    let kept = |day: i64| day.abs_diff(today) < DAYS as u64;
    self.0.retain(|_, said| {
      for day in said.iter_mut() {
        *day = day.filter(|&day| kept(day));
      }
      said.iter().any(Option::is_some)
    });
    let over = (self.0.len() + 1).saturating_sub(MAX_SONGS);
    if over > 0 {
      let latest = |said: &Said| said.iter().flatten().max().copied();
      let said = self.0.iter();
      let mut songs: Vec<_> = said.map(|(id, said)| (latest(said), id.clone())).collect();
      songs.sort_unstable();
      for (_, id) in songs.into_iter().take(over) {
        self.0.remove(&id);
      }
    }
  }

  /// Whether this song is not to be proposed in this part of the day.
  #[must_use]
  pub fn hold(&self, id: &SongId, slot: Slot, today: i64) -> bool {
    self.0.get(id).is_some_and(|said| {
      let places = [Refusal::NotNow(slot).place(), Refusal::Less.place()];
      places.iter().any(|&place| holds(said[place], today))
    })
  }

  /// The songs not to be proposed in this part of the day.
  pub fn held(&self, slot: Slot, today: i64) -> impl Iterator<Item = &SongId> {
    let ids = self.0.keys();
    ids.filter(move |id| self.hold(id, slot, today))
  }

  /// The songs whose neighbours are not to be proposed either.
  pub fn less(&self, today: i64) -> impl Iterator<Item = &SongId> {
    let place = Refusal::Less.place();
    let said = self.0.iter();
    said.filter_map(move |(id, said)| holds(said[place], today).then_some(id))
  }

  /// Each song turned away with what still holds, the last said first.
  fn said(&self, today: i64) -> Vec<(SongId, Vec<Refusal>)> {
    let songs = self.0.iter().filter_map(|(id, said)| {
      let hold = |refusal: &Refusal| holds(said[refusal.place()], today);
      let holding: Vec<_> = Refusal::ALL.into_iter().filter(hold).collect();
      let latest = said.iter().flatten().max().copied()?;
      (!holding.is_empty()).then_some((latest, id, holding))
    });
    let mut songs: Vec<_> = songs.collect();
    songs.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let each = songs.into_iter();
    each.map(|(_, id, said)| (id.clone(), said)).collect()
  }

  /// What was said before the file was read goes over what it holds.
  pub(crate) fn join(&mut self, later: Self) {
    for (id, said) in later.0 {
      let held = self.0.entry(id).or_default();
      for (day, later) in held.iter_mut().zip(said) {
        *day = later.or(*day);
      }
    }
  }

  pub(crate) fn to_json(&self) -> Value {
    let said = self.0.iter();
    said
      .map(|(id, said)| (id.as_str().to_string(), json!(said)))
      .collect::<Map<_, _>>()
      .into()
  }

  /// What is unreadable is left out, the rest stays.
  pub(crate) fn from_json(value: Option<&Value>) -> Self {
    let songs = value.and_then(Value::as_object).into_iter().flatten();
    let mut refusals = Self(
      songs
        .filter(|(id, _)| !id.is_empty() && id.chars().count() <= MAX_KEY)
        .map(|(id, said)| {
          let day = |place: usize| said.get(place).and_then(Value::as_i64);
          (SongId::new(id), std::array::from_fn(day))
        })
        .filter(|(_, said): &(_, Said)| said.iter().any(Option::is_some))
        .collect(),
    );
    let days = refusals.0.values().flatten().flatten();
    if let Some(latest) = days.max().copied() {
      refusals.trim(latest);
    }
    refusals
  }
}

impl App {
  /// The listener turns a proposed song away. The rows already on the screen are the caller's. `None`: written later,
  /// or the recommendations are off.
  pub fn taste_refuse(&mut self, id: &SongId, refusal: Refusal) -> Option<Effect> {
    if !self.settings.home_wave {
      return None;
    }
    let today = self.taste_today();
    self.taste.refused.say(id, refusal, today);
    self.taste_decided()
  }

  /// Undoes [`App::taste_refuse`].
  pub fn taste_forgive(&mut self, id: &SongId, refusal: Refusal) -> Option<Effect> {
    if !self.settings.home_wave {
      return None;
    }
    self.taste.refused.take_back(id, refusal);
    self.taste_decided()
  }

  /// Every refusal of this song is taken back.
  pub(crate) fn taste_forget_refusals(&mut self, id: &SongId) -> Option<Effect> {
    if !self.settings.home_wave {
      return None;
    }
    self.taste.refused.0.remove(id);
    self.taste_decided()
  }

  /// The songs turned away, the last said first.
  pub(crate) fn taste_refusals(&self) -> Vec<(SongId, Vec<Refusal>)> {
    self.taste.refused.said(self.taste_today())
  }

  /// The part of the day it is.
  #[must_use]
  pub fn slot(&self) -> Slot {
    Slot::of(self.clock.moment().hour())
  }

  /// Whether the listener turned this song away for now.
  #[must_use]
  pub fn taste_refuses(&self, id: &SongId) -> bool {
    let refused = &self.taste.refused;
    refused.hold(id, self.slot(), self.taste_today())
  }
}

#[cfg(test)]
#[path = "refusals_tests.rs"]
mod tests;
