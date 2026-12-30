use super::*;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply as Neighbours, Reserve};
use crate::settings::NativeSettings;
use crate::taste::Order;
use crate::test_temp::TempDir;
use crate::ui::{AutoplayFound, ListId, PlayerMessage, ReplyTag, TrackCommand, UiMessage};
use crate::user_data::{SongMixes, UserData};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use riff_core::events::CoreEvent;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_taste::{Device, DeviceId, DeviceKind, End, Facts, Listen, Moment, Page, Song, Source};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const DAY: i64 = 86_400_000;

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

fn local(n: usize) -> Track {
  Track {
    id: Some(format!("file{n}")),
    title: Some(format!("Recorded {n}")),
    artist: Some(format!("Singer {n}")),
    platform: Some("local".to_string()),
    path: Some(format!("C:/Music/{n}.mp3")),
    ..Track::default()
  }
}

fn id(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:video{n:06}"))
}

fn listen(song: SongId, ms: i64) -> Listen {
  Listen {
    song,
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
  }
}

/// `count` songs of as many artists, heard over the last twenty days.
fn log(count: usize) -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..count * 3).map(|n| {
    let song = n % count;
    let info = SongInfo {
      title: format!("Invented {song}"),
      artist: format!("Painter {song}"),
      seconds: Some(200),
    };
    let days = 20 - (n / count * 6) as i64;
    (
      listen(id(song), NOW_MS - days * DAY + n as i64 * 300_000),
      info,
    )
  }));
  log
}

/// The page of song `seed`: eight songs never heard.
fn panel(seed: usize) -> Panel {
  Panel {
    seed: Some(format!("video{seed:06}")),
    lyrics: None,
    songs: std::iter::once(seed)
      .chain((0..8).map(|n| 500 + seed * 10 + n))
      .map(|n| Listed {
        id: format!("video{n:06}"),
        title: format!("Invented {n}"),
        artist: format!("Sculptor {n}"),
        album: None,
        seconds: Some(200),
        year: None,
        kind: Some(Kind::Audio),
        cover: String::new(),
      })
      .collect(),
  }
}

/// Plays every task of the engine to its end; all the effects seen on the way.
fn run(app: &mut App, effects: Vec<Effect>, dir: &Path) -> Vec<Effect> {
  let mut seen = Vec::new();
  let mut waiting = effects;
  while !waiting.is_empty() {
    let mut next = Vec::new();
    for effect in waiting {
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
    waiting = next;
  }
  seen
}

fn send(app: &mut App, message: Message, dir: &Path) -> Vec<Effect> {
  let effects = app.update(message);
  run(app, effects, dir)
}

fn player(app: &mut App, message: PlayerMessage, dir: &Path) -> Vec<Effect> {
  send(app, Message::Player(message), dir)
}

fn ui(app: &mut App, message: UiMessage, dir: &Path) -> Vec<Effect> {
  send(app, Message::Ui(message), dir)
}

fn audio(app: &mut App, event: AudioEvent, dir: &Path) -> Vec<Effect> {
  send(app, Message::Audio(event), dir)
}

/// The current track has sounded for `seconds`.
fn hear(app: &mut App, seconds: u64, dir: &Path) -> Vec<Effect> {
  let mut effects = audio(
    app,
    AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    },
    dir,
  );
  let position = AudioEvent::Position(Duration::from_secs(seconds));
  effects.extend(audio(app, position, dir));
  effects
}

fn end(app: &mut App, dir: &Path) -> Vec<Effect> {
  let mut effects = hear(app, 199, dir);
  effects.extend(audio(app, AudioEvent::Ended, dir));
  effects
}

/// An application that heard `known` songs and holds `pages` pages, its engine built.
fn app_with(dir: &Path, favorites: Vec<Track>, known: usize, pages: usize) -> App {
  let data = UserData {
    favorites,
    autoplay: true,
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app.clock = Clock::fixed(NOW_MS, 60);
  let read = Read {
    log: if known == 0 {
      ListenLog::new(7)
    } else {
      log(known)
    },
    dirty: false,
  };
  send(&mut app, Message::ListenLogRead(Box::new(read)), dir);
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let loaded = Neighbours::Loaded(Box::new(reserve));
  send(&mut app, Message::Neighbours(loaded), dir);
  for seed in 0..pages {
    let event = CoreEvent::Neighbours(Arc::new(panel(seed)));
    send(&mut app, Message::Core(event), dir);
  }
  app
}

fn app(dir: &Path) -> App {
  app_with(dir, (0..10).map(track).collect(), 60, 5)
}

fn play_favorite(app: &mut App, place: usize, dir: &Path) -> Vec<Effect> {
  let message = UiMessage::RowActivated(ListId::Favorites, place);
  ui(app, message, dir)
}

/// The paths of the radios asked for on the network.
fn requests(effects: &[Effect]) -> Vec<&'static str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::PrepareAutoplay { .. } => Some("autoplay"),
      Effect::CoreJson { path, .. } if ["/api/radio", "/api/vibe"].contains(path) => Some(*path),
      _ => None,
    })
    .collect()
}

