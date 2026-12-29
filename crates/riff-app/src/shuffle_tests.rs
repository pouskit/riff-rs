use super::*;
use crate::app::Message;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::jam::Role;
use crate::jam::state::{JamState, Phase};
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply as Neighbours, Reserve};
use crate::player::PlayerState;
use crate::settings::NativeSettings;
use crate::taste::{Job, Order};
use crate::test_temp::TempDir;
use crate::ui::{ListId, PlayerMessage, UiMessage};
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, SongId, Source};
use std::path::Path;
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

/// Twenty songs heard over the last twenty days, the first ones far more than the others.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..20).flat_map(|song| {
    (0..1 + (20 - song) / 4).map(move |time| {
      let listen = Listen {
        song: SongId::new(&format!("ytmusic:video{song:06}")),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: NOW_MS - (20 - 3 * time as i64) * DAY + song as i64 * 300_000,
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
    })
  }));
  log
}

/// The task of the engine among these effects, not run yet.
fn job(effects: Vec<Effect>) -> Option<Job> {
  effects.into_iter().find_map(|effect| match effect {
    Effect::Taste(job) => Some(*job),
    _ => None,
  })
}

fn answer(app: &mut App, mut job: Job, dir: &Path) -> Vec<Effect> {
  for order in &mut job.orders {
    if let Order::Rebuild(input) = order {
      input.dir = dir.to_path_buf();
    }
  }
  app.update(Message::Taste(Box::new(job.run())))
}

/// Sends a message and plays every task of the engine to its end.
fn send(app: &mut App, message: Message, dir: &Path) {
  let mut next = job(app.update(message));
  while let Some(waiting) = next {
    next = job(answer(app, waiting, dir));
  }
}

/// Twenty favorites, the first one playing, the engine built.
fn app(dir: &Path) -> App {
  let data = UserData {
    favorites: (0..20).map(track).collect(),
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  app.player = PlayerState::new(42);
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app.clock = Clock::fixed(NOW_MS, 60);
  let read = Read {
    log: log(),
    dirty: false,
  };
  send(&mut app, Message::ListenLogRead(Box::new(read)), dir);
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let loaded = Neighbours::Loaded(Box::new(reserve));
  send(&mut app, Message::Neighbours(loaded), dir);
  let play = UiMessage::RowActivated(ListId::Favorites, 0);
  send(&mut app, Message::Ui(play), dir);
  app
}

fn toggle(app: &mut App) -> Vec<Effect> {
  app.update(Message::Player(PlayerMessage::ToggleShuffle))
}

fn queue(app: &App) -> Vec<String> {
  let queue = app.player.queue.iter();
  queue
    .map(|track| track.id.clone().unwrap_or_default())
    .collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
  ids.sort_unstable();
  ids
}

#[test]
fn the_queue_is_drawn_again_when_the_notes_answer() {
  let dir = TempDir::new("shuffle-answer");
  let mut app = app(&dir);
  let asked = job(toggle(&mut app)).unwrap();
  let before = queue(&app);
  let effects = answer(&mut app, asked, &dir);
  let after = queue(&app);
  assert_eq!(app.taste_notes(SHUFFLE).len(), 20);
  assert_ne!(after, before);
  assert_eq!(after[0], before[0]);
  assert_eq!(sorted(after), sorted(before));
  assert!(!app.player.has_reorder());
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveResume(_))),
    "the new order is saved"
  );
}

/// What happens while the question waits.
type Change = fn(&mut App);

#[test]
fn an_answer_that_comes_too_late_moves_nothing() {
  let late: [(&str, Change); 3] = [
    ("off", |app| drop(toggle(app))),
    ("list", |app| {
      let list = (0..8).map(|n| track(n + 30)).collect();
      drop(app.play_all(list, "pl:other".to_string(), false));
      drop(app.update(Message::Player(PlayerMessage::ToggleRepeat)));
    }),
    ("jam", |app| {
      let mut jam = JamState::new(Role::Guest, "me");
      jam.phase = Phase::Live;
      app.jam = Some(Box::new(jam));
    }),
  ];
  for (name, change) in late {
    let dir = TempDir::new(&format!("shuffle-late-{name}"));
    let mut app = app(&dir);
    let asked = job(toggle(&mut app)).unwrap();
    change(&mut app);
    let before = queue(&app);
    answer(&mut app, asked, &dir);
    assert_eq!(queue(&app), before, "{name}");
  }
}

#[test]
fn with_the_recommendations_off_nothing_is_asked() {
  let dir = TempDir::new("shuffle-off");
  let mut app = app(&dir);
  app.settings.home_wave = false;
  assert!(job(toggle(&mut app)).is_none());
  assert!(app.player.shuffle && app.taste_notes(SHUFFLE).is_empty());
}

#[test]
fn the_last_track_asks_for_the_next_round_without_drawing() {
  let dir = TempDir::new("shuffle-last");
  let mut app = app(&dir);
  app.player.play_at(19);
  app.player.mirror_shuffle(true);
  let before = queue(&app);
  let position = Message::Audio(AudioEvent::Position(Duration::from_secs(1)));
  send(&mut app, position.clone(), &dir);
  assert_eq!(app.taste_notes(SHUFFLE).len(), 20);
  assert_eq!(queue(&app), before);
  assert!(job(app.update(position)).is_none(), "once");
}

#[test]
fn the_prepared_track_is_the_one_that_plays_after_the_draw() {
  let dir = TempDir::new("shuffle-ahead");
  let mut app = app(&dir);
  let loaded = AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  };
  app.update(Message::Audio(loaded));
  let asked = job(toggle(&mut app)).unwrap();
  let position = Message::Audio(AudioEvent::Position(Duration::from_secs(195)));
  let prepared = |effects: &[Effect]| {
    effects.iter().find_map(|effect| match effect {
      Effect::ResolveNext { track, .. } => track.id.clone(),
      _ => None,
    })
  };
  let first = prepared(&app.update(position.clone()));
  assert!(first.is_some());
  let effects = answer(&mut app, asked, &dir);
  assert_ne!(queue(&app).get(1), first.as_ref(), "another one follows");
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::AudioDropNext))
  );
  let second = prepared(&app.update(position));
  assert_eq!(second.as_ref(), queue(&app).get(1));
  app.update(Message::Audio(AudioEvent::Ended));
  let current = app.player.current.as_ref();
  assert_eq!(current.and_then(|track| track.id.clone()), second);
}
