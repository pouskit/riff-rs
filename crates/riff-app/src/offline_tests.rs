use super::*;
use crate::i18n::I18n;
use crate::manage::ManageMessage;
use crate::settings::NativeSettings;
use crate::test_temp::TempDir;
use crate::user_data::Playlist;
use crate::window::PersistedWindowState;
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

/// A song the user already downloaded as FLAC or WAV is copied, not refused.
#[test]
fn a_lossless_copy_is_kept_under_its_own_extension() {
  for (head, ext) in [
    (&b"fLaC\0\0\0\0\0\0\0\0"[..], "flac"),
    (b"RIFF\0\0\0\0WAVE", "wav"),
  ] {
    let dir = TempDir::new("offline-lossless");
    let mut bytes = vec![0; 70_000];
    bytes[..head.len()].copy_from_slice(head);
    let saved = saving(&dir, bytes, Some(70_000), MAX_BYTES).expect("audio");
    assert!(saved.file.ends_with(&format!(".{ext}")), "{}", saved.file);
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

fn track(n: u32) -> Track {
  Track {
    id: Some(format!("video{n:06}")),
    title: Some(format!("Song {n}")),
    artist: Some("Artist".to_string()),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn key(n: u32) -> String {
  format!("ytmusic:video{n:06}")
}

fn playlist(id: &str, tracks: std::ops::Range<u32>) -> Playlist {
  Playlist {
    id: Some(id.to_string()),
    name: Some(id.to_string()),
    tracks: tracks.map(track).collect(),
    ..Playlist::default()
  }
}

/// Two lists sharing tracks 3 and 4, files checked.
fn app() -> App {
  let data = UserData {
    playlists: vec![playlist("a", 1..5), playlist("b", 3..7)],
    ..UserData::default()
  };
  let mut app = App::new(
    PersistedWindowState::default(),
    NativeSettings::default(),
    I18n::default(),
  )
  .with_data(data);
  assert_eq!(send(&mut app, OfflineMessage::Checked(Vec::new())), []);
  app
}

fn send(app: &mut App, message: OfflineMessage) -> Vec<Effect> {
  app.update(Message::Offline(message))
}

fn toggle(app: &mut App, id: &str) -> Vec<Effect> {
  let list = ListRef::Playlist(id.to_string());
  send(app, OfflineMessage::Toggle(Box::new(list)))
}

fn job(effects: &[Effect]) -> Option<SaveJob> {
  let mut jobs = effects.iter().filter_map(|effect| match effect {
    Effect::OfflineSave(job) => Some((**job).clone()),
    _ => None,
  });
  let job = jobs.next();
  assert!(jobs.next().is_none(), "one at a time");
  job
}

fn wake(effects: &[Effect]) -> Option<Duration> {
  effects.iter().find_map(|effect| match effect {
    Effect::OfflineWake(_, delay) => Some(*delay),
    _ => None,
  })
}

fn erased(effects: &[Effect]) -> Vec<String> {
  effects
    .iter()
    .flat_map(|effect| match effect {
      Effect::OfflineErase(_, doomed) => doomed.iter().map(|d| d.key.clone()).collect(),
      _ => Vec::new(),
    })
    .collect()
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

fn done(job: &SaveJob) -> Result<Done, SaveError> {
  Ok(Done {
    saved: saved(&format!("{}.m4a", stem_of(&job.key))),
    loudness: None,
    local: false,
  })
}

/// Marks tracks as saved, as after earlier sessions.
fn saved_before(app: &mut App, tracks: impl IntoIterator<Item = u32>) {
  for n in tracks {
    app
      .offline
      .index
      .tracks
      .insert(key(n), saved(&format!("video{n:06}.m4a")));
  }
}

fn seconds(count: u64) -> Duration {
  Duration::from_secs(count)
}

#[test]
fn starts_are_never_closer_than_18_seconds() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  let start = Instant::now();
  let first = app.offline_step(start);
  assert_eq!(first, None, "nothing queued yet");
  let effects = app.offline_reconcile(start, Erase::All);
  let first = job(&effects).expect("the first track");
  assert_eq!(first.key, key(1));
  assert_eq!(first.room, MAX_BYTES);
  assert!(!first.options.fresh);
  assert_eq!(app.offline_step(start + seconds(1)), None, "one at a time");
  let effects = app.offline_done(first.ticket, done(&first), start + seconds(2));
  assert_eq!(job(&effects), None);
  assert_eq!(wake(&effects), Some(seconds(16)));
  assert_eq!(app.offline_step(start + seconds(17)), None);
  let second = app.offline_step(start + seconds(18)).expect("due");
  let second = job(&[second]).expect("the next track");
  assert_eq!(second.key, key(2));
  assert_eq!(app.offline.index.tracks.len(), 1);
  // A slow track: five seconds of rest after it.
  let effects = app.offline_done(second.ticket, done(&second), start + seconds(60));
  assert_eq!(wake(&effects), Some(seconds(5)));
}

/// The fragmented m4a of the `riff-audio` fixtures, whose segments from `missing` on are refused.
struct Fixture {
  missing: usize,
}

fn fixture(name: &str) -> Vec<u8> {
  let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../riff-audio/tests/data/hls/");
  fs::read(format!("{data}{name}")).unwrap()
}

impl SegmentFetcher for Fixture {
  fn fetch(&self, index: usize) -> io::Result<Box<dyn Read + Send>> {
    if index >= self.missing {
      return Err(io::Error::other("refused"));
    }
    Ok(Box::new(Cursor::new(fixture(&format!("seg{index}.m4s")))))
  }
}

fn segmented(missing: usize) -> Segmented {
  Segmented {
    init: fixture("init.mp4").into(),
    starts: (0..4).map(seconds).collect(),
    duration: seconds(4),
    fetcher: Arc::new(Fixture { missing }),
  }
}

#[test]
fn joined_segments_are_a_file_that_plays_and_seeks() {
  let dir = TempDir::new("offline-segments");
  let source = segmented(4);
  // Straight to a file: the fixture is shorter than what a kept track must be.
  let path = dir.join("sc.m4a");
  let mut joined = Vec::new();
  let read = JoinedSegments::new(&source).read_to_end(&mut joined);
  assert_eq!(read.unwrap(), joined.len());
  assert_eq!(extension_of(&joined[..HEAD_BYTES]), Some("m4a"));
  fs::write(&path, joined).unwrap();
  let decoded = |source: &Source, at: Duration| {
    let mut decoder = riff_audio::decode::Decoder::open(source).unwrap();
    if !at.is_zero() {
      decoder.seek(at).unwrap();
    }
    let mut out = Vec::new();
    while decoder.next_block(&mut out).unwrap().is_some() {}
    out
  };
  let (file, stream) = (Source::File(path), Source::Segmented(source));
  assert!(decoded(&file, Duration::ZERO) == decoded(&stream, Duration::ZERO));
  let (whole, tail) = (
    decoded(&file, Duration::ZERO).len(),
    decoded(&file, seconds(2)).len(),
  );
  assert!(tail > 0 && tail < whole * 3 / 4, "{tail} of {whole}");
}

#[test]
fn a_missing_segment_keeps_no_cut_file() {
  let dir = TempDir::new("offline-segment-cut");
  let go = AtomicBool::new(false);
  let mut reader = JoinedSegments::new(&segmented(2));
  let result = save_file(&mut reader, &dir, "sc", 1, None, u64::MAX, &go);
  assert!(matches!(result, Err(SaveError::Network)), "{result:?}");
  assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
}

/// SoundCloud is asked for its MP3 first (`forceYtDlp`), one file rather than segments; YouTube as usual.
#[test]
fn a_saved_soundcloud_track_is_asked_as_a_file() {
  let mut app = app();
  let soundcloud = Track {
    id: Some("123456789".to_string()),
    platform: Some("soundcloud".to_string()),
    ..Track::default()
  };
  app.data.playlists[0].tracks.insert(0, soundcloud);
  app.data.offline_lists = vec!["pl:a".to_string()];
  let start = Instant::now();
  let first = job(&app.offline_reconcile(start, Erase::All)).expect("soundcloud");
  assert!(first.options.force_yt_dlp);
  let effects = app.offline_done(first.ticket, done(&first), start + seconds(1));
  assert_eq!(job(&effects), None);
  let next = app.offline_step(start + seconds(60)).expect("due");
  let next = job(&[next]).expect("youtube");
  assert!(!next.options.force_yt_dlp);
}

#[test]
fn a_track_that_needs_a_search_leaves_36_seconds() {
  let mut app = app();
  let deezer = Track {
    id: Some("123".to_string()),
    title: Some("Song".to_string()),
    platform: Some("deezer".to_string()),
    ..Track::default()
  };
  app.data.playlists[0].tracks.insert(0, deezer);
  app.data.offline_lists = vec!["pl:a".to_string()];
  let start = Instant::now();
  let first = job(&app.offline_reconcile(start, Erase::All)).expect("searched");
  let effects = app.offline_done(first.ticket, done(&first), start + seconds(1));
  assert_eq!(wake(&effects), Some(seconds(35)));
}

#[test]
fn a_file_of_this_computer_is_not_paced() {
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  let mut result = done(&first);
  if let Ok(done) = &mut result {
    done.local = true;
  }
  let effects = send(&mut app, OfflineMessage::Done(first.ticket, result));
  assert_eq!(job(&effects).expect("at once").key, key(2));
}

#[test]
fn a_refused_connection_stops_the_whole_queue_for_30_minutes() {
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  let now = Instant::now();
  let effects = app.offline_done(first.ticket, Err(SaveError::Refused), now);
  assert_eq!(wake(&effects), Some(seconds(30 * 60)));
  assert_eq!(app.offline_step(now + seconds(29 * 60)), None);
  // Turning another list on does not lift it.
  assert_eq!(job(&toggle(&mut app, "b")), None);
  let again = app.offline_step(now + seconds(30 * 60 + 1)).expect("due");
  assert_eq!(job(&[again]).expect("again").key, key(1));
}

#[test]
fn a_playback_refused_by_youtube_holds_the_queue_too() {
  use crate::stream::ResolveError;
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  app.player.current = Some(track(9));
  let token = app.player.token;
  app.update(Message::Player(crate::ui::PlayerMessage::Resolved {
    token,
    start: Duration::ZERO,
    crossfade: None,
    result: Err(ResolveError::Refused),
  }));
  let effects = send(&mut app, OfflineMessage::Done(first.ticket, done(&first)));
  assert_eq!(job(&effects), None);
  assert!(wake(&effects).expect("later") > seconds(29 * 60));
}

#[test]
fn network_failures_go_to_the_end_wait_after_three_and_give_up_after_five() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  let mut now = Instant::now();
  let mut current = job(&app.offline_reconcile(now, Erase::All)).expect("first");
  let mut asked = vec![current.key.clone()];
  let mut waits = Vec::new();
  for _ in 0..40 {
    let effects = app.offline_done(current.ticket, Err(SaveError::Network), now);
    let Some(delay) = wake(&effects) else {
      break;
    };
    waits.push(delay);
    now += delay;
    let Some(effect) = app.offline_step(now) else {
      break;
    };
    current = job(&[effect]).expect("next");
    asked.push(current.key.clone());
  }
  assert_eq!(
    asked.len(),
    4 * usize::from(MAX_ATTEMPTS),
    "no endless loop"
  );
  assert_eq!(asked[..5], [1, 2, 3, 4, 1].map(key));
  assert_eq!(waits[..3], [seconds(18), seconds(18), seconds(600)]);
  assert_eq!(app.offline.queue.len(), 0);
  assert!(app.offline.index.missed.is_empty());
  // A retry ignores the cached address.
  assert!(current.options.fresh);
  // The network is back: everything is asked again.
  app.offline_network_returned();
  assert_eq!(app.offline.queue.len(), 4);
}

#[test]
fn a_full_disk_stops_the_queue_with_one_message() {
  for error in [SaveError::DiskFull, SaveError::Quota, SaveError::Disk] {
    let mut app = app();
    let first = job(&toggle(&mut app, "a")).expect("first");
    let effects = send(&mut app, OfflineMessage::Done(first.ticket, Err(error)));
    assert_eq!(toasts(&effects).len(), 1, "{error:?}");
    assert_eq!((job(&effects), wake(&effects)), (None, None));
    let later = app.offline_reconcile(Instant::now(), Erase::All);
    assert_eq!((job(&later), toasts(&later).len()), (None, 0));
    assert!(app.offline.index.tracks.is_empty());
    // A button change tries again.
    let effects = toggle(&mut app, "b");
    assert!(
      job(&effects).is_some() || wake(&effects).is_some(),
      "{error:?}"
    );
  }
}

#[test]
fn a_reached_quota_asks_nothing() {
  let mut app = app();
  let mut full = saved("video000009.m4a");
  full.bytes = MAX_BYTES;
  app.offline.index.tracks.insert(key(9), full);
  app.data.playlists[1].tracks.push(track(9));
  app.data.offline_lists = vec!["pl:b".to_string()];
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  assert_eq!(job(&effects), None);
  assert_eq!(toasts(&effects), ["Saving paused: 5 GB limit reached"]);
}

#[test]
fn a_shared_track_stays_while_one_of_its_lists_wants_it() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string(), "pl:b".to_string()];
  saved_before(&mut app, 1..7);
  assert_eq!(app.offline_reconcile(Instant::now(), Erase::All), []);
  // Files to lose: confirmation first.
  let effects = toggle(&mut app, "a");
  assert!(app.dialog.is_some() && erased(&effects).is_empty());
  let effects = send(&mut app, OfflineMessage::Disable("pl:a".to_string()));
  assert_eq!(erased(&effects), [key(1), key(2)]);
  let effects = send(
    &mut app,
    OfflineMessage::Erased(erased(&effects), Vec::new()),
  );
  assert!(erased(&effects).is_empty());
  assert_eq!(app.offline.index.tracks.len(), 4);
  let effects = send(&mut app, OfflineMessage::Disable("pl:b".to_string()));
  assert_eq!(erased(&effects), [3, 4, 5, 6].map(key));
}

#[test]
fn a_file_that_stayed_is_tried_again_at_the_next_pass_only() {
  let mut app = app();
  saved_before(&mut app, 1..3);
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  let asked = erased(&effects);
  assert_eq!(asked, [key(1), key(2)]);
  let effects = send(&mut app, OfflineMessage::Erased(asked, vec![key(2)]));
  assert!(erased(&effects).is_empty(), "no loop");
  assert_eq!(app.offline.index.tracks.len(), 1);
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  assert_eq!(erased(&effects), [key(2)]);
}

#[test]
fn a_removal_undone_in_time_keeps_the_file() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  saved_before(&mut app, 1..5);
  let removed = app.data.playlists[0].tracks.remove(1);
  let change = app.data_changed();
  assert!(matches!(change, Effect::ScheduleSave(_)));
  let stale = app.data_generation;
  app.data.playlists[0].tracks.insert(1, removed);
  app.data_changed();
  assert_eq!(send(&mut app, OfflineMessage::SettleDue(stale)), []);
  let current = app.data_generation;
  assert_eq!(send(&mut app, OfflineMessage::SettleDue(current)), []);
}

