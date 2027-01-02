//! Card to share: what it shows, the choice of lyric lines, its colours, its text fitting and its image.
//! The view is `screens/share_card.rs`, the same for the preview and for the final image.

pub mod output;
pub mod window;

use crate::lyrics::model::Lyrics;
use crate::lyrics::rtl::is_rtl_text;
use crate::screens::right_panel::{ellipsize, text_width};
use crate::theme::{contrast, cover, fonts, scheme};
use crate::visuals::blur::{self, BlurKey, BlurRequest};
use iced::advanced::renderer::{Headless, Style};
use iced::advanced::widget::Tree;
use iced::advanced::{Layout, layout, mouse};
use iced::widget::image::Handle;
use iced::{Color, Element, Font, Pixels, Rectangle, Size, Theme};
use image::RgbaImage;
use material_colors::color::Rgb;
use std::ops::Range;
use std::time::Duration;

/// Size of the card in points; the image is [`SCALE`] times larger, 1600 x 900, whatever the window.
pub const WIDTH: f32 = 800.0;
pub const HEIGHT: f32 = 450.0;
pub const SCALE: f32 = 2.0;
/// A drawing that takes longer is given up.
pub const TIMEOUT: Duration = Duration::from_secs(10);

pub const MAX_LINES: usize = 4;
pub const RECAP_ROWS: usize = 5;
/// Characters of a lyric line kept before the ellipsis.
const MAX_LINE_CHARS: usize = 120;
const MAX_NAME_CHARS: usize = 200;
const MAX_LISTED_LINES: usize = 1000;

/// Cover of a track card: 560 pixels in the image, the size covers are decoded at.
pub const COVER: f32 = 280.0;
pub const MARGIN: f32 = 48.0;
pub const GUTTER: f32 = 40.0;
/// Text column right of the cover.
pub const COLUMN: f32 = WIDTH - 2.0 * MARGIN - COVER - GUTTER;
pub const LYRICS_HEIGHT: f32 = 252.0;
pub const LEADING: f32 = 1.25;
/// Space between two lyric lines, as a share of their size.
pub const LINE_GAP: f32 = 0.45;
const LYRIC_SIZES: [f32; 11] = [
  44.0, 38.0, 33.0, 29.0, 26.0, 23.0, 20.0, 17.0, 15.0, 13.0, 11.0,
];
/// Largest size for one, two, three and four lines.
const LYRIC_LARGEST: [f32; MAX_LINES] = [44.0, 38.0, 33.0, 29.0];
const TITLE_SIZES: [f32; 6] = [48.0, 42.0, 36.0, 31.0, 27.0, 24.0];

pub const RECAP_MARGIN: f32 = 44.0;
pub const RECAP_COVER: f32 = 112.0;
pub const RECAP_GAP: f32 = 24.0;
/// Width beside the cover of a recap.
pub const RECAP_HEAD: f32 = WIDTH - 2.0 * RECAP_MARGIN - RECAP_COVER - RECAP_GAP;
pub const TRACKS_WIDTH: f32 = 420.0;
pub const RANK_WIDTH: f32 = 26.0;
pub const COLUMNS_GAP: f32 = 32.0;
pub const ARTISTS_WIDTH: f32 = WIDTH - 2.0 * RECAP_MARGIN - TRACKS_WIDTH - COLUMNS_GAP;
pub const FIGURES_GAP: f32 = 40.0;
const FIGURE_SIZES: [f32; 5] = [48.0, 42.0, 36.0, 30.0, 24.0];

/// Translated headings of a recap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecapLabels {
  pub heading: String,
  pub minutes: String,
  pub plays: String,
  pub tracks: String,
  pub artists: String,
  /// Shown when nothing was heard.
  pub empty: String,
}

/// What a card shows, already translated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
  Track {
    title: String,
    artist: String,
    lines: Vec<String>,
    /// "Lyrics: LRCLIB".
    source: Option<String>,
  },
  Recap {
    labels: RecapLabels,
    period: String,
    minutes: String,
    plays: String,
    /// Title and artist.
    tracks: Vec<(String, String)>,
    /// Name and listens.
    artists: Vec<(String, String)>,
  },
}

/// One lyric line, broken into the rows that get drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
  pub rows: Vec<String>,
  pub rtl: bool,
}

/// Text of a card at its sizes, measured once: what is measured is what gets drawn, one row at a time.
#[derive(Debug, Clone, PartialEq)]
pub enum Fitted {
  Track {
    lines: Vec<Line>,
    size: f32,
    title: Vec<String>,
    title_size: f32,
    artist: Vec<String>,
    artist_size: f32,
    source: Option<String>,
  },
  Recap {
    heading: String,
    figure_size: f32,
    tracks: Vec<(String, String)>,
    artists: Vec<(String, String)>,
  },
}

/// Everything a card shows: no borrow of the app, so that it can be drawn on another thread.
#[derive(Debug, Clone, PartialEq)]
pub struct CardData {
  pub kind: Kind,
  /// A large one: [`COVER`] times [`SCALE`] pixels or more.
  pub cover: Option<Handle>,
  /// The cover, blurred and darkened, behind everything.
  pub backdrop: Option<Handle>,
  pub colors: Colors,
  pub fitted: Fitted,
}

