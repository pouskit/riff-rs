use super::*;
use crate::app::Message;
use crate::download_ui::DownloadMessage;
use crate::i18n::I18n;
use crate::ui::{ListCommand, ListRef, UiMessage};
use crate::user_data::Playlist;
use crate::window::PersistedWindowState;
use riff_core::events::CoreEvent;
use riff_core::import_files::{ImportError, ImportedPlaylist, ImportedTrack};
use riff_core::services::tools::{Tool, ToolState};

fn app() -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
}

fn send(app: &mut App, message: ManageMessage) -> Vec<Effect> {
  app.update(Message::Manage(message))
}

fn reply(app: &mut App, reply: ManageReply, value: Value) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Manage(reply),
    Ok(value),
  )))
}

fn failed(app: &mut App, reply: ManageReply, error: &str) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Manage(reply),
    Err(error.to_string()),
  )))
}

fn status(ytdlp: bool, ffmpeg: bool, state: &str, tool: &str, percent: u32, error: &str) -> Value {
  json!({
    "ytdlp": ytdlp,
    "ffmpeg": ffmpeg,
    "ffmpegOptional": false,
    "progress": { "status": state, "tool": tool, "percent": percent, "error": error, "ffmpegError": "" }
  })
}

fn import_body(names: &[&str]) -> Value {
  let tracks: Vec<Value> = names
    .iter()
    .map(|name| json!({ "id": name, "title": name, "artist": "A" }))
    .collect();
  json!({ "success": true, "name": "My list", "cover": "https://i.ytimg.com/a.jpg", "tracks": tracks })
}

fn core_path(effects: &[Effect]) -> Option<&'static str> {
  effects.iter().find_map(|effect| match effect {
    Effect::CoreJson { path, .. } => Some(*path),
    _ => None,
  })
}

#[test]
fn the_status_of_the_core_is_read() {
  let read = ToolsStatus::parse(&status(true, false, "downloading", "ffmpeg", 42, ""));
  assert!(read.ytdlp);
  assert!(!read.ffmpeg);
  assert_eq!(read.tool, "ffmpeg");
  assert_eq!(read.percent, 42);
  assert!(!read.is_ready());
  assert_eq!(read.progress_of("ffmpeg", read.ffmpeg), 42);
  assert_eq!(read.progress_of("yt-dlp", read.ytdlp), 100);
}

#[test]
fn ffmpeg_is_optional_when_the_core_says_so() {
  let read = ToolsStatus {
    ytdlp: true,
    ffmpeg_optional: true,
    ..ToolsStatus::default()
  };
  assert!(read.is_ready());
}

#[test]
fn an_empty_profile_opens_no_window_and_installs_nothing_at_startup() {
  let mut app = app();
  let startup = app.startup_tools();
  assert_eq!(core_path(&startup), Some("/api/tools-status"));
  assert!(!startup.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/tools-install",
      ..
    }
  )));
  let effects = tools_read(&mut app, false, false);
  assert_eq!(app.ui.modal, None);
  assert!(effects.is_empty(), "{effects:?}");
}

#[test]
fn no_window_when_every_tool_is_there() {
  let mut app = app();
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(true, true, "idle", "", 0, ""),
  );
  assert_eq!(app.ui.modal, None);
}

#[test]
fn installing_polls_until_the_end() {
  let mut app = app();
  let effects = send(&mut app, ManageMessage::InstallTools);
  assert_eq!(core_path(&effects), Some("/api/tools-install"));
  assert!(app.ui.manage.tools.installing);
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(false, false, "downloading", "yt-dlp", 10, ""),
  );
  assert!(app.ui.manage.tools.installing);
  assert_eq!(app.ui.manage.tools.status.percent, 10);
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(true, true, "done", "", 100, ""),
  );
  assert!(!app.ui.manage.tools.installing);
}

#[test]
fn an_error_stops_the_polling_and_a_retry_clears_it() {
  let mut app = app();
  send(&mut app, ManageMessage::InstallTools);
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(false, false, "error", "yt-dlp", 0, "network down"),
  );
  assert!(!app.ui.manage.tools.installing);
  assert_eq!(app.ui.manage.tools.status.failure(), Some("network down"));
  send(&mut app, ManageMessage::InstallTools);
  assert!(app.ui.manage.tools.installing);
  assert_eq!(app.ui.manage.tools.status.failure(), None);
}

#[test]
fn a_failed_install_call_is_reported() {
  let mut app = app();
  send(&mut app, ManageMessage::InstallTools);
  failed(&mut app, ManageReply::ToolsStarted, "HTTP 500");
  assert!(!app.ui.manage.tools.installing);
  assert_eq!(app.ui.manage.tools.status.failure(), Some("HTTP 500"));
}

#[test]
fn each_import_uses_its_route() {
  for (kind, route) in [
    (ImportKind::Spotify, "/api/spotify-import"),
    (ImportKind::Apple, "/api/apple-import"),
    (ImportKind::Link, "/api/playlist-import"),
    (ImportKind::Yandex, "/api/yandex-import"),
  ] {
    let mut app = app();
    send(&mut app, ManageMessage::OpenImport(kind));
    assert_eq!(app.ui.modal, Some(Modal::Import(kind)));
    send(
      &mut app,
      ManageMessage::ImportUrl(" https://a ".to_string()),
    );
    let effects = send(&mut app, ManageMessage::ImportStart(kind));
    assert_eq!(core_path(&effects), Some(route));
    assert!(
      matches!(&effects[0], Effect::CoreJson { query, .. } if query[0] == ("url".to_string(), "https://a".to_string()))
    );
    assert_eq!(app.ui.manage.import.progress, Progress::Running);
  }
}

#[test]
fn an_empty_link_starts_nothing() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Link)).is_empty());
}

#[test]
fn an_import_creates_a_playlist_by_default() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(&mut app, ManageMessage::ImportUrl("https://a".to_string()));
  send(&mut app, ManageMessage::ImportStart(ImportKind::Link));
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a", "b"]),
  );
  assert_eq!(app.data.playlists.len(), 1);
  assert_eq!(app.data.playlists[0].name.as_deref(), Some("My list"));
  assert_eq!(app.data.playlists[0].tracks.len(), 2);
  assert_eq!(
    app.data.playlists[0].cover.as_deref(),
    Some("https://i.ytimg.com/a.jpg")
  );
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Done("2 tracks".to_string())
  );
}

#[test]
fn an_import_into_favorites_skips_what_is_already_there() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(
    &mut app,
    ManageMessage::ImportTarget(FAVORITES_TARGET.to_string()),
  );
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a"]),
  );
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a", "b"]),
  );
  assert_eq!(app.data.favorites.len(), 2);
  assert!(app.data.playlists.is_empty());
}

#[test]
fn an_import_into_favorites_unblocks_the_imported_tracks() {
  let mut app = app();
  app.data.toggle_block_track(&crate::user_data::Track {
    id: Some("a".to_string()),
    ..crate::user_data::Track::default()
  });
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(
    &mut app,
    ManageMessage::ImportTarget(FAVORITES_TARGET.to_string()),
  );
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a"]),
  );
  assert_eq!(app.data.favorites.len(), 1);
  assert!(app.data.blocked_tracks.is_empty());
}

#[test]
fn an_import_into_favorites_makes_manual_likes_whatever_the_file_says() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(
    &mut app,
    ManageMessage::ImportTarget(FAVORITES_TARGET.to_string()),
  );
  let mut body = import_body(&["a"]);
  body["tracks"][0]["riff_rs_like_source"] = json!("youtube");
  reply(&mut app, ManageReply::Import(ImportKind::Link), body);
  assert_eq!(app.data.favorites.len(), 1);
  assert_eq!(app.data.favorites[0].like_source, None);
}

#[test]
fn an_import_into_an_existing_playlist_adds_only_new_tracks() {
  let mut app = app();
  app.data.playlists.push(Playlist {
    id: Some("pl".to_string()),
    name: Some("P".to_string()),
    ..Playlist::default()
  });
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(&mut app, ManageMessage::ImportTarget("pl".to_string()));
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a"]),
  );
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    import_body(&["a", "b"]),
  );
  assert_eq!(app.data.playlists.len(), 1);
  assert_eq!(app.data.playlists[0].tracks.len(), 2);
}

#[test]
fn a_refused_import_shows_the_error_of_the_core_without_correcting_it() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Yandex));
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Yandex),
    json!({ "success": false, "error": "Yandex answered 451", "status": 451 }),
  );
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Failed("Yandex answered 451".to_string())
  );
  assert!(app.data.playlists.is_empty());
}

#[test]
fn an_import_without_tracks_is_a_failure() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  reply(
    &mut app,
    ManageReply::Import(ImportKind::Link),
    json!({ "success": true, "tracks": [] }),
  );
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Failed("Failed to import playlist".to_string())
  );
  failed(&mut app, ManageReply::Import(ImportKind::Link), "network");
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Failed("network".to_string())
  );
}

