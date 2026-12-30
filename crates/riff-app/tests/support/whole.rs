//! The recommendations from end to end, every row and every button of the home: a listener without any account, then
//! the same one with a YouTube Music and a Last.fm account whose answers are invented.
//!
//! The engine and the files of the listening run for real, in the folder of the scenario. Nothing leaves: what would
//! is kept in [`Walk::sent`], and each step says what it may hold.

use super::*;
use riff_app::app::App;
use riff_app::clock::Clock;
use riff_app::settings::NativeSettings;
use riff_app::user_data::{FavoriteArtist, NewRelease};
use riff_app::window::PersistedWindowState;
use riff_core::services::ytm_radio::{Kind, Listed, Panel};
use std::path::PathBuf;

/// 2026-12-29 at 08:00 in Paris.
const MORNING: i64 = 1_798_527_600_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// Songs of the listener, eight per artist. The others are listed around them.
const KNOWN: usize = 128;
const SMALL: Size = Size::new(1280.0, 720.0);

const TITLES: [&str; 8] = [
  "Night Drive",
  "Paper Planes",
  "Harbour Light",
  "Golden Hour",
  "Static",
  "Coastline",
  "A Long Way Down The Empty Road",
  "Slow Motion",
];
const ARTISTS: [&str; 8] = [
  "Nova Kade",
  "The Lantern Club",
  "Mira Solen",
  "Orchestra Of The Northern Lights",
  "Delta Fold",
  "Ines Marlow",
  "Paper Tigers",
  "Oskar Vell",
];

