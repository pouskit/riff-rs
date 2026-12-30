//! Without an account, no request tells the taste of the listener: a whole day of Riff, on a full profile.

use crate::app::{App, Effect, Message};
use crate::clock::Clock;
use crate::i18n::I18n;
use crate::listen_log::{ListenLog, Read, SongInfo};
use crate::neighbours::{Reply, Reserve};
use crate::now_row::NowMessage;
use crate::prefs::{BoolKey, SettingsMessage};
use crate::screens::Screen;
use crate::settings::NativeSettings;
use crate::taste::Order;
use crate::test_temp::TempDir;
use crate::ui::{HomeRow, ListId, PlayerMessage, TrackCommand, UiMessage};
use crate::user_data::{Track, UserData};
use crate::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, SongId, Source};
use std::collections::BTreeSet;
use std::time::Duration;

/// 2026-12-29 at 08:00 in Paris.
const NOW: i64 = 1_798_527_600_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// Songs of the profile, four per artist. The others are listed around them.
const KNOWN: usize = 96;

/// Every word of a song holds its number: one is enough to give it away.
fn track(n: usize) -> Track {
  Track {
    id: Some(format!("video{n:06}")),
    title: Some(format!("Quartz{n:06}")),
    artist: Some(format!("Painter{:06}", n / 4)),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    thumbnail: Some(format!("https://i.ytimg.com/vi/video{n:06}/mqdefault.jpg")),
    ..Track::default()
  }
}

/// Two crowds of songs, one of the morning and one of the evening, over the last three weeks.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..21_i64).flat_map(|day| {
    (0..24_usize).map(move |turn| {
      let (half, hour) = [(0, 0), (KNOWN / 2, 12)][turn / 12];
      let n = half + (turn + day as usize * 5) % (KNOWN / 2);
      let song = track(n);
      let listen = Listen {
        song: SongId::new(&format!("ytmusic:video{n:06}")),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: NOW - (day + 1) * DAY + hour * HOUR + (turn % 12) as i64 * 240_000,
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
        picked: turn % 3 == 0,
        kept: false,
      };
      let info = SongInfo {
        title: song.title.unwrap_or_default(),
        artist: song.artist.unwrap_or_default(),
        seconds: Some(200),
      };
      (listen, info)
    })
  }));
  log
}

/// The page of each song of the profile: twelve songs never heard.
fn reserve() -> Reserve {
  let mut reserve = Reserve::default();
  reserve.loaded = true;
  let listed = |n: usize| {
    let song = track(n);
    Listed {
      id: format!("video{n:06}"),
      title: song.title.unwrap_or_default(),
      artist: song.artist.unwrap_or_default(),
      album: None,
      seconds: Some(200),
      year: None,
      kind: Some(Kind::Audio),
      cover: song.thumbnail.unwrap_or_default(),
    }
  };
  for seed in 0..KNOWN / 2 {
    let around = (0..12).map(|place| 1_000 + seed * 100 + place);
    let panel = Panel {
      seed: Some(format!("video{seed:06}")),
      lyrics: None,
      songs: std::iter::once(seed).chain(around).map(listed).collect(),
    };
    let at = Moment {
      ms: NOW - DAY,
      offset_minutes: 60,
    };
    reserve.receive(&panel, at);
  }
  reserve
}

fn number_after(text: &str, word: &str) -> BTreeSet<usize> {
  text
    .split(word)
    .skip(1)
    .filter_map(|rest| rest.get(..6)?.parse().ok())
    .collect()
}

/// What never leaves the computer: the engine, the files of Riff, the texts on screen and the sound. An effect that is
/// not here counts as a request until someone says otherwise.
fn stays(effect: &Effect) -> bool {
  matches!(
    effect,
    Effect::Taste(_)
      | Effect::WriteTaste(_)
      | Effect::WriteUserData(..)
      | Effect::WriteListenStats(..)
      | Effect::WriteListenMonths(..)
      | Effect::WriteListenLog(_)
      | Effect::ReplaceListenLog(_)
      | Effect::WriteReserve(..)
      | Effect::SaveResume(_)
      | Effect::SaveResumePosition(_)
      | Effect::Toast(..)
      | Effect::LastingToast(..)
  )
}

struct Listener {
  app: App,
  dir: TempDir,
  /// The requests that name no song, by kind.
  others: BTreeSet<String>,
  /// Those that name the song that plays or the one after it, by kind.
  playing: BTreeSet<String>,
}