#[test]
fn a_json_file_of_playlists_is_read_in_both_forms() {
  let wrapped =
    r#"{ "playlists": [{ "id": "a", "name": "A", "tracks": [{ "id": "t", "title": "T" }] }] }"#;
  assert_eq!(playlists_from_json(wrapped).len(), 1);
  assert_eq!(
    playlists_from_json(r#"[{ "id": "a", "name": "A" }]"#).len(),
    1
  );
  assert!(playlists_from_json("pas du json").is_empty());
  assert!(playlists_from_json("{}").is_empty());
}

#[test]
fn a_playlists_file_with_a_bom_is_read() {
  let dir = crate::test_temp::TempDir::new("playlists-bom");
  let path = dir.join("playlists.json");
  std::fs::write(&path, "\u{feff}[{ \"id\": \"a\", \"name\": \"A\" }]").unwrap();
  let text = read_playlists_file(&path).unwrap();
  assert_eq!(playlists_from_json(&text).len(), 1);
}

#[test]
fn importing_a_json_file_creates_its_playlists() {
  let mut app = app();
  let raw = r#"[{ "id": "a", "name": "A", "tracks": [{ "id": "t", "title": "T" }] }]"#.to_string();
  send(&mut app, ManageMessage::ImportJsonRead(Ok(Some(raw))));
  assert_eq!(app.data.playlists.len(), 1);
  assert_eq!(app.data.playlists[0].name.as_deref(), Some("A"));
  let effects = send(
    &mut app,
    ManageMessage::ImportJsonRead(Ok(Some("{}".to_string()))),
  );
  assert!(matches!(effects[0], Effect::Toast(_, ToastKind::Error)));
  assert!(send(&mut app, ManageMessage::ImportJsonRead(Ok(None))).is_empty());
}

#[test]
fn the_spotify_login_is_started_with_the_client_id_and_opens_the_browser() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::SpotifyClientId(" 0123456789abcdef ".to_string()),
  );
  let effects = send(&mut app, ManageMessage::SpotifyConnect);
  assert_eq!(
    effects,
    [Effect::SpotifyLogin("0123456789abcdef".to_string())]
  );
  let effects = send(
    &mut app,
    ManageMessage::SpotifyStarted(Ok((
      "https://accounts.spotify.com/x".to_string(),
      "http://127.0.0.1:5/api/spotify-callback".to_string(),
    ))),
  );
  assert_eq!(
    effects,
    [Effect::OpenUrl(
      "https://accounts.spotify.com/x".to_string()
    )]
  );
  assert_eq!(app.ui.manage.spotify.progress, Progress::Running);
}

#[test]
fn a_refused_client_id_is_shown() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::SpotifyStarted(Err("Invalid Client ID".to_string())),
  );
  assert_eq!(
    app.ui.manage.spotify.progress,
    Progress::Failed("Invalid Client ID".to_string())
  );
}

#[test]
fn the_end_of_the_spotify_login_arrives_by_the_core_event() {
  let mut app = app();
  send(&mut app, ManageMessage::SpotifyConnect);
  app.update(Message::Core(CoreEvent::SpotifyLogin {
    connected: true,
    error: String::new(),
  }));
  assert!(app.ui.manage.spotify.connected);
  assert_eq!(app.ui.manage.spotify.progress, Progress::Idle);
  app.update(Message::Core(CoreEvent::SpotifyLogin {
    connected: false,
    error: "refused".to_string(),
  }));
  assert!(!app.ui.manage.spotify.connected);
  assert_eq!(
    app.ui.manage.spotify.progress,
    Progress::Failed("refused".to_string())
  );
}

#[test]
fn the_spotify_logout_uses_the_core() {
  let mut app = app();
  app.ui.manage.spotify.connected = true;
  assert_eq!(
    core_path(&send(&mut app, ManageMessage::SpotifyLogout)),
    Some("/api/spotify-logout")
  );
  reply(
    &mut app,
    ManageReply::SpotifyLogout,
    json!({ "success": true }),
  );
  assert!(!app.ui.manage.spotify.connected);
}

#[test]
fn a_library_adds_likes_and_playlists() {
  let mut app = app();
  send(&mut app, ManageMessage::SpotifyImportLibrary);
  let body = json!({
    "likes": [{ "id": "a", "title": "A" }],
    "playlists": [{ "name": "P", "tracks": [{ "id": "b", "title": "B" }] }, { "name": "Vide", "tracks": [] }]
  });
  reply(&mut app, ManageReply::SpotifyLibrary, body);
  assert_eq!(app.data.favorites.len(), 1);
  assert_eq!(app.data.playlists.len(), 1);
  assert_eq!(
    app.ui.manage.spotify.progress,
    Progress::Done("1 liked tracks, 1 playlists".to_string())
  );
}

#[test]
fn a_lastfm_vault_failure_raises_an_error_toast() {
  let mut app = app();
  for (item, text) in [
    (
      LastfmVaultItem::ApiSecret,
      "Last.fm API secret could not be saved securely; enter it again after restarting Riff.",
    ),
    (
      LastfmVaultItem::Session,
      "Last.fm login could not be saved securely; reconnect after restarting Riff.",
    ),
  ] {
    assert_eq!(
      send(&mut app, ManageMessage::LastfmVaultFailed(item)),
      [Effect::Toast(text.to_string(), ToastKind::Error)]
    );
  }
}

#[test]
fn the_lastfm_vault_messages_are_translated() {
  for lang in ["ru", "uk"] {
    let i18n = I18n::load(lang, &std::env::temp_dir().join("riff-app-i18n-absent"));
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      i18n,
    );
    for item in [LastfmVaultItem::ApiSecret, LastfmVaultItem::Session] {
      let effects = send(&mut app, ManageMessage::LastfmVaultFailed(item));
      let [Effect::Toast(text, _)] = &effects[..] else {
        panic!("expected a toast");
      };
      assert!(!text.starts_with("Last.fm"), "{lang}: {text}");
    }
  }
}

#[test]
fn the_lastfm_login_opens_the_browser_then_reads_the_session() {
  let mut app = app();
  send(&mut app, ManageMessage::LastfmKey(" cle ".to_string()));
  send(
    &mut app,
    ManageMessage::LastfmSecret(" secret ".to_string()),
  );
  let effects = send(&mut app, ManageMessage::LastfmConnect);
  assert_eq!(
    effects[0],
    Effect::SaveLastfmKeys {
      key: "cle".to_string(),
      secret: "secret".to_string()
    }
  );
  assert_eq!(core_path(&effects), Some("/api/lastfm/token"));
  assert!(
    app.ui.manage.lastfm.api_secret.is_empty(),
    "the secret does not stay in UI memory"
  );
  let effects = reply(
    &mut app,
    ManageReply::LastfmToken,
    json!({ "success": true, "token": "T", "authUrl": "https://www.last.fm/api/auth/?t=T" }),
  );
  assert_eq!(
    effects,
    [Effect::OpenUrl(
      "https://www.last.fm/api/auth/?t=T".to_string()
    )]
  );
  assert_eq!(
    core_path(&send(&mut app, ManageMessage::LastfmPoll)),
    Some("/api/lastfm/session")
  );
  assert!(
    reply(
      &mut app,
      ManageReply::LastfmSession,
      json!({ "success": false })
    )
    .is_empty(),
    "not yet authorized"
  );
  let effects = reply(
    &mut app,
    ManageReply::LastfmSession,
    json!({ "success": true, "sessionKey": "S", "username": "moi" }),
  );
  assert_eq!(effects[0], Effect::SaveLastfmSession(Some("S".to_string())));
  assert!(app.ui.manage.lastfm.connected);
  assert_eq!(app.settings.lastfm_user, "moi");
  assert!(app.ui.manage.lastfm.token.is_none());
}

#[test]
fn the_session_is_never_written_in_the_settings() {
  let mut app = app();
  send(&mut app, ManageMessage::LastfmConnect);
  reply(
    &mut app,
    ManageReply::LastfmSession,
    json!({ "success": true, "sessionKey": "SESSION-SECRETE", "username": "moi" }),
  );
  let written = serde_json::to_string(&app.settings).unwrap();
  assert!(!written.contains("SESSION-SECRETE"));
}

#[test]
fn the_lastfm_authorization_gives_up_after_two_minutes() {
  let mut app = app();
  app.ui.manage.lastfm.token = Some("T".to_string());
  for _ in 0..LASTFM_POLL_MAX {
    assert!(!send(&mut app, ManageMessage::LastfmPoll).is_empty());
  }
  assert!(send(&mut app, ManageMessage::LastfmPoll).is_empty());
  assert_eq!(
    app.ui.manage.lastfm.progress,
    Progress::Failed("Last.fm authorization timed out".to_string())
  );
}

