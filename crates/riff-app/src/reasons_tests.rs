use super::*;
use crate::app::Message;
use crate::blind_test::BlindMessage;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::jam::Role;
use crate::jam::state::JamState;
use crate::listen_log::{ListenLog, SongInfo};
use crate::settings::NativeSettings;
use crate::taste::{FOR_YOU_ACCOUNT, Proposal, Songs};
use crate::ui::{ListRef, TrackCommand, UiMessage};
use crate::user_data::{DailyMix, Playlist, SavedAlbum, UserData};
use crate::window::PersistedWindowState;
use iced::Point;
use riff_taste::{
  Device, DeviceId, DeviceKind, End, Listen, Moment, Pick, Signal, Source, WorldId,
};
use std::sync::Arc;

/// 2026-12-29 at 08:00 in Paris, a Tuesday.
const NOW_MS: i64 = 1_798_527_600_000;
const DAY: i64 = 86_400_000;
const ASKED: [&str; 3] = ["Why this song?", "Not now", "Less like this"];

fn track(n: usize) -> Track {
  Track {
    id: Some(format!("video{n:06}")),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {n}")),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn id(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:video{n:06}"))
}

fn proposal(n: usize, why: Why) -> Proposal {
  Proposal {
    track: track(n),
    pick: Pick {
      song: id(n),
      world: WorldId(1),
      why,
    },
  }
}

fn answer(numbers: std::ops::Range<usize>) -> Vec<Proposal> {
  numbers
    .map(|n| proposal(n, Why::Signal(Signal::Regular)))
    .collect()
}

/// The three rows of the home, and a queue of the row of the moment.
fn app() -> App {
  let data = UserData {
    favorites: (90..93).map(track).collect(),
    history: (100..103).map(track).collect(),
    autoplay: false,
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.clock = Clock::fixed(NOW_MS, 60);
  app.screen = Screen::Home;
  app.ui.home.started = true;
  app.taste_give(NOW, answer(0..12));
  app.data.song_mixes = Some(SongMixes {
    day: Some("2026-12-29".to_string()),
    tracks: (0..12).map(track).collect(),
    ..SongMixes::default()
  });
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-12-29".to_string()),
    mixes: vec![DailyMix {
      tracks: (0..10).map(track).collect(),
      ..DailyMix::default()
    }],
  });
  app
    .player
    .restore((0..6).map(track).collect(), Some(0), Some(track(0)));
  app.player.came_from(Origin::Now);
  app
}

fn titles(tracks: &[Track]) -> Vec<&str> {
  tracks.iter().map(Track::title_text).collect()
}

fn command(app: &mut App, n: usize, command: TrackCommand) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Track(Box::new(track(n)), command)))
}

fn undo(app: &mut App) -> Vec<Effect> {
  app.update(Message::Undo(app.undo_generation))
}

/// Whether the menu opened by `message` has the entries of a proposed song: all three or none.
fn asks(app: &mut App, message: UiMessage) -> bool {
  app.menu = None;
  app.update(Message::Ui(message));
  let menu = app.menu.as_ref().expect("a menu");
  let found = ASKED.map(|label| menu.items.iter().any(|item| item.label == label));
  assert!(found == [true; 3] || found == [false; 3], "{found:?}");
  found[0]
}

fn row(list: ListId) -> UiMessage {
  UiMessage::RowMenu(list, 1, Point::ORIGIN)
}

#[test]
fn only_a_song_riff_proposed_is_asked_about() {
  let mut app = app();
  assert!(asks(&mut app, row(ListId::Now)));
  assert!(asks(&mut app, row(ListId::SongMixes)));
  assert!(!asks(&mut app, row(ListId::Favorites)));
  assert!(!asks(&mut app, row(ListId::Recent)));

  app.ui.album.tracks = (0..4).map(track).collect();
  assert!(!asks(&mut app, row(ListId::Album)));
  app.ui.album.album = SavedAlbum {
    kind: Some("Daily Mix".to_string()),
    ..SavedAlbum::default()
  };
  assert!(asks(&mut app, row(ListId::Album)));

  let current = || UiMessage::CurrentMenu(Point::ORIGIN);
  for (origin, proposed) in [
    (Origin::Now, true),
    (Origin::ForYou, true),
    (Origin::Autoplay, true),
    (Origin::Mix, true),
    (Origin::List, false),
    (Origin::Radio, false),
    (Origin::Shuffle, false),
    (Origin::Chosen, false),
  ] {
    app.player.came_from(origin);
    assert_eq!(asks(&mut app, row(ListId::Queue)), proposed, "{origin:?}");
    assert_eq!(asks(&mut app, current()), proposed, "{origin:?}");
  }
}

