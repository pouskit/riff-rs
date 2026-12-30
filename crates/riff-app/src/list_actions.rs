//! Play, shuffle, queue, radio and the menu of a whole list: album, playlist, liked tracks, local files,
//! history and artist.

use crate::app::{App, Effect, Message};
use crate::blind_test::BlindMessage;
use crate::library::{self, FAVORITES_SCOPE};
use crate::playlist_link;
use crate::rule_lists::RulesMessage;
use crate::screens::Screen;
use crate::screens::chrome::tips;
use crate::theme::icons;
use crate::ui::{ListCommand, ListId, ListRef, ReplyTag, UiMessage};
use crate::update::{
  RADIO_ID, album_payload, album_tracks_request, artist_tracks, songs_request, toast_effect,
  toast_effect_kind,
};
use crate::user_data::{AlbumKind, SavedAlbum, Track, is_youtube_id};
use crate::widgets::menu::{Menu, MenuItem};
use crate::widgets::toast::ToastKind;
use iced::Point;
use riff_core::services::shared_list::{MAX_IDS, SharedList};
use riff_taste::Origin;
use serde_json::Value;

/// Name of the playlist and of the file when exporting liked tracks.
const FAVORITES_EXPORT_NAME: &str = "Liked Songs";

fn is_mix(album: &SavedAlbum) -> bool {
  album.list_kind() == AlbumKind::Mix
}

fn is_local(album: &SavedAlbum) -> bool {
  album.list_kind() == AlbumKind::Local
}

/// The video that stands for a track in a shared link: the chosen one, or its own if it comes from YouTube.
fn shared_video<'a>(track: &'a Track, default_platform: &str) -> Option<&'a str> {
  track.chosen_video().or_else(|| {
    let platform = track
      .platform
      .as_deref()
      .filter(|platform| !platform.is_empty())
      .unwrap_or(default_platform);
    track
      .id
      .as_deref()
      .filter(|id| matches!(platform, "youtube" | "ytmusic") && is_youtube_id(id))
  })
}

fn same_album(a: &SavedAlbum, b: &SavedAlbum) -> bool {
  match (a.id.as_deref(), b.id.as_deref()) {
    (Some(left), Some(right)) if !left.is_empty() && !right.is_empty() => left == right,
    _ => a.title == b.title && a.artist == b.artist,
  }
}

/// Queue scope of an album: its id, or its title and artist. A mix keeps the one of its card.
fn album_scope(album: &SavedAlbum) -> String {
  let kind = if is_mix(album) { "mix" } else { "album" };
  match album.id.as_deref().filter(|id| !id.is_empty()) {
    Some(id) => format!("{kind}:{id}"),
    None => format!(
      "{kind}:{}:{}",
      album.title.as_deref().unwrap_or(""),
      album.artist.as_deref().unwrap_or("")
    ),
  }
}

impl App {
  /// A button or a menu entry of a whole list. A smart playlist is filled again first.
  pub(crate) fn list_command(&mut self, list: ListRef, command: ListCommand) -> Vec<Effect> {
    let mut effects = match &list {
      ListRef::Playlist(id) if self.data.is_smart(id) => self.refresh_rule_lists(),
      _ => Vec::new(),
    };
    effects.extend(self.run_command(list, command));
    effects
  }

