use super::*;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply, Reserve};
use crate::prefs::NOW_SECTION;
use crate::settings::NativeSettings;
use crate::taste::{Order, Saved};
use crate::test_temp::TempDir;
use crate::ui::{ListId, TrackCommand, UiMessage};
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_taste::{
  Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, Signal, Source, WorldId,
};
use std::path::Path;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

fn track(n: usize) -> Track {
  Track {
    id: Some(format!("video{n:06}")),
    title: Some(format!("Invented {n}")),
    artist: Some(format!("Painter {}", n / 2)),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    thumbnail: Some(format!("https://covers.invalid/{n}.jpg")),
    ..Track::default()
  }
}

fn id(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:video{n:06}"))
}

/// Ninety songs liked, none of them read yet.
fn app() -> App {
  let data = UserData {
    favorites: (0..90).map(track).collect(),
    history: (0..8).map(track).collect(),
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
  app
}

/// Every song heard five times at this hour, the latest days for the first half, weeks ago for the second.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..450).map(|n| {
    let song = n % 90;
    let age = if song < 45 { 1 } else { 50 };
    let ms = NOW_MS - (age + n as i64 / 90) * DAY + song as i64 * 210_000;
    let listen = Listen {
      song: id(song),
      device: Device {
        id: DeviceId(0),
        kind: DeviceKind::Computer,
      },
      source: Source::Riff,
      start: Moment {
        ms,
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
      artist: format!("Painter {}", song / 2),
      seconds: Some(200),
    };
    (listen, info)
  }));
  log
}

/// Plays the tasks of the engine to their end; every other effect seen on the way.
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

/// The home once its first screen is drawn and the engine has answered.
fn launched(app: &mut App, dir: &Path) -> Vec<Effect> {
  let mut effects = app.start_home();
  effects.extend(app.update(Message::ListenLogRead(Box::new(Read {
    log: log(),
    dirty: false,
  }))));
  let mut file = Reserve::default();
  file.loaded = true;
  effects.extend(app.update(Message::Neighbours(Reply::Loaded(Box::new(file)))));
  settle(app, effects, dir)
}

fn mixes(app: &App) -> &[DailyMix] {
  let mixes = app.data.daily_mixes.as_ref();
  mixes.map_or(&[], |mixes| &mixes.mixes)
}

fn card_ids(app: &App) -> Vec<&str> {
  let mixes = mixes(app).iter();
  mixes.filter_map(|mix| mix.id.as_deref()).collect()
}

fn asks_a_service(effects: &[Effect]) -> bool {
  effects.iter().any(|effect| {
    let effect = format!("{effect:?}");
    effect.contains("/api/radio") || effect.contains("/api/vibe")
  })
}

fn assert_apart_from_right_now(app: &App) {
  let now: HashSet<SongId> = app.now_songs().cloned().collect();
  assert!(!now.is_empty());
  assert!(!mixes(app).is_empty());
  for mix in mixes(app) {
    for one in &mix.tracks {
      let id = song_id(one, &app.data.platform);
      assert!(!now.contains(&id), "{id} in {:?}", mix.title);
    }
  }
}

