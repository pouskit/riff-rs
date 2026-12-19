//! Tests of the YouTube Music sync, app side: reply parsing, planning, failures, sign-in and sign-out.

use super::*;
use crate::app::Message;
use crate::i18n::I18n;
use crate::manage::ManageMessage;
use crate::settings::NativeSettings;
use crate::user_data::UserData;
use crate::window::PersistedWindowState;
use riff_core::services::ytdlp::YtSession;
use serde_json::json;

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
  app.settings.ytm_likes_sync = true;
  app.ui.manage.youtube.signed_in = true;
  app
}

fn success(ids: &[&str], complete: bool) -> Value {
  let items: Vec<Value> = ids
    .iter()
    .map(|id| json!({ "id": id, "title": format!("T {id}"), "artist": "A", "duration": 200 }))
    .collect();
  json!({ "success": true, "complete": complete, "account": "0123456789abcdef", "items": items })
}

fn failure(name: &str) -> Value {
  json!({ "success": false, "error": name })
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

fn reply(app: &mut App, result: Result<Value, String>) -> Vec<Effect> {
  app.update(Message::Ui(crate::ui::UiMessage::Reply(
    ReplyTag::YtmLikes,
    result,
  )))
}

fn is_sync_request(effects: &[Effect]) -> bool {
  matches!(
    effects,
    [Effect::CoreJson {
      tag: ReplyTag::YtmLikes,
      path: "/api/ytm-likes",
      ..
    }]
  )
}

#[test]
fn a_good_reply_gives_the_songs_the_verdict_and_the_account() {
  let snapshot = parse_reply(Ok(success(&["a", "b"], true))).unwrap();
  assert_eq!(snapshot.items.len(), 2);
  assert_eq!(snapshot.items[0].id.as_deref(), Some("a"));
  assert!(snapshot.complete);
  assert_eq!(snapshot.account, "0123456789abcdef");
}

#[test]
fn a_reply_cannot_set_the_like_marker() {
  let body = json!({ "success": true, "complete": true, "account": "x", "items": [
    { "id": "a", "riff_rs_like_source": "youtube" }
  ] });
  let snapshot = parse_reply(Ok(body)).unwrap();
  assert_eq!(snapshot.items[0].like_source, None);
}

#[test]
fn the_route_error_names_map_to_failures() {
  for (name, expected) in [
    ("NoSession", YtmFailure::NoSession),
    ("SessionExpired", YtmFailure::SessionExpired),
    ("AccountRestricted", YtmFailure::AccountRestricted),
    ("Format", YtmFailure::Format),
    ("RateLimited", YtmFailure::RateLimited),
    ("Http", YtmFailure::Http),
    ("Network", YtmFailure::Network),
  ] {
    assert_eq!(parse_reply(Ok(failure(name))), Err(expected), "{name}");
  }
  let skew = json!({ "success": false, "error": "ClockSkew", "clockSkewMinutes": -7 });
  assert_eq!(parse_reply(Ok(skew)), Err(YtmFailure::ClockSkew(-7)));
}

#[test]
fn a_hostile_or_partial_reply_is_a_network_failure() {
  let bad = [
    Err("HTTP 502".to_string()),
    Ok(json!(null)),
    Ok(json!([])),
    Ok(json!("success")),
    Ok(json!({})),
    Ok(json!({ "success": "true" })),
    Ok(json!({ "success": true })),
    Ok(json!({ "success": true, "items": [] })),
    Ok(json!({ "success": true, "complete": true })),
    Ok(json!({ "success": true, "complete": "yes", "items": [] })),
    Ok(json!({ "success": true, "complete": true, "items": {} })),
    Ok(json!({ "success": false })),
    Ok(json!({ "success": false, "error": 7 })),
    Ok(json!({ "success": false, "error": "Unheard" })),
    Ok(json!({ "success": false, "error": "ClockSkew" })),
    Ok(json!({ "success": false, "error": "ClockSkew", "clockSkewMinutes": "5" })),
  ];
  for result in bad {
    assert_eq!(
      parse_reply(result.clone()),
      Err(YtmFailure::Network),
      "{result:?}"
    );
  }
}

#[test]
fn unusable_items_are_skipped_and_an_odd_account_is_ignored() {
  let long = "x".repeat(200);
  let body = json!({ "success": true, "complete": true, "account": "../../evil account", "items": [
    null, 3, "text", [], { "title": "no id" }, { "id": "" }, { "id": long }, { "id": 5 }, { "id": "ok" }
  ] });
  let snapshot = parse_reply(Ok(body)).unwrap();
  assert_eq!(snapshot.account, "");
  let ids: Vec<_> = snapshot
    .items
    .iter()
    .filter_map(|t| t.id.as_deref())
    .collect();
  assert_eq!(
    ids,
    ["5", "ok"],
    "a numeric id reads as text, like everywhere else"
  );
}

#[test]
fn a_hostile_reply_modifies_nothing() {
  let mut app = connected();
  app.data.favorites.push(Track {
    id: Some("m".into()),
    ..Track::default()
  });
  let before = app.data.clone();
  for body in [
    json!(null),
    json!({ "success": true }),
    json!({ "success": 1 }),
  ] {
    reply(&mut app, Ok(body));
    assert_eq!(app.data.favorites, before.favorites);
    assert_eq!(app.data.ytm_sync.state, YtmSyncState::Ok);
    assert_eq!(app.data.ytm_sync.last_ok_ms, 0);
    assert!(app.ui.manage.youtube.line_failed);
    assert_eq!(
      app.ui.manage.youtube.line,
      "YouTube sync failed: no connection."
    );
  }
}

#[test]
fn the_sync_wants_a_setting_a_session_a_live_state_and_the_main_instance() {
  let app = connected();
  assert!(app.ytm_sync_wanted_in(false));
  assert!(!app.ytm_sync_wanted_in(true), "secondary instance");
  let mut signed_out = connected();
  signed_out.ui.manage.youtube.signed_in = false;
  assert!(!signed_out.ytm_sync_wanted_in(false));
  let mut off = connected();
  off.settings.ytm_likes_sync = false;
  assert!(!off.ytm_sync_wanted_in(false));
  for state in [YtmSyncState::Expired, YtmSyncState::Restricted] {
    let mut dead = connected();
    dead.data.ytm_sync.state = state;
    assert!(!dead.ytm_sync_wanted_in(false), "{state:?}");
  }
}

#[test]
fn the_timer_syncs_only_when_wanted_and_one_at_a_time() {
  let mut off = app();
  assert!(off.update(Message::YtmSyncTick).is_empty());
  let mut app = connected();
  assert!(is_sync_request(&app.update(Message::YtmSyncTick)));
  assert!(app.ui.manage.youtube.syncing);
  assert!(
    app.update(Message::YtmSyncTick).is_empty(),
    "a sync is running"
  );
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Idle,
    "the timer is silent"
  );
}

