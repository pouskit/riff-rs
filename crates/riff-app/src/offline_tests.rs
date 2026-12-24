use super::*;
use crate::test_temp::TempDir;
use std::io::{self, Cursor, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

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

/// An M4A of `len` bytes, as far as its beginning tells.
fn m4a(len: usize) -> Vec<u8> {
  let mut bytes = vec![0; len];
  bytes[4..8].copy_from_slice(b"ftyp");
  bytes
}

/// Cut after `after` bytes, by the network or by the button.
struct Cut<'a> {
  data: Cursor<Vec<u8>>,
  after: u64,
  cancel: Option<&'a AtomicBool>,
}

impl Read for Cut<'_> {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    if self.data.position() >= self.after {
      match self.cancel {
        Some(cancel) => cancel.store(true, Ordering::Relaxed),
        None => return Err(io::ErrorKind::ConnectionReset.into()),
      }
    }
    let room = buffer.len().min(4096);
    self.data.read(&mut buffer[..room])
  }
}

struct Full(io::ErrorKind);

impl Write for Full {
  fn write(&mut self, _: &[u8]) -> io::Result<usize> {
    Err(self.0.into())
  }

  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

fn names(dir: &Path) -> Vec<String> {
  let mut names: Vec<String> = std::fs::read_dir(dir)
    .expect("list")
    .map(|entry| {
      entry
        .expect("entry")
        .file_name()
        .to_string_lossy()
        .into_owned()
    })
    .collect();
  names.sort();
  names
}

fn saving(
  dir: &Path,
  bytes: Vec<u8>,
  expected: Option<u64>,
  room: u64,
) -> Result<Saved, SaveError> {
  let cancel = AtomicBool::new(false);
  save_file(
    &mut Cursor::new(bytes),
    dir,
    VIDEO,
    1,
    expected,
    room,
    &cancel,
  )
}

#[test]
fn a_whole_track_is_named_after_its_content() {
  let kinds: [(&[u8], usize, &str); 5] = [
    (b"ftyp", 4, "m4a"),
    (b"ID3", 0, "mp3"),
    (&[0xFF, 0xFB, 0x90, 0x00], 0, "mp3"),
    (&[0x1A, 0x45, 0xDF, 0xA3], 0, "webm"),
    (b"OggS", 0, "opus"),
  ];
  for (magic, at, ext) in kinds {
    let dir = TempDir::new("offline-write");
    let mut bytes = vec![0; 70_000];
    bytes[at..at + magic.len()].copy_from_slice(magic);
    let entry = saving(&dir, bytes, Some(70_000), MAX_BYTES).expect(ext);
    assert_eq!(entry.file, format!("{VIDEO}.{ext}"));
    assert_eq!(entry.bytes, 70_000);
    assert_eq!(names(&dir), [entry.file]);
  }
}

#[test]
fn a_cut_or_cancelled_track_leaves_nothing() {
  for cancel_it in [false, true] {
    let dir = TempDir::new("offline-cut");
    let cancel = AtomicBool::new(false);
    let mut reader = Cut {
      data: Cursor::new(m4a(300_000)),
      after: 100_000,
      cancel: cancel_it.then_some(&cancel),
    };
    let result = save_file(&mut reader, &dir, VIDEO, 1, None, MAX_BYTES, &cancel);
    let wanted = if cancel_it {
      SaveError::Cancelled
    } else {
      SaveError::Network
    };
    assert_eq!(result, Err(wanted));
    assert_eq!(names(&dir), Vec::<String>::new());
  }
}

#[test]
fn what_is_not_the_whole_audio_is_refused() {
  let content = SaveError::Missed(Reason::Content);
  let long = SaveError::Missed(Reason::TooLong);
  let page = b"<!DOCTYPE html>"
    .iter()
    .copied()
    .cycle()
    .take(80_000)
    .collect();
  let cases: [(Vec<u8>, Option<u64>, SaveError); 7] = [
    // Wrong size.
    (m4a(70_000), Some(90_000), SaveError::Network),
    (m4a(90_000), Some(70_000), SaveError::Network),
    // A page instead of the audio.
    (page, Some(80_000), content),
    (Vec::new(), None, SaveError::Network),
    (m4a(20_000), Some(20_000), content),
    // A UTF-16 page starts like an MPEG frame.
    (
      [0xFF, 0xFE, 0x3C, 0x00]
        .into_iter()
        .chain([0; 80_000])
        .collect(),
      None,
      content,
    ),
    // 300 MB announced: nothing is read.
    (m4a(70_000), Some(300 << 20), long),
  ];
  for (bytes, expected, wanted) in cases {
    let dir = TempDir::new("offline-refused");
    let result = saving(&dir, bytes, expected, MAX_BYTES);
    assert_eq!(result, Err(wanted), "{expected:?}");
    assert_eq!(names(&dir), Vec::<String>::new());
  }
}

#[test]
fn an_endless_stream_stops_at_the_bound() {
  let cancel = AtomicBool::new(false);
  let mut endless = Cursor::new(m4a(64)).chain(io::repeat(0));
  let result = write_track(&mut endless, &mut io::sink(), None, MAX_BYTES, &cancel);
  assert_eq!(result, Err(SaveError::Missed(Reason::TooLong)));
}

#[test]
fn a_full_disk_and_the_quota_stop_the_writing() {
  let cancel = AtomicBool::new(false);
  for (kind, wanted) in [
    (io::ErrorKind::StorageFull, SaveError::DiskFull),
    (io::ErrorKind::QuotaExceeded, SaveError::DiskFull),
    (io::ErrorKind::PermissionDenied, SaveError::Disk),
  ] {
    let mut reader = Cursor::new(m4a(70_000));
    let result = write_track(&mut reader, &mut Full(kind), None, MAX_BYTES, &cancel);
    assert_eq!(result, Err(wanted), "{kind:?}");
  }
  let dir = TempDir::new("offline-quota");
  // Announced, then found out while writing.
  for expected in [Some(70_000), None] {
    let result = saving(&dir, m4a(70_000), expected, 65_000);
    assert_eq!(result, Err(SaveError::Quota), "{expected:?}");
    assert_eq!(names(&dir), Vec::<String>::new());
  }
}

#[test]
fn a_file_of_the_folder_is_adopted_under_its_own_name_only() {
  let dir = TempDir::new("offline-adopt");
  let good = dir.join(format!("{VIDEO}.m4a"));
  std::fs::write(&good, m4a(70_000)).expect("write");
  let entry = adopt(&good, &dir, VIDEO).expect("adopted");
  assert_eq!(
    (entry.file.as_str(), entry.bytes),
    ("dQw4w9WgXcQ.m4a", 70_000)
  );
  for (name, bytes) in [
    // Another name, another extension than its content, too short, not audio.
    ("My song.m4a", m4a(70_000)),
    ("dQw4w9WgXcQ.mp3", m4a(70_000)),
    ("dQw4w9WgXcQ.m4a", m4a(100)),
    ("dQw4w9WgXcQ.m4a", vec![b'x'; 70_000]),
  ] {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write");
    assert_eq!(adopt(&path, &dir, VIDEO), None, "{name}");
  }
  let other = TempDir::new("offline-downloads");
  let outside = other.join(format!("{VIDEO}.m4a"));
  std::fs::write(&outside, m4a(70_000)).expect("write");
  assert_eq!(adopt(&outside, &dir, VIDEO), None);
}

fn entry_of(key: &str, cover: Option<&str>) -> (String, Saved) {
  let mut entry = saved(&format!("{}.m4a", stem_of(key)));
  entry.cover = cover.map(cover_name);
  (key.to_string(), entry)
}

#[test]
fn the_launch_check_drops_lost_files_and_partial_ones() {
  let dir = TempDir::new("offline-check");
  let index = Index {
    tracks: HashMap::from(["deezer:1", "deezer:2", "deezer:3"].map(|key| entry_of(key, None))),
    ..Index::default()
  };
  std::fs::write(dir.join(&index.tracks["deezer:1"].file), m4a(70_000)).expect("write");
  std::fs::write(dir.join(&index.tracks["deezer:2"].file), m4a(10)).expect("write");
  for name in ["a.7.part", "keep.mp3", "notes.txt"] {
    std::fs::write(dir.join(name), b"x").expect("write");
  }
  let mut gone = check_files(&dir, &index);
  gone.sort();
  assert_eq!(gone, ["deezer:2", "deezer:3"]);
  assert_eq!(names(&dir).len(), 4, "{:?}", names(&dir));
  assert!(!dir.join("a.7.part").exists());
  // A folder that cannot be listed (unplugged drive): everything is kept.
  assert!(check_files(&dir.join("absent"), &index).is_empty());
}

#[test]
fn erasing_spares_shared_covers_and_files_the_index_does_not_know() {
  let dir = TempDir::new("offline-erase");
  let covers = covers_dir(&dir);
  std::fs::create_dir_all(&covers).expect("covers");
  let index = Index {
    tracks: HashMap::from([
      entry_of("deezer:1", Some("album")),
      entry_of("deezer:2", Some("album")),
      entry_of("deezer:3", Some("single")),
    ]),
    ..Index::default()
  };
  for saved in index.tracks.values() {
    std::fs::write(dir.join(&saved.file), m4a(70_000)).expect("write");
    let cover = saved.cover.as_ref().expect("cover");
    std::fs::write(covers.join(cover), b"x").expect("write");
  }
  std::fs::write(dir.join("mine.mp3"), b"x").expect("write");
  let doomed = index.doomed(&["deezer:1".to_string(), "deezer:3".to_string()]);
  assert!(erase_files(&dir, &doomed).is_empty());
  assert_eq!(names(&dir), {
    let mut kept = vec![
      "covers".to_string(),
      "mine.mp3".to_string(),
      index.tracks["deezer:2"].file.clone(),
    ];
    kept.sort();
    kept
  });
  assert_eq!(names(&covers), [cover_name("album")]);
  // Both tracks of the album at once: its cover goes too.
  let both = ["deezer:1".to_string(), "deezer:2".to_string()];
  assert!(erase_files(&dir, &index.doomed(&both)).is_empty());
  assert_eq!(names(&covers), Vec::<String>::new());
  // Names that are not those of the key are never removed.
  let forged = Doomed {
    key: "deezer:1".to_string(),
    audio: "mine.mp3".to_string(),
    cover: Some("../mine.mp3".to_string()),
  };
  assert!(erase_files(&dir, &[forged]).is_empty());
  assert!(dir.join("mine.mp3").exists());
}

#[test]
fn a_file_that_cannot_be_erased_is_told() {
  let dir = TempDir::new("offline-stuck");
  let (key, entry) = entry_of("deezer:1", None);
  // A folder under the name of the file: removing it as a file fails, as an open file does on Windows.
  std::fs::create_dir_all(dir.join(&entry.file).join("inside")).expect("folder");
  let index = Index {
    tracks: HashMap::from([(key.clone(), entry)]),
    ..Index::default()
  };
  assert_eq!(
    erase_files(&dir, &index.doomed(std::slice::from_ref(&key))),
    [key]
  );
}
