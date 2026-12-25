//! Editor of a smart playlist: its name, its rules, their order and limit, and the live count.

use super::home::Roles;
use crate::app::{App, Message};
use crate::rule_lists::{Preset, RuleRow, RulesDraft, RulesMessage};
use crate::rules::{Kind, MAX_CONDITIONS, RuleSort, Takes};
use crate::theme::icons;
use crate::theme::tokens::settings as dropdown;
use crate::ui::UiMessage;
use crate::ui_ids::{named, named_key};
use crate::widgets::button::{filled, text_button, text_style};
use crate::widgets::focus::focusable;
use crate::widgets::text_field::text_field;
use iced::alignment::Vertical;
use iced::widget::{Column, button, column, container, pick_list, row, scrollable, space, text};
use iced::{Element, Fill, Padding};

/// Width of the window: the longest choice, a value and its unit on one line, in French too.
pub const WIDTH: f32 = 640.0;
/// Past it the lines scroll, so that the whole window fits 1280 x 720.
const ROWS_HEIGHT: f32 = 232.0;
const KIND_WIDTH: f32 = 290.0;
const MATCH_WIDTH: f32 = 220.0;
const SORT_WIDTH: f32 = 250.0;
const VALUE_WIDTH: f32 = 150.0;
const LIMIT_WIDTH: f32 = 80.0;
const REMOVE_SIDE: f32 = 32.0;
const TEXT: f32 = 14.0;

fn send(message: RulesMessage) -> Message {
  Message::Ui(UiMessage::Rules(message))
}

const fn kind_label(kind: Kind) -> &'static str {
  match kind {
    Kind::Liked => "Liked",
    Kind::NotLiked => "Not liked",
    Kind::ArtistContains => "Artist contains",
    Kind::ArtistNotContains => "Artist does not contain",
    Kind::AddedWithin => "Added in the last",
    Kind::AddedBefore => "Added longer ago than",
    Kind::PlayedMoreThan => "Played more than",
    Kind::PlayedFewerThan => "Played fewer than",
    Kind::PlayedWithin => "Played in the last",
    Kind::NotPlayedWithin => "Not played in the last",
    Kind::LongerThan => "Longer than",
    Kind::ShorterThan => "Shorter than",
  }
}

const fn unit_label(takes: Takes) -> Option<&'static str> {
  match takes {
    Takes::Nothing | Takes::Text => None,
    Takes::Days => Some("days"),
    Takes::Times => Some("times"),
    Takes::Minutes => Some("minutes"),
  }
}

const fn sort_label(sort: RuleSort) -> &'static str {
  match sort {
    RuleSort::AddedDesc => "Recently added",
    RuleSort::AddedAsc => "Added first",
    RuleSort::MostPlayed => "Most played",
    RuleSort::LastPlayed => "Recently played",
    RuleSort::LongestUnplayed => "Not played for the longest",
    RuleSort::Title => "Title",
    RuleSort::Artist => "Artist",
  }
}

/// An entry of a choice list.
#[derive(Debug, Clone, PartialEq)]
struct Choice<T> {
  value: T,
  label: String,
}

impl<T> std::fmt::Display for Choice<T> {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.write_str(&self.label)
  }
}

/// A choice list shaped like the ones of the settings.
fn choice<'a, T: Copy + PartialEq + 'a>(
  app: &App,
  options: impl IntoIterator<Item = (T, &'static str)>,
  current: T,
  width: f32,
  select: impl Fn(T) -> RulesMessage + 'a,
) -> Element<'a, Message> {
  let options: Vec<Choice<T>> = options
    .into_iter()
    .map(|(value, label)| Choice {
      value,
      label: app.i18n.t(label),
    })
    .collect();
  let selected = options.iter().find(|entry| entry.value == current).cloned();
  pick_list(options, selected, move |entry: Choice<T>| {
    send(select(entry.value))
  })
  .text_size(dropdown::DROPDOWN_TEXT)
  .padding(Padding::from([
    dropdown::DROPDOWN_PADDING_Y,
    dropdown::DROPDOWN_PADDING_X,
  ]))
  .width(width)
  .into()
}

fn remove_button<'a>(at: usize) -> Element<'a, Message> {
  let message = send(RulesMessage::Remove(at));
  let widget = button(container(icons::glyph_px(icons::REMOVE, 16.0)).center(Fill))
    .padding(0)
    .width(REMOVE_SIDE)
    .height(REMOVE_SIDE)
    .style(text_style)
    .on_press(message.clone());
  named_key(
    "rules-remove",
    &at,
    focusable(widget).on_activate(Some(message)),
  )
}

