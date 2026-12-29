//! Bridge between the application state and the system: commands received, state sent (media session, Discord, lyrics).

use super::Command;
use super::now_playing::NowPlaying;
use super::protocol::{Control, LyricsState, MAX_STATUS_CHARS, Status};
use crate::app::{App, Message};
use crate::jam::link;
use crate::settings::DiscordStatus;
use crate::ui::PlayerMessage;
use crate::user_data::{Track, is_youtube_id};
use riff_core::services::youtube::extract_yt_id_from_any;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use url::Url;

/// Public icon of Riff's Discord application (`1520100510877749358`), for a track without a public cover.
/// Discord loads it from its CDN, riff-rs never requests it (outside `riff_core::net::allowlist`).
/// The app has no asset; the address breaks if Riff's authors change the icon.
const DISCORD_FALLBACK_COVER: &str = "https://cdn.discordapp.com/app-icons/1520100510877749358/b1a6475151bda2cd50daec6650febffa.png?size=512";

/// No volume for a global shortcut: `PlayerMessage::VolumeBy` only reads the sign.
const VOLUME_SIGN: f32 = 1.0;

/// Messages to apply for a system command. `Play` and `Pause` are idempotent;
/// `Stop` pauses, as in the original (`handleMediaCommand`).
#[must_use]
pub fn messages_for(command: Command, playing: bool, has_track: bool) -> Vec<Message> {
  let player = |message| Message::Player(message);
  match command {
    Command::Toggle => vec![player(PlayerMessage::TogglePlay)],
    Command::Play if !playing && has_track => vec![player(PlayerMessage::TogglePlay)],
    Command::Pause | Command::Stop if playing => vec![player(PlayerMessage::TogglePlay)],
    Command::Next => vec![player(PlayerMessage::Next)],
    Command::Previous => vec![player(PlayerMessage::Prev)],
    Command::VolumeUp => vec![player(PlayerMessage::VolumeBy(VOLUME_SIGN))],
    Command::VolumeDown => vec![player(PlayerMessage::VolumeBy(-VOLUME_SIGN))],
    Command::SeekTo(position) if has_track => {
      vec![
        player(PlayerMessage::SeekPreview(position.as_secs_f32())),
        player(PlayerMessage::SeekRelease),
      ]
    }
    Command::Play | Command::Pause | Command::Stop | Command::SeekTo(_) => Vec::new(),
  }
}

/// Messages of a terminal command: those of the media keys, so that a jam rules them the same way.
#[must_use]
pub fn control_messages(control: Control, app: &App) -> Vec<Message> {
  let volume = |volume: f32| {
    vec![Message::Player(PlayerMessage::Volume(
      volume.clamp(0.0, 1.0),
    ))]
  };
  let command = match control {
    Control::Play => Command::Play,
    Control::Pause => Command::Pause,
    Control::Toggle => Command::Toggle,
    Control::Next => Command::Next,
    Control::Prev => Command::Previous,
    Control::Volume(percent) => return volume(f32::from(percent) / 100.0),
    Control::VolumeBy(step) => return volume(app.data.volume + f32::from(step) / 100.0),
  };
  messages_for(
    command,
    app.playback.is_playing,
    app.player.current.is_some(),
  )
}

/// What `riff status` tells.
#[must_use]
pub fn status(app: &App) -> Status {
  let volume = (app.data.volume.clamp(0.0, 1.0) * 100.0).round() as u8;
  let Some(track) = &app.player.current else {
    return Status {
      volume,
      ..Status::default()
    };
  };
  let text = |text: &str| text.chars().take(MAX_STATUS_CHARS).collect();
  // To the tenth of a second.
  let seconds = |seconds: f64| {
    if seconds.is_finite() {
      (seconds.max(0.0) * 10.0).round() / 10.0
    } else {
      0.0
    }
  };
  Status {
    playing: app.playback.is_playing,
    title: text(track.title.as_deref().unwrap_or_default()),
    artist: text(&artist_of(track)),
    album: text(track.album.as_deref().unwrap_or_default()),
    position: seconds(shown_position(app).as_secs_f64()),
    duration: seconds(app.blind_clock().map_or_else(
      || app.duration_secs(),
      |(_, duration)| duration.as_secs_f64(),
    )),
    volume,
  }
}

