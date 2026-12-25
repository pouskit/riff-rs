//! Duration of a local audio file, read from its headers: the file is never read whole. Every number comes from
//! the file and is checked.

use super::{MAX_TAG_BYTES, decode_synchsafe_u32, tags};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// A longer duration comes from a damaged header.
const MAX_SECS: f64 = 7.0 * 86_400.0;
/// End of an Ogg file searched for its last page.
const OGG_TAIL: u64 = 64 * 1024;
/// Searched for the first MP3 frame, after the ID3 tag.
const MP3_WINDOW: u64 = 16 * 1024;
/// Chunks examined in a WAV or AIFF file.
const MAX_CHUNKS: usize = 1_000;

/// Seconds, `None` when the headers do not tell.
pub(super) fn read_duration(path: &Path) -> Option<f64> {
  let mp3 = path
    .extension()
    .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"));
  let mut file = File::open(path).ok()?;
  let len = file.metadata().ok()?.len();
  duration_of(&mut file, len, mp3)
}

/// `mp3`: frames are only looked for in a file named so, their mark being too short to tell the format.
fn duration_of(file: &mut (impl Read + Seek), len: u64, mp3: bool) -> Option<f64> {
  let start = after_id3(file);
  let head = read_at(file, start, 12);
  let secs = match head.get(..4)? {
    b"fLaC" => flac(file, start),
    b"RIFF" if head.get(8..12) == Some(b"WAVE") => wav(file, start, len),
    b"FORM" if matches!(head.get(8..12), Some(b"AIFF" | b"AIFC")) => aiff(file, start),
    b"OggS" => ogg(file, start, len),
    _ if head.get(4..8) == Some(b"ftyp") => tags::mp4_duration(file, len),
    _ if mp3 => mpeg(file, start, len),
    _ => None,
  }?;
  // A division by zero gives an infinity or NaN, left out here.
  (secs > 0.0 && secs <= MAX_SECS).then_some(secs)
}

/// What `len` bytes from `at` hold: less when the file ends before.
fn read_at(file: &mut (impl Read + Seek), at: u64, len: u64) -> Vec<u8> {
  let mut bytes = Vec::new();
  if file.seek(SeekFrom::Start(at)).is_ok() {
    let _ = file.take(len).read_to_end(&mut bytes);
  }
  bytes
}

fn array<const N: usize>(file: &mut (impl Read + Seek), at: u64) -> Option<[u8; N]> {
  let mut bytes = [0; N];
  file.seek(SeekFrom::Start(at)).ok()?;
  file.read_exact(&mut bytes).ok()?;
  Some(bytes)
}

/// Where the audio starts.
fn after_id3(file: &mut (impl Read + Seek)) -> u64 {
  match array::<10>(file, 0) {
    Some([b'I', b'D', b'3', _, _, flags, size @ ..]) => {
      let footer = if flags & 0x10 == 0 { 0 } else { 10 };
      10 + decode_synchsafe_u32(&size) as u64 + footer
    }
    _ => 0,
  }
}

/// `STREAMINFO`, always the first block.
fn flac(file: &mut (impl Read + Seek), start: u64) -> Option<f64> {
  let [kind] = array(file, start + 4)?;
  if kind & 0x7f != 0 {
    return None;
  }
  // 20 bits of rate, 3 of channels, 5 of depth, 36 of samples.
  let packed = u64::from_be_bytes(array(file, start + 18)?);
  Some((packed & 0xf_ffff_ffff) as f64 / (packed >> 44) as f64)
}

fn wav(file: &mut (impl Read + Seek), start: u64, len: u64) -> Option<f64> {
  let mut at = start + 12;
  let mut byte_rate = None;
  for _ in 0..MAX_CHUNKS {
    let [kind @ .., s0, s1, s2, s3] = array::<8>(file, at)?;
    let size = u64::from(u32::from_le_bytes([s0, s1, s2, s3]));
    match &kind {
      b"fmt " => byte_rate = Some(u32::from_le_bytes(array(file, at + 16)?)),
      // A recording cut short, or a size never written back.
      b"data" => {
        let held = size.min(len.saturating_sub(at + 8));
        return Some(held as f64 / f64::from(byte_rate?));
      }
      _ => {}
    }
    at += 8 + size + (size & 1);
  }
  None
}

