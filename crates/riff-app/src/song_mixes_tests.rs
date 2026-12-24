use super::*;
use crate::user_data::StarterArtist;
use iced::futures::executor::block_on;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

const NOW: i64 = 1_800_000_000_000;
const DAY_MS: i64 = 86_400_000;

fn track(name: &str, artist: &str) -> Track {
  Track {
    id: Some(format!("{name:x<11}")),
    title: Some(format!("Song {name}")),
    artist: Some(artist.to_string()),
    platform: Some("youtube".to_string()),
    ..Track::default()
  }
}

fn tracks(prefix: &str, count: usize) -> Vec<Track> {
  (0..count)
    .map(|index| {
      track(
        &format!("{prefix}{index}"),
        &format!("{prefix} artist {index}"),
      )
    })
    .collect()
}

fn library() -> UserData {
  let dated = |tracks: Vec<Track>, days: i64| -> Vec<Track> {
    tracks
      .into_iter()
      .map(|track| Track {
        added_at: Some(NOW - days * DAY_MS),
        played_at: Some(NOW - days * DAY_MS),
        ..track
      })
      .collect()
  };
  let mut favorites = dated(tracks("new", 4), 1);
  favorites.extend(dated(tracks("old", 4), 60));
  UserData {
    favorites,
    history: dated(tracks("heard", 4), 1),
    ..UserData::default()
  }
}

fn seeds(data: &UserData, stats: &ListenStats, day: &str, refresh: i64) -> Vec<Track> {
  let rules = Rules::new(data, stats, &data.wave_avoid(NOW));
  choose_seeds(data, stats, &rules, day, refresh, NOW)
}

fn starting(seeds: &[Track], prefix: &str) -> usize {
  seeds
    .iter()
    .filter(|track| track.title_text().starts_with(&format!("Song {prefix}")))
    .count()
}

#[test]
fn seeds_come_from_the_three_origins() {
  let seeds = seeds(&library(), &ListenStats::default(), "2027-01-15", 0);
  assert_eq!(seeds.len(), 6);
  assert_eq!(starting(&seeds, "heard"), 2);
  assert!(starting(&seeds, "old") >= 2);
  assert!(starting(&seeds, "new") >= 1);
}

#[test]
fn a_song_of_the_stats_not_heard_for_a_month_can_be_a_seed() {
  let mut stats = ListenStats::default();
  stats.record_play(&track("gone", "Gone"), "ytmusic", NOW - 40 * DAY_MS);
  let found = seeds(&UserData::default(), &stats, "2027-01-15", 0);
  assert_eq!(starting(&found, "gone"), 1);
}

#[test]
fn one_seed_per_artist_and_none_blocked_skipped_or_without_video_id() {
  let mut data = UserData {
    favorites: vec![
      track("a", "Same"),
      track("b", "Same"),
      track("c", "Blocked"),
      track("d", "Skipped"),
      Track {
        id: Some("dz_1".to_string()),
        ..track("e", "Deezer")
      },
    ],
    ..UserData::default()
  };
  data.blocked_artists = vec!["Blocked".to_string()];
  let mut stats = ListenStats::default();
  stats.record_skip(&track("d", "Skipped"), "ytmusic", NOW);
  assert_eq!(seeds(&data, &stats, "2027-01-15", 0).len(), 2);
  stats.record_skip(&track("d", "Skipped"), "ytmusic", NOW);
  let found = seeds(&data, &stats, "2027-01-15", 0);
  assert_eq!(found.len(), 1);
  assert_eq!(found[0].artist.as_deref(), Some("Same"));
}

#[test]
fn the_draw_is_stable_for_a_day_and_changes_with_it_or_a_refresh() {
  let data = library();
  let stats = ListenStats::default();
  let first = seeds(&data, &stats, "2027-01-15", 0);
  assert_eq!(seeds(&data, &stats, "2027-01-15", 0), first);
  assert!((1..8).any(|refresh| seeds(&data, &stats, "2027-01-15", refresh) != first));
  assert!((16..24).any(|day| seeds(&data, &stats, &format!("2027-01-{day}"), 0) != first));
}

#[test]
fn an_empty_library_has_no_seed() {
  assert!(
    seeds(
      &UserData::default(),
      &ListenStats::default(),
      "2027-01-15",
      0
    )
    .is_empty()
  );
}

fn job(data: &UserData) -> Job {
  let stats = ListenStats::default();
  let avoid = data.wave_avoid(NOW);
  let rules = Rules::new(data, &stats, &avoid);
  let seeds = choose_seeds(data, &stats, &rules, "2027-01-15", 0, NOW);
  Job {
    token: 1,
    day: "2027-01-15".to_string(),
    refresh: 0,
    seeds,
    avoid,
    rules,
  }
}