impl Listener {
  /// Riff opened on the full profile, without any account.
  fn launched(name: &str) -> Self {
    let data = UserData {
      favorites: (0..KNOWN).step_by(3).map(track).collect(),
      history: (0..10).map(track).collect(),
      autoplay: true,
      ..UserData::default()
    };
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(data);
    app.clock = Clock::fixed(NOW, 60);
    app.screen = Screen::Home;
    app.ui.explore.system_region = Some(Some("FR".to_string()));
    for n in 0..KNOWN {
      app.stats.record_play(&track(n), "ytmusic", NOW - DAY);
    }
    let mut one = Self {
      app,
      dir: TempDir::new(name),
      others: BTreeSet::new(),
      playing: BTreeSet::new(),
    };
    let effects = one.app.start_home();
    one.follow(effects, "launch", None);
    let read = Read {
      log: log(),
      dirty: false,
    };
    one.send("log", Message::ListenLogRead(Box::new(read)));
    let loaded = Reply::Loaded(Box::new(reserve()));
    one.send("reserve", Message::Neighbours(loaded));
    one
  }

  /// Plays the tasks of the engine to their end, and checks what every other effect says.
  fn follow(&mut self, effects: Vec<Effect>, step: &str, before: Option<Track>) {
    let mut waiting = effects;
    while !waiting.is_empty() {
      let mut next = Vec::new();
      for effect in waiting {
        self.check(&effect, step, before.as_ref());
        if let Effect::Taste(mut job) = effect {
          for order in &mut job.orders {
            if let Order::Rebuild(input) = order {
              input.dir = self.dir.to_path_buf();
            }
          }
          next.extend(self.app.update(Message::Taste(Box::new(job.run()))));
        }
      }
      waiting = next;
    }
  }

  /// A request names nothing but the song that plays, the one just left and the one prepared after it.
  fn check(&mut self, effect: &Effect, step: &str, before: Option<&Track>) {
    if stays(effect) {
      return;
    }
    let text = format!("{effect:?}");
    let songs: BTreeSet<usize> = ["video", "Quartz"]
      .iter()
      .flat_map(|word| number_after(&text, word))
      .collect();
    let artists = number_after(&text, "Painter");
    let kind = match effect {
      Effect::CoreJson { path, .. } => (*path).to_string(),
      _ => text.split(['(', ' ', '{']).next().unwrap_or("").to_string(),
    };
    if songs.is_empty() && artists.is_empty() {
      self.others.insert(kind);
      return;
    }
    let player = &self.app.player;
    let heard: BTreeSet<usize> = before
      .into_iter()
      .chain(&player.current)
      .chain(player.up_next().first())
      .filter_map(|track| track.id.as_deref()?.strip_prefix("video")?.parse().ok())
      .collect();
    let of_heard = heard.iter().map(|n| n / 4).collect();
    assert!(
      songs.is_subset(&heard) && artists.is_subset(&of_heard),
      "{step}: only {heard:?} may be named, not {songs:?} {artists:?}: {text}"
    );
    self.playing.insert(kind);
  }

  fn send(&mut self, step: &str, message: Message) {
    let before = self.app.player.current.clone();
    let effects = self.app.update(message);
    self.follow(effects, step, before);
  }

  fn ui(&mut self, step: &str, message: UiMessage) {
    self.send(step, Message::Ui(message));
  }

  fn player(&mut self, step: &str, message: PlayerMessage) {
    self.send(step, Message::Player(message));
  }

  /// The song that plays sounds for `seconds`: a jump would count as a seek, not as a listen.
  fn hear(&mut self, step: &str, seconds: u64) {
    let loaded = AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    };
    self.send(step, Message::Audio(loaded));
    for at in 0..=seconds {
      let position = AudioEvent::Position(Duration::from_secs(at));
      self.send(step, Message::Audio(position));
    }
  }

  /// `count` songs are heard to their end.
  fn listen(&mut self, step: &str, count: usize) {
    for _ in 0..count {
      self.hear(step, 40);
      let last = AudioEvent::Position(Duration::from_secs(199));
      self.send(step, Message::Audio(last));
      self.send(step, Message::Audio(AudioEvent::Ended));
    }
  }

  fn at(&mut self, ms: i64) {
    self.app.clock = Clock::fixed(ms, 60);
  }

  fn playing_from(&self) -> Origin {
    self.app.player.asked.origin
  }
}