impl CardData {
  /// Bounds the texts, takes the colours from the cover and fits the text.
  #[must_use]
  pub fn new(kind: Kind, cover: Option<Handle>) -> Self {
    let kind = bounded_kind(kind);
    let fitted = fit(&kind);
    let colors = Colors::from_cover(cover.as_ref());
    Self {
      kind,
      backdrop: cover.as_ref().and_then(|cover| backdrop(cover, &colors)),
      cover,
      colors,
      fitted,
    }
  }

  /// Other lyric lines on the same card.
  pub fn set_lines(&mut self, new_lines: Vec<String>, new_source: Option<String>) {
    let mut kind = self.kind.clone();
    if let Kind::Track { lines, source, .. } = &mut kind {
      (*lines, *source) = (new_lines, new_source);
    }
    self.kind = bounded_kind(kind);
    self.fitted = fit(&self.kind);
  }

  /// Name proposed to save the image.
  #[must_use]
  pub fn file_name(&self) -> String {
    match &self.kind {
      Kind::Track { title, artist, .. } => output::file_name(artist, title),
      Kind::Recap { period, .. } => output::file_name("Riff", period),
    }
  }

  /// The same card with the cover that arrived after it was made.
  pub fn set_cover(&mut self, cover: Handle) {
    self.colors = Colors::from_cover(Some(&cover));
    self.backdrop = backdrop(&cover, &self.colors);
    self.cover = Some(cover);
  }
}

/// One line of text, without control characters, cut at `max` characters.
#[must_use]
pub fn clean(text: &str, max: usize) -> String {
  let mut out = String::new();
  let mut count = 0;
  let words = text
    .split(|c: char| c.is_whitespace() || c.is_control())
    .filter(|word| !word.is_empty());
  'words: for word in words {
    let separator = (!out.is_empty()).then_some(' ');
    // Bidirectional overrides would reorder the rest of the card.
    let kept = word
      .chars()
      .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'));
    for c in separator.into_iter().chain(kept) {
      if count == max {
        out.truncate(out.trim_end().len());
        out.push('…');
        break 'words;
      }
      out.push(c);
      count += 1;
    }
  }
  out
}

fn bounded_kind(kind: Kind) -> Kind {
  let name = |text: &str| clean(text, MAX_NAME_CHARS);
  let pairs = |rows: Vec<(String, String)>| {
    rows
      .into_iter()
      .take(RECAP_ROWS)
      .map(|(first, second)| (name(&first), name(&second)))
      .collect()
  };
  match kind {
    Kind::Track {
      title,
      artist,
      lines,
      source,
    } => {
      let title = name(&title);
      Kind::Track {
        title: if title.is_empty() {
          "Untitled".to_string()
        } else {
          title
        },
        artist: name(&artist),
        lines: lines
          .iter()
          .map(|line| clean(line, MAX_LINE_CHARS))
          .filter(|line| !line.is_empty())
          .take(MAX_LINES)
          .collect(),
        source: source.map(|source| name(&source)),
      }
    }
    Kind::Recap {
      labels,
      period,
      minutes,
      plays,
      tracks,
      artists,
    } => Kind::Recap {
      labels,
      period: name(&period),
      minutes: name(&minutes),
      plays: name(&plays),
      tracks: pairs(tracks),
      artists: pairs(artists),
    },
  }
}

/// Selectable lines of `lyrics` (no pause, no empty line) and the index of the one at `position`: during a pause,
/// the next one.
#[must_use]
pub fn lyric_lines(lyrics: &Lyrics, position: f64) -> (Vec<String>, usize) {
  let active = lyrics.active_line(position).unwrap_or(0);
  let mut lines = Vec::new();
  let mut before = 0;
  for (index, line) in lyrics.lines.iter().enumerate() {
    let text = clean(&line.text, MAX_LINE_CHARS);
    if line.is_gap || text.is_empty() {
      continue;
    }
    if lines.len() == MAX_LISTED_LINES {
      break;
    }
    before += usize::from(index < active);
    lines.push(text);
  }
  let current = before.min(lines.len().saturating_sub(1));
  (lines, current)
}

/// The current line and the next one.
#[must_use]
pub fn first_choice(current: usize, len: usize) -> Range<usize> {
  let start = current.min(len.saturating_sub(1));
  start..(start + 2).min(len)
}

/// Chosen lines, a run of the listed ones, after a click on line `index`: a neighbour joins them, an end leaves,
/// anywhere else starts again.
#[must_use]
pub fn pick_line(chosen: Range<usize>, index: usize) -> Range<usize> {
  let (start, end) = (chosen.start, chosen.end);
  let room = !chosen.is_empty() && chosen.len() < MAX_LINES;
  if !chosen.is_empty() && index == start {
    start + 1..end
  } else if !chosen.is_empty() && index + 1 == end {
    start..index
  } else if room && index + 1 == start {
    index..end
  } else if room && index == end {
    start..index + 1
  } else {
    index..index + 1
  }
}