#[test]
fn a_change_of_the_data_settles_later_only_with_a_list_kept() {
  let later = |effects: &[Effect]| {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::OfflineSettleLater(_)))
  };
  let mut app = app();
  let change = |app: &mut App| {
    app.update(Message::Ui(crate::ui::UiMessage::PlaylistDeleted(
      "b".to_string(),
    )))
  };
  assert!(!later(&change(&mut app)));
  app.data.offline_lists = vec!["pl:a".to_string()];
  app.data.playlists.push(playlist("b", 3..7));
  assert!(later(&change(&mut app)));
}

#[test]
fn a_track_that_cannot_be_saved_waits_a_week_or_a_new_start() {
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  let error = SaveError::Missed(Reason::Gone);
  let effects = send(&mut app, OfflineMessage::Done(first.ticket, Err(error)));
  assert!(
    effects
      .iter()
      .any(|e| matches!(e, Effect::OfflineWrite(..)))
  );
  assert_eq!(app.offline.index.missed[&key(1)].reason, Reason::Gone);
  let at = app.offline.index.missed[&key(1)].at;
  let asks = |app: &App, now_ms: u64| {
    let plan = plan(&app.data, &[], &app.offline.index, now_ms);
    plan.save.iter().any(|(asked, _)| *asked == key(1))
  };
  assert!(!asks(&app, at + MISSED_FOR_MS - 1));
  assert!(asks(&app, at + MISSED_FOR_MS));
  // Off and on again.
  send(&mut app, OfflineMessage::Disable("pl:a".to_string()));
  toggle(&mut app, "a");
  assert!(app.offline.index.missed.is_empty());
}

