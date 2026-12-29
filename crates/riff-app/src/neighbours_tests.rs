use super::*;
use crate::app::{App, Effect, Message};
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::ui::{ReplyTag, UiMessage};
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_core::events::CoreEvent;
use riff_core::services::ytm_radio::{Kind, Listed};
use serde_json::json;

/// 2026-12-29 at 08:00 in Paris.
const START: i64 = 1_798_527_600_000;
const DAY: i64 = 24 * 3_600_000;

fn moment(ms: i64) -> Moment {
  Moment {
    ms,
    offset_minutes: 60,
  }
}

fn day(days: i64) -> Moment {
  moment(START + days * DAY)
}

fn video(n: usize) -> String {
  format!("video{n:06}")
}

fn id(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:{}", video(n)))
}

fn listed(n: usize) -> Listed {
  Listed {
    id: video(n),
    title: format!("Invented {n}"),
    artist: format!("Painter {n} & Sculptor"),
    album: Some("Invented album".to_string()),
    seconds: Some(200),
    year: Some(2020),
    kind: Some(Kind::Upload),
    cover: format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", video(n)),
  }
}

/// The page of the radio of `seed`: the song itself, then `neighbours`.
fn panel(seed: usize, neighbours: std::ops::Range<usize>) -> Panel {
  Panel {
    seed: Some(video(seed)),
    lyrics: Some(true),
    songs: std::iter::once(seed)
      .chain(neighbours)
      .map(listed)
      .collect(),
  }
}

fn track(n: usize) -> Track {
  Track {
    id: Some(video(n)),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {n}")),
    duration: Some(200.0),
    platform: Some("youtube".to_string()),
    ..Track::default()
  }
}

fn reserve() -> Reserve {
  Reserve {
    loaded: true,
    ..Reserve::default()
  }
}

fn app() -> App {
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData::default());
  app.clock = Clock::fixed(START, 60);
  app.reserve.loaded = true;
  app
}

fn asked(effects: &[Effect]) -> Vec<String> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::AskNeighbours(_, video) => Some(video.clone()),
      _ => None,
    })
    .collect()
}

fn covers(effects: &[Effect]) -> Option<&[String]> {
  effects.iter().find_map(|effect| match effect {
    Effect::KeepCovers(urls) => Some(urls.as_slice()),
    _ => None,
  })
}

fn writes(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| matches!(effect, Effect::WriteReserve(..)))
    .count()
}

fn answer(app: &mut App, n: usize, result: Result<Panel, NoPage>) -> Vec<Effect> {
  app.update(Message::Neighbours(Reply::Page(
    id(n),
    result.map(Arc::new),
  )))
}

#[test]
fn a_page_is_due_once_then_again_after_ninety_days() {
  let mut reserve = reserve();
  assert!(reserve.page_due(&id(1), day(0)));
  reserve.receive(&panel(1, 2..5), day(0));
  assert!(!reserve.page_due(&id(1), day(0)));
  assert!(!reserve.page_due(&id(1), day(90)));
  assert!(reserve.page_due(&id(1), day(91)));
}

#[test]
fn a_title_being_asked_is_not_asked_twice() {
  let mut reserve = reserve();
  reserve.asked(&id(1));
  assert!(!reserve.page_due(&id(1), day(0)));
  assert!(reserve.answered(&id(1)));
  assert!(reserve.page_due(&id(1), day(0)));
  assert!(!reserve.answered(&id(1)), "nothing is waiting any more");
}

#[test]
fn a_title_without_a_page_is_tried_once_a_day_three_times_then_waits_ninety_days() {
  let mut reserve = reserve();
  for tried in [0, 1, 2] {
    assert!(reserve.page_due(&id(1), day(tried)), "day {tried}");
    reserve.no_page(&id(1), day(tried));
    assert!(!reserve.page_due(&id(1), day(tried)), "once a day");
  }
  assert!(!reserve.page_due(&id(1), day(3)));
  assert!(!reserve.page_due(&id(1), day(91)));
  assert!(reserve.page_due(&id(1), day(92)));
  reserve.no_page(&id(1), day(92));
  assert!(reserve.page_due(&id(1), day(93)), "three tries again");
}

