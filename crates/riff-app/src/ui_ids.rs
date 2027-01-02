//! Widget names for the headless UI driver (`tests/support/drive.rs`).
//!
//! Icon buttons are SVG: `iced_selector` finds them neither by text nor by content. With the `ui-ids` cargo feature,
//! [`named`] and [`named_key`] wrap a control in a `container` carrying a `widget::Id`, which the driver selects.
//! Without the feature both return the element untouched: the release binary is the same. A container takes the size
//! hint of its content, so the layout does not change (proved by rendering `ui_snapshots` with and without the feature).
//! A name is unique per screen, except where the same helper builds the control in two places (the playback bar of
//! the main window and the one of the expanded player): the first one in tree order is the one on screen.
//!
//! Names (kebab-case, stable):
//! - Sidebar: `nav-home`, `nav-explore`, `nav-history`, `nav-files`, `sidebar-settings`, `sidebar-new-playlist`. Collapsed
//!   sidebar: `rail-<screen>` (`rail-home`, `rail-liked`, `rail-settings`...), `rail-new-playlist`.
//! - Window chrome: `top-mini-player`, `window-minimize`, `window-maximize`, `window-close`, `top-search-clear`,
//!   `top-platform-<id>` (`ytmusic`, `soundcloud`, `youtube`).
//! - Playback bar: `bar-shuffle`, `bar-previous`, `bar-play`, `bar-next`, `bar-repeat`, `bar` (the whole of it),
//!   `bar-title` (cover, title and artist), `bar-like`, `bar-dislike`, `bar-jam`, `bar-queue`, `bar-lyrics`, `bar-sound`, `bar-mute`,
//!   and `bar-more` (expanded player only).
//! - Row of tracks under the pointer: `row-like-<n>`, `<n>` being its place in the list.
//! - Row of cards: `row-back-<row>` and `row-forward-<row>`, `<row>` being `home-songs`, `explore-chart`, `albums`...
//! - Audio window: `sound-window`, `sound-close`.
//! - Equalizer: `eq-curve-<curve>` (`eq-curve-night`...), and per band `eq-band-<n>`, from 0 (gain, slider, frequency).
//! - Home: `home-radio`, `home-discovery` and `home-refresh` ("For you"), `home-now-refresh` ("Right now"), `card-play` (card under the pointer). Card of a new listener: `starter-close`, `starter-field`,
//!   `starter-search`, and `starter-remove-<n>` per picked artist, from 0.
//! - Notice of a newer version on the home: `update-notice` (the card), `update-close`.
//! - Explore page: `explore-country` (list of countries), and `explore-mood-<n>` per tile, from 0.
//! - Sound of the track: `track-pill-<preset>` (`track-pill-p-slowed`...), `track-pin` ("Sound"), `track-sound` (expanded player).
//! - Right column: `side-panel` (the whole column), `side-tab-next`, `side-tab-lyrics`, `side-tab-jam`, `side-close`, `lyrics-edit`, `lyrics-sync`,
//!   `lyrics-translate`, `lyrics-fullscreen`, `lyrics-share`. "Next up": `next-refresh`, and per queue index `next-remove-<n>` (row
//!   under the pointer) and `next-manual-<n>` (mark of an addition by hand).
//! - Full-screen view: `tvk-vocals`.
//! - Expanded player: `expanded-views` (its four views), `expanded-tab-next`, `expanded-tab-lyrics`, `expanded-tab-sound`,
//!   `expanded-tab-jam`.
//! - Panels: `panel-collapse`. Jam host: `jam-copy-link`, `jam-discord` (switch),
//!   `jam-kick-<id>` ("Remove" of a guest).
//! - Notification that offers to undo a removal: `toast-undo`.
//! - Search panel: `search-row-<n>` (lines from the top, from 0), `search-open-list`, `search-allow`, `search-deny`.
//! - "Your listening" page: `listening-back`.
//! - "Where did you mostly listen?" of a history import: `listens-computer`, `listens-phone`, `listens-both`.
//! - Artist page: `show-all-songs`, `show-all-videos`, `show-all-albums`, `show-all-singles`.
//! - "Available offline" of a playlist and of the liked tracks: `list-offline`.
//! - "..." button of a whole list (album, artist, playlist, liked tracks, local files, history): `list-more`.
//! - Album page: back arrow `album-back`, heart `album-save`.
//! - Search results: `search-top` (card of the best result), `search-top-play`, `search-top-other` ("Radio" or "View page"), and
//!   `search-all-<tab>` ("Show all" of a section).
//! - Version window: `version-<rank>`, from 0.
//! - "Playlists" page: `playlists-create`, `playlists-smart`. "Create playlist" window: `create-smart`. Page of a smart playlist: `playlist-edit-rules`.
//! - Editor of a smart playlist: `rules-preset-<n>` (new one only, from 0), `rules-match`, `rules-sort`, `rules-limit`, `rules-add`, `rules-cancel`,
//!   `rules-save`, and per line, from 0, `rules-kind-<n>`, `rules-value-<n>`, `rules-remove-<n>`.
//! - "Create an image" window: `share-preview`, `share-no-lyrics` (box), and `share-line-<n>` per offered line.
//! - Download window: `download-again` (switch of "Download all").
//! - Settings: `settings-close`, `proxy-switch`, `ytm-daily-switch`, `immersive-glass`, and one pick list per setting,
//!   `settings-<key>` (`settings-ui-font`, `settings-ui-lang`, `settings-audio-quality`,
//!   `settings-blur-reference-width`...).
//!
//! Not named: controls with a visible label (found by text) and the controls repeated per row of a list (remove,
//! move up or down, unblock).

