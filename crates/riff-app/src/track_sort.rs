//! Sorting of track lists (`track-sort.js`).

use crate::library_search::fold;
use crate::user_data::{SortMode, Track};
use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

/// What a list is sorted by: one row of the sort menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
  Manual,
  Added,
  Title,
  Artist,
  Album,
  Duration,
}

impl SortKey {
  pub const ALL: [Self; 6] = [
    Self::Manual,
    Self::Added,
    Self::Title,
    Self::Artist,
    Self::Album,
    Self::Duration,
  ];
}

impl SortMode {
  #[must_use]
  pub const fn key(self) -> SortKey {
    match self {
      Self::Manual => SortKey::Manual,
      Self::AddedDesc | Self::AddedAsc => SortKey::Added,
      Self::TitleAsc | Self::TitleDesc => SortKey::Title,
      Self::ArtistAsc | Self::ArtistDesc => SortKey::Artist,
      Self::AlbumAsc | Self::AlbumDesc => SortKey::Album,
      Self::DurationAsc | Self::DurationDesc => SortKey::Duration,
    }
  }

  #[must_use]
  pub const fn descending(self) -> bool {
    matches!(
      self,
      Self::AddedDesc | Self::TitleDesc | Self::ArtistDesc | Self::AlbumDesc | Self::DurationDesc
    )
  }

  /// What a press on the menu row of `key` chooses: its first direction (newest, A to Z, shortest), or the other one
  /// when it is the chosen one already.
  #[must_use]
  pub const fn pressed(self, key: SortKey) -> Self {
    match (key, self) {
      (SortKey::Manual, _) => Self::Manual,
      (SortKey::Added, Self::AddedDesc) => Self::AddedAsc,
      (SortKey::Added, _) => Self::AddedDesc,
      (SortKey::Title, Self::TitleAsc) => Self::TitleDesc,
      (SortKey::Title, _) => Self::TitleAsc,
      (SortKey::Artist, Self::ArtistAsc) => Self::ArtistDesc,
      (SortKey::Artist, _) => Self::ArtistAsc,
      (SortKey::Album, Self::AlbumAsc) => Self::AlbumDesc,
      (SortKey::Album, _) => Self::AlbumAsc,
      (SortKey::Duration, Self::DurationAsc) => Self::DurationDesc,
      (SortKey::Duration, _) => Self::DurationAsc,
    }
  }
}

/// A text as it sorts, without case nor accents; `None` when there is none.
fn sort_text(text: Option<&str>) -> Option<String> {
  let text = text?.trim();
  let folded = fold(text);
  if folded.is_empty() {
    // Punctuation only, as the band "!!!": still a name.
    (!text.is_empty()).then(|| text.to_lowercase())
  } else {
    Some(folded)
  }
}

/// Orders by the first part of the key, the tracks without one last in both directions, then by the second part,
/// ascending. Stable.
fn sort_by_parts<K: Ord, T: Ord>(
  order: &mut [usize],
  descending: bool,
  key: impl Fn(usize) -> (Option<K>, T),
) {
  let mut keyed: Vec<(usize, Option<K>, T)> = order
    .iter()
    .map(|&index| {
      let (first, then) = key(index);
      (index, first, then)
    })
    .collect();
  keyed.sort_by(|a, b| {
    let first = match (&a.1, &b.1) {
      (Some(a), Some(b)) if descending => b.cmp(a),
      (Some(a), Some(b)) => a.cmp(b),
      (Some(_), None) => Ordering::Less,
      (None, Some(_)) => Ordering::Greater,
      (None, None) => Ordering::Equal,
    };
    first.then_with(|| a.2.cmp(&b.2))
  });
  for (slot, (index, ..)) in order.iter_mut().zip(keyed) {
    *slot = index;
  }
}