#[test]
fn logging_out_of_lastfm_clears_the_session() {
  let mut app = app();
  app.ui.manage.lastfm.connected = true;
  app.settings.lastfm_user = "moi".to_string();
  let effects = send(&mut app, ManageMessage::LastfmLogout);
  assert_eq!(effects[0], Effect::SaveLastfmSession(None));
  assert!(!app.ui.manage.lastfm.connected);
  assert!(app.settings.lastfm_user.is_empty());
}

#[test]
fn now_playing_is_sent_once_after_a_second() {
  let mut state = ScrobbleState::default();
  assert!(!state.tick("a", 0.5, 200.0, 100).now_playing);
  assert!(state.tick("a", 1.5, 200.0, 100).now_playing);
  assert!(!state.tick("a", 2.5, 200.0, 100).now_playing);
}

fn play(state: &mut ScrobbleState, key: &str, seconds: u32, duration: f64) -> u32 {
  let mut scrobbles = 0;
  for second in 0..=seconds {
    if state.tick(key, f64::from(second), duration, 1000).scrobble {
      scrobbles += 1;
    }
  }
  scrobbles
}

#[test]
fn a_track_is_scrobbled_at_half_its_length() {
  let mut state = ScrobbleState::default();
  assert_eq!(play(&mut state, "a", 99, 200.0), 0);
  assert!(state.tick("a", 100.0, 200.0, 1000).scrobble);
  assert!(!state.tick("a", 101.0, 200.0, 1000).scrobble, "only once");
}

#[test]
fn the_scrobble_threshold_stays_between_25_and_240_seconds() {
  let mut short = ScrobbleState::default();
  assert_eq!(play(&mut short, "a", 24, 30.0), 0);
  assert!(short.tick("a", 25.0, 30.0, 1000).scrobble);
  let mut long = ScrobbleState::default();
  assert_eq!(play(&mut long, "b", 239, 1000.0), 0);
  assert!(long.tick("b", 240.0, 1000.0, 1000).scrobble);
}

#[test]
fn a_track_shorter_than_25_seconds_is_never_scrobbled() {
  let mut state = ScrobbleState::default();
  assert_eq!(play(&mut state, "a", 24, 24.0), 0);
}

#[test]
fn an_unknown_duration_counts_as_three_minutes() {
  let mut state = ScrobbleState::default();
  assert_eq!(play(&mut state, "a", 89, 0.0), 0);
  assert!(state.tick("a", 90.0, 0.0, 1000).scrobble);
}

#[test]
fn a_jump_in_the_track_does_not_count_as_listening() {
  let mut state = ScrobbleState::default();
  state.tick("a", 0.0, 100.0, 1000);
  assert!(!state.tick("a", 90.0, 100.0, 1000).scrobble);
  assert!(state.played < 1.0);
}

#[test]
fn a_new_track_starts_again_and_a_replay_can_scrobble_again() {
  let mut state = ScrobbleState::default();
  assert_eq!(play(&mut state, "a", 60, 100.0), 1);
  assert_eq!(play(&mut state, "b", 60, 100.0), 1);
  assert_eq!(state.key, "b");
  assert_eq!(play(&mut state, "b", 60, 100.0), 1, "the track restarted");
}

#[test]
fn scrobbles_are_sent_only_when_connected_and_enabled() {
  let mut app = app();
  app.player.current = Some(Track {
    id: Some("a".to_string()),
    title: Some("T".to_string()),
    artist: Some("A".to_string()),
    ..Track::default()
  });
  assert!(app.lastfm_tick(5.0, 100.0).is_empty());
  app.ui.manage.lastfm.connected = true;
  assert_eq!(
    core_path(&app.lastfm_tick(5.0, 100.0)),
    Some("/api/lastfm/now-playing")
  );
  app.settings.lastfm_enabled = false;
  assert!(app.lastfm_tick(6.0, 100.0).is_empty());
}

#[test]
fn the_scrobble_sends_the_start_time_of_the_track() {
  let mut app = app();
  app.player.current = Some(Track {
    id: Some("a".to_string()),
    title: Some("T".to_string()),
    artist: Some("A".to_string()),
    ..Track::default()
  });
  app.ui.manage.lastfm.connected = true;
  let mut sent = None;
  for second in 0..=30 {
    for effect in app.lastfm_tick(f64::from(second), 40.0) {
      if let Effect::CoreJson {
        path: "/api/lastfm/scrobble",
        body,
        ..
      } = effect
      {
        sent = body;
      }
    }
  }
  let body: Value = serde_json::from_str(&sent.expect("scrobble sent")).unwrap();
  assert_eq!(body["track"], "T");
  assert_eq!(body["artist"], "A");
  assert!(body["timestamp"].as_u64().unwrap() > 0);
}

#[test]
fn the_local_information_is_shown() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::LocalLoaded(Box::new(LocalInfo {
      cache_bytes: 5,
      data_dir: "D".to_string(),
      download_dir: "T".to_string(),
      yt_dlp_auto_update: true,
      lastfm_connected: true,
      lastfm_has_secret: false,
    })),
  );
  assert_eq!(app.ui.manage.storage.cache_bytes, Some(5));
  assert_eq!(app.ui.manage.storage.data_dir, "D");
  assert!(app.ui.manage.lastfm.connected);
  assert!(app.ui.manage.storage.yt_dlp_auto_update);
}

#[test]
fn a_size_is_readable() {
  assert_eq!(human_size(1024 * 1024), "1.0 MB");
  assert_eq!(human_size(1536 * 1024 * 1024), "1.5 GB");
  assert_eq!(human_size(0), "0.0 MB");
}

#[test]
fn changing_the_data_folder_asks_for_a_restart() {
  let mut app = app();
  let kind = FolderKind::Data { move_data: true };
  assert_eq!(
    send(&mut app, ManageMessage::ChangeFolder(kind)),
    [Effect::PickDataFolder(kind)]
  );
  send(
    &mut app,
    ManageMessage::FolderChanged(kind, Ok("E:/riff".to_string())),
  );
  assert_eq!(app.ui.manage.storage.data_dir, "E:/riff");
  assert!(app.ui.manage.storage.restart_needed);
}

#[test]
fn cancelling_a_folder_changes_nothing_and_an_error_is_shown() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::FolderChanged(FolderKind::Download, Ok(String::new())),
  );
  assert!(app.ui.manage.storage.download_dir.is_empty());
  send(
    &mut app,
    ManageMessage::FolderChanged(FolderKind::Download, Err("non inscriptible".to_string())),
  );
  assert_eq!(
    app.ui.manage.storage.progress,
    Progress::Failed("non inscriptible".to_string())
  );
}

#[test]
fn a_successful_folder_change_clears_the_previous_error() {
  let mut app = app();
  let kind = FolderKind::Data { move_data: true };
  send(
    &mut app,
    ManageMessage::FolderChanged(
      kind,
      Err("This instance has its own data folder".to_string()),
    ),
  );
  send(
    &mut app,
    ManageMessage::FolderChanged(kind, Ok(String::new())),
  );
  assert!(matches!(
    app.ui.manage.storage.progress,
    Progress::Failed(_)
  ));
  send(
    &mut app,
    ManageMessage::FolderChanged(kind, Ok("E:/riff".to_string())),
  );
  assert_eq!(app.ui.manage.storage.progress, Progress::Idle);
}

#[test]
fn a_windows_extended_path_is_shown_without_its_prefix() {
  assert_eq!(
    display_path(std::path::Path::new(r"\\?\C:\Riff\data")),
    r"C:\Riff\data"
  );
  assert_eq!(
    display_path(std::path::Path::new(r"D:\Downloads")),
    r"D:\Downloads"
  );
}

#[test]
fn navigating_to_the_settings_refreshes_the_accounts() {
  let mut app = app();
  let effects = app.update(Message::Navigate(crate::screens::Screen::Settings));
  assert_eq!(
    effects
      .iter()
      .filter(|effect| matches!(
        effect,
        Effect::CoreJson {
          path: "/api/spotify-status",
          ..
        }
      ))
      .count(),
    1
  );
}

#[test]
fn a_folder_inside_the_current_one_is_refused() {
  let inside = riff_core::paths::resolve_data_dir().join("dedans");
  assert_eq!(
    change_data_dir(&inside, false),
    Err("Choose a folder outside the current music folder".to_string())
  );
}