fn aiff(file: &mut (impl Read + Seek), start: u64) -> Option<f64> {
  let (at, _) = aiff_chunk(file, start, b"COMM")?;
  // Channels, frames, depth, rate.
  let [_, _, f0, f1, f2, f3, _, _, rate @ ..] = array::<18>(file, at)?;
  Some(f64::from(u32::from_be_bytes([f0, f1, f2, f3])) / extended(rate))
}

/// The first chunk of this kind in the AIFF file starting at `start`: where its content is, and its announced size.
fn aiff_chunk(file: &mut (impl Read + Seek), start: u64, wanted: &[u8; 4]) -> Option<(u64, u64)> {
  let mut at = start + 12;
  for _ in 0..MAX_CHUNKS {
    let [kind @ .., s0, s1, s2, s3] = array::<8>(file, at)?;
    let size = u64::from(u32::from_be_bytes([s0, s1, s2, s3]));
    if &kind == wanted {
      return Some((at + 8, size));
    }
    at += 8 + size + (size & 1);
  }
  None
}

/// The ID3 tag of an AIFF file, held in a chunk that usually follows the audio.
pub(super) fn aiff_id3(path: &Path) -> Option<Vec<u8>> {
  let mut file = File::open(path).ok()?;
  let head = read_at(&mut file, 0, 12);
  if head.get(..4)? != b"FORM" || !matches!(head.get(8..12)?, b"AIFF" | b"AIFC") {
    return None;
  }
  let (at, size) = aiff_chunk(&mut file, 0, b"ID3 ")?;
  Some(read_at(&mut file, at, size.min(MAX_TAG_BYTES)))
}

/// 80-bit IEEE float of the AIFF sample rate.
fn extended([sign, exponent, mantissa @ ..]: [u8; 10]) -> f64 {
  let exponent = i32::from(u16::from_be_bytes([sign & 0x7f, exponent])) - 16_383 - 63;
  let value = u64::from_be_bytes(mantissa) as f64 * 2f64.powi(exponent);
  if sign & 0x80 == 0 { value } else { -value }
}

/// Position of the last page of the first stream (Vorbis or Opus).
fn ogg(file: &mut (impl Read + Seek), start: u64, len: u64) -> Option<f64> {
  let page = array::<27>(file, start)?;
  let [.., segments] = page;
  let serial = page.get(14..18)?;
  let id = read_at(file, start + 27 + u64::from(segments), 16);
  let (rate, skip) = if id.starts_with(b"\x01vorbis") {
    (u32::from_le_bytes(id.get(12..16)?.try_into().ok()?), 0)
  } else if id.starts_with(b"OpusHead") {
    // Always counted at 48 kHz, the samples to skip included.
    let skip = u16::from_le_bytes(id.get(10..12)?.try_into().ok()?);
    (48_000, u64::from(skip))
  } else {
    return None;
  };
  let tail = read_at(file, len.saturating_sub(OGG_TAIL), OGG_TAIL);
  let granule = tail
    .windows(18)
    .rev()
    .filter(|page| page.starts_with(b"OggS\0") && page.get(14..18) == Some(serial))
    .filter_map(|page| Some(u64::from_le_bytes(page.get(6..14)?.try_into().ok()?)))
    // All bits set: no packet ends on this page.
    .find(|&granule| granule != u64::MAX)?;
  Some(granule.saturating_sub(skip) as f64 / f64::from(rate))
}

/// Header of an MPEG audio frame.
struct Frame {
  /// Version and layer bits, rate index: the same in every frame of a stream.
  kind: (u8, u8, u8),
  bitrate: u32,
  rate: u32,
  samples: u32,
  /// Bytes, header included.
  len: usize,
  /// Bytes between the header and a Xing tag.
  side: usize,
}