/// Display order: indices into `tracks`. Without a date, a track counts as the oldest; without a text or a duration,
/// it goes last; with equal keys, the order is kept.
#[must_use]
pub fn sorted_indices(tracks: &[Track], mode: SortMode) -> Vec<usize> {
  let mut order: Vec<usize> = (0..tracks.len()).collect();
  let added = |index: usize| tracks[index].added_at.unwrap_or(0);
  let title = |index: usize| sort_text(tracks[index].title.as_deref());
  let artist = |index: usize| sort_text(tracks[index].artist.as_deref());
  let album = |index: usize| sort_text(tracks[index].album.as_deref());
  let descending = mode.descending();
  match mode.key() {
    SortKey::Manual => {}
    SortKey::Added if descending => order.sort_by_key(|&index| Reverse(added(index))),
    SortKey::Added => order.sort_by_key(|&index| added(index)),
    SortKey::Title => sort_by_parts(&mut order, descending, |index| (title(index), ())),
    // The songs of one artist by album, then by title, both from A: a missing one last.
    SortKey::Artist => sort_by_parts(&mut order, descending, |index| {
      let last = |text: Option<String>| (text.is_none(), text);
      (artist(index), (last(album(index)), last(title(index))))
    }),
    SortKey::Album => sort_by_parts(&mut order, descending, |index| (album(index), ())),
    // The bits of positive numbers sort as the numbers do.
    SortKey::Duration => sort_by_parts(&mut order, descending, |index| {
      let seconds = tracks[index].duration;
      let known = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0);
      (known.map(f64::to_bits), ())
    }),
  }
  order
}

/// Last order of a list sorted by its texts or durations: a change that leaves them alone (volume, history) does not
/// sort thousands of tracks again.
#[derive(Debug, Clone, Default)]
pub struct SortCache {
  print: Option<u64>,
  order: Vec<usize>,
  #[cfg(test)]
  runs: u32,
}

impl SortCache {
  /// [`sorted_indices`], computed again only when what it reads changed.
  pub fn sorted(&mut self, tracks: &[Track], mode: SortMode) -> Vec<usize> {
    if matches!(mode.key(), SortKey::Manual | SortKey::Added) {
      return sorted_indices(tracks, mode);
    }
    let mut hasher = DefaultHasher::new();
    (mode.key() as u8, mode.descending(), tracks.len()).hash(&mut hasher);
    for track in tracks {
      match mode.key() {
        SortKey::Title => track.title.hash(&mut hasher),
        SortKey::Artist => (&track.artist, &track.album, &track.title).hash(&mut hasher),
        SortKey::Album => track.album.hash(&mut hasher),
        _ => track.duration.map(f64::to_bits).hash(&mut hasher),
      }
    }
    let print = Some(hasher.finish());
    if self.print != print {
      self.print = print;
      self.order = sorted_indices(tracks, mode);
      #[cfg(test)]
      {
        self.runs += 1;
      }
    }
    self.order.clone()
  }
}

/// Dates the tracks that lack `addedAt`: favorites `newest_first`, playlists the most recent tracks.
/// Returns `true` if a track changed.
pub fn backfill_added_at(tracks: &mut [Track], newest_first: bool, now_ms: i64) -> bool {
  let len = tracks.len() as i64;
  let mut changed = false;
  for (index, track) in (0_i64..).zip(tracks.iter_mut()) {
    if track.added_at.is_none() {
      let age = if newest_first { index } else { len - index };
      track.added_at = Some(now_ms - age * 1000);
      changed = true;
    }
  }
  changed
}

/// The order of `tracks`, to give it back with [`restore`].
pub fn ids(tracks: &[Track]) -> Vec<Option<String>> {
  tracks.iter().map(|track| track.id.clone()).collect()
}

/// Puts `tracks` back in the order of `ids`. A track added since goes last.
pub fn restore(tracks: &mut [Track], ids: &[Option<String>]) {
  let mut places: HashMap<Option<&str>, usize> = HashMap::new();
  for (place, id) in ids.iter().enumerate() {
    places.entry(id.as_deref()).or_insert(place);
  }
  tracks.sort_by_key(|track| {
    let place = places.get(&track.id.as_deref());
    place.copied().unwrap_or(usize::MAX)
  });
}

/// Moves an item, like the drag and drop of `enableTrackSort`.
pub fn move_item<T>(list: &mut Vec<T>, from: usize, to: usize) -> bool {
  if from == to || from >= list.len() || to >= list.len() {
    return false;
  }
  let moved = list.remove(from);
  list.insert(to, moved);
  true
}