fn ids(tracks: &[Track]) -> Vec<String> {
  tracks
    .iter()
    .map(|track| track.id.clone().unwrap_or_default())
    .collect()
}

fn number(track: &Track) -> usize {
  let id = track.id.as_deref().unwrap_or_default();
  id.trim_start_matches("video").parse().unwrap_or(usize::MAX)
}

fn current(app: &App) -> usize {
  app.player.current.as_ref().map_or(usize::MAX, number)
}

/// The end of the list of favorites, with what follows it.
fn chained(dir: &Path) -> App {
  let mut app = app(dir);
  play_favorite(&mut app, 9, dir);
  end(&mut app, dir);
  app
}

/// The current song of Riff sounds, then is skipped.
fn skip(app: &mut App, dir: &Path) -> Vec<Effect> {
  let mut effects = hear(app, 3, dir);
  effects.extend(player(app, PlayerMessage::Next, dir));
  effects
}

#[test]
fn a_list_is_followed_by_the_engine_without_any_request() {
  let dir = TempDir::new("next-end");
  let mut app = app(&dir);
  let mut effects = play_favorite(&mut app, 9, &dir);
  effects.extend(end(&mut app, &dir));
  let added = &app.player.queue[10..];
  assert_eq!(added.len(), PLACES);
  let fresh = added.iter().filter(|track| number(track) >= 500).count();
  assert!(fresh > 0 && fresh < PLACES, "known and new: {fresh}");
  assert!(added.iter().all(|track| number(track) >= 10), "not queued");
  // Spread: never two halves.
  let first = added.iter().take(12).filter(|t| number(t) >= 500).count();
  assert!(first > 0 && first < fresh, "{first} of {fresh}");
  assert_eq!(current(&app), number(&added[0]));
  assert_eq!(app.player.asked.origin, Origin::Autoplay);
  assert!(app.player.radio && app.player.radio_seed.is_none());
  assert!(app.player.radio_continuation.is_none());
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert!(
    !effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text.starts_with("Radio")))
  );
}

#[test]
fn a_local_file_at_the_end_with_an_empty_engine_asks_nothing_and_loops() {
  let dir = TempDir::new("next-local");
  let mut app = app_with(&dir, vec![local(0), local(1)], 0, 0);
  let mut effects = play_favorite(&mut app, 1, &dir);
  effects.extend(end(&mut app, &dir));
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!(ids(&app.player.queue), ["file0", "file1"]);
  assert_eq!(ids(app.player.current.as_slice()), ["file0"]);
  assert!(!app.ui.autoplay_waiting && !app.ui.autoplay_loading);
}

#[test]
fn a_youtube_song_at_the_end_with_an_empty_engine_asks_for_its_radio() {
  let dir = TempDir::new("next-rescue");
  let mut app = app_with(&dir, vec![track(1)], 0, 0);
  let mut effects = play_favorite(&mut app, 0, &dir);
  effects.extend(end(&mut app, &dir));
  assert_eq!(requests(&effects), ["autoplay"]);
  assert!(app.ui.autoplay_waiting);
  let found = AutoplayFound {
    tracks: vec![track(2)],
    continuation: Some("TOKEN".to_string()),
    seed: Some(track(1)),
  };
  player(
    &mut app,
    PlayerMessage::AutoplayReady(Box::new(found)),
    &dir,
  );
  assert_eq!(current(&app), 2);
  assert_eq!(app.player.radio_seed, Some(track(1)));
}

#[test]
fn the_few_songs_of_the_engine_serve_when_no_radio_can() {
  let dir = TempDir::new("next-few");
  // Two songs never heard beside a file: fewer than five.
  let mut app = app_with(&dir, vec![local(0)], 2, 0);
  play_favorite(&mut app, 0, &dir);
  end(&mut app, &dir);
  assert_eq!(app.player.queue.len(), 3);
  assert!(current(&app) < 2);

  let dir = TempDir::new("next-few-youtube");
  let mut app = app_with(&dir, vec![track(9)], 2, 0);
  play_favorite(&mut app, 0, &dir);
  let effects = end(&mut app, &dir);
  assert_eq!(requests(&effects), ["autoplay"]);
  let found = AutoplayFound {
    tracks: Vec::new(),
    continuation: None,
    seed: Some(track(9)),
  };
  player(
    &mut app,
    PlayerMessage::AutoplayReady(Box::new(found)),
    &dir,
  );
  assert_eq!(app.player.queue.len(), 3);
  assert!(current(&app) < 2);
  assert!(app.player.radio_seed.is_none());
}

#[test]
fn a_list_end_with_autoplay_off_asks_nothing() {
  let dir = TempDir::new("next-off");
  let mut app = app(&dir);
  app.data.autoplay = false;
  let mut effects = play_favorite(&mut app, 9, &dir);
  effects.extend(end(&mut app, &dir));
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!((app.player.queue.len(), current(&app)), (10, 0));
}

/// The "For you" radio on a row of six songs.
fn for_you(dir: &Path) -> App {
  let mut app = app(dir);
  app.data.song_mixes = Some(SongMixes {
    day: Some(app.today()),
    tracks: (0..6).map(track).collect(),
    ..SongMixes::default()
  });
  app
}