use iced::Element;
#[cfg(feature = "ui-ids")]
use iced::widget::container;
use std::fmt::Debug;

/// Gives `element` the name `id`.
#[cfg(feature = "ui-ids")]
pub fn named<'a, M: 'a>(id: &'static str, element: impl Into<Element<'a, M>>) -> Element<'a, M> {
  container(element).id(id).into()
}

/// Gives `element` the name `id`. Without the `ui-ids` feature: the element itself.
#[cfg(not(feature = "ui-ids"))]
pub fn named<'a, M: 'a>(_id: &'static str, element: impl Into<Element<'a, M>>) -> Element<'a, M> {
  element.into()
}

/// Gives `element` the name `<prefix>-<key>`, `key` (a `Debug` value, or a label) written in kebab-case.
#[cfg(feature = "ui-ids")]
pub fn named_key<'a, M: 'a>(
  prefix: &'static str,
  key: &impl Debug,
  element: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
  container(element)
    .id(format!("{prefix}-{}", kebab(&format!("{key:?}"))))
    .into()
}

/// Gives `element` the name `<prefix>-<key>`. Without the `ui-ids` feature: the element itself.
#[cfg(not(feature = "ui-ids"))]
pub fn named_key<'a, M: 'a>(
  _prefix: &'static str,
  _key: &impl Debug,
  element: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
  element.into()
}

/// `UiFont` and `"Blur reference width"` (with its quotes, as `Debug` writes it) give `ui-font` and
/// `blur-reference-width`.
#[cfg(feature = "ui-ids")]
fn kebab(text: &str) -> String {
  let mut out = String::new();
  let mut previous_lower = false;
  for c in text.chars() {
    if c.is_ascii_alphanumeric() {
      if c.is_ascii_uppercase() && previous_lower {
        out.push('-');
      }
      out.push(c.to_ascii_lowercase());
      previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
    } else {
      if !out.is_empty() && !out.ends_with('-') {
        out.push('-');
      }
      previous_lower = false;
    }
  }
  out.trim_end_matches('-').to_string()
}

#[cfg(all(test, feature = "ui-ids"))]
mod tests {
  use super::kebab;

  #[test]
  fn names_are_kebab_case() {
    assert_eq!(kebab("UiFont"), "ui-font");
    assert_eq!(kebab("\"Blur reference width\""), "blur-reference-width");
    assert_eq!(kebab("BarVizPos"), "bar-viz-pos");
    assert_eq!(kebab("Home"), "home");
  }
}