/// Size at which a text is measured, once for all: its width follows its size.
const MEASURE: f32 = 32.0;
/// Characters of a word measured whole. Longer, the sum of its characters will do: a glyph the fonts have to be
/// searched for, as an emoji, costs too much to be measured again in every row.
const WHOLE_WORD: usize = 18;

fn char_width(c: char, size: f32, font: Font) -> f32 {
  text_width(c.encode_utf8(&mut [0; 4]), MEASURE, font) * size / MEASURE
}

fn word_width(word: &str, size: f32, font: Font) -> f32 {
  if word.chars().count() <= WHOLE_WORD {
    text_width(word, MEASURE, font) * size / MEASURE
  } else {
    word.chars().map(|c| char_width(c, size, font)).sum()
  }
}

/// Greedy wrap into rows of at most `width`. A word wider than a row is cut.
pub(crate) fn wrap(text: &str, size: f32, font: Font, width: f32) -> Vec<String> {
  // A space alone may measure nothing.
  let space = word_width("n n", size, font) - 2.0 * word_width("n", size, font);
  let mut rows = Vec::new();
  let (mut row, mut used) = (String::new(), 0.0);
  for word in text.split(' ').filter(|word| !word.is_empty()) {
    let wide = word_width(word, size, font);
    if !row.is_empty() {
      if used + space + wide <= width {
        row.push(' ');
        row.push_str(word);
        used += space + wide;
        continue;
      }
      rows.push(std::mem::take(&mut row));
    }
    if wide <= width {
      row.push_str(word);
      used = wide;
      continue;
    }
    used = 0.0;
    for c in word.chars() {
      let wide = char_width(c, size, font);
      if !row.is_empty() && used + wide > width {
        rows.push(std::mem::take(&mut row));
        used = 0.0;
      }
      row.push(c);
      used += wide;
    }
  }
  if !row.is_empty() {
    rows.push(row);
  }
  rows
}

/// `wrap`, the last of `max` rows ending with an ellipsis if there is more text.
fn clamp(text: &str, size: f32, font: Font, width: f32, max: usize) -> Vec<String> {
  let mut rows = wrap(text, size, font, width);
  if rows.len() > max {
    rows.truncate(max);
    if let Some(last) = rows.last_mut() {
      let mut used: f32 = last.chars().map(|c| char_width(c, size, font)).sum();
      let room = width - char_width('…', size, font);
      while used > room
        && let Some(c) = last.pop()
      {
        used -= char_width(c, size, font);
      }
      last.truncate(last.trim_end().len());
      last.push('…');
    }
  }
  rows
}

/// Whether no short word has to be cut at this size. Long runs, as in Japanese, may break anywhere.
fn words_fit(text: &str, size: f32, font: Font, width: f32) -> bool {
  text
    .split(' ')
    .filter(|word| word.chars().count() <= WHOLE_WORD)
    .all(|word| word_width(word, size, font) <= width)
}

/// Height of `rows` rows of lyrics shared by `lines` lines.
#[must_use]
pub fn lyrics_height(rows: usize, lines: usize, size: f32) -> f32 {
  rows as f32 * size * LEADING + lines.saturating_sub(1) as f32 * size * LINE_GAP
}

/// The largest size at which the lines fit their box, without long wraps while the text can still shrink.
fn fit_lyrics(lines: &[String]) -> (Vec<Line>, f32) {
  let largest = LYRIC_LARGEST[lines.len().clamp(1, MAX_LINES) - 1];
  let broken = |size: f32, max: usize| -> Vec<Line> {
    lines
      .iter()
      .map(|line| Line {
        rows: clamp(line, size, fonts::BOLD, COLUMN, max),
        rtl: is_rtl_text(line),
      })
      .collect()
  };
  let height = |fitted: &[Line], size: f32| {
    let rows = fitted.iter().map(|line| line.rows.len()).sum();
    lyrics_height(rows, fitted.len(), size)
  };
  for size in LYRIC_SIZES.into_iter().filter(|&size| size <= largest) {
    if !lines
      .iter()
      .all(|line| words_fit(line, size, fonts::BOLD, COLUMN))
    {
      continue;
    }
    let fitted = broken(size, usize::MAX);
    let choppy = size > 23.0 && fitted.iter().any(|line| line.rows.len() > 3);
    if !choppy && height(&fitted, size) <= LYRICS_HEIGHT {
      return (fitted, size);
    }
  }
  // Only the widest glyphs get here: the rows are limited instead.
  let size = LYRIC_SIZES[LYRIC_SIZES.len() - 1];
  let room = (LYRICS_HEIGHT / (size * LEADING)) as usize;
  let max = (room / lines.len().max(1)).saturating_sub(1).max(1);
  (broken(size, max), size)
}

/// A large title, on three rows at most.
fn fit_title(title: &str) -> (Vec<String>, f32) {
  let smallest = TITLE_SIZES[TITLE_SIZES.len() - 1];
  let size = TITLE_SIZES
    .into_iter()
    .find(|&size| {
      words_fit(title, size, fonts::BOLD, COLUMN)
        && wrap(title, size, fonts::BOLD, COLUMN).len() <= 3
    })
    .unwrap_or(smallest);
  (clamp(title, size, fonts::BOLD, COLUMN, 3), size)
}

