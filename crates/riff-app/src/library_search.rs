//! What the library holds for the text typed in the search bar.

use crate::library::split_artists;
use crate::user_data::{SavedAlbum, Track, UserData};
use riff_core::services::matching::fold_letters;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum LibraryHit {
  Track(Box<Track>),
  Artist {
    name: String,
    avatar: Option<String>,
  },
  Playlist {
    id: String,
    name: String,
    tracks: usize,
    cover: Option<String>,
  },
  Album(Box<SavedAlbum>),
}

/// Characters of the typed text that are matched: longer than any name.
const MAX_TYPED: usize = 200;
/// Lines of one kind at most, among artists, playlists and albums.
const MAX_PER_KIND: usize = 2;

/// The titles, artists, playlists and saved albums of the library, ready to be matched.
#[derive(Debug, Clone, Default)]
pub struct LibraryIndex {
  entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
struct Entry {
  /// Folded name.
  name: String,
  /// Folded "artist name".
  text: String,
  place: Place,
}

/// Where the line comes from. Positions, not copies: the index of a large library stays small.
#[derive(Debug, Clone)]
enum Place {
  Favorite(usize),
  /// A track of a playlist.
  Listed(usize, usize),
  Local(usize),
  Artist(String),
  Playlist(usize),
  Album(usize),
}

impl Place {
  fn hit(&self, data: &UserData) -> Option<LibraryHit> {
    let track = |track: &Track| LibraryHit::Track(Box::new(track.clone()));
    Some(match self {
      Self::Favorite(at) => track(data.favorites.get(*at)?),
      Self::Listed(list, at) => track(data.playlists.get(*list)?.tracks.get(*at)?),
      Self::Local(at) => track(data.local_files.get(*at)?),
      Self::Artist(name) => LibraryHit::Artist {
        name: name.clone(),
        avatar: data
          .favorite_artists
          .iter()
          .find(|followed| followed.name.eq_ignore_ascii_case(name))
          .and_then(|followed| followed.avatar.clone()),
      },
      Self::Playlist(at) => {
        let playlist = data.playlists.get(*at)?;
        LibraryHit::Playlist {
          id: playlist.id.clone()?,
          name: playlist.name.clone()?,
          tracks: playlist.tracks.len(),
          cover: playlist
            .cover
            .clone()
            .filter(|cover| !cover.is_empty())
            .or_else(|| playlist.tracks.first().and_then(Track::thumb_url)),
        }
      }
      Self::Album(at) => LibraryHit::Album(Box::new(data.saved_albums.get(*at)?.clone())),
    })
  }
}

/// Lowercase words without accents nor punctuation.
pub(crate) fn fold(text: &str) -> String {
  let letters = fold_letters(text);
  let mut out = String::with_capacity(letters.len());
  for word in letters.split(|c: char| !c.is_alphanumeric()) {
    if word.is_empty() {
      continue;
    }
    if !out.is_empty() {
      out.push(' ');
    }
    out.push_str(word);
  }
  out
}

fn joined(artist: &str, name: &str) -> String {
  if artist.is_empty() {
    name.to_string()
  } else {
    format!("{artist} {name}")
  }
}

impl LibraryIndex {
  /// Playlists first, then the tracks and their artists, then the saved albums.
  #[must_use]
  pub fn build(data: &UserData) -> Self {
    let mut entries = Vec::new();
    for (at, playlist) in data.playlists.iter().enumerate() {
      let (Some(_), Some(name)) = (&playlist.id, &playlist.name) else {
        continue;
      };
      let folded = fold(name);
      entries.push(Entry {
        text: folded.clone(),
        name: folded,
        place: Place::Playlist(at),
      });
    }

    let mut titles = HashSet::new();
    let mut artists = Artists::default();
    let favorites = data.favorites.iter().enumerate();
    let listed = data.playlists.iter().enumerate().flat_map(|(list, held)| {
      let tracks = held.tracks.iter().enumerate();
      tracks.map(move |(at, track)| (Place::Listed(list, at), track))
    });
    let local = data.local_files.iter().enumerate();
    let tracks = favorites
      .map(|(at, track)| (Place::Favorite(at), track))
      .chain(listed)
      .chain(local.map(|(at, track)| (Place::Local(at), track)));
    for (place, track) in tracks {
      let artist = artists.add(track.artist.as_deref().unwrap_or(""), &mut entries);
      let name = fold(track.title.as_deref().unwrap_or(""));
      if name.is_empty() {
        continue;
      }
      let text = joined(artist, &name);
      if titles.insert((Rc::clone(artist), name.clone())) {
        entries.push(Entry { name, text, place });
      }
    }

    for (at, album) in data.saved_albums.iter().enumerate() {
      let artist = artists.add(album.artist.as_deref().unwrap_or(""), &mut entries);
      let name = fold(album.title.as_deref().unwrap_or(""));
      if name.is_empty() {
        continue;
      }
      entries.push(Entry {
        text: joined(artist, &name),
        name,
        place: Place::Album(at),
      });
    }
    Self { entries }
  }

