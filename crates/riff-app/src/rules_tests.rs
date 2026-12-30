use super::*;
use crate::listen_stats::Stat;
use crate::settings::LegacyStorage;
use crate::test_temp::TempDir;
use crate::user_data::{BlockedTrack, Playlist};
use serde::Deserialize;
use serde_json::json;
use std::time::Instant;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 86_400_000;

fn track(id: &str) -> Track {
  Track {
    id: Some(id.to_string()),
    title: Some(format!("Song {id}")),
    artist: Some(format!("Band {id}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn added(id: &str, days_ago: i64) -> Track {
  Track {
    added_at: Some(NOW - days_ago * DAY),
    ..track(id)
  }
}

fn lasting(id: &str, seconds: f64) -> Track {
  Track {
    duration: Some(seconds),
    ..track(id)
  }
}

fn by(id: &str, artist: &str) -> Track {
  Track {
    artist: Some(artist.to_string()),
    ..track(id)
  }
}

fn stats(entries: &[(&str, u64, i64)]) -> ListenStats {
  let mut stats = ListenStats::default();
  for &(id, plays, last) in entries {
    stats.tracks.insert(
      format!("ytmusic:{id}"),
      Stat {
        id: id.to_string(),
        title: format!("Heard {id}"),
        platform: "ytmusic".to_string(),
        plays,
        last,
        ..Stat::default()
      },
    );
  }
  stats
}

fn library(favorites: Vec<Track>) -> UserData {
  UserData {
    favorites,
    ..UserData::default()
  }
}

fn rules(conditions: Vec<Condition>) -> Rules {
  Rules {
    conditions,
    sort: RuleSort::AddedDesc,
    ..Rules::default()
  }
}

fn picked(data: &UserData, stats: &ListenStats, rules: &Rules) -> Vec<String> {
  Reserve::new(data, stats)
    .pick(rules, NOW)
    .into_iter()
    .filter_map(|track| track.id.clone())
    .collect()
}

fn one(data: &UserData, stats: &ListenStats, condition: Condition) -> Vec<String> {
  let mut found = picked(data, stats, &rules(vec![condition]));
  found.sort();
  found
}

#[test]
fn liked_and_not_liked() {
  let mut data = library(vec![track("a")]);
  data.local_files = vec![track("b")];
  let none = ListenStats::default();
  assert_eq!(one(&data, &none, Condition::Flag(Kind::Liked)), ["a"]);
  assert_eq!(one(&data, &none, Condition::Flag(Kind::NotLiked)), ["b"]);
}

#[test]
fn artist_matches_without_case_nor_accents() {
  let data = library(vec![
    by("a", "Éloïse Márquez"),
    by("b", "The Others"),
    Track {
      artist: None,
      ..track("c")
    },
    by("d", "!!!"),
  ]);
  let none = ListenStats::default();
  let has = |text: &str| Condition::Text(Kind::ArtistContains, text.to_string());
  let lacks = |text: &str| Condition::Text(Kind::ArtistNotContains, text.to_string());
  assert_eq!(one(&data, &none, has("eloise marq")), ["a"]);
  assert_eq!(one(&data, &none, lacks("ELOISE")), ["b", "c", "d"]);
  // A name made of punctuation only is compared as written.
  assert_eq!(one(&data, &none, has("!!!")), ["d"]);
}

#[test]
fn added_dates_cut_on_the_exact_day() {
  let data = library(vec![
    added("a", 3),
    added("b", 7),
    added("c", 8),
    track("d"),
  ]);
  let none = ListenStats::default();
  assert_eq!(
    one(&data, &none, Condition::Number(Kind::AddedWithin, 7)),
    ["a", "b"]
  );
  assert_eq!(
    one(&data, &none, Condition::Number(Kind::AddedBefore, 7)),
    ["c"]
  );
}

#[test]
fn a_track_only_heard_has_no_added_date() {
  let data = library(Vec::new());
  let heard = stats(&[("h", 1, NOW)]);
  assert!(one(&data, &heard, Condition::Number(Kind::AddedWithin, 36_500)).is_empty());
  assert!(one(&data, &heard, Condition::Number(Kind::AddedBefore, 0)).is_empty());
}

#[test]
fn the_oldest_added_date_counts() {
  let mut data = library(vec![added("a", 1)]);
  data.playlists = vec![Playlist {
    id: Some("p".into()),
    tracks: vec![added("a", 30)],
    ..Playlist::default()
  }];
  let none = ListenStats::default();
  assert_eq!(
    one(&data, &none, Condition::Number(Kind::AddedBefore, 7)),
    ["a"]
  );
}

#[test]
fn play_counts_exclude_the_exact_number() {
  let data = library(vec![track("a"), track("b"), track("c"), track("never")]);
  let heard = stats(&[("a", 2, NOW), ("b", 3, NOW), ("c", 4, NOW)]);
  assert_eq!(
    one(&data, &heard, Condition::Number(Kind::PlayedMoreThan, 3)),
    ["c"]
  );
  assert_eq!(
    one(&data, &heard, Condition::Number(Kind::PlayedFewerThan, 3)),
    ["a", "never"]
  );
}

#[test]
fn last_play_cuts_on_the_exact_day_and_never_played_counts_as_old() {
  let data = library(vec![track("a"), track("b"), track("c"), track("never")]);
  let heard = stats(&[
    ("a", 1, NOW - DAY),
    ("b", 1, NOW - 7 * DAY),
    ("c", 1, NOW - 8 * DAY),
  ]);
  assert_eq!(
    one(&data, &heard, Condition::Number(Kind::PlayedWithin, 7)),
    ["a", "b"]
  );
  assert_eq!(
    one(&data, &heard, Condition::Number(Kind::NotPlayedWithin, 7)),
    ["c", "never"]
  );
}

#[test]
fn an_unknown_duration_fills_no_duration_rule() {
  let data = library(vec![
    lasting("short", 119.0),
    lasting("exact", 120.0),
    lasting("long", 121.0),
    track("unknown"),
  ]);
  let none = ListenStats::default();
  assert_eq!(
    one(&data, &none, Condition::Number(Kind::LongerThan, 2)),
    ["long"]
  );
  assert_eq!(
    one(&data, &none, Condition::Number(Kind::ShorterThan, 2)),
    ["short"]
  );
}

#[test]
fn all_rules_or_at_least_one() {
  let mut data = library(vec![lasting("a", 600.0), lasting("b", 60.0)]);
  data.local_files = vec![lasting("c", 600.0)];
  let none = ListenStats::default();
  let mut both = rules(vec![
    Condition::Flag(Kind::Liked),
    Condition::Number(Kind::LongerThan, 5),
  ]);
  assert_eq!(picked(&data, &none, &both), ["a"]);
  both.any = true;
  assert_eq!(picked(&data, &none, &both), ["a", "b", "c"]);
}

#[test]
fn no_rule_an_unknown_one_or_an_empty_text_pick_nothing() {
  let data = library(vec![track("a")]);
  let none = ListenStats::default();
  assert!(picked(&data, &none, &rules(Vec::new())).is_empty());
  let mut future = rules(vec![
    Condition::Flag(Kind::Liked),
    Condition::Unknown(json!({ "kind": "mood-is", "value": "calm" })),
  ]);
  assert!(picked(&data, &none, &future).is_empty());
  future.any = true;
  assert!(picked(&data, &none, &future).is_empty());
  let blank = rules(vec![Condition::Text(Kind::ArtistContains, "  ".into())]);
  assert!(picked(&data, &none, &blank).is_empty());
  // An incomplete line is ignored beside a complete one.
  let mixed = rules(vec![
    Condition::Text(Kind::ArtistContains, String::new()),
    Condition::Flag(Kind::Liked),
  ]);
  assert_eq!(picked(&data, &none, &mixed), ["a"]);
}

#[test]
fn every_sort_keeps_the_reserve_order_on_ties() {
  let tagged = |id: &str, title: &str, artist: &str, days: i64| Track {
    title: Some(title.to_string()),
    artist: Some(artist.to_string()),
    ..added(id, days)
  };
  let data = library(vec![
    tagged("a", "delta", "Émile", 2),
    tagged("b", "Alpha", "zoe", 1),
    tagged("c", "Écho", "Anna", 3),
    Track {
      title: Some("alpha".into()),
      artist: Some("anna".into()),
      ..track("d")
    },
  ]);
  let heard = stats(&[("a", 5, NOW - 10), ("b", 1, NOW - 30), ("c", 5, NOW - 20)]);
  let sorted = |sort| {
    let mut all = rules(vec![Condition::Flag(Kind::Liked)]);
    all.sort = sort;
    picked(&data, &heard, &all)
  };
  assert_eq!(sorted(RuleSort::AddedDesc), ["b", "a", "c", "d"]);
  assert_eq!(sorted(RuleSort::AddedAsc), ["c", "a", "b", "d"]);
  assert_eq!(sorted(RuleSort::MostPlayed), ["a", "c", "b", "d"]);
  assert_eq!(sorted(RuleSort::LastPlayed), ["a", "c", "b", "d"]);
  assert_eq!(sorted(RuleSort::LongestUnplayed), ["d", "b", "c", "a"]);
  assert_eq!(sorted(RuleSort::Title), ["b", "d", "a", "c"]);
  assert_eq!(sorted(RuleSort::Artist), ["c", "d", "a", "b"]);
}

#[test]
fn the_limit_applies_after_the_sort() {
  let data = library(vec![added("a", 3), added("b", 1), added("c", 2)]);
  let mut all = rules(vec![Condition::Flag(Kind::Liked)]);
  all.limit = Some(2);
  assert_eq!(picked(&data, &ListenStats::default(), &all), ["b", "c"]);
}

#[test]
fn the_reserve_holds_each_track_once_and_the_first_source_wins() {
  let renamed = |id: &str, title: &str| Track {
    title: Some(title.to_string()),
    ..track(id)
  };
  let mut data = library(vec![renamed("a", "from likes")]);
  data.playlists = vec![Playlist {
    id: Some("p".into()),
    tracks: vec![renamed("a", "from playlist"), track("b")],
    ..Playlist::default()
  }];
  data.local_files = vec![track("c")];
  data.history = vec![track("d"), renamed("b", "from history")];
  let heard = stats(&[("a", 1, NOW), ("e", 1, NOW)]);
  let reserve = Reserve::new(&data, &heard);
  let mut any = rules(vec![
    Condition::Flag(Kind::Liked),
    Condition::Flag(Kind::NotLiked),
  ]);
  any.any = true;
  any.sort = RuleSort::MostPlayed;
  let titles: Vec<&str> = reserve
    .pick(&any, NOW)
    .into_iter()
    .filter_map(|track| track.title.as_deref())
    .collect();
  assert_eq!(
    titles,
    ["from likes", "Heard e", "Song b", "Song c", "Song d"]
  );
}

#[test]
fn a_rename_reaches_a_track_known_from_the_listens_only() {
  let mut data = library(Vec::new());
  data
    .track_renames
    .insert("ytmusic:h".into(), json!({ "title": "Better" }));
  let heard = stats(&[("h", 1, NOW)]);
  let reserve = Reserve::new(&data, &heard);
  let found = reserve.pick(&rules(vec![Condition::Flag(Kind::NotLiked)]), NOW);
  assert_eq!(found[0].title.as_deref(), Some("Better"));
}

#[test]
fn blocked_tracks_are_left_out() {
  let mut data = library(vec![track("a"), by("b", "Loud")]);
  data.history = vec![track("c")];
  data.blocked_artists = vec!["loud".into()];
  data.blocked_tracks = vec![BlockedTrack {
    id: Some("c".into()),
    ..BlockedTrack::default()
  }];
  let mut any = rules(vec![
    Condition::Flag(Kind::Liked),
    Condition::Flag(Kind::NotLiked),
  ]);
  any.any = true;
  assert_eq!(picked(&data, &ListenStats::default(), &any), ["a"]);
}

fn smart(id: &str, conditions: Vec<Condition>, tracks: Vec<Track>) -> Playlist {
  Playlist {
    id: Some(id.to_string()),
    name: Some(id.to_string()),
    tracks,
    rules: Some(rules(conditions)),
    ..Playlist::default()
  }
}

#[test]
fn a_smart_playlist_never_feeds_another() {
  let mut data = library(vec![track("a")]);
  let any = vec![Condition::Flag(Kind::NotLiked)];
  data.playlists = vec![
    smart(
      "first",
      vec![Condition::Flag(Kind::Liked)],
      vec![track("stale")],
    ),
    smart("second", any, Vec::new()),
  ];
  assert_eq!(refresh(&mut data, &ListenStats::default(), NOW), [0]);
  let ids = |at: usize| -> Vec<&str> {
    data.playlists[at]
      .tracks
      .iter()
      .filter_map(|track| track.id.as_deref())
      .collect()
  };
  assert_eq!(ids(0), ["a"]);
  assert!(ids(1).is_empty());
}

#[test]
fn a_refresh_reports_only_a_list_that_moved() {
  let mut data = library(vec![track("a")]);
  assert!(refresh(&mut data, &ListenStats::default(), NOW).is_empty());
  data.playlists = vec![smart("s", vec![Condition::Flag(Kind::Liked)], Vec::new())];
  assert_eq!(refresh(&mut data, &ListenStats::default(), NOW), [0]);
  assert!(refresh(&mut data, &ListenStats::default(), NOW).is_empty());
  data.favorites[0].title = Some("New title".into());
  assert_eq!(refresh(&mut data, &ListenStats::default(), NOW), [0]);
  assert_eq!(data.playlists[0].tracks, data.favorites);
}

#[test]
fn rules_are_read_and_written_back() {
  let written = json!({
    "any": false,
    "conditions": [
      { "kind": "played-more-than", "value": 10 },
      { "kind": "artist-contains", "value": "band" },
      { "kind": "liked" }
    ],
    "limit": 100,
    "sort": "added-desc"
  });
  let read = Rules::from_value(written.clone()).expect("an object");
  assert_eq!(
    read.conditions,
    [
      Condition::Number(Kind::PlayedMoreThan, 10),
      Condition::Text(Kind::ArtistContains, "band".into()),
      Condition::Flag(Kind::Liked),
    ]
  );
  assert_eq!(read.limit, Some(100));
  assert_eq!(serde_json::to_value(&read).unwrap(), written);
}

#[test]
fn every_kind_and_every_sort_round_trip() {
  for kind in Kind::ALL {
    let condition = match kind.takes() {
      Takes::Nothing => Condition::Flag(kind),
      Takes::Text => Condition::Text(kind, "x".into()),
      Takes::Days | Takes::Times | Takes::Minutes => Condition::Number(kind, 1),
    };
    for sort in RuleSort::ALL {
      let mut all = rules(vec![condition.clone()]);
      all.sort = sort;
      let read = Rules::from_value(serde_json::to_value(&all).unwrap()).unwrap();
      assert_eq!(read, all);
    }
  }
}

#[test]
fn what_a_newer_version_wrote_is_kept() {
  let written = json!({
    "any": true,
    "conditions": [{ "kind": "mood-is", "value": "calm", "strength": 2 }],
    "sort": "by-mood",
    "color": "blue"
  });
  let read = Rules::from_value(written.clone()).unwrap();
  assert!(read.from_newer_version());
  assert_eq!(serde_json::to_value(&read).unwrap(), written);
}

#[test]
fn hostile_values_are_bounded_and_never_panic() {
  let long = "é".repeat(500);
  let mut conditions = vec![
    json!({ "kind": "artist-contains", "value": long }),
    json!({ "kind": "added-within", "value": u64::MAX }),
    json!({ "kind": "played-more-than", "value": 5_000_000 }),
    json!({ "kind": "longer-than", "value": 1e300 }),
    json!({ "kind": "shorter-than", "value": -4 }),
    json!({ "kind": "played-within", "value": "soon" }),
    json!({ "kind": 3 }),
    json!(null),
  ];
  conditions.extend((0..40).map(|_| json!({ "kind": "liked" })));
  let read = Rules::from_value(json!({
    "any": "yes",
    "conditions": conditions,
    "limit": u64::MAX,
    "sort": 12
  }))
  .unwrap();
  assert!(!read.any);
  assert_eq!(read.conditions.len(), MAX_CONDITIONS);
  assert_eq!(read.limit, Some(MAX_LIMIT));
  assert_eq!(read.sort, RuleSort::AddedDesc);
  let Condition::Text(_, text) = &read.conditions[0] else {
    panic!("a text");
  };
  assert_eq!(text.chars().count(), MAX_TEXT);
  assert_eq!(
    read.conditions[1],
    Condition::Number(Kind::AddedWithin, MAX_DAYS)
  );
  assert_eq!(
    read.conditions[2],
    Condition::Number(Kind::PlayedMoreThan, MAX_PLAYS)
  );
  assert_eq!(
    read.conditions[3],
    Condition::Number(Kind::LongerThan, MAX_MINUTES)
  );
  assert!(
    read.conditions[4..8]
      .iter()
      .all(|c| matches!(c, Condition::Unknown(_)))
  );
  assert_eq!(
    Rules::from_value(json!({ "limit": 0 })).unwrap().limit,
    Some(1)
  );
  assert_eq!(
    Rules::from_value(json!({ "limit": "3" })).unwrap().limit,
    None
  );
  assert!(
    Rules::from_value(json!({ "conditions": "all" }))
      .unwrap()
      .conditions
      .is_empty()
  );
  for value in [json!(null), json!(true), json!(3), json!("x"), json!([1])] {
    assert!(Rules::from_value(value).is_none());
  }
}

#[test]
fn ten_thousand_tracks_and_five_rules_stay_linear() {
  let tracks: Vec<Track> = (0..10_000)
    .map(|n| Track {
      duration: Some(f64::from(n % 600 + 1)),
      added_at: Some(NOW - i64::from(n) * 60_000),
      ..track(&format!("t{n}"))
    })
    .collect();
  let mut data = library(tracks[..5_000].to_vec());
  data.playlists = vec![
    Playlist {
      id: Some("p".into()),
      tracks: tracks[5_000..].to_vec(),
      ..Playlist::default()
    },
    smart(
      "s",
      vec![
        Condition::Text(Kind::ArtistContains, "band".into()),
        Condition::Text(Kind::ArtistNotContains, "nobody".into()),
        Condition::Number(Kind::AddedWithin, 30),
        Condition::Number(Kind::PlayedFewerThan, 3),
        Condition::Number(Kind::LongerThan, 1),
      ],
      Vec::new(),
    ),
  ];
  let started = Instant::now();
  assert_eq!(refresh(&mut data, &ListenStats::default(), NOW), [1]);
  let first = started.elapsed();
  let started = Instant::now();
  assert!(refresh(&mut data, &ListenStats::default(), NOW).is_empty());
  println!(
    "10 000 tracks, 5 rules: {first:?}, unchanged: {:?}",
    started.elapsed()
  );
  assert!(first.as_secs_f64() < 1.0, "{first:?}");
}

fn file_data() -> UserData {
  let mut data = library(vec![track("a")]);
  data.playlists = vec![
    Playlist {
      id: Some("p".into()),
      name: Some("Plain".into()),
      tracks: vec![track("kept")],
      ..Playlist::default()
    },
    smart("s", vec![Condition::Flag(Kind::Liked)], Vec::new()),
  ];
  assert_eq!(refresh(&mut data, &ListenStats::default(), NOW), [1]);
  data
}

fn read_back(playlists: Value) -> UserData {
  let dir = TempDir::new("app-rules");
  let path = dir.join("user-data.json");
  std::fs::write(
    &path,
    json!({ "version": 2, "playlists": playlists }).to_string(),
  )
  .unwrap();
  UserData::load_or_import(&path, &LegacyStorage::default(), NOW)
}

#[test]
fn the_tracks_of_a_smart_playlist_are_not_written() {
  let data = file_data();
  let dir = TempDir::new("app-rules");
  let path = dir.join("user-data.json");
  data.save(&path).unwrap();
  let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
  assert_eq!(written["playlists"][0]["tracks"][0]["id"], "kept");
  assert_eq!(written["playlists"][1]["tracks"], json!([]));
  assert_eq!(
    written["playlists"][1]["rules"]["conditions"][0]["kind"],
    "liked"
  );
  assert!(written["playlists"][0].get("rules").is_none());
  // Writing leaves the memory alone.
  assert_eq!(data.playlists[1].tracks, [track("a")]);
  let mut read = UserData::load_or_import(&path, &LegacyStorage::default(), NOW);
  assert_eq!(read.playlists[1].rules, data.playlists[1].rules);
  assert!(read.playlists[1].tracks.is_empty());
  assert_eq!(refresh(&mut read, &ListenStats::default(), NOW), [1]);
  assert_eq!(read.playlists[1].tracks, data.playlists[1].tracks);
}

#[test]
fn an_account_export_writes_no_computed_track() {
  let entries = file_data().to_legacy_entries();
  let playlists: Value =
    serde_json::from_str(entries["devsize_playlists"].as_str().unwrap()).unwrap();
  assert_eq!(playlists[0]["tracks"][0]["id"], "kept");
  assert_eq!(playlists[1]["tracks"], json!([]));
  assert!(playlists[1]["rules"].is_object());
}

#[test]
fn an_older_version_sees_an_empty_list_and_keeps_the_rules() {
  #[derive(Deserialize)]
  struct Before {
    tracks: Vec<Track>,
    #[serde(flatten)]
    extra: Map<String, Value>,
  }
  let written = serde_json::to_value(file_data()).unwrap();
  let before: Before = serde_json::from_value(written["playlists"][1].clone()).unwrap();
  assert!(before.tracks.is_empty());
  assert_eq!(before.extra["rules"]["conditions"][0]["kind"], "liked");
}

#[test]
fn tracks_added_by_an_older_version_end_the_rules() {
  let data = read_back(json!([{
    "id": "s",
    "name": "Smart",
    "rules": { "conditions": [{ "kind": "liked" }] },
    "tracks": [{ "id": "added" }]
  }]));
  assert_eq!(data.playlists[0].rules, None);
  assert_eq!(data.playlists[0].tracks[0].id.as_deref(), Some("added"));
  assert!(data.playlists[0].extra.get("rules").is_none());
}

#[test]
fn an_import_from_riff_reads_the_rules_the_same_way() {
  let dir = TempDir::new("app-rules");
  let path = dir.join("storage.json");
  let playlists = json!([
    { "id": "s", "rules": { "conditions": [{ "kind": "liked" }] }, "tracks": [] },
    { "id": "t", "rules": { "conditions": [{ "kind": "liked" }] }, "tracks": [{ "id": "added" }] }
  ]);
  std::fs::write(
    &path,
    json!({ "devsize_playlists": playlists.to_string() }).to_string(),
  )
  .unwrap();
  let data = UserData::imported_from(&LegacyStorage::open(&path), NOW);
  assert!(data.playlists[0].rules.is_some());
  assert!(data.playlists[1].rules.is_none());
}

#[test]
fn rules_that_are_not_an_object_make_an_ordinary_playlist() {
  let data = read_back(json!([
    { "id": "a", "rules": "liked", "tracks": [{ "id": "x" }] },
    { "id": "b", "rules": null },
    { "id": "c", "rules": { "conditions": [{ "kind": "mood-is" }], "limit": -3 } }
  ]));
  assert_eq!(data.playlists.len(), 3);
  assert!(data.playlists[0].rules.is_none() && data.playlists[1].rules.is_none());
  assert_eq!(data.playlists[0].tracks.len(), 1);
  let written = serde_json::to_value(&data).unwrap();
  assert_eq!(
    written["playlists"][2]["rules"]["conditions"][0]["kind"],
    "mood-is"
  );
}

#[test]
fn a_rename_reaches_a_local_file() {
  let mut data = library(Vec::new());
  data.local_files = vec![track("l")];
  // The liked tracks, the playlists and the history were rewritten by the rename, not the local files.
  let id = track("l").canonical_id(&data.platform);
  data
    .track_renames
    .insert(id, json!({ "title": "Better", "artist": "Band" }));
  let none = ListenStats::default();
  let reserve = Reserve::new(&data, &none);
  let found = reserve.pick(&rules(vec![Condition::Flag(Kind::NotLiked)]), NOW);
  assert_eq!(found[0].title.as_deref(), Some("Better"));
}
