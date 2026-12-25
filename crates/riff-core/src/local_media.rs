use crate::paths;
use crate::util::too_many_values;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, DirEntry, File, OpenOptions};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;
use url::Url;

mod duration;
mod tags;

const MAX_TAG_CHARS: usize = 500;
/// Local files in the library at most: each weighs about 1 KB and a data file over 64 MB is not read back.
pub const MAX_LOCAL_FILES: usize = 20_000;
const MAX_FOLDER_DEPTH: usize = 16;
const MAX_TAG_BYTES: u64 = 4 * 1024 * 1024;
const UNKNOWN_HEAD_BYTES: usize = 64 * 1024;

pub const AUDIO_EXT_FILTER: &str = "*.mp3;*.m4a;*.flac;*.wav;*.ogg;*.opus;*.aac;*.aif;*.aiff";
pub const MEDIA_EXT_FILTER: &str = "*.jpg;*.jpeg;*.png;*.gif;*.webp;*.svg;*.mp4;*.webm;*.mov";
const AUDIO_EXTS: &[&str] = &[
  "mp3", "m4a", "flac", "wav", "ogg", "opus", "aac", "aif", "aiff",
];

pub fn path_to_file_url(p: &Path) -> String {
  Url::from_file_path(p)
    .map(|u| u.to_string())
    .unwrap_or_else(|_| format!("file:///{}", p.to_string_lossy().replace('\\', "/")))
}

pub fn is_audio_file(p: &Path) -> bool {
  p.extension()
    .and_then(|e| e.to_str())
    .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
    .unwrap_or(false)
}

/// Copies the given files into the library and returns their entries.
pub fn import_audio_files_from(files: Vec<PathBuf>) -> Vec<Value> {
  let lib_dir = paths::library_dir();
  let _ = fs::create_dir_all(&lib_dir);
  let mut out = Vec::new();
  for src in files {
    let Ok(meta) = fs::metadata(&src) else {
      continue;
    };
    if !meta.is_file() {
      continue;
    }
    let ext = src
      .extension()
      .and_then(|e| e.to_str())
      .unwrap_or("mp3")
      .to_ascii_lowercase();
    let base_name = src.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let stem = src
      .file_stem()
      .and_then(|s| s.to_str())
      .unwrap_or_default()
      .to_string();

    let mut hasher = Sha1::new();
    hasher.update(format!("{base_name}{}", meta.len()).as_bytes());
    let hex_part: String = hasher
      .finalize()
      .iter()
      .take(6)
      .map(|b| format!("{b:02x}"))
      .collect();
    let id = format!("local_{hex_part}");
    let file = format!("{id}.{ext}");
    let dest = lib_dir.join(&file);
    if !dest.exists() {
      let _ = fs::copy(&src, &dest);
    }
    out.push(json!({
      "id": id,
      "file": file,
      "ext": ext,
      "name": stem,
    }));
  }
  out
}

fn decode_synchsafe_u32(b: &[u8]) -> usize {
  if b.len() < 4 {
    return 0;
  }
  (((b[0] as usize) & 0x7f) << 21)
    | (((b[1] as usize) & 0x7f) << 14)
    | (((b[2] as usize) & 0x7f) << 7)
    | ((b[3] as usize) & 0x7f)
}

fn decode_id3_text(payload: &[u8]) -> String {
  if payload.is_empty() {
    return String::new();
  }
  let enc = payload[0];
  let raw = &payload[1..];
  let text = match enc {
    0 => raw.iter().map(|&c| c as char).collect::<String>(),
    1 => {
      if raw.len() >= 2 {
        let (le, slice) = if raw[0] == 0xff && raw[1] == 0xfe {
          (true, &raw[2..])
        } else if raw[0] == 0xfe && raw[1] == 0xff {
          (false, &raw[2..])
        } else {
          (true, raw)
        };
        let u16s: Vec<u16> = slice
          .as_chunks::<2>()
          .0
          .iter()
          .map(|&[b0, b1]| {
            if le {
              u16::from_le_bytes([b0, b1])
            } else {
              u16::from_be_bytes([b0, b1])
            }
          })
          .collect();
        String::from_utf16_lossy(&u16s)
      } else {
        String::new()
      }
    }
    2 => {
      let u16s: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[b0, b1]| u16::from_be_bytes([b0, b1]))
        .collect();
      String::from_utf16_lossy(&u16s)
    }
    _ => String::from_utf8_lossy(raw).into_owned(),
  };
  text.trim_matches('\0').trim().to_string()
}

fn extract_apic(payload: &[u8], is_v22: bool) -> Option<(&'static str, Vec<u8>)> {
  if payload.len() < 8 {
    return None;
  }
  let enc = payload[0];
  let mut pos = 1usize;
  let mime: String;
  if is_v22 {
    if pos + 3 > payload.len() {
      return None;
    }
    mime = String::from_utf8_lossy(&payload[pos..pos + 3]).to_ascii_lowercase();
    pos += 3;
  } else {
    let end = payload[pos..].iter().position(|&b| b == 0)? + pos;
    mime = String::from_utf8_lossy(&payload[pos..end]).to_ascii_lowercase();
    pos = end + 1;
  }
  if pos >= payload.len() {
    return None;
  }
  pos += 1; // picture type
  if enc == 1 || enc == 2 {
    while pos + 1 < payload.len() {
      if payload[pos] == 0 && payload[pos + 1] == 0 {
        pos += 2;
        break;
      }
      pos += 2;
    }
  } else if let Some(rel) = payload[pos..].iter().position(|&b| b == 0) {
    pos += rel + 1;
  }
  if pos >= payload.len() {
    return None;
  }
  let img = &payload[pos..];
  if img.len() <= 32 {
    return None;
  }
  let ext = if mime.contains("png") {
    "png"
  } else if mime.contains("webp") {
    "webp"
  } else if mime.contains("gif") {
    "gif"
  } else {
    "jpg"
  };
  Some((ext, img.to_vec()))
}