#[test]
fn a_network_failure_is_no_empty_page_and_is_not_asked_again_that_day() {
  let mut reserve = reserve();
  for n in 1..=5 {
    reserve.failed(&id(n), day(0));
  }
  assert!(!reserve.paused(day(0)));
  assert!(!reserve.page_due(&id(1), day(0)));
  assert!(reserve.page_due(&id(1), day(1)));
}

#[test]
fn three_titles_in_a_row_without_a_page_pause_until_the_next_day() {
  let mut reserve = reserve();
  reserve.no_page(&id(1), day(0));
  reserve.no_page(&id(2), day(0));
  assert!(!reserve.paused(day(0)));
  reserve.no_page(&id(3), day(0));
  assert!(reserve.paused(day(0)));
  assert!(!reserve.paused(day(1)));
}

#[test]
fn the_pause_follows_the_local_day() {
  let mut reserve = reserve();
  // 23:00 in Paris.
  let evening = moment(START + 15 * 3_600_000);
  for n in 1..=3 {
    reserve.no_page(&id(n), evening);
  }
  assert!(reserve.paused(moment(evening.ms + 3_500_000)));
  assert!(!reserve.paused(moment(evening.ms + 3_700_000)));
}

#[test]
fn a_received_page_ends_the_streak() {
  let mut reserve = reserve();
  reserve.no_page(&id(1), day(0));
  reserve.no_page(&id(2), day(0));
  reserve.receive(&panel(3, 4..6), day(0));
  reserve.no_page(&id(4), day(0));
  assert!(!reserve.paused(day(0)));
}

#[test]
fn a_page_with_nothing_beside_the_song_records_nothing() {
  let mut reserve = reserve();
  reserve.receive(&panel(1, 0..0), day(0));
  assert_eq!(reserve.songs().count(), 0);
  assert_eq!(reserve.pages().count(), 0);
  assert!(reserve.page_due(&id(1), day(0)));
}

#[test]
fn a_date_in_the_future_reads_as_today() {
  let dir = TempDir::new("neighbours future");
  let path = dir.join(FILE_NAME);
  let mut reserve = reserve();
  reserve.receive(&panel(1, 2..4), day(400));
  reserve.lost(&id(9), day(400));
  reserve.no_page(&id(5), day(400));
  std::fs::write(&path, reserve.to_json()).expect("file");
  let read = Reserve::load(&path, day(0).ms);
  assert!(!read.page_due(&id(1), day(0)));
  assert!(read.page_due(&id(1), day(91)));
  assert!(!read.page_due(&id(5), day(0)));
  assert!(read.page_due(&id(5), day(1)));
  assert!(read.is_lost(&id(9), day(29)));
  assert!(!read.is_lost(&id(9), day(31)));
}

#[test]
fn a_lost_title_comes_back_after_thirty_days() {
  let mut reserve = reserve();
  reserve.lost(&id(1), day(0));
  assert!(reserve.is_lost(&id(1), day(29)));
  assert!(!reserve.is_lost(&id(1), day(30)));
}

#[test]
fn three_losses_in_a_row_are_an_outage_and_mark_nothing() {
  let mut reserve = reserve();
  reserve.lost(&id(1), day(0));
  reserve.lost(&id(1), day(0));
  reserve.lost(&id(2), day(0));
  assert!(reserve.is_lost(&id(2), day(0)));
  reserve.lost(&id(3), day(0));
  reserve.lost(&id(4), day(0));
  for n in 1..=4 {
    assert!(!reserve.is_lost(&id(n), day(0)), "{n}");
  }
  reserve.sounded();
  reserve.lost(&id(5), day(0));
  assert!(reserve.is_lost(&id(5), day(0)));
}

#[test]
fn a_title_that_plays_between_two_losses_keeps_them() {
  let mut reserve = reserve();
  reserve.lost(&id(1), day(0));
  reserve.lost(&id(2), day(0));
  reserve.sounded();
  reserve.lost(&id(3), day(0));
  for n in 1..=3 {
    assert!(reserve.is_lost(&id(n), day(0)), "{n}");
  }
}