#[test]
fn never_with_the_recommendations_off_in_a_jam_or_in_a_blind_test() {
  let mut off = app();
  off.settings.home_wave = false;
  assert!(!asks(&mut off, row(ListId::Queue)));

  let mut jam = app();
  jam.jam = Some(Box::new(JamState::new(Role::Guest, "Bo")));
  assert!(!asks(&mut jam, row(ListId::Now)));

  let mut game = app();
  game.data.playlists = vec![Playlist {
    id: Some("pl".to_string()),
    tracks: (0..12).map(track).collect(),
    ..Playlist::default()
  }];
  let list = ListRef::Playlist("pl".to_string());
  game.update(Message::BlindTest(BlindMessage::Start(Box::new(list))));
  assert!(game.blind_active());
  assert_eq!(game.proposed_by(Some((ListId::Now, 0))), None);
}

fn why(app: &App, n: usize, row: Row) -> String {
  app.why_dialog(&track(n), row).body
}

#[test]
fn every_reason_of_the_engine_has_its_sentence() {
  let mut app = app();
  app.data.favorites.push(track(20));
  for (signal, sentence) in [
    (Signal::Hour, "You often play it in the morning."),
    (
      Signal::WorldHour,
      "the kind of song you play in the morning",
    ),
    (Signal::Week, "one of your weekday songs"),
    (Signal::Burst3, "or its artist"),
    (Signal::ArtistBurst, "or its artist"),
    (Signal::Regular, "on many days"),
    (Signal::JustHeard, "these last days"),
    (Signal::Plays180, "less lately"),
    (Signal::Due, "hear it again"),
    (Signal::Liked, "You liked it."),
    (Signal::Skipped, "It suits this moment"),
  ] {
    app.taste_give(FOR_YOU, vec![proposal(20, Why::Signal(signal))]);
    let body = why(&app, 20, FOR_YOU);
    assert!(body.contains(sentence), "{signal:?}: {body}");
  }
  // In a mix, the world is told, and a like hardly played is not said to have been played a lot.
  for (signal, sentence) in [
    (Signal::WorldDevice, "the other songs of this mix"),
    (Signal::Plays180, "You liked it."),
  ] {
    app.taste_give(MIXES, vec![proposal(20, Why::Signal(signal))]);
    let body = why(&app, 20, MIXES);
    assert!(body.contains(sentence), "{signal:?}: {body}");
  }
  // Nothing that the likes deny.
  app.taste_give(FOR_YOU, vec![proposal(21, Why::Signal(Signal::Liked))]);
  assert_eq!(why(&app, 21, FOR_YOU), GENERAL);
}

#[test]
fn a_song_beside_another_names_it_unless_it_is_blocked_or_unknown() {
  let mut app = app();
  app.taste_give(NEXT, vec![proposal(30, Why::Beside(id(91)))]);
  assert_eq!(
    why(&app, 30, NEXT),
    "It is listed next to “Invented 91” by Painter 91."
  );
  app.data.toggle_block_artist("Painter 91");
  assert_eq!(why(&app, 30, NEXT), GENERAL);
  app.taste_give(NEXT, vec![proposal(30, Why::Beside(id(555)))]);
  assert_eq!(why(&app, 30, NEXT), GENERAL);
}

