//! Tags of Ogg (Vorbis, Opus) and MP4 files. Every size read from the file is checked against what it holds.

use super::{ParsedAudioTags, read_flac_picture, read_vorbis_comments};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

/// Covers included. A bigger tag list is left out.
const MAX_ILST: u64 = 32 * 1024 * 1024;
/// Boxes examined in an MP4 file.
const MAX_BOXES: usize = 2_000;

/// `buf`: start of the file.
pub(super) fn parse_ogg(buf: &[u8]) -> Option<ParsedAudioTags> {
  if !buf.starts_with(b"OggS") {
    return None;
  }
  let mut out = ParsedAudioTags::default();
  let packet = ogg_comments(buf);
  for signature in [b"OpusTags".as_slice(), b"\x03vorbis"] {
    if let Some(comments) = packet.strip_prefix(signature) {
      let picture = read_vorbis_comments(comments, &mut out);
      out.cover = picture
        .and_then(|text| BASE64.decode(text).ok())
        .and_then(|block| read_flac_picture(&block));
    }
  }
  Some(out)
}

/// Second packet of the first stream, cut short when `buf` ends before it.
fn ogg_comments(buf: &[u8]) -> Vec<u8> {
  let (mut at, mut serial, mut identified, mut packet) = (0, None, false, Vec::new());
  while let Some(page) = buf.get(at..).filter(|page| page.starts_with(b"OggS")) {
    let Some(&segments) = page.get(26) else { break };
    let mut body = 27 + usize::from(segments);
    let Some(table) = page.get(27..body) else {
      break;
    };
    let ours = *serial.get_or_insert(&page[14..18]) == &page[14..18];
    for &size in table {
      let end = body + usize::from(size);
      if ours {
        packet.extend_from_slice(&page[body.min(page.len())..end.min(page.len())]);
        if size < 255 {
          if identified {
            return packet;
          }
          identified = true;
          packet.clear();
        }
      }
      body = end;
    }
    at += body;
  }
  if !identified {
    packet.clear();
  }
  packet
}

/// The tags are often at the end of the file, after the audio: it is read box by box.
pub(super) fn parse_mp4(path: &Path) -> Option<ParsedAudioTags> {
  let mut file = File::open(path).ok()?;
  let end = file.metadata().ok()?.len();
  let mut magic = [0; 8];
  file.read_exact(&mut magic).ok()?;
  if &magic[4..] != b"ftyp" {
    return None;
  }
  Some(read_ilst(&mut file, end).map_or_else(ParsedAudioTags::default, |ilst| parse_ilst(&ilst)))
}

fn read_ilst(file: &mut File, end: u64) -> Option<Vec<u8>> {
  let mut boxes = FileBoxes {
    file,
    left: MAX_BOXES,
  };
  let moov = boxes.find(0..end, b"moov")?;
  let mut rest = moov.clone();
  let ilst = loop {
    let udta = boxes.find(rest.clone(), b"udta")?;
    rest.start = udta.end;
    if let Some(ilst) = boxes.find_ilst(udta) {
      break ilst;
    }
  };
  let len = ilst.end - ilst.start;
  if len > MAX_ILST {
    return None;
  }
  file.seek(SeekFrom::Start(ilst.start)).ok()?;
  let mut content = Vec::new();
  file.take(len).read_to_end(&mut content).ok()?;
  Some(content)
}

/// Seconds told by `moov/mvhd`.
pub(super) fn mp4_duration(file: &mut (impl Read + Seek), end: u64) -> Option<f64> {
  let mut boxes = FileBoxes {
    file,
    left: MAX_BOXES,
  };
  let moov = boxes.find(0..end, b"moov")?;
  let at = boxes.find(moov, b"mvhd")?.start;
  let [version, ..] = boxes.read::<4>(at)?;
  // After the version and the two dates, 64 bits each in version 1. All bits set: unknown.
  let (timescale, duration) = if version == 1 {
    let duration = u64::from_be_bytes(boxes.read(at + 24)?);
    (
      boxes.read(at + 20)?,
      (duration != u64::MAX).then_some(duration),
    )
  } else {
    let duration = u32::from_be_bytes(boxes.read(at + 16)?);
    let duration = (duration != u32::MAX).then_some(u64::from(duration));
    (boxes.read(at + 12)?, duration)
  };
  Some(duration? as f64 / f64::from(u32::from_be_bytes(timescale)))
}

struct FileBoxes<'a, F> {
  file: &'a mut F,
  /// Boxes that can still be examined.
  left: usize,
}