#[test]
fn the_for_you_radio_refills_twice_without_any_request() {
  for offline in [false, true] {
    let dir = TempDir::new("next-wave");
    let mut app = for_you(&dir);
    app.ui.home.offline = offline;
    // Offline, only what is on the disk can be played.
    if offline {
      let cached = |n| Track {
        is_cached: true,
        ..track(n)
      };
      app.data.history = (0..60).map(cached).collect();
    }
    let mut effects = player(&mut app, PlayerMessage::PlayMyWave, &dir);
    let mut lengths = vec![app.player.queue.len()];
    for _ in 0..60 {
      effects.extend(player(&mut app, PlayerMessage::Next, &dir));
      if lengths.last() != Some(&app.player.queue.len()) {
        lengths.push(app.player.queue.len());
      }
      if lengths.len() == 3 {
        break;
      }
    }
    assert_eq!(lengths.len(), 3, "offline {offline}: {lengths:?}");
    assert_eq!(requests(&effects), Vec::<&str>::new());
    let mut seen = ids(&app.player.queue);
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), app.player.queue.len(), "no song twice");
    assert!(app.player.radio && app.player.radio_seed.is_none());
    assert_eq!(app.player.asked.origin, Origin::ForYou);
  }
}

#[test]
fn an_empty_engine_refills_for_you_with_the_radio_of_the_song_and_keeps_no_seed() {
  let dir = TempDir::new("next-wave-rescue");
  let mut app = app_with(&dir, vec![track(1)], 0, 0);
  app.data.song_mixes = Some(SongMixes {
    day: Some(app.today()),
    tracks: vec![track(1), track(2)],
    ..SongMixes::default()
  });
  let effects = player(&mut app, PlayerMessage::PlayMyWave, &dir);
  assert_eq!(requests(&effects), ["/api/radio"]);
  assert!(app.player.radio_seed.is_none() && app.ui.radio_loading);
  let tag = ReplyTag::RadioRefill(app.player.radio_gen);
  let reply = json!({ "continuation": "TOKEN", "tracks": [track(3)] });
  ui(&mut app, UiMessage::Reply(tag, Ok(reply)), &dir);
  assert_eq!(app.player.queue.len(), 3);
  assert!(app.player.radio_seed.is_none() && app.player.radio_continuation.is_none());
}

#[test]
fn a_wait_ends_when_the_recommendations_are_turned_off() {
  for (favorite, rescued) in [(track(1), true), (local(1), false)] {
    let dir = TempDir::new("next-panic");
    let mut app = app_with(&dir, vec![favorite], 0, 0);
    let message = UiMessage::RowActivated(ListId::Favorites, 0);
    app.update(Message::Ui(message));
    for event in [
      AudioEvent::Loaded {
        duration: Some(Duration::from_secs(200)),
        sample_rate: 48_000,
      },
      AudioEvent::Position(Duration::from_secs(199)),
      AudioEvent::Ended,
    ] {
      // The task under way never ends.
      app.update(Message::Audio(event));
    }
    assert!(app.ui.autoplay_waiting);
    let token = app.player.token;
    app.settings.home_wave = false;
    let effects = app.update(Message::CloseMenu);
    assert_eq!(!requests(&effects).is_empty(), rescued);
    assert_eq!(app.ui.autoplay_waiting, rescued);
    if !rescued {
      assert_ne!(app.player.token, token, "playback goes on");
    }
  }
}

#[test]
fn an_answer_for_another_radio_or_track_is_dropped() {
  let dir = TempDir::new("next-stale");
  let mut app = app(&dir);
  play_favorite(&mut app, 9, &dir);
  // Asked, not answered: a list starts meanwhile.
  app.player.radio = true;
  assert!(app.ask_next(Goal::Refill(app.player.radio_gen)));
  app.ui.radio_loading = true;
  app.player.radio_gen += 1;
  let effects = app.update(Message::CloseMenu);
  run(&mut app, effects, &dir);
  assert_eq!(app.player.queue.len(), 10);
  assert!(app.ui.radio_loading, "the flag of the newer request");

  app.player.radio = false;
  app.ui.radio_loading = false;
  assert!(app.ask_next(Goal::ListEnd(app.player.track_gen)));
  app.ui.autoplay_loading = true;
  app.player.track_gen += 1;
  let effects = app.update(Message::CloseMenu);
  run(&mut app, effects, &dir);
  assert_eq!(app.player.queue.len(), 10);
  assert!(app.ui.autoplay_found.is_none() && app.ui.autoplay_loading);
}

#[test]
fn a_radio_stopped_while_it_waited_lets_the_next_one_ask() {
  let dir = TempDir::new("next-stopped");
  let mut app = app(&dir);
  play_favorite(&mut app, 9, &dir);
  app.player.radio = true;
  assert!(app.ask_next(Goal::Refill(app.player.radio_gen)));
  app.ui.radio_loading = true;
  app.player.stop_radio();
  let effects = app.update(Message::CloseMenu);
  run(&mut app, effects, &dir);
  assert_eq!(app.player.queue.len(), 10);
  assert!(!app.ui.radio_loading);
}

