//! Smart playlists in the application: when they are filled again, their editor and their conversion.

use crate::app::{App, Effect};
use crate::listen_stats::ListenStats;
use crate::rules::{
  self, Condition, Kind, MAX_CONDITIONS, MAX_LIMIT, MAX_TEXT, Reserve, ReservePrint, RuleSort,
  Rules, Takes,
};
use crate::ui::{ListId, Modal};
use crate::undo::Undo;
use crate::user_data::Playlist;
use riff_core::util::now_millis;
use serde_json::Value;

/// One line of the editor.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleRow {
  Known {
    kind: Kind,
    value: String,
  },
  /// Written by a newer version: shown greyed, kept unless removed.
  Newer(Value),
}

/// Ready-made rules offered for a new smart playlist, in the order of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
  RecentlyAdded,
  RarelyPlayed,
  Forgotten,
  MostPlayed,
}

impl Preset {
  pub const ALL: [Self; 4] = [
    Self::RecentlyAdded,
    Self::RarelyPlayed,
    Self::Forgotten,
    Self::MostPlayed,
  ];

  /// Its button, and the name of the playlist.
  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::RecentlyAdded => "Recently added",
      Self::RarelyPlayed => "Liked but rarely played",
      Self::Forgotten => "Not played for 6 months",
      Self::MostPlayed => "Most played",
    }
  }

  fn rules(self) -> Rules {
    let (conditions, sort, limit) = match self {
      Self::RecentlyAdded => (
        vec![Condition::Number(Kind::AddedWithin, 30)],
        RuleSort::AddedDesc,
        None,
      ),
      Self::RarelyPlayed => (
        vec![
          Condition::Flag(Kind::Liked),
          Condition::Number(Kind::PlayedFewerThan, 3),
        ],
        RuleSort::LongestUnplayed,
        None,
      ),
      // Heard at least once: a track added yesterday is not a forgotten one.
      Self::Forgotten => (
        vec![
          Condition::Number(Kind::NotPlayedWithin, 180),
          Condition::Number(Kind::PlayedMoreThan, 0),
        ],
        RuleSort::MostPlayed,
        None,
      ),
      Self::MostPlayed => (
        vec![Condition::Number(Kind::PlayedMoreThan, 0)],
        RuleSort::MostPlayed,
        Some(50),
      ),
    };
    Rules {
      conditions,
      sort,
      limit,
      ..Rules::default()
    }
  }
}

/// Content of the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct RulesDraft {
  /// Playlist edited; `None`: a new one.
  pub id: Option<String>,
  pub name: String,
  pub rows: Vec<RuleRow>,
  /// Digits typed; empty: no limit.
  pub limit: String,
  /// Match, order and keys of a newer version: the conditions and the limit are the lines and the field above.
  pub rules: Rules,
  /// Tracks the filled lines pick now.
  pub matches: usize,
}

impl RuleRow {
  fn of(condition: &Condition) -> Self {
    let (kind, value) = match condition {
      Condition::Flag(kind) => (*kind, String::new()),
      Condition::Text(kind, text) => (*kind, text.clone()),
      Condition::Number(kind, number) => (*kind, number.to_string()),
      Condition::Unknown(value) => return Self::Newer(value.clone()),
    };
    Self::Known { kind, value }
  }

  /// `None` while the line is not filled in.
  fn condition(&self) -> Option<Condition> {
    match self {
      Self::Newer(value) => Some(Condition::Unknown(value.clone())),
      Self::Known { kind, value } => match kind.takes() {
        Takes::Nothing => Some(Condition::Flag(*kind)),
        Takes::Text => Some(Condition::Text(*kind, value.clone())).filter(Condition::is_complete),
        Takes::Days | Takes::Times | Takes::Minutes => value
          .parse()
          .ok()
          .map(|number| Condition::Number(*kind, number)),
      },
    }
  }
}

/// The digits of `text`, no more than `max`.
fn digits(text: &str, max: u32) -> String {
  let digits: String = text.chars().filter(char::is_ascii_digit).collect();
  match digits.parse::<u64>() {
    Ok(number) if number <= u64::from(max) => digits,
    _ if digits.is_empty() => digits,
    _ => max.to_string(),
  }
}

impl RulesDraft {
  /// A new smart playlist: the liked tracks, and no name yet.
  fn new() -> Self {
    Self {
      id: None,
      name: String::new(),
      rows: vec![RuleRow::of(&Condition::Flag(Kind::Liked))],
      limit: String::new(),
      rules: Rules::default(),
      matches: 0,
    }
  }

