use super::*;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply, Reserve};
use crate::settings::NativeSettings;
use crate::taste::Order;
use crate::test_temp::TempDir;
use crate::ui::{ListId, UiMessage};
use crate::window::PersistedWindowState;
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Origin, Source};
use std::path::Path;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const HOUR: i64 = 3_600_000;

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

fn pick(n: usize, world: u32, why: Why) -> Pick {
  Pick {
    song: id(n),
    world: WorldId(world),
    why,
  }
}

const fn signal(signal: Signal) -> Why {
  Why::Signal(signal)
}

/// `count` songs of one world, from the number `first`.
fn answer(first: usize, count: usize) -> Vec<Proposal> {
  let proposal = |n| Proposal {
    track: track(n),
    pick: pick(n, 1, signal(Signal::Regular)),
  };
  (first..first + count).map(proposal).collect()
}

fn app() -> App {
  let data = UserData {
    history: (100..110).map(track).collect(),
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
  app
}

fn ui(app: &mut App, message: NowMessage) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Now(message)))
}

fn shown(app: &App) -> Vec<String> {
  let tracks = app.ui.home.now.list.tracks.iter();
  tracks.map(|track| track.title_text().to_string()).collect()
}

fn titles(numbers: std::ops::Range<usize>) -> Vec<String> {
  numbers.map(|n| format!("Invented {n}")).collect()
}

fn ranges(columns: &[NowColumn]) -> Vec<Range<usize>> {
  columns.iter().map(|column| column.range.clone()).collect()
}

#[test]
fn each_world_has_its_own_columns() {
  let picks: Vec<Pick> = (0..12)
    .map(|n| pick(n, 1 + n as u32 % 2, signal(Signal::Regular)))
    .collect();
  let (order, columns) = columns(&picks, 8, false);
  assert_eq!(order, [0, 2, 4, 6, 1, 3, 5, 7, 8, 9, 10, 11]);
  assert_eq!(ranges(&columns), [0..4, 4..8, 8..12]);
}

#[test]
fn a_small_world_and_what_is_left_of_a_big_one_close_the_row() {
  let worlds = [2, 1, 1, 1, 1, 1, 3, 3, 3];
  let picks: Vec<Pick> = worlds
    .iter()
    .enumerate()
    .map(|(n, &world)| pick(n, world, signal(Signal::Regular)))
    .collect();
  let (order, columns) = columns(&picks, 8, false);
  assert_eq!(order, [1, 2, 3, 4, 0, 5, 6, 7, 8]);
  assert_eq!(ranges(&columns), [0..4, 4..8, 8..9]);
}

#[test]
fn a_column_takes_the_songs_of_the_same_reason_first() {
  let whys = [
    Signal::Hour,
    Signal::Liked,
    Signal::Hour,
    Signal::Liked,
    Signal::Hour,
    Signal::Hour,
  ];
  let picks: Vec<Pick> = whys
    .iter()
    .enumerate()
    .map(|(n, &why)| pick(n, 1, signal(why)))
    .collect();
  let (order, columns) = columns(&picks, 8, false);
  assert_eq!(order, [0, 2, 4, 5, 1, 3]);
  let reasons: Vec<Reason> = columns.iter().map(|column| column.reason).collect();
  assert_eq!(reasons, [Reason::Morning, Reason::Liked]);
}

#[test]
fn a_reason_is_said_only_when_the_first_song_shares_it() {
  let said = |whys: [Signal; 4]| {
    let picks: Vec<Pick> = whys
      .iter()
      .enumerate()
      .map(|(n, &why)| pick(n, 1, signal(why)))
      .collect();
    columns(&picks, 20, false).1[0].reason
  };
  use Signal::{Burst3, Due, Liked, Regular};
  assert_eq!(said([Liked, Due, Regular, Burst3]), Reason::Good);
  assert_eq!(said([Liked, Due, Due, Due]), Reason::Good);
  assert_eq!(said([Liked, Due, Regular, Liked]), Reason::Liked);
}

