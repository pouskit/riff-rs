//! "Jam" view of the right column.
//! The content follows the jam state (see `docs/specs/21-jam.md`, section 10.2). No text measurement outside
//! `ellipsize` (bounded cache): long texts wrap through the widget's `wrapping`.

use super::chrome::tip;
use super::home::{Roles, page_scroll_style};
use super::library::outline_style;
use super::right_panel::ellipsize;
use super::settings::switch_colors;
use super::sidebar::faded;
use crate::app::{App, Message};
use crate::jam::protocol::Participant;
use crate::jam::state::{JamState, Phase};
use crate::jam::{JamMessage, Role};
use crate::theme::fonts;
use crate::theme::tokens::local as button_metrics;
use crate::theme::tokens::queue as metrics;
use crate::ui_ids::{named, named_key};
use crate::widgets::dialog::Dialog;
use crate::widgets::focus::focusable;
use crate::widgets::text_field::text_field;
use iced::alignment::Vertical;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::LineHeight;
use iced::widget::{Column, button, container, row, scrollable, space, text};
use iced::{Color, Element, Fill, Padding};

/// Field identifiers of the panel.
pub const CODE_ID: &str = "jam-code";
pub const NAME_ID: &str = "jam-name";

/// Width of the truncated invite code: room left for the "Copy" button.
const TICKET_WIDTH: f32 = 220.0;
const BODY_TEXT: f32 = 13.0;
const CONTENT_GAP: f32 = 12.0;

fn jam(message: JamMessage) -> Message {
  Message::Jam(message)
}

/// Text button: `.btn-outline-pill`, with an outline.
fn action<'a>(app: &App, c: Roles, label: &str, message: Message) -> Element<'a, Message> {
  let widget = button(
    container(
      text(app.i18n.t(label))
        .size(button_metrics::BUTTON_TEXT)
        .font(fonts::MEDIUM),
    )
    .height(Fill)
    .align_y(Vertical::Center),
  )
  .padding(
    Padding::ZERO
      .left(button_metrics::OUTLINE_PADDING_X)
      .right(button_metrics::OUTLINE_PADDING_X),
  )
  .height(metrics::HEADER_HEIGHT)
  .on_press(message.clone())
  .style(outline_style(c));
  focusable(widget)
    .on_activate(Some(message))
    .radius(crate::theme::tokens::css(18.0))
    .into()
}

/// Paragraph: wraps through the widget, without measurement.
fn paragraph<'a>(c: Roles, content: String) -> Element<'a, Message> {
  text(content)
    .size(BODY_TEXT)
    .color(c.variant)
    .width(Fill)
    .into()
}

/// `.np-queue-close`: same button as the queue's, for the jam panel.
fn firewall<'a>(app: &App, c: Roles) -> Element<'a, Message> {
  paragraph(
    c,
    app
      .i18n
      .t("Windows may ask you to allow Riff on the network the first time."),
  )
}

/// "Remove" of a guest, asked again before it is done.
fn remove_button<'a>(app: &App, c: Roles, guest: &Participant) -> Element<'a, Message> {
  let named_in = |key: &str| app.i18n.t(key).replace("{name}", &guest.name);
  let question = Message::OpenDialog(
    Dialog {
      title: named_in("Remove {name}?"),
      body: app
        .i18n
        .t("They cannot come back into this Jam, unless they restart Riff."),
      cancel: app.i18n.t("Cancel"),
      confirm: Some(app.i18n.t("Remove")),
    },
    Some(Box::new(jam(JamMessage::Kick(guest.id)))),
  );
  let button = tip(
    action(app, c, "Remove", question),
    named_in("Remove {name} from this Jam"),
  );
  named_key("jam-kick", &guest.id, button)
}

/// Participants, the host marked "(host)".
fn participants<'a>(app: &App, c: Roles, state: &JamState) -> Vec<Element<'a, Message>> {
  let host = app.i18n.t("(host)");
  let mut rows = vec![heading(app, c, "Participants", false)];
  rows.extend(state.participants.iter().map(|participant| {
    let label = if participant.host {
      format!("{} {host}", participant.name)
    } else {
      participant.name.clone()
    };
    let name = text(label)
      .size(BODY_TEXT)
      .font(fonts::MEDIUM)
      .color(c.on_surface)
      .width(Fill);
    if state.role != Role::Host || participant.host {
      return name.into();
    }
    row![name, remove_button(app, c, participant)]
      .spacing(8)
      .align_y(Vertical::Center)
      .into()
  }));
  rows
}