  /// `None` for an ordinary playlist.
  fn of(playlist: &Playlist) -> Option<Self> {
    let mut draft = Self {
      id: playlist.id.clone(),
      name: playlist.name.clone().unwrap_or_default(),
      ..Self::new()
    };
    draft.fill(playlist.rules.clone()?);
    Some(draft)
  }

  /// Shows `rules` in place of the ones of the editor.
  fn fill(&mut self, rules: Rules) {
    self.rows = rules.conditions.iter().map(RuleRow::of).collect();
    self.limit = rules
      .limit
      .map_or_else(String::new, |limit| limit.to_string());
    self.rules = rules;
  }

  /// The rules as the editor shows them, lines not filled in left out.
  fn built(&self) -> Rules {
    Rules {
      conditions: self.rows.iter().filter_map(RuleRow::condition).collect(),
      limit: self.limit.parse().ok().map(|limit: u32| limit.max(1)),
      ..self.rules.clone()
    }
  }

  /// Saved only with a name and a line filled in.
  #[must_use]
  pub fn ready(&self) -> bool {
    let filled = |row: &RuleRow| matches!(row, RuleRow::Known { .. }) && row.condition().is_some();
    !self.name.trim().is_empty() && self.rows.iter().any(filled)
  }

  fn apply(&mut self, message: RulesMessage) {
    match message {
      RulesMessage::Match(any) => self.rules.any = any,
      // Not filled in yet: the count stays until a value is typed.
      RulesMessage::Add if self.rows.len() < MAX_CONDITIONS => self.rows.push(RuleRow::Known {
        kind: Kind::ArtistContains,
        value: String::new(),
      }),
      RulesMessage::Remove(at) if at < self.rows.len() => {
        self.rows.remove(at);
      }
      RulesMessage::Kind(at, chosen) => {
        if let Some(RuleRow::Known { kind, value }) = self.rows.get_mut(at) {
          // What was typed stays while its unit does.
          if kind.takes() != chosen.takes() {
            value.clear();
          }
          *kind = chosen;
        }
      }
      RulesMessage::Value(at, typed) => {
        if let Some(RuleRow::Known { kind, value }) = self.rows.get_mut(at) {
          *value = match kind.takes() {
            Takes::Text => typed.chars().take(MAX_TEXT).collect(),
            takes => digits(&typed, takes.max()),
          };
        }
      }
      RulesMessage::Sort(sort) => {
        self.rules.sort = sort;
        self.rules.extra.remove("sort");
      }
      RulesMessage::Limit(typed) => self.limit = digits(&typed, MAX_LIMIT),
      RulesMessage::New
      | RulesMessage::Preset(_)
      | RulesMessage::Edit(_)
      | RulesMessage::Convert(_)
      | RulesMessage::Add
      | RulesMessage::Remove(_) => {}
    }
  }
}

#[derive(Debug, Clone)]
pub enum RulesMessage {
  New,
  Preset(Preset),
  Edit(String),
  Convert(String),
  /// At least one rule, instead of all of them.
  Match(bool),
  Add,
  Remove(usize),
  Kind(usize, Kind),
  Value(usize, String),
  Sort(RuleSort),
  Limit(String),
}

impl App {
  pub(crate) fn update_rules(&mut self, message: RulesMessage) -> Vec<Effect> {
    match message {
      RulesMessage::New => {
        let mut draft = RulesDraft::new();
        // Asked from "Create playlist": the name typed there stays.
        if let Some(Modal::CreatePlaylist { name, .. }) = &self.ui.modal {
          draft.name.clone_from(name);
        }
        self.open_rules(draft)
      }
      RulesMessage::Edit(id) => match self.data.playlist(&id).and_then(RulesDraft::of) {
        Some(draft) => self.open_rules(draft),
        None => Vec::new(),
      },
      RulesMessage::Convert(id) => self.convert_rules(id),
      RulesMessage::Preset(preset) => {
        let names = Preset::ALL.map(|preset| self.i18n.t(preset.label()));
        if let Some(Modal::Rules(draft)) = &mut self.ui.modal {
          draft.fill(preset.rules());
          // A name typed by hand stays, the one of another preset does not.
          let typed = draft.name.trim();
          if typed.is_empty() || names.iter().any(|name| name == typed) {
            draft.name = self.i18n.t(preset.label());
          }
          self.count_draft();
        }
        Vec::new()
      }
      message => {
        if let Some(Modal::Rules(draft)) = &mut self.ui.modal {
          draft.apply(message);
          self.count_draft();
        }
        Vec::new()
      }
    }
  }

