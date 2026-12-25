//! Links typed or pasted in the search field, read without any request.

use crate::manage::ImportKind;
use crate::playlist_link;
use riff_core::services::link_album::{LinkedAlbum, LinkedTrack};
use riff_core::services::shared_list::SharedList;
use riff_core::services::ytm_items::{is_artist_id, is_collection_id};
use riff_core::services::ytm_radio::is_video_id;
use url::Url;

/// Longest text read as a link, in bytes.
const MAX_LEN: usize = 2_048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
  /// A YouTube video. `list`: the id of the playlist it comes from; `radio`: its radio follows.
  Video {
    id: String,
    list: Option<String>,
    radio: bool,
  },
  /// An album or a playlist of YouTube Music.
  List(String),
  Artist(String),
  /// An album of Deezer or Spotify, by its [`LinkedAlbum`] id: its page is the one of YouTube Music.
  Album(String),
  /// A track of Deezer or Spotify, by its [`LinkedTrack`] id: the same song of YouTube Music is played.
  Song(String),
  /// A list of another service: the import window, filled.
  Import(ImportKind, String),
  /// One SoundCloud track, named from its address.
  SoundCloud {
    url: String,
    title: String,
  },
  /// A list only its account can read.
  Private,
  /// A playlist carried by its link, from [`playlist_link`].
  Shared(Box<SharedList>),
}

#[must_use]
pub fn parse(text: &str) -> Option<Link> {
  if text.len() > MAX_LEN {
    return None;
  }
  let text = text.trim();
  if let Some(list) = playlist_link::from_link(text) {
    return Some(Link::Shared(Box::new(list)));
  }
  if text.contains(char::is_whitespace) {
    return None;
  }
  let url = if text.contains("://") {
    Url::parse(text).ok()?
  } else {
    Url::parse(&format!("https://{text}")).ok()?
  };
  if !matches!(url.scheme(), "http" | "https")
    || !url.username().is_empty()
    || url.password().is_some()
    || url.port().is_some()
  {
    return None;
  }
  let host = url.host_str()?;
  let path: Vec<&str> = url
    .path_segments()?
    .filter(|segment| !segment.is_empty())
    .collect();
  match host {
    "youtube.com" | "www.youtube.com" | "m.youtube.com" => youtube(&url, &path, false),
    "music.youtube.com" => youtube(&url, &path, true),
    "youtu.be" => match path.as_slice() {
      [id] => video(&url, id),
      _ => None,
    },
    "open.spotify.com" => spotify(&path),
    "music.apple.com" => apple(&url, &path),
    "music.yandex.ru" | "music.yandex.com" | "music.yandex.by" | "music.yandex.kz"
    | "music.yandex.uz" => yandex(host, &path),
    "deezer.com" | "www.deezer.com" => deezer(&path),
    "link.deezer.com" | "on.soundcloud.com" | "soundcloud.app.goo.gl" => {
      (!path.is_empty()).then(|| import(ImportKind::Link, host, &path))
    }
    "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" => soundcloud(&path),
    _ => None,
  }
}

/// Whether the text is an address, supported or not: it is never sent as a search suggestion.
#[must_use]
pub fn looks_like_url(text: &str) -> bool {
  let text = text.trim();
  if text.contains("://") {
    return true;
  }
  !text.contains(char::is_whitespace)
    && (text.starts_with("www.")
      || text
        .split_once('/')
        .is_some_and(|(host, _)| host.contains('.')))
}

fn param(url: &Url, name: &str) -> Option<String> {
  url
    .query_pairs()
    .find(|(key, _)| key == name)
    .map(|(_, value)| value.into_owned())
}

/// The `list` of an address, when it can be the id of a playlist.
fn list_of(url: &Url) -> Option<String> {
  param(url, "list").filter(|list| is_collection_id(&format!("VL{list}")))
}

/// `Liked`, `Liked music` and `Watch later`: lists of an account.
fn is_private(list: &str) -> bool {
  matches!(list, "LL" | "LM" | "WL")
}