/// Content outside a jam: start or join.
fn idle<'a>(app: &App, c: Roles) -> Vec<Element<'a, Message>> {
  let panel = &app.ui.jam_panel;
  let code = row![
    text_field(
      CODE_ID,
      &app.i18n.t("Paste an invite code"),
      &panel.code,
      |value| jam(JamMessage::CodeInput(value)),
      Some(jam(JamMessage::Join)),
    ),
    action(app, c, "Paste", jam(JamMessage::Paste)),
  ]
  .spacing(8)
  .align_y(Vertical::Center);
  vec![
    paragraph(
      c,
      app
        .i18n
        .t("Listen to the same music with friends. Everyone can add tracks, pause and skip."),
    ),
    text_field(
      NAME_ID,
      &app.i18n.t("Your name"),
      &panel.name,
      |value| jam(JamMessage::NameInput(value)),
      None,
    ),
    action(app, c, "Start a Jam", jam(JamMessage::Start)),
    rule(faded(c.outline, 0.4)),
    heading(app, c, "Join a Jam", true),
    code.into(),
    action(app, c, "Join", jam(JamMessage::Join)),
  ]
}

/// Host content.
fn host<'a>(app: &App, c: Roles, state: &JamState) -> Vec<Element<'a, Message>> {
  if state.phase == Phase::Starting {
    return vec![
      paragraph(c, app.i18n.t("Starting the Jam…")),
      firewall(app, c),
      action(app, c, "End Jam", jam(JamMessage::End)),
    ];
  }
  let ticket = state.ticket.as_deref().unwrap_or_default();
  let linked = state.short_code().is_some();
  let code = text(ellipsize(ticket, BODY_TEXT, fonts::UI, TICKET_WIDTH))
    .size(BODY_TEXT)
    .color(c.on_surface)
    .wrapping(iced::widget::text::Wrapping::None);
  let copy = action(app, c, "Copy", jam(JamMessage::CopyCode));
  let mut rows = vec![heading(app, c, "Invite code", true)];
  if linked {
    // The buttons on their own line: with two of them, the code would be cut in some languages.
    rows.push(code.into());
    rows.push(
      row![
        copy,
        named(
          "jam-copy-link",
          action(app, c, "Copy link", jam(JamMessage::CopyLink))
        ),
      ]
      .spacing(8)
      .into(),
    );
  } else {
    rows.push(
      row![code, space().width(Fill), copy]
        .align_y(Vertical::Center)
        .into(),
    );
  }
  rows.extend([
    paragraph(
      c,
      app.i18n.t(
        "Share this code with your friends. The connection is direct when possible, otherwise through an encrypted relay.",
      ),
    ),
    firewall(app, c),
  ]);
  if linked && app.settings.discord_rpc {
    rows.extend(discord_button(app, c, state.discord_button));
  }
  rows.extend(participants(app, c, state));
  rows.push(action(app, c, "End Jam", jam(JamMessage::End)));
  rows
}

/// Switch of the "Join the Jam" button on Discord, and who it lets in.
fn discord_button<'a>(app: &App, c: Roles, on: bool) -> [Element<'a, Message>; 2] {
  let toggle = switch_colors(
    [c.primary, c.on_primary, c.outline, c.highest],
    on,
    jam(JamMessage::DiscordButton(!on)),
  );
  let line = row![
    text(app.i18n.t("Show a \"Join the Jam\" button on Discord"))
      .size(BODY_TEXT)
      .color(c.on_surface)
      .width(Fill),
    named("jam-discord", toggle),
  ]
  .spacing(12)
  .align_y(Vertical::Center);
  [
    line.into(),
    paragraph(
      c,
      app.i18n.t("Anyone who sees your Discord status can join."),
    ),
  ]
}

/// Guest content.
fn guest<'a>(app: &App, c: Roles, state: &JamState) -> Vec<Element<'a, Message>> {
  let mut rows: Vec<Element<'a, Message>> = Vec::new();
  match state.phase {
    Phase::Starting => rows.push(paragraph(c, app.i18n.t("Connecting…"))),
    Phase::Live => {
      rows.push(paragraph(
        c,
        app
          .i18n
          .t("Jam hosted by {name}")
          .replace("{name}", &state.host_name()),
      ));
      rows.extend(participants(app, c, state));
    }
    Phase::Reconnecting(attempt) => rows.push(paragraph(
      c,
      app
        .i18n
        .t("Reconnecting ({n}/3)…")
        .replace("{n}", &attempt.to_string()),
    )),
  }
  rows.push(action(app, c, "Leave Jam", jam(JamMessage::Leave)));
  rows
}

