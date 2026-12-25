//! A playlist carried by a link, as `1.<name>.<ids>`: the name in base64url, then the video ids back to back.
//! Anyone can write one: the reading is strict and bounded.

use super::ytm_radio::is_video_id;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use std::collections::HashSet;

pub const MAX_IDS: usize = 150;
/// A longer text is not even looked at.
pub const MAX_LEN: usize = 2_048;
/// Characters kept of a name.
pub const MAX_NAME_CHARS: usize = 80;
/// Bytes of a name written in a link.
const MAX_NAME_BYTES: usize = 120;
const VERSION: &str = "1.";
const ID_LEN: usize = 11;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedList {
  name: String,
  ids: Vec<String>,
}

impl SharedList {
  /// `None`: no id or more than [`MAX_IDS`], one that is not a video id, or a name with nothing to show.
  #[must_use]
  pub fn new(name: &str, mut ids: Vec<String>) -> Option<Self> {
    if ids.is_empty() || ids.len() > MAX_IDS || !ids.iter().all(|id| is_video_id(id)) {
      return None;
    }
    let name = clean_name(name);
    if name.is_empty() {
      return None;
    }
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Some(Self { name, ids })
  }

  #[must_use]
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Without duplicates, in order.
  #[must_use]
  pub fn ids(&self) -> &[String] {
    &self.ids
  }

  /// The part of a link after its address, the name cut to 120 bytes.
  #[must_use]
  pub fn write(&self) -> String {
    let end = self.name.floor_char_boundary(MAX_NAME_BYTES);
    let name = self.name.get(..end).unwrap_or(&self.name);
    format!(
      "{VERSION}{}.{}",
      URL_SAFE_NO_PAD.encode(name.trim_end()),
      self.ids.concat()
    )
  }

  #[must_use]
  pub fn read(text: &str) -> Option<Self> {
    if text.len() > MAX_LEN {
      return None;
    }
    let (name, ids) = text.strip_prefix(VERSION)?.split_once('.')?;
    if ids.len() % ID_LEN != 0 || ids.len() > MAX_IDS * ID_LEN {
      return None;
    }
    let name = String::from_utf8(URL_SAFE_NO_PAD.decode(name).ok()?).ok()?;
    let ids = ids
      .as_bytes()
      .chunks(ID_LEN)
      .map(|id| std::str::from_utf8(id).ok().map(str::to_string))
      .collect::<Option<Vec<_>>>()?;
    Self::new(&name, ids)
  }
}

