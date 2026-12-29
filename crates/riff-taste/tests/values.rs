//! The names written to disk, and the pages of neighbours.

use riff_taste::{DeviceKind, End, Moment, Origin, Page, SongId, Source, Video};
use serde_json::{from_value, json, to_value};

fn id(text: &str) -> SongId {
  SongId::new(text)
}

#[test]
fn the_names_on_disk_never_change() {
  let ends = [End::Ended, End::Next, End::Other, End::Stop, End::Error];
  assert_eq!(
    to_value(ends).unwrap(),
    json!(["ended", "next", "other", "stop", "error"])
  );
  let origins = [
    Origin::Chosen,
    Origin::List,
    Origin::Shuffle,
    Origin::Radio,
    Origin::ForYou,
    Origin::Now,
    Origin::Mix,
    Origin::Autoplay,
    Origin::Jam,
    Origin::Import,
  ];
  assert_eq!(
    to_value(origins).unwrap(),
    json!([
      "chosen", "list", "shuffle", "radio", "foryou", "now", "mix", "autoplay", "jam", "import"
    ])
  );
  let sources = [
    Source::Riff,
    Source::Takeout,
    Source::Spotify,
    Source::Lastfm,
    Source::Youtube,
  ];
  assert_eq!(
    to_value(sources).unwrap(),
    json!(["riff", "takeout", "spotify", "lastfm", "youtube"])
  );
  let kinds = [
    DeviceKind::Computer,
    DeviceKind::Phone,
    DeviceKind::Other,
    DeviceKind::Unknown,
  ];
  assert_eq!(
    to_value(kinds).unwrap(),
    json!(["computer", "phone", "other", "unknown"])
  );
  let videos = [Video::Audio, Video::Clip, Video::Upload];
  assert_eq!(
    to_value(videos).unwrap(),
    json!(["audio", "clip", "upload"])
  );
}

#[test]
fn an_unknown_name_is_an_error_and_not_a_guess() {
  assert_eq!(from_value::<End>(json!("ended")).unwrap(), End::Ended);
  assert!(from_value::<End>(json!("asleep")).is_err());
  assert!(from_value::<Origin>(json!("ForYou")).is_err());
}

#[test]
fn a_page_ranks_each_neighbour_once_and_never_its_own_song() {
  let page = Page::new(
    id("ytmusic:a"),
    7,
    [
      "ytmusic:a",
      "ytmusic:b",
      "ytmusic:c",
      "ytmusic:b",
      "ytmusic:d",
    ]
    .map(id),
  )
  .unwrap();
  assert_eq!(page.song(), &id("ytmusic:a"));
  assert_eq!(page.at_ms(), 7);
  assert_eq!(
    page.neighbours(),
    ["ytmusic:b", "ytmusic:c", "ytmusic:d"].map(id)
  );
}

#[test]
fn a_page_keeps_its_first_fifty_neighbours() {
  let page = Page::new(id("a"), 0, (0..80).map(|n| id(&format!("n{n}")))).unwrap();
  assert_eq!(page.neighbours().len(), 50);
  assert_eq!(page.neighbours().last(), Some(&id("n49")));
}

#[test]
fn a_page_without_a_neighbour_is_not_a_page() {
  assert_eq!(Page::new(id("a"), 0, []), None);
  assert_eq!(Page::new(id("a"), 0, [id("a"), id("a")]), None);
}

#[test]
fn the_hour_and_the_day_are_the_local_ones() {
  // 2026-12-29 at 00:30 in Paris.
  let night = Moment {
    ms: 1_798_500_600_000,
    offset_minutes: 60,
  };
  assert_eq!(night.hour(), 0);
  assert_eq!(night.day(4), 20_815);
  assert_eq!(night.weekday(4), 0);
  assert_eq!(night.day(0), 20_816);
  assert_eq!(night.weekday(0), 1);
  let west = Moment {
    ms: 1_798_509_600_000,
    offset_minutes: -300,
  };
  assert_eq!(west.hour(), 21);
}

#[test]
fn a_moment_out_of_reach_does_not_panic() {
  for ms in [i64::MIN, i64::MAX] {
    for offset_minutes in [i16::MIN, i16::MAX] {
      let moment = Moment { ms, offset_minutes };
      assert!(moment.hour() < 24);
      assert!(moment.weekday(4) < 7);
    }
  }
}