#[derive(Default)]
struct ParsedAudioTags {
  title: String,
  artist: String,
  album: String,
  year: String,
  track_num: u32,
  cover: Option<(&'static str, Vec<u8>)>,
}

fn parse_id3v2(buf: &[u8]) -> Option<ParsedAudioTags> {
  if buf.len() < 10 || &buf[0..3] != b"ID3" {
    return None;
  }
  let ver = buf[3];
  let flags = buf[5];
  let tag_size = decode_synchsafe_u32(&buf[6..10]);
  let end = (10 + tag_size).min(buf.len());
  let mut offset = 10usize;
  if (flags & 0x40) != 0 && offset + 4 <= end {
    let ext_size = if ver == 4 {
      decode_synchsafe_u32(&buf[offset..offset + 4])
    } else {
      u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
      ]) as usize
    };
    offset += if ver == 4 { ext_size } else { 4 + ext_size };
  }

  let mut out = ParsedAudioTags::default();
  let header_len = if ver == 2 { 6 } else { 10 };

  while offset + header_len <= end {
    let id_slice = if ver == 2 {
      &buf[offset..offset + 3]
    } else {
      &buf[offset..offset + 4]
    };
    if id_slice.iter().all(|&b| b == 0)
      || !id_slice
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
      break;
    }
    let id = std::str::from_utf8(id_slice).unwrap_or("");
    let size = if ver == 2 {
      ((buf[offset + 3] as usize) << 16)
        | ((buf[offset + 4] as usize) << 8)
        | (buf[offset + 5] as usize)
    } else if ver == 4 {
      decode_synchsafe_u32(&buf[offset + 4..offset + 8])
    } else {
      u32::from_be_bytes([
        buf[offset + 4],
        buf[offset + 5],
        buf[offset + 6],
        buf[offset + 7],
      ]) as usize
    };
    if size == 0 || offset + header_len + size > end {
      break;
    }
    let payload = &buf[offset + header_len..offset + header_len + size];
    offset += header_len + size;

    match id {
      "TIT2" | "TT2" if out.title.is_empty() => out.title = decode_id3_text(payload),
      "TPE1" | "TP1" if out.artist.is_empty() => out.artist = decode_id3_text(payload),
      "TALB" | "TAL" if out.album.is_empty() => out.album = decode_id3_text(payload),
      "TDRC" | "TYER" | "TYE" if out.year.is_empty() => {
        let y = decode_id3_text(payload);
        out.year = y.chars().take(4).collect();
      }
      "TRCK" | "TRK" if out.track_num == 0 => {
        let trk = decode_id3_text(payload);
        if let Some(first) = trk.split('/').next()
          && let Ok(n) = first.trim().parse::<u32>()
        {
          out.track_num = n;
        }
      }
      "APIC" | "PIC" if out.cover.is_none() => {
        out.cover = extract_apic(payload, ver == 2);
      }
      _ => {}
    }
  }
  Some(out)
}

/// Comments of FLAC, Vorbis and Opus files. Returns the picture Ogg files keep there, in base64.
fn read_vorbis_comments(block: &[u8], out: &mut ParsedAudioTags) -> Option<String> {
  let mut picture = None;
  if block.len() < 8 {
    return picture;
  }
  let vendor_len = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as usize;
  let mut p = 4 + vendor_len;
  if p + 4 <= block.len() {
    let count = u32::from_le_bytes([block[p], block[p + 1], block[p + 2], block[p + 3]]) as usize;
    p += 4;
    for _ in 0..count {
      if p + 4 > block.len() {
        break;
      }
      let clen = u32::from_le_bytes([block[p], block[p + 1], block[p + 2], block[p + 3]]) as usize;
      p += 4;
      if p + clen > block.len() {
        break;
      }
      let entry = String::from_utf8_lossy(&block[p..p + clen]);
      p += clen;
      if let Some((k, v)) = entry.split_once('=') {
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim().to_string();
        match key.as_str() {
          "TITLE" if out.title.is_empty() => out.title = val,
          "ARTIST" if out.artist.is_empty() => out.artist = val,
          "ALBUMARTIST" if out.artist.is_empty() => out.artist = val,
          "ALBUM" if out.album.is_empty() => out.album = val,
          "DATE" | "YEAR" if out.year.is_empty() => {
            out.year = val.chars().take(4).collect();
          }
          "TRACKNUMBER" if out.track_num == 0 => {
            if let Some(first) = val.split('/').next()
              && let Ok(n) = first.trim().parse::<u32>()
            {
              out.track_num = n;
            }
          }
          "METADATA_BLOCK_PICTURE" if picture.is_none() => picture = Some(val),
          _ => {}
        }
      }
    }
  }
  picture
}

fn read_flac_picture(block: &[u8]) -> Option<(&'static str, Vec<u8>)> {
  if block.len() <= 32 {
    return None;
  }
  let mut p = 4usize;
  if p + 4 <= block.len() {
    let mime_len =
      u32::from_be_bytes([block[p], block[p + 1], block[p + 2], block[p + 3]]) as usize;
    p += 4;
    if p + mime_len + 4 <= block.len() {
      let mime = String::from_utf8_lossy(&block[p..p + mime_len]).to_ascii_lowercase();
      p += mime_len;
      let desc_len =
        u32::from_be_bytes([block[p], block[p + 1], block[p + 2], block[p + 3]]) as usize;
      p += 4 + desc_len + 16;
      if p + 4 <= block.len() {
        let data_len =
          u32::from_be_bytes([block[p], block[p + 1], block[p + 2], block[p + 3]]) as usize;
        p += 4;
        if data_len > 32 && p + data_len <= block.len() {
          let ext = if mime.contains("png") {
            "png"
          } else if mime.contains("webp") {
            "webp"
          } else {
            "jpg"
          };
          return Some((ext, block[p..p + data_len].to_vec()));
        }
      }
    }
  }
  None
}

fn parse_flac(buf: &[u8]) -> Option<ParsedAudioTags> {
  if buf.len() < 8 || &buf[0..4] != b"fLaC" {
    return None;
  }
  let mut out = ParsedAudioTags::default();
  let mut offset = 4usize;
  while offset + 4 <= buf.len() {
    let header = buf[offset];
    let is_last = (header & 0x80) != 0;
    let block_type = header & 0x7f;
    let block_len = ((buf[offset + 1] as usize) << 16)
      | ((buf[offset + 2] as usize) << 8)
      | (buf[offset + 3] as usize);
    offset += 4;
    if offset + block_len > buf.len() {
      break;
    }
    let block = &buf[offset..offset + block_len];
    offset += block_len;

    if block_type == 4 {
      read_vorbis_comments(block, &mut out);
    } else if block_type == 6 && out.cover.is_none() {
      out.cover = read_flac_picture(block);
    }

    if is_last {
      break;
    }
  }
  Some(out)
}

fn find_folder_cover(track_path: &Path) -> Option<PathBuf> {
  let dir = track_path.parent()?;
  let stem = track_path.file_stem()?.to_str()?;
  let candidates = [
    format!("{stem}.jpg"),
    format!("{stem}.png"),
    format!("{stem}.webp"),
    "cover.jpg".to_string(),
    "cover.jpeg".to_string(),
    "cover.png".to_string(),
    "cover.webp".to_string(),
    "folder.jpg".to_string(),
    "folder.png".to_string(),
    "front.jpg".to_string(),
    "front.png".to_string(),
    "album.jpg".to_string(),
    "album.png".to_string(),
    "artwork.jpg".to_string(),
    "artwork.png".to_string(),
  ];
  for name in candidates {
    let p = dir.join(name);
    if p.is_file() {
      return Some(p);
    }
  }
  None
}

/// File name derived from the image bytes: same picture, same file.
fn cover_file_name(bytes: &[u8], ext: &str) -> String {
  let mut hasher = Sha1::new();
  hasher.update(bytes);
  let hash_hex: String = hasher
    .finalize()
    .iter()
    .take(10)
    .map(|b| format!("{b:02x}"))
    .collect();
  format!("{hash_hex}.{ext}")
}

