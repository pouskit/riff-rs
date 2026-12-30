//! Audio window of Riff (`#audio-settings-modal`): card pinned above the playbar, six tabs on its left
//! ([`super::sound_panel`]) and the "Reset audio settings" footer. It never stands beside the right column: it takes its
//! place, and gives it back. The expanded player has its own "Sound" tab instead.

use super::Screen;
use super::chrome::tip;
use super::sound_panel::{Roles, jam_note, reset, settings, svg_icon, tab};
use crate::app::{App, Message};
use crate::audio_prefs::AudioTab;
use crate::motion::{AudioPose, ViewPose};
use crate::theme::tokens::{self, audio as t};
use crate::theme::{fonts, icons};
use crate::ui::{Modal, UiMessage};
use crate::ui_ids::named;
use crate::widgets::OVERLAY_ID;
use crate::widgets::button::outline;
use crate::widgets::focus::focusable;
use crate::widgets::inert::inert;
use crate::widgets::reveal::reveal;
use crate::widgets::view_transition::view_transition;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::{
  Column, button, column, container, mouse_area, opaque, row, scrollable, space, stack, text,
};
use iced::{Background, Border, Color, Element, Fill, Length, Padding, Theme, border};

/// `.settings-card-header`: icon and title on the left, round close button on the right.
fn header(roles: Roles, app: &App) -> Element<'static, Message> {
  let close = {
    let message = Message::Ui(UiMessage::ModalClose);
    let widget = button(container(icons::glyph_px(icons::CLOSE, 16.0)).center(Fill))
      .padding(0)
      .width(t::CLOSE_SIZE)
      .height(t::CLOSE_SIZE)
      .style(move |theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
          background: Some(Background::Color(if hovered {
            roles.highest
          } else {
            roles.container
          })),
          text_color: if hovered {
            roles.on_surface
          } else {
            roles.variant
          },
          border: outline(theme, status, tokens::radius::FULL),
          ..button::Style::default()
        }
      })
      .on_press(message.clone());
    let widget = focusable(widget)
      .on_activate(Some(message))
      .radius(t::CLOSE_SIZE / 2.0);
    tip(named("sound-close", widget), app.i18n.t("Close"))
  };
  row![
    svg_icon(
      include_bytes!("../../assets/icons/audio.svg"),
      t::TITLE_ICON,
      roles.on_surface
    ),
    text(app.i18n.t("Sound"))
      .size(t::TITLE_SIZE)
      .font(fonts::MEDIUM)
      .color(roles.on_surface),
    space().width(Length::Fill),
    close,
  ]
  .spacing(t::TITLE_GAP)
  .align_y(Vertical::Center)
  .into()
}

/// Animated content: fade through a veil of the card background color (solid under the content), vertical offset in the frame of
/// the view; the clip extends from the offset downward (no `overflow` on these elements in CSS).
fn animated<'a>(
  content: Element<'a, Message>,
  pose: Option<ViewPose>,
  veil: Color,
) -> Element<'a, Message> {
  let spill = pose.map_or(0.0, |pose| pose.offset_y.max(0.0));
  view_transition(content, pose, Some(veil))
    .pop(0.0)
    .spill(spill)
    .into()
}