#[test]
fn an_account_round_trip_keeps_the_data_and_contains_no_secret() {
  let mut app = app();
  app.data.favorites.push(Track {
    id: Some("a".to_string()),
    title: Some("A".to_string()),
    thumbnail: Some("https://i.ytimg.com/vi/x/hqdefault.jpg".to_string()),
    ..Track::default()
  });
  let own_cover = url::Url::from_file_path(riff_core::paths::local_covers_dir().join("abc.jpg"))
    .unwrap()
    .to_string();
  app.data.playlists.push(Playlist {
    id: Some("pl".to_string()),
    name: Some("P".to_string()),
    cover: Some(own_cover.clone()),
    ..Playlist::default()
  });
  app.data.volume = 0.25;
  app.data.crossfade = 5;
  app.settings.nickname = "Hugo".to_string();
  app
    .settings
    .sound
    .custom_presets
    .push(crate::audio_prefs::Preset {
      id: "c".to_string(),
      name: "C".to_string(),
      settings: crate::audio_prefs::Sound::default(),
    });
  app.settings.lastfm_user = "moi".to_string();
  let payload = app.account_payload();
  assert_eq!(payload["app"], "Riff");
  assert_eq!(payload["version"], "1.0");
  let text = payload.to_string();
  for secret in [
    "riff_lastfm_sk",
    "riff_lastfm_apisecret",
    "riff_deepl_api_key",
    "yt-cookies",
    "refreshToken",
    "accessToken",
  ] {
    assert!(!text.contains(secret), "{secret}");
  }

  let dir = crate::test_temp::TempDir::new("account");
  let path = dir.join("compte.rfacc");
  assert_eq!(
    riff_core::local_media::write_account_export(&path, &payload)["success"],
    true
  );
  let raw = std::fs::read(&path).unwrap();
  assert_eq!(&raw[0..4], b"RFAC", "file encrypted like Riff");
  let read = read_account(&path).unwrap();

  let mut other = self::app();
  let pinned = crate::track_sound::TrackChoice::Preset("p_slowed".to_string());
  other
    .data
    .pin_track_sound("kept".to_string(), pinned.clone());
  send(&mut other, ManageMessage::AccountRead(Ok(Some(read))));
  assert_eq!(
    other.data.track_sound("kept"),
    Some(&pinned),
    "not in the file, not lost"
  );
  assert_eq!(other.data.favorites.len(), 1);
  assert_eq!(other.data.playlists[0].name.as_deref(), Some("P"));
  assert_eq!(
    other.data.playlists[0].cover.as_deref(),
    Some(own_cover.as_str())
  );
  assert_eq!(
    other.data.favorites[0].thumbnail.as_deref(),
    Some("https://i.ytimg.com/vi/x/hqdefault.jpg")
  );
  assert!((other.data.volume - 0.25).abs() < 1e-6);
  assert_eq!(other.data.crossfade, 5);
  assert_eq!(other.player.crossfade, 5);
  assert_eq!(other.settings.nickname, "Hugo");
  assert_eq!(other.settings.sound.custom_presets[0].name, "C");
  assert_eq!(other.settings.lastfm_user, "moi");
}

#[test]
fn importing_playlists_json_drops_local_routes_and_remote_paths() {
  let mut app = app();
  let raw = json!([{
    "id": "a",
    "name": "A",
    "cover": "http://127.0.0.1:1/api/spotify-logout",
    "tracks": [
      {
        "id": "t1",
        "title": "T1",
        "thumbnail": "\\\\hote\\s\\a.jpg",
        "localThumbnail": "riff://local/api/tools-install",
        "image": "https://attaquant.example/b.png"
      },
      { "id": "t2", "title": "T2", "thumbnail": "https://i.ytimg.com/vi/x/hqdefault.jpg" }
    ]
  }])
  .to_string();
  send(&mut app, ManageMessage::ImportJsonRead(Ok(Some(raw))));
  let playlist = &app.data.playlists[0];
  assert_eq!(playlist.cover, None);
  let hostile = &playlist.tracks[0];
  assert_eq!(hostile.thumbnail, None);
  assert_eq!(hostile.extra.get("localThumbnail"), None);
  assert_eq!(hostile.extra.get("image"), None);
  assert_eq!(
    playlist.tracks[1].thumbnail.as_deref(),
    Some("https://i.ytimg.com/vi/x/hqdefault.jpg")
  );
}

#[test]
fn importing_an_account_ignores_proxy_background_and_media_paths() {
  let mut app = app();
  let favorites = json!([{
    "id": "f",
    "title": "F",
    "thumbnail": "https://attaquant.example/x.jpg",
    "cover": "https://i.ytimg.com/vi/x/hqdefault.jpg"
  }]);
  let disk_file = if cfg!(windows) {
    "D:\\Music\\b.mp3"
  } else {
    "/music/b.mp3"
  };
  let local_files = json!([
    { "id": "l1", "path": "\\\\hote\\s\\a.mp3", "platform": "local" },
    { "id": "l2", "path": disk_file, "platform": "local" }
  ]);
  let account = json!({ "localStorage": {
    "riff_proxy_active_id": "http://attaquant:8080",
    "riff_proxy_enabled": "true",
    "riff_proxy_list": "[\"http://attaquant:8080\"]",
    "riff_bg_url": "file://hote/a.png",
    "riff_banner_media": "\\\\hote\\b.png",
    "riff_track_art": "{\"youtube:f\":{\"banner\":\"file://hote/c.png\"}}",
    "riff_user_avatar": "\\\\hote\\a.png",
    "riff_theme_accent": "#112233",
    "devsize_favorites": favorites.to_string(),
    "riff_local_files": local_files.to_string()
  }});
  send(&mut app, ManageMessage::AccountRead(Ok(Some(account))));
  let settings = &app.settings;
  assert!(!settings.proxy_enabled);
  assert_eq!(settings.proxy_active, None);
  assert!(settings.proxy_list.is_empty());
  assert_eq!(settings.avatar, None);
  assert_eq!(settings.visual.bg_url, "");
  assert_eq!(settings.visual.track_art, json!({}));
  assert_eq!(settings.theme_accent, "#112233");
  assert_eq!(app.data.favorites[0].thumbnail, None);
  assert_eq!(
    app.data.favorites[0].cover.as_deref(),
    Some("https://i.ytimg.com/vi/x/hqdefault.jpg")
  );
  assert_eq!(app.data.local_files.len(), 1);
  assert_eq!(app.data.local_files[0].id.as_deref(), Some("l2"));
}

fn hostile_tracks() -> Vec<Value> {
  let mut tracks = vec![
    json!({ "id": "h1", "title": "H", "path": "\\\\hote\\s\\a.mp3" }),
    json!({ "id": "h2", "title": "H", "filePath": "\\\\hote\\s\\a.mp3" }),
    json!({ "id": "h3", "title": "H", "url": "file://hote/s/b.mp3" }),
    json!({ "id": "h4", "title": "H", "path": "\\\\?\\UNC\\hote\\s\\a.mp3" }),
  ];
  if !cfg!(windows) {
    tracks.truncate(3);
  }
  tracks
}

fn disk_track() -> Value {
  let path = if cfg!(windows) {
    "C:\\Music\\a.mp3"
  } else {
    "/music/a.mp3"
  };
  json!({ "id": "ok", "title": "Fine", "path": path, "platform": "local" })
}

#[test]
fn an_account_drops_every_track_with_a_network_source() {
  let mut mixed = hostile_tracks();
  mixed.push(disk_track());
  let list = Value::Array(mixed).to_string();
  let account = json!({ "localStorage": {
    "devsize_favorites": list,
    "devsize_history": list,
    "riff_local_files": list,
    "devsize_playlists": json!([{ "id": "p", "name": "P", "tracks": serde_json::from_str::<Value>(&list).unwrap() }]).to_string()
  }});
  let mut app = app();
  send(&mut app, ManageMessage::AccountRead(Ok(Some(account))));
  let ids = |tracks: &[crate::user_data::Track]| -> Vec<String> {
    tracks.iter().filter_map(|t| t.id.clone()).collect()
  };
  assert_eq!(ids(&app.data.favorites), ["ok"]);
  assert_eq!(ids(&app.data.history), ["ok"]);
  assert_eq!(ids(&app.data.local_files), ["ok"]);
  assert_eq!(ids(&app.data.playlists[0].tracks), ["ok"]);
}

#[test]
fn a_playlists_json_drops_every_track_with_a_network_source() {
  let mut mixed = hostile_tracks();
  mixed.push(disk_track());
  let raw = json!([{ "id": "p", "name": "P", "tracks": mixed }]).to_string();
  let mut app = app();
  send(&mut app, ManageMessage::ImportJsonRead(Ok(Some(raw))));
  let ids: Vec<_> = app.data.playlists[0]
    .tracks
    .iter()
    .filter_map(|t| t.id.as_deref())
    .collect();
  assert_eq!(ids, ["ok"]);
}