#[test]
fn a_launch_skips_a_recent_success_and_syncs_otherwise() {
  let mut app = connected();
  app.data.ytm_sync.last_ok_ms = now_ms() - 60_000;
  assert!(
    app
      .update(Message::YtmLaunch(YtSession::SignedIn))
      .is_empty()
  );
  assert!(app.ui.manage.youtube.signed_in);
  let mut app = connected();
  app.data.ytm_sync.last_ok_ms = now_ms() - 3_600_000;
  assert!(is_sync_request(
    &app.update(Message::YtmLaunch(YtSession::SignedIn))
  ));
  let mut gone = connected();
  assert!(
    gone
      .update(Message::YtmLaunch(YtSession::Missing))
      .is_empty()
  );
  assert!(!gone.ui.manage.youtube.signed_in);
  assert!(gone.ui.manage.youtube.line.is_empty());
}

#[test]
fn an_unreadable_session_signs_out_with_a_line_and_asks_nothing() {
  let mut app = connected();
  let effects = app.update(Message::YtmLaunch(YtSession::Unreadable));
  assert!(effects.is_empty());
  let youtube = &app.ui.manage.youtube;
  assert!(!youtube.signed_in && !youtube.syncing);
  assert_eq!(
    youtube.line,
    "Your YouTube session can't be read on this PC. Sign in again."
  );
  assert!(youtube.line_failed);
  assert!(crate::i18n::UI_KEYS.contains(&SESSION_UNREADABLE_LINE));
}

#[test]
fn imported_cookies_clear_the_unreadable_session_line() {
  let mut app = connected();
  app.update(Message::YtmLaunch(YtSession::Unreadable));
  app.update(Message::Manage(ManageMessage::CookiesPicked(Ok(()))));
  let youtube = &app.ui.manage.youtube;
  assert!(youtube.signed_in);
  assert!(youtube.line.is_empty() && !youtube.line_failed);
}