/// Card of the window. `pose`: reveal or fold in progress (`None` at rest).
fn card(app: &App, pose: Option<AudioPose>) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let tabs = Column::with_children(AudioTab::ALL.into_iter().map(|id| tab(roles, app, id)))
    .spacing(t::TABS_GAP)
    .width(t::TABS_WIDTH);
  let panel = column![settings(roles, app, app.ui.audio.tab)].width(Fill);
  let panel = match jam_note(roles, app) {
    Some(note) => column![note, panel].spacing(t::PANEL_GAP).width(Fill),
    None => panel,
  };
  let panel = animated(
    panel.into(),
    app.ui.audio.motion.panel_pose(app.now),
    roles.high,
  );
  let body = scrollable(container(panel).width(Fill).padding(Padding {
    top: t::BODY_PADDING_TOP + t::PANEL_PADDING_TOP,
    bottom: t::BODY_PADDING_BOTTOM + t::PANEL_PADDING_BOTTOM,
    left: t::BODY_PADDING_X + t::PANEL_PADDING_X,
    right: t::BODY_PADDING_X + t::PANEL_PADDING_X,
  }))
  .direction(Direction::Vertical(Scrollbar::hidden()))
  .width(Fill)
  .height(Fill);
  let footer = container(reset(roles, app))
    .width(Fill)
    .align_x(Horizontal::Right)
    .padding(Padding {
      top: t::FOOTER_PADDING_TOP,
      right: t::FOOTER_PADDING_X,
      bottom: t::FOOTER_PADDING_BOTTOM,
      left: t::FOOTER_PADDING_X,
    });
  let content = pose.map(|pose| pose.content);
  let card = container(
    column![
      animated(header(roles, app), content, roles.high),
      animated(
        row![tabs, body].spacing(t::GAP).height(Fill).into(),
        content,
        roles.high
      ),
      footer
    ]
    .spacing(t::GAP),
  )
  .id(OVERLAY_ID)
  .width(t::CARD_WIDTH)
  .height(t::CARD_HEIGHT)
  .padding(t::CARD_PADDING)
  .style(move |_: &Theme| {
    let style = container::Style::default().color(roles.on_surface);
    // During the reveal, `reveal` draws the background with the rounded corners of the visible part.
    if pose.is_some() {
      return style;
    }
    style.background(roles.high).border(Border {
      radius: border::Radius {
        top_left: t::CARD_RADIUS,
        top_right: t::CARD_RADIUS,
        bottom_right: 0.0,
        bottom_left: 0.0,
      },
      ..Border::default()
    })
  });
  reveal(
    card,
    pose.map(|pose| pose.visible),
    roles.high,
    t::CARD_RADIUS,
  )
  .into()
}

/// Card stuck to the right edge and placed on the playbar.
fn anchored<'a>(card: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
  container(card)
    .width(Fill)
    .height(Fill)
    .align_x(Horizontal::Right)
    .align_y(Vertical::Bottom)
    .padding(Padding {
      right: t::CARD_RIGHT,
      bottom: tokens::playbar::HEIGHT,
      ..Padding::ZERO
    })
    .into()
}

/// Window open: no veil, stuck to the right edge and placed on the playbar. A click outside closes it, except on the
/// playbar, whose buttons answer at once: the one of the window closes it, the others open the right column in its place.
#[must_use]
pub fn overlay(app: &App) -> Element<'_, Message> {
  let outside = mouse_area(container(space()).width(Fill).height(Fill))
    .on_press(Message::Ui(UiMessage::ModalClose));
  // Over the settings window there is no playbar to reach.
  let bar = if app.screen == Screen::Settings {
    0.0
  } else {
    tokens::playbar::HEIGHT
  };
  let outside = column![opaque(outside), space().height(bar)];
  let pose = app.ui.audio.motion.card_pose(app.now);
  let anchored = anchored(opaque(named("sound-window", card(app, pose))));
  stack![outside, anchored].width(Fill).height(Fill).into()
}

/// Card closed: `connected-closing` keeps it for 200 ms, visible and non-interactive, unless the right column is back in
/// its place: the two are never on screen together.
#[must_use]
pub fn closing(app: &App) -> Option<Element<'_, Message>> {
  if app.ui.modal == Some(Modal::Audio)
    || app.panel_shown()
    || !app.ui.audio.motion.closing(app.now)
  {
    return None;
  }
  let pose = app.ui.audio.motion.card_pose(app.now)?;
  Some(anchored(inert(card(app, Some(pose)))))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_tab_builds_its_view() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    for tab in AudioTab::ALL {
      app.ui.audio.tab = tab;
      let _ = overlay(&app);
    }
  }
}