#[test]
fn a_history_cleared_while_it_waited_is_still_answered() {
  let dir = TempDir::new("next-cleared");
  let mut app = app(&dir);
  play_favorite(&mut app, 9, &dir);
  assert!(app.ask_next(Goal::ListEnd(app.player.track_gen)));
  app.ui.autoplay_loading = true;
  app.taste_clear();
  let effects = app.update(Message::CloseMenu);
  run(&mut app, effects, &dir);
  assert!(!app.ui.autoplay_loading);
}

#[test]
fn without_network_the_end_of_a_list_asks_nothing() {
  let dir = TempDir::new("next-offline");
  let mut app = app_with(&dir, vec![track(1), track(2)], 0, 0);
  app.ui.home.offline = true;
  let mut effects = play_favorite(&mut app, 1, &dir);
  effects.extend(end(&mut app, &dir));
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!(current(&app), 1);
}

#[test]
fn a_song_blocked_while_it_waited_does_not_enter_the_queue() {
  let dir = TempDir::new("next-blocked");
  let mut app = app(&dir);
  play_favorite(&mut app, 9, &dir);
  hear(&mut app, 6, &dir);
  let found = app.ui.autoplay_found.clone().expect("prepared");
  let first = found.tracks[0].clone();
  app.data.toggle_block_track(&first);
  end(&mut app, &dir);
  assert_eq!(app.player.queue.len(), 10 + found.tracks.len() - 1);
  assert!(!ids(&app.player.queue).contains(&first.id.unwrap_or_default()));
}

#[test]
fn three_skips_of_riff_change_the_songs_and_keep_what_was_added_by_hand() {
  let dir = TempDir::new("next-skips");
  let mut app = chained(&dir);
  let mut skipped = Vec::new();
  for _ in 0..2 {
    skipped.push(id(current(&app)));
    skip(&mut app, &dir);
  }
  skipped.push(id(current(&app)));
  app.queue_by_hand(vec![track(900), track(901)], false);
  let riff = ids(&app.player.queue[13..]);
  hear(&mut app, 3, &dir);
  let effects = app.update(Message::Player(PlayerMessage::Next));
  assert_eq!(app.player.queue.len(), 15, "what Riff had added is gone");
  let left = app.ui.next.left.as_ref().expect("another world asked");
  assert_eq!(left.songs, skipped);
  assert_eq!(ids(&app.player.queue[13..]), ["video000900", "video000901"]);
  assert_eq!(left.removed.len(), 24 - 3);
  let effects = run(&mut app, effects, &dir);
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!(current(&app), 900);
  assert!(app.player.queue.len() > 15, "asked at once");
  assert!(app.ui.next.left.is_none() && app.ui.next.skips.is_empty());
  assert_ne!(ids(&app.player.queue[15..]), riff[2..]);
}

#[test]
fn the_third_skip_waits_for_the_new_songs_and_ten_presses_ask_once() {
  let dir = TempDir::new("next-ten");
  let mut app = chained(&dir);
  for _ in 0..2 {
    skip(&mut app, &dir);
  }
  hear(&mut app, 3, &dir);
  let third = current(&app);
  let mut tasks = Vec::new();
  for _ in 0..10 {
    tasks.extend(app.update(Message::Player(PlayerMessage::Next)));
  }
  assert_eq!(current(&app), third);
  assert!(app.ui.radio_waiting);
  run(&mut app, tasks, &dir);
  assert_ne!(current(&app), third);
  assert!(!app.ui.radio_waiting && !app.ui.radio_loading);
}

#[test]
fn without_an_answer_the_queue_comes_back_after_three_skips() {
  let dir = TempDir::new("next-back");
  let mut app = chained(&dir);
  for _ in 0..2 {
    skip(&mut app, &dir);
  }
  let queue = ids(&app.player.queue);
  hear(&mut app, 3, &dir);
  let place = app.player.index.unwrap_or(0);
  // The recommendations go off while the new songs are awaited.
  app.update(Message::Player(PlayerMessage::Next));
  app.settings.home_wave = false;
  let effects = app.update(Message::CloseMenu);
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!(ids(&app.player.queue), queue);
  assert_eq!(app.player.index, Some(place + 1));
  assert_eq!(app.player.asked.origin, Origin::Autoplay);
}

#[test]
fn a_counted_listen_or_a_choice_forgets_the_skips() {
  let dir = TempDir::new("next-forget");
  let mut app = chained(&dir);
  for _ in 0..2 {
    skip(&mut app, &dir);
  }
  assert_eq!(app.ui.next.skips.len(), 2);
  let queue = app.player.queue.len();
  hear(&mut app, 1, &dir);
  for second in 2..=120 {
    let position = AudioEvent::Position(Duration::from_secs(second));
    audio(&mut app, position, &dir);
  }
  assert!(app.ui.next.skips.is_empty(), "counted");
  player(&mut app, PlayerMessage::Next, &dir);
  skip(&mut app, &dir);
  skip(&mut app, &dir);
  assert_eq!(app.ui.next.skips.len(), 2);
  assert_eq!(app.player.queue.len(), queue);
  let row = app.player.queue.len() - 1;
  ui(&mut app, UiMessage::RowActivated(ListId::Queue, row), &dir);
  assert!(app.ui.next.skips.is_empty(), "chosen by hand");
  skip(&mut app, &dir);
  assert!(
    app.ui.next.skips.is_empty(),
    "the chosen one is not of Riff"
  );
}