#[test]
fn a_secondary_instance_starts_no_sync() {
  let mut app = connected();
  assert!(app.start_ytm_sync_in(true, true).is_empty());
  assert!(!app.ui.manage.youtube.syncing);
  assert!(is_sync_request(&app.start_ytm_sync_in(true, false)));
}

#[test]
fn a_sync_is_refused_while_a_sign_in_runs() {
  let mut app = connected();
  app.ui.manage.youtube.signing_in = true;
  assert!(app.update(Message::YtmSyncTick).is_empty());
  assert!(
    app
      .update(Message::Manage(ManageMessage::YtmSyncNow))
      .is_empty()
  );
}

#[test]
fn sync_now_announces_and_the_toast_counts_the_added_songs() {
  let mut app = connected();
  let effects = app.update(Message::Manage(ManageMessage::YtmSyncNow));
  assert!(is_sync_request(&effects));
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(SYNCING.to_string())
  );
  let effects = reply(&mut app, Ok(success(&["a", "b"], true)));
  assert_eq!(
    toasts(&effects),
    ["Added 2 songs from YouTube Music to your liked songs."]
  );
  assert_eq!(app.ui.manage.youtube.progress, Progress::Idle);
  assert_eq!(app.data.favorites.len(), 2);
  assert!(app.ui.manage.youtube.line.starts_with("Last synced "));
  assert!(app.ui.manage.youtube.line.ends_with("· 2 songs"));
  // Nothing new: no toast.
  app.update(Message::Manage(ManageMessage::YtmSyncNow));
  let effects = reply(&mut app, Ok(success(&["a", "b"], true)));
  assert!(toasts(&effects).is_empty());
}

#[test]
fn the_periodic_sync_is_silent() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let effects = reply(&mut app, Ok(success(&["a"], true)));
  assert!(toasts(&effects).is_empty());
  assert_eq!(app.data.favorites.len(), 1);
}

#[test]
fn an_ended_session_toasts_once_and_stops_the_sync() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let first = reply(&mut app, Ok(failure("SessionExpired")));
  assert_eq!(toasts(&first), [SESSION_ENDED]);
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Expired);
  assert!(
    !app.ytm_sync_wanted_in(false),
    "no timer until the next sign-in"
  );
  // A manual retry that fails the same way does not toast again.
  app.update(Message::Manage(ManageMessage::YtmSyncNow));
  let second = reply(&mut app, Ok(failure("SessionExpired")));
  assert!(toasts(&second).is_empty());
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Expired);
}

#[test]
fn the_clock_message_does_not_end_the_session() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let body = json!({ "success": false, "error": "ClockSkew", "clockSkewMinutes": -12 });
  let effects = reply(&mut app, Ok(body));
  assert!(toasts(&effects).is_empty());
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Ok);
  assert_eq!(
    app.ui.manage.youtube.line,
    "Your PC clock is off by 12 minutes. Fix it in Windows settings, then sync again."
  );
}

#[test]
fn a_restricted_account_suspends_the_sync_without_a_toast() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let effects = reply(&mut app, Ok(failure("AccountRestricted")));
  assert!(toasts(&effects).is_empty());
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Restricted);
  assert!(!app.ytm_sync_wanted_in(false));
}

#[test]
fn no_session_signs_out_quietly_and_transient_failures_only_set_the_line() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let effects = reply(&mut app, Ok(failure("NoSession")));
  assert!(effects.is_empty());
  assert!(!app.ui.manage.youtube.signed_in);
  for (name, line) in [
    (
      "Format",
      "YouTube sync stopped working. An update of Corrode music is needed.",
    ),
    (
      "RateLimited",
      "YouTube is limiting requests. Corrode music will retry later.",
    ),
    ("Network", "YouTube sync failed: no connection."),
  ] {
    let mut app = connected();
    app.update(Message::YtmSyncTick);
    let effects = reply(&mut app, Ok(failure(name)));
    assert!(toasts(&effects).is_empty(), "{name}");
    assert_eq!(app.ui.manage.youtube.line, line);
    assert_eq!(app.data.ytm_sync.state, YtmSyncState::Ok, "{name}");
    assert!(
      app.ytm_sync_wanted_in(false),
      "{name}: retried at the next tick"
    );
  }
}

