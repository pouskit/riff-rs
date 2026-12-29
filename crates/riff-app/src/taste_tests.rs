use super::*;
use crate::app::Message;
use crate::backups::Restored;
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ImportFrom, Read};
use crate::manage::ManageMessage;
use crate::neighbours::Reply;
use crate::past_listens::{Mostly, Past};
use crate::prefs::{BoolKey, SettingsMessage};
use crate::refusals::Refusal;
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::ui::{ListId, PlayerMessage, UiMessage};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use riff_core::import_files::{Played, PlayedEnd, PlayedOn};
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_taste::{Device, DeviceId, DeviceKind, End, Signal, Source};
use std::fs;
use std::time::Duration;

/// 2026-12-29 at 08:00 in Paris.
const NOW_MS: i64 = 1_798_527_600_000;
const DAY: i64 = 86_400_000;
const ROW: Row = "now";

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

fn listen(n: usize, ms: i64) -> (Listen, SongInfo) {
  let listen = Listen {
    song: id(n),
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
    title: format!("Invented {n}"),
    artist: format!("Painter {n}"),
    seconds: Some(200),
  };
  (listen, info)
}

/// Thirty songs heard over twenty days, the small numbers the most.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..200).map(|n| {
    let song = n * n % 30;
    let days = 20 - n as i64 / 10;
    listen(song, NOW_MS - days * DAY + n as i64 % 10 * 300_000)
  }));
  log
}

/// The application before anything was read: ten likes, forty titles in a playlist.
fn unread() -> App {
  let data = UserData {
    favorites: (0..10).map(track).collect(),
    playlists: vec![crate::user_data::Playlist {
      tracks: (0..40).map(track).collect(),
      ..Default::default()
    }],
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
  app
}

fn log_read(app: &mut App, log: ListenLog) -> Vec<Effect> {
  app.update(Message::ListenLogRead(Box::new(Read { log, dirty: false })))
}

fn reserve_read(app: &mut App) -> Vec<Effect> {
  let mut file = Reserve::default();
  file.loaded = true;
  app.update(Message::Neighbours(Reply::Loaded(Box::new(file))))
}

/// The task among `effects`, reading in `dir`.
fn job(effects: Vec<Effect>, dir: &Path) -> Option<Job> {
  let mut jobs = effects.into_iter().filter_map(|effect| match effect {
    Effect::Taste(job) => Some(*job),
    _ => None,
  });
  let mut job = jobs.next()?;
  assert!(jobs.next().is_none(), "one task at a time");
  for order in &mut job.orders {
    if let Order::Rebuild(input) = order {
      input.dir = dir.to_path_buf();
    }
  }
  Some(job)
}

fn rebuilds(job: &Job) -> usize {
  let rebuild = |order: &&Order| matches!(order, Order::Rebuild(_));
  job.orders.iter().filter(rebuild).count()
}

fn done(app: &mut App, job: Job) -> Vec<Effect> {
  app.update(Message::Taste(Box::new(job.run())))
}

/// Plays every task to its end; the effects of the last answer.
fn settle(app: &mut App, effects: Vec<Effect>, dir: &Path) -> Vec<Effect> {
  let mut effects = effects;
  while let Some(job) = job(effects.clone(), dir) {
    effects = done(app, job);
  }
  effects
}

/// The application once its engine is built.
fn app(dir: &Path) -> App {
  let mut app = unread();
  log_read(&mut app, log());
  let effects = reserve_read(&mut app);
  settle(&mut app, effects, dir);
  assert!(app.taste.loaded);
  app
}

/// Any message: what waits is started after it.
fn nudge(app: &mut App) -> Vec<Effect> {
  app.update(Message::CloseMenu)
}

fn ask(app: &mut App) -> Vec<Effect> {
  app.ask_taste(ROW, wanted(5, Songs::Known));
  nudge(app)
}

fn wanted(places: usize, songs: Songs) -> Wanted {
  Wanted {
    places,
    usage: Usage::Home,
    songs,
    hidden: Vec::new(),
    discover: false,
    draw: 0,
  }
}

fn list(app: &App) -> Vec<SongId> {
  let list = app.taste_list(ROW).iter();
  list.map(|one| one.pick.song.clone()).collect()
}

fn write(effects: &[Effect]) -> Option<&WriteJob> {
  effects.iter().find_map(|effect| match effect {
    Effect::WriteTaste(job) => Some(&**job),
    _ => None,
  })
}

fn play(app: &mut App, place: usize) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::RowActivated(
    ListId::Favorites,
    place,
  )))
}