#[test]
fn each_signal_is_said_in_words() {
  let of = |why| Reason::of(&why, 8, false);
  for (hour, reason) in [
    (4, Reason::Night),
    (5, Reason::Morning),
    (11, Reason::Morning),
    (12, Reason::Afternoon),
    (17, Reason::Afternoon),
    (18, Reason::Evening),
    (22, Reason::Evening),
    (23, Reason::Night),
    (0, Reason::Night),
  ] {
    assert_eq!(Reason::of(&signal(Signal::Hour), hour, false), reason);
  }
  assert_eq!(of(signal(Signal::WorldHour)), Reason::MorningKind);
  assert_eq!(of(signal(Signal::Week)), Reason::Weekdays);
  assert_eq!(Reason::of(&signal(Signal::Week), 8, true), Reason::Weekend);
  assert_eq!(of(signal(Signal::ArtistBurst)), Reason::Repeat);
  // Its weight is negative: it lifts the songs not heard for long.
  assert_eq!(of(signal(Signal::Heard12)), Reason::Good);
  assert_eq!(of(signal(Signal::Heard3)), Reason::Recent);
  assert_eq!(of(signal(Signal::Plays180)), Reason::LeftAside);
  assert_eq!(of(signal(Signal::Plays30)), Reason::Good);
  assert_eq!(of(Why::Library), Reason::Good);
}

#[test]
fn rows_of_eight_to_twenty_four_songs() {
  for (count, last) in [(8, 4..8), (23, 20..23), (24, 20..24)] {
    let mut app = app();
    app.now_take(&answer(0, count));
    assert_eq!(shown(&app), titles(0..count));
    let columns = &app.ui.home.now.list.columns;
    assert_eq!(columns.len(), count.div_ceil(4));
    assert_eq!(columns.last().map(|c| c.range.clone()), Some(last));
  }
  let mut app = app();
  app.now_take(&answer(0, 7));
  assert!(shown(&app).is_empty());
  assert!(app.ui.home.now.list.columns.is_empty());
}

#[test]
fn an_answer_never_reorders_the_row_under_the_eyes() {
  let mut app = app();
  app.now_take(&answer(0, 8));
  app.now_take(&answer(20, 8));
  assert_eq!(shown(&app), titles(0..8));
  let _ = app.on_show(Screen::Home);
  assert_eq!(shown(&app), titles(20..28));
  app.screen = Screen::Settings;
  app.now_take(&answer(40, 8));
  assert_eq!(shown(&app), titles(40..48));
}

#[test]
fn an_old_row_gives_way_as_the_home_opens_but_not_later() {
  let mut app = app();
  let open = |app: &mut App, ms: i64, answered: i64, first: usize| {
    app.clock = Clock::fixed(ms, 60);
    let _ = app.on_show(Screen::Home);
    app.clock = Clock::fixed(ms + answered, 60);
    app.now_take(&answer(first, 8));
  };
  open(&mut app, NOW_MS, 0, 0);
  open(&mut app, NOW_MS + HOUR, SOON_MS - 1, 20);
  assert_eq!(shown(&app), titles(20..28));
  open(&mut app, NOW_MS + 2 * HOUR, SOON_MS, 40);
  assert_eq!(shown(&app), titles(20..28), "read already");
}

#[test]
fn refresh_and_the_network_show_their_answer_at_once() {
  let mut app = app();
  app.now_take(&answer(0, 8));
  ui(&mut app, NowMessage::Refresh);
  assert_eq!(app.ui.home.now.draw, 1);
  app.now_take(&answer(20, 8));
  assert_eq!(shown(&app), titles(20..28));
  for (online, first) in [(false, 40), (true, 60)] {
    app.update(Message::Ui(UiMessage::NetworkStatus(online)));
    app.now_take(&answer(first, 8));
    assert_eq!(shown(&app), titles(first..first + 8), "online: {online}");
  }
  // No news of the network: nothing is forced.
  app.update(Message::Ui(UiMessage::NetworkStatus(true)));
  app.now_take(&answer(80, 8));
  assert_eq!(shown(&app), titles(60..68));
  assert_eq!(app.ui.home.now.draw, 1);
}