#[test]
fn the_oldest_never_heard_description_leaves_first() {
  let mut reserve = reserve();
  reserve.describe(&[track(1), track(2)], day(0));
  reserve.played(&id(1));
  let filler: Vec<Track> = (10..10 + MAX_SONGS - 2).map(track).collect();
  reserve.describe(&filler, day(1));
  assert_eq!(reserve.songs().count(), MAX_SONGS);
  reserve.describe(&[track(3)], day(2));
  assert_eq!(reserve.songs().count(), MAX_SONGS);
  let has = |reserve: &Reserve, n| reserve.songs().any(|song| song.id == id(n));
  assert!(has(&reserve, 1), "heard");
  assert!(!has(&reserve, 2), "the oldest never heard");
  assert!(has(&reserve, 3));
}

#[test]
fn heard_descriptions_leave_oldest_first_once_no_other_is_left() {
  let mut file = reserve();
  file.describe(&[track(1)], day(0));
  let filler: Vec<Track> = (10..10 + MAX_SONGS - 1).map(track).collect();
  file.describe(&filler, day(1));
  file.played(&id(1));
  for song in &filler {
    file.played(&SongId::new(&song.canonical_id("ytmusic")));
  }
  let mut live = Reserve::default();
  live.describe(&[track(2)], day(2));
  live.played(&id(2));
  live.adopt(file);
  assert_eq!(live.songs().count(), MAX_SONGS);
  assert!(live.songs().all(|song| song.id != id(1)));
  assert!(live.songs().any(|song| song.id == id(2)));
}

#[test]
fn the_oldest_page_leaves_first_and_its_ids_stay_cited() {
  let mut reserve = reserve();
  for n in 0..=MAX_PAGES {
    reserve.receive(&panel(n, 100_000..100_001), moment(START + n as i64));
  }
  assert_eq!(reserve.pages().count(), MAX_PAGES);
  assert!(reserve.pages().all(|page| *page.song() != id(0)));
}

#[test]
fn songs_and_pages_are_handed_to_the_engine() {
  let mut reserve = reserve();
  reserve.receive(&panel(1, 2..4), day(0));
  let song = reserve.songs().find(|song| song.id == id(2)).expect("song");
  assert_eq!(song.title, "Invented 2");
  assert_eq!(song.artists, ["Painter 2", "Sculptor"]);
  assert_eq!(song.seconds, Some(200));
  assert_eq!(song.year, Some(2020));
  assert_eq!(song.video, Some(riff_taste::Video::Upload));
  assert_eq!(song.lyrics, None, "told by its own page only");
  let seed = reserve.songs().find(|song| song.id == id(1)).expect("seed");
  assert_eq!(seed.lyrics, Some(true));
  let page = reserve.pages().next().expect("page");
  assert_eq!(*page.song(), id(1));
  assert_eq!(page.neighbours(), [id(2), id(3)]);
  assert_eq!(page.at_ms(), START);
}

#[test]
fn a_duration_of_exactly_180_seconds_is_unknown() {
  let mut reserve = reserve();
  let invented = Track {
    duration: Some(180.0),
    artist: Some("Unknown Artist".to_string()),
    ..track(1)
  };
  reserve.describe(&[invented], day(0));
  let song = reserve.songs().next().expect("song");
  assert_eq!(song.seconds, None);
  assert_eq!(song.artist, "");
  assert!(song.artists.is_empty());
}

#[test]
fn only_youtube_titles_are_described() {
  let mut reserve = reserve();
  let other = |platform: &str, id: &str| Track {
    id: Some(id.to_string()),
    platform: Some(platform.to_string()),
    ..track(1)
  };
  reserve.describe(
    &[
      other("local", "video000001"),
      other("soundcloud", "video000002"),
      other("youtube", "cand_123456"),
      Track {
        id: None,
        ..track(2)
      },
    ],
    day(0),
  );
  assert_eq!(reserve.songs().count(), 0);
}

#[test]
fn a_later_description_keeps_what_it_does_not_tell() {
  let mut reserve = reserve();
  reserve.receive(&panel(1, 2..3), day(0));
  reserve.describe(
    &[Track {
      artist: Some(String::new()),
      duration: None,
      ..track(2)
    }],
    day(1),
  );
  let song = reserve.songs().find(|song| song.id == id(2)).expect("song");
  assert_eq!(song.artist, "Painter 2 & Sculptor");
  assert_eq!(song.year, Some(2020));
  assert_eq!(song.seconds, Some(200));
}

