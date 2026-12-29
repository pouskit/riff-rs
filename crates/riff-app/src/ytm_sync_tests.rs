//! Tests of the YouTube Music account, app side: consent, ratings, liked songs, Song mixes, Takeout, sign-out.

use super::*;
use crate::account_worker::Visit;
use crate::i18n::I18n;
use crate::settings::NativeSettings;
use crate::ui::{TrackCommand, UiMessage};
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_core::services::ytm_account::LikedList;
use serde_json::json;

const VIDEO: &str = "dQw4w9WgXcQ";

fn app() -> App {
  App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(UserData::default())
}

fn connected() -> App {
  let mut app = app();
  app.settings.ytm_account = true;
  app
}

fn send(app: &mut App, message: ManageMessage) -> Vec<Effect> {
  app.update(Message::Manage(message))
}

fn song(id: &str) -> Track {
  Track {
    id: Some(id.into()),
    title: Some(format!("Title {id}")),
    artist: Some(format!("Artist {id}")),
    platform: Some("ytmusic".into()),
    ..Track::default()
  }
}

fn item(id: &str) -> Value {
  json!({ "id": id, "title": format!("Title {id}"), "artist": format!("Artist {id}"), "duration": 200, "platform": "ytmusic" })
}

fn likes(ids: &[&str], complete: bool) -> ManageMessage {
  ManageMessage::YtmLikesRead(Ok(Box::new(AccountLikes {
    list: LikedList {
      items: ids.iter().map(|id| item(id)).collect(),
      complete,
    },
    account: "0123456789abcdef".into(),
  })))
}

fn toasts(effects: &[Effect]) -> Vec<&str> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::Toast(text, _) => Some(text.as_str()),
      _ => None,
    })
    .collect()
}

/// What leaves for the account.
fn account(effects: &[Effect]) -> Vec<&Effect> {
  effects
    .iter()
    .filter(|effect| {
      matches!(
        effect,
        Effect::YtmSignIn | Effect::YtmRate(..) | Effect::YtmLikes | Effect::YtmVisit(..)
      )
    })
    .collect()
}

fn click(app: &mut App, track: &Track, command: TrackCommand) -> Vec<Effect> {
  app.update(Message::Ui(UiMessage::Track(
    Box::new(track.clone()),
    command,
  )))
}

#[test]
fn nothing_goes_to_youtube_by_default() {
  let mut app = app();
  assert!(!app.settings.ytm_account);
  for command in [TrackCommand::ToggleFavorite, TrackCommand::BlockTrack] {
    assert!(account(&click(&mut app, &song(VIDEO), command)).is_empty());
  }
  assert!(account(&send(&mut app, ManageMessage::YtmSyncNow)).is_empty());
  assert!(account(&app.update(Message::Ui(UiMessage::HomeRefresh))).is_empty());
  assert!(app.data.ytm_sync.recent.is_empty());
}

#[cfg(windows)]
#[test]
fn the_risk_is_shown_before_any_window() {
  let mut app = app();
  assert!(account(&send(&mut app, ManageMessage::YtmSignIn)).is_empty());
  let dialog = app.dialog.clone().expect("risk");
  assert!(dialog.body.contains("suspend your whole Google account"));
  assert!(dialog.body.contains("are sent to this account"));
  app.update(Message::CloseDialog);
  assert!(!app.ui.manage.youtube.signing_in && !app.settings.ytm_account);

  send(&mut app, ManageMessage::YtmSignIn);
  let effects = app.update(Message::ConfirmDialog);
  assert_eq!(account(&effects), [&Effect::YtmSignIn]);
  assert!(!app.settings.ytm_account, "connected only once signed in");
  // One window at a time.
  assert!(send(&mut app, ManageMessage::YtmSignIn).is_empty());
  assert!(send(&mut app, ManageMessage::YtmRiskAccepted).is_empty());

  let effects = send(&mut app, ManageMessage::YtmSignInEnded(Ok(())));
  assert!(app.settings.ytm_account);
  assert_eq!(account(&effects), [&Effect::YtmLikes]);
}

#[test]
fn a_failed_sign_in_says_why_and_connects_nothing() {
  for (error, text, missing) in [
    (PageError::Closed, "cancelled", false),
    (PageError::SignInRefused, "Takeout", false),
    (PageError::RuntimeMissing, "Takeout", true),
    (PageError::TimedOut, "did not answer", false),
  ] {
    let mut app = app();
    send(&mut app, ManageMessage::YtmRiskAccepted);
    send(&mut app, ManageMessage::YtmSignInEnded(Err(error)));
    let youtube = &app.ui.manage.youtube;
    let (Progress::Done(line) | Progress::Failed(line)) = &youtube.progress else {
      panic!("no line")
    };
    assert!(line.contains(text), "{line}");
    assert_eq!(youtube.webview_missing, missing);
    assert!(!app.settings.ytm_account && !youtube.signing_in);
  }
}