fn artist_counts(tracks: &[Track]) -> HashMap<&str, usize> {
  let mut counts = HashMap::new();
  for track in tracks {
    *counts
      .entry(track.artist.as_deref().unwrap_or(""))
      .or_default() += 1;
  }
  counts
}

#[test]
fn the_row_holds_only_discoveries_four_a_seed_with_their_reason() {
  let data = library();
  let calls = Cell::new(0);
  let job = job(&data);
  let seeds = job.seeds.clone();
  let mixes = block_on(job.run(|body| {
    let index = calls.replace(calls.get() + 1);
    assert!(body.contains("\"youtubeOnly\":true"));
    assert!(body.contains("\"artistFallback\":true"));
    let mut page = seeds.clone();
    page.push(data.favorites[0].clone());
    let mut remix = data.favorites[1].clone();
    remix.id = Some("remixremix0".to_string());
    remix.title = Some(format!("{} (Radio Edit)", remix.title_text()));
    page.push(remix);
    page.extend(tracks(&format!("r{index}-"), 6));
    async move { page }
  }));
  assert_eq!(calls.get(), 6);
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert_eq!(mixes.source.as_deref(), Some("local"));
  assert_eq!(mixes.because.len(), SONG_MIX_MAX);
  for (column, seed) in mixes.tracks.chunks(4).zip(&seeds) {
    for track in column {
      assert!(track.title_text().starts_with("Song r"));
      let reason = mixes.because.get(track.id.as_deref().unwrap());
      assert_eq!(reason, seed.artist.as_ref());
    }
  }
}

#[test]
fn three_seeds_share_the_row_with_three_songs_an_artist_at_most() {
  let data = UserData {
    favorites: tracks("new", 3),
    ..UserData::default()
  };
  let calls = Cell::new(0);
  let mixes = block_on(job(&data).run(|_| {
    let index = calls.replace(calls.get() + 1);
    let mut page: Vec<Track> = (0..6)
      .map(|n| track(&format!("z{index}{n}"), "Everywhere"))
      .collect();
    page.extend(tracks(&format!("p{index}-"), 10));
    async move { page }
  }));
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert_eq!(artist_counts(&mixes.tracks)["Everywhere"], 3);
  assert!(artist_counts(&mixes.tracks).values().all(|&n| n <= 3));
  let mut reasons: HashMap<&str, usize> = HashMap::new();
  for track in &mixes.tracks {
    let reason = &mixes.because[track.id.as_deref().unwrap()];
    *reasons.entry(reason).or_default() += 1;
  }
  assert_eq!(reasons.len(), 3);
  assert!(reasons.values().all(|&n| n == 8), "{reasons:?}");
}

#[test]
fn any_number_of_seeds_fills_whole_columns() {
  for (count, wanted) in [
    (1, vec![24]),
    (2, vec![12, 12]),
    (4, vec![8, 8, 4, 4]),
    (5, vec![8, 4, 4, 4, 4]),
    (6, vec![4; 6]),
  ] {
    let data = UserData {
      favorites: tracks("new", count),
      ..UserData::default()
    };
    let job = job(&data);
    let seeds = job.seeds.clone();
    let calls = Cell::new(0);
    let mixes = block_on(job.run(|_| {
      let page = tracks(&format!("p{}-", calls.replace(calls.get() + 1)), 25);
      async move { page }
    }));
    let found: Vec<usize> = seeds
      .iter()
      .map(|seed| {
        let reasons = mixes.because.values();
        reasons
          .filter(|reason| Some(*reason) == seed.artist.as_ref())
          .count()
      })
      .collect();
    assert_eq!(found, wanted, "{count} seeds");
  }
}

#[test]
fn a_cover_of_a_like_stays_out_of_the_row() {
  let mut data = library();
  data.favorites[0].title = Some("Get Lucky".to_string());
  data.favorites[0].artist = Some("Daft Punk".to_string());
  let mixes = block_on(job(&data).run(|_| {
    let mut cover = track("cover", "Tribute");
    cover.title = Some("Get Lucky".to_string());
    let mut named = track("named", "Somebody");
    named.title = Some("Get Lucky (Daft Punk cover)".to_string());
    let mut page = vec![cover, named];
    page.extend(tracks("ok", 4));
    async move { page }
  }));
  assert!(!mixes.tracks.is_empty());
  assert!(
    mixes
      .tracks
      .iter()
      .all(|track| track.title_text().starts_with("Song ok"))
  );
}