  /// The best `limit` lines for the typed text, what `data` blocks left out: names that start with it, then names
  /// holding a word that does, then lines whose "artist name" holds every typed word. Playlists and artists win a
  /// tie, then the library order. `data` is the library the index was built from.
  #[must_use]
  pub fn find(&self, data: &UserData, typed: &str, limit: usize) -> Vec<LibraryHit> {
    let cut = typed
      .char_indices()
      .nth(MAX_TYPED)
      .and_then(|(end, _)| typed.get(..end));
    let typed = fold(cut.unwrap_or(typed));
    if typed.is_empty() {
      return Vec::new();
    }
    let word_start = format!(" {typed}");
    let words: Vec<&str> = typed.split(' ').collect();
    let mut matched: Vec<(u8, bool, usize)> = self
      .entries
      .iter()
      .enumerate()
      .filter_map(|(order, entry)| {
        let rank = if entry.name.starts_with(&typed) {
          0
        } else if entry.name.contains(&word_start) {
          1
        } else if words.iter().all(|word| entry.text.contains(word)) {
          2
        } else {
          return None;
        };
        let second = !matches!(entry.place, Place::Artist(_) | Place::Playlist(_));
        Some((rank, second, order))
      })
      .collect();
    matched.sort_unstable();
    let (mut artists, mut playlists, mut albums) = (0, 0, 0);
    matched
      .into_iter()
      .filter_map(|(_, _, order)| self.entries[order].place.hit(data))
      // Read for the matched lines only: on every track, blocking would cost more than the whole index.
      .filter(|hit| match hit {
        LibraryHit::Track(track) => !data.is_blocked(track),
        LibraryHit::Artist { name, .. } => !data.is_artist_blocked(name),
        LibraryHit::Playlist { .. } | LibraryHit::Album(_) => true,
      })
      .filter(|hit| {
        let count = match hit {
          LibraryHit::Track(_) => return true,
          LibraryHit::Artist { .. } => &mut artists,
          LibraryHit::Playlist { .. } => &mut playlists,
          LibraryHit::Album(_) => &mut albums,
        };
        *count += 1;
        *count <= MAX_PER_KIND
      })
      .take(limit)
      .collect()
  }
}

/// The artists met while the index is built, each one once.
#[derive(Default)]
struct Artists<'a> {
  /// Folded artist text of each artist text met.
  texts: HashMap<&'a str, Rc<str>>,
  names: HashSet<String>,
}