#[test]
fn an_old_failure_is_forgotten() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  let old = Missed {
    reason: Reason::Gone,
    at: riff_core::util::now_millis() - MISSED_FOR_MS,
  };
  app.offline.index.missed.insert(key(1), old);
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  assert_eq!(job(&effects).expect("asked again").key, key(1));
  assert!(app.offline.index.missed.is_empty());
}

#[test]
fn the_file_of_the_current_track_goes_once_another_one_plays() {
  let mut app = app();
  saved_before(&mut app, 1..3);
  app.player.current = Some(track(1));
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  assert_eq!(erased(&effects), [key(2)]);
  let asked = erased(&effects);
  send(&mut app, OfflineMessage::Erased(asked, Vec::new()));
  app.player.current = Some(track(5));
  assert_eq!(erased(&app.offline_track_changed()), [key(1)]);
}

#[test]
fn at_rest_nothing_is_asked() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  saved_before(&mut app, 1..5);
  assert_eq!(app.offline_reconcile(Instant::now(), Erase::All), []);
  let current = app.data_generation;
  assert_eq!(send(&mut app, OfflineMessage::SettleDue(current)), []);
  assert_eq!(send(&mut app, OfflineMessage::Wake(1)), []);
  assert_eq!(app.offline_step(Instant::now()), None);
}