fn content<'a>(app: &App, c: Roles) -> Vec<Element<'a, Message>> {
  match app.jam.as_deref() {
    None => idle(app, c),
    Some(state) if state.is_host() => host(app, c, state),
    Some(state) => guest(app, c, state),
  }
}

/// What stands under the "Jam" tab of the right column ([`super::right_panel`]).
pub(super) fn view(app: &App) -> Element<'_, Message> {
  let c = Roles::of(app);
  scrollable(
    Column::from_vec(content(app, c))
      .spacing(CONTENT_GAP)
      .width(Fill)
      .padding(Padding {
        top: 0.0,
        right: metrics::HEAD_PADDING_X,
        bottom: metrics::BODY_PADDING_BOTTOM,
        left: metrics::HEAD_PADDING_X,
      }),
  )
  .direction(Direction::Vertical(
    Scrollbar::new().width(5).scroller_width(5).margin(0),
  ))
  .style(move |_, status| page_scroll_style(c, status))
  .width(Fill)
  .height(Fill)
  .into()
}

/// `.np-queue-heading`: the first has 4 px top padding instead of 12.
fn heading<'a>(app: &App, c: Roles, label: &str, first: bool) -> Element<'a, Message> {
  container(
    text(app.i18n.t(label))
      .size(metrics::HEADING_TEXT)
      .font(fonts::BOLD)
      .line_height(LineHeight::Absolute(metrics::HEADING_LINE.into()))
      .color(c.variant),
  )
  .padding(Padding {
    top: if first {
      metrics::HEADING_PADDING_TOP_FIRST
    } else {
      metrics::HEADING_PADDING_TOP
    },
    bottom: metrics::HEADING_PADDING_BOTTOM,
    ..Padding::ZERO
  })
  .width(Fill)
  .into()
}

/// 1 px rule in `outline-variant` at 55 %.
fn rule<'a>(color: Color) -> Element<'a, Message> {
  container(space())
    .width(Fill)
    .height(1)
    .style(move |_| container::Style::default().background(color))
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::jam::Role;

  fn app() -> App {
    App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    )
  }

  #[test]
  fn every_jam_state_has_a_panel_content() {
    let mut app = app();
    let c = Roles::of(&app);
    assert_eq!(content(&app, c).len(), 7);
    for (role, phase) in [
      (Role::Host, Phase::Starting),
      (Role::Host, Phase::Live),
      (Role::Guest, Phase::Starting),
      (Role::Guest, Phase::Live),
      (Role::Guest, Phase::Reconnecting(2)),
    ] {
      let mut state = JamState::new(role, "Ana");
      state.phase = phase;
      state.ticket = Some("riffjam".repeat(20));
      app.jam = Some(Box::new(state));
      assert!(!content(&app, c).is_empty());
    }
  }

  fn hosting(ticket: &str) -> App {
    let mut app = app();
    let mut state = JamState::new(Role::Host, "Ana");
    state.phase = Phase::Live;
    state.ticket = Some(ticket.to_string());
    app.jam = Some(Box::new(state));
    app
  }

  fn shows(app: &App, label: &str) -> bool {
    iced_test::simulator(view(app)).find(label).is_ok()
  }

  const SWITCH: &str = "Show a \"Join the Jam\" button on Discord";
  const WARNING: &str = "Anyone who sees your Discord status can join.";

  #[test]
  fn a_short_code_has_a_link_and_the_discord_switch() {
    let app = hosting("K7Q-M2X");
    for label in ["Copy", "Copy link", SWITCH, WARNING] {
      assert!(shows(&app, label), "{label}");
    }
  }

  #[test]
  fn the_old_long_code_has_no_link() {
    let app = hosting(&"riffjam".repeat(20));
    assert!(shows(&app, "Copy"));
    for label in ["Copy link", SWITCH, WARNING] {
      assert!(!shows(&app, label), "{label}");
    }
  }

  #[test]
  fn the_discord_switch_needs_the_discord_presence() {
    let mut app = hosting("K7Q-M2X");
    app.settings.discord_rpc = false;
    assert!(shows(&app, "Copy link"));
    assert!(!shows(&app, SWITCH) && !shows(&app, WARNING));
  }
}