fn fit(kind: &Kind) -> Fitted {
  match kind {
    Kind::Track {
      title,
      artist,
      lines,
      source,
    } => {
      let (fitted, size) = fit_lyrics(lines);
      let (title, title_size, artist_size, artist_rows) = if fitted.is_empty() {
        let (rows, size) = fit_title(title);
        (rows, size, 22.0, 2)
      } else {
        (clamp(title, 20.0, fonts::BOLD, COLUMN, 1), 20.0, 16.0, 1)
      };
      Fitted::Track {
        lines: fitted,
        size,
        title,
        title_size,
        artist: clamp(artist, artist_size, fonts::MEDIUM, COLUMN, artist_rows),
        artist_size,
        source: source
          .as_ref()
          .map(|source| ellipsize(source, 12.0, fonts::MEDIUM, COVER + GUTTER)),
      }
    }
    Kind::Recap {
      labels,
      period,
      minutes,
      plays,
      tracks,
      artists,
    } => {
      let width = |value: &str, label: &str, size: f32| {
        text_width(value, size, fonts::BOLD).max(text_width(label, 14.0, fonts::MEDIUM))
      };
      let figure_size = FIGURE_SIZES
        .into_iter()
        .find(|&size| {
          width(minutes, &labels.minutes, size) + FIGURES_GAP + width(plays, &labels.plays, size)
            <= RECAP_HEAD
        })
        .unwrap_or(FIGURE_SIZES[FIGURE_SIZES.len() - 1]);
      let heading = format!("{} · {period}", labels.heading).to_uppercase();
      let track = TRACKS_WIDTH - RANK_WIDTH;
      Fitted::Recap {
        heading: ellipsize(&heading, 14.0, fonts::BOLD, RECAP_HEAD),
        figure_size,
        tracks: tracks
          .iter()
          .map(|(title, artist)| {
            (
              ellipsize(title, 15.0, fonts::SEMIBOLD, track),
              ellipsize(artist, 12.0, fonts::UI, track),
            )
          })
          .collect(),
        artists: artists
          .iter()
          .map(|(name, plays)| {
            (
              ellipsize(name, 15.0, fonts::SEMIBOLD, ARTISTS_WIDTH),
              ellipsize(plays, 12.0, fonts::UI, ARTISTS_WIDTH),
            )
          })
          .collect(),
      }
    }
  }
}

/// Colours of a card: a soft dark gradient drawn from the cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
  /// Top left, middle and bottom right of the background.
  pub stops: [Color; 3],
  pub text: Color,
  pub soft: Color,
  pub accent: Color,
  /// Stands for a missing cover.
  pub panel: Color,
}

/// What `extract_color` answers for an image without any colour.
const NO_COLOR: Rgb = Rgb::new(0x42, 0x85, 0xf4);

fn mix(a: Rgb, b: Rgb, share: f32) -> Rgb {
  let channel = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share).round() as u8;
  Rgb::new(
    channel(a.red, b.red),
    channel(a.green, b.green),
    channel(a.blue, b.blue),
  )
}

fn color(rgb: Rgb) -> Color {
  Color::from_rgb8(rgb.red, rgb.green, rgb.blue)
}

impl Colors {
  fn from_cover(cover: Option<&Handle>) -> Self {
    let source = match cover {
      Some(Handle::Rgba { width, pixels, .. }) => cover::source_from_rgba(pixels, *width),
      _ => scheme::DEFAULT_SOURCE,
    };
    Self::from_source(source)
  }

  /// Dark scheme of `source`; the background is darkened until every text colour is readable on it.
  #[must_use]
  pub fn from_source(source: Rgb) -> Self {
    let black = Rgb::new(0, 0, 0);
    let (mut stops, text, soft, accent) = if source == NO_COLOR {
      (
        [
          Rgb::new(0x4a, 0x4a, 0x4e),
          Rgb::new(0x2a, 0x2a, 0x2d),
          Rgb::new(0x14, 0x14, 0x16),
        ],
        Rgb::new(0xf4, 0xf4, 0xf5),
        Rgb::new(0xc9, 0xc9, 0xcd),
        Rgb::new(0xe4, 0xe4, 0xe8),
      )
    } else {
      let s = scheme::from_source(source, true);
      (
        [
          s.primary_container,
          mix(s.primary_container, s.surface, 0.6),
          mix(s.surface, s.tertiary_container, 0.3),
        ],
        mix(s.on_surface, Rgb::new(0xff, 0xff, 0xff), 0.5),
        s.on_surface_variant,
        s.primary,
      )
    };
    for stop in &mut stops {
      while [text, soft, accent]
        .iter()
        .any(|&ink| contrast::ratio(ink, *stop) < contrast::REQUIRED_RATIO)
        && *stop != black
      {
        *stop = mix(*stop, black, 0.1);
      }
    }
    Self {
      stops: stops.map(color),
      text: color(text),
      soft: color(soft),
      accent: color(accent),
      panel: color(mix(stops[0], text, 0.1)),
    }
  }
}

