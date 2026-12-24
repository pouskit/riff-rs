//! Links of a shared playlist: the web page and the `riff://` scheme. What they carry, and how strictly it is read,
//! is [`SharedList`].

use crate::jam::link::{PAGE_ORIGIN_LEN, after};
use riff_core::services::shared_list::{MAX_LEN, SharedList};

/// Web page of a shared playlist. The list goes after `#`: the server never receives it.
pub const PAGE_URL: &str = "https://pouskit.github.io/riff-rs/playlist/";
const APP_URL: &str = "riff://playlist/";

/// Link to share: the web page, which opens Riff or offers to install it.
#[must_use]
pub fn page_link(list: &SharedList) -> String {
  format!("{PAGE_URL}#{}", list.write())
}

/// Link that opens Riff directly.
#[must_use]
pub fn app_link(list: &SharedList) -> String {
  format!("{APP_URL}{}", list.write())
}

/// List of a link, in its page or `riff://` form. `None` for anything else.
#[must_use]
pub fn from_link(link: &str) -> Option<SharedList> {
  if link.len() > MAX_LEN {
    return None;
  }
  let list = after(link, APP_URL).or_else(|| {
    let (origin, path) = PAGE_URL.split_at(PAGE_ORIGIN_LEN);
    after(link, origin)?.strip_prefix(path)?.strip_prefix('#')
  })?;
  SharedList::read(list.strip_suffix('/').unwrap_or(list))
}

#[cfg(test)]
mod tests {
  use super::*;
  use riff_core::services::shared_list::{MAX_IDS, MAX_LEN, MAX_NAME_CHARS};

  const ID: &str = "dQw4w9WgXcQ";

  fn list() -> SharedList {
    SharedList::new("Road", vec![ID.to_string()]).expect("list")
  }

  #[test]
  fn what_it_writes_it_reads() {
    assert_eq!(
      page_link(&list()),
      format!("https://pouskit.github.io/riff-rs/playlist/#1.Um9hZA.{ID}")
    );
    assert_eq!(app_link(&list()), format!("riff://playlist/1.Um9hZA.{ID}"));
    for link in [
      page_link(&list()),
      app_link(&list()),
      format!("{}/", page_link(&list())),
      format!("RIFF://Playlist/1.Um9hZA.{ID}"),
      format!("HTTPS://Pouskit.GitHub.IO/riff-rs/playlist/#1.Um9hZA.{ID}/"),
    ] {
      assert_eq!(from_link(&link), Some(list()), "{link}");
    }
  }

  /// A browser and a Discord message take the longest links the app writes.
  #[test]
  fn the_longest_links_stay_in_their_bounds() {
    let ids = (0..MAX_IDS).map(|n| format!("video-{n:05}")).collect();
    let list = SharedList::new(&"é".repeat(200), ids).expect("list");
    assert_eq!(page_link(&list).len(), 1_857);
    assert!(app_link(&list).len() < 2_048);
    let read = from_link(&page_link(&list)).expect("page");
    assert_eq!(read.ids(), list.ids());
    assert_eq!(from_link(&app_link(&list)), Some(read));
  }

  #[test]
  fn anything_else_is_refused() {
    let tail = format!("1.Um9hZA.{ID}");
    for link in [
      String::new(),
      tail.clone(),
      "riff:".to_string(),
      "riff://playlist/".to_string(),
      format!("riff:playlist/{tail}"),
      format!("riff://jam/{tail}"),
      format!("riff://playlists/{tail}"),
      format!("riff://playlist/x/{tail}"),
      format!("riff://playlist/{tail}//"),
      format!("riff://playlist/{tail}?x=1"),
      format!("riff://playlist/{tail}#a"),
      format!("riff://playlist/{tail} "),
      format!(" riff://playlist/{tail}"),
      format!("riff://playlist/{tail}\" --scene"),
      format!("http://pouskit.github.io/riff-rs/playlist/#{tail}"),
      format!("https://pouskit.github.io.evil.example/riff-rs/playlist/#{tail}"),
      format!("https://evil.example/riff-rs/playlist/#{tail}"),
      format!("https://user@pouskit.github.io/riff-rs/playlist/#{tail}"),
      format!("https://pouskit.github.io/Riff-rs/playlist/#{tail}"),
      format!("https://pouskit.github.io/riff-rs/playlist#{tail}"),
      format!("https://pouskit.github.io/riff-rs/playlist/{tail}"),
      format!("https://pouskit.github.io/riff-rs/playlist/?a=1#{tail}"),
      format!("https://pouskit.github.io/riff-rs/playlist/##{tail}"),
      format!("https://pouskit.github.io/riff-rs/jam/#{tail}"),
      format!("riff://playlist/1.Um9hZA.{}", "A".repeat(1 << 20)),
      "é".repeat(5_000),
    ] {
      assert_eq!(from_link(&link), None, "{link:.80}");
    }
  }

  const PAGE: &str = include_str!("../../../docs/playlist/index.html");
  const SCRIPT: &str = include_str!("../../../docs/playlist/playlist.js");

  /// The web page reads a list with the rules of the app.
  #[test]
  fn the_web_page_reads_lists_like_the_app() {
    for line in [
      format!("const MAX_LINK = {MAX_LEN};"),
      format!("const MAX_NAME = {MAX_NAME_CHARS};"),
      format!(
        "const RULE = /^#(1\\.([A-Za-z0-9_-]+)\\.((?:[A-Za-z0-9_-]{{11}}){{1,{MAX_IDS}}}))\\/?$/;"
      ),
      "const HIDDEN = /[\\p{Cc}\\u061c\\u200e\\u200f\\u2028-\\u202e\\u2066-\\u2069]/gu;"
        .to_string(),
      "new TextDecoder(\"utf-8\", { fatal: true, ignoreBOM: true })".to_string(),
      format!("\"{APP_URL}\""),
    ] {
      assert!(SCRIPT.contains(&line), "{line}");
    }
  }

  #[test]
  fn the_web_page_loads_nothing_from_elsewhere_and_writes_text_only() {
    assert!(PAGE.contains(
      "content=\"default-src 'none'; style-src 'self'; script-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'\""
    ));
    assert!(PAGE.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
    assert!(PAGE.contains("<meta name=\"robots\" content=\"noindex\">"));
    // The only address of another site is the download of Riff.
    let external: Vec<&str> = PAGE
      .split('"')
      .filter(|value| value.contains("//"))
      .collect();
    assert_eq!(
      external,
      ["https://github.com/pouskit/riff-rs/releases/latest"]
    );
    for forbidden in ["<style", "style=", "onload=", "onclick="] {
      assert!(!PAGE.contains(forbidden), "{forbidden}");
    }
    for forbidden in [
      "innerHTML",
      "outerHTML",
      "insertAdjacentHTML",
      "eval(",
      "fetch(",
    ] {
      assert!(!SCRIPT.contains(forbidden), "{forbidden}");
    }
  }
}