fn youtube(url: &Url, path: &[&str], music: bool) -> Option<Link> {
  let link = match path {
    ["watch"] => match param(url, "v") {
      Some(id) => return video(url, &id),
      None => None,
    },
    ["shorts" | "live" | "embed", id] => return video(url, id),
    ["playlist"] => list_of(url).and_then(|list| playlist(&list)),
    ["channel", id, ..] if is_artist_id(id) => Some(Link::Artist((*id).to_string())),
    ["browse", id] if music && is_artist_id(id) => Some(Link::Artist((*id).to_string())),
    ["browse", id] if music && id.starts_with("MPRE") && is_collection_id(id) => {
      Some(Link::List((*id).to_string()))
    }
    _ => None,
  };
  link.or_else(|| {
    list_of(url)
      .is_some_and(|list| is_private(&list))
      .then_some(Link::Private)
  })
}

fn video(url: &Url, id: &str) -> Option<Link> {
  if !is_video_id(id) {
    return None;
  }
  let list = list_of(url).filter(|list| !is_private(list));
  let radio = param(url, "start_radio").as_deref() == Some("1")
    || list
      .as_deref()
      .is_some_and(|list| list.starts_with("RD") && !list.starts_with("RDCLAK5uy_"));
  Some(Link::Video {
    id: id.to_string(),
    list: list.filter(|_| !radio).map(|list| format!("VL{list}")),
    radio,
  })
}

/// A `playlist?list=` address: the radio of one video is that video.
fn playlist(list: &str) -> Option<Link> {
  if is_private(list) {
    return Some(Link::Private);
  }
  let seed = list
    .strip_prefix("RDAMVM")
    .or_else(|| list.strip_prefix("RD"))
    .filter(|id| is_video_id(id) && !list.starts_with("RDCLAK5uy_"));
  Some(seed.map_or_else(
    || Link::List(format!("VL{list}")),
    |id| Link::Video {
      id: id.to_string(),
      list: None,
      radio: true,
    },
  ))
}

/// The address rebuilt from its host and path: no tracking parameter is kept.
fn import(kind: ImportKind, host: &str, path: &[&str]) -> Link {
  Link::Import(kind, format!("https://{host}/{}", path.join("/")))
}

fn album(id: String) -> Option<Link> {
  LinkedAlbum::parse(&id).map(|_| Link::Album(id))
}

fn song(id: String) -> Option<Link> {
  LinkedTrack::parse(&id).map(|_| Link::Song(id))
}

/// A playlist fills the import window, an album opens its page, a track is played.
fn spotify(path: &[&str]) -> Option<Link> {
  let path = match path {
    [first, rest @ ..] if first.starts_with("intl-") || *first == "embed" => rest,
    path => path,
  };
  match path {
    ["playlist", id] if id.len() == 22 && id.bytes().all(|c| c.is_ascii_alphanumeric()) => Some(
      import(ImportKind::Spotify, "open.spotify.com", &["playlist", id]),
    ),
    ["album", id] => album(format!("spotify:album:{id}")),
    ["track", id] => song(format!("spotify:track:{id}")),
    _ => None,
  }
}

fn apple(url: &Url, path: &[&str]) -> Option<Link> {
  let rest = match path {
    [country, rest @ ..] if country.len() == 2 => rest,
    path => path,
  };
  let list = match rest {
    // `i`: one song of the album.
    ["album", .., id] => is_number(id) && param(url, "i").is_none(),
    ["playlist", .., id] => id.starts_with("pl."),
    _ => false,
  };
  list.then(|| import(ImportKind::Apple, "music.apple.com", path))
}

fn yandex(host: &str, path: &[&str]) -> Option<Link> {
  let list = match path {
    ["users", _, "playlists", id] | ["album", id] => is_number(id),
    ["playlists", id] => !id.is_empty(),
    _ => false,
  };
  list.then(|| import(ImportKind::Yandex, host, path))
}

/// The import route reads `/playlist/<number>` only, without the language of the page.
fn deezer(path: &[&str]) -> Option<Link> {
  let path = match path {
    [language, rest @ ..] if language.len() == 2 => rest,
    path => path,
  };
  match path {
    ["playlist", id] if is_number(id) => Some(import(
      ImportKind::Link,
      "www.deezer.com",
      &["playlist", id],
    )),
    ["album", id] => album(format!("deezer:album:{id}")),
    ["track", id] => song(format!("deezer:track:{id}")),
    _ => None,
  }
}