#[test]
fn a_song_of_the_library_and_a_lost_answer() {
  let mut app = app();
  app.taste_give(NEXT, vec![proposal(40, Why::Library)]);
  assert!(why(&app, 40, NEXT).contains("never played it"));
  // Played since: no longer said, and the figures are.
  app.stats.record_play(&track(40), "ytmusic", NOW_MS - DAY);
  assert_eq!(
    why(&app, 40, NEXT),
    format!("{GENERAL}\n\nListened to once, on 2026-12-28.")
  );
  app.stats.record_play(&track(40), "ytmusic", NOW_MS);
  assert!(why(&app, 40, NEXT).ends_with("Listened to 2 times, last on 2026-12-29."));

  // After a restart, "For you" still knows the artist.
  let mixes = app.data.song_mixes.as_mut().expect("row");
  let because = &mut mixes.because;
  because.insert("video000050".to_string(), "Lantern".to_string());
  because.insert("video000051".to_string(), FROM_LIBRARY.to_string());
  because.insert("video000053".to_string(), FROM_ACCOUNT.to_string());
  assert_eq!(why(&app, 50, FOR_YOU), "It is close to Lantern.");
  assert!(why(&app, 51, FOR_YOU).contains("never played it"));
  assert_eq!(why(&app, 52, FOR_YOU), GENERAL);
  assert_eq!(why(&app, 53, FOR_YOU), ACCOUNT);
  app.taste_give(FOR_YOU_ACCOUNT, vec![proposal(54, Why::Guest)]);
  assert_eq!(why(&app, 54, FOR_YOU), ACCOUNT);
}

#[test]
fn a_refusal_clears_the_rows_and_the_queue_and_undo_gives_all_back() {
  let mut app = app();
  app.ui.album.album = SavedAlbum {
    kind: Some("Daily Mix".to_string()),
    ..SavedAlbum::default()
  };
  app.ui.album.tracks = (0..10).map(track).collect();
  let now = titles(&app.ui.home.now.list.tracks).join();
  let queue = titles(&app.player.queue).join();

  command(&mut app, 2, TrackCommand::Less);
  assert!(app.taste_refuses(&id(2)));
  let gone = |tracks: &[Track]| !titles(tracks).contains(&"Invented 2");
  assert!(gone(&app.ui.home.now.list.tracks));
  assert_eq!(app.ui.home.now.list.tracks.len(), 11);
  assert!(gone(app.song_tracks()));
  assert!(gone(
    &app.data.daily_mixes.as_ref().expect("mixes").mixes[0].tracks
  ));
  assert!(gone(&app.ui.album.tracks));
  assert!(gone(&app.player.queue));
  assert_eq!(app.player.queue.len(), 5);

  undo(&mut app);
  assert!(!app.taste_refuses(&id(2)));
  assert_eq!(titles(&app.ui.home.now.list.tracks).join(), now);
  assert_eq!(app.song_tracks().len(), 12);
  assert_eq!(
    app.data.daily_mixes.as_ref().expect("mixes").mixes[0]
      .tracks
      .len(),
    10
  );
  assert_eq!(app.ui.album.tracks.len(), 10);
  assert_eq!(titles(&app.player.queue).join(), queue);
  assert_eq!(
    app.player.asked_places(2, 3).next(),
    Some(Asked::of(Origin::Now))
  );
}

trait Join {
  fn join(&self) -> String;
}

impl Join for Vec<&str> {
  fn join(&self) -> String {
    <[&str]>::join(self, ", ")
  }
}

#[test]
fn the_song_that_plays_goes_on_and_what_was_added_by_hand_stays() {
  let mut app = app();
  app.player.enqueue(vec![track(3)]);
  command(&mut app, 0, TrackCommand::NotNow);
  assert_eq!(app.player.current, Some(track(0)));
  assert_eq!(app.player.queue.first(), Some(&track(0)));
  command(&mut app, 3, TrackCommand::NotNow);
  // The one added by hand, not the one of the row.
  assert_eq!(app.player.queue.len(), 6);
  assert_eq!(app.player.queue[1], track(3));
  assert_eq!(
    app
      .player
      .queue
      .iter()
      .filter(|one| **one == track(3))
      .count(),
    1
  );
}