#[test]
fn a_save_no_longer_wanted_is_cancelled() {
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  // No file yet: no confirmation.
  toggle(&mut app, "a");
  assert!(app.dialog.is_none() && app.data.offline_lists.is_empty());
  assert!(first.cancel.is_set());
  // On again before the job has answered: asked again once it has.
  assert_eq!(job(&toggle(&mut app, "a")), None);
  let effects = send(
    &mut app,
    OfflineMessage::Done(first.ticket, Err(SaveError::Cancelled)),
  );
  assert!(wake(&effects).is_some());
  assert_eq!(app.offline.queue[0].0, key(1));
}

#[test]
fn a_save_that_ended_after_being_cancelled_is_recorded_then_erased() {
  let mut app = app();
  let first = job(&toggle(&mut app, "a")).expect("first");
  toggle(&mut app, "a");
  let effects = send(&mut app, OfflineMessage::Done(first.ticket, done(&first)));
  assert_eq!(erased(&effects), [key(1)]);
}

#[test]
fn nothing_starts_before_the_files_are_checked() {
  let mut app = app();
  app.offline = Offline::default();
  saved_before(&mut app, 9..10);
  assert_eq!(job(&toggle(&mut app, "a")), None);
  assert!(erased(&app.offline_reconcile(Instant::now(), Erase::All)).is_empty());
  let effects = send(&mut app, OfflineMessage::Checked(vec![key(9)]));
  assert!(job(&effects).is_some());
  assert!(app.offline.index.tracks.is_empty());
}