#[test]
fn another_queue_forgets_the_skips_and_the_radio_of_a_song_counts_none() {
  let dir = TempDir::new("next-other");
  let mut app = chained(&dir);
  for _ in 0..2 {
    skip(&mut app, &dir);
  }
  ui(
    &mut app,
    UiMessage::Track(Box::new(track(40)), TrackCommand::StartRadio),
    &dir,
  );
  assert!(app.ui.next.skips.is_empty());
  let tag = ReplyTag::RadioRefill(app.player.radio_gen);
  let reply = json!({ "tracks": [track(41), track(42), track(43), track(44), track(45)] });
  ui(&mut app, UiMessage::Reply(tag, Ok(reply)), &dir);
  for _ in 0..4 {
    skip(&mut app, &dir);
  }
  assert!(app.ui.next.skips.is_empty());
  assert_eq!(app.player.queue.len(), 6);
}

#[test]
fn the_discovery_mode_stops_with_its_button() {
  let dir = TempDir::new("next-discovery");
  let mut app = app_with(&dir, Vec::new(), 0, 0);
  app.data.discovery = true;
  assert!(app.discovers());
  app.settings.home_hidden = vec!["sp-made-sec".to_string()];
  assert!(!app.discovers());
  app.settings.home_hidden.clear();
  assert!(app.discovers(), "back with the section");
}

/// An engine that heard forty songs of each genre, on its own days: the pages of one never name the other.
fn genres(names: &[&str]) -> Engine {
  let (mut songs, mut listens, mut pages) = (Vec::new(), Vec::new(), Vec::new());
  for (genre, name) in names.iter().enumerate() {
    let key = |n: usize| SongId::new(&format!("{name}{n:02}"));
    for n in 0..40 {
      songs.push(Song {
        id: key(n),
        title: format!("{name} {n}"),
        artist: format!("Band {name} {n}"),
        artists: vec![format!("Band {name} {n}")],
        album: None,
        seconds: Some(200),
        year: None,
        video: None,
        lyrics: None,
      });
      let beside: Vec<SongId> = (1..11).map(|step| key((n + step) % 40)).collect();
      pages.extend(Page::new(key(n), 0, beside));
    }
    for day in 0..12 {
      for n in 0..10 {
        let ms = NOW_MS - (30 - day * 2 - genre as i64) * DAY + n as i64 * 300_000;
        listens.push(listen(key((day as usize + n) % 30), ms));
      }
    }
  }
  listens.sort_by_key(|listen| listen.start.ms);
  let facts = Facts {
    now: moment(),
    device: DeviceId(0),
    listens: &listens,
    totals: &[],
    songs: &songs,
    pages: &pages,
    liked: &[],
    library: &[],
    gone: &[],
    refused: &[],
    refused_artists: &[],
    covers: &[],
    rest_days: [5, 6],
  };
  Engine::rebuild(&facts, riff_taste::Weights::default())
}

fn moment() -> Moment {
  Moment {
    ms: NOW_MS,
    offset_minutes: 0,
  }
}

#[test]
fn leaving_a_world_proposes_none_of_it() {
  let question = Now {
    at: moment(),
    session: &[],
    usage: Usage::Next,
    playable: None,
    hidden: &[],
    hidden_new: &[],
    refreshes: 1,
    discover: false,
  };
  let north = [SongId::new("north00")];
  let engine = genres(&["north", "south"]);
  let world = engine.world_of(&north[0]);
  assert_ne!(world, WorldId(0));
  let list = both(&engine, &question, PLACES, &[]);
  assert_eq!(list.len(), PLACES);
  assert!(
    list.iter().any(|pick| pick.world == world),
    "a list of both"
  );
  let other = both(&engine, &question, PLACES, &north);
  assert!(!other.is_empty());
  assert!(other.iter().all(|pick| pick.world != world));
  // The sundry songs hidden too, nothing else remains: the list as if the world was not left.
  let engine = genres(&["north"]);
  let world = engine.world_of(&north[0]);
  assert_ne!(world, WorldId(0));
  let mut sundry: Vec<SongId> = Vec::new();
  loop {
    let question = Now {
      hidden: &sundry,
      ..question
    };
    let left = both(&engine, &question, PLACES, &north);
    if left.iter().any(|pick| pick.world == world) {
      assert_eq!(left, both(&engine, &question, PLACES, &[]));
      break;
    }
    assert!(!left.is_empty());
    sundry.extend(left.into_iter().map(|pick| pick.song));
  }
}