#[test]
fn a_whole_day_without_an_account_tells_nothing_of_the_taste() {
  let mut one = Listener::launched("no-account-day");
  one.send("update check", Message::UpdateLaunchCheck);
  let now = one.app.ui.home.now.list.tracks.clone();
  assert!(now.len() >= 8, "{} songs", now.len());
  assert!(one.app.data.daily_mixes.is_some() && !one.app.song_tracks().is_empty());

  // Every row on the screen, then "Refresh", the discovery mode, and the home an hour later.
  for row in [HomeRow::Now, HomeRow::Made, HomeRow::Songs, HomeRow::Quick] {
    one.ui("rows", UiMessage::HomeRowSeen(row, true));
  }
  one.ui("refresh", UiMessage::Now(NowMessage::Refresh));
  one.ui("refresh", UiMessage::HomeRefresh);
  for on in [true, false] {
    let discovery = SettingsMessage::SetBool(BoolKey::Discovery, on);
    one.send("discovery", Message::Settings(discovery));
  }
  one.at(NOW + 2 * HOUR);
  one.send("away", Message::Navigate(Screen::Library));
  one.send("back", Message::Navigate(Screen::Home));

  // A song of "Right now", heard to its end, then two skips and the end of the row.
  one.ui("right now", UiMessage::RowActivated(ListId::Now, 0));
  assert_eq!(one.playing_from(), Origin::Now);
  one.listen("right now", 2);
  for _ in 0..2 {
    one.hear("skip", 3);
    one.player("skip", PlayerMessage::Next);
  }
  let left = one.app.player.up_next().len() + 1;
  one.listen("end of the row", left);
  assert_eq!(one.playing_from(), Origin::Autoplay, "Riff goes on");
  one.listen("what follows", 3);
  for _ in 0..3 {
    one.hear("three skips", 3);
    one.player("three skips", PlayerMessage::Next);
  }
  one.ui("refresh of the queue", UiMessage::RenewQueue);

  // The endless "For you", refilled twice, then a mix, shuffled.
  one.player("radio", PlayerMessage::PlayMyWave);
  assert_eq!(one.playing_from(), Origin::ForYou);
  one.listen("radio", 60);
  assert_eq!(one.playing_from(), Origin::ForYou);
  one.ui("mix", UiMessage::OpenMix(0));
  one.ui("mix", UiMessage::PlayMix(0));
  assert_eq!(one.playing_from(), Origin::Mix);
  one.player("shuffle", PlayerMessage::ToggleShuffle);
  one.listen("shuffle", 5);

  // Why, both refusals, "Your listening", then the network lost and found.
  one.send("home", Message::Navigate(Screen::Home));
  for command in [
    TrackCommand::Why(crate::taste::NOW),
    TrackCommand::NotNow,
    TrackCommand::Less,
  ] {
    let song = one.app.ui.home.now.list.tracks[1].clone();
    one.ui("refusal", UiMessage::Track(Box::new(song), command));
  }
  one.send("listening", Message::Navigate(Screen::Listening));
  for online in [false, true] {
    one.ui("network", UiMessage::NetworkStatus(online));
    one.send("network", Message::Navigate(Screen::Home));
    one.listen("network", 2);
  }

  // The evening, the next morning.
  for ms in [NOW + 13 * HOUR, NOW + DAY] {
    one.at(ms);
    one.send("later", Message::Navigate(Screen::Library));
    one.send("later", Message::Navigate(Screen::Home));
    one.ui("later", UiMessage::HomeRefresh);
  }

  let asked = |kinds: &BTreeSet<String>| -> Vec<String> {
    let kinds = kinds.iter().filter(|kind| kind.starts_with("/api/"));
    kinds.cloned().collect()
  };
  assert_eq!(
    asked(&one.others),
    ["/api/ytm/charts"],
    "the same for everyone"
  );
  assert_eq!(asked(&one.playing), ["/api/lyrics", "/api/prefetch"]);
  // The one request to a server of no music: the update check of the launch, to `api.github.com`.
  assert!(one.others.contains("CheckUpdate"), "{:?}", one.others);
  assert!(crate::system::updates::releases_url().starts_with("https://api.github.com/"));
  assert!(one.playing.contains("AskNeighbours"), "{:?}", one.playing);
  assert!(one.playing.contains("ResolveTrack"), "{:?}", one.playing);
}

#[test]
#[should_panic(expected = "may be named")]
fn a_request_about_another_song_is_seen() {
  let mut one = Listener::launched("no-account-seen");
  one.ui("right now", UiMessage::RowActivated(ListId::Now, 0));
  let last = one.app.player.queue.last().cloned().expect("a song");
  let song = SongId::new(&last.canonical_id("ytmusic"));
  let video = last.id.expect("a video");
  one.check(&Effect::AskNeighbours(song, video), "forged", None);
}