#[test]
fn an_answer_after_log_out_is_dropped() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  reply(&mut app, Ok(success(&["a"], true)));
  assert!(app.data.favorites.is_empty());
  assert!(!app.ui.manage.youtube.syncing);
}

#[test]
fn an_answer_of_a_request_older_than_a_log_out_is_dropped_even_after_signing_in_again() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  app.update(Message::Manage(ManageMessage::CookiesPicked(Ok(()))));
  assert!(app.ui.manage.youtube.signed_in);
  let effects = reply(&mut app, Ok(success(&["a"], true)));
  assert!(effects.is_empty());
  assert!(app.data.favorites.is_empty());
  assert!(!app.ui.manage.youtube.syncing);
  // The next request belongs to the new session.
  assert!(is_sync_request(&app.update(Message::YtmSyncTick)));
  reply(&mut app, Ok(success(&["a"], true)));
  assert_eq!(app.data.favorites.len(), 1);
}

#[test]
fn a_silent_answer_is_dropped_when_the_setting_went_off_but_sync_now_still_applies() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  app.settings.ytm_likes_sync = false;
  assert!(reply(&mut app, Ok(success(&["a"], true))).is_empty());
  assert!(app.data.favorites.is_empty());
  assert!(!app.ui.manage.youtube.syncing);
  app.update(Message::Manage(ManageMessage::YtmSyncNow));
  reply(&mut app, Ok(success(&["a"], true)));
  assert_eq!(app.data.favorites.len(), 1);
}

#[test]
fn log_out_forgets_the_waiting_removals() {
  let mut app = connected();
  app.data.favorites = (0..30)
    .map(|i| Track {
      id: Some(format!("old{i}")),
      like_source: Some("youtube".into()),
      ..Track::default()
    })
    .collect();
  app.update(Message::YtmSyncTick);
  reply(&mut app, Ok(success(&[], true)));
  assert_eq!(app.data.ytm_sync.pending_removal.len(), 30);
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  assert!(app.data.ytm_sync.pending_removal.is_empty());
  app.update(Message::Manage(ManageMessage::YtmRemovePending));
  assert_eq!(app.data.favorites.len(), 30);
  assert_eq!(app.ui.manage.youtube.pending, 0);
}

#[test]
fn a_late_stored_session_after_log_out_is_deleted_again() {
  let mut app = connected();
  app.settings.ytm_likes_sync = false;
  app.ui.manage.youtube.signing_in = true;
  app.ui.manage.youtube.sign_in_pending = true;
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  let effects = app.update(Message::Manage(ManageMessage::YtmSignInEnded(Ok(()))));
  assert_eq!(effects, [Effect::DeleteCookies]);
  assert!(!app.ui.manage.youtube.signed_in);
  assert!(!app.settings.ytm_likes_sync, "the setting is not turned on");
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(LOGGED_OUT.to_string())
  );
}

#[cfg(windows)]
#[test]
fn no_new_session_starts_before_the_old_sign_in_task_reports() {
  let mut app = app();
  app.update(Message::Manage(ManageMessage::YtmSignIn));
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  assert!(app.ui.manage.youtube.sign_in_pending, "Log out keeps it");
  for message in [
    ManageMessage::YtmSignIn,
    ManageMessage::CookiesPick,
    ManageMessage::CookiesBrowser(String::new()),
  ] {
    assert!(app.update(Message::Manage(message)).is_empty());
  }
  app.update(Message::Manage(ManageMessage::YtmSignInEnded(Ok(()))));
  assert!(!app.ui.manage.youtube.sign_in_pending);
  assert_eq!(
    app.update(Message::Manage(ManageMessage::YtmSignIn)),
    [Effect::YtmSignIn]
  );
}

#[test]
fn a_waiting_removal_shows_up_and_the_click_applies_it() {
  let mut app = connected();
  app.data.favorites = (0..30)
    .map(|i| Track {
      id: Some(format!("old{i}")),
      like_source: Some("youtube".into()),
      ..Track::default()
    })
    .collect();
  app.update(Message::YtmSyncTick);
  reply(&mut app, Ok(success(&[], true)));
  assert_eq!(app.ui.manage.youtube.pending, 30);
  assert_eq!(app.data.favorites.len(), 30, "nothing goes without a click");
  let effects = app.update(Message::Manage(ManageMessage::YtmRemovePending));
  assert!(app.data.favorites.is_empty());
  assert_eq!(app.ui.manage.youtube.pending, 0);
  assert_eq!(
    toasts(&effects),
    ["Removed 30 songs from your liked songs."]
  );
}