impl<F: Read + Seek> FileBoxes<'_, F> {
  fn read<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    self.file.seek(SeekFrom::Start(at)).ok()?;
    self.file.read_exact(&mut bytes).ok()?;
    Some(bytes)
  }

  fn find_ilst(&mut self, udta: Range<u64>) -> Option<Range<u64>> {
    let mut meta = self.find(udta, b"meta")?;
    // Version and flags, which QuickTime leaves out.
    if &self.read::<4>(meta.start + 4)? != b"hdlr" {
      meta.start += 4;
    }
    self.find(meta, b"ilst")
  }

  /// Content of the first box of this kind in `within`.
  fn find(&mut self, within: Range<u64>, kind: &[u8; 4]) -> Option<Range<u64>> {
    let mut at = within.start;
    while at < within.end {
      self.left = self.left.checked_sub(1)?;
      let [s0, s1, s2, s3, found @ ..] = self.read::<8>(at)?;
      let (header, size) = match u32::from_be_bytes([s0, s1, s2, s3]) {
        0 => (8, within.end - at),
        1 => (16, u64::from_be_bytes(self.read(at + 8)?)),
        size => (8, u64::from(size)),
      };
      let end = at.checked_add(size).filter(|&end| end <= within.end)?;
      if size < header {
        return None;
      }
      if &found == kind {
        return Some(at + header..end);
      }
      at = end;
    }
    None
  }
}

fn parse_ilst(ilst: &[u8]) -> ParsedAudioTags {
  let mut out = ParsedAudioTags::default();
  for (kind, item) in boxes(ilst) {
    let Some((_, data)) = boxes(item).find(|&(kind, _)| kind == b"data") else {
      continue;
    };
    // Type of the value, then its language.
    let Some((&[_, _, _, format, ..], value)) = data.split_first_chunk::<8>() else {
      continue;
    };
    let text = || String::from_utf8_lossy(value).trim().to_string();
    if value.is_empty() {
      continue;
    }
    match kind {
      b"\xa9nam" if out.title.is_empty() => out.title = text(),
      b"\xa9ART" if !text().is_empty() => out.artist = text(),
      b"aART" if out.artist.is_empty() => out.artist = text(),
      b"\xa9alb" if out.album.is_empty() => out.album = text(),
      b"\xa9day" if out.year.is_empty() => out.year = text().chars().take(4).collect(),
      b"trkn" => {
        if let &[_, _, high, low, ..] = value {
          out.track_num = u32::from(u16::from_be_bytes([high, low]));
        }
      }
      b"covr" if out.cover.is_none() && value.len() > 32 => {
        let ext = if format == 14 { "png" } else { "jpg" };
        out.cover = Some((ext, value.to_vec()));
      }
      _ => {}
    }
  }
  out
}

fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8; 4], &[u8])> {
  std::iter::from_fn(move || {
    let (size, rest) = data.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_be_bytes(*size)).ok()?;
    let (kind, rest) = rest.split_first_chunk::<4>()?;
    let (content, next) = rest.split_at_checked(len.checked_sub(8)?)?;
    data = next;
    Some((kind, content))
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;

  const IMAGE: [u8; 700] = [7; 700];

  fn comments(signature: &[u8]) -> Vec<u8> {
    let mut picture = 3u32.to_be_bytes().to_vec();
    for text in [b"image/png".as_slice(), b"front"] {
      picture.extend((text.len() as u32).to_be_bytes());
      picture.extend(text);
    }
    picture.extend([0; 16]);
    picture.extend((IMAGE.len() as u32).to_be_bytes());
    picture.extend(IMAGE);
    let mut packet = signature.to_vec();
    packet.extend([4, 0, 0, 0]);
    packet.extend(b"riff");
    let entries = [
      "title=Été".to_string(),
      "ARTIST=Zoé".to_string(),
      "album=Album".to_string(),
      "DATE=2024-05-01".to_string(),
      "TRACKNUMBER=3/12".to_string(),
      format!("METADATA_BLOCK_PICTURE={}", BASE64.encode(picture)),
    ];
    packet.extend((entries.len() as u32).to_le_bytes());
    for entry in entries {
      packet.extend((entry.len() as u32).to_le_bytes());
      packet.extend(entry.as_bytes());
    }
    packet
  }

  /// One packet per call, cut into pages of `per_page` segments.
  fn pages(serial: u8, packet: &[u8], per_page: usize) -> Vec<u8> {
    let mut sizes = vec![255u8; packet.len() / 255];
    sizes.push((packet.len() % 255) as u8);
    let (mut out, mut rest) = (Vec::new(), packet);
    for table in sizes.chunks(per_page) {
      out.extend(b"OggS\0\0");
      out.extend([0; 8]);
      out.extend([serial, 0, 0, 0]);
      out.extend([0; 8]);
      out.push(table.len() as u8);
      out.extend(table);
      let len = table.iter().map(|&size| usize::from(size)).sum();
      let (body, next) = rest.split_at(len);
      out.extend(body);
      rest = next;
    }
    out
  }

  fn ogg(signature: &[u8]) -> Vec<u8> {
    let mut file = pages(1, b"identification", 255);
    file.extend(pages(2, b"another stream", 255));
    file.extend(pages(1, &comments(signature), 2));
    file.extend(pages(1, &[9; 400], 255));
    file
  }

  fn mp4_box(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut out = (content.len() as u32 + 8).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(content);
    out
  }

  /// `versioned`: false for the `meta` box of QuickTime.
  fn mp4(versioned: bool) -> Vec<u8> {
    let item = |kind: &[u8; 4], format: u8, value: &[u8]| {
      let data = [&[0, 0, 0, format, 0, 0, 0, 0], value].concat();
      mp4_box(kind, &mp4_box(b"data", &data))
    };
    let ilst = [
      item(b"\xa9nam", 1, "Été".as_bytes()),
      item(b"aART", 1, b"Others"),
      item(b"\xa9ART", 1, "Zoé".as_bytes()),
      item(b"\xa9ART", 1, b""),
      item(b"\xa9alb", 1, b"Album"),
      item(b"\xa9day", 1, b"2024-05-01"),
      item(b"trkn", 0, &[0, 0, 0, 3, 0, 12, 0, 0]),
      item(b"covr", 14, &IMAGE),
    ]
    .concat();
    let version: &[u8] = if versioned { &[0; 4] } else { &[] };
    let meta = [
      version,
      &*mp4_box(b"hdlr", &[0; 25]),
      &mp4_box(b"ilst", &ilst),
    ]
    .concat();
    let udta = mp4_box(b"udta", &mp4_box(b"meta", &meta));
    // A box with a 64-bit size, as for the audio of a big file.
    let audio = [
      &[0, 0, 0, 1],
      b"mdat".as_slice(),
      &316u64.to_be_bytes(),
      &[0; 300],
    ]
    .concat();
    let moov = mp4_box(
      b"moov",
      &[mp4_box(b"trak", &[0; 50]), mp4_box(b"udta", b""), udta].concat(),
    );
    [mp4_box(b"ftyp", b"M4A "), audio, moov].concat()
  }

  fn assert_all_read(tags: &ParsedAudioTags) {
    assert_eq!(
      (&*tags.title, &*tags.artist, &*tags.album, &*tags.year),
      ("Été", "Zoé", "Album", "2024")
    );
    assert_eq!(tags.track_num, 3);
    assert_eq!(tags.cover, Some(("png", IMAGE.to_vec())));
  }

  #[test]
  fn ogg_tags_are_read_across_pages_and_streams() {
    for signature in [b"OpusTags".as_slice(), b"\x03vorbis"] {
      assert_all_read(&parse_ogg(&ogg(signature)).expect("ogg"));
    }
  }

  /// The start of the file kept in memory can stop inside a big cover.
  #[test]
  fn a_cut_ogg_comment_still_gives_its_texts() {
    let file = ogg(b"OpusTags");
    let tags = parse_ogg(&file[..600]).expect("ogg");
    assert_eq!((&*tags.title, &*tags.artist), ("Été", "Zoé"));
    assert_eq!(tags.cover, None);
  }

  #[test]
  fn mp4_tags_are_read_after_the_audio() {
    let dir = TempDir::new("mp4 é");
    let path = dir.join("a.m4a");
    for versioned in [true, false] {
      std::fs::write(&path, mp4(versioned)).expect("write");
      assert_all_read(&parse_mp4(&path).expect("mp4"));
    }
  }

  #[test]
  fn damaged_files_never_panic() {
    let dir = TempDir::new("damaged");
    let path = dir.join("a.m4a");
    let mut state = 0x2545_F491u32;
    let mut random = |below: usize| {
      state ^= state << 13;
      state ^= state >> 17;
      state ^= state << 5;
      state as usize % below
    };
    for intact in [ogg(b"OpusTags"), mp4(true)] {
      for _ in 0..500 {
        let mut bytes = intact.clone();
        bytes.truncate(1 + random(intact.len()));
        for _ in 0..random(6) {
          let at = random(bytes.len());
          bytes[at] = [0, 1, 255, random(256) as u8][random(4)];
        }
        let _ = parse_ogg(&bytes);
        std::fs::write(&path, &bytes).expect("write");
        let _ = parse_mp4(&path);
      }
    }
  }
}