/// Writes `bytes` under a content-derived name through a unique temporary file and a rename,
/// so concurrent scans never expose a partial image. Returns the final path, or `None` on failure.
fn store_cover(covers_dir: &Path, ext: &str, bytes: &[u8]) -> Option<PathBuf> {
  static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
  let name = cover_file_name(bytes, ext);
  let target = covers_dir.join(&name);
  if target.is_file() {
    return Some(target);
  }
  let pid = std::process::id();
  let (temp, mut file) = loop {
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = covers_dir.join(format!("{name}.{pid}-{n}.tmp"));
    match OpenOptions::new().write(true).create_new(true).open(&temp) {
      Ok(file) => break (temp, file),
      Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
      Err(_) => return None,
    }
  };
  if file.write_all(bytes).and_then(|()| file.flush()).is_err() {
    drop(file);
    let _ = fs::remove_file(&temp);
    return None;
  }
  drop(file);
  if fs::rename(&temp, &target).is_err() {
    let _ = fs::remove_file(&temp);
    return target.is_file().then_some(target);
  }
  Some(target)
}

/// The start of a file, as much of it as its tags need.
fn read_tag_bytes(file: impl Read) -> Vec<u8> {
  let mut file = BufReader::new(file.take(MAX_TAG_BYTES));
  let mut buf = Vec::new();
  if !read_to(&mut file, &mut buf, 10) {
    return buf;
  }
  if buf.starts_with(b"ID3") {
    let end = 10 + decode_synchsafe_u32(&buf[6..10]);
    read_to(&mut file, &mut buf, end);
  } else if buf.starts_with(b"fLaC") {
    // Metadata blocks only, one after the other: the audio follows the last one.
    let mut at = 4;
    while read_to(&mut file, &mut buf, at + 4) {
      let (last, len) = (
        buf[at] & 0x80 != 0,
        u32::from_be_bytes([0, buf[at + 1], buf[at + 2], buf[at + 3]]),
      );
      at += 4 + len as usize;
      if !read_to(&mut file, &mut buf, at) || last {
        buf.truncate(at);
        break;
      }
    }
  } else if buf.starts_with(b"OggS") {
    read_to(&mut file, &mut buf, MAX_TAG_BYTES as usize);
  } else if &buf[4..8] != b"ftyp" {
    // `parse_mp4` reads an MP4 file itself.
    read_to(&mut file, &mut buf, UNKNOWN_HEAD_BYTES);
  }
  buf
}

/// Reads until `buf` holds `len` bytes. `false`: the file, or what can be read of it, is shorter.
fn read_to(file: &mut impl Read, buf: &mut Vec<u8>, len: usize) -> bool {
  let missing = len.saturating_sub(buf.len());
  let _ = file.take(missing as u64).read_to_end(buf);
  buf.len() >= len
}

pub fn extract_local_track_metadata(file_path: &Path) -> Option<Value> {
  extract_local_track_metadata_in(file_path, &paths::local_covers_dir())
}

fn extract_local_track_metadata_in(file_path: &Path, covers_dir: &Path) -> Option<Value> {
  let meta = fs::metadata(file_path).ok()?;
  if !meta.is_file() {
    return None;
  }
  let (size, mtime_ms) = file_stamp(&meta);

  let buf = File::open(file_path)
    .map(read_tag_bytes)
    .unwrap_or_default();

  let tags = parse_id3v2(&buf)
    .or_else(|| parse_flac(&buf))
    .or_else(|| tags::parse_ogg(&buf))
    .or_else(|| duration::aiff_id3(file_path).and_then(|tag| parse_id3v2(&tag)))
    .or_else(|| tags::parse_mp4(file_path))
    .unwrap_or_default();

  // The library is one file rewritten as a whole: a tag of several megabytes must not get into it.
  let short = |text: String| text.chars().take(MAX_TAG_CHARS).collect::<String>();
  let mut title = short(tags.title);
  let mut artist = short(tags.artist);
  let album = short(tags.album);
  let year = tags.year;
  let track_num = tags.track_num;

  let mut cover_url = String::new();
  if let Some((ext, bytes)) = tags.cover
    && fs::create_dir_all(covers_dir).is_ok()
    && let Some(cover_path) = store_cover(covers_dir, ext, &bytes)
  {
    cover_url = path_to_file_url(&cover_path);
  }

  if cover_url.is_empty()
    && let Some(folder_cover) = find_folder_cover(file_path)
  {
    cover_url = path_to_file_url(&folder_cover);
  }

  let stem = file_path
    .file_stem()
    .and_then(|s| s.to_str())
    .unwrap_or("Unknown")
    .trim();
  if title.is_empty() {
    if let Some((lhs, rhs)) = stem.split_once(" - ") {
      if artist.is_empty() {
        artist = lhs.trim().to_string();
      }
      title = rhs.trim().to_string();
    } else {
      title = stem.to_string();
    }
  }
  if artist.is_empty() {
    artist = "Unknown Artist".to_string();
  }

  let mut id_hasher = Sha1::new();
  id_hasher.update(file_path.to_string_lossy().as_bytes());
  let file_hash: String = id_hasher
    .finalize()
    .iter()
    .take(16)
    .map(|b| format!("{b:02x}"))
    .collect();

  let file_name = file_path
    .file_name()
    .and_then(|n| n.to_str())
    .unwrap_or_default()
    .to_string();
  let file_url = path_to_file_url(file_path);

  Some(json!({
    "id": format!("local_{file_hash}"),
    "path": file_path.to_string_lossy().to_string(),
    "url": file_url,
    "fileUrl": file_url,
    "name": file_name,
    "size": size,
    "mtimeMs": mtime_ms,
    "title": title,
    "artist": artist,
    "album": album,
    "year": year,
    "trackNum": track_num,
    "trackNumber": track_num,
    // Unknown is null: 0 marks an entry written before the duration was read.
    "duration": duration::read_duration(file_path),
    "thumbnail": cover_url,
    "cover": cover_url,
    "coverUrl": cover_url,
    "platform": "local",
  }))
}

/// Reads the tags of the given files.
pub fn local_files_metadata(files: Vec<PathBuf>) -> Vec<Value> {
  files
    .into_iter()
    .filter_map(|p| extract_local_track_metadata(&p))
    .collect()
}

/// Names of a path, to tell by whole components whether a folder holds another one. Lowercased on Windows,
/// where paths ignore case.
#[must_use]
pub fn path_key(path: &Path) -> Vec<String> {
  path
    .components()
    .map(|part| {
      let name = part.as_os_str().to_string_lossy();
      if cfg!(windows) {
        name.to_lowercase()
      } else {
        name.into_owned()
      }
    })
    .collect()
}

/// What the library holds on a path, for a reading of the followed folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
  /// A file of the library: its size and `mtimeMs`, `None` when the entry does not say.
  File(Option<(u64, u64)>),
  /// Removed by hand: a reading does not bring it back.
  Removed,
}