#[test]
fn the_cards_hold_nothing_of_right_now_and_nothing_is_asked_of_a_service() {
  let dir = TempDir::new("mixes-launch");
  let mut app = app();
  let effects = launched(&mut app, &dir);
  assert!(!asks_a_service(&effects));
  assert_apart_from_right_now(&app);
  assert_eq!(card_ids(&app)[0], "mix-moment");
  assert_eq!(mixes(&app)[0].title.as_deref(), Some("Morning mix"));
  assert!(
    mixes(&app)
      .iter()
      .all(|mix| mix.tracks.len() >= MIX_MIN_TRACKS)
  );
  assert_eq!(
    app.data.daily_mixes.as_ref().and_then(|m| m.day.clone()),
    Some(app.today())
  );

  // "Refresh" draws again, and the cards follow at once.
  let before = app.data.daily_mixes.clone();
  let effects = app.update(Message::Ui(UiMessage::HomeRefresh));
  let effects = settle(&mut app, effects, &dir);
  assert!(!asks_a_service(&effects));
  assert_ne!(app.data.daily_mixes, before);
  assert_apart_from_right_now(&app);

  // Neither a card, nor the page of a mix, nor what it queues asks a server for a cover.
  let local = |app: &App| {
    let wanted = app.wanted_images();
    let web = wanted
      .iter()
      .filter(|key| crate::offline::is_remote(&key.url));
    web
      .filter(|key| key.url.contains("covers.invalid") && !key.url.ends_with("&disk=1"))
      .map(|key| key.url.clone())
      .collect::<Vec<_>>()
  };
  let cards = mixes(&app).len();
  assert!(
    mix_covers(&mixes(&app)[0])
      .iter()
      .all(|url| url.ends_with("&disk=1"))
  );
  let effects = app.update(Message::Ui(UiMessage::OpenMix(cards - 1)));
  assert!(!asks_a_service(&effects));
  assert!(app.ui.album.is_mix());
  let hero = app.ui.album.album.cover.as_deref().expect("cover");
  assert!(hero.ends_with("&disk=1"));
  assert!(
    app
      .ui
      .album
      .grid_covers
      .iter()
      .all(|url| url.ends_with("&disk=1"))
  );
  assert!(app.visible_rows(ListId::Album).count() > 0);
  assert!(local(&app).is_empty(), "{:?}", local(&app));
}

#[test]
fn a_late_answer_waits_for_the_next_visit() {
  let dir = TempDir::new("mixes-late");
  let mut app = app();
  launched(&mut app, &dir);
  let before = app.data.daily_mixes.clone();
  // Long after the home opened, an answer comes that nothing forced.
  app.clock = Clock::fixed(NOW_MS + HOUR / 60, 60);
  app.ui.home.mixes.draw = 7;
  app.mixes_ask();
  let effects = app.update(Message::CloseMenu);
  settle(&mut app, effects, &dir);
  assert_eq!(app.data.daily_mixes, before);
  let effects = app.update(Message::Navigate(Screen::Library));
  settle(&mut app, effects, &dir);
  let effects = app.update(Message::Navigate(Screen::Home));
  assert_ne!(app.data.daily_mixes, before);
  settle(&mut app, effects, &dir);
  assert_apart_from_right_now(&app);
}

#[test]
fn cards_of_another_part_of_the_day_are_replaced_even_read() {
  let dir = TempDir::new("mixes-outdated");
  let mut app = app();
  launched(&mut app, &dir);
  assert_eq!(mixes(&app)[0].title.as_deref(), Some("Morning mix"));
  // The answer of the afternoon takes more than the 0.7 s of an opening.
  app.clock = Clock::fixed(NOW_MS + 6 * HOUR, 60);
  app.mixes_ask();
  let effects = app.update(Message::CloseMenu);
  settle(&mut app, effects, &dir);
  assert_eq!(app.screen, Screen::Home);
  assert!(
    mixes(&app)
      .iter()
      .all(|mix| mix.title.as_deref() != Some("Morning mix"))
  );
}

#[test]
fn a_part_of_the_day_that_changed_asks_for_the_mixes_again() {
  let dir = TempDir::new("mixes-moment");
  let mut app = app();
  launched(&mut app, &dir);
  app.clock = Clock::fixed(NOW_MS + 6 * HOUR, 60);
  app.screen = Screen::Library;
  let effects = app.update(Message::Navigate(Screen::Home));
  settle(&mut app, effects, &dir);
  let effects = app.update(Message::Navigate(Screen::Home));
  settle(&mut app, effects, &dir);
  assert!(!card_ids(&app).is_empty());
  assert!(
    mixes(&app)
      .iter()
      .all(|mix| mix.title.as_deref() != Some("Morning mix"))
  );
}