#[test]
fn log_out_closes_the_window_first_then_deletes_and_keeps_the_likes() {
  let mut app = connected();
  app.data.favorites.push(Track {
    id: Some("a".into()),
    like_source: Some("youtube".into()),
    ..Track::default()
  });
  app.ui.manage.youtube.signing_in = true;
  let effects = app.update(Message::Manage(ManageMessage::CookiesDelete));
  assert!(matches!(
    effects.as_slice(),
    [
      Effect::YtmSignInCancel,
      Effect::DeleteCookies,
      Effect::ScheduleSave(_)
    ]
  ));
  assert!(!app.ui.manage.youtube.signed_in);
  assert!(!app.ui.manage.youtube.signing_in);
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(LOGGED_OUT.to_string())
  );
  assert_eq!(app.data.favorites.len(), 1);
  assert_eq!(
    app.data.favorites[0].like_source.as_deref(),
    Some("youtube")
  );
  assert!(!app.ytm_sync_wanted_in(false));
}

#[cfg(windows)]
#[test]
fn signing_in_opens_one_window_and_a_second_click_does_nothing() {
  let mut app = app();
  let effects = app.update(Message::Manage(ManageMessage::YtmSignIn));
  assert_eq!(effects, [Effect::YtmSignIn]);
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(SIGN_IN_STATUS.to_string())
  );
  assert!(
    app
      .update(Message::Manage(ManageMessage::YtmSignIn))
      .is_empty()
  );
}

#[cfg(windows)]
#[test]
fn signing_in_is_refused_while_a_sync_runs() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  assert!(
    app
      .update(Message::Manage(ManageMessage::YtmSignIn))
      .is_empty()
  );
  assert!(!app.ui.manage.youtube.signing_in);
}

#[test]
fn a_finished_sign_in_turns_the_sync_on_and_starts_it_at_once() {
  let mut app = app();
  app.data.ytm_sync.state = YtmSyncState::Expired;
  app.ui.manage.youtube.signing_in = true;
  let effects = app.update(Message::Manage(ManageMessage::YtmSignInEnded(Ok(()))));
  assert!(app.ui.manage.youtube.signed_in);
  assert!(app.settings.ytm_likes_sync);
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Ok);
  assert!(effects.iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      tag: ReplyTag::YtmLikes,
      ..
    }
  )));
  let effects = reply(&mut app, Ok(success(&["a"], true)));
  assert_eq!(
    toasts(&effects),
    ["Added 1 song from YouTube Music to your liked songs."]
  );
}

#[test]
fn a_failed_sign_in_shows_why_and_offers_webview2_when_it_is_missing() {
  let mut app = app();
  app.ui.manage.youtube.signing_in = true;
  let effects = app.update(Message::Manage(ManageMessage::YtmSignInEnded(Err(
    SignInFailure {
      text: "Microsoft Edge WebView2 Runtime is missing.".into(),
      runtime_missing: true,
    },
  ))));
  assert!(effects.is_empty());
  let youtube = &app.ui.manage.youtube;
  assert!(!youtube.signing_in && !youtube.signed_in);
  assert!(youtube.webview_missing && youtube.others_open);
  assert_eq!(
    youtube.progress,
    Progress::Failed("Microsoft Edge WebView2 Runtime is missing.".into())
  );
  assert!(!app.settings.ytm_likes_sync);
  let effects = app.update(Message::Manage(ManageMessage::YtmGetWebView2));
  assert_eq!(effects, [Effect::OpenBrowser(WEBVIEW2_URL.to_string())]);
}

#[test]
fn the_toggle_saves_the_setting_and_syncs_when_turned_on() {
  let mut app = app();
  app.ui.manage.youtube.signed_in = true;
  let effects = app.update(Message::Manage(ManageMessage::YtmSyncToggle(true)));
  assert!(app.settings.ytm_likes_sync);
  assert!(effects.iter().any(|e| matches!(e, Effect::SaveSettings(_))));
  assert!(effects.iter().any(|e| matches!(e, Effect::CoreJson { .. })));
  let effects = app.update(Message::Manage(ManageMessage::YtmSyncToggle(false)));
  assert!(!app.settings.ytm_likes_sync);
  assert!(
    effects
      .iter()
      .all(|e| !matches!(e, Effect::CoreJson { .. }))
  );
}