#[test]
fn each_click_sends_one_absolute_rating() {
  let mut app = connected();
  let track = song(VIDEO);
  for (command, verb) in [
    (TrackCommand::ToggleFavorite, Verb::Like),
    (TrackCommand::ToggleFavorite, Verb::Clear),
    (TrackCommand::BlockTrack, Verb::Dislike),
    (TrackCommand::BlockTrack, Verb::Clear),
  ] {
    let effects = click(&mut app, &track, command);
    assert_eq!(account(&effects), [&Effect::YtmRate(VIDEO.into(), verb)]);
  }
}

#[test]
fn bulk_actions_artists_and_other_sites_send_nothing() {
  let mut app = connected();
  app.data.add_favorites(&[song(VIDEO)], 1);
  assert!(account(&click(&mut app, &song(VIDEO), TrackCommand::BlockArtist)).is_empty());
  let mut local = song(VIDEO);
  local.platform = Some("local".into());
  let mut soundcloud = song("123");
  soundcloud.platform = Some("soundcloud".into());
  for track in [local, soundcloud] {
    assert!(account(&click(&mut app, &track, TrackCommand::ToggleFavorite)).is_empty());
  }
  app.ui.manage.youtube.takeout = Some(Box::new(TakeoutSongs {
    tracks: vec![song("aaaaaaaaaaa"), song("bbbbbbbbbbb")],
    ..TakeoutSongs::default()
  }));
  assert!(account(&send(&mut app, ManageMessage::TakeoutApply)).is_empty());
}

#[test]
fn a_confirmed_like_follows_youtube_and_a_lost_one_stays_here() {
  let rated = |result| ManageMessage::YtmRated(VIDEO.into(), Verb::Like, result);
  let mut app = connected();
  click(&mut app, &song(VIDEO), TrackCommand::ToggleFavorite);
  send(&mut app, rated(Ok(())));
  assert_eq!(
    app.data.favorites[0].like_source.as_deref(),
    Some("youtube-sent")
  );

  let mut app = connected();
  click(&mut app, &song(VIDEO), TrackCommand::ToggleFavorite);
  let effects = send(&mut app, rated(Err(PageError::TimedOut)));
  assert_eq!(toasts(&effects), [RATING_NOT_SENT]);
  let effects = send(&mut app, rated(Err(PageError::TimedOut)));
  assert!(toasts(&effects).is_empty(), "said once");
  assert_eq!(app.data.favorites[0].like_source, None);
  assert!(send(&mut app, rated(Err(PageError::Superseded))).is_empty());
}

#[test]
fn without_a_network_a_click_stays_local_and_is_not_undone() {
  let mut app = connected();
  app.ui.home.offline = true;
  app.data.add_favorites(&[song(VIDEO)], 1);
  let effects = click(&mut app, &song(VIDEO), TrackCommand::ToggleFavorite);
  assert!(account(&effects).is_empty());
  assert_eq!(toasts(&effects), [RATING_NOT_SENT]);
  assert_eq!(app.data.ytm_sync.suppressed, [VIDEO]);
}

#[test]
fn an_ended_session_is_said_once_and_stops_everything() {
  for error in [PageError::SignedOut, PageError::Consent] {
    let mut app = connected();
    send(&mut app, ManageMessage::YtmSyncNow);
    let effects = send(&mut app, ManageMessage::YtmLikesRead(Err(error.clone())));
    assert_eq!(toasts(&effects), [SESSION_ENDED]);
    assert_eq!(app.data.ytm_sync.state, YtmSyncState::Expired);
    let rated = ManageMessage::YtmRated(VIDEO.into(), Verb::Like, Err(error));
    assert!(!toasts(&send(&mut app, rated)).contains(&SESSION_ENDED));
    assert!(account(&send(&mut app, ManageMessage::YtmSyncNow)).is_empty());
    assert!(account(&click(&mut app, &song(VIDEO), TrackCommand::ToggleFavorite)).is_empty());
  }
}

#[test]
fn sync_now_reads_once_and_merges() {
  let mut app = connected();
  assert_eq!(
    account(&send(&mut app, ManageMessage::YtmSyncNow)),
    [&Effect::YtmLikes]
  );
  assert!(
    send(&mut app, ManageMessage::YtmSyncNow).is_empty(),
    "one read at a time"
  );
  let effects = send(&mut app, likes(&["a", "b"], true));
  assert_eq!(
    toasts(&effects),
    ["Added 2 songs from YouTube Music to your liked songs."]
  );
  assert_eq!(app.data.favorites.len(), 2);
  assert_eq!(app.ui.manage.youtube.progress, Progress::Idle);
  assert!(app.ui.manage.youtube.line.contains("2 songs"));
  assert!(
    send(&mut app, likes(&["c"], true)).is_empty(),
    "nobody asked"
  );
}