impl<'a> Artists<'a> {
  /// Adds the artists named by the artist text of a track or an album, and gives the folded text.
  fn add(&mut self, text: &'a str, entries: &mut Vec<Entry>) -> &Rc<str> {
    let names = &mut self.names;
    // Splitting and folding are costly: each text once.
    self.texts.entry(text).or_insert_with(|| {
      for name in split_artists(text) {
        let folded = fold(&name);
        if text.is_empty()
          || folded.is_empty()
          || folded == "unknown artist"
          || !names.insert(folded.clone())
        {
          continue;
        }
        entries.push(Entry {
          text: folded.clone(),
          name: folded,
          place: Place::Artist(name),
        });
      }
      fold(text).into()
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::user_data::{BlockedTrack, Playlist};

  fn track(artist: &str, title: &str) -> Track {
    Track {
      id: Some(format!("{artist}/{title}")),
      title: Some(title.to_string()),
      artist: Some(artist.to_string()),
      ..Track::default()
    }
  }

  fn playlist(id: &str, name: &str, tracks: Vec<Track>) -> Playlist {
    Playlist {
      id: Some(id.to_string()),
      name: Some(name.to_string()),
      tracks,
      ..Playlist::default()
    }
  }

  fn album(title: &str, artist: &str) -> SavedAlbum {
    SavedAlbum {
      id: Some(title.to_string()),
      title: Some(title.to_string()),
      artist: Some(artist.to_string()),
      ..SavedAlbum::default()
    }
  }

  fn lines(hits: &[LibraryHit]) -> Vec<String> {
    hits
      .iter()
      .map(|hit| match hit {
        LibraryHit::Track(track) => format!("track {}", track.title_text()),
        LibraryHit::Artist { name, .. } => format!("artist {name}"),
        LibraryHit::Playlist { name, tracks, .. } => format!("playlist {name} {tracks}"),
        LibraryHit::Album(album) => format!("album {}", album.title.as_deref().unwrap_or("")),
      })
      .collect()
  }

  fn find(data: &UserData, typed: &str) -> Vec<String> {
    lines(&LibraryIndex::build(data).find(data, typed, 6))
  }

  #[test]
  fn accents_and_case_do_not_matter() {
    let data = UserData {
      favorites: vec![track("Zaz", "Éblouie")],
      ..UserData::default()
    };
    for typed in ["é", "É", "e", "e\u{301}", "EBLOUIE"] {
      assert_eq!(find(&data, typed), ["track Éblouie"], "{typed:?}");
    }
    assert!(find(&data, "").is_empty());
    assert!(find(&data, " ?! ").is_empty());
  }

  #[test]
  fn the_start_of_a_name_comes_before_a_word_and_before_other_matches() {
    let data = UserData {
      favorites: vec![
        track("Moon Duo", "Sleepwalker"),
        track("Air", "Sexy Moon"),
        track("Air", "Moonlight"),
        track("Air", "Honeymoon"),
      ],
      ..UserData::default()
    };
    assert_eq!(
      find(&data, "moon"),
      [
        "artist Moon Duo",
        "track Moonlight",
        "track Sexy Moon",
        "track Sleepwalker",
        "track Honeymoon",
      ]
    );
    assert_eq!(
      find(&data, "moon air"),
      ["track Sexy Moon", "track Moonlight", "track Honeymoon"]
    );
  }

  #[test]
  fn playlists_and_artists_come_first_and_each_kind_is_bounded() {
    let data = UserData {
      favorites: (1..=8)
        .map(|n| track(&format!("Sun {n}"), &format!("Sun song {n}")))
        .collect(),
      playlists: (1..=3)
        .map(|n| playlist(&format!("p{n}"), &format!("Sun list {n}"), Vec::new()))
        .collect(),
      saved_albums: (1..=3)
        .map(|n| album(&format!("Sun album {n}"), "Air"))
        .collect(),
      ..UserData::default()
    };
    assert_eq!(
      find(&data, "sun"),
      [
        "playlist Sun list 1 0",
        "playlist Sun list 2 0",
        "artist Sun 1",
        "artist Sun 2",
        "track Sun song 1",
        "track Sun song 2",
      ]
    );
    assert_eq!(
      find(&data, "sun album"),
      ["album Sun album 1", "album Sun album 2"]
    );
  }

  #[test]
  fn a_title_held_twice_is_one_line_and_every_source_is_read() {
    let data = UserData {
      favorites: vec![track("Air", "La femme d'argent")],
      playlists: vec![playlist(
        "p",
        "Evening",
        vec![track("AIR", "La Femme D’Argent"), track("Cassius", "1999")],
      )],
      local_files: vec![track("Air", "La femme d'argent"), track("Me", "Demo tape")],
      saved_albums: vec![album("Moon Safari", "Air")],
      ..UserData::default()
    };
    assert_eq!(find(&data, "femme"), ["track La femme d'argent"]);
    assert_eq!(
      find(&data, "air"),
      ["artist Air", "track La femme d'argent", "album Moon Safari"]
    );
    assert_eq!(find(&data, "even"), ["playlist Evening 2"]);
    assert_eq!(find(&data, "demo"), ["track Demo tape"]);
    assert_eq!(find(&data, "cass"), ["artist Cassius", "track 1999"]);
  }

  #[test]
  fn a_blocked_title_or_artist_does_not_show() {
    let mut data = UserData {
      favorites: vec![track("Air", "Sexy Boy"), track("Cassius", "Sexy Girl")],
      blocked_tracks: vec![BlockedTrack {
        id: Some("Air/Sexy Boy".to_string()),
        ..BlockedTrack::default()
      }],
      ..UserData::default()
    };
    assert_eq!(find(&data, "sexy"), ["track Sexy Girl"]);
    data.toggle_block_artist("Cassius");
    assert!(find(&data, "sexy").is_empty());
    assert!(find(&data, "cass").is_empty());
  }

  /// A change that would not have dropped the index costs lines, never a panic.
  #[test]
  fn an_index_older_than_the_library_loses_lines_only() {
    let mut data = UserData {
      favorites: vec![track("Air", "Sexy Boy")],
      playlists: vec![playlist("p", "Sexy", vec![track("Me", "Sexy demo")])],
      saved_albums: vec![album("Sexy album", "Me")],
      ..UserData::default()
    };
    let index = LibraryIndex::build(&data);
    data.favorites.clear();
    data.playlists.clear();
    data.saved_albums.clear();
    assert!(index.find(&data, "sexy", 6).is_empty());
  }

  #[test]
  fn a_huge_text_is_matched_on_its_start_only() {
    let data = UserData {
      favorites: vec![track("Air", "Sexy Boy")],
      ..UserData::default()
    };
    assert!(find(&data, &"sexy ".repeat(200_000)).len() <= 1);
  }

  #[test]
  fn a_typed_text_past_the_bound_is_cut_on_a_character() {
    let title = "日é".repeat(MAX_TYPED / 2);
    let data = UserData {
      favorites: vec![track("Zaz", &title)],
      ..UserData::default()
    };
    assert_eq!(find(&data, &format!("{title}日é")).len(), 1);
    assert!(find(&data, "").is_empty());
  }
}