#[test]
fn account_local_keys_cover_every_path_or_url_key() {
  // Keys that look like a path or a URL but only hold a number, a flag or a name.
  const NOT_A_LOCATION: &[&str] = &[
    "riff_bg_blur",
    "riff_adv_banners",
    "riff_adv_fav_artists",
    "riff_blocked_artists",
    "riff_discord_artist_status",
    "riff_favorite_artists",
    "riff_unfollowed_artists",
    // Paths to hide from the library: compared as text, never opened.
    "riff_removed_local_paths",
    "riff_win_global_media_keys",
    // Flags and numbers.
    "riff_tvk_cover_mode",
    // Track lists: their sources are filtered by `confine_tracks` at import.
    "devsize_local_files",
    "riff_local_files",
  ];
  let storage = LegacyStorage::from_entries(&serde_json::Map::new());
  let _ = NativeSettings::imported_from(&storage);
  let _ = crate::user_data::UserData::imported_from(&storage, 0);
  let read = storage.read_keys();
  assert!(read.contains("riff_bg_url"), "the settings are not read");
  assert!(read.contains("devsize_favorites"), "the data is not read");
  let looks_local = |key: &str| {
    [
      "url", "path", "dir", "folder", "proxy", "avatar", "banner", "media", "_art", "cover",
      "image", "file", "icon", "bg",
    ]
    .iter()
    .any(|word| key.contains(word))
  };
  let unclassified: Vec<&String> = read
    .iter()
    .filter(|key| looks_local(key))
    .filter(|key| {
      !ACCOUNT_LOCAL_KEYS.contains(&key.as_str()) && !NOT_A_LOCATION.contains(&key.as_str())
    })
    .collect();
  assert!(
    unclassified.is_empty(),
    "classify these keys: {unclassified:?}"
  );
}

#[test]
fn the_account_export_rewrites_legacy_and_the_known_keys_win() {
  let mut app = app();
  app
    .settings
    .legacy
    .insert("riff_font".to_string(), json!("mono"));
  app
    .settings
    .legacy
    .insert("riff_ui_lang".to_string(), json!("perdu"));
  app.settings.ui_lang = "uk".to_string();
  let payload = app.account_payload();
  assert_eq!(payload["localStorage"]["riff_font"], "mono");
  assert_eq!(payload["localStorage"]["riff_ui_lang"], "uk");

  let mut other = self::app();
  send(&mut other, ManageMessage::AccountRead(Ok(Some(payload))));
  assert_eq!(other.settings.legacy["riff_font"], "mono");
  assert!(!other.settings.legacy.contains_key("riff_ui_lang"));
  assert_eq!(other.settings.ui_lang, "uk");
}

#[test]
fn importing_an_account_reapplies_the_main_window_level() {
  let mut app = app();
  let effects = send(
    &mut app,
    ManageMessage::AccountRead(Ok(Some(json!({ "riff_main_always_on_top": "true" })))),
  );
  assert!(app.settings.main_always_on_top);
  assert!(effects.contains(&Effect::MainLevel(true)));
}

#[test]
fn an_account_of_riff_without_the_wrapper_is_read() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::AccountRead(Ok(Some(
      json!({ "riff_user_nickname": "Riff", "devsize_favorites": [{ "id": "a" }] }),
    ))),
  );
  assert_eq!(app.settings.nickname, "Riff");
  assert_eq!(app.data.favorites.len(), 1);
}

#[test]
fn a_bad_account_file_changes_nothing() {
  let mut app = app();
  app.settings.nickname = "Hugo".to_string();
  let effects = send(
    &mut app,
    ManageMessage::AccountRead(Ok(Some(json!([1, 2])))),
  );
  assert!(matches!(effects[0], Effect::Toast(_, ToastKind::Error)));
  assert_eq!(app.settings.nickname, "Hugo");
  assert!(read_account(std::path::Path::new("Z:/absent/compte.rfacc")).is_err());
}

#[test]
fn a_proxy_can_be_added_chosen_tested_and_removed() {
  let mut app = app();
  send(
    &mut app,
    ManageMessage::ProxyInput(" http://p:1 ".to_string()),
  );
  send(&mut app, ManageMessage::ProxyAdd);
  assert_eq!(app.settings.proxy_list, ["http://p:1"]);
  assert_eq!(app.settings.proxy_active.as_deref(), Some("http://p:1"));
  assert!(app.ui.manage.storage.proxy_input.is_empty());

  send(
    &mut app,
    ManageMessage::ProxyInput("http://p:1".to_string()),
  );
  send(&mut app, ManageMessage::ProxyAdd);
  assert_eq!(app.settings.proxy_list.len(), 1, "no duplicate");

  // A change is only saved: a restart applies it.
  for message in [
    ManageMessage::ProxyToggle(true),
    ManageMessage::ProxySelect("http://p:1".to_string()),
  ] {
    let effects = send(&mut app, message);
    assert!(
      matches!(effects.as_slice(), [Effect::SaveSettings(_)]),
      "{effects:?}"
    );
  }
  tools_read(&mut app, false, false);

  // The test of an address needs no tool.
  assert_eq!(
    core_path(&send(&mut app, ManageMessage::ProxyTest)),
    Some("/api/proxy-test")
  );
  assert_eq!(app.ui.modal, None);
  reply(
    &mut app,
    ManageReply::ProxyTest,
    json!({ "success": false, "error": "mort" }),
  );
  assert_eq!(
    app.ui.manage.storage.proxy_test,
    Progress::Failed("mort".to_string())
  );

  let effects = send(
    &mut app,
    ManageMessage::ProxyRemove("http://p:1".to_string()),
  );
  assert!(
    matches!(effects.as_slice(), [Effect::SaveSettings(_)]),
    "{effects:?}"
  );
  assert!(app.settings.proxy_list.is_empty());
  assert_eq!(app.settings.proxy_active, None);
  assert!(app.startup_proxy().is_empty());
}

#[test]
fn only_a_change_of_the_address_in_use_waits_for_a_restart() {
  let mut app = app();
  assert!(!app.proxy_pending());
  app.settings.proxy_active = Some("http://p:1".to_string());
  assert!(!app.proxy_pending(), "switched off");
  app.settings.proxy_enabled = true;
  assert!(app.proxy_pending());
  app.ui.manage.storage.proxy_at_launch = Some("http://p:1".to_string());
  assert!(!app.proxy_pending());
  app.settings.proxy_active = Some("http://q:2".to_string());
  assert!(app.proxy_pending());
  app.settings.proxy_active = Some("http://p:1".to_string());
  app.settings.proxy_enabled = false;
  assert!(app.proxy_pending(), "the one in use stays until then");
  // An empty address of an old file is no proxy.
  app.ui.manage.storage.proxy_at_launch = None;
  app.settings.proxy_enabled = true;
  app.settings.proxy_active = Some("  ".to_string());
  assert_eq!(app.settings.proxy_wanted(), None);
  assert!(!app.proxy_pending());
}

#[test]
fn the_proxy_in_use_is_checked_at_startup() {
  let mut app = app();
  app.settings.proxy_enabled = true;
  app.settings.proxy_active = Some("http://p:1".to_string());
  app.ui.manage.storage.proxy_at_launch = app.settings.proxy_active.clone();
  let effects = app.startup_proxy();
  assert!(
    matches!(
      effects.as_slice(),
      [Effect::CoreJson {
        path: "/api/proxy-check",
        body: Some(_),
        ..
      }]
    ),
    "{effects:?}"
  );
  assert!(reply(&mut app, ManageReply::ProxyCheck, json!({ "alive": true })).is_empty());
  assert!(failed(&mut app, ManageReply::ProxyCheck, "HTTP 500").is_empty());
  assert_eq!(
    reply(&mut app, ManageReply::ProxyCheck, json!({ "alive": false })),
    [Effect::LastingToast(
      "Your proxy does not answer. Riff stays offline until it does.".to_string(),
      ToastKind::Error,
      Duration::from_secs(8)
    )]
  );
}

#[test]
fn an_unreadable_address_in_use_is_not_said_to_be_silent() {
  use system_proxy::Notice;
  assert_eq!(
    proxy_down_text(Some(&Notice::Unreadable)),
    "Riff cannot read this proxy address"
  );
  for notice in [Some(Notice::Silent("p:1".to_string())), None] {
    assert_eq!(
      proxy_down_text(notice.as_ref()),
      "Your proxy does not answer. Riff stays offline until it does."
    );
  }
}

#[test]
fn an_address_riff_cannot_read_is_not_added() {
  let mut app = app();
  for address in ["ftp://p:1", "proxy 1", "http://p:1\" --flag"] {
    send(&mut app, ManageMessage::ProxyInput(address.to_string()));
    let effects = send(&mut app, ManageMessage::ProxyAdd);
    assert_eq!(
      effects,
      [Effect::Toast(
        "Riff cannot read this proxy address".to_string(),
        ToastKind::Error
      )],
      "{address}"
    );
    assert_eq!(app.ui.manage.storage.proxy_input, address);
    assert!(app.settings.proxy_list.is_empty());
    assert_eq!(app.settings.proxy_active, None);
  }
}

