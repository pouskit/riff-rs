use super::*;
use iced::futures::executor::block_on;
use std::cell::Cell;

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

#[test]
fn the_row_holds_24_songs_and_no_like_among_the_discoveries() {
  let data = library();
  let calls = Cell::new(0);
  let mixes = block_on(job(&data).run(|body| {
    let index = calls.replace(calls.get() + 1);
    assert!(body.contains("\"youtubeOnly\":true"));
    let mut page = vec![data.favorites[0].clone()];
    let mut remix = data.favorites[1].clone();
    remix.id = Some("remixremix0".to_string());
    remix.title = Some(format!("{} (Radio Edit)", remix.title_text()));
    page.push(remix);
    page.extend(tracks(&format!("r{index}-"), 5));
    async move { page }
  }));
  assert_eq!(calls.get(), 6);
  assert_eq!(mixes.tracks.len(), SONG_MIX_MAX);
  assert_eq!(mixes.source.as_deref(), Some("local"));
  for column in mixes.tracks.chunks(4) {
    assert!(column[1..].iter().all(|track| !data.is_favorite(track)));
    assert!(
      column[1..]
        .iter()
        .all(|track| track.title_text().starts_with("Song r"))
    );
  }
}

#[test]
fn two_songs_per_artist_at_most() {
  let data = library();
  let mixes = block_on(job(&data).run(|_| {
    let page: Vec<Track> = (0..20)
      .map(|index| track(&format!("z{index}"), "Everywhere"))
      .collect();
    async move { page }
  }));
  let count = mixes
    .tracks
    .iter()
    .filter(|track| track.artist.as_deref() == Some("Everywhere"))
    .count();
  assert_eq!(count, 2);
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
