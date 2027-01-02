//! The "Create an image" window: what it offers, the choice of lines, and the way of the image out of the app.

use super::output::ClipboardError;
use super::{
  COVER, CardData, CardError, Kind, RECAP_ROWS, RecapLabels, SCALE, first_choice, lyric_lines,
  pick_line,
};
use crate::app::{App, Effect};
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_CARD, full_size};
use crate::listen_months::Period;
use crate::screens::listening::{empty_key, period_label, plays_label};
use crate::screens::share_card::lines_offset;
use crate::ui::Modal;
use crate::update::toast_effect_kind;
use crate::user_data::Track;
use crate::widgets::toast::ToastKind;
use image::RgbaImage;
use std::ops::Range;
use std::sync::Arc;

/// A drawn card on its way out. Its debug form names its size, not its two million pixels.
#[derive(Clone, PartialEq)]
pub struct CardImage(pub Arc<RgbaImage>);

impl std::fmt::Debug for CardImage {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "CardImage({}x{})", self.0.width(), self.0.height())
  }
}

/// What the image is drawn for, with the name proposed for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
  Copy,
  Save(String),
}

#[derive(Debug, Clone)]
pub enum ShareMessage {
  /// From the lyrics panel: the playing track.
  Open,
  /// From the "Your listening" page.
  OpenRecap,
  /// Click on the offered line of this rank.
  Pick(usize),
  NoLyrics(bool),
  Copy,
  Save,
  Rendered(u64, Output, Result<CardImage, CardError>),
  Copied(Result<(), ClipboardError>),
  /// `false`: the dialog was closed without a file.
  Saved(Result<bool, String>),
}

/// State of the window: it owns what the card shows, a track change does not reach it.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareWindow {
  /// Which opening: an image drawn for another one shows no dialog here.
  pub token: u64,
  pub card: CardData,
  /// Lyric lines that can be picked.
  pub offered: Vec<String>,
  pub chosen: Range<usize>,
  pub no_lyrics: bool,
  /// "Lyrics: LRCLIB", shown on the card with the lines.
  pub source: Option<String>,
  /// The large cover, drawn in the image pixel for pixel.
  pub cover_key: Option<ImageKey>,
  /// The card shows it, and no longer a smaller one.
  pub cover_sharp: bool,
  /// The cover is on its way: an image made now would miss it.
  pub cover_pending: bool,
}

impl ShareWindow {
  fn refresh_lines(&mut self) {
    let lines = if self.no_lyrics {
      Vec::new()
    } else {
      self
        .offered
        .get(self.chosen.clone())
        .map(<[String]>::to_vec)
        .unwrap_or_default()
    };
    let source = self.source.clone().filter(|_| !lines.is_empty());
    self.card.set_lines(lines, source);
  }
}

/// `estimated`: listens times duration, not measured time.
fn labels(i18n: &I18n, empty: &str, estimated: bool) -> RecapLabels {
  RecapLabels {
    heading: i18n.t("Your listening"),
    minutes: i18n.t(if estimated {
      "Minutes (estimated)"
    } else {
      "Minutes"
    }),
    plays: i18n.t("Plays"),
    tracks: i18n.t("Top tracks"),
    artists: i18n.t("Top artists"),
    empty: i18n.t(empty),
  }
}

impl App {
  /// Opens the window on `track`; its lyrics are offered only if it is the playing one and they are loaded.
  pub(crate) fn share_track(&mut self, track: &Track) -> Vec<Effect> {
    self.keep_listen(std::slice::from_ref(track));
    let platform = self.platform();
    let playing = self
      .player
      .current
      .as_ref()
      .is_some_and(|current| current.is_same(track, &platform));
    let lyrics = self
      .lyrics
      .lyrics
      .as_ref()
      .filter(|_| playing && self.lyrics.token == self.player.token);
    let (offered, current) = lyrics.map_or_else(Default::default, |lyrics| {
      lyric_lines(lyrics, self.lyrics_position())
    });
    let source = lyrics
      .and_then(|lyrics| lyrics.source.as_deref())
      .map(|name| self.i18n.t("Lyrics: {name}").replace("{name}", name));
    let kind = Kind::Track {
      title: self.i18n.name(track.title_text()).to_string(),
      artist: self.i18n.name(&track.artist_text()).to_string(),
      lines: Vec::new(),
      source: None,
    };
    let chosen = first_choice(current, offered.len());
    self.open_share(kind, Some(track), offered, chosen, source)
  }