#[test]
fn a_lost_profile_erases_nothing_and_a_deleted_list_loses_its_scope() {
  let mut lost = app();
  lost.offline.checked = false;
  lost.data = UserData::default();
  saved_before(&mut lost, 1..3);
  let effects = send(&mut lost, OfflineMessage::Checked(Vec::new()));
  assert!(erased(&effects).is_empty());
  let mut app = app();
  app.offline.checked = false;
  app.data.offline_lists = vec!["pl:gone".to_string(), "favorites".to_string()];
  saved_before(&mut app, 1..3);
  let effects = send(&mut app, OfflineMessage::Checked(Vec::new()));
  assert_eq!(app.data.offline_lists, ["favorites"]);
  assert_eq!(erased(&effects), [key(1), key(2)]);
}

/// The choice may live in the table alone, and the video of a jam is not one.
#[test]
fn the_table_of_choices_decides_the_video_to_save_and_a_jam_does_not() {
  let mut app = app();
  let mut from_jam = track(1);
  from_jam.jam_video = Some("ddddddddddd".to_string());
  app.data.favorites = vec![from_jam, track(2)];
  app.data.set_chosen_video(&track(2), Some(VIDEO));
  app.data.favorites[1].set_chosen_video(None);
  app.data.offline_lists = vec![FAVORITES_SCOPE.to_string()];
  let plan = plan(&app.data, &[], &Index::default(), 0);
  let keys: Vec<&str> = plan.save.iter().map(|(key, _)| key.as_str()).collect();
  assert_eq!(keys, [key(1), format!("{YOUTUBE_IDENTITY}:{VIDEO}")]);
  assert_eq!(plan.save[0].1.chosen_video(), None);
}