#[test]
fn hostile_items_are_skipped_and_an_empty_read_removes_nothing() {
  let mut app = connected();
  send(&mut app, ManageMessage::YtmSyncNow);
  send(&mut app, likes(&["a"], true));
  let long = "x".repeat(MAX_ID_BYTES + 1);
  let mut marked = item("m");
  marked["riff_rs_like_source"] = json!("youtube");
  for bad in [json!(null), json!({}), item(""), item(&long)] {
    assert_eq!(track_of(&bad), None);
  }
  assert_eq!(track_of(&marked).unwrap().like_source, None);
  send(&mut app, ManageMessage::YtmSyncNow);
  send(&mut app, likes(&[], false));
  assert_eq!(app.data.favorites.len(), 1);
}

#[test]
fn signing_out_closes_forgets_and_drops_late_answers() {
  let mut app = connected();
  send(&mut app, ManageMessage::YtmSyncNow);
  app.data.ytm_sync.pending_removal = vec!["x".into()];
  let effects = send(&mut app, ManageMessage::YtmSignOut);
  assert!(matches!(
    effects.as_slice(),
    [Effect::YtmSignInCancel, Effect::YtmForget, ..]
  ));
  assert!(!app.settings.ytm_account);
  assert!(app.data.ytm_sync.pending_removal.is_empty());
  assert!(send(&mut app, likes(&["a"], true)).is_empty());
  assert!(app.data.favorites.is_empty());

  // Signed out while the window was open: a session stored too late is deleted again.
  let mut app = self::app();
  send(&mut app, ManageMessage::YtmRiskAccepted);
  send(&mut app, ManageMessage::YtmSignOut);
  assert_eq!(
    send(&mut app, ManageMessage::YtmSignInEnded(Ok(()))),
    [Effect::YtmForget]
  );
  assert!(!app.settings.ytm_account);
}

#[test]
fn no_sign_in_while_the_former_session_is_deleted() {
  let mut app = connected();
  send(&mut app, ManageMessage::YtmSignOut);
  assert!(send(&mut app, ManageMessage::YtmSignIn).is_empty());
  assert!(send(&mut app, ManageMessage::YtmRiskAccepted).is_empty());
  send(&mut app, ManageMessage::YtmForgotten(false));
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Failed(NOT_DELETED.to_string()),
    "never says forgotten while the files are there"
  );
  assert_eq!(
    account(&send(&mut app, ManageMessage::YtmRiskAccepted)),
    [&Effect::YtmSignIn]
  );

  let mut app = connected();
  send(&mut app, ManageMessage::YtmSignOut);
  send(&mut app, ManageMessage::YtmForgotten(true));
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(LOGGED_OUT.to_string())
  );
}

#[test]
fn unblocking_through_another_video_of_the_song_rates_nothing() {
  let mut app = connected();
  let blocked = song("aaaaaaaaaaa");
  let twin = Track {
    id: Some("bbbbbbbbbbb".into()),
    ..blocked.clone()
  };
  click(&mut app, &blocked, TrackCommand::BlockTrack);
  assert!(account(&click(&mut app, &twin, TrackCommand::BlockTrack)).is_empty());
  assert!(app.data.blocked_tracks.is_empty());

  click(&mut app, &blocked, TrackCommand::BlockTrack);
  let effects = app.update(Message::Settings(
    crate::prefs::SettingsMessage::UnblockTrack(0),
  ));
  assert_eq!(
    account(&effects),
    [&Effect::YtmRate("aaaaaaaaaaa".into(), Verb::Clear)]
  );
}

#[test]
fn refresh_reads_the_account_row_and_falls_back_on_the_local_one() {
  let mut app = connected();
  let refresh = |app: &mut App| {
    let effects = app.update(Message::Ui(UiMessage::HomeRefresh));
    match account(&effects).as_slice() {
      [Effect::YtmVisit(serial, _)] => *serial,
      other => panic!("{other:?}"),
    }
  };
  let serial = refresh(&mut app);
  let ids: Vec<String> = (0..20).map(|n| format!("vid{n:08}")).collect();
  app.data.toggle_block_track(&song(&ids[0]));
  let visit = Box::new(Visit {
    mixes: ids.iter().map(|id| item(id)).collect(),
    history: None,
  });
  assert!(
    send(
      &mut app,
      ManageMessage::YtmVisited(serial + 1, Ok(visit.clone()))
    )
    .is_empty()
  );
  send(&mut app, ManageMessage::YtmVisited(serial, Ok(visit)));
  // The engine of this test never answers.
  app.guests_answered(false);
  let mixes = app.data.song_mixes.clone().expect("row");
  assert_eq!(mixes.source.as_deref(), Some("account"));
  assert_eq!(mixes.tracks.len(), 19, "a blocked song is left out");
  assert!(!app.ui.home.songs_busy);
  app.generate_song_mixes(false);
  assert!(!app.ui.home.songs_busy, "kept all day");

  app.data.add_favorites(&[song(VIDEO)], 1);
  let serial = refresh(&mut app);
  send(
    &mut app,
    ManageMessage::YtmVisited(serial, Err(PageError::TimedOut)),
  );
  assert!(app.ui.home.songs_busy, "the engine takes over");
  let asked = app.ui.home.songs_asked.as_ref();
  assert_eq!(
    asked.map(|asked| asked.token),
    Some(app.ui.home.songs_token)
  );
}