  fn share_recap(&mut self) -> Vec<Effect> {
    let view = &self.ui.listening;
    let kind = Kind::Recap {
      labels: labels(
        &self.i18n,
        empty_key(view.period),
        view.period == Period::AllTime && view.minutes > 0,
      ),
      // "This month" would mean nothing once the image is sent.
      period: self
        .clock
        .month()
        .and_then(|now| view.period.dates(now, &self.i18n))
        .unwrap_or_else(|| self.i18n.t(period_label(view.period))),
      minutes: self.i18n.number(view.minutes),
      plays: self.i18n.number(view.plays),
      tracks: view
        .tracks
        .iter()
        .take(RECAP_ROWS)
        .map(|track| {
          let title = self.i18n.name(track.title_text()).to_string();
          (title, self.i18n.name(&track.artist_text()).to_string())
        })
        .collect(),
      artists: view
        .artists
        .iter()
        .take(RECAP_ROWS)
        .map(|(name, plays)| (self.i18n.name(name).to_string(), plays_label(self, *plays)))
        .collect(),
    };
    let top = view.tracks.first().cloned();
    self.open_share(kind, top.as_ref(), Vec::new(), 0..0, None)
  }

  /// `cover`: the track whose cover the card shows.
  fn open_share(
    &mut self,
    kind: Kind,
    cover: Option<&Track>,
    offered: Vec<String>,
    chosen: Range<usize>,
    source: Option<String>,
  ) -> Vec<Effect> {
    let key = cover
      .and_then(|track| self.cover_of(track))
      .map(|url| ImageKey::new(&url, full_size(COVER * SCALE)));
    let sharp = key.as_ref().and_then(|key| self.images.get(key)).cloned();
    let cover_sharp = sharp.is_some();
    // Meanwhile, the one the bar shows.
    let handle = sharp.or_else(|| {
      let small = ImageKey::new(&key.as_ref()?.url, SIZE_CARD);
      self.images.get(&small).cloned()
    });
    self.ui.share_token += 1;
    let mut window = ShareWindow {
      token: self.ui.share_token,
      // After a failure the next try may be far away: the buttons do not wait for it.
      cover_pending: !cover_sharp && key.as_ref().is_some_and(|key| !self.images.has_failed(key)),
      cover_sharp,
      cover_key: key,
      card: CardData::new(kind, handle),
      offered,
      chosen,
      no_lyrics: false,
      source,
    };
    window.refresh_lines();
    let scroll = (!window.offered.is_empty())
      .then(|| Effect::ShareLinesScroll(lines_offset(window.chosen.start)));
    let mut effects = self.open_modal(Modal::ShareCard(Box::new(window)));
    effects.extend(scroll);
    effects
  }

  /// The image asked for `key` arrived, or failed.
  pub(crate) fn share_cover_settled(&mut self, key: &ImageKey) {
    let handle = self.images.get(key).cloned();
    if let Some(Modal::ShareCard(window)) = &mut self.ui.modal
      && window.cover_key.as_ref() == Some(key)
    {
      window.cover_pending = false;
      if let Some(handle) = handle {
        window.cover_sharp = true;
        window.card.set_cover(handle);
      }
    }
  }

  fn share_window(&mut self) -> Option<&mut ShareWindow> {
    match &mut self.ui.modal {
      Some(Modal::ShareCard(window)) => Some(window),
      _ => None,
    }
  }

