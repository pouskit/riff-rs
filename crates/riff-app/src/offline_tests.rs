use super::*;
use crate::test_temp::TempDir;

const VIDEO: &str = "dQw4w9WgXcQ";

fn saved(file: &str) -> Saved {
  Saved {
    file: file.to_string(),
    bytes: 70_000,
    cover: None,
  }
}

fn file(content: &str) -> (TempDir, PathBuf) {
  let dir = TempDir::new("offline");
  let path = dir.join(FILE_NAME);
  std::fs::write(&path, content).expect("write");
  (dir, path)
}

fn save(index: &Index, path: &Path) {
  let store = Store::for_path(path);
  store
    .write(store.generation(), &index.to_json())
    .expect("write");
}

#[test]
fn a_video_keeps_its_id_and_everything_else_is_hashed() {
  let track = |platform: &str, id: &str| Track {
    id: Some(id.to_string()),
    platform: Some(platform.to_string()),
    ..Track::default()
  };
  let video = key_of(&track("youtube", VIDEO), "ytmusic");
  assert_eq!(stem_of(&video), VIDEO);
  let mut chosen = track("deezer", "123");
  chosen.set_chosen_video(Some(VIDEO));
  assert_eq!(key_of(&chosen, "ytmusic"), video, "one file for one video");
  // A SoundCloud ID of eleven digits is not a video.
  let soundcloud = stem_of(&key_of(&track("soundcloud", "12345678901"), "ytmusic"));
  assert!(
    soundcloud.starts_with("o_") && soundcloud.len() == 18,
    "{soundcloud}"
  );
}

#[test]
fn what_is_written_is_read_back() {
  let dir = TempDir::new("offline");
  let path = dir.join(FILE_NAME);
  let mut index = Index::load(&path, 1);
  assert_eq!(index, Index::default());
  let key = format!("ytmusic:{VIDEO}");
  let mut entry = saved(&format!("{VIDEO}.m4a"));
  entry.cover = Some(cover_name("https://x/cover.jpg"));
  index.tracks.insert(key, entry);
  let other = "soundcloud:42".to_string();
  index
    .tracks
    .insert(other.clone(), saved(&format!("{}.mp3", stem_of(&other))));
  for (n, reason) in Reason::ALL.into_iter().enumerate() {
    let at = n as u64;
    index
      .missed
      .insert(format!("deezer:{n}"), Missed { reason, at });
  }
  save(&index, &path);
  assert_eq!(Index::load(&path, 2), index);
  assert_eq!(index.bytes(), 140_000);
}

#[test]
fn a_hostile_index_never_names_a_file_outside_the_tracks_folder() {
  let good = format!("{VIDEO}.m4a");
  let key = format!("ytmusic:{VIDEO}");
  for file_name in [
    "../../x",
    "../dQw4w9WgXcQ.m4a",
    "/etc/passwd",
    "C:\\Windows\\a.m4a",
    "covers/dQw4w9WgXcQ.m4a",
    "dQw4w9WgXcQ.m4a/..",
    "dQw4w9WgXcQ.exe",
    "dQw4w9WgXcQ",
    "other_video.m4a",
    "",
  ] {
    let content = json!({ "version": 1, "tracks": { &key: { "file": file_name, "bytes": 1 } } });
    let (_dir, path) = file(&content.to_string());
    assert!(Index::load(&path, 1).tracks.is_empty(), "{file_name}");
  }
  for cover in [
    "../../x",
    "0123456789abcde",
    "0123456789ABCDEF",
    "/0123456789abcde",
  ] {
    let content =
      json!({ "version": 1, "tracks": { &key: { "file": &good, "bytes": 1, "cover": cover } } });
    let (_dir, path) = file(&content.to_string());
    assert!(Index::load(&path, 1).tracks.is_empty(), "{cover}");
  }
  let long = "k".repeat(MAX_KEY_BYTES + 1);
  let content = json!({ "version": 1, "tracks": {
    &long: { "file": format!("{}.m4a", stem_of(&long)), "bytes": 1 },
    "": { "file": format!("{}.m4a", stem_of("")), "bytes": 1 },
    "a": 7,
    "b": { "file": 3, "bytes": 1 },
    "c": { "file": format!("{}.m4a", stem_of("c")), "bytes": -1 },
    &key: { "file": &good, "bytes": 1 },
  }, "missed": { "d": { "reason": "because", "at": 1 }, "e": { "reason": "gone", "at": "x" } } });
  let (_dir, path) = file(&content.to_string());
  let index = Index::load(&path, 1);
  assert_eq!(index.tracks.len(), 1);
  assert!(index.missed.is_empty());
}

#[test]
fn a_huge_index_is_bounded() {
  let tracks: Map<String, Value> = (0..MAX_ENTRIES + 500)
    .map(|n| {
      let key = format!("soundcloud:{n}");
      let entry = json!({ "file": format!("{}.mp3", stem_of(&key)), "bytes": 1 });
      (key, entry)
    })
    .collect();
  let (_dir, path) = file(&json!({ "version": 1, "tracks": tracks }).to_string());
  assert_eq!(Index::load(&path, 1).tracks.len(), MAX_ENTRIES);
}

#[test]
fn a_corrupt_file_gives_an_empty_index() {
  for content in ["", "{", "[]", r#"{"tracks":{}}"#, r#"{"version":0}"#] {
    let (_dir, path) = file(content);
    let mut index = Index::load(&path, 1);
    assert_eq!(index, Index::default(), "{content}");
    let gone = Missed {
      reason: Reason::Gone,
      at: 1,
    };
    index.missed.insert("k".to_string(), gone);
    save(&index, &path);
    assert_eq!(Index::load(&path, 2), index, "{content}");
  }
}

#[test]
fn a_file_from_a_newer_version_is_never_written_over() {
  let content = r#"{"version":99,"tracks":{},"other":true}"#;
  let (_dir, path) = file(content);
  let index = Index::load(&path, 1);
  assert_eq!(index, Index::default());
  assert!(Store::for_path(&path).is_locked());
  save(&index, &path);
  assert_eq!(std::fs::read_to_string(&path).expect("read"), content);
}