#[test]
fn a_hidden_section_asks_nothing_and_a_hidden_right_now_does_not_hold_the_mixes() {
  let dir = TempDir::new("mixes-hidden");
  let mut hidden = app();
  hidden.settings.home_hidden = vec![DAILY_MIXES.to_string()];
  launched(&mut hidden, &dir);
  assert!(hidden.data.daily_mixes.is_none());

  let mut alone = app();
  alone.settings.home_hidden = vec![NOW_SECTION.to_string()];
  launched(&mut alone, &dir);
  assert!(!mixes(&alone).is_empty());
}

#[test]
fn a_cleared_history_takes_its_mixes_and_names_with_it() {
  let dir = TempDir::new("mixes-clear");
  let mut app = app();
  launched(&mut app, &dir);
  app.taste.worlds = vec![WorldName {
    artists: vec!["Painter 1".to_string()],
    songs: vec![id(1)],
  }];
  let _ = app.taste_clear();
  assert!(app.data.daily_mixes.is_none());
  assert!(app.taste.worlds.is_empty());
}

fn pick(n: usize) -> Pick {
  Pick {
    song: id(n),
    world: WorldId(1),
    why: Why::Signal(Signal::Burst3),
  }
}

fn answer(range: std::ops::Range<usize>) -> Mixes {
  Mixes {
    repeat: range.map(pick).collect(),
    ..Mixes::default()
  }
}

/// The engine answers these mixes.
fn take(app: &mut App, answer: &Mixes) {
  let list = app.proposals(answer.picks().cloned().collect());
  app.taste_give(MIXES, list);
  let _ = app.mixes_take(answer);
}

#[test]
fn what_is_blocked_while_the_engine_works_is_left_out() {
  let mut app = app();
  app.data.toggle_block_track(&track(1));
  app.data.toggle_block_artist("Painter 2");
  take(&mut app, &answer(0..12));
  let tracks = &mixes(&app)[0].tracks;
  assert_eq!(tracks.len(), 9);
  assert!(tracks.iter().all(|one| !app.data.is_blocked(one)));
  assert!(!mixes(&app)[0].artists.contains(&"Painter 2".to_string()));
  // Too few left is no mix.
  app.screen = Screen::Library;
  take(&mut app, &answer(0..9));
  assert!(mixes(&app).is_empty());
}

#[test]
fn a_block_or_a_refusal_takes_songs_out_of_the_mixes_shown_and_waiting() {
  for command in [TrackCommand::BlockTrack, TrackCommand::Less] {
    let mut app = app();
    take(&mut app, &answer(10..20));
    app.clock = Clock::fixed(NOW_MS + HOUR, 60);
    take(&mut app, &answer(20..30));
    for n in [10, 20] {
      app.update(Message::Ui(UiMessage::Track(
        Box::new(track(n)),
        command.clone(),
      )));
    }
    assert_eq!(mixes(&app)[0].tracks.len(), 9);
    assert_eq!(mix_covers(&mixes(&app)[0]).len(), 4);
    let _ = app.mixes_home_shown();
    assert_eq!(mixes(&app)[0].tracks.len(), 9);
    assert_eq!(mixes(&app)[0].tracks[0].id, track(21).id);
  }
}

#[test]
fn the_cards_are_named_in_the_language_shown() {
  let mut app = app();
  app.i18n = std::sync::Arc::new(I18n::load("fr", Path::new("absent")));
  take(&mut app, &answer(0..10));
  // The file keeps the English title.
  assert_eq!(mixes(&app)[0].title.as_deref(), Some("On repeat"));
  let (album, _, _) = app.mix_album(0).expect("mix");
  assert_eq!(album.title.as_deref(), Some("En boucle"));
  assert_eq!(album.id.as_deref(), Some("mix-repeat"));
}

fn world(members: std::ops::Range<usize>) -> WorldMix {
  WorldMix {
    world: WorldId(1),
    picks: Vec::new(),
    members: members.map(id).collect(),
    beats: false,
  }
}

