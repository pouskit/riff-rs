//! Jam panel: a floating card anchored right, which fades and slides in ([`crate::motion::PanelMotion`]).
//! The content follows the jam state (see `docs/specs/21-jam.md`, section 10.2). No text measurement outside
//! `ellipsize` (bounded cache): long texts wrap through the widget's `wrapping`.

use super::chrome::{tip, tips};
use super::home::{Roles, blend, page_scroll_style};
use super::library::outline_style;
use super::right_panel::ellipsize;
use super::settings::switch_colors;
use super::sidebar::{faded, rgb};
use crate::app::{App, Message};
use crate::jam::protocol::Participant;
use crate::jam::state::{JamState, Phase};
use crate::jam::{JamMessage, Role};
use crate::motion::ViewPose;
use crate::theme::tokens::local as button_metrics;
use crate::theme::tokens::queue as metrics;
use crate::theme::{fonts, icons};
use crate::ui_ids::{named, named_key};
use crate::widgets::dialog::Dialog;
use crate::widgets::focus::focusable;
use crate::widgets::text_field::text_field;
use crate::widgets::view_transition::view_transition;
use iced::alignment::Vertical;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::LineHeight;
use iced::widget::{
  Column, Container, button, column, container, opaque, row, scrollable, space, text,
};
use iced::{Background, Color, Element, Fill, Padding, border};

/// Field identifiers of the panel.
pub const CODE_ID: &str = "jam-code";
pub const NAME_ID: &str = "jam-name";