  /// An album that is not open is asked for its tracks first.
  fn run_command(&mut self, list: ListRef, command: ListCommand) -> Vec<Effect> {
    if command == ListCommand::Radio
      && let Some(refused) = self.jam_unavailable()
    {
      return refused;
    }
    if let ListRef::Album(album) = &list
      && self.is_empty_link(album)
    {
      return Vec::new();
    }
    let mut effects = Vec::new();
    match (&list, command) {
      (ListRef::Album(album), ListCommand::Save) if self.is_shared_list(album) => {
        return self.save_shared_list();
      }
      (ListRef::Album(album), ListCommand::Save) => {
        self.data.toggle_saved_album(album);
        return vec![self.data_changed()];
      }
      (ListRef::Playlist(id), ListCommand::CopyLink) => return self.copy_playlist_link(id),
      (_, ListCommand::Save | ListCommand::CopyLink) => return effects,
      (ListRef::Playlist(_) | ListRef::Liked, ListCommand::Export) => {
        return self.export_list(&list, &[]);
      }
      _ => {}
    }
    let ticket = command.starts().then(|| {
      self.ui.list_ticket += 1;
      (self.ui.list_ticket, self.player.track_gen)
    });
    let tag = ReplyTag::ListTracks {
      list: Box::new(list.clone()),
      command,
      ticket,
    };
    if let Some(id) = self.unread_songs(&list, command) {
      effects.push(songs_request(tag, &id));
    } else if let Some(tracks) = self.list_tracks(&list) {
      effects.extend(self.run_list(&list, command, tracks));
    } else if let ListRef::Album(album) = &list {
      effects.push(album_tracks_request(tag, album, true));
    }
    effects
  }

  /// The list of the open shared page: kept as a playlist, never as a saved album.
  fn is_shared_list(&self, album: &SavedAlbum) -> bool {
    self.ui.album.shared.is_some() && self.ui.album.album == *album
  }

  /// The web link of a playlist: the YouTube videos of its tracks, in its own order. No request.
  fn copy_playlist_link(&self, id: &str) -> Vec<Effect> {
    let Some(playlist) = self.data.playlist(id) else {
      return Vec::new();
    };
    let ids: Vec<String> = playlist
      .tracks
      .iter()
      .filter_map(|track| shared_video(track, &self.data.platform))
      .map(str::to_string)
      .collect();
    if ids.is_empty() {
      return vec![toast_effect("No track of this playlist can go in a link")];
    }
    if ids.len() > MAX_IDS {
      return vec![toast_effect_kind(
        "A link holds 150 tracks at most. Use “Export as JSON” for this playlist.",
        ToastKind::Error,
      )];
    }
    let left = playlist.tracks.len() - ids.len();
    let name = playlist.name.as_deref().unwrap_or("");
    let Some(list) =
      SharedList::new(name, ids.clone()).or_else(|| SharedList::new(&self.i18n.t("Playlist"), ids))
    else {
      return Vec::new();
    };
    let message = if left == 0 {
      self.i18n.t("Link copied")
    } else {
      self.i18n.count(
        left,
        "Link copied, without 1 track that is not on YouTube",
        "Link copied, without {count} tracks that are not on YouTube",
      )
    };
    vec![
      Effect::CopyText(playlist_link::page_link(&list)),
      toast_effect_kind(&message, ToastKind::Success),
    ]
  }

  /// An album or a playlist opened by a link, without tracks yet or for good: nothing to play, keep or export.
  pub(crate) fn is_empty_link(&self, album: &SavedAlbum) -> bool {
    let view = &self.ui.album;
    album.is_linked()
      || view.tracks.is_empty() && self.is_shared_list(album)
      || album.title.is_none()
        && !self.data.is_album_saved(album)
        && (view.tracks.is_empty() || !same_album(&view.album, album))
  }

  /// The list of all the songs of the artist page, when playing it needs them and they are not there yet.
  fn unread_songs(&self, list: &ListRef, command: ListCommand) -> Option<String> {
    let view = &self.ui.artist;
    let wanted = matches!(command, ListCommand::Play | ListCommand::Shuffle)
      && matches!(list, ListRef::Artist(name) if view.name == *name)
      && !view.all_songs;
    view.songs_id.clone().filter(|_| wanted)
  }