/// Position told outside: that of the extract during a blind test.
fn shown_position(app: &App) -> Duration {
  app
    .blind_clock()
    .map_or(app.playback.position, |(position, _)| position)
}

fn artist_of(track: &Track) -> String {
  riff_core::util::strip_youtube_topic(track.artist.as_deref().unwrap_or_default())
}

/// Current track. `cover_file`: cover already saved to disk for this track.
#[must_use]
pub fn now_playing(app: &App, cover_file: Option<PathBuf>) -> NowPlaying {
  let Some(track) = &app.player.current else {
    return NowPlaying::default();
  };
  let listed = track
    .duration
    .filter(|seconds| *seconds > 0.0 && seconds.is_finite())
    .map(Duration::from_secs_f64);
  let duration = app
    .blind_clock()
    .map(|(_, duration)| duration)
    .or(app.playback.duration)
    .or(listed);
  NowPlaying {
    title: track.title.clone().unwrap_or_default(),
    artist: artist_of(track),
    album: track.album.clone().unwrap_or_default(),
    cover_file,
    duration,
    position: shown_position(app),
    playing: app.playback.is_playing,
  }
}

/// State broadcast to `riff lyrics`: track, artist and current line.
#[must_use]
pub fn lyrics_state(app: &App) -> LyricsState {
  let Some(track) = &app.player.current else {
    return LyricsState::default();
  };
  let line = app
    .lyrics
    .lyrics
    .as_ref()
    .zip(app.lyrics.active)
    .and_then(|(lyrics, index)| lyrics.lines.get(index))
    .filter(|line| !line.is_gap)
    .map(|line| line.text.trim().to_string())
    .unwrap_or_default();
  LyricsState {
    title: track.title.clone().unwrap_or_default(),
    artist: artist_of(track),
    line,
    playing: app.playback.is_playing,
  }
}

/// `start` of the Discord activity, in rounded seconds: Unix instant when playback would have started without pause or
/// jump. `unix_ms`: Unix time in milliseconds.
#[must_use]
pub fn discord_start(app: &App, unix_ms: i64) -> i64 {
  let position = (shown_position(app).as_secs_f64() * 1000.0 / discord_rate(app)).round() as i64;
  (unix_ms - position + 500).div_euclid(1000)
}

/// Real playback speed (engine `speed_factor`, pitch included): the track position advances by `rate` s per
/// real second. Always finite and strictly positive. Read from the saved setting (`settings.sound.audio`), not
/// from `ui.audio.live`: that one changes at each slider step or preset transition, the other once
/// on release or at the end of the transition. During a jam, `settings.sound.audio` keeps the personal sound: the speed
/// is read from the shared effects (`jam.shared`), the ones the engine plays. A sound of the track comes over the
/// general one.
#[must_use]
pub fn discord_rate(app: &App) -> f64 {
  if let Some(shared) = app.jam.as_ref().and_then(|jam| jam.shared.as_ref()) {
    return shared.sound.rate();
  }
  let mut sound = app.settings.sound.audio;
  if let Some(own) = app.ui.audio.track.as_ref().and_then(|t| t.choice.effects()) {
    sound = own.apply_to(sound);
  }
  let rate = sound.to_engine().tempo().speed_factor();
  if rate.is_finite() && rate > 0.0 {
    rate
  } else {
    1.0
  }
}

/// Pause label of the Discord activity in the interface language, `None` while playing. A track being
/// resolved counts as playing: `Loaded` starts it, so it is not a pause.
#[must_use]
pub fn discord_paused_label(app: &App) -> Option<String> {
  (!app.playback.is_playing && !app.player.loading).then(|| app.i18n.t("Paused"))
}