/// Radius of the blur behind the card, for a width of [`blur::TARGET_WIDTH`]: only the colours of the cover are left.
const BACKDROP_BLUR: u32 = 14;
const BACKDROP_SATURATE: u32 = 125;

fn to_linear(channel: f32) -> f32 {
  if channel <= 0.04045 {
    channel / 12.92
  } else {
    ((channel + 0.055) / 1.055).powf(2.4)
  }
}

fn from_linear(channel: f32) -> f32 {
  if channel <= 0.003_130_8 {
    channel * 12.92
  } else {
    1.055 * channel.powf(1.0 / 2.4) - 0.055
  }
}

/// Relative luminance of a linear colour.
fn luminance([r, g, b]: [f32; 3]) -> f32 {
  0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The cover behind the card: its own colours where it has them, the light ones lowered as far as the text needs.
fn backdrop(cover: &Handle, colors: &Colors) -> Option<Handle> {
  let Handle::Rgba {
    width,
    height,
    pixels,
    ..
  } = cover
  else {
    return None;
  };
  let request = BlurRequest {
    sigma_tenths: BACKDROP_BLUR * 10,
    aspect_tenths: (WIDTH / HEIGHT * 10.0).round() as u32,
    zoom_percent: 110,
    saturate_percent: BACKDROP_SATURATE,
    window_width: blur::TARGET_WIDTH,
  };
  let mut blurred = blur::compute(*width, *height, pixels, &BlurKey::new("", &request))?;
  let darkest_ink = [colors.text, colors.soft, colors.accent]
    .map(|ink| luminance([ink.r, ink.g, ink.b].map(to_linear)))
    .into_iter()
    .fold(1.0, f32::min);
  // A little under the limit: the channels are rounded.
  let most = ((darkest_ink + 0.05) / contrast::REQUIRED_RATIO as f32 - 0.05) * 0.96;
  for pixel in blurred.rgba.as_chunks_mut::<4>().0 {
    let [r, g, b, _] = *pixel;
    let linear = [r, g, b].map(|channel| to_linear(f32::from(channel) / 255.0));
    let light = luminance(linear);
    if light <= 0.0 {
      continue;
    }
    // Never above `most`, and almost unchanged far below it.
    let share = most * (1.0 - (-light / most).exp()) / light;
    for (channel, value) in pixel.iter_mut().zip(linear) {
      *channel = (from_linear(value * share) * 255.0).round() as u8;
    }
  }
  Some(Handle::from_rgba(
    blurred.width,
    blurred.height,
    blurred.rgba,
  ))
}

/// Why no image came out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CardError {
  #[error("no usable graphics device")]
  NoRenderer,
  #[error("drawing took too long")]
  Timeout,
  #[error("drawing failed: {0}")]
  Failed(String),
}

impl CardError {
  /// Translation key of the message shown to the user.
  #[must_use]
  pub const fn message(&self) -> &'static str {
    match self {
      Self::NoRenderer => "Could not create the image: no usable graphics device",
      Self::Timeout => "Could not create the image: it took too long",
      Self::Failed(_) => "Could not create the image",
    }
  }
}

/// Draws the card off screen, by a renderer made for this image alone. Slow: run it off the UI thread.
///
/// # Errors
/// No graphics device, or the cover cannot be drawn.
pub fn render(data: CardData) -> Result<RgbaImage, CardError> {
  let runtime = tokio::runtime::Builder::new_current_thread()
    .build()
    .map_err(|err| CardError::Failed(err.to_string()))?;
  let mut renderer = runtime
    .block_on(<iced::Renderer as Headless>::new(
      fonts::UI,
      Pixels(16.0),
      None,
    ))
    .ok_or(CardError::NoRenderer)?;
  // Uploaded before drawing: a large image would otherwise only show from the second frame.
  let _held = [&data.cover, &data.backdrop]
    .into_iter()
    .flatten()
    .map(|handle| iced::advanced::image::Renderer::load_image(&renderer, handle))
    .collect::<Result<Vec<_>, _>>()
    .map_err(|err| CardError::Failed(err.to_string()))?;
  let size = Size::new(WIDTH, HEIGHT);
  let mut card: Element<'_, ()> = crate::screens::share_card::card(&data, 1.0);
  let mut tree = Tree::new(&card);
  let node =
    card
      .as_widget_mut()
      .layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, size));
  card.as_widget().draw(
    &tree,
    &mut renderer,
    &Theme::Dark,
    &Style {
      text_color: data.colors.text,
    },
    Layout::new(&node),
    mouse::Cursor::Unavailable,
    &Rectangle::with_size(size),
  );
  let (width, height) = ((WIDTH * SCALE) as u32, (HEIGHT * SCALE) as u32);
  // Through the trait: the renderer of the app alone, without the software one of the tests, has its own `screenshot`.
  let pixels = Headless::screenshot(&mut renderer, Size::new(width, height), SCALE, Color::BLACK);
  RgbaImage::from_raw(width, height, pixels)
    .ok_or_else(|| CardError::Failed("incomplete image".to_string()))
}