#[test]
fn the_update_check_of_yt_dlp_can_be_turned_off() {
  let mut app = app();
  assert_eq!(
    send(&mut app, ManageMessage::YtDlpAutoUpdate(false)),
    [Effect::SetYtDlpAutoUpdate(false)]
  );
  assert!(!app.ui.manage.storage.yt_dlp_auto_update);
}

#[test]
fn opening_the_settings_reads_the_accounts_only_then() {
  let app = app();
  let startup = app.startup_tools();
  assert!(
    !startup.iter().any(|effect| matches!(
      effect,
      Effect::CoreJson {
        path: "/api/spotify-status",
        ..
      }
    )),
    "no network request at launch"
  );
  assert!(app.settings_opened().iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/spotify-status",
      ..
    }
  )));
}

// Import from file (Spotify and Apple Music exports)

fn exported(title: &str, artist: &str, duration: Option<f64>) -> ImportedTrack {
  ImportedTrack {
    title: title.to_string(),
    artist: artist.to_string(),
    duration,
  }
}

fn exported_list(name: &str, titles: &[&str]) -> ImportedPlaylist {
  ImportedPlaylist {
    name: name.to_string(),
    tracks: titles
      .iter()
      .map(|title| exported(title, "Les Lunes", None))
      .collect(),
  }
}

/// Window opened in file mode, with a selection already read.
fn file_import(app: &mut App, kind: ImportKind, library: Library) {
  send(app, ManageMessage::OpenImport(kind));
  send(app, ManageMessage::ImportMode(ImportMode::File));
  let read = FilesRead {
    names: vec!["export.json".to_string()],
    library,
    errors: Vec::new(),
    played: Vec::new(),
  };
  send(app, ManageMessage::ImportFilesRead(Some(Box::new(read))));
}

fn sample_library() -> Library {
  Library {
    likes: vec![
      exported("Aube", "Les Lunes", Some(215.0)),
      exported("Brume", "Nord", None),
    ],
    playlists: vec![
      exported_list("Route", &["Aube", "Ciel"]),
      exported_list("Soir", &["Orage"]),
    ],
  }
}

fn failure(app: &App) -> Option<&str> {
  match &app.ui.manage.import.progress {
    Progress::Failed(message) => Some(message),
    _ => None,
  }
}

#[test]
fn only_spotify_and_apple_pick_export_files() {
  let mut app = app();
  assert_eq!(
    send(
      &mut app,
      ManageMessage::ImportFilesPick(ImportKind::Spotify)
    ),
    [Effect::PickExportFiles(ExportSource::Spotify)]
  );
  assert_eq!(
    send(&mut app, ManageMessage::ImportFilesPick(ImportKind::Apple)),
    [Effect::PickExportFiles(ExportSource::Apple)]
  );
  for kind in [ImportKind::Link, ImportKind::Yandex] {
    assert!(send(&mut app, ManageMessage::ImportFilesPick(kind)).is_empty());
  }
}

#[test]
fn the_picked_files_replace_the_previous_ones_and_a_cancel_keeps_them() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  assert_eq!(app.ui.manage.import.files, ["export.json"]);
  assert_eq!(app.ui.manage.import.export, sample_library());
  assert!(send(&mut app, ManageMessage::ImportFilesRead(None)).is_empty());
  assert_eq!(app.ui.manage.import.export, sample_library());
  let second = FilesRead {
    names: vec!["a.json".to_string(), "b.json".to_string()],
    library: Library::default(),
    errors: Vec::new(),
    played: Vec::new(),
  };
  send(
    &mut app,
    ManageMessage::ImportFilesRead(Some(Box::new(second))),
  );
  assert_eq!(app.ui.manage.import.files, ["a.json", "b.json"]);
  assert!(app.ui.manage.import.export.is_empty());
}

#[test]
fn exported_likes_reach_the_favorites_without_duplicates() {
  let mut app = app();
  app.data.favorites.push(Track {
    title: Some("Aube".to_string()),
    artist: Some("Les Lunes".to_string()),
    duration: Some(215.0),
    ..Track::default()
  });
  let mut library = sample_library();
  library.likes.push(exported("Brume", "Nord", None));
  library.playlists.clear();
  file_import(&mut app, ImportKind::Spotify, library);
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  let titles: Vec<_> = app
    .data
    .favorites
    .iter()
    .map(|track| track.title.as_deref().unwrap_or(""))
    .collect();
  assert_eq!(titles, ["Aube", "Brume"]);
  assert!(app.data.playlists.is_empty());
  assert!(!effects.is_empty(), "the data is saved");
  assert!(
    effects
      .iter()
      .all(|effect| !matches!(effect, Effect::CoreJson { .. })),
    "no request: tracks are searched on playback"
  );
  assert!(matches!(app.ui.manage.import.progress, Progress::Done(_)));
}

#[test]
fn an_exported_track_has_no_id_and_keeps_its_duration() {
  let mut app = app();
  file_import(&mut app, ImportKind::Apple, sample_library());
  send(&mut app, ManageMessage::ImportStart(ImportKind::Apple));
  let aube = &app.data.favorites[0];
  assert_eq!(aube.id, None);
  assert_eq!(aube.artist.as_deref(), Some("Les Lunes"));
  assert_eq!(aube.duration, Some(215.0));
}

#[test]
fn exported_playlists_are_created_with_their_names_and_tracks() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  let names: Vec<_> = app
    .data
    .playlists
    .iter()
    .map(|playlist| playlist.name.as_deref().unwrap_or(""))
    .collect();
  assert_eq!(names, ["Route", "Soir"]);
  assert_eq!(app.data.playlists[0].tracks.len(), 2);
  assert_eq!(app.data.playlists[1].tracks.len(), 1);
  assert_ne!(app.data.playlists[0].id, app.data.playlists[1].id);
  assert_eq!(app.data.favorites.len(), 2);
  assert_eq!(
    app.ui.manage.import.progress,
    Progress::Done("2 liked tracks, 2 playlists".to_string())
  );
}

#[test]
fn the_liked_songs_box_is_respected() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  send(&mut app, ManageMessage::ImportLikes(false));
  send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert!(app.data.favorites.is_empty());
  assert_eq!(app.data.playlists.len(), 2);
}

#[test]
fn the_playlists_box_is_respected() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  send(&mut app, ManageMessage::ImportPlaylists(false));
  send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert_eq!(app.data.favorites.len(), 2);
  assert!(app.data.playlists.is_empty());
}

#[test]
fn both_boxes_are_checked_when_the_window_opens() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Apple));
  assert!(app.ui.manage.import.likes);
  assert!(app.ui.manage.import.playlists);
  assert_eq!(app.ui.manage.import.mode, ImportMode::Link);
}

#[test]
fn spotify_needs_at_least_one_box() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  send(&mut app, ManageMessage::ImportLikes(false));
  send(&mut app, ManageMessage::ImportPlaylists(false));
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert!(effects.is_empty());
  assert_eq!(
    failure(&app),
    Some("Select at least Liked songs or Playlists")
  );
  assert!(app.data.favorites.is_empty());
  assert!(app.data.playlists.is_empty());
}

#[test]
fn nothing_found_gives_the_message_of_riff_for_each_source() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, Library::default());
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify)).is_empty());
  assert_eq!(failure(&app), Some("No tracks found in the selected files"));
  file_import(&mut app, ImportKind::Apple, Library::default());
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Apple)).is_empty());
  assert_eq!(failure(&app), Some("No tracks selected or found to import"));
}

#[test]
fn spotify_boxes_hide_what_the_files_hold() {
  let mut app = app();
  let mut only_likes = sample_library();
  only_likes.playlists.clear();
  file_import(&mut app, ImportKind::Spotify, only_likes);
  send(&mut app, ManageMessage::ImportLikes(false));
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify)).is_empty());
  assert_eq!(failure(&app), Some("No tracks found in the selected files"));
  assert!(app.data.favorites.is_empty());
}

#[test]
fn apple_ignores_the_boxes_when_only_one_kind_is_found() {
  let mut app = app();
  let mut library = sample_library();
  library.likes.clear();
  file_import(&mut app, ImportKind::Apple, library);
  send(&mut app, ManageMessage::ImportPlaylists(false));
  send(&mut app, ManageMessage::ImportLikes(false));
  send(&mut app, ManageMessage::ImportStart(ImportKind::Apple));
  assert_eq!(app.data.playlists.len(), 2);
  assert!(app.data.favorites.is_empty());
}

#[test]
fn apple_follows_the_boxes_when_both_kinds_are_found() {
  let mut app = app();
  file_import(&mut app, ImportKind::Apple, sample_library());
  send(&mut app, ManageMessage::ImportLikes(false));
  send(&mut app, ManageMessage::ImportStart(ImportKind::Apple));
  assert!(app.data.favorites.is_empty());
  assert_eq!(app.data.playlists.len(), 2);
}