/// Image of the Discord activity. Only an `http(s)` cover is passed (Discord loads it on its side, as in
/// the original); without it, Riff's icon on Discord's CDN.
#[must_use]
pub fn discord_cover(track: &Track) -> &str {
  [track.thumbnail.as_deref(), track.cover.as_deref()]
    .into_iter()
    .flatten()
    .find(|url| {
      (url.starts_with("http://") || url.starts_with("https://")) && !url.contains("127.0.0.1")
    })
    .unwrap_or(DISCORD_FALLBACK_COVER)
}

/// Public page of the track, for the "Listen" button of Discord. Built here, never passed through: a
/// track may come from a plugin, a Jam or an imported file.
fn listen_url(track: &Track) -> Option<String> {
  if track.is_local() {
    return None;
  }
  let (id, url) = crate::stream::online_address(track);
  let page = url
    .and_then(|url| Url::parse(&url).ok())
    .filter(|page| matches!(page.scheme(), "http" | "https"));
  let host = page.as_ref().and_then(Url::host_str);
  if matches!(
    host,
    Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com")
  ) {
    // Without the query, and not for a private link (`/s-…`), whose path is a share token.
    let path = page.as_ref()?.path();
    return (path != "/" && !path.contains("/s-")).then(|| format!("https://soundcloud.com{path}"));
  }
  if track.platform.as_deref() == Some("soundcloud") && track.chosen_video().is_none() {
    return None;
  }
  let video = id.filter(|id| is_youtube_id(id)).or_else(|| {
    let youtube = matches!(
      host,
      Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be")
    );
    let found = extract_yt_id_from_any(page.as_ref()?.as_str());
    (youtube && is_youtube_id(&found)).then_some(found)
  })?;
  Some(format!("https://music.youtube.com/watch?v={video}"))
}

/// Seconds ahead of the music: a line stays 5 s and Discord takes a moment to show it.
pub(super) const DISCORD_LEAD: f64 = 2.0;

/// Line being sung, or about to be, for the `Lyrics` Discord status. Looked up from the playback position: the line of the
/// lyrics panel only moves while the panel is shown.
#[must_use]
pub fn discord_line(app: &App) -> Option<String> {
  let settings = &app.settings;
  if settings.discord_status != DiscordStatus::Lyrics
    || !settings.discord_rpc
    || !app.playback.is_playing
    || app.player.loading
  {
    return None;
  }
  let lyrics = app.lyrics.lyrics.as_ref()?;
  // Unsynced lyrics have no active line.
  let ahead = app.playback.position.as_secs_f64() + DISCORD_LEAD * discord_rate(app);
  let index = lyrics.active_line(ahead)?;
  let line = lyrics.lines.get(index).filter(|line| !line.is_gap)?;
  Some(line.text.trim())
    .filter(|text| !text.is_empty())
    .map(str::to_string)
}