#[test]
fn discovery_mode_leaves_the_favorite_artists_out() {
  let mut data = library();
  let page = || {
    let mut page = vec![
      track("same", "new artist 0"),
      track("both", "x & old artist 1"),
    ];
    page.extend(tracks("fresh", 2));
    page
  };
  let found = |data: &UserData| {
    let mixes = block_on(job(data).run(|_| {
      let page = page();
      async move { page }
    }));
    mixes
      .tracks
      .iter()
      .filter(|track| !track.title_text().starts_with("Song fresh"))
      .count()
  };
  assert_eq!(found(&data), 2);
  data.discovery = true;
  assert_eq!(found(&data), 0);
}

fn reasons(names: &[(&str, &[&str])]) -> BTreeMap<String, String> {
  names
    .iter()
    .flat_map(|(artist, ids)| {
      ids
        .iter()
        .map(|id| (format!("{id:x<11}"), (*artist).to_string()))
    })
    .collect()
}

#[test]
fn the_columns_hold_four_songs_of_one_seed() {
  let mut row = tracks("t", 10);
  let because = reasons(&[
    ("Justice", &["t0", "t1", "t2", "t3", "t4", "t5"]),
    ("Air", &["t6", "t7", "t8", "t9"]),
  ]);
  assert_eq!(
    columns(&row, &because),
    [
      (0..4, Some("Justice")),
      (4..6, Some("Justice")),
      (6..10, Some("Air"))
    ]
  );
  // A blocked song leaves: its column closes up.
  row.remove(1);
  assert_eq!(
    columns(&row, &because),
    [
      (0..4, Some("Justice")),
      (4..5, Some("Justice")),
      (5..9, Some("Air"))
    ]
  );
  // The row of the account, or a file written before the reasons.
  assert_eq!(
    columns(&row, &BTreeMap::new()),
    [(0..4, None), (4..8, None), (8..9, None)]
  );
  assert!(columns(&[], &because).is_empty());
}

#[test]
fn two_failures_in_a_row_stop_the_requests() {
  let calls = Cell::new(0);
  let mixes = block_on(job(&library()).run(|_| {
    calls.set(calls.get() + 1);
    async { Vec::new() }
  }));
  assert_eq!(calls.get(), 2);
  assert!(mixes.tracks.is_empty());
}

#[test]
fn a_song_left_early_since_its_last_listen_is_not_a_recent_seed() {
  let data = library();
  let mut stats = ListenStats::default();
  assert!(starting(&seeds(&data, &stats, "2026-12-22", 0), "heard") > 0);
  for track in &data.history {
    stats.record_skip(track, &data.platform, NOW);
  }
  assert_eq!(starting(&seeds(&data, &stats, "2026-12-22", 0), "heard"), 0);
}

#[test]
fn a_song_skipped_lately_is_not_forgotten() {
  let data = UserData::default();
  let song = track("old", "someone");
  let mut stats = ListenStats::default();
  stats.record_play(&song, &data.platform, NOW - 40 * DAY_MS);
  assert_eq!(seeds(&data, &stats, "2026-12-22", 0).len(), 1);
  stats.record_skip(&song, &data.platform, NOW - DAY_MS);
  assert!(seeds(&data, &stats, "2026-12-22", 0).is_empty());
}

const ARTIST_RADIO: &str =
  include_str!("../../riff-core/tests/fixtures/ytm_next_radio_artist.json");

fn starter(n: u8) -> StarterArtist {
  StarterArtist {
    ytm_id: format!("UCstarter{n:015}"),
    name: format!("Starter {n} & Friends"),
    avatar: None,
  }
}

fn beginner(count: u8) -> UserData {
  UserData {
    starter_artists: (1..=count).map(starter).collect(),
    ..UserData::default()
  }
}

fn listened(plays: u64) -> ListenStats {
  let mut stats = ListenStats::default();
  stats.tracks.insert(
    "youtube:counted0000".to_string(),
    crate::listen_stats::Stat {
      plays,
      ..Default::default()
    },
  );
  stats
}

fn names(seeds: &[Track]) -> Vec<&str> {
  seeds
    .iter()
    .filter_map(|track| track.artist.as_deref())
    .collect()
}

#[test]
fn a_chosen_artist_is_a_seed_until_thirty_listens() {
  let data = beginner(3);
  let chosen = seeds(&data, &listened(29), "2027-01-15", 0);
  assert_eq!(
    names(&chosen),
    [
      "Starter 1 & Friends",
      "Starter 2 & Friends",
      "Starter 3 & Friends"
    ]
  );
  assert_eq!(chosen[0].id, None);
  assert_eq!(chosen[0].extra["artistId"], starter(1).ytm_id);
  assert!(seeds(&data, &listened(30), "2027-01-15", 0).is_empty());
}