/// What a reading of folders found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FolderScan {
  pub added: Vec<Value>,
  /// Known files whose size or date changed, read again.
  pub changed: Vec<Value>,
  /// Known files under one of the folders that are not there any more.
  pub missing: Vec<String>,
  /// New files were left out for lack of room.
  pub truncated: bool,
}

/// Reads the followed folders. A file whose size and date are those of `known` is not opened; `room` new files at
/// most are read.
#[must_use]
pub fn scan_folders(
  folders: &[PathBuf],
  known: &HashMap<String, Known>,
  room: usize,
) -> FolderScan {
  scan_folders_with(folders, known, room, |path| {
    can_be_read(path)
      .then(|| extract_local_track_metadata(path))
      .flatten()
  })
}

/// A file that cannot be read for now (held by another program, cloud file while offline) is read next time: read
/// now, it would lose its title.
fn can_be_read(path: &Path) -> bool {
  File::open(path)
    .and_then(|mut file| file.read(&mut [0]))
    .is_ok()
}

fn scan_folders_with(
  folders: &[PathBuf],
  known: &HashMap<String, Known>,
  room: usize,
  mut read: impl FnMut(&Path) -> Option<Value>,
) -> FolderScan {
  // Matched by key: Windows gives the same file under another case.
  let known: HashMap<Vec<String>, (&str, Known)> = known
    .iter()
    .map(|(path, entry)| (path_key(Path::new(path)), (path.as_str(), *entry)))
    .collect();
  let mut seen = HashSet::new();
  let mut scan = FolderScan::default();
  for folder in folders {
    walk_audio_files(folder, 0, &mut |path, entry| {
      let key = path_key(&path);
      match known.get(&key) {
        _ if !seen.insert(key) => {}
        Some((_, Known::Removed)) => {}
        // Read under the path of the library: it is the identity of its entry.
        Some((name, Known::File(stamp))) => {
          let now = entry.metadata().ok().map(|meta| file_stamp(&meta));
          if (stamp.is_none() || *stamp != now)
            && let Some(track) = read(Path::new(name))
          {
            scan.changed.push(track);
          }
        }
        None if scan.added.len() >= room => scan.truncated = true,
        None => scan.added.extend(read(&path)),
      }
    });
  }
  // After the walk: a drive unplugged meanwhile counts as unreachable.
  let roots: Vec<(Vec<String>, bool)> = folders
    .iter()
    .map(|folder| (path_key(folder), folder.is_dir()))
    .collect();
  for (key, (name, entry)) in &known {
    if matches!(entry, Known::File(_))
      && !seen.contains(key)
      && let Some(&(_, reachable)) = roots.iter().find(|(root, _)| key.starts_with(root))
      // An unreachable folder is not asked about each of its files.
      && (!reachable || is_gone(Path::new(name)))
    {
      scan.missing.push((*name).to_string());
    }
  }
  scan
}