#[test]
fn the_cover_of_a_title_is_read_from_the_disk_only() {
  let mut reserve = reserve();
  reserve.receive(&panel(1, 2..3), day(0));
  let cover = crate::images::on_disk(&reserve.cover(&id(2)).expect("cover"));
  assert!(cover.contains("/api/image-proxy?"), "{cover}");
  assert!(cover.ends_with("&disk=1"), "{cover}");
  assert_eq!(
    crate::images::origin_of(&cover),
    Some(crate::images::ImageOrigin::Core(cover.clone()))
  );
  assert_eq!(reserve.cover(&id(7)), None);
  for refused in [
    "",
    "file:///tmp/a.jpg",
    "C:\\a.jpg",
    "riff://local/api/state",
  ] {
    assert_eq!(crate::images::on_disk(refused), "", "{refused}");
  }
}

#[test]
fn the_file_reads_back_what_was_kept() {
  let dir = TempDir::new("neighbours round trip é");
  let path = dir.join(FILE_NAME);
  let mut reserve = reserve();
  reserve.receive(&panel(1, 2..5), day(0));
  reserve.describe(&[track(8)], day(0));
  reserve.played(&id(8));
  reserve.no_page(&id(6), day(0));
  reserve.lost(&id(7), day(0));
  let due = reserve.covers_due(&id(1), day(0));
  assert_eq!(due.len(), 3);
  std::fs::write(&path, reserve.to_json()).expect("file");
  let mut read = Reserve::load(&path, day(0).ms);
  assert!(read.loaded);
  assert_eq!(read.songs().count(), 5);
  assert_eq!(read.pages().next(), reserve.pages().next());
  assert!(!read.page_due(&id(6), day(0)));
  assert!(read.is_lost(&id(7), day(1)));
  assert!(read.covers_due(&id(1), day(0)).is_empty(), "once a day");
  assert_eq!(read.covers_due(&id(1), day(1)), due);
  assert_eq!(read.to_json().len(), {
    reserve.covers_due(&id(1), day(1));
    reserve.to_json().len()
  });
}

#[test]
fn a_damaged_file_is_set_aside_and_an_unreadable_entry_skipped() {
  let dir = TempDir::new("neighbours damaged");
  let path = dir.join(FILE_NAME);
  std::fs::write(&path, b"{ cut").expect("file");
  let read = Reserve::load(&path, START);
  assert!(read.loaded && read.songs().count() == 0);
  assert!(!path.exists(), "set aside");

  let path = dir.join("entries.json");
  let file = json!({
    "version": 1,
    "ids": ["ytmusic:video000001", "ytmusic:video000002", 7, "x".repeat(5_000)],
    "songs": [
      [0, "Kept", "Painter", null, null, null, null, "http://evil.example/a.jpg", true, START],
      [1],
      "not a song",
      [99, "Out of range", "", null, null, null, null, "", false, START],
      [2, "No id", "", null, null, null, null, "", false, START],
      [3, "Long id", "", null, null, null, null, "", false, START]
    ],
    "pages": [
      { "s": 0, "at": START, "n": [1, 99, 2, 0] },
      { "s": 99, "at": START, "n": [1] },
      { "s": 1, "n": [0] },
      { "s": 1, "at": START, "n": [] },
      7
    ],
    "tries": [{ "s": 1 }, 4],
    "lost": [[1], "x"],
    "pause": "tomorrow"
  });
  std::fs::write(&path, file.to_string()).expect("file");
  let mut read = Reserve::load(&path, START);
  assert_eq!(read.songs().count(), 1);
  assert_eq!(read.cover(&id(1)), None, "not an image server");
  let pages: Vec<Page> = read.pages().collect();
  assert_eq!(pages.len(), 1);
  assert_eq!(pages[0].neighbours(), [id(2)]);
  assert!(read.covers_due(&id(1), day(0)).is_empty());
}