  /// The tracks asked for by [`App::list_command`]. A command that starts something is forgotten if another one
  /// was given or another track was started meanwhile.
  pub(crate) fn list_reply(
    &mut self,
    list: ListRef,
    command: ListCommand,
    ticket: Option<(u64, u64)>,
    result: Result<Value, String>,
  ) -> Vec<Effect> {
    if ticket.is_some_and(|ticket| ticket != (self.ui.list_ticket, self.player.track_gen)) {
      return Vec::new();
    }
    let failed = || toast_effect_kind("Failed to load album tracks", ToastKind::Error);
    match &list {
      ListRef::Album(album) => {
        let Ok(value) = album_payload(result) else {
          return vec![failed()];
        };
        let mut opened = (**album).clone();
        let mut effects = self.remember_album_id(&mut opened, &value);
        // The rest of a long list may not have come.
        if !value["continuation"].is_null() {
          effects.push(failed());
        }
        let tracks = self.album_tracks_from(&value, &mut opened);
        effects.extend(self.run_list(&list, command, tracks));
        effects
      }
      ListRef::Artist(name) => {
        let shown = self.ui.artist.name == *name;
        let tracks = match album_payload(result) {
          Ok(value) => {
            let tracks = artist_tracks(&value["tracks"]);
            if shown {
              self.ui.artist.tracks.clone_from(&tracks);
              self.ui.artist.all_songs = true;
            }
            tracks
          }
          // The five songs shown.
          Err(_) if shown => self.ui.artist.tracks.clone(),
          Err(_) => return vec![failed()],
        };
        self.run_list(&list, command, tracks)
      }
      _ => Vec::new(),
    }
  }

  /// Tracks of a list, in displayed order. `None`: an album whose tracks only the core knows.
  fn list_tracks(&self, list: &ListRef) -> Option<Vec<Track>> {
    Some(match list {
      ListRef::Album(album) => return self.known_album_tracks(album),
      ListRef::Playlist(id) => self.playlist_queue(id),
      ListRef::Liked => self.list_as_queue(ListId::Favorites),
      ListRef::Local => self.list_as_queue(ListId::Local),
      ListRef::History => self.list_as_queue(ListId::History),
      ListRef::Artist(name) if self.ui.artist.name == *name => self.list_as_queue(ListId::Artist),
      ListRef::Artist(_) => Vec::new(),
    })
  }

  fn known_album_tracks(&self, album: &SavedAlbum) -> Option<Vec<Track>> {
    let view = &self.ui.album;
    if self.screen == Screen::Album
      && !view.tracks.is_empty()
      && !view.loading
      && !view.loading_more
      && same_album(&view.album, album)
    {
      return Some(view.tracks.clone());
    }
    if is_mix(album) {
      let count = self
        .data
        .daily_mixes
        .as_ref()
        .map_or(0, |mixes| mixes.mixes.len());
      return Some(
        (0..count)
          .filter_map(|index| self.mix_album(index))
          .find(|(mix, ..)| mix.id == album.id)
          .map_or_else(Vec::new, |(_, tracks, _)| tracks),
      );
    }
    is_local(album).then(|| self.local_album(album.title.as_deref().unwrap_or("")).1)
  }

  fn run_list(
    &mut self,
    list: &ListRef,
    command: ListCommand,
    mut tracks: Vec<Track>,
  ) -> Vec<Effect> {
    if command == ListCommand::Export {
      return self.export_list(list, &tracks);
    }
    if tracks.is_empty() {
      return vec![toast_effect("No tracks to show")];
    }
    if command == ListCommand::DownloadAll {
      return self.download_list(list, tracks);
    }
    if tracks.iter().all(|track| self.data.is_blocked(track)) {
      return vec![toast_effect("All these tracks are blocked")];
    }
    match command {
      ListCommand::Play => self.play_list_of(list, tracks, false),
      ListCommand::Shuffle => self.play_list_of(list, tracks, true),
      ListCommand::PlayNext | ListCommand::AddToQueue => {
        let next = command == ListCommand::PlayNext;
        tracks.retain(|track| !self.data.is_blocked(track));
        if self.jam.is_some() {
          self.jam_add(tracks, next)
        } else {
          self.queue_by_hand(tracks, next)
        }
      }
      ListCommand::Radio => {
        tracks.retain(|track| !self.data.is_blocked(track));
        let seed = match list {
          ListRef::Album(_) | ListRef::Artist(_) => 0,
          _ => self.player.random_below(tracks.len()),
        };
        let mut seed = tracks.swap_remove(seed);
        if let ListRef::Artist(name) = list
          && self.ui.artist.name == *name
          && let Some(id) = &self.ui.artist.radio_id
        {
          seed.extra.insert(RADIO_ID.to_string(), id.clone().into());
        }
        self.track_radio_from(seed, Origin::Radio)
      }
      ListCommand::Save
      | ListCommand::DownloadAll
      | ListCommand::Export
      | ListCommand::CopyLink => Vec::new(),
    }
  }