#[test]
fn leaving_a_song_of_no_world_leaves_its_artist() {
  // Forty songs of ten bands, no page and no session in common: no world.
  let song = |n: usize| Song {
    id: SongId::new(&format!("loose{n:02}")),
    title: format!("Loose {n}"),
    artist: format!("Band {}", n % 10),
    artists: vec![format!("Band {}", n % 10)],
    album: None,
    seconds: Some(200),
    year: None,
    video: None,
    lyrics: None,
  };
  let songs: Vec<Song> = (0..40).map(song).collect();
  let heard = songs.iter().enumerate();
  let listens: Vec<Listen> = heard
    .map(|(n, song)| listen(song.id.clone(), NOW_MS - (n as i64 + 1) * DAY / 4))
    .collect();
  let facts = Facts {
    now: moment(),
    device: DeviceId(0),
    listens: &listens,
    totals: &[],
    songs: &songs,
    pages: &[],
    liked: &[],
    library: &[],
    gone: &[],
    refused: &[],
    refused_artists: &[],
    covers: &[],
    rest_days: [5, 6],
  };
  let engine = Engine::rebuild(&facts, riff_taste::Weights::default());
  let question = Now {
    at: moment(),
    session: &[],
    usage: Usage::Next,
    playable: None,
    hidden: &[],
    hidden_new: &[],
    refreshes: 1,
    discover: false,
  };
  let skipped = [songs[3].id.clone()];
  let artist = engine.artist_of(&skipped[0]);
  assert!(artist.is_some());
  let of_band = |list: &[Pick]| {
    let same = list
      .iter()
      .filter(|pick| engine.artist_of(&pick.song) == artist);
    same.count()
  };
  assert!(of_band(&both(&engine, &question, PLACES, &[])) > 0);
  let list = both(&engine, &question, PLACES, &skipped);
  assert!(!list.is_empty());
  assert_eq!(of_band(&list), 0);
}

#[test]
fn a_click_on_a_file_or_a_soundcloud_track_tells_youtube_nothing() {
  let dir = TempDir::new("follows-click");
  let soundcloud = Track {
    platform: Some("soundcloud".to_string()),
    ..track(31)
  };
  for clicked in [local(30), soundcloud] {
    let mut app = app(&dir);
    let started = app.start_track_radio(clicked.clone());
    assert!(app.player.asked.picked);
    let mut effects = run(&mut app, started, &dir);
    // Any message: the question starts after it.
    effects.extend(send(&mut app, Message::CloseMenu, &dir));
    assert!(requests(&effects).is_empty(), "{:?}", requests(&effects));
    assert!(app.player.radio && app.player.radio_seed.is_none());
    assert!(
      app.player.queue.len() > ENOUGH,
      "the engine chose what follows"
    );
    // Asked for by name, the radio is still that of the track.
    let command = UiMessage::Track(Box::new(clicked), crate::ui::TrackCommand::StartRadio);
    let effects = ui(&mut app, command, &dir);
    assert_eq!(requests(&effects), ["/api/radio"]);
  }
}

#[test]
fn a_song_read_from_the_disk_asks_for_no_radio() {
  let dir = TempDir::new("follows-cached");
  let mut app = app(&dir);
  app.player.current = Some(track(1));
  assert!(app.streamed_by_youtube().is_some());
  app.player.current = Some(Track {
    is_cached: true,
    ..track(1)
  });
  assert!(app.streamed_by_youtube().is_none());
}

#[test]
fn a_page_moves_up_the_artists_heard_lately_and_keeps_the_order_otherwise() {
  let page = || -> Vec<Track> { (0..6).map(track).collect() };
  let mut log = ListenLog::new(7);
  assert_eq!(rank_page(page(), &log, NOW_MS), page());
  assert_eq!(rank_page(Vec::new(), &log, NOW_MS), Vec::new());
  let info = |artist: &str| SongInfo {
    title: "Invented".to_string(),
    artist: artist.to_string(),
    seconds: Some(200),
  };
  // The fifth, heard ten times with a guest; the sixth, skipped as often, and long ago.
  log.extend((0..10).map(|n| (listen(id(4), NOW_MS - n * DAY), info("Painter 4, Guest"))));
  log.extend((0..10).map(|n| {
    let skipped = Listen {
      heard: Some(4),
      ..listen(id(5), NOW_MS - n * DAY)
    };
    (skipped, info("Painter 5"))
  }));
  log.extend((0..10).map(|n| (listen(id(3), NOW_MS - (90 + n) * DAY), info("Painter 3"))));
  assert_eq!(
    ids(&rank_page(page(), &log, NOW_MS)),
    [4, 0, 1, 2, 3, 5].map(|n| format!("video{n:06}"))
  );
}

#[test]
fn ranking_a_page_is_quick_with_a_long_log() {
  let log = log(7_000);
  let page: Vec<Track> = (0..50).map(track).collect();
  // The patterns that split the artists are built once a session.
  rank_page(vec![track(0)], &log, NOW_MS);
  let started = std::time::Instant::now();
  let ranked = rank_page(page, &log, NOW_MS);
  // A debug build on a busy machine: the 5 ms of the specification are for a release build.
  assert!(started.elapsed() < Duration::from_millis(500));
  assert_eq!(ranked.len(), 50);
}