fn frame(header: &[u8]) -> Option<Frame> {
  let &[0xff, b1, b2, b3, ..] = header else {
    return None;
  };
  let (version, layer) = ((b1 >> 3) & 3, (b1 >> 1) & 3);
  let (index, rate_index) = (usize::from(b2 >> 4), (b2 >> 2) & 3);
  if b1 & 0xe0 != 0xe0 || version == 1 || layer == 0 {
    return None;
  }
  let mpeg1 = version == 3;
  // Kilobits per second. Index 0 (free format) and 15 are left out.
  #[rustfmt::skip]
  let bitrates: [u32; 14] = match (mpeg1, layer) {
    (true, 3) => [32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
    (true, 2) => [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
    (true, _) => [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    (false, 3) => [32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
    (false, _) => [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
  };
  let bitrate = bitrates.get(index.checked_sub(1)?)? * 1_000;
  let rates = match version {
    3 => [44_100, 48_000, 32_000],
    2 => [22_050, 24_000, 16_000],
    _ => [11_025, 12_000, 8_000],
  };
  let rate: u32 = *rates.get(usize::from(rate_index))?;
  let samples = match (layer, mpeg1) {
    (3, _) => 384,
    (2, _) | (_, true) => 1_152,
    _ => 576,
  };
  let padding = u32::from((b2 >> 1) & 1);
  let len = if layer == 3 {
    (12 * bitrate / rate + padding) * 4
  } else {
    samples / 8 * bitrate / rate + padding
  };
  let mono = b3 >> 6 == 3;
  let side = match (mpeg1, mono) {
    (true, false) => 32,
    (true, true) | (false, false) => 17,
    (false, true) => 9,
  };
  Some(Frame {
    kind: (version, layer, rate_index),
    bitrate,
    rate,
    samples,
    len: len as usize,
    side,
  })
}

/// Frame count of a Xing, Info or VBRI header, else the first bitrate over the whole file.
fn mpeg(file: &mut (impl Read + Seek), start: u64, len: u64) -> Option<f64> {
  let window = read_at(file, start, MP3_WINDOW);
  // A second frame where the first one ends tells a frame from two bytes that look like one.
  let (at, first) = (0..window.len()).find_map(|at| {
    let first = frame(window.get(at..)?)?;
    window
      .get(at + first.len..at + first.len + 4)
      .is_none_or(|next| frame(next).is_some_and(|next| next.kind == first.kind))
      .then_some((at, first))
  })?;
  let word = |from: usize| {
    let bytes = window.get(at + from..at + from + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
  };
  let tag = |from: usize| window.get(at + from..at + from + 4);
  let xing = 4 + first.side;
  let vbri = 4 + 32;
  let frames = if matches!(tag(xing), Some(b"Xing" | b"Info")) && word(xing + 4)? & 1 != 0 {
    word(xing + 8)
  } else if tag(vbri) == Some(b"VBRI") {
    word(vbri + 14)
  } else {
    None
  };
  if let Some(frames) = frames {
    return Some(f64::from(frames) * f64::from(first.samples) / f64::from(first.rate));
  }
  let id3v1 = len.checked_sub(128).and_then(|at| array::<3>(file, at));
  let tail = if id3v1 == Some(*b"TAG") { 128 } else { 0 };
  let audio = len.saturating_sub(start + at as u64 + tail);
  Some(audio as f64 * 8.0 / f64::from(first.bitrate))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use std::io::Cursor;

  /// Each format, then an MP3 without its Xing header. `None`: ffmpeg is missing and nothing asks for it.
  fn sines(dir: &TempDir) -> Option<Vec<(&'static str, std::path::PathBuf)>> {
    let Some(ffmpeg) = crate::paths::resolve_binary("ffmpeg") else {
      assert!(
        std::env::var_os("RIFF_REQUIRE_FFMPEG").is_none(),
        "ffmpeg not found and RIFF_REQUIRE_FFMPEG is set"
      );
      eprintln!("TEST NOT RUN (counted as passed): ffmpeg not found");
      return None;
    };
    let formats: [(&str, &[&str]); 9] = [
      ("a.flac", &[]),
      ("a.m4a", &["-c:a", "aac"]),
      ("a.wav", &[]),
      ("a.aiff", &[]),
      (
        "vorbis.ogg",
        &["-c:a", "vorbis", "-ac", "2", "-strict", "-2"],
      ),
      ("a.opus", &["-c:a", "libopus"]),
      ("xing.mp3", &["-c:a", "libmp3lame", "-q:a", "5"]),
      (
        "cbr.mp3",
        &["-c:a", "libmp3lame", "-b:a", "64k", "-write_xing", "0"],
      ),
      ("mono.mp3", &["-c:a", "libmp3lame", "-ar", "22050"]),
    ];
    let made = formats.map(|(name, codec)| {
      let path = dir.join(name);
      let output = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
        .args(["-i", "sine=frequency=440:duration=2:sample_rate=44100"])
        .args(codec)
        .arg(&path)
        .output()
        .expect("ffmpeg");
      assert!(output.status.success(), "{name}: {output:?}");
      (name, path)
    });
    Some(made.to_vec())
  }

  fn of(bytes: &[u8]) -> Option<f64> {
    duration_of(&mut Cursor::new(bytes), bytes.len() as u64, true)
  }

  #[test]
  fn every_format_tells_its_duration() {
    let dir = TempDir::new("duration é");
    let Some(files) = sines(&dir) else {
      return;
    };
    for (name, path) in files {
      let entry = super::super::extract_local_track_metadata_in(&path, &dir.join("covers"));
      let seconds = entry.expect("entry")["duration"].as_f64();
      assert!(
        seconds.is_some_and(|seconds| (seconds - 2.0).abs() < 0.15),
        "{name}: {seconds:?}"
      );
    }
  }

  #[test]
  fn an_unknown_duration_is_written_null() {
    let dir = TempDir::new("duration-unknown");
    let path = dir.join("noise.mp3");
    std::fs::write(&path, [7; 4_000]).expect("write");
    let entry = super::super::extract_local_track_metadata_in(&path, &dir.join("covers"));
    assert_eq!(entry.expect("entry")["duration"], serde_json::Value::Null);
  }

  #[test]
  fn headers_cut_or_damaged_never_panic() {
    let dir = TempDir::new("duration-cut");
    let Some(files) = sines(&dir) else {
      return;
    };
    for (_, path) in files {
      let whole = std::fs::read(&path).expect("read");
      for end in 0..whole.len().min(4_096) {
        let _ = of(&whole[..end]);
      }
      // Each byte of the headers set to the values that make sizes huge or null.
      let mut bytes = whole.clone();
      for at in 0..whole.len().min(256) {
        for value in [0, 0x7f, 0xff] {
          bytes[at] = value;
          let _ = of(&bytes);
        }
        bytes[at] = whole[at];
      }
    }
  }

  fn flac_of(rate: u64, samples: u64) -> Vec<u8> {
    let mut file = b"fLaC\x80\0\0\x22".to_vec();
    file.extend([0; 10]);
    file.extend((rate << 44 | samples).to_be_bytes());
    file.extend([0; 16]);
    file
  }

  fn mp4_of(timescale: u32, duration: u32) -> Vec<u8> {
    let boxed = |kind: &[u8; 4], content: &[u8]| {
      let size = (content.len() as u32 + 8).to_be_bytes();
      [&size, kind.as_slice(), content].concat()
    };
    let mvhd = [[0; 4], [0; 4], [0; 4]].concat();
    let mvhd = [
      mvhd,
      timescale.to_be_bytes().into(),
      duration.to_be_bytes().into(),
    ]
    .concat();
    let moov = boxed(b"moov", &boxed(b"mvhd", &mvhd));
    [boxed(b"ftyp", b"M4A "), moov].concat()
  }

  #[test]
  fn hostile_values_are_an_unknown_duration() {
    assert_eq!(of(&flac_of(44_100, 88_200)), Some(2.0));
    let week = 7 * 86_400;
    for (rate, samples) in [(44_100, 0), (0, 88_200), (0, 0), (1, week + 1)] {
      assert_eq!(of(&flac_of(rate, samples)), None, "{rate} {samples}");
    }
    assert_eq!(of(&mp4_of(1_000, 2_500)), Some(2.5));
    for (timescale, duration) in [(0, 5), (44_100, u32::MAX), (1, 0), (1, 700_000)] {
      assert_eq!(
        of(&mp4_of(timescale, duration)),
        None,
        "{timescale} {duration}"
      );
    }
    // A negative sample rate, then a WAV file whose byte rate is zero.
    let mut aiff = b"FORM\0\0\0\x1eAIFFCOMM\0\0\0\x12\0\x01\0\0\0\x64\0\x10".to_vec();
    aiff.extend([0xc0, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0]);
    assert_eq!(of(&aiff), None);
    let positive = aiff.len() - 10;
    aiff[positive] = 0x40;
    assert_eq!(of(&aiff), Some(100.0 / 44_100.0));
    let wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\0\0\0\0\x02\0\x10\0data\x04\0\0\0abcd";
    assert_eq!(of(wav), None);
  }

  #[test]
  fn a_vbri_header_gives_the_frame_count() {
    // MPEG 1 layer III, 128 kbit/s, 44.1 kHz, stereo: 417 bytes a frame.
    let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
    frame.resize(417, 0);
    let mut file = [frame.clone(), frame].concat();
    file[36..40].copy_from_slice(b"VBRI");
    file[50..54].copy_from_slice(&1_000u32.to_be_bytes());
    assert_eq!(of(&file), Some(1_000.0 * 1_152.0 / 44_100.0));
  }
}