  fn open_rules(&mut self, draft: RulesDraft) -> Vec<Effect> {
    let effects = self.open_modal(Modal::Rules(Box::new(draft)));
    self.count_draft();
    effects
  }

  /// The live count of the editor, never computed while drawing.
  fn count_draft(&mut self) {
    if let Some(Modal::Rules(draft)) = &mut self.ui.modal {
      let reserve = Reserve::new(&self.data, &self.stats);
      draft.matches = reserve.pick(&draft.built(), now_millis() as i64).len();
    }
  }

  /// "Save" of the editor: the playlist takes the name and the rules, and a new one opens.
  pub(crate) fn save_rules(&mut self, draft: RulesDraft) -> Vec<Effect> {
    if !draft.ready() {
      return Vec::new();
    }
    let rules = draft.built();
    let name = draft.name.trim().to_string();
    let new = draft.id.is_none();
    let id = draft.id.or_else(|| {
      let unique = self.next_unique();
      self
        .data
        .create_playlist(&name, Vec::new(), now_millis() as i64, unique)
    });
    let mut effects = self.dismiss_modal().unwrap_or_default();
    let Some(id) = id else {
      return effects;
    };
    // Deleted or converted while its editor was open: nothing to change.
    let Some(playlist) = self
      .data
      .playlist_mut(&id)
      .filter(|playlist| new || playlist.rules.is_some())
    else {
      return effects;
    };
    playlist.name = Some(name);
    playlist.rules = Some(rules);
    effects.push(self.data_changed());
    effects.extend(self.refresh_rule_lists());
    if new {
      effects.extend(self.open_playlist(id));
    }
    effects
  }

  /// The smart playlist becomes an ordinary one holding its tracks of the moment.
  fn convert_rules(&mut self, id: String) -> Vec<Effect> {
    let now = now_millis() as i64;
    let Some(playlist) = self.data.playlist_mut(&id) else {
      return Vec::new();
    };
    let Some(rules) = playlist.rules.take() else {
      return Vec::new();
    };
    // Like the tracks of any playlist, they carry the date they joined it.
    for track in &mut playlist.tracks {
      track.added_at.get_or_insert(now);
    }
    let message = self.i18n.t("Playlist converted");
    let mut effects = vec![self.data_changed()];
    let undo = Undo::Rules {
      id,
      rules: Box::new(rules),
    };
    effects.extend(self.offer_undo(undo, &message));
    effects
  }

  /// The listening statistics of this profile, and the first fill of the smart playlists, which needs them.
  pub(crate) fn stats_loaded(&mut self, stats: ListenStats) -> Vec<Effect> {
    self.stats = stats;
    self.refresh_rule_lists()
  }

  /// Fills the smart playlists again. Returns what a list kept offline asks for if it moved.
  pub(crate) fn refresh_rule_lists(&mut self) -> Vec<Effect> {
    let any = self.data.playlists.iter().any(|list| list.rules.is_some());
    self.rules_print = any.then(|| ReservePrint::of(&self.data));
    let moved = rules::refresh(&mut self.data, &self.stats, now_millis() as i64);
    if moved.is_empty() {
      return Vec::new();
    }
    // The search index and the display orders hold positions.
    self.refresh_orders();
    let mut kept = false;
    for at in moved {
      let id = self.data.playlists[at].id.as_deref().unwrap_or("");
      let scope = format!("pl:{id}");
      kept |= self.data.offline_lists.contains(&scope);
      self.offline.forget_list(&scope);
    }
    if kept {
      vec![Effect::OfflineSettleLater(self.data_generation)]
    } else {
      Vec::new()
    }
  }

  /// At a deferred save: fills the lists again only if what they pick from changed, so that the open page stays
  /// still while its tracks play.
  pub(crate) fn refresh_stale_rule_lists(&mut self) -> Vec<Effect> {
    match &self.rules_print {
      Some(print) if *print != ReservePrint::of(&self.data) => self.refresh_rule_lists(),
      _ => Vec::new(),
    }
  }

  /// `list` is the open playlist and a smart one: its rows cannot be moved nor removed.
  pub(crate) fn open_list_is_smart(&self, list: ListId) -> bool {
    list == ListId::Playlist
      && self
        .ui
        .playlist_id
        .as_deref()
        .is_some_and(|id| self.data.is_smart(id))
  }
}

#[cfg(test)]
#[path = "rule_lists_tests.rs"]
mod tests;