fn line<'a>(app: &App, at: usize, rule: &RuleRow) -> Element<'a, Message> {
  let mut line = row![].spacing(8).align_y(Vertical::Center);
  match rule {
    RuleRow::Known { kind, value } => {
      let kinds = Kind::ALL.map(|kind| (kind, kind_label(kind)));
      let list = choice(app, kinds, *kind, KIND_WIDTH, move |kind| {
        RulesMessage::Kind(at, kind)
      });
      line = line.push(named_key("rules-kind", &at, list));
      let takes = kind.takes();
      if takes != Takes::Nothing {
        let hint = if takes == Takes::Text {
          app.i18n.t("Artist")
        } else {
          String::new()
        };
        let field = text_field(
          "rules-value",
          &hint,
          value,
          move |typed| send(RulesMessage::Value(at, typed)),
          Some(Message::Ui(UiMessage::ModalConfirm)),
        );
        line = line.push(named_key(
          "rules-value",
          &at,
          container(field).width(VALUE_WIDTH),
        ));
      }
      if let Some(unit) = unit_label(takes) {
        line = line.push(text(app.i18n.t(unit)).size(TEXT));
      }
      line = line.push(space().width(Fill));
    }
    RuleRow::Newer(_) => {
      line = line.push(
        text(app.i18n.t("Rule from a newer version"))
          .size(TEXT)
          .color(Roles::of(app).outline)
          .width(Fill),
      );
    }
  }
  line.push(remove_button(at)).into()
}

/// Body of the window. The count was computed with the last change.
pub(super) fn view<'a>(app: &'a App, draft: &'a RulesDraft) -> Element<'a, Message> {
  let name = text_field(
    "modal-name",
    &app.i18n.t("Playlist name"),
    &draft.name,
    |typed| Message::Ui(UiMessage::ModalName(typed)),
    Some(Message::Ui(UiMessage::ModalConfirm)),
  );
  let matching = choice(
    app,
    [(false, "all rules"), (true, "at least one rule")],
    draft.rules.any,
    MATCH_WIDTH,
    RulesMessage::Match,
  );
  let lines = draft
    .rows
    .iter()
    .enumerate()
    .map(|(at, rule)| line(app, at, rule));
  let lines = Column::with_children(lines)
    .spacing(8)
    .padding(Padding::ZERO.right(12));
  let more = draft.rows.len() < MAX_CONDITIONS;
  let add = named(
    "rules-add",
    text_button(
      app.i18n.t("Add a rule"),
      more.then(|| send(RulesMessage::Add)),
    ),
  );
  let sorts = RuleSort::ALL.map(|sort| (sort, sort_label(sort)));
  let order = choice(app, sorts, draft.rules.sort, SORT_WIDTH, RulesMessage::Sort);
  let limit = text_field(
    "rules-limit",
    "",
    &draft.limit,
    |typed| send(RulesMessage::Limit(typed)),
    Some(Message::Ui(UiMessage::ModalConfirm)),
  );
  let options = row![
    text(app.i18n.t("Order")).size(TEXT),
    named("rules-sort", order),
    space().width(Fill),
    text(app.i18n.t("At most")).size(TEXT),
    named("rules-limit", container(limit).width(LIMIT_WIDTH)),
    text(app.i18n.t("tracks")).size(TEXT),
  ]
  .spacing(8)
  .align_y(Vertical::Center);
  let count = app
    .i18n
    .count(draft.matches, "1 track matches", "{count} tracks match");
  let footer = row![
    text(count).size(TEXT).width(Fill),
    named(
      "rules-cancel",
      text_button(
        app.i18n.t("Cancel"),
        Some(Message::Ui(UiMessage::ModalClose))
      )
    ),
    named(
      "rules-save",
      filled(
        app.i18n.t("Save"),
        draft
          .ready()
          .then_some(Message::Ui(UiMessage::ModalConfirm))
      )
    ),
  ]
  .spacing(8)
  .align_y(Vertical::Center);
  // Only for a new playlist: a click there must not wipe rules already kept.
  let presets = draft.id.is_none().then(|| {
    let buttons = Preset::ALL.into_iter().enumerate().map(|(at, preset)| {
      let press = Some(send(RulesMessage::Preset(preset)));
      named_key(
        "rules-preset",
        &at,
        text_button(app.i18n.t(preset.label()), press),
      )
    });
    row(buttons).spacing(8).wrap().vertical_spacing(8)
  });
  column![
    // First: it takes the focus when the window opens.
    name,
    presets,
    row![
      text(app.i18n.t("Tracks must match")).size(TEXT),
      named("rules-match", matching),
    ]
    .spacing(8)
    .align_y(Vertical::Center),
    container(scrollable(lines)).max_height(ROWS_HEIGHT),
    add,
    options,
    footer,
  ]
  .spacing(12)
  .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::{I18n, UI_KEYS};

  #[test]
  fn every_label_of_the_editor_is_translated() {
    let kinds = Kind::ALL.iter().map(|kind| kind_label(*kind));
    let units = Kind::ALL.iter().filter_map(|kind| unit_label(kind.takes()));
    let sorts = RuleSort::ALL.iter().map(|sort| sort_label(*sort));
    let presets = Preset::ALL.iter().map(|preset| preset.label());
    let fixed = [
      "Smart playlist",
      "Edit rules",
      "Convert to a normal playlist",
      "Playlist converted",
      "No track matches these rules yet.",
      "These rules come from a newer version of Riff.",
      "Tracks must match",
      "all rules",
      "at least one rule",
      "Add a rule",
      "Order",
      "At most",
      "tracks",
      "1 track matches",
      "{count} tracks match",
      "Rule from a newer version",
    ];
    let french = I18n::load("fr", std::path::Path::new(""));
    for key in kinds.chain(units).chain(sorts).chain(presets).chain(fixed) {
      assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
      assert!(
        french.missing(&[key]).is_empty(),
        "{key} missing from fr.json"
      );
    }
  }
}