#[test]
fn the_page_of_a_song_radio_is_sorted_before_it_enters_the_queue() {
  let dir = TempDir::new("next-sort");
  let mut app = app_with(&dir, vec![track(100)], 60, 0);
  ui(
    &mut app,
    UiMessage::Track(Box::new(track(100)), TrackCommand::StartRadio),
    &dir,
  );
  let tag = ReplyTag::RadioRefill(app.player.radio_gen);
  let reply = json!({
    "continuation": "TOKEN",
    "tracks": [track(701), track(702), track(703), track(5)],
  });
  ui(&mut app, UiMessage::Reply(tag, Ok(reply)), &dir);
  assert_eq!(number(&app.player.queue[1]), 5);
  assert_eq!(app.player.radio_continuation.as_deref(), Some("TOKEN"));
}

/// The rest of the queue.
fn upcoming(app: &App) -> Vec<String> {
  ids(app.player.up_next())
}

fn shares(some: &[String], others: &[String]) -> bool {
  some.iter().any(|id| others.contains(id))
}

fn undo(app: &mut App, dir: &Path) {
  let (offered, _) = app.undo.as_ref().expect("an offer to undo");
  let message = Message::Undo(*offered);
  send(app, message, dir);
}

fn toasts(effects: &[Effect]) -> Vec<String> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::Toast(message, _) => Some(message.clone()),
      _ => None,
    })
    .collect()
}

#[test]
fn a_refresh_replaces_the_songs_of_riff_and_keeps_the_current_one_and_those_added_by_hand() {
  type Start = fn(&Path) -> App;
  let starts: [(&str, Start); 4] = [
    ("autoplay", chained),
    ("for you", |dir| {
      let mut app = for_you(dir);
      player(&mut app, PlayerMessage::PlayMyWave, dir);
      app
    }),
    ("right now", |dir| {
      let mut app = app(dir);
      play_favorite(&mut app, 0, dir);
      app.player.came_from(Origin::Now);
      app
    }),
    ("mix", |dir| {
      let mut app = app(dir);
      play_favorite(&mut app, 0, dir);
      app.player.came_from(Origin::Mix);
      app
    }),
  ];
  for (name, start) in starts {
    let dir = TempDir::new("next-refresh");
    let mut app = start(&dir);
    app.queue_by_hand(vec![track(900), track(901)], false);
    let before = app.player.clone();
    let old = upcoming(&app)[2..].to_vec();
    assert!(old.len() > 2, "{name}: {old:?}");
    assert_eq!(app.renewal(), Some(Renewal::Songs), "{name}");
    let effects = ui(&mut app, UiMessage::RenewQueue, &dir);
    assert_eq!(requests(&effects), Vec::<&str>::new(), "{name}");
    let new = upcoming(&app);
    assert_eq!(app.player.current, before.current, "{name}");
    assert_eq!(new[..2], ["video000900", "video000901"], "{name}");
    assert_eq!(app.player.pending_manual(), 2, "{name}");
    assert!(new.len() > ENOUGH && !shares(&new, &old), "{name}: {new:?}");
    // Twice in a row: other songs again.
    ui(&mut app, UiMessage::RenewQueue, &dir);
    assert!(!shares(&upcoming(&app)[2..], &new[2..]), "{name}");
    undo(&mut app, &dir);
    assert_eq!(upcoming(&app), new, "{name}: one step back");
    assert_eq!(app.player.index, before.index, "{name}");
  }
}

#[test]
fn undo_gives_back_the_queue_a_refresh_changed() {
  let dir = TempDir::new("next-refresh-undo");
  let mut app = chained(&dir);
  let before = app.player.clone();
  ui(&mut app, UiMessage::RenewQueue, &dir);
  assert_ne!(app.player.queue, before.queue);
  undo(&mut app, &dir);
  assert_eq!(app.player.queue, before.queue);
  assert_eq!(app.player.index, before.index);
  assert_eq!(
    app.player.asked_places(0, 99).collect::<Vec<_>>(),
    before.asked_places(0, 99).collect::<Vec<_>>()
  );
}

/// The radio of a YouTube song, three songs waiting.
fn song_radio(dir: &Path) -> App {
  let mut app = app_with(dir, Vec::new(), 0, 0);
  let effects = app.start_track_radio(track(1));
  run(&mut app, effects, dir);
  let tag = ReplyTag::RadioRefill(app.player.radio_gen);
  let page = json!({ "continuation": "TWO", "tracks": [track(2), track(3), track(4)] });
  ui(&mut app, UiMessage::Reply(tag, Ok(page)), dir);
  assert_eq!(upcoming(&app).len(), 3);
  app
}

