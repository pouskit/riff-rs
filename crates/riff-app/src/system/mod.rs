//! System integration: local channel, notification area, media keys, global shortcuts.

pub mod autostart;
pub mod bridge;
pub mod channel;
pub mod cli;
pub mod control_cli;
pub mod events;
pub mod graphics;
pub mod heap;
pub mod host;
#[cfg(any(windows, target_os = "linux"))]
pub mod hotkeys;
pub mod idle;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod media;
pub mod network;
pub mod now_playing;
pub mod platform;
pub mod protocol;
pub mod side;
pub mod startup;
#[cfg(windows)]
pub mod taskbar;
#[cfg(any(windows, target_os = "linux"))]
pub mod tray;
pub mod update_install;
pub mod updates;
pub mod wallpaper;
#[cfg(windows)]
pub mod ytm_page;

use crate::jam::code::JamCode;
use crate::jam::link;
use crate::playlist_link;
use riff_core::services::shared_list::SharedList;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Name of the account page thread ([`ytm_page`], Windows), whose panics are caught.
pub const YTM_PAGE_THREAD: &str = "riff-ytm-page";

/// Command from the system: media key, system session, notification area menu, global shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
  Toggle,
  Play,
  Pause,
  Next,
  Previous,
  Stop,
  VolumeUp,
  VolumeDown,
  /// Position requested by the system session.
  SeekTo(Duration),
}

/// What a link from outside asks to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invite {
  Jam(JamCode),
  Playlist(SharedList),
}

impl Invite {
  /// `None`: neither an invitation to a jam nor a shared playlist.
  #[must_use]
  pub fn from_link(link: &str) -> Option<Self> {
    link::code_from_link(link)
      .map(Self::Jam)
      .or_else(|| playlist_link::from_link(link).map(Self::Playlist))
  }

  /// Link that opens Riff directly.
  #[must_use]
  pub fn app_link(&self) -> String {
    match self {
      Self::Jam(code) => link::app_link(code),
      Self::Playlist(list) => playlist_link::app_link(list),
    }
  }
}

impl From<Invite> for SystemEvent {
  fn from(invite: Invite) -> Self {
    match invite {
      Invite::Jam(code) => Self::JoinJam(code),
      Invite::Playlist(list) => Self::OpenPlaylist(list),
    }
  }
}

/// Event from the system to the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemEvent {
  /// Second instance: show the window, open these files.
  Show(Vec<PathBuf>),
  /// Invite link: show the window and ask about this jam.
  JoinJam(JamCode),
  /// Link of a shared playlist: show the window on its page.
  OpenPlaylist(SharedList),
  Command(Command),
  /// Command typed in a terminal (`riff play`): never deduplicated like a media key.
  Control(protocol::Control),
  /// Notification area menu: show or hide the window.
  ToggleWindow,
  /// Notification area menu: toggles "Always on top" of the main window.
  ToggleAlwaysOnTop,
  /// Notification area menu: toggles "Start with Windows".
  ToggleAutostart,
  /// The notification area icon could not be created: a hidden window must reappear.
  TrayUnavailable,
  /// The computer woke from sleep: the network may have changed, streams and failed covers are stale.
  Woke,
  /// Notification area menu: quit.
  Quit,
}

/// Time during which a command of the same group is ignored (`handleMediaCommand`).
pub const DEDUP_WINDOW: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
  PlayPause,
  Next,
  Previous,
  Stop,
}

impl Command {
  /// Deduplication group. Volumes and position have none: a repeated shortcut must act each time.
  fn group(self) -> Option<Group> {
    match self {
      Self::Toggle | Self::Play | Self::Pause => Some(Group::PlayPause),
      Self::Next => Some(Group::Next),
      Self::Previous => Some(Group::Previous),
      Self::Stop => Some(Group::Stop),
      Self::VolumeUp | Self::VolumeDown | Self::SeekTo(_) => None,
    }
  }
}

/// Ignores a command if the same group was just processed (media key received twice via two paths).
#[derive(Debug, Default)]
pub struct Dedup {
  last: Option<(Group, Instant)>,
}

impl Dedup {
  /// `true` if the command must be executed.
  pub fn accept(&mut self, command: Command, now: Instant) -> bool {
    let Some(group) = command.group() else {
      return true;
    };
    if let Some((previous, at)) = self.last
      && previous == group
      && now.saturating_duration_since(at) < DEDUP_WINDOW
    {
      return false;
    }
    self.last = Some((group, now));
    true
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn same_group_inside_the_window_is_dropped() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::Toggle, t0));
    assert!(!dedup.accept(Command::Toggle, t0 + Duration::from_millis(349)));
  }

  #[test]
  fn same_group_after_the_window_is_kept() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::Next, t0));
    assert!(dedup.accept(Command::Next, t0 + Duration::from_millis(350)));
  }

  #[test]
  fn toggle_play_and_pause_share_a_group() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::Play, t0));
    assert!(!dedup.accept(Command::Toggle, t0 + Duration::from_millis(10)));
    assert!(!dedup.accept(Command::Pause, t0 + Duration::from_millis(20)));
  }

  #[test]
  fn different_groups_do_not_block_each_other() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::Next, t0));
    assert!(dedup.accept(Command::Previous, t0 + Duration::from_millis(10)));
    assert!(dedup.accept(Command::Stop, t0 + Duration::from_millis(20)));
  }

  #[test]
  fn volume_and_seek_are_never_dropped() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::VolumeUp, t0));
    assert!(dedup.accept(Command::VolumeUp, t0));
    assert!(dedup.accept(Command::SeekTo(Duration::from_secs(3)), t0));
    assert!(dedup.accept(Command::SeekTo(Duration::from_secs(3)), t0));
  }

  #[test]
  fn a_dropped_command_does_not_extend_the_window() {
    let mut dedup = Dedup::default();
    let t0 = Instant::now();
    assert!(dedup.accept(Command::Toggle, t0));
    assert!(!dedup.accept(Command::Toggle, t0 + Duration::from_millis(300)));
    assert!(dedup.accept(Command::Toggle, t0 + Duration::from_millis(360)));
  }
}