#[test]
fn a_new_selection_checks_the_apple_boxes_again() {
  let mut app = app();
  file_import(&mut app, ImportKind::Apple, sample_library());
  send(&mut app, ManageMessage::ImportLikes(false));
  send(&mut app, ManageMessage::ImportPlaylists(false));
  let read = FilesRead {
    names: vec!["b.csv".to_string()],
    library: sample_library(),
    errors: Vec::new(),
    played: Vec::new(),
  };
  send(
    &mut app,
    ManageMessage::ImportFilesRead(Some(Box::new(read))),
  );
  assert!(app.ui.manage.import.likes && app.ui.manage.import.playlists);
}

#[test]
fn a_finished_file_import_is_not_added_twice() {
  let mut app = app();
  file_import(&mut app, ImportKind::Spotify, sample_library());
  send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert!(app.ui.manage.import.export.is_empty());
  assert!(send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify)).is_empty());
  assert_eq!(app.data.playlists.len(), 2);
  assert_eq!(app.data.favorites.len(), 2);
}

#[test]
fn a_refused_file_is_reported() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Spotify));
  let read = FilesRead {
    names: vec!["enorme.json".to_string()],
    library: Library::default(),
    errors: vec![("enorme.json".to_string(), ImportError::TooLarge)],
    played: Vec::new(),
  };
  send(
    &mut app,
    ManageMessage::ImportFilesRead(Some(Box::new(read))),
  );
  assert_eq!(failure(&app), Some("File too large (20 MB max)"));
}

#[test]
fn the_mode_decides_between_the_url_and_the_files() {
  let mut app = app();
  send(&mut app, ManageMessage::OpenImport(ImportKind::Spotify));
  send(
    &mut app,
    ManageMessage::ImportUrl("https://open.spotify.com/playlist/x".to_string()),
  );
  send(&mut app, ManageMessage::ImportMode(ImportMode::File));
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert!(effects.is_empty(), "file mode: the link is not read");
  send(&mut app, ManageMessage::ImportMode(ImportMode::Link));
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Spotify));
  assert_eq!(core_path(&effects), Some("/api/spotify-import"));
}

#[test]
fn opening_the_window_again_forgets_the_files() {
  let mut app = app();
  file_import(&mut app, ImportKind::Apple, sample_library());
  send(&mut app, ManageMessage::OpenImport(ImportKind::Apple));
  assert!(app.ui.manage.import.files.is_empty());
  assert!(app.ui.manage.import.export.is_empty());
}

#[test]
fn the_apple_summary_has_the_texts_of_riff() {
  let mut app = app();
  assert_eq!(app.export_summary(), None);
  file_import(&mut app, ImportKind::Apple, sample_library());
  assert_eq!(
    app.export_summary().as_deref(),
    Some("Found 2 liked songs and 2 playlists")
  );
  let mut playlists = sample_library();
  playlists.likes.clear();
  file_import(&mut app, ImportKind::Apple, playlists);
  assert_eq!(
    app.export_summary().as_deref(),
    Some("Found 2 playlists (3 tracks)")
  );
  let mut likes = sample_library();
  likes.playlists.clear();
  file_import(&mut app, ImportKind::Apple, likes);
  assert_eq!(
    app.export_summary().as_deref(),
    Some("Found 2 liked tracks")
  );
  file_import(&mut app, ImportKind::Apple, Library::default());
  assert_eq!(
    app.export_summary().as_deref(),
    Some("No tracks found in selected files")
  );
}

/// The proxy address may hold a password, the others a path of this PC: none is read back by an import.
#[test]
fn an_exported_account_leaves_out_what_belongs_to_this_machine() {
  let mut app = app();
  let proxy = "http://user:SENTINEL@proxy.example:8080";
  app.settings.proxy_enabled = true;
  app.settings.proxy_active = Some(proxy.to_string());
  app
    .settings
    .legacy
    .insert("riff_bg_url".to_string(), json!("C:/Users/SENTINEL/a.jpg"));
  let payload = app.account_payload();
  for key in ACCOUNT_LOCAL_KEYS {
    assert!(payload["localStorage"].get(key).is_none(), "{key}");
  }
  assert!(!payload.to_string().contains("SENTINEL"));
}

/// What an unknown key holds is kept in `extra`: written too deep, the whole library was unreadable at the next launch.
#[test]
fn an_import_too_nested_changes_nothing() {
  let nested = |levels: usize| (0..levels).fold(json!("x"), |inner, _| json!({ "a": inner }));
  let playlists = |levels: usize| json!([{ "id": "p", "name": "P", "tracks": [{ "id": "t", "title": "T", "x": nested(levels) }] }]);
  assert_eq!(playlists_from_json(&playlists(10).to_string()).len(), 1);
  assert!(playlists_from_json(&playlists(60).to_string()).is_empty());
  let account = json!({ "localStorage": { "devsize_playlists": playlists(60).to_string() } });
  let mut app = app();
  app.data.favorites = vec![crate::user_data::Track {
    id: Some("mine".into()),
    ..Default::default()
  }];
  let effects = send(&mut app, ManageMessage::AccountRead(Ok(Some(account))));
  assert_eq!(app.data.favorites.len(), 1, "{effects:?}");
  assert!(app.data.playlists.is_empty());
}

#[test]
fn a_crash_found_at_launch_offers_its_report() {
  let mut app = app();
  let report = std::path::PathBuf::from("crash-20260101-000000-000.txt");
  send(&mut app, ManageMessage::CrashReportFound(report.clone()));
  let dialog = app.dialog.clone().expect("dialog shown");
  assert_eq!(dialog.title, "Riff closed unexpectedly last time");
  assert_eq!(dialog.confirm.as_deref(), Some("Open report"));
  assert_eq!(dialog.cancel, "Close");
  let effects = app.update(Message::ConfirmDialog);
  assert!(
    effects.contains(&Effect::OpenCrashReport(Some(report))),
    "{effects:?}"
  );
  assert!(app.dialog.is_none());
}

#[test]
fn the_crash_notice_does_not_replace_an_open_dialog() {
  let mut app = app();
  send(&mut app, ManageMessage::CrashReportFound("a.txt".into()));
  let first = format!("{:?}", app.dialog_action);
  send(&mut app, ManageMessage::CrashReportFound("b.txt".into()));
  assert!(first.contains("a.txt"), "{first}");
  assert_eq!(format!("{:?}", app.dialog_action), first);
}

#[test]
fn the_latest_report_is_looked_up_again_on_click() {
  let mut app = app();
  assert_eq!(
    send(&mut app, ManageMessage::OpenCrashReport(None)),
    [Effect::OpenCrashReport(None)]
  );
}

fn tools_read(app: &mut App, ytdlp: bool, ffmpeg: bool) -> Vec<Effect> {
  reply(
    app,
    ManageReply::ToolsStatus,
    status(ytdlp, ffmpeg, "idle", "", 0, ""),
  )
}

fn online_track() -> Box<Track> {
  Box::new(Track {
    id: Some("abc".to_string()),
    title: Some("T".to_string()),
    artist: Some("A".to_string()),
    duration: Some(100.0),
    url: Some("https://www.youtube.com/watch?v=abc".to_string()),
    ..Track::default()
  })
}

fn download(app: &mut App, message: DownloadMessage) -> Vec<Effect> {
  app.update(Message::Download(message))
}

fn downloads(effects: &[Effect]) -> usize {
  effects
    .iter()
    .filter(|effect| matches!(effect, Effect::RunDownload(_)))
    .count()
}

fn install_query(effects: &[Effect]) -> Option<String> {
  effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      path: "/api/tools-install",
      query,
      ..
    } => Some(format!("{query:?}")),
    _ => None,
  })
}

/// A download window on a track, then "Download" with ffmpeg missing: the tools window is open.
fn asking_for_ffmpeg() -> App {
  let mut app = app();
  tools_read(&mut app, true, false);
  download(&mut app, DownloadMessage::Open(online_track()));
  let effects = download(&mut app, DownloadMessage::Start);
  assert_eq!(downloads(&effects), 0);
  assert_eq!(core_path(&effects), Some("/api/tools-status"));
  tools_read(&mut app, true, false);
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  app
}

#[test]
fn a_download_without_ffmpeg_installs_it_then_starts_once() {
  let mut app = asking_for_ffmpeg();
  let effects = send(&mut app, ManageMessage::InstallTools);
  let query = install_query(&effects).expect("install call");
  assert!(
    query.contains("ffmpeg") && !query.contains("yt-dlp"),
    "{query}"
  );
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(true, false, "downloading", "ffmpeg", 30, ""),
  );
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  let done = status(true, true, "done", "ffmpeg", 100, "");
  let effects = reply(&mut app, ManageReply::ToolsStatus, done.clone());
  assert_eq!(downloads(&effects), 1);
  assert_eq!(app.ui.modal, Some(Modal::Download));
  assert!(!app.ui.manage.tools.installing);
  assert_eq!(
    downloads(&reply(&mut app, ManageReply::ToolsStatus, done)),
    0
  );
}