/// Width of the truncated invite code: room left for the "Copy" button.
const TICKET_WIDTH: f32 = 220.0;
const BODY_TEXT: f32 = 13.0;
const TITLE_TEXT: f32 = 18.0;
const CONTENT_GAP: f32 = 12.0;
const CLOSE_RADIUS: f32 = 9999.0;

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
fn close_button<'a>(app: &App, c: Roles) -> Element<'a, Message> {
  let message = jam(JamMessage::TogglePanel);
  let entry = button(container(icons::glyph_px(icons::CLOSE, metrics::CLOSE_ICON)).center(Fill))
    .padding(0)
    .width(metrics::CLOSE_SIZE)
    .height(metrics::CLOSE_SIZE)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: hovered
          .then(|| Background::Color(faded(c.on_surface, metrics::CLOSE_HOVER_SHARE))),
        text_color: c.on_surface,
        border: border::rounded(CLOSE_RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  tip(
    focusable(entry)
      .on_activate(Some(message))
      .radius(metrics::CLOSE_SIZE / 2.0)
      .into(),
    app.i18n.t(tips::CLOSE),
  )
}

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

/// Jam panel: layer only, open or closing.
pub fn jam_panel(app: &App) -> Option<Element<'_, Message>> {
  let panel = &app.ui.jam_panel;
  if !panel.motion.visible(panel.open, app.now) {
    return None;
  }
  let pose = panel.motion.pose(app.now);
  let alpha = pose.map_or(1.0, |pose| pose.opacity);
  let c = Roles::of(app);
  let line = faded(
    blend(rgb(app.theme.scheme.outline_variant), c.high, 0.55),
    alpha,
  );
  let c = fade_roles(c, alpha);
  let title = text(app.i18n.t("Jam"))
    .size(TITLE_TEXT)
    .font(fonts::BOLD)
    .color(c.on_surface);
  let head = container(
    row![
      title,
      space().width(Fill),
      named("jam-close", close_button(app, c))
    ]
    .spacing(metrics::HEAD_GAP)
    .align_y(Vertical::Center),
  )
  .padding(Padding {
    top: metrics::HEAD_PADDING_TOP,
    right: metrics::HEAD_PADDING_X,
    bottom: metrics::CLOSE_MARGIN_BOTTOM,
    left: metrics::HEAD_PADDING_X + 6.0,
  });
  let body = scrollable(
    Column::from_vec(content(app, c))
      .spacing(CONTENT_GAP)
      .width(Fill)
      .padding(Padding {
        top: CONTENT_GAP,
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
  .height(Fill);
  let card = container(column![head, rule(line), body])
    .width(metrics::PANEL_WIDTH)
    .height(Fill)
    .clip(true)
    .style(move |_| {
      container::Style::default()
        .background(c.high)
        .border(border::rounded(metrics::PANEL_RADIUS))
    });
  Some(layer(card, pose, panel.open))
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
    right: metrics::HEADING_PADDING_X,
    bottom: metrics::HEADING_PADDING_BOTTOM,
    left: metrics::HEADING_PADDING_X,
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

/// Roles at opacity `alpha`: iced 0.14 has no group opacity, so each color carries the alpha of the panel fade.
fn fade_roles(c: Roles, alpha: f32) -> Roles {
  Roles {
    on_surface: faded(c.on_surface, alpha),
    variant: faded(c.variant, alpha),
    outline: faded(c.outline, alpha),
    container: faded(c.container, alpha),
    high: faded(c.high, alpha),
    highest: faded(c.highest, alpha),
    primary: faded(c.primary, alpha),
    on_primary: faded(c.on_primary, alpha),
    primary_container: faded(c.primary_container, alpha),
    on_primary_container: faded(c.on_primary_container, alpha),
    page: faded(c.page, alpha),
  }
}

/// Card anchored right: `transform: translateX(16px) scale(0.98)` around the panel center (`transform-origin` not set).
fn layer<'a>(
  card: Container<'a, Message>,
  pose: Option<crate::motion::PanelPose>,
  open: bool,
) -> Element<'a, Message> {
  let card = view_transition(
    opaque(card),
    pose.map(|pose| ViewPose {
      opacity: pose.opacity,
      offset_y: 0.0,
      scale: pose.scale,
    }),
    None,
  )
  .centered()
  .shift_x(pose.map_or(0.0, |pose| pose.offset_x))
  .interactive(open);
  container(card)
    .width(Fill)
    .height(Fill)
    .align_right(Fill)
    .padding(Padding {
      top: metrics::PANEL_TOP,
      right: metrics::PANEL_RIGHT,
      bottom: metrics::PANEL_BOTTOM,
      left: 0.0,
    })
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
  fn the_jam_panel_is_a_layer_only_while_open() {
    let mut app = app();
    assert!(jam_panel(&app).is_none());
    app.update(Message::Jam(JamMessage::TogglePanel));
    assert!(jam_panel(&app).is_some());
    app.update(Message::Jam(JamMessage::TogglePanel));
    assert!(jam_panel(&app).is_none());
  }

  #[test]
  fn the_jam_panel_closes_nothing() {
    let mut app = app();
    app.player.current = Some(crate::user_data::Track::default());
    app.settings.side_panel = crate::ui::SidePanel::Next;
    app.update(Message::Jam(JamMessage::TogglePanel));
    assert!(app.ui.jam_panel.open);
    assert_eq!(app.side_shown(), crate::ui::SidePanel::Next);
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
    app.ui.jam_panel.open = true;
    app
  }

  fn shows(app: &App, label: &str) -> bool {
    let layer = jam_panel(app).expect("panel");
    iced_test::simulator(layer).find(label).is_ok()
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

  /// At rest, panel closed or open, the panel requests no image.
  #[test]
  fn the_jam_panel_asks_for_no_frames_at_rest() {
    let mut app = app();
    assert!(!app.animation_needed());
    app.view_motion.enabled = true;
    app.update(Message::Jam(JamMessage::TogglePanel));
    assert!(app.ui.jam_panel.motion.running(app.now));
    assert!(app.animation_needed());
    app.now += std::time::Duration::from_secs(5);
    assert!(app.ui.jam_panel.open && !app.animation_needed());
    app.update(Message::Jam(JamMessage::TogglePanel));
    assert!(app.animation_needed());
    app.now += std::time::Duration::from_secs(5);
    assert!(!app.ui.jam_panel.open && !app.animation_needed());
    assert!(jam_panel(&app).is_none());
  }
}