#[test]
fn a_takeout_playlist_is_added_in_order_after_a_confirmation() {
  let mut app = app();
  assert_eq!(
    send(&mut app, ManageMessage::TakeoutPick),
    [Effect::PickTakeout]
  );
  assert!(
    send(&mut app, ManageMessage::TakeoutPick).is_empty(),
    "one file at a time"
  );
  let songs = TakeoutSongs {
    tracks: vec![song("aaaaaaaaaaa"), song("bbbbbbbbbbb")],
    complete: false,
    ..TakeoutSongs::default()
  };
  send(
    &mut app,
    ManageMessage::TakeoutRead(Some(Ok(Box::new(songs)))),
  );
  let body = app.dialog.clone().expect("confirmation").body;
  assert!(body.contains("2 songs to your liked songs") && body.contains("could not be looked up"));
  assert!(app.data.favorites.is_empty());
  app.update(Message::ConfirmDialog);
  let ids: Vec<_> = app
    .data
    .favorites
    .iter()
    .filter_map(|t| t.id.as_deref())
    .collect();
  assert_eq!(ids, ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
  assert!(send(&mut app, ManageMessage::TakeoutApply).is_empty());

  for end in [
    None,
    Some(Err("bad file".to_string())),
    Some(Ok(Box::default())),
  ] {
    let failed = end.is_some();
    send(&mut app, ManageMessage::TakeoutPick);
    send(&mut app, ManageMessage::TakeoutRead(end));
    let youtube = &app.ui.manage.youtube;
    assert!(!youtube.takeout_busy);
    assert_eq!(matches!(youtube.progress, Progress::Failed(_)), failed);
  }
}

#[test]
fn a_takeout_history_counts_once() {
  let mut app = app();
  let mut recent = song("bbbbbbbbbbb");
  recent.played_at = Some(5_000);
  app.data.history = vec![recent];
  let heard = |id: &str, plays, last| Listened {
    id: id.into(),
    plays,
    first: 1_000,
    last,
    times: Vec::new(),
  };
  for _ in 0..2 {
    app.ui.manage.youtube.takeout = Some(Box::new(TakeoutSongs {
      tracks: vec![song("aaaaaaaaaaa"), song("bbbbbbbbbbb")],
      listened: vec![
        heard("aaaaaaaaaaa", 7, 9_000),
        heard("bbbbbbbbbbb", 2, 2_000),
      ],
      complete: true,
    }));
    send(&mut app, ManageMessage::TakeoutApply);
  }
  let history: Vec<_> = app
    .data
    .history
    .iter()
    .map(|t| (t.id.as_deref().unwrap(), t.played_at))
    .collect();
  assert_eq!(
    history,
    [("aaaaaaaaaaa", Some(9_000)), ("bbbbbbbbbbb", Some(5_000))]
  );
  assert!(app.data.favorites.is_empty());
  let plays: Vec<u64> = app.stats.tracks.values().map(|stat| stat.plays).collect();
  assert_eq!(plays, [7, 2]);
}

#[test]
fn the_status_line_names_the_time_the_date_and_the_count() {
  const HOUR: i64 = 3_600_000;
  let at = 1_800_000_000_000;
  let offset = 120;
  let english = crate::i18n::I18n::load("en", std::path::Path::new(""));
  let line = last_synced_line(&english, at, at + HOUR, offset, Some(1234));
  assert!(
    line.starts_with("Last synced ") && line.ends_with(" · 1,234 songs"),
    "{line}"
  );
  assert!(!line.contains('-'), "same day: no date: {line}");
  let other = last_synced_line(&english, at, at + 48 * HOUR, offset, Some(1));
  assert!(
    other.contains('-') && other.ends_with(" · 1 song"),
    "{other}"
  );
  assert!(last_synced_line(&english, at, at, offset, None).starts_with("Last synced "));
  assert_eq!(english.number(0), "0");
  assert_eq!(english.number(999), "999");
  assert_eq!(english.number(1000), "1,000");
  assert_eq!(english.number(1_234_567), "1,234,567");
}