fn soundcloud(path: &[&str]) -> Option<Link> {
  const PAGES: [&str; 8] = [
    "charts", "discover", "pages", "search", "settings", "stream", "upload", "you",
  ];
  const TABS: [&str; 9] = [
    "albums",
    "comments",
    "followers",
    "following",
    "likes",
    "popular-tracks",
    "reposts",
    "sets",
    "tracks",
  ];
  let (name, rest) = path.split_first()?;
  if PAGES.contains(name) {
    return None;
  }
  match rest {
    ["sets", _] => Some(import(ImportKind::Link, "soundcloud.com", path)),
    ["sets", _, secret] if secret.starts_with("s-") => {
      Some(import(ImportKind::Link, "soundcloud.com", path))
    }
    [title] | [title, _]
      if !TABS.contains(title) && rest.get(1).is_none_or(|secret| secret.starts_with("s-")) =>
    {
      Some(Link::SoundCloud {
        url: format!("https://soundcloud.com/{}", path.join("/")),
        title: title.replace(['-', '_'], " "),
      })
    }
    _ => None,
  }
}

fn is_number(text: &str) -> bool {
  !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
  use super::*;

  const ID: &str = "dQw4w9WgXcQ";
  const PL: &str = "PLrAXtmErZgOeiKm4sgNOknGvNjby9efdf";

  fn video(list: Option<&str>, radio: bool) -> Option<Link> {
    Some(Link::Video {
      id: ID.to_string(),
      list: list.map(str::to_string),
      radio,
    })
  }

  fn list(id: &str) -> Option<Link> {
    Some(Link::List(id.to_string()))
  }

  fn import(kind: ImportKind, url: &str) -> Option<Link> {
    Some(Link::Import(kind, url.to_string()))
  }

  #[test]
  fn every_form_of_a_video_link_is_read() {
    for link in [
      format!("https://www.youtube.com/watch?v={ID}"),
      format!("http://youtube.com/watch?v={ID}&si=abc&utm_source=x&t=42s"),
      format!("m.youtube.com/watch?feature=share&v={ID}"),
      format!("music.youtube.com/watch?v={ID}&si=abc"),
      format!("youtu.be/{ID}?si=abc"),
      format!("https://www.youtube.com/shorts/{ID}?feature=share"),
      format!("youtube.com/live/{ID}"),
      format!("youtube.com/embed/{ID}"),
      format!("  HTTPS://WWW.YOUTUBE.COM/watch?v={ID}  "),
    ] {
      assert_eq!(parse(&link), video(None, false), "{link}");
    }
  }

  #[test]
  fn the_list_of_a_video_decides_between_radio_and_playlist() {
    let watch = |rest: &str| parse(&format!("youtube.com/watch?v={ID}&{rest}"));
    assert_eq!(watch(&format!("list=RD{ID}")), video(None, true));
    assert_eq!(watch("list=RDAMVMdQw4w9WgXcQ"), video(None, true));
    assert_eq!(watch("start_radio=1"), video(None, true));
    assert_eq!(
      watch(&format!("list={PL}&start_radio=1")),
      video(None, true)
    );
    assert_eq!(
      watch(&format!("list={PL}")),
      video(Some(&format!("VL{PL}")), false)
    );
    assert_eq!(
      watch("list=RDCLAK5uy_abc"),
      video(Some("VLRDCLAK5uy_abc"), false)
    );
    for private in ["LL", "LM", "WL"] {
      assert_eq!(watch(&format!("list={private}")), video(None, false));
    }
    assert_eq!(watch("list=a%20b"), video(None, false), "not an id");
    assert_eq!(
      parse(&format!("youtu.be/{ID}?list={PL}")),
      video(Some(&format!("VL{PL}")), false)
    );
  }

  #[test]
  fn lists_and_artists_are_read() {
    for id in [
      PL,
      "RDCLAK5uy_abc",
      "OLAK5uy_abc",
      "UUabcdef",
      "RDEMabcdefghijklmnopqrst",
    ] {
      assert_eq!(
        parse(&format!(
          "https://music.youtube.com/playlist?list={id}&si=x"
        )),
        list(&format!("VL{id}"))
      );
    }
    for id in [format!("RDAMVM{ID}"), format!("RD{ID}")] {
      assert_eq!(
        parse(&format!("youtube.com/playlist?list={id}")),
        video(None, true),
        "{id}"
      );
    }
    for private in ["LL", "LM", "WL"] {
      for path in ["playlist", "watch"] {
        assert_eq!(
          parse(&format!("youtube.com/{path}?list={private}")),
          Some(Link::Private)
        );
      }
    }
    assert_eq!(
      parse("music.youtube.com/browse/MPREb_K8qWMWVqXGi"),
      list("MPREb_K8qWMWVqXGi")
    );
    let artist = Some(Link::Artist("UCRr1xG_2WIDs18a6cIiCxeA".to_string()));
    for link in [
      "music.youtube.com/channel/UCRr1xG_2WIDs18a6cIiCxeA?si=x",
      "https://www.youtube.com/channel/UCRr1xG_2WIDs18a6cIiCxeA/videos",
      "music.youtube.com/browse/UCRr1xG_2WIDs18a6cIiCxeA",
    ] {
      assert_eq!(parse(link), artist, "{link}");
    }
  }

  #[test]
  fn lists_of_other_services_fill_the_import_window() {
    let spotify = "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M";
    for link in [
      "open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc",
      "https://open.spotify.com/intl-fr/playlist/37i9dQZF1DXcBWIGoYBM5M",
      "https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M",
    ] {
      assert_eq!(parse(link), import(ImportKind::Spotify, spotify), "{link}");
    }
    for (link, url) in [
      (
        "music.apple.com/fr/playlist/top/pl.u-abc123?l=en",
        "https://music.apple.com/fr/playlist/top/pl.u-abc123",
      ),
      (
        "https://music.apple.com/us/album/discovery/697194953?uo=4",
        "https://music.apple.com/us/album/discovery/697194953",
      ),
    ] {
      assert_eq!(parse(link), import(ImportKind::Apple, url), "{link}");
    }
    for (link, url) in [
      (
        "music.yandex.ru/users/someone/playlists/3?utm_medium=copy_link",
        "https://music.yandex.ru/users/someone/playlists/3",
      ),
      (
        "https://music.yandex.com/album/123",
        "https://music.yandex.com/album/123",
      ),
      (
        "music.yandex.kz/playlists/lk.abcdef12-3456",
        "https://music.yandex.kz/playlists/lk.abcdef12-3456",
      ),
    ] {
      assert_eq!(parse(link), import(ImportKind::Yandex, url), "{link}");
    }
    for (link, url) in [
      (
        "https://www.deezer.com/fr/playlist/908622995?utm_campaign=x",
        "https://www.deezer.com/playlist/908622995",
      ),
      (
        "deezer.com/playlist/908622995",
        "https://www.deezer.com/playlist/908622995",
      ),
      (
        "https://link.deezer.com/s/abc",
        "https://link.deezer.com/s/abc",
      ),
      (
        "soundcloud.com/name/sets/mix?si=abc",
        "https://soundcloud.com/name/sets/mix",
      ),
      (
        "m.soundcloud.com/name/sets/mix/s-AbC12",
        "https://soundcloud.com/name/sets/mix/s-AbC12",
      ),
      (
        "https://on.soundcloud.com/AbC12",
        "https://on.soundcloud.com/AbC12",
      ),
      (
        "soundcloud.app.goo.gl/AbC12",
        "https://soundcloud.app.goo.gl/AbC12",
      ),
    ] {
      assert_eq!(parse(link), import(ImportKind::Link, url), "{link}");
    }
  }

  #[test]
  fn every_form_of_an_album_link_is_read() {
    let album = |id: &str| Some(Link::Album(id.to_string()));
    for link in [
      "https://open.spotify.com/album/2noRn2Aes5aoNVsU6iWThc",
      "open.spotify.com/album/2noRn2Aes5aoNVsU6iWThc?si=abc&utm_source=copy-link",
      "https://open.spotify.com/intl-fr/album/2noRn2Aes5aoNVsU6iWThc",
      "https://open.spotify.com/embed/album/2noRn2Aes5aoNVsU6iWThc/",
    ] {
      assert_eq!(
        parse(link),
        album("spotify:album:2noRn2Aes5aoNVsU6iWThc"),
        "{link}"
      );
    }
    for link in [
      "https://www.deezer.com/fr/album/302127",
      "https://www.deezer.com/album/302127?utm_campaign=x&deferredFl=1",
      "deezer.com/album/302127",
      "http://deezer.com/en/album/302127/",
    ] {
      assert_eq!(parse(link), album("deezer:album:302127"), "{link}");
    }
  }

  #[test]
  fn every_form_of_a_track_link_is_read() {
    let song = |id: &str| Some(Link::Song(id.to_string()));
    for link in [
      "https://open.spotify.com/track/37i9dQZF1DXcBWIGoYBM5M",
      "open.spotify.com/intl-fr/track/37i9dQZF1DXcBWIGoYBM5M?si=abc",
      "https://open.spotify.com/embed/track/37i9dQZF1DXcBWIGoYBM5M/",
    ] {
      assert_eq!(
        parse(link),
        song("spotify:track:37i9dQZF1DXcBWIGoYBM5M"),
        "{link}"
      );
    }
    for link in [
      "www.deezer.com/track/3135556",
      "https://www.deezer.com/fr/track/3135556?utm_campaign=x",
      "http://deezer.com/en/track/3135556/",
    ] {
      assert_eq!(parse(link), song("deezer:track:3135556"), "{link}");
    }
  }

  #[test]
  fn a_soundcloud_track_is_named_from_its_address() {
    assert_eq!(
      parse("https://soundcloud.com/some-one/my-great_song?si=abc&utm_source=clipboard"),
      Some(Link::SoundCloud {
        url: "https://soundcloud.com/some-one/my-great_song".to_string(),
        title: "my great song".to_string(),
      })
    );
  }

  #[test]
  fn a_shared_playlist_is_read_in_both_forms() {
    let list = SharedList::new("Road", vec![ID.to_string()]).expect("list");
    for text in [
      format!("riff://playlist/1.Um9hZA.{ID}"),
      format!(" https://pouskit.github.io/riff-rs/playlist/#1.Um9hZA.{ID} "),
    ] {
      assert_eq!(
        parse(&text),
        Some(Link::Shared(Box::new(list.clone()))),
        "{text}"
      );
    }
    assert_eq!(parse("riff://playlist/1.Um9hZA.short"), None);
  }

  #[test]
  fn other_pages_stay_a_text_search() {
    for link in [
      "daft punk",
      "youtube",
      "youtube.com",
      "https://www.youtube.com/feed/trending",
      "youtube.com/watch?v=short",
      "youtube.com/watch?v=waytoolongforanid",
      "youtube.com/browse/MPREb_K8qWMWVqXGi",
      "music.youtube.com/channel/abc",
      "open.spotify.com/track/37i9dQZF1DXcBWIGoYBM5",
      "open.spotify.com/track/37i9dQZF1DXcBWIGoYBM5M/x",
      "open.spotify.com/artist/37i9dQZF1DXcBWIGoYBM5M",
      "open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5",
      "open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M/x",
      "open.spotify.com/album/37i9dQZF1DXcBWIGoYBM%20",
      "www.deezer.com/track/3135556x",
      "www.deezer.com/fr/artist/27",
      "www.deezer.com/album/302127x",
      "www.deezer.com/album/123456789012345678901",
      "www.deezer.com/album/%D9%A1",
      "deezer.page/album/302127",
      "music.apple.com/us/album/discovery/697194953?i=697194955",
      "music.apple.com/us/song/one/697194955",
      "music.yandex.ru/album/1/track/2",
      "soundcloud.com/name",
      "soundcloud.com/name/likes",
      "soundcloud.com/discover/sets/mix",
      "example.com/watch?v=dQw4w9WgXcQ",
      "ftp://youtube.com/watch?v=dQw4w9WgXcQ",
      "javascript:alert(1)",
    ] {
      assert_eq!(parse(link), None, "{link}");
    }
  }

  #[test]
  fn a_trapped_or_hostile_text_is_refused() {
    for link in [
      format!("youtube.com.evil.net/watch?v={ID}"),
      format!("evilyoutube.com/watch?v={ID}"),
      format!("https://youtube.com@evil.net/watch?v={ID}"),
      format!("https://user:pass@youtube.com/watch?v={ID}"),
      format!("https://evil.net/https://youtube.com/watch?v={ID}"),
      format!("https://youtube.com:8080/watch?v={ID}"),
      format!("see youtube.com/watch?v={ID}"),
      "youtube.com/watch?v=éééééé".to_string(),
      "\u{202e}\u{0}https://é€😀/%%%".to_string(),
      "https://[::".to_string(),
      format!("youtube.com/watch?v={ID}&x={}", "a".repeat(MAX_LEN)),
      "a".repeat(1 << 20),
    ] {
      assert_eq!(parse(&link), None, "{:.60}", link);
    }
  }

  #[test]
  fn addresses_are_recognized_even_unsupported() {
    for text in [
      "https://example.com/private?token=1",
      "example.com/a",
      "www.example.com",
      "spotify://playlist",
    ] {
      assert!(looks_like_url(text), "{text}");
    }
    for text in ["AC/DC", "will.i.am", "daft punk", "what? / why."] {
      assert!(!looks_like_url(text), "{text}");
    }
  }
}