/// The current track sounds for `seconds`.
fn hear(app: &mut App, seconds: u64) -> Vec<Effect> {
  let mut effects = app.update(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
  for second in 0..=seconds {
    app.clock = Clock::fixed(app.clock.ms() + 1000, 60);
    let position = Duration::from_secs(second);
    effects.extend(app.update(Message::Audio(AudioEvent::Position(position))));
  }
  effects
}

fn next(app: &mut App) -> Vec<Effect> {
  app.update(Message::Player(PlayerMessage::Next))
}

fn private(app: &mut App, on: bool) -> Vec<Effect> {
  app.update(Message::Settings(SettingsMessage::SetBool(
    BoolKey::PrivateListening,
    on,
  )))
}

fn close(app: &mut App) -> Vec<Effect> {
  app.update(Message::CloseStateKnown {
    is_maximized: false,
    is_full_screen: false,
  })
}

fn learned(app: &App) -> &Weights {
  app.taste.weights.as_ref().expect("weights")
}

#[test]
fn the_engine_is_built_once_both_files_are_read_whichever_comes_first() {
  let dir = TempDir::new("taste-start");
  for log_first in [true, false] {
    let mut app = unread();
    app.ask_taste(ROW, wanted(5, Songs::Known));
    assert!(job(nudge(&mut app), &dir).is_none());
    let (first, second) = if log_first {
      let first = log_read(&mut app, log());
      (first, reserve_read(&mut app))
    } else {
      let first = reserve_read(&mut app);
      (first, log_read(&mut app, log()))
    };
    assert!(job(first, &dir).is_none());
    let job = job(second, &dir).expect("a task");
    assert_eq!(rebuilds(&job), 1);
    assert!(write(&done(&mut app, job)).is_some(), "the log taught");
    assert_eq!(list(&app).len(), 5);
    assert_ne!(learned(&app), &Weights::default());
    assert!(job_of(nudge(&mut app)).is_none(), "nothing at rest");
  }
}

fn job_of(effects: Vec<Effect>) -> Option<Job> {
  job(effects, Path::new(""))
}

#[test]
fn the_answer_names_tracks_that_play() {
  let dir = TempDir::new("taste-tracks");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let list = app.taste_list(ROW);
  assert_eq!(list.len(), 5);
  for one in list {
    assert_eq!(one.track.canonical_id("ytmusic"), one.pick.song.as_str());
    assert!(one.track.title.is_some());
  }
  // Blocked while the engine worked.
  let blocked = list[0].track.clone();
  let running = job(ask(&mut app), &dir).unwrap();
  app.data.toggle_block_track(&blocked);
  done(&mut app, running);
  assert!(
    app
      .taste_list(ROW)
      .iter()
      .all(|one| one.track.id != blocked.id)
  );
}

#[test]
fn a_listen_and_its_row_reach_the_engine_and_teach_it() {
  let dir = TempDir::new("taste-heard");
  let mut app = app(&dir);
  let before = learned(&app).clone();
  play(&mut app, 3);
  hear(&mut app, 150);
  let job = job(next(&mut app), &dir).expect("a task");
  assert!(
    matches!(&job.orders[..], [Order::Heard { listen, song, shown }]
      if listen.song == id(3) && listen.device.id == DeviceId(7) && song.seconds == Some(200) && shown.is_empty())
  );
  let start = app.journal.log.listens().last().unwrap().start.ms;
  done(&mut app, job);
  assert_ne!(learned(&app), &before);
  assert_eq!(learned(&app).learned, start);
  // Its row, when it comes from one of Riff.
  let tracks: Vec<Track> = (0..24).map(track).collect();
  app
    .player
    .play_list(tracks[20].clone(), tracks, 20, "ytmusic");
  app.player.asked = crate::player::Asked::picked(Origin::Now);
  app.start_current(None);
  hear(&mut app, 150);
  let job = job_of(next(&mut app)).expect("a task");
  assert!(
    matches!(&job.orders[..], [Order::Heard { shown, .. }] if *shown == (0..24).map(id).collect::<Vec<_>>())
  );
}

#[test]
fn a_restart_learns_what_was_not_written() {
  let dir = TempDir::new("taste-restart");
  let mut app = app(&dir);
  let saved = app.taste.saved().unwrap();
  fs::write(dir.join(FILE_NAME), saved.to_json()).unwrap();
  play(&mut app, 3);
  hear(&mut app, 150);
  let effects = next(&mut app);
  settle(&mut app, effects, &dir);
  assert_ne!(learned(&app), &saved.weights);
  // Stopped there: the log has the listen, the file does not know it.
  let mut again = unread();
  again.clock = app.clock;
  log_read(&mut again, ListenLog::clone(&app.journal.log));
  let effects = reserve_read(&mut again);
  settle(&mut again, effects, &dir);
  for usage in [Usage::Home, Usage::Next] {
    for signal in Signal::ALL {
      let (one, other) = (learned(&app), learned(&again));
      let gap = one.get(signal, usage) - other.get(signal, usage);
      assert!(gap.abs() < 1e-6, "{signal:?}: {gap}");
    }
  }
}

#[test]
fn an_import_during_a_task_waits_for_it_then_everything_is_learned_once() {
  let dir = TempDir::new("taste-import");
  let mut app = app(&dir);
  let running = job(ask(&mut app), &dir).unwrap();
  app.taste_hold();
  app.taste_replaced();
  assert!(job(nudge(&mut app), &dir).is_none(), "one task at a time");
  assert!(job(done(&mut app, running), &dir).is_none(), "not written");
  assert!(list(&app).is_empty(), "answered by what is replaced");
  let effects = app.update(Message::ListenLogReplaced);
  let job = job(effects, &dir).expect("a task");
  assert_eq!(rebuilds(&job), 1);
  assert!(
    matches!(&job.orders[0], Order::Rebuild(input) if input.weights == Some(Weights::default()))
  );
  let effects = done(&mut app, job);
  assert!(job_of(effects).is_none());
  assert_eq!(list(&app).len(), 5, "the question was asked again");
  assert!(learned(&app).learned > 0);
}

/// One song clicked on every evening of a Spotify history, brought in as the application does it.
fn import(app: &mut App, dir: &Path) -> Vec<Effect> {
  let played = (1..=30)
    .map(|day| Played {
      end_ms: NOW_MS - day * DAY,
      title: "Invented 1".into(),
      artist: "Painter 1".into(),
      played_ms: 200_000,
      device: Some(PlayedOn::Computer),
      picked: true,
      end: Some(PlayedEnd::Finished),
      full: true,
    })
    .collect();
  let past = Past::Spotify {
    played: Arc::new(played),
    mostly: Mostly::Both,
    library: Vec::new(),
  };
  let Some(Effect::ImportListens(from, mut import)) = app.import_past(ImportFrom::Spotify, past)
  else {
    panic!("no import");
  };
  import.dir = dir.to_path_buf();
  let imported = import.run().map(Box::new);
  assert!(imported.is_ok());
  app.update(Message::ListenLogImported(from, imported))
}

#[test]
fn a_history_file_is_learned_from() {
  let dir = TempDir::new("taste-history-file");
  let mut app = app(&dir);
  let before = learned(&app).clone();
  let job = job(import(&mut app, &dir), &dir).expect("a task");
  assert!(matches!(
    &job.orders[..],
    [Order::Rebuild(input)] if input.weights == Some(Weights::default())
  ));
  done(&mut app, job);
  assert_ne!(*learned(&app), before, "the choices of the file count");
}

#[test]
fn an_answer_older_than_the_last_question_is_dropped() {
  let dir = TempDir::new("taste-late");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let first = list(&app);
  app.ask_taste(ROW, wanted(3, Songs::Known));
  let old = job(nudge(&mut app), &dir).unwrap();
  app.ask_taste(ROW, wanted(7, Songs::Known));
  let new = job(done(&mut app, old), &dir).expect("the last question");
  assert_eq!(list(&app), first, "the last list stays until then");
  done(&mut app, new);
  assert_eq!(list(&app).len(), 7);
}

#[test]
fn what_a_row_already_shows_is_left_out_of_its_answer() {
  let dir = TempDir::new("taste-hidden");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let first = list(&app);
  app.ask_taste(
    ROW,
    Wanted {
      hidden: first.clone(),
      ..wanted(5, Songs::Known)
    },
  );
  let effects = nudge(&mut app);
  settle(&mut app, effects, &dir);
  assert_eq!(list(&app).len(), 5);
  assert!(first.iter().all(|id| !list(&app).contains(id)));
}

#[test]
fn a_refresh_is_another_draw() {
  let dir = TempDir::new("taste-refresh");
  let mut app = app(&dir);
  let drawn = |app: &mut App, draw: u32| {
    app.ask_taste(
      ROW,
      Wanted {
        draw,
        ..wanted(12, Songs::Known)
      },
    );
    let effects = nudge(app);
    settle(app, effects, &dir);
    list(app)
  };
  let first = drawn(&mut app, 0);
  assert_eq!(drawn(&mut app, 0), first);
  assert_ne!(drawn(&mut app, 1), first);
}

#[test]
fn no_question_is_taken_that_nothing_would_answer() {
  let dir = TempDir::new("taste-unanswered");
  let mut app = app(&dir);
  app.settings.home_wave = false;
  assert!(!app.ask_taste(ROW, wanted(5, Songs::Known)));
  app.settings.home_wave = true;
  assert!(app.ask_taste(ROW, wanted(5, Songs::Known)));
  app.taste.panics = MAX_PANICS;
  assert!(!app.ask_taste(ROW, wanted(5, Songs::Known)));
  assert_eq!(app.taste.give_up(), [ROW]);
  assert!(app.taste.give_up().is_empty(), "told once");
}

#[test]
fn what_is_cleared_during_a_task_never_comes_back() {
  let dir = TempDir::new("taste-clear");
  for message in [UiMessage::ClearListening, UiMessage::ClearHistory] {
    let mut app = app(&dir);
    let effects = ask(&mut app);
    settle(&mut app, effects, &dir);
    app.taste_shown(&[id(1)]);
    play(&mut app, 3);
    hear(&mut app, 150);
    let running = job(next(&mut app), &dir).expect("a listen to learn");
    let held = running.engine.clone();
    app.ask_taste(ROW, wanted(5, Songs::Known));
    let effects = app.update(Message::Ui(message));
    let written = write(&effects).expect("a write at once");
    assert_eq!(written.saved, Saved::default());
    assert!(written.forget);
    assert!(job_of(effects).is_none());
    assert!(list(&app).is_empty());
    let effects = done(&mut app, running);
    assert!(write(&effects).is_none() && job_of(effects).is_none());
    assert_eq!(learned(&app), &Weights::default());
    assert_ne!(app.taste.engine, held);
    // Once the files are cleared, an empty engine takes its place.
    let effects = app.update(Message::ListenLogReplaced);
    settle(&mut app, effects, &dir);
    assert_eq!(app.taste.saved(), Some(Saved::default()));
    let effects = ask(&mut app);
    settle(&mut app, effects, &dir);
    let liked: HashSet<SongId> = (0..10).map(id).collect();
    assert!(list(&app).iter().all(|song| liked.contains(song)));
  }
}

#[test]
fn a_clear_empties_the_file_and_its_damaged_copies() {
  let dir = TempDir::new("taste-clear-file");
  let path = dir.join(FILE_NAME);
  let mut app = app(&dir);
  app.taste_shown(&[id(1)]);
  fs::write(&path, app.taste.saved().unwrap().to_json()).unwrap();
  let aside = dir.join(format!("{FILE_NAME}.corrupt-12"));
  fs::write(&aside, "ytmusic:video000001").unwrap();
  let late = WriteJob {
    path: path.clone(),
    generation: Store::for_path(&path).generation(),
    ..app.write_job()
  };
  let effects = app.update(Message::Ui(UiMessage::ClearListening));
  let clear = WriteJob {
    path: path.clone(),
    generation: Store::for_path(&path).generation(),
    ..write(&effects).unwrap().clone()
  };
  clear.run();
  late.run();
  assert_eq!(Saved::load(&path, NOW_MS), Saved::default());
  assert!(!fs::read_to_string(&path).unwrap().contains("video"));
  assert!(!aside.exists());
}

#[test]
fn private_listening_leaves_nothing_here() {
  let dir = TempDir::new("taste-private");
  let mut app = app(&dir);
  app.taste_shown(&[id(3)]);
  let before = app.taste.saved();
  // Turned on during a song: it has told nothing yet.
  play(&mut app, 3);
  let mut effects = hear(&mut app, 100);
  effects.extend(private(&mut app, true));
  effects.extend(hear(&mut app, 60));
  effects.extend(next(&mut app));
  effects.extend(hear(&mut app, 150));
  assert_eq!(app.taste_shown(&[id(1), id(2)]), None);
  effects.extend(next(&mut app));
  assert!(job_of(effects).is_none());
  assert_eq!(app.taste.saved(), before, "not even that a song was played");
  assert!(app.taste.orders.is_empty() && app.taste.row.is_empty());
  // Turned off, the song under way stays private.
  private(&mut app, false);
  let mut effects = hear(&mut app, 150);
  assert_eq!(app.taste_shown(&[id(1)]), None);
  effects.extend(next(&mut app));
  assert!(job_of(effects).is_none());
  hear(&mut app, 150);
  assert!(job_of(next(&mut app)).is_some(), "the next one counts");
}

#[test]
fn a_question_under_way_forgets_the_song_that_turns_private() {
  let dir = TempDir::new("taste-private-ask");
  let mut app = app(&dir);
  let current = |job: &Job| {
    job.orders.iter().find_map(|order| match order {
      Order::Ask(question) => Some(question.current.clone()),
      _ => None,
    })
  };
  play(&mut app, 3);
  hear(&mut app, 60);
  let old = job(ask(&mut app), &dir).unwrap();
  assert_eq!(current(&old), Some(Some(id(3))));
  private(&mut app, true);
  let new = job(done(&mut app, old), &dir).expect("asked again");
  assert!(list(&app).is_empty());
  assert_eq!(current(&new), Some(None));
  done(&mut app, new);
  assert_eq!(list(&app).len(), 5);
}

#[test]
fn with_recommendations_off_nothing_is_computed_read_nor_written() {
  let dir = TempDir::new("taste-off");
  let mut off = unread();
  off.settings.home_wave = false;
  log_read(&mut off, log());
  assert!(job_of(reserve_read(&mut off)).is_none());
  let quiet = |app: &mut App| {
    let mut effects = ask(app);
    play(app, 3);
    effects.extend(hear(app, 150));
    effects.extend(next(app));
    effects.extend(app.taste_shown(&[id(1)]));
    assert!(write(&effects).is_none());
    assert!(job_of(effects).is_none());
    assert!(app.taste_list(ROW).is_empty());
  };
  quiet(&mut off);
  assert!(
    !close(&mut off)
      .iter()
      .any(|e| matches!(e, Effect::CloseTaste(_)))
  );

  // Turned off during a task, then back on: the file is read again.
  let mut app = app(&dir);
  let running = job(ask(&mut app), &dir).unwrap();
  app.settings.home_wave = false;
  nudge(&mut app);
  assert!(app.taste.weights.is_none());
  assert!(job_of(done(&mut app, running)).is_none());
  quiet(&mut app);
  app.settings.home_wave = true;
  let job = job(nudge(&mut app), &dir).expect("a task");
  assert!(matches!(&job.orders[..], [Order::Rebuild(input)] if input.read));
}

#[test]
fn a_panic_costs_one_engine_and_a_second_one_stops_the_recommendations() {
  let dir = TempDir::new("taste-panic");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let (before, weights) = (list(&app), learned(&app).clone());
  app.taste.orders.push(Order::Panic);
  let failing = job(ask(&mut app), &dir).unwrap();
  let again = job(done(&mut app, failing), &dir).expect("built once more");
  assert_eq!(rebuilds(&again), 1);
  assert_eq!(list(&app), before);
  done(&mut app, again);
  assert_eq!(list(&app).len(), 5);
  assert_eq!(learned(&app), &weights);

  app.taste.orders.push(Order::Panic);
  let failing = job(nudge(&mut app), &dir).unwrap();
  let before = list(&app);
  assert!(job_of(done(&mut app, failing)).is_none());
  assert!(job_of(ask(&mut app)).is_none());
  assert_eq!(list(&app), before);

  // A task that never comes back is a panic too.
  let mut app = self::app(&dir);
  let lost = job(ask(&mut app), &dir).unwrap();
  let effects = app.update(Message::Taste(Box::new(Done::lost(lost.epoch()))));
  assert_eq!(job(effects, &dir).map(|job| rebuilds(&job)), Some(1));
}

#[test]
fn a_file_missing_damaged_or_of_a_later_version_starts_from_zero() {
  let zero = learned(&app(&TempDir::new("taste-none"))).clone();
  for (name, text) in [
    ("text", "not json"),
    ("array", "[1, 2]"),
    ("types", r#"{"version": 1, "weights": 7, "shown": [3]}"#),
    (
      "entries",
      r#"{"version": 1, "weights": {"home": "x", "learned": -4}, "shown": {"a": 1, "b": [9, 2], "": [1, 1], "c": [1]}}"#,
    ),
  ] {
    let dir = TempDir::new(&format!("taste-damaged-{name}"));
    fs::write(dir.join(FILE_NAME), text).unwrap();
    let app = app(&dir);
    assert_eq!(learned(&app), &zero, "{name}");
    assert!(app.taste.shown.0.is_empty(), "{name}");
  }
  let dir = TempDir::new("taste-newer");
  let path = dir.join(FILE_NAME);
  let newer = r#"{"version": 2, "weights": {"home": {"due": 4}}}"#;
  fs::write(&path, newer).unwrap();
  assert_eq!(learned(&app(&dir)), &zero);
  let store = Store::for_path(&path);
  store.write(store.generation(), b"{}").unwrap();
  store.write_final(b"{}").unwrap();
  assert_eq!(fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn the_file_reads_back_what_it_wrote() {
  let dir = TempDir::new("taste-file");
  let mut app = app(&dir);
  app.taste_shown(&[id(1), id(2)]);
  app.taste_refuse(&id(3), Refusal::NotNow(Slot::Evening));
  let saved = app.taste.saved().unwrap();
  let map = persist::parse_object(&saved.to_json()).unwrap();
  let read = Saved::from_map(&map);
  assert_eq!(read.shown, saved.shown);
  assert_eq!(read.refused, saved.refused);
  assert_eq!(read.weights.learned, saved.weights.learned);
  for signal in Signal::ALL {
    let gap = read.weights.get(signal, Usage::Home) - saved.weights.get(signal, Usage::Home);
    assert!(gap.abs() < 1e-12);
  }
}

#[test]
fn ten_likes_build_the_engine_once_before_the_next_question() {
  let dir = TempDir::new("taste-likes");
  let mut app = app(&dir);
  assert_eq!(rebuilds(&job(ask(&mut app), &dir).unwrap()), 0);
  let mut app = self::app(&dir);
  for n in 30..40 {
    app.data.favorites.insert(0, track(n));
    app.data_changed();
    assert!(job_of(nudge(&mut app)).is_none());
  }
  let job_one = job(ask(&mut app), &dir).unwrap();
  assert_eq!(rebuilds(&job_one), 1);
  done(&mut app, job_one);
  assert_eq!(rebuilds(&job(ask(&mut app), &dir).unwrap()), 0);
}

#[test]
fn each_change_of_what_the_engine_was_built_from_is_seen() {
  let dir = TempDir::new("taste-stale");
  type Change = fn(&mut App);
  let changes: [(&str, Change); 7] = [
    ("unlike", |app| {
      app.data.favorites.remove(0);
    }),
    ("blocked title", |app| {
      app.data.toggle_block_track(&track(20));
    }),
    ("blocked artist", |app| {
      app.data.toggle_block_artist("Painter 20");
    }),
    ("disliked", |app| {
      for _ in 0..3 {
        let platform = app.data.platform.clone();
        app
          .stats
          .record_skip(&track(20), &platform, NOW_MS + 86_400);
      }
    }),
    ("local files", |app| {
      app.data.local_files.push(Track {
        platform: Some("local".to_string()),
        ..track(50)
      });
    }),
    ("days off", |app| {
      app.settings.explore_country = Some("EG".to_string());
    }),
    ("another day", |app| {
      app.clock = Clock::fixed(NOW_MS + DAY, 60);
    }),
  ];
  for (name, change) in changes {
    let mut app = app(&dir);
    change(&mut app);
    let job = job(ask(&mut app), &dir).unwrap();
    assert_eq!(rebuilds(&job), 1, "{name}");
    done(&mut app, job);
    if name.starts_with("blocked") || name == "disliked" {
      assert!(!list(&app).contains(&id(20)), "{name}");
    }
    assert_eq!(rebuilds(&self::job(ask(&mut app), &dir).unwrap()), 0);
  }
}

#[test]
fn a_song_shown_three_days_rests_for_seven_unless_it_is_played() {
  let dir = TempDir::new("taste-shown");
  let mut app = app(&dir);
  let hidden = |app: &mut App| {
    let effects = ask(app);
    let job = job_of(effects).unwrap();
    let hidden = job.orders.iter().find_map(|order| match order {
      Order::Ask(question) => Some(question.hidden.clone()),
      _ => None,
    });
    done(app, job);
    hidden.unwrap()
  };
  for day in 0..3 {
    assert!(hidden(&mut app).is_empty(), "day {day}");
    app.clock = Clock::fixed(NOW_MS + day * DAY, 60);
    app.taste_shown(&[id(1), id(2)]);
    app.taste_shown(&[id(1), id(2)]);
  }
  assert_eq!(app.taste.shown.0.len(), 2);
  app.taste.shown.0.remove(&id(2));
  assert_eq!(hidden(&mut app), [id(1)]);
  // Still on the screen: that does not make the rest longer.
  app.clock = Clock::fixed(NOW_MS + 4 * DAY, 60);
  app.taste_shown(&[id(1)]);
  app.clock = Clock::fixed(NOW_MS + 9 * DAY, 60);
  assert_eq!(hidden(&mut app), [id(1)]);
  app.clock = Clock::fixed(NOW_MS + 10 * DAY, 60);
  assert!(hidden(&mut app).is_empty());
  app.taste_shown(&[id(1)]);
  assert!(hidden(&mut app).is_empty(), "counted from one again");
  // Played, from anywhere.
  play(&mut app, 1);
  hear(&mut app, 40);
  next(&mut app);
  assert!(app.taste.shown.0.is_empty());
  app.taste_shown(&[id(5)]);
  app.clock = Clock::fixed(NOW_MS + 71 * DAY, 60);
  app.taste_shown(&[id(6)]);
  assert_eq!(app.taste.shown.0.len(), 1, "forgotten after sixty days");
}

/// The question the next task answers.
fn question(effects: Vec<Effect>) -> Box<Question> {
  let job = job_of(effects).expect("a task");
  let mut orders = job.orders.into_iter();
  let asked = orders.find_map(|order| match order {
    Order::Ask(question) => Some(question),
    _ => None,
  });
  asked.expect("a question")
}

#[test]
fn a_song_turned_away_leaves_every_answer_for_a_part_of_the_day_or_for_good() {
  let dir = TempDir::new("taste-refused");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let first = list(&app);
  let (now, less) = (first[0].clone(), first[1].clone());
  let written = app.taste_refuse(&now, Refusal::NotNow(Slot::Morning));
  let saved = |effect: &Option<Effect>| match effect {
    Some(Effect::WriteTaste(job)) => job.saved.refused.clone(),
    other => panic!("{other:?}"),
  };
  assert!(saved(&written).hold(&now, Slot::Morning, app.taste_today()));
  app.taste_refuse(&less, Refusal::Less);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  assert!(!list(&app).contains(&now) && !list(&app).contains(&less));
  assert_eq!(list(&app).len(), 5);
  // At 15:00 the first one may come back, the other not.
  app.clock = Clock::fixed(NOW_MS + 7 * 3_600_000, 60);
  let hidden = question(ask(&mut app)).hidden;
  assert!(!hidden.contains(&now) && hidden.contains(&less));
  let back = app.taste_forgive(&less, Refusal::Less);
  assert!(!saved(&back).hold(&less, Slot::Afternoon, app.taste_today()));
}

#[test]
fn less_of_a_song_leaves_out_the_new_ones_around_it_only() {
  let dir = TempDir::new("taste-around");
  let mut app = app(&dir);
  let now = app.clock.moment();
  let listed = |n: usize| Listed {
    id: format!("video{n:06}"),
    title: format!("Invented {n}"),
    artist: format!("Painter {n}"),
    album: None,
    seconds: Some(200),
    year: None,
    kind: None,
    cover: String::new(),
  };
  let panel = Panel {
    seed: Some("video000001".to_string()),
    lyrics: None,
    songs: (300..310).map(listed).collect(),
  };
  app.reserve.receive(&panel, now);
  let page = app.reserve.page(&id(1)).expect("a page");
  app.taste_refuse(&id(1), Refusal::Less);
  let question = question(ask(&mut app));
  assert_eq!(question.hidden, [id(1)]);
  assert_eq!(question.hidden_new, page.neighbours());
}

#[test]
fn a_song_turned_away_while_the_engine_works_is_not_shown() {
  let dir = TempDir::new("taste-refused-late");
  let mut app = app(&dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  let first = list(&app)[0].clone();
  let running = job(ask(&mut app), &dir).unwrap();
  app.taste_refuse(&first, Refusal::Less);
  done(&mut app, running);
  assert!(!list(&app).is_empty() && !list(&app).contains(&first));
}

#[test]
fn a_refusal_waits_for_the_file_and_does_not_empty_it() {
  let dir = TempDir::new("taste-refused-early");
  let mut held = app(&dir);
  held.taste_refuse(&id(3), Refusal::Less);
  let saved = held.taste.saved().unwrap();
  fs::write(dir.join(FILE_NAME), saved.to_json()).unwrap();
  let mut app = unread();
  assert_eq!(app.taste_refuse(&id(4), Refusal::Less), None);
  log_read(&mut app, log());
  let effects = reserve_read(&mut app);
  let effects = settle(&mut app, effects, &dir);
  let today = app.taste_today();
  let both = |refused: &Refusals| [3, 4].map(|n| refused.hold(&id(n), Slot::Night, today));
  assert_eq!(both(&app.taste.refused), [true, true]);
  let written = write(&effects).expect("written once read");
  assert_eq!(both(&written.saved.refused), [true, true]);
  assert!(written.saved.weights.learned > 0);
  // Off, nothing is kept in memory, and the file is read again.
  app.settings.home_wave = false;
  nudge(&mut app);
  assert!(app.taste.refused.is_empty());
  assert_eq!(app.taste_refuse(&id(5), Refusal::Less), None);
  app.update(Message::Ui(UiMessage::ClearListening));
  assert!(app.taste.saved().unwrap().refused.is_empty());
}

#[test]
fn the_notes_of_a_list_come_in_its_order() {
  let dir = TempDir::new("taste-notes");
  let mut app = app(&dir);
  let songs = [id(29), id(0), id(999)].to_vec();
  app.ask_taste(SHUFFLE, wanted(0, Songs::Notes(songs.clone())));
  let effects = nudge(&mut app);
  settle(&mut app, effects, &dir);
  let notes = app.taste_notes(SHUFFLE);
  let asked: Vec<SongId> = notes.iter().map(|note| note.0.clone()).collect();
  assert_eq!(asked, songs);
  assert!(notes[1].1 > notes[0].1, "{notes:?}");
  assert_eq!(notes[2].1, None);
  assert!(app.taste_list(SHUFFLE).is_empty());
}

#[test]
fn the_file_is_written_ten_minutes_apart_at_least_and_at_close() {
  let dir = TempDir::new("taste-writes");
  let mut app = app(&dir);
  assert_eq!(app.taste_shown(&[id(1)]), None, "just written");
  app.clock = Clock::fixed(NOW_MS + WRITE_EVERY_MS, 60);
  assert_eq!(app.taste_shown(&[id(1)]), None, "nothing new");
  assert!(app.taste_shown(&[id(2)]).is_some());
  assert_eq!(app.taste_shown(&[id(3)]), None);
  let closing = |app: &mut App| {
    close(app).into_iter().find_map(|effect| match effect {
      Effect::CloseTaste(job) => Some(job.saved),
      _ => None,
    })
  };
  let saved = app.taste.saved();
  assert_eq!(closing(&mut app), saved);
  assert!(job_of(ask(&mut app)).is_none(), "closing");
  let mut untouched = unread();
  assert_eq!(closing(&mut untouched), None, "never read");
}

#[test]
fn a_copy_gives_back_what_it_holds_and_one_without_the_file_is_restored_too() {
  let dir = TempDir::new("taste-copy");
  let mut app = app(&dir);
  app.taste_shown(&[id(1)]);
  let files = app.snapshot().files();
  assert!(files.iter().any(|(name, _)| *name == backup::TASTE));
  let shown = app.taste.shown.clone();
  let restored = |taste: Option<Saved>| Restored {
    data: app.data.clone(),
    settings: None,
    stats: None,
    months: None,
    log: Some(log()),
    archive: None,
    taste,
  };
  let (with, without) = (restored(app.taste.saved()), restored(None));
  for restored in [with, without] {
    let kept = restored.taste.is_some();
    let mut app = self::app(&dir);
    app.taste_shown(&[id(2)]);
    let running = job(ask(&mut app), &dir).unwrap();
    let message = ManageMessage::BackupRestored(Ok(Box::new(restored)));
    let effects = app.update(Message::Manage(message));
    assert!(job_of(effects).is_none(), "the files are not written");
    done(&mut app, running);
    let effects = app.update(Message::ListenLogReplaced);
    let job = job(effects, &dir).expect("a task");
    assert_eq!(rebuilds(&job), 1);
    done(&mut app, job);
    assert_eq!(app.taste.shown == shown, kept);
    assert!(learned(&app).learned > 0);
    assert_eq!(list(&app).len(), 5);
  }
}

#[test]
fn without_network_only_what_is_known_to_play_is_proposed() {
  let dir = TempDir::new("taste-offline");
  let mut app = app(&dir);
  app.ui.home.offline = true;
  app.data.favorites[4].is_cached = true;
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  assert_eq!(list(&app), [id(4)]);
}

#[test]
fn a_local_file_that_left_the_library_is_proposed_no_more() {
  let dir = TempDir::new("taste-gone");
  let local = |n: usize| Track {
    id: None,
    url: Some(format!("C:/invented/{n}.flac")),
    path: Some(format!("C:/invented/{n}.flac")),
    platform: Some("local".to_string()),
    ..track(n)
  };
  let mut app = unread();
  app.data.favorites.clear();
  app.data.playlists.clear();
  app.data.local_files = vec![local(1), local(3)];
  let mut heard = ListenLog::new(7);
  heard.extend((1..=3).map(|n| {
    let (one, info) = listen(n, NOW_MS - n as i64 * DAY);
    let song = song_id(&local(n), "ytmusic");
    (Listen { song, ..one }, info)
  }));
  app
    .ui
    .local_missing
    .insert("C:/invented/3.flac".to_string());
  log_read(&mut app, heard);
  let effects = reserve_read(&mut app);
  settle(&mut app, effects, &dir);
  let effects = ask(&mut app);
  settle(&mut app, effects, &dir);
  // The second is in no list any more, the third on a drive that does not answer.
  assert_eq!(list(&app), [song_id(&local(1), "ytmusic")]);
}

#[test]
fn a_page_received_later_brings_its_songs() {
  let dir = TempDir::new("taste-page");
  let mut app = app(&dir);
  let listed = |n: usize| Listed {
    id: format!("video{n:06}"),
    title: format!("Invented {n}"),
    artist: format!("Sculptor {n}"),
    album: None,
    seconds: Some(200),
    year: None,
    kind: Some(Kind::Audio),
    cover: String::new(),
  };
  let panel = Panel {
    seed: Some("video000001".to_string()),
    lyrics: None,
    // The last one is a liked song by someone else.
    songs: [1, 101, 102, 103, 104]
      .map(|n| match n {
        104 => Listed {
          title: "Invented 4 (cover)".to_string(),
          ..listed(n)
        },
        _ => listed(n),
      })
      .into(),
  };
  let event = riff_core::events::CoreEvent::Neighbours(Arc::new(panel));
  let effects = app.update(Message::Core(event));
  assert!(job_of(effects).is_none(), "with the next task");
  app.ask_taste(ROW, wanted(5, Songs::New));
  let job = job(nudge(&mut app), &dir).unwrap();
  assert_eq!(rebuilds(&job), 0);
  done(&mut app, job);
  let mut found = list(&app);
  found.sort();
  assert_eq!(found, [id(101), id(102), id(103)]);
  // The same once built again.
  app.data.toggle_favorite(&track(90), NOW_MS);
  app.ask_taste(ROW, wanted(5, Songs::New));
  let effects = nudge(&mut app);
  settle(&mut app, effects, &dir);
  let mut found = list(&app);
  found.sort();
  assert_eq!(found, [id(101), id(102), id(103)]);
  assert_eq!(
    app.taste_list(ROW)[0].track.platform.as_deref(),
    Some("ytmusic")
  );
}

#[test]
fn what_was_cleared_while_recommendations_were_off_is_not_read_again() {
  let dir = TempDir::new("taste-off-clear");
  let mut app = app(&dir);
  app.taste_shown(&[id(1)]);
  // The write of the clear has not reached the disk yet.
  fs::write(dir.join(FILE_NAME), app.taste.saved().unwrap().to_json()).unwrap();
  app.settings.home_wave = false;
  nudge(&mut app);
  let effects = app.update(Message::Ui(UiMessage::ClearListening));
  assert!(write(&effects).is_some());
  let epoch = app.taste.epoch;
  nudge(&mut app);
  assert_eq!(app.taste.epoch, epoch, "nothing more to forget");
  app.settings.home_wave = true;
  let effects = app.update(Message::ListenLogReplaced);
  settle(&mut app, effects, &dir);
  assert_eq!(app.taste.saved(), Some(Saved::default()));
}

/// The answer of a daily read of Last.fm that brought `listens`.
fn daily(app: &mut App, dir: &Path, at: i64) -> Vec<Effect> {
  let past = Past::Lastfm {
    scrobbles: Arc::new(vec![riff_core::services::lastfm::Scrobble {
      artist: "Painter 1".into(),
      title: "Invented 1".into(),
      at,
    }]),
    library: Vec::new(),
  };
  app.ui.manage.lastfm.read = Some(crate::manage::LastfmRead {
    silent: true,
    importing: true,
    ..Default::default()
  });
  let Some(Effect::ImportListens(from, mut import)) = app.import_past(ImportFrom::Lastfm, past)
  else {
    panic!("no import");
  };
  import.dir = dir.to_path_buf();
  let imported = import.run().map(Box::new);
  assert!(imported.is_ok());
  app.update(Message::ListenLogImported(from, imported))
}

#[test]
fn a_daily_read_keeps_what_was_learned_and_rebuilds_only_for_a_new_listen() {
  let dir = TempDir::new("taste-daily");
  let mut app = app(&dir);
  let effects = import(&mut app, &dir);
  settle(&mut app, effects, &dir);
  let before = learned(&app).clone();
  assert_ne!(before, Weights::default());
  let at = app.clock.ms() / 1000 - 60;
  let rebuilt = job(daily(&mut app, &dir, at), &dir).expect("a new listen");
  assert!(matches!(
    &rebuilt.orders[..],
    [Order::Rebuild(input)] if input.weights == Some(before.clone())
  ));
  done(&mut app, rebuilt);
  assert!(
    job(daily(&mut app, &dir, at), &dir).is_none(),
    "nothing new"
  );
}