/// New index of a list item after `move_item(from, to)`.
#[must_use]
pub const fn remap_after_move(index: usize, from: usize, to: usize) -> usize {
  if index == from {
    to
  } else if from < to && index > from && index <= to {
    index - 1
  } else if from > to && index >= to && index < from {
    index + 1
  } else {
    index
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const NOW: i64 = 1_800_000_000_000;

  fn track(id: &str, added_at: Option<i64>) -> Track {
    Track {
      id: Some(id.to_string()),
      added_at,
      ..Track::default()
    }
  }

  fn dated(id: &str, added_at: i64) -> Track {
    track(id, Some(added_at))
  }

  fn plain(id: &str) -> Track {
    track(id, None)
  }

  fn ids(tracks: &[Track], mode: SortMode) -> Vec<String> {
    sorted_indices(tracks, mode)
      .into_iter()
      .map(|index| tracks[index].id.clone().unwrap())
      .collect()
  }

  #[test]
  fn manual_order_keeps_the_stored_order() {
    let list = [dated("b", 3), dated("a", 1), dated("c", 2)];
    assert_eq!(ids(&list, SortMode::Manual), ["b", "a", "c"]);
  }

  #[test]
  fn date_added_newest_first() {
    let list = [dated("old", 1), dated("new", 3), dated("mid", 2)];
    assert_eq!(ids(&list, SortMode::AddedDesc), ["new", "mid", "old"]);
  }

  #[test]
  fn date_added_oldest_first() {
    let list = [dated("old", 1), dated("new", 3), dated("mid", 2)];
    assert_eq!(ids(&list, SortMode::AddedAsc), ["old", "mid", "new"]);
  }

  #[test]
  fn tracks_without_a_timestamp_count_as_oldest_and_keep_their_order() {
    let list = [plain("plain-b"), dated("dated", 5), plain("plain-a")];
    assert_eq!(
      ids(&list, SortMode::AddedDesc),
      ["dated", "plain-b", "plain-a"]
    );
  }

  #[test]
  fn sorting_does_not_mutate_the_input_list() {
    let list = [dated("a", 1), dated("b", 2)];
    let before = list.clone();
    let _ = sorted_indices(&list, SortMode::AddedDesc);
    assert_eq!(list, before);
  }

  fn song(id: &str, title: &str, artist: &str, album: &str, duration: f64) -> Track {
    let text = |value: &str| (!value.is_empty()).then(|| value.to_string());
    Track {
      id: Some(id.to_string()),
      title: text(title),
      artist: text(artist),
      album: text(album),
      duration: (duration > 0.0).then_some(duration),
      ..Track::default()
    }
  }

  /// Accents, case, a missing album and a missing duration, and two equal titles.
  fn songs() -> [Track; 5] {
    [
      song("zoe", "Zoé", "abba", "Beta", 90.0),
      song("eclair", "éclair", "Émile", "", 3700.0),
      song("apple", "apple", "ABBA", "alpha", 0.0),
      song("echo", "Echo", "Emile", "Gamma", 200.0),
      song("apple2", "Apple", "Zed", "Alpha", 90.0),
    ]
  }

  #[test]
  fn titles_sort_without_case_nor_accents_and_equal_ones_keep_their_order() {
    let list = songs();
    assert_eq!(
      ids(&list, SortMode::TitleAsc),
      ["apple", "apple2", "echo", "eclair", "zoe"]
    );
    assert_eq!(
      ids(&list, SortMode::TitleDesc),
      ["zoe", "eclair", "echo", "apple", "apple2"]
    );
  }

  #[test]
  fn artists_sort_then_by_album_and_title() {
    let list = songs();
    // ABBA: "alpha" before "Beta". Emile: "Gamma" before the track without an album.
    assert_eq!(
      ids(&list, SortMode::ArtistAsc),
      ["apple", "zoe", "echo", "eclair", "apple2"]
    );
    // Only the artists turn around: the songs of one artist keep their albums in order.
    assert_eq!(
      ids(&list, SortMode::ArtistDesc),
      ["apple2", "echo", "eclair", "apple", "zoe"]
    );
  }

  #[test]
  fn a_track_without_album_or_duration_is_last_in_both_directions() {
    let list = songs();
    assert_eq!(
      ids(&list, SortMode::AlbumAsc),
      ["apple", "apple2", "zoe", "echo", "eclair"]
    );
    assert_eq!(
      ids(&list, SortMode::AlbumDesc),
      ["echo", "zoe", "apple", "apple2", "eclair"]
    );
    assert_eq!(
      ids(&list, SortMode::DurationAsc),
      ["zoe", "apple2", "echo", "eclair", "apple"]
    );
    assert_eq!(
      ids(&list, SortMode::DurationDesc),
      ["eclair", "echo", "zoe", "apple2", "apple"]
    );
  }

  #[test]
  fn a_press_chooses_the_first_direction_then_turns_it_around() {
    use SortKey::{Added, Album, Artist, Duration, Manual, Title};
    let first = [Manual, Added, Title, Artist, Album, Duration].map(|key| {
      let mode = SortMode::Manual.pressed(key);
      (mode, mode.pressed(key))
    });
    assert_eq!(
      first,
      [
        (SortMode::Manual, SortMode::Manual),
        (SortMode::AddedDesc, SortMode::AddedAsc),
        (SortMode::TitleAsc, SortMode::TitleDesc),
        (SortMode::ArtistAsc, SortMode::ArtistDesc),
        (SortMode::AlbumAsc, SortMode::AlbumDesc),
        (SortMode::DurationAsc, SortMode::DurationDesc),
      ]
    );
    assert_eq!(SortMode::TitleDesc.pressed(Title), SortMode::TitleAsc);
    assert_eq!(SortMode::TitleDesc.pressed(Added), SortMode::AddedDesc);
  }

  #[test]
  fn a_sort_by_text_runs_again_only_when_the_texts_it_reads_change() {
    let mut list = songs().to_vec();
    let mut cache = SortCache::default();
    let mut check = |list: &[Track], mode, runs| {
      assert_eq!(cache.sorted(list, mode), sorted_indices(list, mode));
      assert_eq!(cache.runs, runs, "{mode:?}");
    };
    check(&list, SortMode::TitleAsc, 1);
    list[0].added_at = Some(NOW);
    list[0].duration = Some(1.0);
    check(&list, SortMode::TitleAsc, 1);
    list[0].title = Some("aardvark".to_string());
    check(&list, SortMode::TitleAsc, 2);
    check(&list, SortMode::TitleDesc, 3);
    list.pop();
    check(&list, SortMode::TitleDesc, 4);
    // Cheap sorts are not kept.
    check(&list, SortMode::Manual, 4);
    check(&list, SortMode::AddedAsc, 4);
  }

  #[test]
  fn backfill_dates_untimestamped_tracks_so_newest_first_keeps_their_current_order() {
    let mut list = [plain("first"), plain("second"), plain("third")];
    backfill_added_at(&mut list, true, NOW);
    assert!(list.iter().all(|t| t.added_at.is_some()));
    assert_eq!(
      ids(&list, SortMode::AddedDesc),
      ["first", "second", "third"]
    );
    assert_eq!(ids(&list, SortMode::AddedAsc), ["third", "second", "first"]);
  }

  #[test]
  fn backfill_dates_playlists_so_the_last_track_is_treated_as_the_newest() {
    let mut list = [plain("first"), plain("second"), plain("third")];
    backfill_added_at(&mut list, false, NOW);
    assert_eq!(
      ids(&list, SortMode::AddedDesc),
      ["third", "second", "first"]
    );
  }

  #[test]
  fn backfill_leaves_existing_timestamps_alone() {
    let mut list = [dated("old", 1), plain("plain"), dated("new", 9)];
    backfill_added_at(&mut list, true, NOW);
    assert_eq!(list[0].added_at, Some(1));
    assert_eq!(list[2].added_at, Some(9));
    assert!(list[1].added_at.is_some());
  }

  #[test]
  fn backfill_reports_no_change_when_every_track_is_already_dated() {
    let mut list = [dated("a", 1), dated("b", 2)];
    assert!(!backfill_added_at(&mut list, true, NOW));
    let mut undated = [plain("a")];
    assert!(backfill_added_at(&mut undated, true, NOW));
  }

  #[test]
  fn moving_down_and_up_reorders_the_list() {
    let mut list = vec!["a", "b", "c", "d"];
    assert!(move_item(&mut list, 0, 2));
    assert_eq!(list, ["b", "c", "a", "d"]);
    assert!(move_item(&mut list, 3, 0));
    assert_eq!(list, ["d", "b", "c", "a"]);
  }

  #[test]
  fn an_invalid_move_changes_nothing() {
    let mut list = vec!["a", "b"];
    assert!(!move_item(&mut list, 1, 1));
    assert!(!move_item(&mut list, 5, 0));
    assert!(!move_item(&mut list, 0, 5));
    assert_eq!(list, ["a", "b"]);
  }

  #[test]
  fn indices_follow_the_move() {
    assert_eq!(remap_after_move(1, 1, 3), 3);
    assert_eq!(remap_after_move(2, 1, 3), 1);
    assert_eq!(remap_after_move(3, 1, 3), 2);
    assert_eq!(remap_after_move(0, 1, 3), 0);
    assert_eq!(remap_after_move(4, 1, 3), 4);
    assert_eq!(remap_after_move(1, 3, 1), 2);
    assert_eq!(remap_after_move(2, 3, 1), 3);
    assert_eq!(remap_after_move(3, 3, 1), 1);
  }
}