#[test]
fn chosen_artists_come_first_then_the_usual_seeds() {
  let data = UserData {
    starter_artists: vec![starter(1)],
    ..library()
  };
  let chosen = seeds(&data, &listened(29), "2027-01-15", 0);
  assert_eq!(chosen.len(), 6);
  assert_eq!(chosen[0].artist.as_deref(), Some("Starter 1 & Friends"));
  assert!(chosen[1..].iter().all(|track| track.id.is_some()));
  assert_eq!(
    seeds(&data, &listened(30), "2027-01-15", 0),
    seeds(&library(), &listened(30), "2027-01-15", 0)
  );
}

#[test]
fn a_chosen_artist_blocked_since_is_no_seed() {
  let mut data = beginner(2);
  data.blocked_artists = vec!["starter 1 & friends".to_string()];
  let chosen = seeds(&data, &ListenStats::default(), "2027-01-15", 0);
  assert_eq!(names(&chosen), ["Starter 2 & Friends"]);
}

#[test]
fn only_a_chosen_artist_is_asked_by_id() {
  let mut data = UserData {
    starter_artists: vec![starter(1)],
    ..library()
  };
  // An imported track may carry the key: its song radio is still the one asked.
  for track in data.favorites.iter_mut().chain(&mut data.history) {
    track
      .extra
      .insert("artistId".to_string(), json!(starter(2).ytm_id));
  }
  let job = job(&data);
  let bodies: Vec<String> = job
    .seeds
    .iter()
    .map(|seed| job.body(seed).to_string())
    .collect();
  assert!(bodies[0].contains(&format!("\"artistId\":\"{}\"", starter(1).ytm_id)));
  assert!(bodies[0].contains("\"limit\":50"));
  assert!(bodies[1..].iter().all(|body| body.contains("\"limit\":25")));
  assert!(bodies.len() > 1);
  assert!(bodies[1..].iter().all(|body| !body.contains("artistId")));
}

fn radio_fixture() -> Vec<Track> {
  let doc = serde_json::from_str(ARTIST_RADIO).expect("fixture JSON");
  riff_core::services::ytm_radio::parse_ytm_radio(&doc)
    .0
    .into_iter()
    .map(|item| serde_json::from_value(item).expect("track"))
    .collect()
}

#[test]
fn one_chosen_artist_fills_the_row_from_a_real_radio() {
  let mixes = block_on(job(&beginner(1)).run(|_| async { radio_fixture() }));
  assert!(mixes.tracks.len() >= SONG_MIX_MIN, "{}", mixes.tracks.len());
  assert!(
    mixes
      .because
      .values()
      .all(|name| name == "Starter 1 & Friends"),
    "the whole name, as chosen"
  );
}

#[test]
fn three_chosen_artists_share_the_row_in_whole_columns() {
  let calls = Cell::new(0);
  let mixes = block_on(job(&beginner(3)).run(|_| {
    let page = tracks(&format!("p{}-", calls.replace(calls.get() + 1)), 25);
    async move { page }
  }));
  assert_eq!(calls.get(), 3, "one radio an artist");
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  let columns = columns(&mixes.tracks, &mixes.because);
  assert!(columns.iter().all(|(range, _)| range.len() == COLUMN));
  for n in 1..=3 {
    let name = starter(n).name;
    assert_eq!(
      columns
        .iter()
        .filter(|(_, reason)| *reason == Some(name.as_str()))
        .count(),
      2
    );
  }
}

#[test]
fn a_refresh_shows_other_songs_of_the_same_artists() {
  let row = |refresh| {
    let job = Job {
      refresh,
      ..job(&beginner(3))
    };
    let calls = Cell::new(0);
    let mixes = block_on(job.run(|_| {
      let page = tracks(&format!("p{}-", calls.replace(calls.get() + 1)), 25);
      async move { page }
    }));
    mixes.tracks
  };
  let (first, second, third) = (row(0), row(1), row(2));
  // The first row starts at the songs closest to each artist.
  let ids = |row: &[Track]| -> Vec<_> { row.iter().filter_map(|track| track.id.clone()).collect() };
  assert_eq!(ids(&first)[..2], ids(&tracks("p0-", 25))[..2],);
  assert_ne!(first, second);
  assert_ne!(second, third);
  assert_eq!(first, row(0));
}