#[test]
fn no_answer_keeps_what_is_shown() {
  let mut app = app();
  app.now_take(&answer(0, 8));
  assert!(app.now_answered(false).is_empty());
  assert_eq!(shown(&app), titles(0..8));
}

#[test]
fn the_row_is_asked_again_after_an_hour_a_new_day_or_a_clock_set_back() {
  let mut app = app();
  let visit = |app: &mut App, ms: i64| {
    app.clock = Clock::fixed(ms, 60);
    let _ = app.on_show(Screen::Home);
    app.ui.home.now.asked.map(|at| at.ms)
  };
  assert_eq!(visit(&mut app, NOW_MS), Some(NOW_MS));
  assert_eq!(visit(&mut app, NOW_MS + HOUR - 1), Some(NOW_MS));
  assert_eq!(visit(&mut app, NOW_MS + HOUR), Some(NOW_MS + HOUR));
  assert_eq!(visit(&mut app, NOW_MS), Some(NOW_MS), "set back");
  // 03:30 the next night, then 04:10: the day turns at four.
  let night = NOW_MS + 19 * HOUR + HOUR / 2;
  assert_eq!(visit(&mut app, night), Some(night));
  let dawn = night + HOUR * 2 / 3;
  assert_eq!(visit(&mut app, dawn), Some(dawn));
}

#[test]
fn a_hidden_row_asks_for_nothing() {
  let mut hidden = app();
  hidden.settings.home_hidden = vec![NOW_SECTION.to_string()];
  let mut off = app();
  off.settings.home_wave = false;
  for mut app in [hidden, off] {
    let _ = app.on_show(Screen::Home);
    ui(&mut app, NowMessage::Refresh);
    assert_eq!(app.ui.home.now.asked, None);
    assert!(!app.now_waiting());
  }
}

#[test]
fn the_height_is_kept_until_the_first_answer() {
  let mut app = app();
  app.ui.home.started = false;
  assert!(app.now_waiting(), "before the first screen");
  let _ = app.start_home();
  assert!(app.now_waiting(), "asked");
  app.now_take(&answer(0, 3));
  assert!(!app.now_waiting());
  let mut few = self::app();
  few.data.history.truncate(7);
  few.ui.home.started = false;
  assert!(!few.now_waiting(), "nothing to expect from seven listens");
}

#[test]
fn a_click_plays_the_whole_row_from_there() {
  let mut app = app();
  app.now_take(&answer(0, 10));
  app.update(Message::Ui(UiMessage::RowActivated(ListId::Now, 5)));
  assert_eq!(app.player.queue.len(), 10);
  assert_eq!(app.player.index, Some(5));
  assert_eq!(app.player.asked, crate::player::Asked::picked(Origin::Now));
  assert!(!app.player.radio);
}

#[test]
fn a_blocked_artist_leaves_the_row_without_moving_the_others() {
  let mut app = app();
  app.now_take(&answer(0, 10));
  app.now_take(&answer(5, 10));
  app.data.toggle_block_artist("Painter 2");
  app.data.toggle_block_artist("Painter 8");
  app.now_purge();
  let mut left = titles(0..10);
  left.retain(|title| title != "Invented 2" && title != "Invented 8");
  assert_eq!(shown(&app), left);
  let columns = &app.ui.home.now.list.columns;
  assert_eq!(ranges(columns), [0..3, 3..7, 7..8]);
  assert_eq!(columns[0].reason, Reason::Daily);
  assert_eq!(columns[2].reason, Reason::Good, "one song left");
  // The one waiting for the next visit loses them too.
  let _ = app.on_show(Screen::Home);
  assert!(!shown(&app).contains(&"Invented 8".to_string()));
}

#[test]
fn clearing_the_listens_empties_the_row_and_asks_again() {
  let mut app = app();
  app.now_take(&answer(0, 10));
  app.clock = Clock::fixed(NOW_MS + 5, 60);
  app.update(Message::Ui(UiMessage::ClearListening));
  assert!(shown(&app).is_empty());
  assert_eq!(app.ui.home.now.asked.map(|at| at.ms), Some(NOW_MS + 5));
  assert!(app.now_waiting());
}

