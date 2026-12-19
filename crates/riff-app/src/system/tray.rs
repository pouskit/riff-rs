//! Notification area via `tray-icon`: menu "Show/Hide", "Play/Pause", "Always on top", "Start with Windows", "Quit", as in the original (`main.js:2228`).

use super::autostart;
use super::host::TrayLabels;
use super::{Command, SystemEvent};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON_PNG: &[u8] = include_bytes!("../../assets/icon-512.png");
const ICON_SIZE: u32 = 32;
const ID_SHOW_HIDE: &str = "show-hide";
const ID_PLAY_PAUSE: &str = "play-pause";
const ID_ALWAYS_ON_TOP: &str = "always-on-top";
const ID_AUTOSTART: &str = "start-with-windows";
const ID_QUIT: &str = "quit";
const TOOLTIP: &str = riff_core::APP_NAME;

/// Icon decoded and reduced to 32 px, in RGBA.
pub fn icon_rgba() -> Result<(Vec<u8>, u32, u32), image::ImageError> {
  let full = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)?;
  let small = image::imageops::resize(
    &full.to_rgba8(),
    ICON_SIZE,
    ICON_SIZE,
    image::imageops::FilterType::Lanczos3,
  );
  Ok((small.into_raw(), ICON_SIZE, ICON_SIZE))
}

/// Menu event, from the id of the chosen entry. The menu sends the same commands as the media keys.
#[must_use]
pub fn event_for_menu(id: &str) -> Option<SystemEvent> {
  match id {
    ID_SHOW_HIDE => Some(SystemEvent::ToggleWindow),
    ID_PLAY_PAUSE => Some(SystemEvent::Command(Command::Toggle)),
    ID_ALWAYS_ON_TOP => Some(SystemEvent::ToggleAlwaysOnTop),
    ID_AUTOSTART => Some(SystemEvent::ToggleAutostart),
    ID_QUIT => Some(SystemEvent::Quit),
    _ => None,
  }
}

/// Icon click: a released left click shows or hides the window.
#[must_use]
pub fn event_for_click(event: &TrayIconEvent) -> Option<SystemEvent> {
  match event {
    TrayIconEvent::Click {
      button: MouseButton::Left,
      button_state: MouseButtonState::Up,
      ..
    } => Some(SystemEvent::ToggleWindow),
    _ => None,
  }
}

/// Visible icon and its menu entries.
pub struct Tray {
  _icon: TrayIcon,
  show_hide: MenuItem,
  play_pause: MenuItem,
  always_on_top: CheckMenuItem,
  autostart: CheckMenuItem,
  quit: MenuItem,
}

impl Tray {
  /// Creates the icon on the calling thread, which must run a message loop.
  pub fn create(
    labels: &TrayLabels,
    always_on_top: bool,
    autostart: autostart::State,
    events: UnboundedSender<SystemEvent>,
  ) -> Result<Self, String> {
    let (rgba, width, height) = icon_rgba().map_err(|error| error.to_string())?;
    let icon =
      tray_icon::Icon::from_rgba(rgba, width, height).map_err(|error| error.to_string())?;
    let show_hide = MenuItem::with_id(ID_SHOW_HIDE, &labels.show_hide, true, None);
    let play_pause = MenuItem::with_id(ID_PLAY_PAUSE, &labels.play_pause, true, None);
    let always_on_top = CheckMenuItem::with_id(
      ID_ALWAYS_ON_TOP,
      &labels.always_on_top,
      true,
      always_on_top,
      None,
    );
    let start_with_windows = CheckMenuItem::with_id(
      ID_AUTOSTART,
      &labels.start_with_windows,
      autostart != autostart::State::Unavailable,
      autostart == autostart::State::On,
      None,
    );
    let quit = MenuItem::with_id(ID_QUIT, &labels.quit, true, None);
    let menu = Menu::new();
    menu
      .append_items(&[
        &show_hide,
        &play_pause,
        &always_on_top,
        &start_with_windows,
        &quit,
      ])
      .map_err(|error| error.to_string())?;
    let sender = events.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
      if let Some(event) = event_for_menu(&event.id.0) {
        let _ = sender.send(event);
      }
    }));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
      if let Some(event) = event_for_click(&event) {
        let _ = events.send(event);
      }
    }));
    let tray = TrayIconBuilder::new()
      .with_menu(Box::new(menu))
      .with_menu_on_left_click(false)
      .with_tooltip(TOOLTIP)
      .with_icon(icon)
      .build()
      .map_err(|error| error.to_string())?;
    Ok(Self {
      _icon: tray,
      show_hide,
      play_pause,
      always_on_top,
      autostart: start_with_windows,
      quit,
    })
  }

  pub fn set_labels(&self, labels: &TrayLabels) {
    self.show_hide.set_text(&labels.show_hide);
    self.play_pause.set_text(&labels.play_pause);
    self.always_on_top.set_text(&labels.always_on_top);
    self.autostart.set_text(&labels.start_with_windows);
    self.quit.set_text(&labels.quit);
  }

  /// The entry checks itself on click: the application sets it straight back if the setting differs.
  pub fn set_always_on_top(&self, on: bool) {
    self.always_on_top.set_checked(on);
  }

  /// The checkbox follows the registry, re-read after each toggle.
  pub fn set_autostart(&self, state: autostart::State) {
    self
      .autostart
      .set_enabled(state != autostart::State::Unavailable);
    self.autostart.set_checked(state == autostart::State::On);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn icon_is_32_by_32_rgba_and_not_blank() {
    let (rgba, width, height) = icon_rgba().expect("icon");
    assert_eq!((width, height), (32, 32));
    assert_eq!(rgba.len(), 32 * 32 * 4);
    assert!(
      rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0),
      "image fully transparent"
    );
  }

  #[test]
  fn menu_entries_send_the_media_commands() {
    assert_eq!(event_for_menu("show-hide"), Some(SystemEvent::ToggleWindow));
    assert_eq!(
      event_for_menu("play-pause"),
      Some(SystemEvent::Command(Command::Toggle))
    );
    assert_eq!(
      event_for_menu("always-on-top"),
      Some(SystemEvent::ToggleAlwaysOnTop)
    );
    assert_eq!(
      event_for_menu("start-with-windows"),
      Some(SystemEvent::ToggleAutostart)
    );
    assert_eq!(event_for_menu("quit"), Some(SystemEvent::Quit));
    assert_eq!(event_for_menu("other"), None);
  }
}