/// Without control characters, line separators nor direction marks, which would disguise the text around.
fn clean_name(name: &str) -> String {
  let kept: String = name
    .chars()
    .filter(|c| {
      !c.is_control()
        && !matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
    .collect();
  let cut: String = kept.trim().chars().take(MAX_NAME_CHARS).collect();
  cut.trim_end().to_string()
}

#[cfg(test)]
mod tests {
  use super::*;
  use base64::Engine;
  use base64::engine::general_purpose::URL_SAFE_NO_PAD;

  fn id(n: usize) -> String {
    format!("video-{n:05}")
  }

  fn ids(count: usize) -> Vec<String> {
    (0..count).map(id).collect()
  }

  fn text(name: &[u8], ids: &str) -> String {
    format!("1.{}.{ids}", URL_SAFE_NO_PAD.encode(name))
  }

  #[test]
  fn what_it_writes_it_reads() {
    for (name, count) in [("Été à Zürich 🎧", 1), ("夜のドライブ", 150), ("a", 3)] {
      let list = SharedList::new(name, ids(count)).expect("list");
      assert_eq!(list.name(), name);
      assert_eq!(list.ids(), ids(count));
      assert_eq!(SharedList::read(&list.write()), Some(list));
    }
    let list = SharedList::new("Road", ids(2)).expect("list");
    assert_eq!(list.write(), "1.Um9hZA.video-00000video-00001");
  }

  #[test]
  fn a_long_name_is_cut_on_a_character_when_written() {
    let list = SharedList::new(&"é€😀".repeat(40), ids(150)).expect("list");
    assert_eq!(list.name().chars().count(), MAX_NAME_CHARS);
    let written = list.write();
    let name = written.split('.').nth(1).expect("name");
    assert!(name.len() <= 160, "{}", name.len());
    let read = SharedList::read(&written).expect("read");
    assert!(read.name().len() <= 120 && list.name().starts_with(read.name()));
    assert_eq!(read.ids(), list.ids());
  }

  #[test]
  fn a_name_loses_controls_and_direction_marks() {
    let hostile = "  \u{202e}\u{200e}Mi\nx\u{0}\u{7f}\u{85}\u{200f}\u{202a}\u{2066}\u{2069} two\u{2067}\u{61c}\u{2028}  ";
    let list = SharedList::read(&text(hostile.as_bytes(), &id(1))).expect("list");
    assert_eq!(list.name(), "Mix two");
    let long = format!("{} tail", "a".repeat(MAX_NAME_CHARS - 1));
    let list = SharedList::new(&long, ids(1)).expect("list");
    assert_eq!(list.name(), "a".repeat(MAX_NAME_CHARS - 1));
    for empty in ["", "   ", "\u{202e}\u{2066}", "\r\n\t"] {
      assert_eq!(SharedList::read(&text(empty.as_bytes(), &id(1))), None);
      assert_eq!(SharedList::new(empty, ids(1)), None);
    }
  }

  #[test]
  fn duplicates_are_dropped_and_the_order_kept() {
    let written = text(b"x", &[id(2), id(1), id(2), id(3), id(1)].concat());
    let list = SharedList::read(&written).expect("list");
    assert_eq!(list.ids(), [id(2), id(1), id(3)]);
  }

  #[test]
  fn anything_else_is_refused() {
    let good = text(b"x", &id(1));
    assert!(SharedList::read(&good).is_some());
    for bad in [
      String::new(),
      "1".to_string(),
      "1.".to_string(),
      "1..".to_string(),
      "1.eA".to_string(),
      "1.eA.".to_string(),
      format!("1..{}", id(1)),
      format!("2.eA.{}", id(1)),
      format!("01.eA.{}", id(1)),
      format!("eA.{}", id(1)),
      // Cut links.
      good.split_at(good.len() - 1).0.to_string(),
      format!("{good}a"),
      format!("{good}.{}", id(2)),
      format!("{good}/"),
      format!("{good} "),
      // Ids that are not ones.
      "1.eA.video+00001".to_string(),
      "1.eA.video 00001".to_string(),
      "1.eA.video%00001".to_string(),
      "1.eA.vidéo-0001".to_string(),
      "1.eA.éééééééééé\u{e9}".to_string(),
      // Base64 that is not one: padding, other alphabet, stray bits, impossible length.
      format!("1.eA==.{}", id(1)),
      format!("1.e+/A.{}", id(1)),
      format!("1.eB.{}", id(1)),
      format!("1.e.{}", id(1)),
      // Not UTF-8.
      text(&[0xff, 0xfe], &id(1)),
      text(&[0xed, 0xa0, 0x80], &id(1)),
      // Bounds.
      text(b"x", &ids(MAX_IDS + 1).concat()),
      text(b"x", &id(1).repeat(MAX_IDS + 1)),
      text("x".repeat(3_000).as_bytes(), &id(1)),
      "1.".repeat(1 << 19),
      "é".repeat(1 << 19),
    ] {
      assert_eq!(SharedList::read(&bad), None, "{bad:.60}");
    }
  }

  #[test]
  fn new_refuses_what_a_link_cannot_hold() {
    assert_eq!(SharedList::new("x", Vec::new()), None);
    assert_eq!(SharedList::new("x", ids(MAX_IDS + 1)), None);
    assert_eq!(SharedList::new("x", vec!["short".into()]), None);
    assert!(SharedList::new("x", ids(MAX_IDS)).is_some());
  }
}