#[test]
fn a_chosen_version_is_saved_once_under_its_video() {
  let mut app = app();
  let mut chosen = track(1);
  chosen.set_chosen_video(Some(VIDEO));
  app.data.favorites = vec![chosen];
  app.data.offline_lists = vec!["pl:a".to_string()];
  let effects = app.offline_reconcile(Instant::now(), Erase::All);
  let first = job(&effects).expect("first");
  assert_eq!(first.key, format!("ytmusic:{VIDEO}"));
  assert_eq!(first.track.chosen_video(), Some(VIDEO));
}

#[test]
fn local_tracks_are_left_alone() {
  let mut app = app();
  app.data.playlists[0].tracks = vec![Track {
    platform: Some("local".to_string()),
    path: Some("/music/a.mp3".to_string()),
    ..Track::default()
  }];
  app.data.offline_lists = vec!["pl:a".to_string()];
  assert_eq!(app.offline_reconcile(Instant::now(), Erase::All), []);
}

/// Playing the offline list "a" from its first track, with only the tracks `saved` on disk.
fn playing(saved_tracks: &[u32]) -> App {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  saved_before(&mut app, saved_tracks.iter().copied());
  let list = app.data.playlists[0].tracks.clone();
  app.player.play_list(track(1), list, 0, "ytmusic");
  app.player.scope = Some("pl:a".to_string());
  app
}

fn options(effect: &Effect) -> &ResolveOptions {
  let Effect::ResolveTrack { options, .. } = effect else {
    panic!("{effect:?}")
  };
  options
}

fn failed(app: &mut App, error: ResolveError) -> Vec<Effect> {
  app.update(Message::Player(crate::ui::PlayerMessage::Resolved {
    token: app.player.token,
    start: Duration::ZERO,
    crossfade: None,
    result: Err(error),
  }))
}

#[test]
fn a_saved_track_is_resolved_from_its_file() {
  let app = playing(&[1]);
  let effect = app.resolve_effect(&track(1), Duration::ZERO, None, false);
  let file = riff_core::paths::tracks_dir().join("video000001.m4a");
  assert_eq!(options(&effect).saved.as_ref(), Some(&file));
  assert!(!options(&effect).short);
  // `yt-dlp` as a last resort does not take the saved file.
  let forced = app.resolve_effect(&track(1), Duration::ZERO, None, true);
  assert_eq!(options(&forced).saved, None);
  let other = app.resolve_effect(&track(2), Duration::ZERO, None, false);
  assert_eq!(options(&other).saved, None);
}

