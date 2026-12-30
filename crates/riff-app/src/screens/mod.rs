//! Application screens.

pub mod album;
pub mod albums;
pub mod artist;
pub mod audio_window;
pub mod backdrop;
pub mod blind_test;
pub mod chrome;
pub mod code_editor;
pub mod common;
pub mod compact;
pub mod dev;
pub mod download;
pub mod expanded_player;
pub mod explore;
pub mod history;
pub mod home;
pub mod import;
pub mod jam_panel;
pub mod library;
pub mod liked;
pub mod listening;
pub mod lyrics;
pub mod manage;
pub mod mood;
pub mod offline;
pub mod playbar;
pub mod playlist_detail;
pub mod playlists;
pub mod plugins;
pub mod queue_panel;
pub mod right_panel;
pub mod rules_window;
pub mod search;
pub mod search_panel;
pub mod settings;
pub mod settings_system;
pub mod share_card;
pub mod shortcuts_window;
pub mod sidebar;
pub mod sound_panel;
pub mod starter;
pub mod theme_editor;
pub mod window_frame;

use crate::app::{App, Message};
use crate::i18n::I18n;
use iced::widget::{container, text};
use iced::{Element, Fill};
use serde::{Deserialize, Serialize};

/// Displayed screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Screen {
  /// A saved "queue", the page that no longer exists, opens here too.
  #[default]
  #[serde(alias = "queue")]
  Home,
  Search,
  Liked,
  Albums,
  Library,
  History,
  Playlists,
  Settings,
  /// Playlist detail, never remembered.
  PlaylistDetail,
  /// Album page, never remembered.
  Album,
  /// Artist page, never remembered.
  Artist,
  /// "Your listening", reached from the history. Never remembered.
  Listening,
  /// Blind test, reached from a playlist or the liked tracks. Never remembered.
  BlindTest,
  /// Development screen, behind `--dev`. Never remembered.
  Dev,
  /// Charts, moods and new albums.
  Explore,
  /// Page of a mood or of a genre, never remembered.
  Mood,
}

impl Screen {
  /// Riff's sidebar `nav-item` entries, in Riff's order.
  pub const NAV: [Self; 7] = [
    Self::Home,
    Self::Explore,
    Self::Liked,
    Self::Albums,
    Self::Library,
    Self::History,
    Self::Settings,
  ];

  /// Screens reached outside the bar: search bar and playlist drawer in Riff.
  pub const SECONDARY: [Self; 2] = [Self::Search, Self::Playlists];

  /// Screen title: English string, translation key.
  #[must_use]
  pub const fn title_key(self) -> &'static str {
    match self {
      Self::Home => "Home",
      Self::Search => "Search",
      Self::Liked => "Liked songs",
      Self::Albums => "Albums",
      Self::Library => "My files",
      Self::History => "History",
      Self::Playlists => "Playlists",
      Self::Settings => "Settings",
      Self::PlaylistDetail => "Playlist",
      Self::Album => "Album",
      Self::Artist => "Artist",
      Self::Listening => "Your listening",
      Self::BlindTest => "Blind test",
      Self::Dev => "Dev",
      Self::Explore => "Explore",
      Self::Mood => "Mood",
    }
  }

  /// Detail pages depend on what opened them: they are not reopened at launch.
  #[must_use]
  pub const fn is_remembered(self) -> bool {
    !matches!(
      self,
      Self::Dev
        | Self::PlaylistDetail
        | Self::Album
        | Self::Artist
        | Self::Listening
        | Self::BlindTest
        | Self::Mood
    )
  }

  /// View of a screen. `Dev` has its own view: `dev::view`.
  #[must_use]
  pub fn view(self, app: &App) -> Element<'_, Message> {
    match self {
      Self::Dev => shell(&app.i18n, self),
      Self::Home => home::view(app),
      Self::Search => search::view(app),
      Self::Liked => liked::view(app),
      Self::Albums => albums::view(app),
      Self::Library => library::view(app),
      Self::History => history::view(app),
      Self::Playlists => playlists::view(app),
      Self::Settings => settings::view(app),
      Self::PlaylistDetail => playlist_detail::view(app),
      Self::Album => album::view(app),
      Self::Artist => artist::view(app),
      Self::Listening => listening::view(app),
      Self::BlindTest => blind_test::view(app),
      Self::Explore => explore::view(app),
      Self::Mood => mood::view(app),
    }
  }
}

/// Empty shell: the translated title of the screen.
pub(crate) fn shell<'a>(i18n: &I18n, screen: Screen) -> Element<'a, Message> {
  container(text(i18n.t(screen.title_key())).size(28))
    .padding(32)
    .width(Fill)
    .height(Fill)
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::UI_KEYS;

  #[test]
  fn every_title_is_a_translation_key_of_the_shell() {
    for screen in Screen::NAV.into_iter().chain(Screen::SECONDARY) {
      assert!(
        UI_KEYS.contains(&screen.title_key()),
        "{}",
        screen.title_key()
      );
    }
  }

  #[test]
  fn the_sidebar_follows_the_order_of_riff() {
    let titles = Screen::NAV.map(Screen::title_key);
    assert_eq!(
      titles,
      [
        "Home",
        "Explore",
        "Liked songs",
        "Albums",
        "My files",
        "History",
        "Settings"
      ]
    );
  }
}