/// Runs `job` on a blocking thread and gives up after `limit`.
async fn bounded<T: Send + 'static>(
  limit: Duration,
  job: impl FnOnce() -> Result<T, CardError> + Send + 'static,
) -> Result<T, CardError> {
  match tokio::time::timeout(limit, tokio::task::spawn_blocking(job)).await {
    Ok(Ok(done)) => done,
    Ok(Err(err)) => Err(CardError::Failed(err.to_string())),
    Err(_) => Err(CardError::Timeout),
  }
}

/// [`render`] on a blocking thread, within [`TIMEOUT`].
///
/// # Errors
/// As [`render`], or the time is up.
pub async fn render_within(data: CardData) -> Result<RgbaImage, CardError> {
  bounded(TIMEOUT, move || render(data)).await
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::lyrics::model::Lyrics;
  use crate::screens::right_panel::text_width;
  use crate::theme::{contrast, fonts};
  use iced::widget::image::Handle;
  use material_colors::color::Rgb;

  fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Handle {
    let pixels = [rgb[0], rgb[1], rgb[2], 255].repeat((width * height) as usize);
    Handle::from_rgba(width, height, pixels)
  }

  fn track(title: &str, lines: &[&str]) -> Kind {
    Kind::Track {
      title: title.to_string(),
      artist: "Some Artist".to_string(),
      lines: lines.iter().map(|line| (*line).to_string()).collect(),
      source: (!lines.is_empty()).then(|| "Lyrics: LRCLIB".to_string()),
    }
  }

  fn recap(rows: usize) -> Kind {
    let row = |index: usize| (format!("Title {index}"), format!("Artist {index}"));
    Kind::Recap {
      labels: RecapLabels {
        heading: "Your listening".to_string(),
        minutes: "Minutes".to_string(),
        plays: "Plays".to_string(),
        tracks: "Top tracks".to_string(),
        artists: "Top artists".to_string(),
        empty: "Nothing yet.".to_string(),
      },
      period: "This month".to_string(),
      minutes: "1,234".to_string(),
      plays: "87".to_string(),
      tracks: (0..rows).map(row).collect(),
      artists: (0..rows).map(row).collect(),
    }
  }

  #[test]
  fn the_first_choice_is_the_current_line_and_the_next() {
    assert_eq!(first_choice(3, 10), 3..5);
    assert_eq!(first_choice(9, 10), 9..10);
    assert_eq!(first_choice(40, 10), 9..10);
    assert_eq!(first_choice(0, 1), 0..1);
    assert_eq!(first_choice(0, 0), 0..0);
  }

  #[test]
  fn a_neighbour_joins_an_end_leaves_and_elsewhere_starts_again() {
    assert_eq!(pick_line(3..5, 5), 3..6);
    assert_eq!(pick_line(3..5, 2), 2..5);
    assert_eq!(pick_line(3..5, 3), 4..5);
    assert_eq!(pick_line(3..5, 4), 3..4);
    assert_eq!(pick_line(3..5, 8), 8..9);
    assert_eq!(pick_line(2..5, 3), 3..4);
    assert_eq!(pick_line(3..4, 3), 4..4);
    assert_eq!(pick_line(4..4, 7), 7..8);
    assert_eq!(pick_line(0..0, 0), 0..1);
  }

  #[test]
  fn four_lines_at_most() {
    assert_eq!(pick_line(2..6, 6), 6..7);
    assert_eq!(pick_line(2..6, 1), 1..2);
    assert_eq!(pick_line(2..5, 5), 2..6);
  }

  #[test]
  fn gaps_and_empty_lines_are_not_offered() {
    let lyrics = Lyrics::parse(
      "[00:01.00]one\n[00:02.00]\n[00:03.00]♪\n[00:20.00]two\n[00:21.00]three",
      false,
    );
    let (lines, current) = lyric_lines(&lyrics, 2.5);
    assert_eq!(lines, ["one", "two", "three"]);
    assert_eq!(current, 1, "during a pause, the line that comes next");
    assert_eq!(lyric_lines(&lyrics, 0.0).1, 0);
    assert_eq!(lyric_lines(&lyrics, 500.0).1, 2);
    assert_eq!(lyric_lines(&Lyrics::default(), 3.0), (Vec::new(), 0));
    let plain = Lyrics::parse("alpha\nbeta", false);
    assert_eq!(lyric_lines(&plain, 90.0).1, 0);
  }

  /// The lyrics stay inside their box, row by row, whatever the script and the length.
  fn assert_fits(data: &CardData) {
    let Fitted::Track {
      lines,
      size,
      title,
      title_size,
      artist,
      artist_size,
      ..
    } = &data.fitted
    else {
      panic!("a track card");
    };
    let rows: usize = lines.iter().map(|line| line.rows.len()).sum();
    if rows > 0 {
      let height = lyrics_height(rows, lines.len(), *size);
      assert!(height <= LYRICS_HEIGHT, "{height} at {size}");
    }
    for row in lines.iter().flat_map(|line| &line.rows) {
      assert!(text_width(row, *size, fonts::BOLD) <= COLUMN, "{row}");
    }
    for row in title {
      assert!(text_width(row, *title_size, fonts::BOLD) <= COLUMN, "{row}");
    }
    for row in artist {
      assert!(
        text_width(row, *artist_size, fonts::MEDIUM) <= COLUMN,
        "{row}"
      );
    }
  }

  #[test]
  fn hostile_lyrics_are_cut_and_fit() {
    fonts::load_for_tests();
    for unit in ["a", "W", "word ", "漢", "مرحبا ", "😀", "a\u{2028}b "] {
      let huge = unit.repeat(5000);
      let data = CardData::new(track("Title", &[&huge, &huge, &huge, &huge]), None);
      let Kind::Track { lines, .. } = &data.kind else {
        panic!("a track card");
      };
      for line in lines {
        assert!(line.chars().count() <= 121, "{unit}");
        assert!(line.ends_with('…'), "{unit}");
        assert!(!line.contains(char::is_control) && !line.contains('\u{2028}'));
      }
      assert_fits(&data);
    }
  }

  #[test]
  fn four_lines_at_most_are_kept_and_the_size_follows_the_text() {
    fonts::load_for_tests();
    let size = |lines: &[&str]| match CardData::new(track("t", lines), None).fitted {
      Fitted::Track { size, .. } => size,
      Fitted::Recap { .. } => panic!("a track card"),
    };
    let data = CardData::new(track("t", &["1", "2", "3", "4", "5", "6"]), None);
    assert!(matches!(&data.kind, Kind::Track { lines, .. } if lines.len() == 4));
    assert!(size(&["Short"]) > size(&["Short", "Short", "Short", "Short"]));
    let long = "A made-up line that is long enough to need several rows of text";
    assert!(size(&["Short"]) > size(&[long, long, long, long]));
  }

  #[test]
  fn empty_and_long_titles_fit() {
    fonts::load_for_tests();
    let long = "A very long title that goes on and on ".repeat(40);
    for title in [
      "",
      "   ",
      long.as_str(),
      "今日はいい天気ですね",
      "مرحبا، الجو جميل",
    ] {
      assert_fits(&CardData::new(track(title, &[]), None));
      assert_fits(&CardData::new(track(title, &["one line"]), None));
    }
    let data = CardData::new(track("", &[]), None);
    assert!(matches!(&data.kind, Kind::Track { title, .. } if title == "Untitled"));
  }

  #[test]
  fn right_to_left_lines_are_marked() {
    fonts::load_for_tests();
    let lines = ["مرحبا، الجو جميل اليوم", "First made-up line"];
    let data = CardData::new(track("t", &lines), None);
    let Fitted::Track { lines, .. } = &data.fitted else {
      panic!("a track card");
    };
    assert!(lines[0].rtl && !lines[1].rtl);
  }

  #[test]
  fn a_recap_keeps_five_rows_and_may_be_empty() {
    fonts::load_for_tests();
    for (rows, kept) in [(0, 0), (2, 2), (12, 5)] {
      let data = CardData::new(recap(rows), None);
      let Fitted::Recap {
        tracks, artists, ..
      } = &data.fitted
      else {
        panic!("a recap card");
      };
      assert_eq!((tracks.len(), artists.len()), (kept, kept));
    }
  }

  #[test]
  fn text_stays_readable_on_any_cover() {
    for source in [
      0x000000, 0xffffff, 0x808080, 0xff0000, 0x00ff00, 0x0000ff, 0xffff00, 0x00ffff, 0x4285f4,
    ] {
      let rgb = |value: u32| Rgb::new((value >> 16) as u8, (value >> 8) as u8, value as u8);
      let colors = Colors::from_source(rgb(source));
      let back = |color: iced::Color| {
        let [r, g, b, _] = color.into_rgba8();
        Rgb::new(r, g, b)
      };
      for stop in colors.stops {
        for text in [colors.text, colors.soft, colors.accent] {
          let ratio = contrast::ratio(back(text), back(stop));
          assert!(ratio >= contrast::REQUIRED_RATIO, "{source:06x}: {ratio}");
        }
      }
    }
  }

  /// Every colour of the cover is behind the card, where the cover has it, and none is too light for the text.
  #[test]
  fn the_background_shows_the_colours_of_the_cover() {
    let halves = |left: [u8; 3], right: [u8; 3]| {
      let row: Vec<u8> = (0..64)
        .flat_map(|x| {
          let [r, g, b] = if x < 32 { left } else { right };
          [r, g, b, 255]
        })
        .collect();
      Handle::from_rgba(64, 64, row.repeat(64))
    };
    for (left, right) in [
      ([220, 30, 30], [30, 60, 220]),
      ([255, 255, 255], [250, 240, 60]),
    ] {
      let data = CardData::new(track("t", &[]), Some(halves(left, right)));
      let Some(Handle::Rgba { width, pixels, .. }) = &data.backdrop else {
        panic!("a background");
      };
      let inks = [data.colors.text, data.colors.soft, data.colors.accent].map(|ink| {
        let [r, g, b, _] = ink.into_rgba8();
        Rgb::new(r, g, b)
      });
      for pixel in pixels.as_chunks::<4>().0 {
        let back = Rgb::new(pixel[0], pixel[1], pixel[2]);
        for ink in inks {
          let ratio = contrast::ratio(ink, back);
          assert!(ratio >= contrast::REQUIRED_RATIO, "{pixel:?}: {ratio}");
        }
      }
      let end = *width as usize - 1;
      let (first, last) = (&pixels[..4], &pixels[end * 4..][..4]);
      let yellow = left == [255, 255, 255];
      assert!(if yellow {
        first[2].abs_diff(first[0]) < 12 && last[2] + 30 < last[0]
      } else {
        first[0] > 2 * first[2] && last[2] > 2 * last[0]
      });
      assert!(
        first[0] > 70,
        "not black where the cover is light: {first:?}"
      );
    }
  }

  #[test]
  fn a_grey_cover_gives_a_grey_card() {
    let colors = CardData::new(track("t", &[]), Some(solid(64, 64, [90, 90, 90]))).colors;
    for stop in colors.stops {
      let [r, g, b, _] = stop.into_rgba8();
      assert!(r.abs_diff(g) <= 6 && g.abs_diff(b) <= 8, "{r} {g} {b}");
    }
  }

  /// Pixels of `image` in the logical rectangle that satisfy `wanted`.
  fn count(
    image: &image::RgbaImage,
    (x, y, width, height): (u32, u32, u32, u32),
    wanted: impl Fn([u8; 4]) -> bool,
  ) -> usize {
    let scale = SCALE as u32;
    let mut found = 0;
    for py in y * scale..(y + height) * scale {
      for px in x * scale..(x + width) * scale {
        found += usize::from(wanted(image.get_pixel(px, py).0));
      }
    }
    found
  }

  fn bright([r, g, b, _]: [u8; 4]) -> bool {
    r > 190 && g > 190 && b > 190
  }

  const COVER_AREA: (u32, u32, u32, u32) = (90, 130, 190, 190);
  const TEXT_AREA: (u32, u32, u32, u32) = (368, 60, 384, 330);

  /// The cover is on the first image, even above the 2 MiB the renderer uploads at once.
  #[test]
  fn an_image_is_1600_by_900_opaque_with_the_cover_and_the_text() {
    fonts::load_for_tests();
    let red = |[r, g, b, _]: [u8; 4]| r > 200 && g < 40 && b < 40;
    let area = (COVER_AREA.2 * COVER_AREA.3 * 4) as usize;
    for side in [560, 900] {
      let lines = ["First made-up line", "A second one, a little longer"];
      let kind = track("A made-up title", &lines);
      let data = CardData::new(kind, Some(solid(side, side, [255, 0, 0])));
      let image = render(data).expect("image");
      assert_eq!(image.dimensions(), (1600, 900));
      assert!(image.pixels().all(|pixel| pixel.0[3] == 255));
      assert_eq!(count(&image, COVER_AREA, red), area, "side {side}");
      assert!(count(&image, TEXT_AREA, bright) > 2000, "side {side}");
      assert_eq!(count(&image, TEXT_AREA, red), 0);
    }
  }

  /// iced leaves a single right-aligned row of a right-to-left script off by the unused width.
  #[test]
  fn a_right_to_left_row_ends_at_the_edge_of_its_column() {
    fonts::load_for_tests();
    let kind = track("A made-up title", &["مرحبا، الجو جميل اليوم"]);
    let image = render(CardData::new(kind, None)).expect("image");
    let edge = (WIDTH - MARGIN) as u32;
    assert_eq!(count(&image, (edge + 1, 0, 47, 380), bright), 0);
    assert!(count(&image, (edge - 60, 0, 60, 300), bright) > 100);
  }

  #[test]
  fn two_cards_in_a_row_without_cover_and_a_recap() {
    fonts::load_for_tests();
    let first = render(CardData::new(track("A made-up title", &[]), None)).expect("image");
    let second = render(CardData::new(recap(5), None)).expect("image");
    for image in [&first, &second] {
      assert_eq!(image.dimensions(), (1600, 900));
      assert!(image.pixels().all(|pixel| pixel.0[3] == 255));
      assert!(count(image, (0, 0, 800, 450), bright) > 1000);
    }
    assert_ne!(first.as_raw(), second.as_raw());
    render(CardData::new(recap(0), None)).expect("empty recap");
  }

  #[tokio::test]
  async fn a_drawing_that_takes_too_long_or_panics_is_an_error() {
    let late = bounded(std::time::Duration::from_millis(20), || {
      std::thread::sleep(std::time::Duration::from_millis(300));
      Ok(())
    });
    assert_eq!(late.await, Err(CardError::Timeout));
    let broken = bounded(TIMEOUT, || -> Result<(), CardError> {
      panic!("device lost")
    });
    assert!(matches!(broken.await, Err(CardError::Failed(_))));
  }
}