/// Discord activity, or `None` to clear it: a track playing, as `sendDiscordRpcUpdate`, or paused if
/// "Show when paused" is on. `start`: see [`discord_start`]. `line`: see [`discord_line`].
#[must_use]
pub fn discord_info(app: &App, start: i64, line: Option<&str>) -> Option<Value> {
  if app.private() {
    return None;
  }
  let track = app.player.current.as_ref()?;
  let settings = &app.settings;
  let paused_label = discord_paused_label(app);
  if paused_label.is_some() && !settings.discord_paused {
    return None;
  }
  let album = track.album.as_deref().unwrap_or("");
  let mut info = json!({
    "title": track.title.as_deref().filter(|title| !title.is_empty()).unwrap_or("Unknown Track"),
    "artist": artist_of(track),
    "album": album,
    "statusDisplay": settings.discord_status.key(),
    "paused": paused_label.is_some(),
    "duration": track.duration.unwrap_or(0.0) / discord_rate(app),
    "repoUrl": format!("https://github.com/{}", super::updates::REPOSITORY),
    "thumbnail": discord_cover(track),
    "platform": track.platform.as_deref().unwrap_or(""),
    "startTimestamp": start,
  });
  if let Some(line) = line {
    info["line"] = json!(line);
  }
  if let Some(label) = paused_label {
    info["pausedLabel"] = json!(label);
  }
  if let Some(url) = listen_url(track) {
    info["url"] = json!(url);
  }
  if let Some(code) = app.jam_discord_code() {
    info["jamUrl"] = json!(link::page_link(&code));
  }
  Some(info)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::I18n;
  use crate::lyrics::model::{Line, Lyrics};
  use crate::settings::NativeSettings;
  use crate::window::PersistedWindowState;

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
  }

  fn track() -> Track {
    Track {
      id: Some("id".into()),
      title: Some("Song".into()),
      artist: Some("Band - Topic".into()),
      duration: Some(200.0),
      thumbnail: Some("https://img.example/c.jpg".into()),
      platform: Some("youtube".into()),
      ..Track::default()
    }
  }

  fn playing_app() -> App {
    let mut app = app();
    app.player.current = Some(track());
    app.playback.is_playing = true;
    app.playback.position = Duration::from_secs(30);
    app
  }

  fn is_player(message: &Message, wanted: &PlayerMessage) -> bool {
    matches!(message, Message::Player(got) if std::mem::discriminant(got) == std::mem::discriminant(wanted))
  }

  #[test]
  fn toggle_next_previous_map_to_the_player() {
    assert!(is_player(
      &messages_for(Command::Toggle, true, true)[0],
      &PlayerMessage::TogglePlay
    ));
    assert!(is_player(
      &messages_for(Command::Next, true, true)[0],
      &PlayerMessage::Next
    ));
    assert!(is_player(
      &messages_for(Command::Previous, true, true)[0],
      &PlayerMessage::Prev
    ));
  }

  #[test]
  fn play_and_pause_are_idempotent() {
    assert!(messages_for(Command::Play, true, true).is_empty());
    assert_eq!(messages_for(Command::Play, false, true).len(), 1);
    assert!(messages_for(Command::Pause, false, true).is_empty());
    assert_eq!(messages_for(Command::Pause, true, true).len(), 1);
  }

  #[test]
  fn play_without_a_track_does_nothing() {
    assert!(messages_for(Command::Play, false, false).is_empty());
  }

  #[test]
  fn stop_pauses_only_while_playing() {
    assert_eq!(messages_for(Command::Stop, true, true).len(), 1);
    assert!(messages_for(Command::Stop, false, true).is_empty());
  }

  #[test]
  fn volume_shortcuts_step_in_the_right_direction() {
    let up = messages_for(Command::VolumeUp, true, true);
    let down = messages_for(Command::VolumeDown, true, true);
    assert!(matches!(up[0], Message::Player(PlayerMessage::VolumeBy(delta)) if delta > 0.0));
    assert!(matches!(down[0], Message::Player(PlayerMessage::VolumeBy(delta)) if delta < 0.0));
  }

  #[test]
  fn seek_previews_then_releases_at_the_requested_second() {
    let messages = messages_for(Command::SeekTo(Duration::from_secs(42)), true, true);
    assert!(
      matches!(messages[0], Message::Player(PlayerMessage::SeekPreview(seconds)) if (seconds - 42.0).abs() < f32::EPSILON)
    );
    assert!(is_player(&messages[1], &PlayerMessage::SeekRelease));
    assert!(messages_for(Command::SeekTo(Duration::from_secs(1)), true, false).is_empty());
  }

  #[test]
  fn now_playing_is_empty_without_a_track() {
    assert!(now_playing(&app(), None).is_empty());
  }

  #[test]
  fn now_playing_copies_the_track_and_cleans_the_artist() {
    let now = now_playing(&playing_app(), Some(PathBuf::from("c.png")));
    assert_eq!((now.title.as_str(), now.artist.as_str()), ("Song", "Band"));
    assert_eq!(now.duration, Some(Duration::from_secs(200)));
    assert_eq!(now.position, Duration::from_secs(30));
    assert!(now.playing);
    assert_eq!(now.cover_file, Some(PathBuf::from("c.png")));
  }

  #[test]
  fn the_engine_duration_wins_over_the_listed_one() {
    let mut app = playing_app();
    app.playback.duration = Some(Duration::from_secs(180));
    assert_eq!(
      now_playing(&app, None).duration,
      Some(Duration::from_secs(180))
    );
  }

  #[test]
  fn a_terminal_command_does_what_a_media_key_does() {
    let mut app = app();
    app.data.volume = 0.5;
    let volume = |control: Control, app: &App| match control_messages(control, app).as_slice() {
      [Message::Player(PlayerMessage::Volume(volume))] => (volume * 100.0).round() as i32,
      other => panic!("{other:?}"),
    };
    assert_eq!(volume(Control::Volume(30), &app), 30);
    assert_eq!(volume(Control::VolumeBy(10), &app), 60);
    assert_eq!(volume(Control::VolumeBy(-100), &app), 0);
    assert_eq!(volume(Control::VolumeBy(100), &app), 100);

    app.player.current = Some(Track {
      title: Some("T".repeat(2_000)),
      ..Track::default()
    });
    let toggles = |control: Control, app: &App| match control_messages(control, app).as_slice() {
      [] => false,
      [Message::Player(PlayerMessage::TogglePlay)] => true,
      other => panic!("{other:?}"),
    };
    app.playback.is_playing = true;
    assert!(toggles(Control::Toggle, &app) && toggles(Control::Pause, &app));
    assert!(!toggles(Control::Play, &app));
    let next = control_messages(Control::Next, &app);
    assert!(matches!(&next[..], [Message::Player(PlayerMessage::Next)]));
    let prev = control_messages(Control::Prev, &app);
    assert!(matches!(&prev[..], [Message::Player(PlayerMessage::Prev)]));

    app.playback.position = Duration::from_millis(12_345);
    let told = status(&app);
    assert_eq!(told.title.chars().count(), MAX_STATUS_CHARS);
    assert_eq!((told.playing, told.position, told.volume), (true, 12.3, 50));
    app.player.current = None;
    let nothing = Status {
      volume: 50,
      ..Status::default()
    };
    assert_eq!(status(&app), nothing);
  }

  #[test]
  fn lyrics_state_carries_the_active_line_only() {
    let mut app = playing_app();
    app.lyrics.lyrics = Some(Lyrics {
      lines: vec![
        Line {
          time: 0.0,
          text: "first".into(),
          ..Line::default()
        },
        Line {
          time: 5.0,
          text: "second ".into(),
          ..Line::default()
        },
        Line {
          time: 9.0,
          is_gap: true,
          ..Line::default()
        },
      ],
      is_custom: false,
      source: None,
    });
    app.lyrics.active = Some(1);
    let state = lyrics_state(&app);
    assert_eq!(
      (
        state.title.as_str(),
        state.artist.as_str(),
        state.line.as_str()
      ),
      ("Song", "Band", "second")
    );
    app.lyrics.active = Some(2);
    assert_eq!(lyrics_state(&app).line, "");
    app.lyrics.active = None;
    assert_eq!(lyrics_state(&app).line, "");
  }

  /// Activity as `push_discord` asks for it on a full send, without a lyric line.
  fn discord_info(app: &App, unix_ms: i64) -> Option<Value> {
    super::discord_info(app, discord_start(app, unix_ms), None)
  }

  #[test]
  fn the_discord_line_is_the_synced_line_being_sung() {
    let mut app = playing_app();
    app.settings.discord_status = DiscordStatus::Lyrics;
    assert_eq!(discord_line(&app), None, "no lyrics");
    let line = |time, text: &str, is_gap| Line {
      time,
      text: text.into(),
      is_gap,
      ..Line::default()
    };
    app.lyrics.lyrics = Some(Lyrics {
      lines: vec![
        line(5.0, "line one", false),
        line(20.0, "line two ", false),
        line(40.0, "", true),
        line(50.0, "  ", false),
      ],
      is_custom: false,
      source: None,
    });
    // The panel's own line and position do not count: they only move while it is shown.
    app.lyrics.active = Some(0);
    app.lyrics.position = 2.0;
    assert_eq!(discord_line(&app).as_deref(), Some("line two"));
    app.playback.position = Duration::from_millis(18_500);
    assert_eq!(
      discord_line(&app).as_deref(),
      Some("line two"),
      "a little ahead"
    );
    app.playback.position = Duration::from_millis(17_500);
    assert_eq!(discord_line(&app).as_deref(), Some("line one"));
    for seconds in [0, 45, 55] {
      app.playback.position = Duration::from_secs(seconds);
      assert_eq!(discord_line(&app), None, "{seconds}");
    }
    app.playback.position = Duration::from_secs(30);
    let silent: [fn(&mut App); 5] = [
      |app| app.settings.discord_status = DiscordStatus::Artist,
      |app| app.settings.discord_rpc = false,
      |app| app.playback.is_playing = false,
      |app| app.player.loading = true,
      |app| {
        for line in &mut app.lyrics.lyrics.as_mut().unwrap().lines {
          line.time = -1.0;
        }
      },
    ];
    for (step, change) in silent.into_iter().enumerate() {
      let lyrics = app.lyrics.lyrics.clone();
      change(&mut app);
      assert_eq!(discord_line(&app), None, "step {step}");
      app.settings.discord_status = DiscordStatus::Lyrics;
      app.settings.discord_rpc = true;
      app.playback.is_playing = true;
      app.player.loading = false;
      app.lyrics.lyrics = lyrics;
      assert!(discord_line(&app).is_some(), "step {step}");
    }
  }

  #[test]
  fn the_discord_activity_carries_the_start_and_line_it_is_given() {
    let app = playing_app();
    let info = super::discord_info(&app, 123, Some("line one")).unwrap();
    assert_eq!(info["startTimestamp"], 123);
    assert_eq!(info["line"], "line one");
    assert!(discord_info(&app, 0).unwrap().get("line").is_none());
  }

  #[test]
  fn discord_activity_is_only_for_a_playing_track() {
    let mut app = playing_app();
    let info = discord_info(&app, 1_000_000_000).expect("activity");
    assert_eq!(info["title"], "Song");
    assert_eq!(info["artist"], "Band");
    assert_eq!(info["startTimestamp"], 999_970);
    assert_eq!(info["thumbnail"], "https://img.example/c.jpg");
    assert_eq!(info["statusDisplay"], "artist");
    assert_eq!(info["paused"], false);
    assert!(info.get("pausedLabel").is_none());
    app.playback.is_playing = false;
    assert!(discord_info(&app, 1_000_000_000).is_none());
    assert!(discord_info(&super::tests::app(), 0).is_none());
  }

  #[test]
  fn the_discord_start_is_rounded_from_milliseconds() {
    let mut app = playing_app();
    app.playback.position = Duration::from_millis(30_400);
    assert_eq!(discord_start(&app, 1_000_000_000), 999_970);
    app.playback.position = Duration::from_millis(30_600);
    assert_eq!(discord_start(&app, 1_000_000_000), 999_969);
  }

  #[test]
  fn discord_gets_the_jam_page_only_once_the_host_asks() {
    use crate::jam::Role;
    use crate::jam::state::JamState;
    let mut app = playing_app();
    let mut jam = JamState::new(Role::Host, "Ana");
    jam.ticket = Some("K7Q-M2X".into());
    app.jam = Some(Box::new(jam));
    assert!(discord_info(&app, 0).unwrap().get("jamUrl").is_none());
    app.jam.as_mut().unwrap().discord_button = true;
    assert_eq!(
      discord_info(&app, 0).unwrap()["jamUrl"],
      "https://pouskit.github.io/riff-rs/jam/#K7Q-M2X"
    );
    app.jam = None;
    assert!(discord_info(&app, 0).unwrap().get("jamUrl").is_none());
  }

  #[test]
  fn discord_gets_the_repository_url_not_the_profile() {
    let info = discord_info(&playing_app(), 0).unwrap();
    assert_eq!(info["repoUrl"], "https://github.com/pouskit/riff-rs");
  }

  #[test]
  fn discord_start_and_duration_follow_the_playback_rate() {
    let mut app = playing_app();
    app.settings.sound.audio.speed = 2.0;
    let info = discord_info(&app, 1_000_000_000).unwrap();
    assert_eq!(
      info["startTimestamp"], 999_985,
      "30 s of playback = 15 s real"
    );
    assert_eq!(info["duration"], 100.0);
    app.settings.sound.audio.speed = 0.82;
    let info = discord_info(&app, 1_000_000_000).unwrap();
    assert_eq!(info["startTimestamp"], 999_963);
    assert!((info["duration"].as_f64().unwrap() - 200.0 / 0.82).abs() < 1e-3);
  }

  #[test]
  fn the_pitch_changes_the_discord_rate_as_the_engine_does() {
    let mut app = playing_app();
    app.settings.sound.audio.speed = 2.0;
    app.settings.sound.audio.speed_pitch = 1.5;
    assert!(
      (discord_rate(&app) - 1.5).abs() < 1e-6,
      "speed_pitch, not speed x pitch"
    );
    app.settings.sound.audio.speed_pitch = 1.0;
    app.settings.sound.audio.speed = 1.0;
    assert_eq!(discord_rate(&app), 1.0);
  }

  #[test]
  fn a_track_being_resolved_is_not_shown_as_paused() {
    let mut app = playing_app();
    app.settings.discord_paused = true;
    app.playback.is_playing = false;
    app.playback.position = Duration::ZERO;
    app.player.loading = true;
    let info = discord_info(&app, 1_000_000_000).expect("activity");
    assert_eq!(info["paused"], false);
    assert!(info.get("pausedLabel").is_none());
    app.settings.discord_paused = false;
    assert!(discord_info(&app, 1_000_000_000).is_some());
  }

  fn listen_url(track: Track) -> Option<String> {
    let mut app = playing_app();
    app.player.current = Some(track);
    let Some(info) = discord_info(&app, 1_000_000) else {
      panic!("no activity")
    };
    info.get("url").map(|url| {
      let Some(url) = url.as_str() else {
        panic!("url is not a text")
      };
      url.to_string()
    })
  }

  fn addressed(platform: &str, id: &str, url: &str) -> Track {
    Track {
      id: (!id.is_empty()).then(|| id.to_string()),
      url: (!url.is_empty()).then(|| url.to_string()),
      platform: (!platform.is_empty()).then(|| platform.to_string()),
      ..track()
    }
  }

  #[test]
  fn discord_listen_opens_the_youtube_music_page_of_a_youtube_track() {
    let page = Some("https://music.youtube.com/watch?v=dQw4w9WgXcQ".to_string());
    for track in [
      addressed("youtube", "dQw4w9WgXcQ", ""),
      addressed("", "dQw4w9WgXcQ", "https://evil.example/a"),
      addressed("youtube", "", "https://youtu.be/dQw4w9WgXcQ?si=abc"),
      addressed(
        "ytmusic",
        "",
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=abc",
      ),
    ] {
      assert_eq!(listen_url(track.clone()), page, "{track:?}");
    }
    let mut chosen = addressed("soundcloud", "123456", "https://soundcloud.com/a/b");
    chosen.set_chosen_video(Some("dQw4w9WgXcQ"));
    assert_eq!(listen_url(chosen), page);
  }

  #[test]
  fn discord_listen_opens_the_soundcloud_page_without_its_query() {
    for url in [
      "https://soundcloud.com/a/b",
      "https://soundcloud.com/a/b?si=x&utm_source=y#t=1",
      "http://m.soundcloud.com/a/b",
      "https://www.soundcloud.com/a/b",
    ] {
      assert_eq!(
        listen_url(addressed("soundcloud", "123456", url)).as_deref(),
        Some("https://soundcloud.com/a/b"),
        "{url}"
      );
    }
  }

  #[test]
  fn discord_listen_never_gets_a_local_stream_private_or_foreign_address() {
    for track in [
      addressed("local", "local_abc", "file:///music/a.mp3"),
      addressed("local", "dQw4w9WgXcQ", "https://youtu.be/dQw4w9WgXcQ"),
      addressed("", "/home/me/v/dQw4w9WgXcQ.mp3", ""),
      addressed("", "", "file:///music/v=dQw4w9WgXcQ"),
      addressed("youtube", "", "http://127.0.0.1:5000/stream?v=dQw4w9WgXcQ"),
      addressed("youtube", "", "https://evil.example/watch?v=dQw4w9WgXcQ"),
      addressed(
        "youtube",
        "",
        "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
      ),
      addressed("soundcloud", "12345678901", ""),
      addressed("soundcloud", "1", "http://127.0.0.1:5000/a/b"),
      addressed(
        "soundcloud",
        "1",
        "https://cf-media.sndcdn.com/a.mp3?Policy=x",
      ),
      addressed(
        "soundcloud",
        "1",
        "https://api.soundcloud.com/tracks/1/stream",
      ),
      addressed("soundcloud", "1", "https://soundcloud.com.evil.example/a/b"),
      addressed("soundcloud", "1", "https://soundcloud.com/a/b/s-AbC123"),
      addressed("soundcloud", "1", "https://soundcloud.com/"),
      addressed("", "", ""),
    ] {
      assert_eq!(listen_url(track.clone()), None, "{track:?}");
    }
  }

  #[test]
  fn discord_keeps_a_paused_track_only_when_asked() {
    let mut app = playing_app();
    app.playback.is_playing = false;
    app.settings.discord_paused = true;
    let info = discord_info(&app, 1_000_000_000).expect("activity");
    assert_eq!(info["paused"], true);
    assert_eq!(info["pausedLabel"], "Paused");
    assert_eq!(info["title"], "Song");
    app.i18n = std::sync::Arc::new(I18n::load("fr", std::path::Path::new("absent")));
    assert_eq!(discord_info(&app, 0).unwrap()["pausedLabel"], "En pause");
  }

  #[test]
  fn discord_never_gets_a_local_or_file_cover_but_the_riff_icon() {
    let mut app = playing_app();
    for url in [
      "http://127.0.0.1:1/x.jpg",
      "C:\\x\\c.jpg",
      "file:///c.jpg",
      "",
    ] {
      app.player.current.as_mut().unwrap().thumbnail = Some(url.into());
      assert_eq!(
        discord_info(&app, 0).unwrap()["thumbnail"],
        DISCORD_FALLBACK_COVER,
        "{url}"
      );
    }
  }

  #[test]
  fn discord_shows_the_album_and_the_chosen_status() {
    let mut app = playing_app();
    app.player.current.as_mut().unwrap().album = Some("Record".into());
    assert_eq!(discord_info(&app, 0).unwrap()["album"], "Record");
    app.settings.discord_status = DiscordStatus::TrackArtist;
    let info = discord_info(&app, 0).unwrap();
    assert_eq!(info["album"], "Record");
    assert_eq!(info["statusDisplay"], "track-artist");
  }

  #[test]
  fn an_absurd_track_duration_from_a_file_is_ignored() {
    for duration in [
      json!(1e300),
      json!("1e300"),
      json!("inf"),
      json!("NaN"),
      json!(-1e300),
    ] {
      let mut app = app();
      app.player.current = Some(
        serde_json::from_value(json!({ "id": "x", "title": "T", "duration": duration })).unwrap(),
      );
      assert_eq!(now_playing(&app, None).duration, None, "{duration}");
      app.update(crate::app::Message::Player(
        crate::ui::PlayerMessage::SeekBy(5.0),
      ));
    }
  }
}