/// Names the worlds, a new one after its first song.
fn named(saved: &[WorldName], worlds: &[WorldMix]) -> (Vec<String>, Vec<WorldName>) {
  let fresh = |members: &[SongId]| {
    let first = members[0].as_str().trim_start_matches("ytmusic:video");
    vec![format!("new {}", first.parse::<usize>().expect("number"))]
  };
  let (names, kept) = name_worlds(saved, worlds, |artist| artist == "Blocked", fresh);
  (names.iter().map(|name| name.join(", ")).collect(), kept)
}

fn saved(artist: &str, songs: std::ops::Range<usize>) -> WorldName {
  WorldName {
    artists: vec![artist.to_string()],
    songs: songs.map(id).collect(),
  }
}

#[test]
fn a_world_keeps_its_name_from_one_day_to_the_next() {
  let (first, kept) = named(&[], &[world(0..30), world(30..50)]);
  assert_eq!(first, ["new 0", "new 30"]);
  // The next day: its contour moved, and it comes in another order.
  let (next, _) = named(&kept, &[world(32..55), world(3..30)]);
  assert_eq!(next, ["new 30", "new 0"]);
}

#[test]
fn the_larger_half_of_a_split_world_keeps_the_name() {
  let held = [saved("Old", 0..30)];
  let (names, kept) = named(&held, &[world(0..10), world(10..30)]);
  assert_eq!(names, ["new 0", "Old"]);
  assert_eq!(kept.len(), 2);
}

#[test]
fn a_merged_world_takes_the_name_of_its_larger_part() {
  let held = [saved("Small", 0..10), saved("Large", 10..40)];
  let (names, kept) = named(&held, &[world(0..40)]);
  assert_eq!(names, ["Large"]);
  // The other name has no song left to come back with.
  assert_eq!(kept.len(), 1);
}

#[test]
fn a_world_away_finds_its_name_again_and_a_blocked_artist_is_never_in_one() {
  let held = [saved("Away", 0..20), saved("Blocked", 20..40)];
  let (names, kept) = named(&held, &[world(20..40)]);
  assert_eq!(names, ["new 20"]);
  assert!(kept.iter().any(|name| name.artists == ["Away"]));
  let many: Vec<WorldName> = (0..20).map(|n| saved("A", n * 20..n * 20 + 20)).collect();
  assert_eq!(named(&many, &[world(900..920)]).1.len(), 12);
}

#[test]
fn a_world_is_named_after_the_two_artists_the_most_listened_to() {
  let app = app();
  let members: Vec<SongId> = [4, 5, 9, 2].map(id).into();
  assert_eq!(app.world_artists(&members), ["Painter 2", "Painter 4"]);
  assert!(
    app
      .world_artists(&[SongId::new("ytmusic:unknown0000")])
      .is_empty()
  );
}

#[test]
fn damaged_names_are_left_out_of_the_file() {
  let long = "x".repeat(2000);
  let file = json!({
    "version": 1,
    "worlds": [
      7,
      { "artists": [], "songs": ["ytmusic:a"] },
      { "artists": ["A"], "songs": "no" },
      { "artists": [long], "songs": ["ytmusic:a"] },
      { "artists": ["Kept", 3, "Two", "Three"], "songs": ["ytmusic:a", null, ""] },
    ],
  });
  let saved = Saved::from_map(file.as_object().expect("object"));
  assert_eq!(saved.worlds.len(), 1);
  assert_eq!(saved.worlds[0].artists, ["Kept", "Two"]);
  assert_eq!(saved.worlds[0].songs, [SongId::new("ytmusic:a")]);
  let again: Value = serde_json::from_slice(&saved.to_json()).expect("json");
  assert_eq!(Saved::from_map(again.as_object().expect("object")), saved);
  for worlds in [json!(null), json!("x"), json!({ "a": 1 })] {
    let file = json!({ "worlds": worlds });
    assert!(
      Saved::from_map(file.as_object().expect("object"))
        .worlds
        .is_empty()
    );
  }
}