#[test]
fn the_radio_of_a_song_is_refreshed_with_its_next_page_once_it_is_there() {
  let dir = TempDir::new("next-refresh-radio");
  let mut app = song_radio(&dir);
  let before = app.player.queue.clone();
  let effects = ui(&mut app, UiMessage::RenewQueue, &dir);
  let body = effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      path: "/api/radio",
      body,
      ..
    } => body.clone(),
    _ => None,
  });
  let body: Value = serde_json::from_str(&body.expect("asked")).expect("json");
  assert_eq!(body["continuation"], "TWO");
  assert!(app.renewing(), "the button is greyed");
  assert_eq!(
    app.player.queue, before,
    "nothing leaves before the others are there"
  );
  assert!(
    ui(&mut app, UiMessage::RenewQueue, &dir).is_empty(),
    "asked once"
  );
  let tag = ReplyTag::Renewal(app.player.queue_gen);
  // A song of the page is one of those leaving.
  let page = json!({ "continuation": "THREE", "tracks": [track(3), track(5), track(6)] });
  ui(&mut app, UiMessage::Reply(tag, Ok(page)), &dir);
  assert_eq!(upcoming(&app), ["video000005", "video000006"]);
  assert_eq!(
    app.player.asked_places(1, 2).next(),
    Some(Asked::of(Origin::Radio))
  );
  assert!(!app.renewing());
  undo(&mut app, &dir);
  assert_eq!(app.player.queue, before);
}

#[test]
fn without_network_a_refresh_loses_nothing_and_says_so() {
  let failed = || Err("offline".to_string());
  let nothing_new = || Ok(json!({ "tracks": [track(2)] }));
  for reply in [failed(), nothing_new()] {
    let dir = TempDir::new("next-refresh-offline");
    let mut app = song_radio(&dir);
    let before = app.player.queue.clone();
    ui(&mut app, UiMessage::RenewQueue, &dir);
    let tag = ReplyTag::Renewal(app.player.queue_gen);
    let effects = ui(&mut app, UiMessage::Reply(tag, reply), &dir);
    assert_eq!(app.player.queue, before);
    assert_eq!(
      toasts(&effects),
      ["No other songs found, the queue stays as it is"]
    );
    assert!(app.undo.is_none() && !app.renewing());
    assert_eq!(app.renewal(), Some(Renewal::Songs), "it can be tried again");
  }
  // The engine off and no network: no request, the same message.
  let dir = TempDir::new("next-refresh-alone");
  let mut app = chained(&dir);
  let before = app.player.queue.clone();
  app.settings.home_wave = false;
  app.ui.home.offline = true;
  let effects = ui(&mut app, UiMessage::RenewQueue, &dir);
  assert_eq!(requests(&effects), Vec::<&str>::new());
  assert_eq!(toasts(&effects).len(), 1);
  assert_eq!(app.player.queue, before);
}

#[test]
fn a_queue_that_ends_while_a_refresh_waits_goes_on_with_its_answer() {
  for found in [vec![track(5)], Vec::new()] {
    let dir = TempDir::new("next-refresh-end");
    let mut app = song_radio(&dir);
    ui(&mut app, UiMessage::RenewQueue, &dir);
    let mut asked = Vec::new();
    for _ in 0..4 {
      asked.extend(player(&mut app, PlayerMessage::Next, &dir));
    }
    assert_eq!(current(&app), 4);
    assert!(app.ui.radio_waiting);
    assert_eq!(
      requests(&asked),
      Vec::<&str>::new(),
      "one request at a time"
    );
    let tag = ReplyTag::Renewal(app.player.queue_gen);
    let more = !found.is_empty();
    let reply = json!({ "tracks": found });
    let effects = ui(&mut app, UiMessage::Reply(tag, Ok(reply)), &dir);
    if more {
      assert_eq!(current(&app), 5);
      assert!(!app.ui.radio_waiting);
    } else {
      assert_eq!(
        requests(&effects),
        ["/api/radio"],
        "asked as without a refresh"
      );
    }
  }
}

#[test]
fn a_shuffled_list_is_drawn_again_and_never_the_same() {
  for left in [2, 3, 9] {
    for _ in 0..20 {
      let dir = TempDir::new("next-refresh-draw");
      let mut app = app_with(&dir, (0..=left).map(track).collect(), 0, 0);
      let list = app.data.favorites.clone();
      app.play_all(list, "favorites".to_string(), true);
      send(&mut app, Message::NoOp, &dir);
      app.queue_by_hand(vec![track(900)], false);
      let before = app.player.clone();
      assert_eq!(app.renewal(), Some(Renewal::Draw));
      ui(&mut app, UiMessage::RenewQueue, &dir);
      assert_eq!(app.player.queue[..2], before.queue[..2]);
      let (mut old, mut new) = (ids(&before.queue), ids(&app.player.queue));
      assert_ne!(old, new);
      undo(&mut app, &dir);
      assert_eq!(app.player.queue, before.queue);
      old.sort();
      new.sort();
      assert_eq!(old, new, "the same songs");
    }
  }
}

#[test]
fn a_list_in_its_order_and_a_jam_have_no_refresh() {
  let dir = TempDir::new("next-refresh-none");
  let mut app = app(&dir);
  play_favorite(&mut app, 0, &dir);
  assert_eq!(app.renewal(), None);
  app.player.came_from(Origin::Radio);
  assert_eq!(app.renewal(), Some(Renewal::Songs));
  app.jam = Some(Box::new(crate::jam::state::JamState::new(
    crate::jam::Role::Host,
    "Ana",
  )));
  assert_eq!(app.renewal(), None);
  let before = app.player.queue.clone();
  ui(&mut app, UiMessage::RenewQueue, &dir);
  assert_eq!(app.player.queue, before);
}
