//! "Liked tracks" view `#view-favorites` of Riff 44.1.1 (`index.html:634-663`, `app.js:12376-12399`,
//! `styles.css:1483-1493`, `1543-1570`): Riff's header has nothing visible (title, subtitle and sort menu
//! are hidden by `styles.css:1483-1488`).
//!
//! Deliberate deviation from Riff (requested by Hugo): the page is that of a playlist, `playlist_detail::liked_view`: shows
//! changeable, name and description editable, track count and duration, sort menu, "Play", "Shuffle",
//! "Download all" and "Export as JSON", search field, then the list. The page scrolls as one block.

use crate::app::{App, Message};
use iced::Element;

/// Offset of the list in the scrolling page: that of a playlist detail.
#[must_use]
pub fn list_top() -> f32 {
  super::playlist_detail::list_top()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  super::playlist_detail::liked_view(app)
}

#[cfg(test)]
mod tests {
  /// The list starts under the search field of the playlist header: 480 px at 1920 x 1080, page at 97 px.
  #[test]
  fn the_list_starts_where_a_playlist_list_does() {
    assert!(
      (super::list_top() + 97.0 - 480.0).abs() < 3.0,
      "{}",
      super::list_top()
    );
  }
}