#[test]
fn a_missing_track_of_an_offline_list_is_skipped_to_the_next_saved_one() {
  let mut app = playing(&[3]);
  let effect = app.resolve_effect(&track(1), Duration::ZERO, None, false);
  assert!(options(&effect).short);
  assert_eq!(options(&effect).timeout(), seconds(8));
  let effects = failed(&mut app, ResolveError::Failed("offline".to_string()));
  assert_eq!(toasts(&effects), ["Skipped, not saved: Song 1"]);
  assert_eq!(
    app.player.current.as_ref().and_then(|t| t.id.as_deref()),
    Some("video000003")
  );
  let resolved = effects
    .iter()
    .find(|effect| matches!(effect, Effect::ResolveTrack { .. }));
  assert!(options(resolved.expect("next")).saved.is_some());
}

#[test]
fn nothing_is_skipped_without_a_saved_track_behind_or_outside_an_offline_list() {
  for (saved_tracks, scope) in [(&[][..], "pl:a"), (&[3][..], "pl:b")] {
    let mut app = playing(saved_tracks);
    app.player.scope = Some(scope.to_string());
    let effect = app.resolve_effect(&track(1), Duration::ZERO, None, false);
    assert!(!options(&effect).short, "{scope}");
    assert_eq!(options(&effect).timeout(), RESOLVE_TIMEOUT);
    let effects = failed(&mut app, ResolveError::Failed("offline".to_string()));
    assert!(
      effects
        .iter()
        .any(|e| matches!(e, Effect::ResolveRetry { .. }))
    );
  }
  // A refused connection keeps its own message.
  let mut app = playing(&[3]);
  let effects = failed(&mut app, ResolveError::Refused);
  assert!(toasts(&effects)[0].starts_with("YouTube refuses"));
}

fn label(app: &App, id: &str) -> String {
  app.offline_label(app.offline_status(&ListRef::Playlist(id.to_string())))
}

#[test]
fn the_header_says_where_the_list_stands() {
  let mut app = app();
  assert_eq!(label(&app, "a"), "Available offline");
  let first = job(&toggle(&mut app, "a")).expect("first");
  assert_eq!(label(&app, "a"), "Saving 0 of 4");
  let gone = SaveError::Missed(Reason::Gone);
  send(&mut app, OfflineMessage::Done(first.ticket, Err(gone)));
  assert_eq!(label(&app, "a"), "Saving 0 of 4");
  let now = Instant::now() + seconds(40);
  let second = job(&[app.offline_step(now).expect("next")]).expect("second");
  app.offline_done(second.ticket, Err(SaveError::Refused), now);
  app.offline.clear_memo();
  assert_eq!(
    label(&app, "a"),
    "Saving paused: YouTube refuses this connection"
  );
  app.offline.hold = None;
  app.offline.queue.clear();
  saved_before(&mut app, 2..5);
  app.offline.clear_memo();
  assert_eq!(label(&app, "a"), "3 of 4 saved");
  app.offline.index.missed.clear();
  saved_before(&mut app, 1..2);
  app.offline.clear_memo();
  let status = app.offline_status(&ListRef::Playlist("a".to_string()));
  assert!(status.complete());
  assert_eq!(app.offline_label(status), "Available offline");
}

#[test]
fn the_status_is_counted_once_per_message() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  let list = ListRef::Playlist("a".to_string());
  assert_eq!(app.offline_status(&list).saved, 0);
  saved_before(&mut app, 1..2);
  assert_eq!(app.offline_status(&list).saved, 0, "kept for the frame");
  app.update(Message::Offline(OfflineMessage::Wake(u64::MAX)));
  assert_eq!(app.offline_status(&list).saved, 1);
}

/// Thousands of tracks are not read again at each scroll or key.
#[test]
fn a_message_that_changes_nothing_does_not_count_again() {
  use crate::ui::UiMessage;
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string()];
  app.data.history = vec![track(1)];
  let list = ListRef::Playlist("a".to_string());
  assert_eq!(app.offline_status(&list).saved, 0);
  saved_before(&mut app, 1..2);
  let scroll = || Message::Ui(UiMessage::HistoryScrolled(10.0, 600.0));
  app.update(scroll());
  app.update(scroll());
  assert_eq!(app.offline_status(&list).saved, 0);
  let _ = app.data_changed();
  app.update(scroll());
  assert_eq!(app.offline_status(&list).saved, 1);
  // A filter hides rows, not the place of their mark.
  assert!(app.offline_marked(ListId::History));
}