#[test]
fn importing_a_cookie_file_revives_an_ended_session() {
  let mut app = app();
  app.data.ytm_sync.state = YtmSyncState::Expired;
  app.update(Message::Manage(ManageMessage::CookiesPicked(Ok(()))));
  assert_eq!(app.data.ytm_sync.state, YtmSyncState::Ok);
}

#[test]
fn the_status_line_names_the_time_the_date_and_the_count() {
  const HOUR: i64 = 3_600_000;
  let at = 1_800_000_000_000;
  let offset = 120;
  let line = last_synced_line(at, at + HOUR, offset, Some(1234));
  assert!(
    line.starts_with("Last synced ") && line.ends_with(" · 1,234 songs"),
    "{line}"
  );
  assert!(!line.contains('-'), "same day: no date: {line}");
  let other = last_synced_line(at, at + 48 * HOUR, offset, Some(1));
  assert!(
    other.contains('-') && other.ends_with(" · 1 song"),
    "{other}"
  );
  assert!(last_synced_line(at, at, offset, None).starts_with("Last synced "));
  assert_eq!(grouped(0), "0");
  assert_eq!(grouped(999), "999");
  assert_eq!(grouped(1000), "1,000");
  assert_eq!(grouped(1_234_567), "1,234,567");
}

#[test]
fn a_very_large_or_empty_incomplete_list_has_its_own_line() {
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  let ids: Vec<String> = (0..LARGE_LIST).map(|i| format!("id{i}")).collect();
  let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
  reply(&mut app, Ok(success(&refs, false)));
  assert_eq!(
    app.ui.manage.youtube.line,
    "Synced 4,900 liked songs. Very large libraries are only added to, never trimmed."
  );
  let mut app = connected();
  app.update(Message::YtmSyncTick);
  reply(&mut app, Ok(success(&[], false)));
  assert_eq!(
    app.ui.manage.youtube.line,
    "No liked songs on YouTube Music yet."
  );
}

#[cfg(windows)]
#[test]
fn every_sign_in_failure_has_a_message_and_only_the_missing_runtime_offers_a_download() {
  use crate::system::webauth::LoginError;
  let errors = [
    LoginError::RuntimeMissing,
    LoginError::RuntimeTooOld { found: "1".into() },
    LoginError::Environment("WEBVIEW2_USER_DATA_FOLDER"),
    LoginError::SecondaryInstance,
    LoginError::Busy,
    LoginError::Cancelled,
    LoginError::TimedOut,
    LoginError::Window(5),
    LoginError::WebView("x".into()),
    LoginError::Cookies("x".into()),
    LoginError::Unsupported,
    LoginError::InvalidRequest("x"),
  ];
  for error in &errors {
    let failure = SignInFailure::from_login(error);
    assert!(!failure.text.is_empty(), "{error:?}");
    assert_eq!(
      failure.runtime_missing,
      matches!(error, LoginError::RuntimeMissing),
      "{error:?}"
    );
  }
  assert_eq!(
    SignInFailure::from_login(&LoginError::SecondaryInstance).text,
    "Sign-in runs in the main Corrode music window."
  );
  assert!(
    SignInFailure::from_login(&LoginError::Environment("WEBVIEW2_USER_DATA_FOLDER"))
      .text
      .contains("WEBVIEW2_USER_DATA_FOLDER")
  );
}

#[test]
fn a_late_answer_of_a_closed_sign_in_changes_nothing() {
  let mut app = connected();
  app.ui.manage.youtube.signing_in = true;
  app.update(Message::Manage(ManageMessage::CookiesDelete));
  let effects = app.update(Message::Manage(ManageMessage::YtmSignInEnded(Err(
    SignInFailure {
      text: "Sign-in cancelled.".into(),
      runtime_missing: false,
    },
  ))));
  assert!(effects.is_empty());
  assert_eq!(
    app.ui.manage.youtube.progress,
    Progress::Done(LOGGED_OUT.to_string())
  );
}