fn is_gone(path: &Path) -> bool {
  fs::metadata(path)
    .is_err_and(|e| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}

/// Size and `mtimeMs` of a file, as its entry keeps them.
fn file_stamp(meta: &fs::Metadata) -> (u64, u64) {
  let mtime_ms = meta
    .modified()
    .ok()
    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    .map(|d| d.as_millis() as u64)
    .unwrap_or(0);
  (meta.len(), mtime_ms)
}

/// Calls `visit` on each audio file under `dir`, by name: some disks give them in no order. Links and junctions are
/// not followed.
fn walk_audio_files(dir: &Path, depth: usize, visit: &mut impl FnMut(PathBuf, &DirEntry)) {
  if depth > MAX_FOLDER_DEPTH {
    return;
  }
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  let mut entries: Vec<DirEntry> = entries.filter_map(|e| e.ok()).collect();
  entries.sort_by_key(DirEntry::file_name);
  for entry in entries {
    let name = entry.file_name();
    if name.to_string_lossy().starts_with('.') {
      continue;
    }
    let full = entry.path();
    let Ok(ft) = entry.file_type() else {
      continue;
    };
    if ft.is_dir() {
      walk_audio_files(&full, depth + 1, visit);
    } else if ft.is_file() && is_audio_file(&full) {
      visit(full, &entry);
    }
  }
}

pub fn rescan_local_metadata(paths: Vec<String>) -> Vec<Value> {
  let mut out = Vec::new();
  for p in paths.into_iter().take(3000) {
    let pb = PathBuf::from(&p);
    if pb.is_file()
      && can_be_read(&pb)
      && let Some(meta) = extract_local_track_metadata(&pb)
    {
      out.push(meta);
    }
  }
  out
}

/// Proposed file name and content of the playlist export.
#[must_use]
pub fn playlists_export(payload: &Value) -> (String, String) {
  let default_name = payload
    .get("defaultName")
    .and_then(Value::as_str)
    .filter(|s| !s.trim().is_empty())
    .unwrap_or("playlists.json");
  let content = if let Some(c) = payload.get("content").and_then(Value::as_str) {
    c.to_string()
  } else if let Some(d) = payload.get("data") {
    serde_json::to_string_pretty(d).unwrap_or_default()
  } else {
    serde_json::to_string_pretty(payload).unwrap_or_default()
  };
  (default_name.to_string(), content)
}

/// Writes the playlist export to the chosen location.
#[must_use]
pub fn write_playlists_export(file_path: &Path, content: &str) -> Value {
  match fs::write(file_path, content) {
    Ok(()) => json!({
      "success": true,
      "canceled": false,
      "filePath": file_path.to_string_lossy().to_string(),
    }),
    Err(err) => json!({
      "success": false,
      "canceled": false,
      "error": err.to_string(),
    }),
  }
}

/// Largest account, as a file and once inflated. The `.rfacc` key is public (it only encodes the file):
/// anyone can craft one.
const MAX_ACCOUNT_BYTES: u64 = 64 * 1024 * 1024;
const ACCOUNT_TOO_LARGE: &str = "Account file too large (64 MB max)";

fn rfacc_key() -> [u8; 32] {
  let mut hasher = Sha256::new();
  hasher.update(b"riff-account-key-v1");
  let digest = hasher.finalize();
  let mut key = [0u8; 32];
  key.copy_from_slice(&digest);
  key
}

fn encrypt_account(data_obj: &Value) -> Result<Vec<u8>, String> {
  let json_str = if let Some(s) = data_obj.as_str() {
    s.to_string()
  } else {
    serde_json::to_string(data_obj).map_err(|e| e.to_string())?
  };

  if json_str.len() as u64 > MAX_ACCOUNT_BYTES || too_many_values(&json_str) {
    return Err("Account too large to be exported".to_string());
  }
  seal_account(&json_str)
}

fn seal_account(text: &str) -> Result<Vec<u8>, String> {
  let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
  encoder
    .write_all(text.as_bytes())
    .map_err(|e| e.to_string())?;
  let compressed = encoder.finish().map_err(|e| e.to_string())?;

  let mut iv = [0u8; 12];
  getrandom::fill(&mut iv).map_err(|e| e.to_string())?;

  let key = rfacc_key();
  let cipher = Aes256Gcm::new((&key).into());
  let nonce = Nonce::from(iv);
  let ct_with_tag = cipher
    .encrypt(&nonce, compressed.as_slice())
    .map_err(|e| e.to_string())?;
  if ct_with_tag.len() < 16 {
    return Err("Encryption failed".to_string());
  }
  let split_at = ct_with_tag.len() - 16;
  let (encrypted, tag) = ct_with_tag.split_at(split_at);

  let mut out = Vec::with_capacity(4 + 12 + 16 + encrypted.len());
  out.extend_from_slice(b"RFAC");
  out.extend_from_slice(&iv);
  out.extend_from_slice(tag);
  out.extend_from_slice(encrypted);
  Ok(out)
}

fn decrypt_account(buffer: &[u8]) -> Result<Value, String> {
  if buffer.len() < 32 {
    return Err("Invalid account file".to_string());
  }
  if &buffer[0..4] != b"RFAC" {
    return Err("Invalid file header".to_string());
  }
  let iv = &buffer[4..16];
  let tag = &buffer[16..32];
  let encrypted = &buffer[32..];

  let mut ct_with_tag = Vec::with_capacity(encrypted.len() + 16);
  ct_with_tag.extend_from_slice(encrypted);
  ct_with_tag.extend_from_slice(tag);

  let key = rfacc_key();
  let cipher = Aes256Gcm::new((&key).into());
  let nonce = Nonce::try_from(iv).map_err(|_| "Invalid or corrupted account file".to_string())?;
  let decrypted = cipher
    .decrypt(&nonce, ct_with_tag.as_slice())
    .map_err(|_| "Invalid or corrupted account file".to_string())?;

  let mut decompressed = String::new();
  DeflateDecoder::new(decrypted.as_slice())
    .take(MAX_ACCOUNT_BYTES + 1)
    .read_to_string(&mut decompressed)
    .map_err(|e| e.to_string())?;
  if decompressed.len() as u64 > MAX_ACCOUNT_BYTES {
    return Err(ACCOUNT_TOO_LARGE.to_string());
  }
  parse_account(&decompressed)
}

fn parse_account(text: &str) -> Result<Value, String> {
  if too_many_values(text) {
    return Err(ACCOUNT_TOO_LARGE.to_string());
  }
  serde_json::from_str(text).map_err(|e| e.to_string())
}

/// Proposed file name for the account export.
#[must_use]
pub fn account_export_name(payload: &Value) -> String {
  payload
    .get("defaultName")
    .and_then(Value::as_str)
    .filter(|s| !s.trim().is_empty())
    .unwrap_or("riff-account.rfacc")
    .to_string()
}

/// Encrypts the account and writes it to the chosen location.
#[must_use]
pub fn write_account_export(file_path: &Path, payload: &Value) -> Value {
  match encrypt_account(payload)
    .and_then(|bytes| fs::write(file_path, bytes).map_err(|e| e.to_string()))
  {
    Ok(()) => json!({
      "success": true,
      "canceled": false,
      "filePath": file_path.to_string_lossy().to_string(),
    }),
    Err(err) => json!({
      "success": false,
      "canceled": false,
      "error": err,
    }),
  }
}

fn read_account_bytes(file_path: &Path) -> Result<Vec<u8>, String> {
  let file = File::open(file_path).map_err(|e| e.to_string())?;
  let mut raw = Vec::new();
  file
    .take(MAX_ACCOUNT_BYTES + 1)
    .read_to_end(&mut raw)
    .map_err(|e| e.to_string())?;
  if raw.len() as u64 > MAX_ACCOUNT_BYTES {
    return Err(ACCOUNT_TOO_LARGE.to_string());
  }
  Ok(raw)
}

/// Reads an account file (encrypted `.rfacc` or old JSON).
#[must_use]
pub fn read_account_file(file_path: &Path) -> Value {
  let raw = match read_account_bytes(file_path) {
    Ok(b) => b,
    Err(err) => {
      return json!({
        "success": false,
        "canceled": false,
        "error": err
      });
    }
  };

  let parsed = if raw.len() >= 4 && &raw[0..4] == b"RFAC" {
    decrypt_account(&raw)
  } else {
    String::from_utf8(raw)
      .map_err(|e| e.to_string())
      .and_then(|s| parse_account(&s))
  };

  match parsed {
    Ok(data) => json!({
      "success": true,
      "canceled": false,
      "data": data,
      "filePath": file_path.to_string_lossy().to_string(),
    }),
    Err(err) => json!({
      "success": false,
      "canceled": false,
      "error": err,
    }),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// An AIFF file whose `ID3 ` chunk follows the audio, of an odd length, as written by taggers.
  fn aiff_of(kind: &[u8; 4], id3_size: u32, id3: &[u8]) -> Vec<u8> {
    let mut file = b"FORM\0\0\0\0".to_vec();
    file.extend_from_slice(kind);
    file.extend_from_slice(b"SSND\0\0\0\x03abc\0ID3 ");
    file.extend_from_slice(&id3_size.to_be_bytes());
    file.extend_from_slice(id3);
    file
  }

  #[test]
  fn the_id3_chunk_of_an_aiff_file_is_read_and_a_damaged_one_never_panics() {
    let dir = crate::test_temp::TempDir::new("aiff-tags");
    let tag = id3_tag(
      &[
        id3_frame(b"TIT2", b"\x00Song"),
        id3_frame(b"TPE1", b"\x00Band"),
      ]
      .concat(),
    );
    let size = tag.len() as u32;
    let read = |name: &str, bytes: &[u8]| {
      let path = dir.join(name);
      fs::write(&path, bytes).unwrap();
      let meta = extract_local_track_metadata_in(&path, &dir).unwrap();
      let text = |key: &str| meta[key].as_str().unwrap().to_string();
      (text("title"), text("artist"))
    };
    let tagged = ("Song".to_string(), "Band".to_string());
    assert_eq!(read("a.aiff", &aiff_of(b"AIFF", size, &tag)), tagged);
    assert_eq!(read("b.aif", &aiff_of(b"AIFC", size, &tag)), tagged);
    let unread = |title: &str| (title.to_string(), "Unknown Artist".to_string());
    for (name, announced, content) in [
      ("longer.aiff", size + 1_000, &tag[..5]),
      ("endless.aiff", u32::MAX, &tag[..0]),
    ] {
      let stem = name.trim_end_matches(".aiff");
      let file = aiff_of(b"AIFF", announced, content);
      assert_eq!(read(name, &file), unread(stem));
    }
    assert_eq!(read("bare.aiff", b"FORM\0\0\0\x04AIFF"), unread("bare"));
  }

  #[test]
  fn unsupported_containers_are_rejected() {
    for name in ["b.webm", "c.wma"] {
      assert!(!is_audio_file(Path::new(name)), "{name}");
    }
    for name in [
      "a.mp3", "b.m4a", "c.flac", "d.wav", "e.ogg", "f.aac", "g.opus", "h.aif", "i.AIFF",
    ] {
      assert!(is_audio_file(Path::new(name)), "{name}");
    }
  }

  /// `.rfacc` file produced with aes-gcm 0.10.3: the on-disk format must not change.
  const ACCOUNT_REFERENCE_HEX: &str = "524641432402777f9ce342f31c49b2cecb8e5abb74b3bd1ac085d2d3644eca7859b2a427e9333e3e1e9ab99b945f667ec350b14d94b8957255749a74a4e751bf2e43";

  fn hex_decode(hex: &str) -> Vec<u8> {
    (0..hex.len())
      .step_by(2)
      .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
      .collect()
  }

  #[test]
  fn account_file_written_by_previous_cipher_version_still_decrypts() {
    let buffer = hex_decode(ACCOUNT_REFERENCE_HEX);
    let value = decrypt_account(&buffer).unwrap();
    assert_eq!(value, json!({"name": "reference", "n": [1, 2, 3]}));
  }

  fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("riff-local-media-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
  }

  fn image(seed: u8) -> Vec<u8> {
    vec![seed; 64]
  }

  /// Minimal ID3v2.3 file holding only a PNG picture frame.
  fn write_tagged_file(path: &Path, picture: &[u8]) {
    let mut payload = vec![0u8];
    payload.extend_from_slice(b"image/png\0");
    payload.push(3);
    payload.push(0);
    payload.extend_from_slice(picture);
    let mut frame = b"APIC".to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&payload);
    let size = frame.len();
    let mut file = b"ID3\x03\x00\x00".to_vec();
    file.extend_from_slice(&[
      ((size >> 21) & 0x7f) as u8,
      ((size >> 14) & 0x7f) as u8,
      ((size >> 7) & 0x7f) as u8,
      (size & 0x7f) as u8,
    ]);
    file.extend_from_slice(&frame);
    fs::write(path, file).unwrap();
  }

  #[test]
  fn a_huge_tag_is_cut() {
    let dir = scratch_dir("huge");
    let path = dir.join("a.mp3");
    let text = [&[0], "x".repeat(20_000).as_bytes()].concat();
    let mut frame = b"TIT2".to_vec();
    frame.extend_from_slice(&(text.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(&text);
    let mut file = b"ID3\x03\x00\x00\x00\x01\x7f\x7f".to_vec();
    file.extend_from_slice(&frame);
    fs::write(&path, file).unwrap();
    let title = extract_local_track_metadata_in(&path, &dir).unwrap()["title"].clone();
    assert_eq!(title.as_str().unwrap().len(), MAX_TAG_CHARS);
    let _ = fs::remove_dir_all(&dir);
  }

  fn cover_url_of(path: &Path, covers: &Path) -> String {
    extract_local_track_metadata_in(path, covers).unwrap()["coverUrl"]
      .as_str()
      .unwrap()
      .to_string()
  }

  fn file_count(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
  }

  #[test]
  fn two_tracks_with_the_same_picture_share_one_cover_file() {
    let dir = scratch_dir("shared");
    let covers = dir.join("covers");
    fs::create_dir_all(&covers).unwrap();
    let picture = image(7);
    let first = store_cover(&covers, "png", &picture).unwrap();
    let second = store_cover(&covers, "png", &picture).unwrap();
    assert_eq!(first, second);
    assert_eq!(file_count(&covers), 1);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn tracks_extracted_with_the_same_picture_get_the_same_cover_url() {
    let dir = scratch_dir("same-url");
    let covers = dir.join("covers");
    let picture = image(11);
    let (a, b) = (dir.join("a.mp3"), dir.join("b.mp3"));
    write_tagged_file(&a, &picture);
    write_tagged_file(&b, &picture);
    let url = cover_url_of(&a, &covers);
    assert!(url.starts_with("file:"), "{url}");
    assert_eq!(url, cover_url_of(&b, &covers));
    assert_eq!(file_count(&covers), 1);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_changed_mtime_with_the_same_picture_keeps_the_cover_url() {
    let dir = scratch_dir("mtime");
    let covers = dir.join("covers");
    let track = dir.join("a.mp3");
    write_tagged_file(&track, &image(13));
    let before = cover_url_of(&track, &covers);
    let files_before = file_count(&covers);
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    File::options()
      .write(true)
      .open(&track)
      .unwrap()
      .set_modified(later)
      .unwrap();
    assert_eq!(before, cover_url_of(&track, &covers));
    assert_eq!(files_before, 1);
    assert_eq!(file_count(&covers), files_before);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn different_pictures_get_different_cover_files() {
    let dir = scratch_dir("different");
    let covers = dir.join("covers");
    fs::create_dir_all(&covers).unwrap();
    let first = store_cover(&covers, "png", &image(1)).unwrap();
    let second = store_cover(&covers, "png", &image(2)).unwrap();
    assert_ne!(first, second);
    assert_eq!(file_count(&covers), 2);
    let (a, b) = (dir.join("a.mp3"), dir.join("b.mp3"));
    write_tagged_file(&a, &image(21));
    write_tagged_file(&b, &image(22));
    assert_ne!(cover_url_of(&a, &covers), cover_url_of(&b, &covers));
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn no_temporary_file_remains_after_storing_a_cover() {
    let dir = scratch_dir("temp");
    let covers = dir.join("covers");
    fs::create_dir_all(&covers).unwrap();
    store_cover(&covers, "png", &image(5)).unwrap();
    store_cover(&covers, "png", &image(5)).unwrap();
    let names: Vec<String> = fs::read_dir(&covers)
      .unwrap()
      .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn concurrent_stores_of_the_same_cover_leave_one_intact_file() {
    let dir = scratch_dir("concurrent");
    let covers = dir.join("covers");
    fs::create_dir_all(&covers).unwrap();
    let picture = vec![0xAB; 512 * 1024];
    let results: Vec<Option<PathBuf>> = std::thread::scope(|s| {
      let handles: Vec<_> = (0..8)
        .map(|_| s.spawn(|| store_cover(&covers, "png", &picture)))
        .collect();
      handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let first = results[0].clone().unwrap();
    assert!(results.iter().all(|r| r.as_ref() == Some(&first)));
    assert_eq!(file_count(&covers), 1);
    assert_eq!(fs::read(&first).unwrap(), picture);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_failed_store_leaves_no_temporary_file() {
    let dir = scratch_dir("failed");
    let covers = dir.join("covers");
    let picture = image(3);
    fs::create_dir_all(covers.join(cover_file_name(&picture, "png"))).unwrap();
    assert!(store_cover(&covers, "png", &picture).is_none());
    assert_eq!(file_count(&covers), 1);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn storing_a_cover_in_a_missing_folder_fails_without_panic() {
    let dir = scratch_dir("missing");
    assert!(store_cover(&dir.join("absent"), "png", &image(9)).is_none());
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn an_account_file_that_inflates_past_the_limit_is_refused() {
    let bomb = " ".repeat(64 * 1024 * 1024) + "1";
    let sealed = seal_account(&bomb).unwrap();
    assert!(sealed.len() < 1024 * 1024, "{}", sealed.len());
    let error = decrypt_account(&sealed).unwrap_err();
    assert!(error.contains("too large"), "{error}");
  }

  #[test]
  fn an_account_file_over_the_limit_is_not_read_in_memory() {
    let dir = scratch_dir("account-size");
    let path = dir.join("huge.rfacc");
    File::create(&path)
      .unwrap()
      .set_len(64 * 1024 * 1024 + 1)
      .unwrap();
    let read = read_account_file(&path);
    assert_eq!(read["success"], false);
    assert!(
      read["error"].as_str().unwrap().contains("too large"),
      "{read}"
    );
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn an_account_too_large_to_be_read_back_is_not_exported() {
    let dir = scratch_dir("account-export");
    let path = dir.join("a.rfacc");
    let written = write_account_export(&path, &Value::String(" ".repeat(64 * 1024 * 1024 + 1)));
    assert_eq!(written["success"], false);
    assert!(!path.exists());
    let _ = fs::remove_dir_all(&dir);
  }

  /// A few kilobytes of `[0,0,…]` inflate to a text under the limit, then to gigabytes of values.
  #[test]
  fn an_account_made_of_millions_of_tiny_values_is_refused() {
    let bomb = format!("[{}0]", "0,".repeat(8_000_000));
    // Not `unwrap_err`: a failure would print the millions of values.
    let Err(error) = decrypt_account(&seal_account(&bomb).unwrap()) else {
      panic!("accepted");
    };
    assert!(error.contains("too large"), "{error}");
    let dir = scratch_dir("account-values");
    let path = dir.join("old.json");
    fs::write(&path, &bomb).unwrap();
    assert_eq!(read_account_file(&path)["success"], false);
    let _ = fs::remove_dir_all(&dir);
  }

  fn id3_frame(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut frame = id.to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(payload);
    frame
  }

  fn id3_tag(frames: &[u8]) -> Vec<u8> {
    let size = frames.len();
    let mut tag = b"ID3\x03\x00\x00".to_vec();
    tag.extend([21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8));
    tag.extend_from_slice(frames);
    tag
  }

  fn flac_block(kind: u8, content: &[u8]) -> Vec<u8> {
    let mut block = vec![kind];
    block.extend_from_slice(&(content.len() as u32).to_be_bytes()[1..]);
    block.extend_from_slice(content);
    block
  }

  fn vorbis_comments(comments: &[&str]) -> Vec<u8> {
    let mut block = 0u32.to_le_bytes().to_vec();
    block.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for comment in comments {
      block.extend_from_slice(&(comment.len() as u32).to_le_bytes());
      block.extend_from_slice(comment.as_bytes());
    }
    block
  }

  /// Bytes read from `file`, whose tags must come out as when 4 MB of it were read.
  fn read_for(file: &[u8]) -> usize {
    let tags = |bytes: &[u8]| {
      let tags = parse_id3v2(bytes)
        .or_else(|| parse_flac(bytes))
        .or_else(|| tags::parse_ogg(bytes))
        .unwrap_or_default();
      (
        tags.title,
        tags.artist,
        tags.album,
        tags.track_num,
        tags.cover,
      )
    };
    let read = read_tag_bytes(file);
    assert_eq!(
      tags(&read),
      tags(&file[..file.len().min(MAX_TAG_BYTES as usize)])
    );
    read.len()
  }

  static AUDIO: [u8; 200_000] = [0xaa; 200_000];

  #[test]
  fn an_mp3_is_read_up_to_the_end_of_its_tag() {
    let mut picture = b"\x00image/png\x00\x03\x00".to_vec();
    picture.extend_from_slice(&[7; 90_000]);
    let mut tag = id3_tag(
      &[
        id3_frame(b"TIT2", b"\x00Song"),
        id3_frame(b"APIC", &picture),
      ]
      .concat(),
    );
    let tag_len = tag.len();
    tag.extend_from_slice(&AUDIO);
    assert_eq!(read_for(&tag), tag_len);
    assert_eq!(
      read_for(&tag[..tag_len - 5]),
      tag_len - 5,
      "cut inside the tag"
    );
    let huge = id3_tag(&vec![0; MAX_TAG_BYTES as usize + 100]);
    assert_eq!(read_for(&huge), MAX_TAG_BYTES as usize);
  }

  #[test]
  fn a_flac_is_read_up_to_the_end_of_its_metadata_blocks() {
    let mut file = b"fLaC".to_vec();
    file.extend(flac_block(0, &[0; 34]));
    file.extend(flac_block(
      4,
      &vorbis_comments(&["TITLE=Song", "ARTIST=Someone"]),
    ));
    file.extend(flac_block(0x81, &[0; 9_000]));
    let blocks = file.len();
    file.extend_from_slice(&AUDIO);
    assert_eq!(read_for(&file), blocks);
    assert_eq!(read_for(&file[..50]), 50, "cut inside a block");
    let mut endless = b"fLaC".to_vec();
    endless.resize(MAX_TAG_BYTES as usize + 100, 0);
    assert_eq!(read_for(&endless), MAX_TAG_BYTES as usize, "no last block");
  }

  #[test]
  fn an_unknown_header_is_read_on_64_kb_ogg_as_before_and_mp4_not_at_all() {
    let with = |head: &[u8]| [head, &AUDIO].concat();
    assert_eq!(read_for(&with(b"RIFF\x00\x00\x00\x00WAVE")), 64 * 1024);
    assert_eq!(read_for(&with(b"\xff\xfb\x90\x00")), 64 * 1024);
    assert_eq!(read_for(&with(b"OggS")), AUDIO.len() + 4);
    assert_eq!(read_for(&with(b"\x00\x00\x00\x20ftypM4A ")), 10);
    assert_eq!(read_for(b"abc"), 3);
    assert_eq!(read_for(b""), 0);
  }

  /// A reading that opens no real cover folder, and the files it opened.
  fn scan(
    folders: &[&Path],
    known: &HashMap<String, Known>,
    room: usize,
    covers: &Path,
  ) -> (FolderScan, usize) {
    let folders: Vec<PathBuf> = folders.iter().map(|folder| folder.to_path_buf()).collect();
    let mut opened = 0;
    let scan = scan_folders_with(&folders, known, room, |path| {
      opened += 1;
      File::open(path).ok()?;
      extract_local_track_metadata_in(path, covers)
    });
    (scan, opened)
  }

  /// The library after `scan` found these files.
  fn known_of(tracks: &[Value]) -> HashMap<String, Known> {
    tracks
      .iter()
      .map(|track| {
        let stamp = (
          track["size"].as_u64().unwrap(),
          track["mtimeMs"].as_u64().unwrap(),
        );
        let path = track["path"].as_str().unwrap().to_string();
        (path, Known::File(Some(stamp)))
      })
      .collect()
  }

  fn names(tracks: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = tracks
      .iter()
      .map(|track| track["name"].as_str().unwrap().to_string())
      .collect();
    names.sort_unstable();
    names
  }

  fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
  }

  #[test]
  fn folders_are_walked_sixteen_levels_deep() {
    let dir = scratch_dir("deep");
    let mut at = dir.clone();
    for level in 1..=MAX_FOLDER_DEPTH + 1 {
      at.push("d");
      fs::create_dir_all(&at).unwrap();
      fs::write(at.join(format!("{level}.mp3")), b"").unwrap();
    }
    let (found, _) = scan(
      &[&dir],
      &HashMap::new(),
      MAX_LOCAL_FILES,
      &dir.join("covers"),
    );
    assert_eq!(found.added.len(), MAX_FOLDER_DEPTH);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_folder_reading_reads_new_and_changed_files_only() {
    let dir = scratch_dir("scan");
    let covers = dir.join("covers");
    let music = dir.join("music");
    fs::create_dir_all(music.join("album")).unwrap();
    let (a, b) = (music.join("a.mp3"), music.join("album").join("b.mp3"));
    fs::write(&a, b"one").unwrap();
    fs::write(&b, b"two").unwrap();
    fs::write(music.join("notes.txt"), b"no").unwrap();
    let (first, opened) = scan(&[&music], &HashMap::new(), 10, &covers);
    assert_eq!(names(&first.added), ["a.mp3", "b.mp3"]);
    assert_eq!((opened, first.truncated), (2, false));
    let known = known_of(&first.added);
    let (again, opened) = scan(&[&music], &known, 0, &covers);
    assert_eq!((again, opened), (FolderScan::default(), 0));

    fs::write(&b, b"a longer one").unwrap();
    fs::write(music.join("c.mp3"), b"three").unwrap();
    let (next, opened) = scan(&[&music], &known, 10, &covers);
    assert_eq!(names(&next.added), ["c.mp3"]);
    assert_eq!(names(&next.changed), ["b.mp3"]);
    assert_eq!(opened, 2);
    assert!(next.missing.is_empty());

    let mut undated = known.clone();
    undated.insert(text(&a), Known::File(None));
    let (next, _) = scan(&[&music], &undated, 10, &covers);
    assert_eq!(names(&next.changed), ["a.mp3", "b.mp3"]);
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_folder_is_read_in_the_order_of_its_names() {
    let dir = scratch_dir("order");
    for n in (1..=30).rev() {
      fs::write(dir.join(format!("{n:02}.mp3")), b"one").unwrap();
    }
    let (found, _) = scan(&[&dir], &HashMap::new(), 100, &dir.join("covers"));
    let read: Vec<&str> = found
      .added
      .iter()
      .filter_map(|track| track["name"].as_str())
      .collect();
    assert!(read.is_sorted() && read.len() == 30, "{read:?}");
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn a_folder_reading_tells_the_missing_files_and_nothing_more() {
    let dir = scratch_dir("gone");
    let covers = dir.join("covers");
    let (music, usb, empty) = (dir.join("music"), dir.join("usb"), dir.join("empty"));
    for folder in [&music, &usb, &empty] {
      fs::create_dir_all(folder).unwrap();
    }
    fs::write(music.join("a.mp3"), b"one").unwrap();
    fs::write(music.join("b.mp3"), b"two").unwrap();
    fs::write(usb.join("c.mp3"), b"three").unwrap();
    let folders: [&Path; 3] = [&music, &usb, &empty];
    let (first, _) = scan(&folders, &HashMap::new(), 10, &covers);
    let mut known = known_of(&first.added);
    let elsewhere = dir.join("elsewhere.mp3");
    known.insert(text(&elsewhere), Known::File(Some((1, 1))));

    fs::remove_file(music.join("b.mp3")).unwrap();
    fs::rename(&usb, dir.join("unplugged")).unwrap();
    let (mut gone, opened) = scan(&folders, &known, 10, &covers);
    gone.missing.sort_unstable();
    assert_eq!(
      gone.missing,
      [text(&music.join("b.mp3")), text(&usb.join("c.mp3"))]
    );
    assert_eq!((gone.added.len(), gone.changed.len(), opened), (0, 0, 0));

    fs::rename(dir.join("unplugged"), &usb).unwrap();
    let (back, opened) = scan(&folders, &known, 10, &covers);
    assert_eq!(back.missing, [text(&music.join("b.mp3"))]);
    assert_eq!((back.added.len(), back.changed.len(), opened), (0, 0, 0));
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn removed_files_are_neither_read_nor_missed() {
    let dir = scratch_dir("removed");
    fs::write(dir.join("a.mp3"), b"one").unwrap();
    let known = HashMap::from([
      (text(&dir.join("a.mp3")), Known::Removed),
      (text(&dir.join("deleted.mp3")), Known::Removed),
    ]);
    let (found, opened) = scan(&[&dir], &known, 10, &dir.join("covers"));
    assert_eq!((found, opened), (FolderScan::default(), 0));
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn known_files_take_no_room() {
    let dir = scratch_dir("room");
    let covers = dir.join("covers");
    for i in 0..2001 {
      fs::write(dir.join(format!("{i}.mp3")), b"").unwrap();
    }
    // The same folder twice: a file counts once.
    let (all, _) = scan(&[&dir, &dir], &HashMap::new(), MAX_LOCAL_FILES, &covers);
    assert_eq!((all.added.len(), all.truncated), (2001, false));
    let known = known_of(&all.added[3..]);
    let (rest, _) = scan(&[&dir], &known, 3, &covers);
    assert_eq!((rest.added.len(), rest.truncated), (3, false));
    let (cut, opened) = scan(&[&dir], &known, 2, &covers);
    assert_eq!((cut.added.len(), cut.truncated, opened), (2, true, 2));
    assert!(cut.missing.is_empty() && cut.changed.is_empty());
    let _ = fs::remove_dir_all(&dir);
  }

  #[cfg(unix)]
  #[test]
  fn an_unreadable_subfolder_misses_nothing_and_links_are_not_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = scratch_dir("denied");
    let covers = dir.join("covers");
    let (music, closed) = (dir.join("music"), dir.join("music").join("closed"));
    fs::create_dir_all(&closed).unwrap();
    fs::write(closed.join("a.mp3"), b"one").unwrap();
    fs::write(music.join("locked.mp3"), b"two").unwrap();
    symlink(&music, music.join("loop")).unwrap();
    let (first, _) = scan(&[&music], &HashMap::new(), 10, &covers);
    assert_eq!(names(&first.added), ["a.mp3", "locked.mp3"]);
    let known = known_of(&first.added[..]);

    let allow = |path: &Path, mode: u32| {
      fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(&closed, 0o000);
    allow(&music.join("locked.mp3"), 0o000);
    let (shut, _) = scan(&[&music], &known, 10, &covers);
    let (new, _) = scan(&[&music], &HashMap::new(), 10, &covers);
    let again = rescan_local_metadata(vec![text(&music.join("locked.mp3"))]);
    allow(&closed, 0o755);
    allow(&music.join("locked.mp3"), 0o644);
    assert!(again.is_empty(), "its title would be lost");
    assert_eq!(shut, FolderScan::default());
    assert!(new.added.is_empty(), "a file that cannot be opened waits");
    let _ = fs::remove_dir_all(&dir);
  }
}