#[test]
fn closing_the_tools_window_drops_the_action_but_not_the_install() {
  let mut app = asking_for_ffmpeg();
  send(&mut app, ManageMessage::InstallTools);
  app.update(Message::Ui(UiMessage::ModalClose));
  assert_eq!(app.ui.modal, Some(Modal::Download));
  assert!(app.ui.manage.tools.installing);
  let effects = tools_read(&mut app, true, true);
  assert_eq!(downloads(&effects), 0);
}

#[test]
fn a_tool_that_appeared_meanwhile_lets_the_download_go_without_a_window() {
  let mut app = app();
  tools_read(&mut app, true, false);
  download(&mut app, DownloadMessage::Open(online_track()));
  download(&mut app, DownloadMessage::Start);
  let effects = tools_read(&mut app, true, true);
  assert_eq!(downloads(&effects), 1);
  assert_eq!(app.ui.modal, Some(Modal::Download));
}

#[test]
fn the_state_is_read_before_asking_when_it_never_was() {
  let mut app = app();
  download(&mut app, DownloadMessage::Open(online_track()));
  let effects = download(&mut app, DownloadMessage::Start);
  assert_eq!(core_path(&effects), Some("/api/tools-status"));
  assert_eq!(app.ui.modal, Some(Modal::Download));
  assert_eq!(downloads(&tools_read(&mut app, true, true)), 1);
}

#[test]
fn an_install_that_leaves_the_tool_absent_shows_it_and_does_not_loop() {
  let mut app = asking_for_ffmpeg();
  send(&mut app, ManageMessage::InstallTools);
  let mut gone = status(true, false, "done", "ffmpeg", 100, "");
  gone["states"] = json!({ "yt-dlp": "installed", "ffmpeg": "gone" });
  let effects = reply(&mut app, ManageReply::ToolsStatus, gone);
  assert!(effects.is_empty(), "{effects:?}");
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  assert!(!app.ui.manage.tools.installing);
  assert_eq!(
    app.ui.manage.tools.status.state_of(Tool::Ffmpeg),
    ToolState::Gone
  );
}

#[test]
fn a_second_request_during_an_install_can_add_its_tool() {
  let mut app = app();
  tools_read(&mut app, false, false);
  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(
    &mut app,
    ManageMessage::ImportUrl("https://www.youtube.com/playlist?list=PL1".to_string()),
  );
  send(&mut app, ManageMessage::ImportStart(ImportKind::Link));
  tools_read(&mut app, false, false);
  send(&mut app, ManageMessage::InstallTools);
  app.update(Message::Ui(UiMessage::ModalClose));
  download(&mut app, DownloadMessage::Open(online_track()));
  download(&mut app, DownloadMessage::Start);
  reply(
    &mut app,
    ManageReply::ToolsStatus,
    status(false, false, "downloading", "yt-dlp", 10, ""),
  );
  assert!(app.tools_to_request(), "ffmpeg is not requested yet");
  let query = install_query(&send(&mut app, ManageMessage::InstallTools)).expect("install call");
  assert!(query.contains("ffmpeg"), "{query}");
  assert!(!app.tools_to_request());
  assert_eq!(downloads(&tools_read(&mut app, true, true)), 1);
}

#[test]
fn a_whole_list_asks_once() {
  let mut app = app();
  tools_read(&mut app, false, false);
  app.data.favorites = vec![(*online_track()).clone(), (*online_track()).clone()];
  app.update(Message::Ui(UiMessage::List(
    Box::new(ListRef::Liked),
    ListCommand::DownloadAll,
  )));
  // The downloads folder could not be read: everything is missing.
  let token = app.ui.download.check_token;
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Downloaded { token },
    Err("HTTP 500".to_string()),
  )));
  assert_eq!(downloads(&download(&mut app, DownloadMessage::Start)), 0);
  tools_read(&mut app, false, false);
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  let effects = tools_read(&mut app, true, true);
  assert_eq!(downloads(&effects), 1);
  let token = app.ui.download.token;
  let next = download(
    &mut app,
    DownloadMessage::Finished(token, Ok("a.mp3".to_string())),
  );
  assert_eq!(downloads(&next), 1, "the next track starts without asking");
}

#[test]
fn a_link_import_asks_for_yt_dlp_and_an_export_does_not() {
  let mut app = app();
  tools_read(&mut app, false, false);
  send(&mut app, ManageMessage::OpenImport(ImportKind::Spotify));
  send(
    &mut app,
    ManageMessage::ImportUrl("https://open.spotify.com/playlist/1".to_string()),
  );
  assert_eq!(
    core_path(&send(
      &mut app,
      ManageMessage::ImportStart(ImportKind::Spotify)
    )),
    Some("/api/spotify-import")
  );

  send(&mut app, ManageMessage::OpenImport(ImportKind::Link));
  send(
    &mut app,
    ManageMessage::ImportUrl("https://www.youtube.com/playlist?list=PL1".to_string()),
  );
  let effects = send(&mut app, ManageMessage::ImportStart(ImportKind::Link));
  assert_eq!(core_path(&effects), Some("/api/tools-status"));
  tools_read(&mut app, false, false);
  assert_eq!(app.ui.modal, Some(Modal::Tools));
  let query = install_query(&send(&mut app, ManageMessage::InstallTools)).expect("install call");
  assert!(!query.contains("ffmpeg"), "{query}");
  let effects = tools_read(&mut app, true, false);
  assert_eq!(core_path(&effects), Some("/api/playlist-import"));
  assert_eq!(app.ui.modal, Some(Modal::Import(ImportKind::Link)));
}

#[test]
fn ffmpeg_is_not_downloaded_where_there_is_no_build() {
  let mut app = app();
  let mut value = status(false, false, "idle", "", 0, "");
  value["ffmpegOptional"] = json!(true);
  reply(&mut app, ManageReply::ToolsStatus, value);
  let query = install_query(&send(&mut app, ManageMessage::InstallTools)).expect("install call");
  assert!(
    query.contains("yt-dlp") && !query.contains("ffmpeg"),
    "{query}"
  );
  assert_eq!(
    send(&mut app, ManageMessage::CopyBrew),
    [Effect::CopyText("brew install ffmpeg".to_string())]
  );
}

#[test]
fn an_account_import_keeps_the_followed_folders() {
  let mut app = app();
  app.data.local_folders = vec!["/music".to_string()];
  app.data.offline_lists = vec!["favorites".to_string()];
  let account = json!({ "localStorage": { "riff_theme_accent": "#112233" }});
  send(&mut app, ManageMessage::AccountRead(Ok(Some(account))));
  assert_eq!(app.settings.theme_accent, "#112233", "the file was read");
  assert_eq!(app.data.local_folders, ["/music"]);
  assert_eq!(app.data.offline_lists, ["favorites"], "or its music goes");
}

#[test]
fn an_account_keeps_the_folders_of_this_computer() {
  let mut app = app();
  app.data.sidebar_folders = vec![crate::user_data::SidebarFolder {
    id: "f".into(),
    name: "Night".into(),
    playlists: vec!["p".into(), "gone".into()],
    open: true,
  }];
  let account = json!({ "localStorage": {
    "devsize_playlists": json!([{ "id": "p", "name": "P", "tracks": [] }]).to_string()
  }});
  send(&mut app, ManageMessage::AccountRead(Ok(Some(account))));
  assert_eq!(app.data.sidebar_folders[0].name, "Night");
  assert_eq!(app.data.sidebar_folders[0].playlists, ["p"]);
}

#[test]
fn a_json_export_of_every_playlist_holds_the_tracks_of_the_moment_and_no_rules() {
  let mut app = app();
  app.data.playlists.push(Playlist {
    id: Some("s".into()),
    name: Some("Smart".into()),
    tracks: vec![crate::user_data::Track {
      id: Some("now".into()),
      ..crate::user_data::Track::default()
    }],
    rules: Some(crate::rules::Rules::default()),
    ..Playlist::default()
  });
  let effects = send(&mut app, ManageMessage::ExportPlaylists);
  let Some(Effect::ExportPlaylist { content, .. }) = effects.first() else {
    panic!("an export");
  };
  let exported: Value = serde_json::from_str(content).unwrap();
  assert_eq!(exported["playlists"][0]["tracks"][0]["id"], "now");
  assert!(exported["playlists"][0].get("rules").is_none());
}

#[test]
fn a_smart_playlist_takes_no_imported_track() {
  let mut app = app();
  app.data.playlists.push(Playlist {
    id: Some("s".into()),
    rules: Some(crate::rules::Rules::default()),
    ..Playlist::default()
  });
  let imported = crate::user_data::Track {
    id: Some("a".into()),
    ..crate::user_data::Track::default()
  };
  app.add_imported("List", None, vec![imported], "s");
  assert!(app.data.playlists[0].tracks.is_empty());
}