#[test]
fn undo_after_a_refresh_or_a_queue_that_moved() {
  let mut app = app();
  command(&mut app, 2, TrackCommand::NotNow);
  app.ui.home.now.draw += 1;
  app.taste_give(NOW, answer(20..32));
  let mixes = app.data.song_mixes.as_mut().expect("row");
  mixes.refresh = 1;
  app.player.remove_from_queue(&[1]);
  undo(&mut app);
  assert!(!titles(&app.ui.home.now.list.tracks).contains(&"Invented 2"));
  assert_eq!(app.song_tracks().len(), 11);
  // At the end, since the queue is not the one it left.
  assert_eq!(app.player.queue.last(), Some(&track(2)));
  assert_eq!(app.player.queue.len(), 5);
}

#[test]
fn a_file_and_a_video_of_one_song_go_together() {
  let mut app = app();
  let file = Track {
    id: Some("local_1".to_string()),
    platform: Some("local".to_string()),
    ..track(2)
  };
  app.data.song_mixes.as_mut().expect("row").tracks.push(file);
  command(&mut app, 2, TrackCommand::Less);
  assert_eq!(app.song_tracks().len(), 11);
}

fn listen(n: usize, hour: i64, estimated: bool) -> (Listen, SongInfo) {
  let listen = Listen {
    song: id(n),
    device: Device {
      id: DeviceId(0),
      kind: DeviceKind::Computer,
    },
    source: Source::Riff,
    start: Moment {
      // 00:00 in Paris, the day before.
      ms: NOW_MS - 8 * 3_600_000 - DAY + hour * 3_600_000 + n as i64 * 1000,
      offset_minutes: 60,
    },
    estimated,
    lasted: Some(200),
    heard: Some(200),
    idle_start: Some(0),
    idle_end: Some(0),
    muted: false,
    end: Some(End::Ended),
    origin: Origin::List,
    picked: true,
    kept: false,
  };
  let info = SongInfo {
    title: format!("Invented {n}"),
    artist: format!("Painter {n}"),
    seconds: Some(200),
  };
  (listen, info)
}

#[test]
fn the_hours_wait_for_thirty_sure_listens() {
  let mut app = app();
  let mut log = ListenLog::new(7);
  log.extend((0..29).map(|n| listen(n, 20, false)));
  log.extend((29..40).map(|n| listen(n, 9, true)));
  app.journal.log = Arc::new(log.clone());
  app.refresh_learned();
  assert_eq!(app.ui.listening.learned.hours, None);
  log.extend([listen(41, 20, false)]);
  app.journal.log = Arc::new(log);
  app.refresh_learned();
  let hours = app.ui.listening.learned.hours.expect("enough");
  assert_eq!((hours[20], hours[9]), (30, 0));
}

#[test]
fn a_song_set_aside_is_listed_with_what_was_said_and_may_come_back() {
  let mut app = app();
  app.screen = Screen::Listening;
  command(&mut app, 91, TrackCommand::NotNow);
  command(&mut app, 91, TrackCommand::Less);
  app.refresh_learned();
  let aside = &app.ui.listening.learned.set_aside;
  assert_eq!(aside.len(), 1);
  assert_eq!(aside[0].said, [Refusal::NotNow(app.slot()), Refusal::Less]);
  app.update(Message::Ui(UiMessage::ProposeAgain(id(91))));
  assert!(app.ui.listening.learned.set_aside.is_empty());
  assert!(!app.taste_refuses(&id(91)));
}

#[test]
fn the_habits_are_asked_as_the_page_opens() {
  let mut app = app();
  app.ask_habits();
  assert!(matches!(app.taste_wanted(HABITS), Some(wanted) if wanted.songs == Songs::Habits));
}

#[test]
fn clearing_from_the_page_empties_what_it_shows() {
  let mut app = app();
  let mut log = ListenLog::new(7);
  log.extend((0..40).map(|n| listen(n, 20, false)));
  app.journal.log = Arc::new(log);
  app.screen = Screen::Listening;
  command(&mut app, 91, TrackCommand::Less);
  app.refresh_learned();
  let learned = &app.ui.listening.learned;
  assert!(learned.hours.is_some() && !learned.set_aside.is_empty());
  app.update(Message::Ui(UiMessage::ClearListening));
  let learned = &app.ui.listening.learned;
  assert_eq!(learned.hours, None, "the hours of a log that is gone");
  assert!(learned.set_aside.is_empty() && learned.habits.is_empty());
}