#[test]
fn a_newer_file_is_never_written_over() {
  let dir = TempDir::new("neighbours newer");
  let path = dir.join(FILE_NAME);
  std::fs::write(&path, br#"{"version":2,"pages":[]}"#).expect("file");
  let mut read = Reserve::load(&path, START);
  assert!(read.loaded);
  read.receive(&panel(1, 2..4), day(0));
  let store = Store::for_path(&path);
  store
    .write(store.generation(), &read.to_json())
    .expect("skipped");
  store.write_final(&read.to_json()).expect("skipped");
  assert_eq!(
    std::fs::read(&path).expect("file"),
    br#"{"version":2,"pages":[]}"#
  );
}

#[test]
fn what_arrives_before_the_file_is_read_is_merged_into_it() {
  let mut file = reserve();
  file.receive(&panel(1, 2..4), day(0));
  file.describe(&[track(8)], day(0));
  file.played(&id(8));
  file.no_page(&id(5), day(0));
  let mut live = Reserve::default();
  live.receive(&panel(5, 6..7), day(1));
  live.describe(&[track(8)], day(1));
  live.asked(&id(9));
  assert_eq!(live.take_write(day(1).ms), None, "nothing is read yet");
  live.adopt(file);
  assert!(live.loaded);
  assert_eq!(live.pages().count(), 2);
  assert!(live.answered(&id(9)));
  assert!(live.page_due(&id(5), day(92)));
  assert_eq!(live.songs().count(), 6);
  let kept = live.take_write(day(1).ms).expect("to write");
  assert!(kept.songs[&id(8)].heard, "heard stays heard");
}

#[test]
fn what_was_erased_does_not_come_back_with_the_file() {
  let mut file = reserve();
  file.receive(&panel(1, 2..4), day(0));
  let mut live = Reserve::default();
  live.asked(&id(9));
  live.clear();
  assert!(!live.answered(&id(9)), "an answer on its way is dropped");
  live.adopt(file);
  assert_eq!(live.pages().count(), 0);
  assert_eq!(live.songs().count(), 0);
  assert!(live.close_copy().is_some(), "the empty reserve is written");
}

#[test]
fn the_file_is_written_at_most_every_ten_minutes() {
  let mut reserve = reserve();
  assert_eq!(reserve.take_write(START), None, "nothing to write");
  reserve.receive(&panel(1, 2..3), day(0));
  assert!(reserve.take_write(START).is_some());
  reserve.receive(&panel(2, 3..4), day(0));
  assert_eq!(reserve.take_write(START + 599_999), None);
  assert!(reserve.take_write(START + 600_000).is_some());
  assert_eq!(reserve.take_write(START + 2_000_000), None, "unchanged");
  reserve.receive(&panel(3, 4..5), day(0));
  assert!(reserve.take_write(START - DAY).is_some(), "clock set back");
}

#[test]
fn a_full_reserve_is_written_and_read_back() {
  let dir = TempDir::new("neighbours full");
  let path = dir.join(FILE_NAME);
  let mut reserve = reserve();
  let all: Vec<Track> = (0..MAX_SONGS).map(track).collect();
  reserve.describe(&all, day(0));
  for n in 0..MAX_PAGES {
    let mut page = panel(n, 0..0);
    page.songs = (1..=50).map(|i| listed((n + i) % MAX_SONGS)).collect();
    reserve.receive(&page, moment(START + n as i64));
  }
  let started = std::time::Instant::now();
  let bytes = reserve.to_json();
  let written = started.elapsed();
  std::fs::write(&path, &bytes).expect("file");
  let started = std::time::Instant::now();
  let read = Reserve::load(&path, day(1).ms);
  let loaded = started.elapsed();
  println!(
    "reserve: {} bytes, written in {written:?}, read in {loaded:?}",
    bytes.len()
  );
  assert_eq!(read.pages().count(), MAX_PAGES);
  assert_eq!(read.songs().count(), MAX_SONGS);
}

#[test]
fn a_counted_listen_asks_for_the_neighbours_of_the_playing_title_only() {
  let mut app = app();
  let effects = app.neighbours_counted(&track(1));
  assert_eq!(asked(&effects), [video(1)]);
  assert!(app.may_ask_neighbours(&track(1)));
}

#[test]
fn the_video_chosen_for_a_title_is_the_one_asked() {
  let mut app = app();
  let mut chosen = track(1);
  chosen.set_chosen_video(Some(&video(2)));
  let effects = app.neighbours_counted(&chosen);
  assert_eq!(effects[0], Effect::AskNeighbours(id(1), video(2)));
}

#[test]
fn each_condition_alone_stops_the_request() {
  type Stop = fn(&mut App, &mut Track);
  let stops: [(&str, Stop); 14] = [
    ("private listening", |app, _| {
      app.settings.private_listening = true;
    }),
    ("a song that stays private", |app, _| {
      app.player.private = true
    }),
    ("jam", |app, _| {
      let jam = crate::jam::state::JamState::new(crate::jam::Role::Guest, "Bo");
      app.jam = Some(Box::new(jam));
    }),
    ("no network", |app, _| app.ui.home.offline = true),
    ("recommendations off", |app, _| {
      app.settings.home_wave = false
    }),
    ("local file", |_, track| {
      track.platform = Some("local".to_string())
    }),
    ("SoundCloud", |_, track| {
      track.platform = Some("soundcloud".to_string());
    }),
    ("no video id", |_, track| {
      track.id = Some("123456".to_string())
    }),
    ("downloaded", |_, track| track.is_cached = true),
    ("kept offline", |app, track| {
      let key = track.canonical_id(&app.data.platform);
      let saved = crate::offline::Saved {
        file: "a.m4a".to_string(),
        bytes: 1,
        cover: None,
      };
      app.offline.index.tracks.insert(key, saved);
    }),
    ("refused", |app, _| app.reserve.refused(START - 3_599_000)),
    ("paused", |app, _| {
      for n in 2..5 {
        app.reserve.no_page(&id(n), day(0));
      }
    }),
    ("blind test", |app, _| {
      let game = crate::blind_test::BlindTest::new(1, None, "Invented".to_string());
      app.blind = Some(Box::new(game));
    }),
    ("already known", |app, _| {
      app.reserve.receive(&panel(1, 2..3), day(0));
    }),
  ];
  for (name, stop) in stops {
    let mut app = app();
    let mut playing = track(1);
    stop(&mut app, &mut playing);
    let effects = app.neighbours_counted(&playing);
    assert!(asked(&effects).is_empty(), "{name}");
    if name != "already known" {
      assert!(!app.may_ask_neighbours(&playing), "{name}");
      assert!(covers(&effects).is_none(), "{name}");
    }
  }
}

#[test]
fn a_saved_title_with_a_page_asks_for_nothing() {
  let mut app = app();
  app.reserve.receive(&panel(1, 2..4), day(0));
  app.clock = Clock::fixed(START + DAY, 60);
  let saved = Track {
    is_cached: true,
    ..track(1)
  };
  let effects = app.neighbours_counted(&saved);
  assert!(asked(&effects).is_empty() && covers(&effects).is_none());
  // Streamed again, YouTube knows it: the covers of the page may come.
  let effects = app.neighbours_counted(&track(1));
  assert_eq!(covers(&effects).map(<[String]>::len), Some(2));
}

#[test]
fn a_refusal_is_forgotten_after_an_hour() {
  let mut app = app();
  app.reserve.refused(START - 3_600_000);
  assert!(app.may_ask_neighbours(&track(1)));
}

#[test]
fn ten_counted_listens_ask_ten_times_at_most_and_a_title_once() {
  let mut app = app();
  let mut sent = 0;
  for n in 1..=10 {
    sent += asked(&app.neighbours_counted(&track(n))).len();
  }
  assert_eq!(sent, 10);
  assert!(asked(&app.neighbours_counted(&track(10))).is_empty());
  answer(&mut app, 1, Ok(panel(1, 20..23)));
  assert!(asked(&app.neighbours_counted(&track(1))).is_empty());
}

#[test]
fn an_answer_is_kept_and_its_covers_asked_once_a_day() {
  let mut app = app();
  assert_eq!(writes(&app.neighbours_counted(&track(1))), 1);
  let effects = answer(&mut app, 1, Ok(panel(1, 2..5)));
  assert_eq!(covers(&effects).map(<[String]>::len), Some(3));
  assert_eq!(writes(&effects), 0, "written less than ten minutes ago");
  assert_eq!(app.reserve.pages().count(), 1);
  assert!(covers(&app.neighbours_counted(&track(1))).is_none());
  app.clock = Clock::fixed(START + DAY, 60);
  let again = app.neighbours_counted(&track(1));
  assert!(asked(&again).is_empty());
  assert_eq!(covers(&again).map(<[String]>::len), Some(3));
}

#[test]
fn the_page_of_an_answer_is_kept_under_the_title_that_was_asked() {
  let mut app = app();
  let mut chosen = track(1);
  chosen.set_chosen_video(Some(&video(2)));
  app.neighbours_counted(&chosen);
  answer(&mut app, 1, Ok(panel(2, 3..5)));
  assert_eq!(
    app.reserve.pages().next().map(|p| p.song().clone()),
    Some(id(1))
  );
}

#[test]
fn an_empty_answer_counts_as_a_try_and_a_failure_does_not() {
  let mut app = app();
  for n in 1..=3 {
    app.neighbours_counted(&track(n));
    answer(&mut app, n, Err(NoPage::Failed));
  }
  assert!(app.may_ask_neighbours(&track(4)));
  for n in 4..=6 {
    app.neighbours_counted(&track(n));
    answer(&mut app, n, Ok(Panel::default()));
  }
  assert!(!app.may_ask_neighbours(&track(7)), "paused");
}

#[test]
fn a_refused_answer_stops_every_request_for_an_hour() {
  let mut app = app();
  app.neighbours_counted(&track(1));
  answer(&mut app, 1, Err(NoPage::Refused));
  assert!(asked(&app.neighbours_counted(&track(2))).is_empty());
  app.clock = Clock::fixed(START + 3_600_000, 60);
  assert_eq!(asked(&app.neighbours_counted(&track(1))), [video(1)]);
}

#[test]
fn an_answer_nothing_waits_for_or_after_recommendations_went_off_is_dropped() {
  let mut app = app();
  assert!(answer(&mut app, 1, Ok(panel(1, 2..4))).is_empty());
  app.neighbours_counted(&track(2));
  app.settings.home_wave = false;
  assert!(answer(&mut app, 2, Ok(panel(2, 3..5))).is_empty());
  assert_eq!(app.reserve.pages().count(), 0);
}

#[test]
fn covers_are_not_asked_when_the_network_left_before_the_answer() {
  let mut app = app();
  app.neighbours_counted(&track(1));
  app.ui.home.offline = true;
  let effects = answer(&mut app, 1, Ok(panel(1, 2..4)));
  assert!(covers(&effects).is_none());
  assert_eq!(app.reserve.pages().count(), 1);
}

#[test]
fn a_page_from_a_radio_is_kept_without_its_covers() {
  let mut app = app();
  let event = CoreEvent::Neighbours(Arc::new(panel(1, 2..4)));
  let effects = app.update(Message::Core(event));
  assert!(covers(&effects).is_none() && asked(&effects).is_empty());
  assert_eq!(app.reserve.pages().count(), 1);
  let effects = app.neighbours_counted(&track(1));
  assert_eq!(covers(&effects).map(<[String]>::len), Some(2));
}

#[test]
fn with_recommendations_off_or_in_private_nothing_is_kept() {
  for off in [
    |app: &mut App| app.settings.home_wave = false,
    |app: &mut App| app.settings.private_listening = true,
  ] {
    let mut app = app();
    off(&mut app);
    app.update(Message::Core(CoreEvent::Neighbours(Arc::new(panel(
      1,
      2..4,
    )))));
    app.neighbours_counted(&track(1));
    app.neighbours_lost(&track(1));
    app.update(Message::Ui(UiMessage::Reply(
      ReplyTag::Artist { run: 0 },
      Ok(json!({ "success": true, "artist": { "tracks": [track(1)] } })),
    )));
    assert_eq!(app.reserve, reserve());
  }
}

#[test]
fn private_listening_turned_on_during_a_song_takes_its_page_back() {
  let mut app = app();
  let list = vec![track(1), track(2)];
  app.player.play_list(list[0].clone(), list, 0, "ytmusic");
  app.reserve.receive(&panel(2, 5..7), day(0));
  assert_eq!(asked(&app.neighbours_counted(&track(1))), [video(1)]);
  answer(&mut app, 1, Ok(panel(1, 2..4)));
  let pages = |app: &App| {
    app
      .reserve
      .pages()
      .map(|p| p.song().clone())
      .collect::<Vec<_>>()
  };
  assert_eq!(pages(&app).len(), 2);
  let effects = app.set_private(true);
  assert_eq!(pages(&app), [id(2)]);
  assert!(!app.reserve.songs[&id(1)].heard);
  assert!(
    effects
      .iter()
      .all(|effect| !matches!(effect, Effect::AskNeighbours(..)))
  );
}

#[test]
fn an_answer_that_comes_once_the_song_turned_private_is_dropped() {
  let mut app = app();
  let list = vec![track(1)];
  app.player.play_list(list[0].clone(), list, 0, "ytmusic");
  app.neighbours_counted(&track(1));
  app.set_private(true);
  app.set_private(false);
  answer(&mut app, 1, Ok(panel(1, 2..4)));
  assert_eq!(app.reserve.pages().count(), 0);
}

#[test]
fn the_pages_of_artists_albums_searches_and_explore_describe_their_songs() {
  let mut app = app();
  let replies = [
    (
      ReplyTag::Artist { run: 0 },
      json!({ "artist": { "tracks": [track(1)], "videos": [track(2)] } }),
    ),
    (
      ReplyTag::AlbumTracks { run: 0 },
      json!({ "tracks": [track(3)] }),
    ),
    (
      ReplyTag::Search {
        token: 0,
        filter: crate::ui::SearchFilter::All,
      },
      json!({ "top": track(4), "items": [track(5), { "kind": "album", "id": "MPREb_1" }, 7] }),
    ),
    (
      ReplyTag::Charts { token: 0 },
      json!({ "tracks": [track(6)] }),
    ),
  ];
  for (tag, value) in replies {
    app.update(Message::Ui(UiMessage::Reply(tag, Ok(value))));
  }
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Artist { run: 0 },
    Err("offline".to_string()),
  )));
  assert_eq!(app.reserve.songs().count(), 6);
  assert_eq!(app.reserve.pages().count(), 0);
}