#[test]
fn an_offline_list_marks_every_track_and_other_lists_the_saved_ones() {
  use crate::ui::UiMessage;
  let mut app = app();
  app.update(Message::Ui(UiMessage::OpenPlaylist("a".to_string())));
  let mark = |app: &App, list: ListId, n: u32| app.offline_mark(list, &track(n));
  // Nothing kept, nothing saved: no place at all.
  assert_eq!(mark(&app, ListId::Playlist, 1), None);
  app.data.offline_lists = vec!["pl:a".to_string()];
  saved_before(&mut app, 1..2);
  let gone = Missed {
    reason: Reason::Gone,
    at: riff_core::util::now_millis(),
  };
  app.offline.index.missed.insert(key(2), gone);
  app.offline.clear_memo();
  assert_eq!(mark(&app, ListId::Playlist, 1), Some(Some(Mark::Saved)));
  assert_eq!(
    mark(&app, ListId::Playlist, 2),
    Some(Some(Mark::Missed(Reason::Gone)))
  );
  assert_eq!(mark(&app, ListId::Playlist, 3), Some(Some(Mark::Waiting)));
  // Elsewhere, only "saved", and a place only in a list that has one.
  app.data.history = vec![track(3), track(1)];
  app.refresh_orders();
  app.offline.clear_memo();
  assert_eq!(mark(&app, ListId::History, 1), Some(Some(Mark::Saved)));
  assert_eq!(mark(&app, ListId::History, 2), Some(None));
  app.data.history = vec![track(3)];
  app.offline.clear_memo();
  assert_eq!(mark(&app, ListId::History, 3), None);
}

#[test]
fn the_list_menu_has_the_same_command() {
  let mut app = app();
  let entry = |app: &mut App, list: ListRef| {
    app.update(Message::Ui(crate::ui::UiMessage::ListMenu(
      Box::new(list),
      iced::Point::ORIGIN,
    )));
    let menu = app.menu.as_ref().expect("menu");
    menu
      .items
      .iter()
      .find(|item| item.label == "Available offline")
      .map(|item| (item.active, item.message.clone()))
  };
  let list = ListRef::Playlist("a".to_string());
  let (active, message) = entry(&mut app, list.clone()).expect("entry");
  assert!(!active);
  app.update(message);
  assert_eq!(app.data.offline_lists, ["pl:a"]);
  assert!(entry(&mut app, list).expect("entry").0);
  // Nothing to keep in an empty list.
  assert!(entry(&mut app, ListRef::Liked).is_none());
}

#[test]
fn clearing_the_cache_keeps_the_saved_files_and_the_one_being_written() {
  let mut app = app();
  saved_before(&mut app, 9..10);
  app.data.offline_lists = vec!["pl:a".to_string()];
  app.offline_reconcile(Instant::now(), Erase::Nothing);
  let effects = app.update(Message::Manage(ManageMessage::ClearCache));
  let [Effect::ClearCache(Some(kept))] = effects.as_slice() else {
    panic!("{effects:?}")
  };
  assert!(kept.contains("video000009.m4a"));
  for ext in EXTENSIONS {
    assert!(kept.contains(&format!("video000001.{ext}")), "{ext}");
  }
  assert_eq!(kept.len(), 1 + EXTENSIONS.len());
}

#[test]
fn the_settings_count_the_saved_tracks_and_remove_them_all() {
  let mut app = app();
  app.data.offline_lists = vec!["pl:a".to_string(), "pl:b".to_string()];
  saved_before(&mut app, 1..7);
  assert_eq!(app.offline_totals(), (6, 6 * 70_000));
  let effects = send(&mut app, OfflineMessage::RemoveAll);
  assert!(app.data.offline_lists.is_empty());
  assert_eq!(erased(&effects), [1, 2, 3, 4, 5, 6].map(key));
}