  /// Asks for the image, unless one is already on its way or the cover still is.
  fn draw_card(&mut self, save: bool) -> Vec<Effect> {
    if self.ui.share_busy {
      return Vec::new();
    }
    let Some(window) = self.share_window().filter(|window| !window.cover_pending) else {
      return Vec::new();
    };
    let output = if save {
      Output::Save(window.card.file_name())
    } else {
      Output::Copy
    };
    let effect = Effect::RenderCard(window.token, output, Box::new(window.card.clone()));
    self.ui.share_busy = true;
    vec![effect]
  }

  pub(crate) fn update_share(&mut self, message: ShareMessage) -> Vec<Effect> {
    match message {
      ShareMessage::Open if self.blind_active() => self.blind_unavailable().unwrap_or_default(),
      ShareMessage::Open => match self.player.current.clone() {
        Some(track) => self.share_track(&track),
        None => Vec::new(),
      },
      ShareMessage::OpenRecap => self.share_recap(),
      ShareMessage::Pick(index) => {
        if let Some(window) = self.share_window()
          && index < window.offered.len()
        {
          // With the lines hidden nothing looks chosen: the click starts a new choice.
          let chosen = if window.no_lyrics {
            0..0
          } else {
            window.chosen.clone()
          };
          window.chosen = pick_line(chosen, index);
          window.no_lyrics = false;
          window.refresh_lines();
        }
        Vec::new()
      }
      ShareMessage::NoLyrics(hidden) => {
        if let Some(window) = self.share_window() {
          window.no_lyrics = hidden;
          window.refresh_lines();
        }
        Vec::new()
      }
      ShareMessage::Copy => self.draw_card(false),
      ShareMessage::Save => self.draw_card(true),
      ShareMessage::Rendered(token, output, Ok(image)) => match output {
        // Asked for by a click: the copy is made even if the window was closed since.
        Output::Copy => vec![Effect::CopyCard(image)],
        Output::Save(name)
          if self
            .share_window()
            .is_some_and(|window| window.token == token) =>
        {
          vec![Effect::SaveCard(image, name)]
        }
        Output::Save(_) => {
          self.ui.share_busy = false;
          Vec::new()
        }
      },
      ShareMessage::Rendered(_, _, Err(err)) => {
        tracing::warn!(error = %err, "share card not drawn");
        self.share_done(Some((err.message(), ToastKind::Error)))
      }
      ShareMessage::Copied(Ok(())) => {
        self.share_done(Some(("Image copied to clipboard!", ToastKind::Success)))
      }
      ShareMessage::Copied(Err(err)) => {
        tracing::warn!(error = %err, "share card not copied");
        self.share_done(Some((err.message(), ToastKind::Error)))
      }
      ShareMessage::Saved(Ok(written)) => {
        self.share_done(written.then_some(("Image saved", ToastKind::Success)))
      }
      ShareMessage::Saved(Err(reason)) => {
        tracing::warn!(error = %reason, "share card not saved");
        self.share_done(Some(("Could not save the image", ToastKind::Error)))
      }
    }
  }

  fn share_done(&mut self, toast: Option<(&str, ToastKind)>) -> Vec<Effect> {
    self.ui.share_busy = false;
    toast
      .map(|(text, kind)| toast_effect_kind(text, kind))
      .into_iter()
      .collect()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::Message;
  use crate::images::Decoded;
  use crate::settings::NativeSettings;
  use crate::ui::{ReplyTag, TrackCommand, UiMessage};
  use crate::user_data::UserData;
  use crate::window::PersistedWindowState;
  use image::RgbaImage;
  use serde_json::json;
  use std::sync::Arc;
  use std::time::Duration;

  fn track(id: &str, cover: Option<&str>) -> Track {
    Track {
      id: Some(id.to_string()),
      title: Some(format!("Made-up title {id}")),
      artist: Some(format!("Artist {id}")),
      duration: Some(200.0),
      url: Some(format!("https://example.org/{id}")),
      thumbnail: cover.map(str::to_string),
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    }
  }

  /// Plays `track` with five lines ten seconds apart and a pause, at the second one.
  fn playing(track: Track) -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(UserData::default());
    app.player.current = Some(track);
    app.lyrics.token = app.player.token;
    let token = app.lyrics.token;
    let text = "[00:10.00]line one\n[00:20.00]line two\n[00:30.00]line three\n[00:35.00]\n\
                [00:40.00]line four\n[00:50.00]line five";
    app.update(Message::Ui(UiMessage::Reply(
      ReplyTag::Lyrics { token },
      Ok(json!({ "success": true, "lyrics": text, "source": "LRCLIB" })),
    )));
    app.playback.position = Duration::from_secs(22);
    app
  }