#[test]
fn only_a_gone_title_is_lost() {
  use crate::stream::ResolveError;
  for (error, lost) in [
    (ResolveError::Gone, true),
    (ResolveError::NotFound, false),
    (ResolveError::SignedIn, false),
  ] {
    let mut app = app();
    app.player.current = Some(track(1));
    app.update(Message::Player(crate::ui::PlayerMessage::Resolved {
      token: app.player.token,
      start: std::time::Duration::ZERO,
      crossfade: None,
      result: Err(error),
    }));
    assert_eq!(app.reserve.is_lost(&id(1), day(0)), lost);
  }
}

#[test]
fn a_connection_youtube_refuses_stops_the_requests() {
  let mut app = app();
  app.player.current = Some(track(1));
  app.update(Message::Player(crate::ui::PlayerMessage::Resolved {
    token: app.player.token,
    start: std::time::Duration::ZERO,
    crossfade: None,
    result: Err(crate::stream::ResolveError::Refused),
  }));
  assert!(!app.may_ask_neighbours(&track(2)));
}

#[test]
fn clearing_the_listening_empties_the_reserve_and_writes_it() {
  for message in [UiMessage::ClearListening, UiMessage::ClearHistory] {
    let mut app = app();
    app.neighbours_counted(&track(1));
    app.reserve.receive(&panel(2, 3..5), day(0));
    let effects = app.update(Message::Ui(message));
    assert_eq!(writes(&effects), 1);
    assert_eq!(app.reserve.songs().count(), 0);
    assert_eq!(app.reserve.pages().count(), 0);
    assert!(answer(&mut app, 1, Ok(panel(1, 2..4))).is_empty());
  }
}

#[test]
fn closing_writes_the_reserve_touched_in_this_session() {
  let close = |app: &mut App| {
    app
      .update(Message::CloseStateKnown {
        is_maximized: false,
        is_full_screen: false,
      })
      .iter()
      .any(|effect| matches!(effect, Effect::CloseReserve(_)))
  };
  let mut app = app();
  assert!(!close(&mut app), "nothing changed");
  app.reserve.receive(&panel(1, 2..3), day(0));
  assert!(close(&mut app));
  app.reserve.loaded = false;
  assert!(!close(&mut app), "a file not read yet is left alone");
}

#[test]
fn the_file_read_at_launch_reaches_the_application() {
  let mut app = app();
  app.reserve.loaded = false;
  let mut file = reserve();
  file.receive(&panel(1, 2..4), day(0));
  app.update(Message::Neighbours(Reply::Loaded(Box::new(file))));
  assert_eq!(app.reserve.pages().count(), 1);
}