  fn play_list_of(&mut self, list: &ListRef, tracks: Vec<Track>, shuffle: bool) -> Vec<Effect> {
    let scope = match list {
      ListRef::Album(album) => album_scope(album),
      ListRef::Playlist(id) => format!("pl:{id}"),
      ListRef::Liked => FAVORITES_SCOPE.to_string(),
      ListRef::Local => "local".to_string(),
      ListRef::History => "history".to_string(),
      ListRef::Artist(name) => format!("artist:{name}"),
    };
    let mut effects = Vec::new();
    // These two remember their shuffle for the rows clicked in them later.
    if matches!(list, ListRef::Playlist(_) | ListRef::Liked)
      && self.data.shuffle_on(&scope) != shuffle
    {
      self.data.set_shuffle_scope(&scope, shuffle);
      effects.push(self.data_changed());
    }
    effects.extend(self.play_all(tracks, scope, shuffle));
    effects
  }

  fn download_list(&mut self, list: &ListRef, tracks: Vec<Track>) -> Vec<Effect> {
    let name = match list {
      ListRef::Album(album) => album.title.clone(),
      ListRef::Playlist(id) => self
        .data
        .playlist(id)
        .and_then(|playlist| playlist.name.clone()),
      ListRef::Liked => Some(self.liked_title()),
      ListRef::Artist(name) => Some(name.clone()),
      ListRef::Local | ListRef::History => None,
    }
    .unwrap_or_else(|| self.i18n.t("Playlist"));
    let empty = if *list == ListRef::Liked {
      "No remote tracks to download in liked songs"
    } else {
      "No remote tracks to download in this playlist"
    };
    self.open_download_batch(name, tracks, empty)
  }

  /// JSON file of a playlist, of the liked tracks or of an album, whose tracks are `album_tracks`.
  fn export_list(&mut self, list: &ListRef, album_tracks: &[Track]) -> Vec<Effect> {
    let exported_at = jiff::Timestamp::from_millisecond(self.clock.ms())
      .unwrap_or_default()
      .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
      .to_string();
    let (name, content) = match list {
      ListRef::Playlist(id) => {
        let Some(playlist) = self.data.playlist(id) else {
          return Vec::new();
        };
        (
          playlist.name.as_deref().unwrap_or("playlist"),
          library::playlist_export(playlist, &exported_at),
        )
      }
      ListRef::Liked => {
        let name = self
          .data
          .liked_custom_name()
          .unwrap_or(FAVORITES_EXPORT_NAME);
        let description = self.data.liked_description.as_deref().unwrap_or("");
        (
          name,
          library::tracks_export(name, description, &self.data.favorites, &exported_at),
        )
      }
      ListRef::Album(album) => {
        let name = album.title.as_deref().unwrap_or("album");
        (
          name,
          library::tracks_export(name, "", album_tracks, &exported_at),
        )
      }
      ListRef::Local | ListRef::History | ListRef::Artist(_) => return Vec::new(),
    };
    vec![Effect::ExportPlaylist {
      name: format!("{}.json", library::safe_file_name(name)),
      content: serde_json::to_string_pretty(&content).unwrap_or_default(),
    }]
  }