#[test]
fn only_columns_on_a_screen_in_front_count() {
  let mut app = app();
  app.now_take(&answer(0, 10));
  assert!(app.now_on_screen().is_empty());
  ui(&mut app, NowMessage::Column(2, true));
  assert!(app.now_on_screen().is_empty(), "the row is off the page");
  ui(&mut app, NowMessage::Row(true));
  assert_eq!(app.now_on_screen(), [id(8), id(9)]);
  ui(&mut app, NowMessage::Column(0, true));
  ui(&mut app, NowMessage::Column(2, false));
  assert_eq!(app.now_on_screen(), [id(0), id(1), id(2), id(3)]);
  app.update(Message::WindowFocused(false));
  assert!(app.now_on_screen().is_empty());
  app.update(Message::WindowFocused(true));
  app.window.main_hidden = true;
  assert!(app.now_on_screen().is_empty());
  app.window.main_hidden = false;
  app.screen = Screen::Settings;
  assert!(app.now_on_screen().is_empty());
  // A new visit starts over.
  app.screen = Screen::Home;
  let _ = app.on_show(Screen::Home);
  assert!(app.now_on_screen().is_empty());
}

/// Thirty songs heard over twenty days.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..200_i64).map(|n| {
    let song = (n * n % 30) as usize;
    let listen = Listen {
      song: id(song),
      device: Device {
        id: DeviceId(0),
        kind: DeviceKind::Computer,
      },
      source: Source::Riff,
      start: Moment {
        ms: NOW_MS - (20 - n / 10) * 24 * HOUR + n % 10 * 300_000,
        offset_minutes: 60,
      },
      estimated: false,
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
      title: format!("Invented {song}"),
      artist: format!("Painter {song}"),
      seconds: Some(200),
    };
    (listen, info)
  }));
  log
}

/// Plays the tasks of the engine to their end; every effect seen on the way.
fn settle(app: &mut App, effects: Vec<Effect>, dir: &Path) -> Vec<Effect> {
  let mut effects = effects;
  let mut seen = Vec::new();
  while !effects.is_empty() {
    let mut next = Vec::new();
    for effect in effects {
      let Effect::Taste(mut job) = effect else {
        seen.push(effect);
        continue;
      };
      for order in &mut job.orders {
        if let Order::Rebuild(input) = order {
          input.dir = dir.to_path_buf();
        }
      }
      next.extend(app.update(Message::Taste(Box::new(job.run()))));
    }
    effects = next;
  }
  seen
}

#[test]
fn the_engine_fills_the_row_and_learns_what_stayed_on_the_screen() {
  let dir = TempDir::new("now-row");
  let mut app = app();
  app.data.favorites = (0..40).map(track).collect();
  app.data.history = (0..8).map(track).collect();
  app.ui.home.started = false;
  let mut effects = app.start_home();
  effects.extend(app.update(Message::ListenLogRead(Box::new(Read {
    log: log(),
    dirty: false,
  }))));
  let mut file = Reserve::default();
  file.loaded = true;
  effects.extend(app.update(Message::Neighbours(Reply::Loaded(Box::new(file)))));
  settle(&mut app, effects, &dir);

  let row = shown(&app);
  assert!((8..=24).contains(&row.len()), "{row:?}");
  // "Jump back in" already shows these.
  for n in 0..6 {
    assert!(!row.contains(&format!("Invented {n}")), "{row:?}");
  }

  // The file of the engine is written at most every ten minutes.
  app.clock = Clock::fixed(NOW_MS + HOUR / 4, 60);
  app.update(Message::WindowFocused(false));
  let mut effects = ui(&mut app, NowMessage::Row(true));
  effects.extend(ui(&mut app, NowMessage::Column(0, true)));
  assert!(!writes(&settle(&mut app, effects, &dir)));
  let effects = app.update(Message::WindowFocused(true));
  assert!(writes(&settle(&mut app, effects, &dir)));
}

fn writes(effects: &[Effect]) -> bool {
  effects
    .iter()
    .any(|effect| matches!(effect, Effect::WriteTaste(_)))
}