fn song(n: usize) -> Track {
  Track {
    id: Some(format!("whole{n:06}")),
    title: Some(format!("{} {n}", TITLES[n % TITLES.len()])),
    artist: Some(artist(n / 8)),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn artist(n: usize) -> String {
  let name = ARTISTS[n % ARTISTS.len()];
  if n < ARTISTS.len() {
    name.to_string()
  } else {
    format!("{name} {}", n / ARTISTS.len() + 1)
  }
}

fn panel(seed: &str, songs: impl Iterator<Item = usize>) -> Panel {
  let listed = |n: usize| {
    let one = song(n);
    Listed {
      id: format!("whole{n:06}"),
      title: one.title.unwrap_or_default(),
      artist: one.artist.unwrap_or_default(),
      album: None,
      seconds: Some(200),
      year: None,
      kind: Some(Kind::Audio),
      cover: String::new(),
    }
  };
  Panel {
    seed: Some(seed.to_string()),
    lyrics: None,
    songs: songs.map(listed).collect(),
  }
}

/// Two crowds of songs over three weeks, one of the morning and one of the evening.
fn log() -> ListenLog {
  let mut log = ListenLog::new(7);
  log.extend((0..21_i64).flat_map(|day| {
    (0..32_usize).map(move |turn| {
      let (half, hour) = [(0, 0), (KNOWN / 2, 12)][turn / 16];
      let n = half + (turn + day as usize * 7) % (KNOWN / 2);
      let one = song(n);
      let listen = Listen {
        song: SongId::new(&format!("ytmusic:whole{n:06}")),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: MORNING - (day + 1) * DAY + hour * HOUR + (turn % 16) as i64 * 210_000,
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
        title: one.title.unwrap_or_default(),
        artist: one.artist.unwrap_or_default(),
        seconds: Some(200),
      };
      (listen, info)
    })
  }));
  log
}

/// Songs left aside for two months: what "Rediscover" is made of.
fn old_songs(log: &mut ListenLog) {
  let recent: Vec<(Listen, SongInfo)> = log
    .listens()
    .iter()
    .take(40 * 4)
    .enumerate()
    .map(|(place, listen)| {
      let n = 200 + place % 40;
      let one = song(n);
      let start = Moment {
        ms: MORNING - 60 * DAY + place as i64 * 6 * HOUR,
        offset_minutes: 60,
      };
      let old = Listen {
        song: SongId::new(&format!("ytmusic:whole{n:06}")),
        start,
        ..listen.clone()
      };
      let info = SongInfo {
        title: one.title.unwrap_or_default(),
        artist: one.artist.unwrap_or_default(),
        seconds: Some(200),
      };
      (old, info)
    })
    .collect();
  log.extend(recent);
}

fn reserve(dir: &Path) -> Reserve {
  let mut reserve = Reserve::load(&dir.join("neighbours.json"), MORNING);
  for seed in 0..KNOWN {
    let around = (0..12).map(|place| 1_000 + seed * 24 + place);
    let page = panel(
      &format!("whole{seed:06}"),
      std::iter::once(seed).chain(around),
    );
    let at = Moment {
      ms: MORNING - DAY,
      offset_minutes: 60,
    };
    reserve.receive(&page, at);
  }
  reserve
}

struct Walk {
  d: Driver,
  /// What would have left the computer since the last [`Walk::sent`].
  out: Vec<String>,
  dir: PathBuf,
}

impl Walk {
  fn new(name: &str, data: UserData, settings: NativeSettings) -> Self {
    // The preferences of the process: no animation.
    drop(drive_app());
    let mut app =
      App::new(PersistedWindowState::default(), settings, I18n::default()).with_data(data);
    app.spinner_seed = 1;
    app.clock = Clock::fixed(MORNING, 60);
    app.ui.explore.system_region = Some(Some("FR".to_string()));
    let d = Driver::new(name, app);
    let dir = d.dir().to_path_buf();
    for file in std::fs::read_dir(&dir).expect("the folder").flatten() {
      if file.path().extension().is_some_and(|ext| ext == "json") {
        std::fs::remove_file(file.path()).expect("a file of the run before");
      }
    }
    Self {
      d,
      out: Vec::new(),
      dir,
    }
  }

  /// The files are read and the home asks for what it shows.
  fn launch(&mut self, log: ListenLog, reserve: Reserve) {
    let effects = self.d.app.update(Message::Player(PlayerMessage::Resume));
    self.carry(effects);
    self.send(Message::ListenLogRead(Box::new(Read { log, dirty: true })));
    self.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
  }

  fn send(&mut self, message: Message) {
    self.d.send(message);
    self.settle();
  }

  fn ui(&mut self, message: UiMessage) {
    self.send(Message::Ui(message));
  }

  /// Plays every task of the engine and every write of the listening to its end.
  fn settle(&mut self) {
    loop {
      let effects = self.d.take_effects();
      if effects.is_empty() {
        break;
      }
      self.carry(effects);
    }
    self.d.advance(SETTLE);
  }

  fn carry(&mut self, effects: Vec<Effect>) {
    for effect in effects {
      match effect {
        Effect::Taste(mut job) => {
          for order in &mut job.orders {
            if let Order::Rebuild(input) = order {
              input.dir.clone_from(&self.dir);
            }
          }
          self.d.send(Message::Taste(Box::new(job.run())));
        }
        Effect::WriteListenLog(mut job) => {
          job.dir.clone_from(&self.dir);
          let moved = job.run();
          self.d.send(Message::ListenLogRolled(moved));
        }
        Effect::ReplaceListenLog(mut job) => {
          job.dir.clone_from(&self.dir);
          job.run();
          self.d.send(Message::ListenLogReplaced);
        }
        Effect::ImportListens(from, mut job) => {
          job.dir.clone_from(&self.dir);
          let done = job.run().map(Box::new);
          self.d.send(Message::ListenLogImported(from, done));
        }
        Effect::ForgetListens(job) => {
          let had = job.had;
          let gone = job.in_dir(self.dir.clone()).run();
          self.d.send(Message::ListensForgotten(had || gone));
        }
        Effect::WriteReserve(reserve, ..) => {
          std::fs::write(self.dir.join("neighbours.json"), reserve.to_json()).expect("written");
        }
        Effect::WriteTaste(mut job) => {
          job.path = self.dir.join("taste.json");
          job.run();
        }
        Effect::AskNeighbours(id, video) => {
          self.out.push(format!("neighbours {video}"));
          let n: usize = video.trim_start_matches("whole").parse().unwrap_or(0);
          let around = (0..12).map(|place| 9_000 + n % 500 * 12 + place);
          let page = panel(&video, around);
          let page = Reply::Page(id, Ok(Arc::new(page)));
          self.d.send(Message::Neighbours(page));
        }
        Effect::CoreJson {
          path, query, body, ..
        } => self
          .out
          .push(format!("{path} {query:?} {}", body.unwrap_or_default())),
        Effect::GenerateSongMixes(job) => self.out.push(format!("artist radios {:?}", job.seeds)),
        Effect::PrepareAutoplay { body, .. } => self.out.push(format!("autoplay {body}")),
        Effect::YtmVisit(serial, history) => {
          self.out.push(format!("account visit {serial} {history}"));
        }
        Effect::YtmRate(video, verb) => self.out.push(format!("account rate {video} {verb:?}")),
        Effect::YtmLikes => self.out.push("account likes".to_string()),
        Effect::YtmSignIn => self.out.push("account sign in".to_string()),
        Effect::YtmForget => self.out.push("account forget".to_string()),
        _ => {}
      }
    }
  }

  /// What left since the last call, but for the lyrics and the stream of what plays, and what the settings read on this
  /// computer as they open.
  fn sent(&mut self) -> Vec<String> {
    const LEFT_OUT: [&str; 4] = [
      "/api/lyrics",
      "/api/prefetch",
      "/api/tools-status",
      "/api/spotify-status",
    ];
    let mut out = std::mem::take(&mut self.out);
    out.retain(|one| !LEFT_OUT.iter().any(|path| one.starts_with(path)));
    out
  }

  /// Only the songs listed around what has just played, and the chart of the country.
  fn sent_nothing(&mut self, step: &str) {
    let sent = self.sent();
    let chosen: Vec<&String> = sent
      .iter()
      .filter(|one| !one.starts_with("neighbours ") && !one.starts_with("/api/ytm/charts"))
      .collect();
    assert!(chosen.is_empty(), "{step}: {chosen:?}");
  }

  /// Only about the song just clicked: its radio is asked for.
  fn sent_only(&mut self, song: &Track) {
    let id = song.id.as_deref().expect("an id");
    let sent = self.sent();
    let others: Vec<&String> = sent.iter().filter(|one| !one.contains(id)).collect();
    assert!(others.is_empty(), "{id} was clicked: {others:?}");
  }

  /// The song that plays sounds for `seconds`.
  fn hear(&mut self, seconds: u64) {
    let loaded = AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    };
    self.d.send(Message::Audio(loaded));
    for at in 0..=seconds {
      let position = AudioEvent::Position(Duration::from_secs(at));
      self.d.send(Message::Audio(position));
    }
    self.settle();
  }

  fn listen(&mut self) {
    self.hear(40);
    let last = AudioEvent::Position(Duration::from_secs(199));
    self.send(Message::Audio(last));
    self.send(Message::Audio(AudioEvent::Ended));
  }

  fn click_id(&mut self, id: &'static str) {
    self.d.click_id(id);
    self.settle();
  }

  fn click(&mut self, text: &str) {
    self.d.click_text(text);
    self.settle();
  }

  /// "Undo" of the notification that says `text`.
  fn undo(&mut self, text: &str) {
    let leaving = |toast: &riff_app::widgets::toast::Toast| toast.leaving_at.is_some();
    if self.d.app.toasts.active.as_ref().is_some_and(leaving) {
      // The one before it, then this one slides in.
      toast_gone(&mut self.d);
      self.d.advance(SETTLE);
    }
    let shown = self.d.app.toasts.active.as_ref();
    assert_eq!(shown.map(|toast| toast.message.as_str()), Some(text));
    self.click_id("toast-undo");
    toast_gone(&mut self.d);
  }

  fn home(&mut self) {
    self.click_id("nav-home");
    self.d.leave();
  }

  fn speak(&mut self, lang: &str) {
    self.d.app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
    self.settle();
  }

  /// Both sizes and both languages, back to English and to the large window.
  fn show(&mut self, name: &str) {
    for lang in ["en", "fr"] {
      self.speak(lang);
      for (size, height) in [(SIZE, "1080"), (SMALL, "720")] {
        self.d.resize(size);
        self.d.advance(SETTLE);
        self.d.leave();
        self.d.snap(&format!("{name}-{lang}-{height}"));
      }
      self.d.resize(SIZE);
    }
    self.speak("en");
  }

  fn shows(&mut self, text: &str) -> bool {
    shows(&mut self.d, text)
  }

  fn playing(&self) -> Track {
    self.d.app.player.current.clone().expect("a song plays")
  }

  fn origin(&self) -> Origin {
    self.d.app.player.asked.origin
  }

  fn now(&self) -> Vec<Track> {
    self.d.app.ui.home.now.list.tracks.clone()
  }

  fn title_of(track: &Track) -> String {
    track.title.clone().expect("a title")
  }
}

/// A like in two is kept on this computer.
fn kept(track: &Track) -> bool {
  track.is_cached
}

fn listener() -> UserData {
  let liked = |n: usize| Track {
    is_cached: n % 8 == 0,
    ..song(n)
  };
  UserData {
    favorites: (0..KNOWN).step_by(4).map(liked).collect(),
    history: (KNOWN - 6..KNOWN).map(song).collect(),
    playlists: vec![Playlist {
      id: Some("pl-1".to_string()),
      name: Some("Night road".to_string()),
      tracks: (0..14).map(song).collect(),
      ..Playlist::default()
    }],
    favorite_artists: vec![FavoriteArtist {
      name: artist(0),
      avatar: Some("https://covers.invalid/artist.jpg".to_string()),
      ..FavoriteArtist::default()
    }],
    new_releases: vec![NewRelease {
      artist: artist(0),
      rgid: "rg-1".to_string(),
      title: "Second Light".to_string(),
      primary_type: "Album".to_string(),
      date: "2026-12-20".to_string(),
    }],
    autoplay: true,
    volume: 0.7,
    ..UserData::default()
  }
}

/// The chart of the country, as YouTube Music answers.
fn chart(walk: &mut Walk) {
  walk.d.app.ui.home.trending = (20_000..20_012).map(song).collect();
  walk.d.app.ui.home.trending_loading = false;
}

/// The title is on the page, out of the bar and of the search field.
fn reach(walk: &mut Walk, title: &str) -> Rectangle {
  let middle = Point::new(1000.0, 540.0);
  walk.d.wheel(middle, 100.0);
  for _ in 0..30 {
    walk.d.advance(SETTLE);
    let found = walk
      .d
      .visible_texts()
      .into_iter()
      .find(|(text, area)| text == title && (110.0..780.0).contains(&area.y));
    if let Some((_, area)) = found {
      walk.d.leave();
      return area;
    }
    walk.d.wheel(middle, -3.0);
  }
  panic!("{title} is not on the home");
}

/// Right click on a song of the home, then this entry of its menu.
fn menu(walk: &mut Walk, song: &Track, entry: &str) {
  walk.d.right_click_text(&Walk::title_of(song));
  walk.settle();
  let menu = walk.d.app.menu.as_ref().expect("a menu");
  let labels: Vec<&str> = menu.items.iter().map(|item| item.label.as_str()).collect();
  assert!(labels.contains(&entry), "{labels:?}");
  assert!(!labels.contains(&"Private listening"), "{labels:?}");
  walk.click(entry);
}

fn ids(tracks: &[Track]) -> Vec<&str> {
  tracks
    .iter()
    .filter_map(|track| track.id.as_deref())
    .collect()
}

/// The rows, their buttons, then what plays from each.
fn rows(walk: &mut Walk) {
  // "Right now": another draw, a song that plays the row, both refusals and their "Undo".
  let before = walk.now();
  walk.click_id("home-now-refresh");
  assert_ne!(walk.now(), before, "drawn again");
  walk.click_id("row-forward-home-now");
  walk.d.scroll_row(HomeRow::Now, 0.0);
  walk.settle();
  let row = walk.now();
  walk.click(&Walk::title_of(&row[1]));
  assert_eq!(walk.playing(), row[1]);
  assert_eq!(walk.d.app.player.queue, row, "the whole row");
  assert_eq!(walk.origin(), Origin::Now);
  walk.listen();
  assert_eq!(walk.playing(), row[2]);
  walk.sent_nothing("Right now");

  menu(walk, &row[4], "Why this song?");
  walk.d.snap("why-en");
  walk.click("Close");
  walk.speak("fr");
  menu(walk, &row[4], "Pourquoi ce titre ?");
  walk.d.snap("why-fr-1080");
  walk.d.resize(SMALL);
  walk.d.advance(SETTLE);
  walk.d.snap("why-fr-720");
  walk.d.resize(SIZE);
  walk.click("Fermer");
  walk.speak("en");
  let queued = |walk: &Walk, n: usize| walk.d.app.player.queue.contains(&row[n]);
  menu(walk, &row[6], "Not now");
  assert!(!walk.now().contains(&row[6]) && !queued(walk, 6));
  walk.undo("Not proposed at this time of day for 30 days");
  assert!(walk.now().contains(&row[6]) && queued(walk, 6), "back");
  menu(walk, &row[5], "Less like this");
  assert!(!walk.now().contains(&row[5]) && !queued(walk, 5));
  toast_gone(&mut walk.d);
  walk.sent_nothing("refusals");

  // "For you": both icons, a song, the endless radio.
  let songs = |walk: &Walk| walk.d.app.song_tracks().to_vec();
  let before = songs(walk);
  assert!(before.len() >= 8, "{}", before.len());
  walk.click_id("home-refresh");
  assert_ne!(songs(walk), before);
  walk.click_id("home-discovery");
  assert!(walk.d.app.data.discovery);
  walk.d.leave();
  walk.d.snap("discovery-on");
  walk.click_id("home-discovery");
  assert!(!walk.d.app.data.discovery);
  let one = songs(walk)[0].clone();
  walk.click(&Walk::title_of(&one));
  assert_eq!(walk.playing(), one);
  assert_eq!(walk.origin(), Origin::ForYou);
  walk.sent_only(&one);
  walk.listen();
  menu(walk, &songs(walk)[1], "Why this song?");
  walk.d.snap("why-new");
  walk.click("Close");
  walk.click_id("home-radio");
  assert!(walk.d.app.player.my_wave);
  let first = walk.d.app.player.queue.len();
  for _ in 0..first + 3 {
    walk.listen();
  }
  assert!(
    walk.d.app.player.queue.len() > first,
    "the radio never ends"
  );
  assert!(walk.d.app.player.my_wave);
  walk.sent_nothing("For you");

  // The mixes: the page of one and its buttons, then the button of a card.
  walk.home();
  reach(walk, "Daily Mixes");
  walk.show("mixes");
  reach(walk, "Daily Mixes");
  walk.click("Morning mix");
  assert!(walk.d.app.ui.album.is_mix());
  let mix = walk.d.app.ui.album.tracks.clone();
  walk.click("Play");
  assert_eq!(walk.playing(), mix[0]);
  assert_eq!(walk.origin(), Origin::Mix);
  walk.click("Shuffle");
  assert!(walk.d.app.player.shuffle);
  let drawn: BTreeSet<&str> = ids(&walk.d.app.player.queue).into_iter().collect();
  assert_eq!(drawn, ids(&mix).into_iter().collect(), "the same songs");
  walk.click_id("bar-shuffle");
  assert!(!walk.d.app.player.shuffle);
  walk.home();
  let card = reach(walk, "Daily Mixes");
  walk.d.hover(Point::new(card.x + 60.0, card.y + 120.0));
  walk.d.advance(SETTLE);
  walk.click_id("card-play");
  assert_eq!(walk.playing(), mix[0], "the first card");
  walk.sent_nothing("mixes");

  // "Jump back in", the chart, the releases, the artists.
  walk.home();
  reach(walk, "Jump back in");
  walk.show("lower-half");
  reach(walk, "Jump back in");
  let recent = walk.d.app.recent_tracks()[0].clone();
  walk.ui(UiMessage::RowActivated(ListId::Recent, 0));
  assert_eq!(walk.playing().id, recent.id);
  walk.sent();
  walk.home();
  reach(walk, "Trending now");
  let hit = walk.d.app.ui.home.trending[0].clone();
  walk.click(&Walk::title_of(&hit));
  assert_eq!(walk.playing(), hit);
  walk.sent_only(&hit);
  walk.home();
  reach(walk, "New releases");
  walk.click("Dismiss all");
  assert!(!walk.shows("New releases"));
  reach(walk, "Favorite artists");
  walk.click(&artist(0));
  assert_eq!(walk.d.app.screen, Screen::Artist);
  let sent = walk.sent();
  assert!(
    sent.iter().all(|one| one.starts_with("/api/ytm/artist")),
    "{sent:?}"
  );
}

/// The end of a list, three skips, "Refresh" in "Next up", the shuffle of a list.
fn what_follows(walk: &mut Walk) {
  walk.home();
  let row = walk.now();
  walk.d.wheel(Point::new(1000.0, 540.0), 100.0);
  walk.settle();
  walk.click(&Walk::title_of(&row[0]));
  for _ in 0..row.len() {
    walk.listen();
  }
  assert_eq!(walk.origin(), Origin::Autoplay, "Riff goes on");
  assert!(walk.d.app.player.queue.len() > row.len());
  walk.click_id("bar-queue");
  walk.show("next-up");
  let before = walk.d.app.player.up_next().to_vec();
  walk.click_id("next-refresh");
  let after = walk.d.app.player.up_next().to_vec();
  assert!(!after.is_empty() && after != before);
  walk.undo("Queue refreshed");
  assert_eq!(walk.d.app.player.up_next(), before);
  for _ in 0..3 {
    walk.hear(3);
    walk.click_id("bar-next");
  }
  assert_eq!(walk.origin(), Origin::Autoplay);
  assert_ne!(walk.d.app.player.up_next(), &before[3..], "another turn");
  walk.click_id("bar-queue");
  walk.sent_nothing("what follows");

  walk.send(Message::Navigate(Screen::Liked));
  walk.click("Shuffle");
  assert!(walk.d.app.player.shuffle);
  walk.listen();
  walk.click_id("bar-shuffle");
  walk.sent_nothing("shuffle");
}

/// "Your listening", a song proposed again, then everything erased, on the disk too.
fn erase(walk: &mut Walk) {
  walk.send(Message::Navigate(Screen::History));
  walk.click("Your listening");
  assert_eq!(walk.d.app.screen, Screen::Listening);
  let learned = &walk.d.app.ui.listening.learned;
  assert!(learned.hours.is_some() && !learned.habits.is_empty());
  let aside = learned.set_aside.len();
  assert!(aside > 0, "the song refused before");
  walk.show("listening");
  walk.d.wheel(Point::new(1000.0, 540.0), -200.0);
  walk.settle();
  walk.d.leave();
  walk.show("listening-end");
  walk.d.wheel(Point::new(1000.0, 540.0), -200.0);
  walk.settle();
  walk.click("Propose again");
  assert_eq!(walk.d.app.ui.listening.learned.set_aside.len(), aside - 1);
  walk.d.wheel(Point::new(1000.0, 540.0), 200.0);
  walk.settle();
  walk.click("Clear");
  walk.d.snap("clear-asked");
  walk.d.click_text_nth("Clear", 1);
  walk.settle();
  let learned = &walk.d.app.ui.listening.learned;
  let left = (
    learned.hours.is_some(),
    learned.habits.len(),
    learned.set_aside.len(),
  );
  assert_eq!(left, (false, 0, 0), "still shown after \"Clear\"");
  walk.show("cleared");
  for file in ["listen-log.json", "neighbours.json", "taste.json"] {
    let text = std::fs::read_to_string(walk.dir.join(file)).unwrap_or_default();
    assert!(!text.contains("whole0"), "{file} still names songs");
  }
  let archive = std::fs::read_to_string(walk.dir.join("listen-log-archive.json"));
  assert!(!archive.unwrap_or_default().contains("whole0"));
  walk.home();
  assert!(
    !walk.shows("Because you listened to"),
    "drawn from what is gone"
  );
  walk.show("home-cleared");
  walk.sent_nothing("cleared");
}

fn offline(walk: &mut Walk) {
  walk.home();
  walk.ui(UiMessage::NetworkStatus(false));
  walk.home();
  assert!(!walk.shows("Trending now"));
  walk.show("offline");
  walk.click_id("home-now-refresh");
  let row = walk.now();
  assert!(row.len() >= 4 && row.iter().all(kept), "{row:?}");
  let mixes = walk.d.app.data.daily_mixes.clone().unwrap_or_default();
  let mut mixed = mixes.mixes.iter().flat_map(|mix| &mix.tracks);
  assert!(mixed.all(kept), "a mix that would not play");
  walk.click(&Walk::title_of(&row[0]));
  assert_eq!(walk.playing().id, row[0].id);
  for _ in 0..row.len() {
    walk.listen();
  }
  walk.sent_nothing("offline");
  walk.ui(UiMessage::NetworkStatus(true));
  walk.home();
  assert!(walk.now().len() >= 8);
  walk.sent_nothing("back");
}

pub fn without_account() {
  let mut walk = Walk::new(
    "whole_without_account",
    listener(),
    NativeSettings::default(),
  );
  let reserve = reserve(&walk.dir);
  let mut log = log();
  old_songs(&mut log);
  walk.launch(log, reserve);
  chart(&mut walk);
  walk.home();
  walk.sent_nothing("launch");
  assert!(walk.now().len() >= 8, "{}", walk.now().len());
  walk.show("home");
  rows(&mut walk);
  what_follows(&mut walk);
  offline(&mut walk);
  erase(&mut walk);
}

/// A new profile: the home of someone Riff knows nothing of, then what sixteen songs of the chart make of it.
pub fn newcomer() {
  let data = UserData {
    autoplay: true,
    volume: 0.7,
    ..UserData::default()
  };
  let mut walk = Walk::new("whole_newcomer", data, NativeSettings::default());
  let empty = Reserve::load(&walk.dir.join("neighbours.json"), MORNING);
  walk.launch(ListenLog::new(7), empty);
  chart(&mut walk);
  walk.d.app.ui.home.trending = (20_000..20_128).step_by(8).map(song).collect();
  walk.home();
  walk.sent_nothing("launch");
  assert!(walk.shows("Pick 3 artists you like"));
  assert!(walk.now().is_empty());
  assert!(!walk.shows("Right now") && !walk.shows("Daily Mixes"));
  walk.show("new");
  walk.click_id("starter-close");
  assert!(!walk.shows("Pick 3 artists you like"));
  assert!(walk.shows("Listen to a few songs first"));
  walk.d.leave();
  walk.d.snap("without-the-card");
  walk.click_id("home-refresh");
  walk.click_id("home-radio");
  assert!(walk.d.app.player.current.is_none(), "nothing to play yet");
  walk.sent_nothing("nothing is known");

  let hits = walk.d.app.ui.home.trending.clone();
  for (place, hit) in hits.iter().enumerate() {
    walk.d.app.clock = Clock::fixed(MORNING + place as i64 * 60_000, 60);
    walk.ui(UiMessage::RowActivated(ListId::Trending, place));
    assert_eq!(walk.playing().id, hit.id);
    walk.hear(40);
    // Its radio, and the songs listed around it once it counts.
    walk.sent_only(hit);
  }
  // The row never changes under the eyes: it is drawn as the home opens again.
  assert!(walk.d.app.song_tracks().is_empty());
  walk.send(Message::Navigate(Screen::Explore));
  walk.out.clear();
  walk.home();
  let songs = walk.d.app.song_tracks().to_vec();
  assert!(songs.len() >= 8, "{} songs for you", songs.len());
  let known: Vec<&str> = ids(&hits);
  assert!(ids(&songs).iter().all(|id| !known.contains(id)), "all new");
  walk.sent_nothing("home");
  walk.show("sixteen-songs");

  // A song just heard is not proposed again for an hour and a half.
  assert!(walk.now().is_empty());
  walk.d.app.clock = Clock::fixed(MORNING + DAY, 60);
  walk.send(Message::Navigate(Screen::Library));
  walk.home();
  assert!(walk.now().len() >= 8, "{} for now", walk.now().len());
  walk.show("next-day");
  walk.click_id("home-radio");
  assert!(walk.d.app.player.my_wave);
  walk.sent_nothing("the next day");
}

/// The answers of the page of the account, invented: what it proposes and what was heard on the phone.
#[cfg(windows)]
mod accounts {
  use super::*;
  use riff_core::services::ytm_account::LikedList;

  const PROPOSED: usize = 30_000;
  const ON_THE_PHONE: usize = 31_000;

  fn answered(songs: impl Iterator<Item = usize>) -> Vec<serde_json::Value> {
    songs
      .map(|n| {
        let one = song(n);
        serde_json::json!({
          "id": one.id, "title": one.title, "artist": one.artist, "duration": 200, "platform": "ytmusic"
        })
      })
      .collect()
  }

  fn heard_from(walk: &Walk, source: Source) -> usize {
    let listens = walk.d.app.journal.log.listens().iter();
    listens.filter(|listen| listen.source == source).count()
  }

  fn manage(walk: &mut Walk, message: ManageMessage) {
    walk.send(Message::Manage(message));
  }

  /// The settings on the row of this account.
  fn row_of(walk: &mut Walk, account: &str) {
    if walk.d.app.screen != Screen::Settings {
      walk.click_id("sidebar-settings");
    }
    let search = SettingsMessage::Search(account.to_string());
    walk.send(Message::Settings(search));
  }

  fn close(walk: &mut Walk) {
    walk.send(Message::Settings(SettingsMessage::Search(String::new())));
    walk.click_id("settings-close");
    walk.home();
  }

  /// "Refresh" of "For you": the page is opened once, and only told to open.
  fn refresh(walk: &mut Walk, history: bool) -> u64 {
    walk.sent();
    walk.click_id("home-refresh");
    let sent = walk.sent();
    assert_eq!(sent.len(), 1, "one opening, nothing else: {sent:?}");
    let words: Vec<&str> = sent[0].split(' ').collect();
    assert_eq!(words[..2], ["account", "visit"], "{sent:?}");
    assert_eq!(words[3], history.to_string(), "the history, once a day");
    words[2].parse().expect("a serial")
  }

  fn sign_in(walk: &mut Walk) {
    row_of(walk, "YouTube Account");
    walk.click("Sign in to YouTube");
    assert!(walk.shows("suspend your whole Google account"));
    walk.click("I understand, sign in");
    assert_eq!(walk.sent(), ["account sign in"]);
    manage(walk, ManageMessage::YtmSignInEnded(Ok(())));
    assert_eq!(walk.sent(), ["account likes"]);
    let likes = AccountLikes {
      list: LikedList {
        items: answered(32_000..32_030),
        complete: true,
      },
      account: "invented".to_string(),
    };
    manage(walk, ManageMessage::YtmLikesRead(Ok(Box::new(likes))));
    walk.show("youtube-connected");
    close(walk);
  }

  fn youtube(walk: &mut Walk) {
    let serial = refresh(walk, true);
    let visit = Visit {
      // As many artists as songs: each has three places at most.
      mixes: answered((PROPOSED..PROPOSED + 240).step_by(8)),
      history: Some(Ok(vec![
        answered(ON_THE_PHONE..ON_THE_PHONE + 6),
        answered(ON_THE_PHONE + 6..ON_THE_PHONE + 14),
      ])),
    };
    manage(walk, ManageMessage::YtmVisited(serial, Ok(Box::new(visit))));
    assert_eq!(heard_from(walk, Source::Youtube), 14, "the phone counts");
    let asked = walk.sent();
    let of_likes = |one: &String| one.starts_with("neighbours whole032");
    assert!(asked.iter().all(of_likes), "{asked:?}");
    assert_eq!(asked.len(), 20, "twenty likes of the account a day");

    walk.home();
    assert!(walk.shows("From YouTube Music"));
    walk.show("for-you-account");
    let row = walk.d.app.song_tracks().to_vec();
    let proposed = |track: &&Track| {
      track
        .id
        .as_deref()
        .is_some_and(|id| id.starts_with("whole030"))
    };
    assert_eq!(row.iter().filter(proposed).count(), 16, "sixteen of the 24");

    menu(walk, &row[0], "Why this song?");
    assert!(walk.shows("YouTube Music proposes it to your account."));
    walk.d.snap("why-account");
    walk.click("Close");
    walk.click(&Walk::title_of(&row[0]));
    assert_eq!(walk.playing().id, row[0].id);
    walk.sent_only(&row[0]);
    walk.click_id("bar-like");
    let id = row[0].id.clone().expect("an id");
    assert_eq!(walk.sent(), [format!("account rate {id} Like")]);
    walk.click_id("bar-like");
    walk.sent();

    // Again the same day, without the history; then a page that fails: the engine takes over, without a window.
    let serial = refresh(walk, false);
    let failed = Err(PageError::Changed);
    manage(walk, ManageMessage::YtmVisited(serial, failed));
    assert!(walk.d.app.ui.modal.is_none() && walk.d.app.dialog.is_none());
    assert!(!walk.d.app.song_tracks().is_empty());
    assert!(!walk.shows("From YouTube Music"));
    walk.sent_nothing("a page that fails");

    walk.ui(UiMessage::NetworkStatus(false));
    walk.home();
    walk.ui(UiMessage::HomeRefresh);
    walk.sent_nothing("offline");
    walk.ui(UiMessage::NetworkStatus(true));
    walk.home();
    walk.sent();
  }

  fn lastfm(walk: &mut Walk) {
    walk.d.app.ui.manage.lastfm.connected = true;
    walk.d.app.settings.lastfm_user = "nova".to_string();
    row_of(walk, "Last.fm");
    walk.click("Read my listening history");
    let sent = walk.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("/api/lastfm/history"), "{sent:?}");
    assert!(!sent[0].contains("whole"), "nothing of what Riff knows");
    let listens: Vec<serde_json::Value> = (0..40_i64)
      .map(|n| {
        let one = song(33_000 + n as usize % 10);
        // At eleven: at the second of a listen of Riff, it would be that listen.
        let at = (MORNING + 3 * HOUR - (n / 10 + 1) * DAY) / 1000 + n * 400;
        serde_json::json!({ "artist": one.artist, "title": one.title, "at": at })
      })
      .collect();
    let token = walk.d.app.ui.manage.lastfm.read_token;
    walk.ui(UiMessage::Reply(
      ReplyTag::Manage(ManageReply::LastfmHistory(token)),
      Ok(serde_json::json!({ "success": true, "page": 1, "pages": 1, "listens": listens })),
    ));
    assert_eq!(heard_from(walk, Source::Lastfm), 40);
    walk.show("lastfm-read");
    close(walk);
    walk.sent_nothing("Last.fm read");
  }

  /// Both sign-outs: what came from each account leaves, the rest stays, and nothing is asked any more.
  fn sign_out(walk: &mut Walk) {
    let own = heard_from(walk, Source::Riff);
    row_of(walk, "YouTube Account");
    walk.click("Log out");
    assert_eq!(walk.sent(), ["account forget"]);
    manage(walk, ManageMessage::YtmForgotten(true));
    walk.show("youtube-signed-out");
    row_of(walk, "Last.fm");
    assert_eq!(heard_from(walk, Source::Youtube), 0);
    assert_eq!(
      heard_from(walk, Source::Lastfm),
      40,
      "the other account stays"
    );
    walk.click("Log out");
    assert_eq!(heard_from(walk, Source::Lastfm), 0);
    assert_eq!(
      heard_from(walk, Source::Riff),
      own,
      "the listens of Riff stay"
    );
    let kept = std::fs::read_to_string(walk.dir.join("listen-log.json")).expect("the log");
    for gone in ["whole031", "whole033"] {
      assert!(!kept.contains(gone), "{gone} still in the log");
    }
    close(walk);
    assert!(walk.now().len() >= 8 && walk.d.app.song_tracks().len() >= 8);
    assert!(!walk.shows("From YouTube Music"));
    // Of what the account proposed, only the song played here stays, in the history, and its unlike: signing in again
    // must not bring the like back.
    let data = serde_json::to_value(&walk.d.app.data).expect("the data");
    for (key, value) in data.as_object().expect("an object") {
      let text = value.to_string();
      let held = text.contains("whole030") || text.contains("whole031");
      let may = ["history", "riff_rs_ytm_sync"].contains(&key.as_str());
      assert!(!held || may, "{key} still names them: {text}");
    }
    walk.show("home-signed-out");
    walk.sent_nothing("signed out");
    walk.click_id("home-refresh");
    walk.click_id("home-now-refresh");
    walk.sent_nothing("refreshed without an account");
  }

  pub fn run() {
    let mut walk = Walk::new("whole_with_accounts", listener(), NativeSettings::default());
    let reserve = reserve(&walk.dir);
    walk.launch(log(), reserve);
    chart(&mut walk);
    walk.home();
    walk.sent_nothing("launch");
    sign_in(&mut walk);
    youtube(&mut walk);
    lastfm(&mut walk);
    sign_out(&mut walk);
  }
}

#[cfg(windows)]
pub use accounts::run as with_accounts;