  /// Context menu of a list, the same from a card, a sidebar row or the "..." button of its page.
  pub(crate) fn list_menu(&mut self, list: ListRef, position: Point) -> Vec<Effect> {
    if let ListRef::Album(album) = &list
      && self.is_empty_link(album)
    {
      return Vec::new();
    }
    let item = |label: &str, icon: &'static str, command: ListCommand| {
      MenuItem::new(
        self.i18n.t(label),
        Message::Ui(UiMessage::List(Box::new(list.clone()), command)),
      )
      .icon(icon)
    };
    let mut items = vec![
      item("Play", icons::PL_PLAY, ListCommand::Play),
      item("Shuffle", icons::SHUFFLE, ListCommand::Shuffle),
      item("Play next", icons::NEXT, ListCommand::PlayNext),
      item("Add to queue", icons::CTX_QUEUE, ListCommand::AddToQueue),
      item("Start radio", icons::RADIO, ListCommand::Radio),
    ];
    if matches!(list, ListRef::Playlist(_) | ListRef::Liked) {
      items.push(
        MenuItem::new(
          self.i18n.t("Blind test"),
          Message::BlindTest(BlindMessage::Start(Box::new(list.clone()))),
        )
        .icon(icons::MUSIC_NOTE),
      );
    }
    if let ListRef::Album(album) = &list
      && !is_mix(album)
    {
      let shared = self.is_shared_list(album);
      let saved = !shared && self.data.is_album_saved(album);
      let (label, icon) = if shared {
        ("Save playlist", icons::CTX_FAV)
      } else if saved {
        ("Remove album", icons::CTX_FAV_FILLED)
      } else {
        ("Save album", icons::CTX_FAV)
      };
      items.push(item(label, icon, ListCommand::Save).active(saved));
    }
    let downloadable = match &list {
      ListRef::Album(album) => !is_local(album),
      ListRef::Playlist(_) | ListRef::Liked => true,
      ListRef::Local | ListRef::History | ListRef::Artist(_) => false,
    };
    if downloadable {
      items.push(item(
        "Download all",
        icons::CTX_DOWNLOAD,
        ListCommand::DownloadAll,
      ));
    }
    items.extend(self.offline_menu_item(&list));
    if matches!(list, ListRef::Playlist(_)) {
      items.push(item("Copy link", icons::CTX_SHARE, ListCommand::CopyLink));
    }
    if matches!(
      list,
      ListRef::Album(_) | ListRef::Playlist(_) | ListRef::Liked
    ) {
      items.push(item(
        "Export as JSON",
        icons::PL_EXPORT,
        ListCommand::Export,
      ));
    }
    if let ListRef::Playlist(id) = &list {
      if self.data.is_smart(id) {
        let rules = |label: &str, icon: &'static str, message: RulesMessage| {
          MenuItem::new(self.i18n.t(label), Message::Ui(UiMessage::Rules(message))).icon(icon)
        };
        let edit = RulesMessage::Edit(id.clone());
        items.push(rules("Edit rules", icons::CTX_RENAME, edit));
        let convert = RulesMessage::Convert(id.clone());
        items.push(rules(
          "Convert to a normal playlist",
          icons::QUEUE_MUSIC,
          convert,
        ));
      }
      items.extend(self.folder_items(id));
      // Last and apart. No question first: the toast offers it back.
      items.push(
        MenuItem::new(
          self.i18n.t(tips::DELETE_PLAYLIST),
          Message::Ui(UiMessage::PlaylistDeleted(id.clone())),
        )
        .icon(icons::CTX_TRASH)
        .destructive()
        .divider_before(),
      );
    }
    if let ListRef::Artist(name) = &list {
      let label = if self.data.is_artist_blocked(name) {
        "Unblock artist"
      } else {
        "Block artist"
      };
      items.push(
        MenuItem::new(self.i18n.t(label), Message::Ui(UiMessage::ArtistBlock))
          .icon(icons::CTX_BLOCK_ARTIST)
          .danger()
          .divider_before(),
      );
    }
    self.update(Message::OpenMenu(Box::new(Menu { position, items })))
  }
}

#[cfg(test)]
#[path = "list_actions_tests.rs"]
mod tests;