  fn share(app: &mut App, message: ShareMessage) -> Vec<Effect> {
    app.update(Message::Share(message))
  }

  fn window(app: &App) -> &ShareWindow {
    match &app.ui.modal {
      Some(Modal::ShareCard(window)) => window,
      other => panic!("no share window: {other:?}"),
    }
  }

  fn lines(app: &App) -> Vec<String> {
    match &window(app).card.kind {
      Kind::Track { lines, .. } => lines.clone(),
      Kind::Recap { .. } => panic!("a track card"),
    }
  }

  fn image() -> CardImage {
    CardImage(Arc::new(RgbaImage::new(2, 2)))
  }

  fn render_of(effects: &[Effect]) -> (u64, Output) {
    effects
      .iter()
      .find_map(|effect| match effect {
        Effect::RenderCard(token, output, _) => Some((*token, output.clone())),
        _ => None,
      })
      .expect("a drawing is asked")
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

  #[test]
  fn the_window_starts_on_the_current_line_and_the_next() {
    let mut app = playing(track("a", None));
    let effects = share(&mut app, ShareMessage::Open);
    assert_eq!(lines(&app), ["line two", "line three"]);
    assert_eq!(window(&app).offered.len(), 5, "the pause is not offered");
    assert!(effects.contains(&Effect::FocusOverlay));
    assert!(
      matches!(&window(&app).card.kind, Kind::Track { source: Some(source), .. } if source == "Lyrics: LRCLIB")
    );
  }

  #[test]
  fn lines_are_picked_and_may_all_be_left_out() {
    let mut app = playing(track("a", None));
    share(&mut app, ShareMessage::Open);
    share(&mut app, ShareMessage::Pick(3));
    assert_eq!(lines(&app), ["line two", "line three", "line four"]);
    share(&mut app, ShareMessage::NoLyrics(true));
    assert!(lines(&app).is_empty());
    assert!(matches!(
      &window(&app).card.kind,
      Kind::Track { source: None, .. }
    ));
    share(&mut app, ShareMessage::NoLyrics(false));
    assert_eq!(lines(&app).len(), 3);
    share(&mut app, ShareMessage::NoLyrics(true));
    share(&mut app, ShareMessage::Pick(0));
    assert!(!window(&app).no_lyrics, "picking a line shows them again");
    assert_eq!(lines(&app), ["line one"]);
    share(&mut app, ShareMessage::Pick(99));
    assert_eq!(lines(&app), ["line one"], "no such line");
  }

  #[test]
  fn another_track_gives_a_card_without_lyrics_and_asks_for_nothing() {
    let mut app = playing(track("a", None));
    let effects = app.update(Message::Ui(UiMessage::Track(
      Box::new(track("b", None)),
      TrackCommand::ShareImage,
    )));
    assert!(window(&app).offered.is_empty() && lines(&app).is_empty());
    assert_eq!(effects, [Effect::FocusOverlay]);
    let current = app.player.current.clone().expect("a track");
    app.update(Message::Ui(UiMessage::Track(
      Box::new(current),
      TrackCommand::ShareImage,
    )));
    assert_eq!(
      lines(&app).len(),
      2,
      "the menu of the playing track has its lyrics"
    );
  }

  #[test]
  fn the_card_keeps_its_track_when_the_next_one_starts() {
    let mut app = playing(track("a", None));
    share(&mut app, ShareMessage::Open);
    let before = window(&app).card.clone();
    app.player.current = Some(track("b", None));
    app.player.token += 1;
    app.lyrics.token = app.player.token;
    app.lyrics.lyrics = None;
    assert_eq!(window(&app).card, before);
    share(&mut app, ShareMessage::Pick(4));
    assert_eq!(lines(&app), ["line five"]);
    assert!(
      matches!(&window(&app).card.kind, Kind::Track { title, .. } if title == "Made-up title a")
    );
  }

  #[test]
  fn nothing_opens_without_a_track() {
    let mut app = playing(track("a", None));
    app.player.current = None;
    let effects = share(&mut app, ShareMessage::Open);
    assert!(!effects.contains(&Effect::FocusOverlay));
    assert_eq!(app.ui.modal, None);
  }

  #[test]
  fn one_image_at_a_time_to_the_clipboard() {
    let mut app = playing(track("a", None));
    share(&mut app, ShareMessage::Open);
    let (token, output) = render_of(&share(&mut app, ShareMessage::Copy));
    assert_eq!(output, Output::Copy);
    assert!(app.ui.share_busy);
    assert!(share(&mut app, ShareMessage::Copy).is_empty());
    assert!(share(&mut app, ShareMessage::Save).is_empty());
    let effects = share(&mut app, ShareMessage::Rendered(token, output, Ok(image())));
    assert_eq!(effects, [Effect::CopyCard(image())]);
    let effects = share(&mut app, ShareMessage::Copied(Ok(())));
    assert_eq!(toasts(&effects), ["Image copied to clipboard!"]);
    assert!(!app.ui.share_busy);
    render_of(&share(&mut app, ShareMessage::Copy));
  }

  #[test]
  fn saving_proposes_artist_and_title() {
    let mut app = playing(track("a", None));
    share(&mut app, ShareMessage::Open);
    let (token, output) = render_of(&share(&mut app, ShareMessage::Save));
    let effects = share(&mut app, ShareMessage::Rendered(token, output, Ok(image())));
    let name = "Artist a - Made-up title a.png".to_string();
    assert_eq!(effects, [Effect::SaveCard(image(), name)]);
    let effects = share(&mut app, ShareMessage::Saved(Ok(false)));
    assert!(effects.is_empty() && !app.ui.share_busy, "cancelled dialog");
    share(&mut app, ShareMessage::Save);
    let effects = share(&mut app, ShareMessage::Saved(Ok(true)));
    assert_eq!(toasts(&effects), ["Image saved"]);
    share(&mut app, ShareMessage::Save);
    let effects = share(&mut app, ShareMessage::Saved(Err("disk full".to_string())));
    assert_eq!(toasts(&effects), ["Could not save the image"]);
  }

  #[test]
  fn an_answer_after_closing_opens_nothing() {
    let mut app = playing(track("a", None));
    share(&mut app, ShareMessage::Open);
    let (token, output) = render_of(&share(&mut app, ShareMessage::Save));
    app.update(Message::Ui(UiMessage::ModalClose));
    let effects = share(&mut app, ShareMessage::Rendered(token, output, Ok(image())));
    assert!(effects.is_empty(), "no dialog: {effects:?}");
    assert!(!app.ui.share_busy && app.ui.modal.is_none());

    // Reopened in between: the dialog of the old card does not show over the new one.
    share(&mut app, ShareMessage::Open);
    let (token, output) = render_of(&share(&mut app, ShareMessage::Save));
    app.update(Message::Ui(UiMessage::ModalClose));
    share(&mut app, ShareMessage::Open);
    assert!(share(&mut app, ShareMessage::Rendered(token, output, Ok(image()))).is_empty());

    let (token, output) = render_of(&share(&mut app, ShareMessage::Copy));
    app.update(Message::Ui(UiMessage::ModalClose));
    let late = Err(CardError::Timeout);
    let effects = share(&mut app, ShareMessage::Rendered(token, output, late));
    assert_eq!(
      toasts(&effects),
      ["Could not create the image: it took too long"]
    );
    assert_eq!(effects.len(), 1);
    assert!(!app.ui.share_busy && app.ui.modal.is_none());
    let effects = share(&mut app, ShareMessage::Copied(Err(ClipboardError::Busy)));
    assert_eq!(
      toasts(&effects),
      ["Could not copy the image: the clipboard is busy"]
    );
  }

  #[test]
  fn the_buttons_wait_for_the_cover() {
    let url = "https://i.ytimg.com/vi/a/hqdefault.jpg";
    let mut app = playing(track("a", Some(url)));
    let small = Decoded {
      width: 2,
      height: 2,
      rgba: [30, 30, 200, 255].repeat(4),
    };
    app.images.insert(ImageKey::new(url, SIZE_CARD), small);
    share(&mut app, ShareMessage::Open);
    let key = ImageKey::new(url, 720);
    assert_eq!(app.wanted_images().first(), Some(&key));
    assert!(window(&app).cover_pending);
    assert!(window(&app).card.cover.is_some(), "the small one meanwhile");
    assert!(share(&mut app, ShareMessage::Copy).is_empty());
    let decoded = Decoded {
      width: 4,
      height: 4,
      rgba: [200, 30, 30, 255].repeat(16),
    };
    let without = window(&app).card.colors;
    app.update(Message::ImageLoaded(key.clone(), Ok(Arc::new(decoded))));
    assert!(window(&app).cover_sharp && !window(&app).cover_pending);
    assert_ne!(window(&app).card.colors, without);
    assert!(!app.wanted_images().contains(&key));
    render_of(&share(&mut app, ShareMessage::Copy));

    let mut app = playing(track("b", Some(url)));
    share(&mut app, ShareMessage::Open);
    app.update(Message::ImageLoaded(key, Err("offline".to_string())));
    assert!(window(&app).card.cover.is_none() && !window(&app).cover_pending);
    render_of(&share(&mut app, ShareMessage::Copy));
    share(&mut app, ShareMessage::Copied(Ok(())));
    share(&mut app, ShareMessage::Open);
    render_of(&share(&mut app, ShareMessage::Copy));
  }

  #[test]
  fn the_recap_shows_five_tracks_of_the_shown_period() {
    let mut app = playing(track("a", None));
    let now = app.clock.month().expect("clock between 2000 and 2100");
    for id in 0..7 {
      let heard = track(&id.to_string(), None);
      for _ in 0..=id {
        app.months.record_play(&heard, "ytmusic", 60.0, now);
      }
    }
    app.refresh_listening();
    share(&mut app, ShareMessage::OpenRecap);
    let Kind::Recap {
      period,
      plays,
      minutes,
      tracks,
      artists,
      ..
    } = &window(&app).card.kind
    else {
      panic!("a recap card");
    };
    let dates = Period::ThisMonth.dates(now, &app.i18n).expect("a month");
    assert_eq!((period.as_str(), plays.as_str()), (dates.as_str(), "28"));
    assert_eq!(minutes, "28");
    assert_eq!((tracks.len(), artists.len()), (5, 5));
    assert_eq!(tracks[0].0, "Made-up title 6");
    assert_eq!(artists[0].1, "7 plays");
    let (token, output) = render_of(&share(&mut app, ShareMessage::Save));
    let effects = share(&mut app, ShareMessage::Rendered(token, output, Ok(image())));
    assert_eq!(
      effects,
      [Effect::SaveCard(image(), format!("Riff - {dates}.png"))]
    );
  }

  #[test]
  fn the_estimated_minutes_of_all_time_say_so_under_the_number() {
    let mut app = playing(track("a", None));
    app.ui.listening.period = Period::AllTime;
    app.ui.listening.minutes = 446;
    share(&mut app, ShareMessage::OpenRecap);
    let Kind::Recap {
      labels,
      period,
      minutes,
      ..
    } = &window(&app).card.kind
    else {
      panic!("a recap card");
    };
    assert_eq!((minutes.as_str(), period.as_str()), ("446", "All time"));
    assert_eq!(labels.minutes, "Minutes (estimated)");
  }
}
