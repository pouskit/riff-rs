//! Lyrics state: loaded track, displayed surface, scrolling, editor and manual sync.

use super::layout::{self, LineBox};
use super::model::{Lyrics, WordState};
use super::scroll::ScrollAnimation;
use super::tvk::LineTransition;
use crate::theme::{fonts, tokens};
use crate::ui::SidePanel;
use crate::user_data::Track;
use crate::visuals::settings::WordStyle;
use iced::Font;
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, Paragraph as _};
use iced::font::Weight;
use iced::widget::text_editor;
use iced::{Pixels, Size};
use std::collections::HashMap;
use std::ops::Range;

/// Id of the lyrics `scrollable`.
pub const SCROLL_ID: &str = "lyrics-scroll";
/// `.lyric-line` : 18 px par `--font-scale` 1,1875, interligne 1,45, marges 8 et 12.
pub const PANEL_FONT: f32 = 21.375;
/// `.tv-karaoke-content .lyric-line`: `clamp(1.8rem, 3.2vw, 2.8rem)`, in screen pixels (the `vw` is that of the CSS page).
#[must_use]
pub fn tvk_font(window_width: f32) -> f32 {
  (window_width / tokens::ZOOM * 0.032).clamp(28.8, 44.8) * tokens::ZOOM
}
pub const LINE_HEIGHT: f32 = 1.45;
/// `.tv-karaoke-content .lyric-line`: `line-height: 1.5` (`styles.css:6554-6560`), more precise than `1.45` of `styles.css:8348`.
pub const TVK_LINE_HEIGHT: f32 = 1.5;
pub const LINE_PADDING_Y: f32 = 8.0;
pub const LINE_PADDING_X: f32 = 12.0;
/// `.lyrics-container` : `gap: 16px`.
pub const LINE_SPACING: f32 = 16.0;
/// Parentheses of the gradient mode: `0.66em`.
pub const GRADIENT_PAREN_SCALE: f32 = 0.66;
pub const WORD_GAP: f32 = 6.0;
pub const PAREN_SCALE: f32 = 0.72;
const GAP_HEIGHT: f32 = 38.0;
const TVK_GAP_HEIGHT: f32 = 62.0;
const TRANSLATION_HEIGHT: f32 = 24.0;
/// Line naming the source, under the last line.
pub const SOURCE_HEIGHT: f32 = 32.0;
/// `updateLyricsPadding`: top and bottom margin, as a share of the area.
const PADDING_SHARE: f32 = 0.42;

/// Lyrics font: weight 600 of `.lyric-line` (`styles.css:2546`), which has no `font-family` and therefore inherits from
/// `--font-family` (`styles.css:76`): here the interface font, so the lyrics follow the `Interface font` setting.
#[must_use]
pub fn lyric_font(bold: bool) -> Font {
  Font {
    weight: if bold { Weight::Bold } else { Weight::Semibold },
    ..fonts::UI
  }
}

/// Layout of a line.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LineLayout {
  /// Word rows: index ranges within the words of the line.
  pub rows: Vec<Range<usize>>,
  pub words: Vec<LineWord>,
  pub rtl: bool,
}

/// A displayed word.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LineWord {
  pub text: String,
  pub paren: bool,
}

/// Splits a line into words: text of the timed words, otherwise the words of the text. Port of the `inParen` marking.
#[must_use]
pub fn line_words(line: &super::model::Line) -> Vec<LineWord> {
  let tokens: Vec<&str> = if line.words.is_empty() {
    line.text.split_whitespace().collect()
  } else {
    line.words.iter().map(|word| word.text.as_str()).collect()
  };
  let mut in_paren = false;
  tokens
    .into_iter()
    .map(|token| {
      if token.starts_with(['(', '[']) {
        in_paren = true;
      }
      let word = LineWord {
        text: token.to_string(),
        paren: in_paren,
      };
      if token.ends_with([')', ']']) {
        in_paren = false;
      }
      word
    })
    .collect()
}

/// Text measurement, replaced in tests by a width per character.
#[expect(
  clippy::disallowed_methods,
  reason = "outside `view`: only caller is `LyricsLayout::compute` (state.rs:151), called by `relayout` (lyrics/update.rs:294) on message, with a per-word width cache in `compute_with`"
)]
fn measure_text(content: &str, size: f32, face: Font, width: f32) -> Size {
  let paragraph = Paragraph::with_text(text::Text {
    content,
    bounds: Size::new(width, f32::INFINITY),
    size: Pixels(size),
    line_height: text::LineHeight::Relative(LINE_HEIGHT),
    font: face,
    align_x: text::Alignment::Default,
    align_y: iced::alignment::Vertical::Top,
    shaping: text::Shaping::Advanced,
    wrapping: text::Wrapping::Word,
  });
  paragraph.min_bounds()
}

/// Parameters of a layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutParams {
  pub width: f32,
  pub viewport: f32,
  pub font: f32,
  pub face: Font,
  /// Space between two lines: `gap` of `.lyrics-container`, or `--tvk-gap` in full screen.
  pub spacing: f32,
  pub style: WordStyle,
  pub word_mode: bool,
  pub tvk: bool,
  /// Screen pixels per CSS pixel of the fixed margins: Riff's zoom in the panel, 1 in full screen.
  pub scale: f32,
}

/// Result of a layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LyricsLayout {
  pub params: Option<LayoutParams>,
  pub lines: Vec<LineLayout>,
  pub boxes: Vec<LineBox>,
  pub content_height: f32,
}

impl LyricsLayout {
  /// Computes the layout. A width per already measured text avoids measuring the same word again.
  #[must_use]
  pub fn compute(lyrics: &Lyrics, params: LayoutParams, translations: Option<&[String]>) -> Self {
    Self::compute_with(
      lyrics,
      params,
      translations,
      &mut |content, size, face, width| measure_text(content, size, face, width),
    )
  }

  fn compute_with(
    lyrics: &Lyrics,
    params: LayoutParams,
    translations: Option<&[String]>,
    measure: &mut dyn FnMut(&str, f32, Font, f32) -> Size,
  ) -> Self {
    let mut widths: HashMap<(String, bool), f32> = HashMap::new();
    let row_height = params.font
      * if params.tvk {
        TVK_LINE_HEIGHT
      } else {
        LINE_HEIGHT
      };
    let mut lines = Vec::with_capacity(lyrics.lines.len());
    let mut heights = Vec::with_capacity(lyrics.lines.len());
    let gradient = params.word_mode && params.style == WordStyle::Gradient;
    for (index, line) in lyrics.lines.iter().enumerate() {
      if line.is_gap {
        lines.push(LineLayout::default());
        heights.push(if params.tvk {
          TVK_GAP_HEIGHT * params.scale
        } else {
          GAP_HEIGHT * params.scale
        });
        continue;
      }
      let rtl = super::rtl::is_rtl_text(&line.text);
      let words = line_words(line);
      let (rows, body) = if gradient {
        let split = super::model::split_parens(&line.text);
        let height = if split.paren.is_empty() {
          measure(&split.main, params.font, params.face, params.width).height
        } else {
          // Smaller parentheses, after the text: `margin-left: 0.28em`.
          let main = measure(&split.main, params.font, params.face, f32::INFINITY).width;
          let paren = measure(
            &split.paren,
            params.font * GRADIENT_PAREN_SCALE,
            params.face,
            f32::INFINITY,
          )
          .width;
          ((main + params.font * 0.28 + paren) / params.width)
            .ceil()
            .max(1.0)
            * row_height
        };
        (Vec::new(), height.max(row_height))
      } else {
        let word_widths: Vec<f32> = words
          .iter()
          .map(|word| {
            *widths
              .entry((word.text.clone(), word.paren))
              .or_insert_with(|| {
                let size = if word.paren {
                  params.font * PAREN_SCALE
                } else {
                  params.font
                };
                measure(&word.text, size, params.face, f32::INFINITY).width
              })
          })
          .collect();
        let rows = layout::wrap_words(&word_widths, params.width, WORD_GAP * params.scale);
        let height = rows.len().max(1) as f32 * row_height;
        (rows, height)
      };
      let translation = translations
        .and_then(|items| items.get(index))
        .filter(|text| !text.is_empty())
        .map_or(0.0, |_| TRANSLATION_HEIGHT * params.scale);
      heights.push(body + LINE_PADDING_Y * 2.0 * params.scale + translation);
      lines.push(LineLayout { rows, words, rtl });
    }
    let padding = (params.viewport * PADDING_SHARE).round();
    let boxes = layout::stack_lines(&heights, padding, params.spacing);
    let source_height = lyrics
      .source
      .as_ref()
      .map_or(0.0, |_| SOURCE_HEIGHT * params.scale);
    let content_height = boxes.last().map_or(padding * 2.0, |line| {
      line.top + line.height + source_height + padding
    });
    Self {
      params: Some(params),
      lines,
      boxes,
      content_height,
    }
  }
}

/// Line being manually synced (`syncState.lines`).
#[derive(Debug, Clone, PartialEq)]
pub struct SyncLine {
  pub text: String,
  pub is_gap: bool,
  pub time: Option<f64>,
}

/// `#sync-mode-overlay`.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncState {
  pub track: Track,
  pub lines: Vec<SyncLine>,
  pub current: usize,
}

impl SyncState {
  /// `handleSyncLineClick`: records the time, then looks for the next line without time.
  pub fn mark(&mut self, index: usize, time: f64) {
    let Some(line) = self.lines.get_mut(index) else {
      return;
    };
    line.time = Some(time);
    self.current = self
      .lines
      .iter()
      .enumerate()
      .skip(index + 1)
      .find(|(_, line)| line.time.is_none())
      .map_or(self.lines.len(), |(next, _)| next);
  }

  /// `restartSync`.
  pub fn restart(&mut self) {
    self.lines.iter_mut().for_each(|line| line.time = None);
    self.current = 0;
  }

  /// Number of timed lines.
  #[must_use]
  pub fn synced(&self) -> usize {
    self.lines.iter().filter(|line| line.time.is_some()).count()
  }

  /// `saveSyncAndExit`: a `[m:ss.xx]text` line, or the text alone.
  #[must_use]
  pub fn to_lrc(&self) -> String {
    self
      .lines
      .iter()
      .map(|line| match line.time {
        Some(time) => {
          let minutes = (time / 60.0).floor();
          format!(
            "[{}:{:05.2}]{}",
            minutes as u64,
            time - minutes * 60.0,
            line.text
          )
        }
        None => line.text.clone(),
      })
      .collect::<Vec<_>>()
      .join("\n")
  }
}

/// Editor content: `text_editor::Content` is not cloneable.
#[derive(Debug)]
pub struct EditorContent(pub text_editor::Content);

impl Clone for EditorContent {
  fn clone(&self) -> Self {
    Self(text_editor::Content::with_text(&self.0.text()))
  }
}

/// Lyrics and the surfaces that show them.
#[derive(Debug, Clone)]
pub struct LyricsState {
  pub lyrics: Option<Lyrics>,
  pub loading: bool,
  /// The current track when the request was sent: a late response is ignored.
  pub token: u64,
  /// The column opened over the page of a narrow window: not saved, forgotten when the window widens. The docked
  /// column is `NativeSettings::side_panel`.
  pub side_over: SidePanel,
  /// `state.lyricsMode === 'word'`.
  pub word_mode: bool,
  pub tvk_open: bool,
  /// Customization panel of the full-screen view (`#tvk-panel`).
  pub tvk_panel: bool,
  /// Pointer on the top hover zone / on the panel / dropdown menu of the panel open.
  pub tvk_zone_hover: bool,
  pub tvk_panel_hover: bool,
  pub tvk_dropdown: bool,
  /// Generation of the pending close delay: an older delayed message is stale.
  pub tvk_panel_generation: u64,
  /// `.tv-karaoke.tv-idle`: 3 s without mouse movement, view buttons hidden (`app.js:6540-6552`).
  pub tvk_idle: bool,
  /// Last mouse movement in the full-screen view.
  pub tvk_active: Option<std::time::Instant>,
  /// Entry, exit and clock of the orbs of the full-screen view.
  pub tvk_motion: crate::motion::TvkMotion,
  /// Transitions d'ouverture et de fermeture de `#tvk-panel`.
  pub panel_motion: crate::motion::TvkPanelMotion,
  pub mini_open: bool,
  pub layout: LyricsLayout,
  pub active: Option<usize>,
  pub offset: f32,
  pub viewport: f32,
  /// Height announced by the `scrollable` of the displayed surface. Without it, an estimate.
  pub reported_viewport: Option<f32>,
  pub animation: Option<ScrollAnimation>,
  /// Active line change in progress in the full-screen view.
  pub transition: Option<LineTransition>,
  pub last_set_offset: f32,
  /// Position smoothed between two engine events.
  pub position: f64,
  pub clock_base: f64,
  pub clock_at: Option<std::time::Instant>,
  pub translation_enabled: bool,
  pub translate_on: bool,
  /// The translation on its way was asked by a click: its failure is said.
  pub translate_asked: bool,
  pub translations: Option<Vec<String>>,
  pub editor: Option<EditorContent>,
  pub sync: Option<SyncState>,
}

impl Default for LyricsState {
  fn default() -> Self {
    Self {
      lyrics: None,
      loading: false,
      token: 0,
      side_over: SidePanel::Closed,
      word_mode: true,
      tvk_open: false,
      tvk_panel: false,
      tvk_zone_hover: false,
      tvk_panel_hover: false,
      tvk_dropdown: false,
      tvk_panel_generation: 0,
      tvk_idle: false,
      tvk_active: None,
      tvk_motion: crate::motion::TvkMotion::default(),
      panel_motion: crate::motion::TvkPanelMotion::default(),
      mini_open: false,
      layout: LyricsLayout::default(),
      active: None,
      offset: 0.0,
      viewport: 300.0,
      reported_viewport: None,
      animation: None,
      transition: None,
      last_set_offset: 0.0,
      position: 0.0,
      clock_base: 0.0,
      clock_at: None,
      translation_enabled: false,
      translate_on: false,
      translate_asked: false,
      translations: None,
      editor: None,
      sync: None,
    }
  }
}

impl LyricsState {
  /// The lyrics have times.
  #[must_use]
  pub fn is_synced(&self) -> bool {
    self.lyrics.as_ref().is_some_and(Lyrics::is_synced)
  }

  /// The active line is a gap: its bars follow the analyzer.
  #[must_use]
  pub fn active_gap(&self) -> bool {
    match (self.lyrics.as_ref(), self.active) {
      (Some(lyrics), Some(active)) => lyrics.lines.get(active).is_some_and(|line| line.is_gap),
      _ => false,
    }
  }

  /// Word states of a line, for the `words` mode. Other lines have neither an active word nor their own color.
  #[must_use]
  pub fn word_states(&self, index: usize) -> Vec<WordState> {
    match self.lyrics.as_ref() {
      Some(lyrics) if self.active == Some(index) => lyrics.word_states(index, self.position),
      _ => Vec::new(),
    }
  }
}

/// Per-character gradient measurement points.
const SAMPLES: usize = 16;

/// `riff_lyrics_gradient_tightness`: share of the line covered by the gradient front, and position of each character.
#[must_use]
pub fn gradient_runs(text: &str, fill: f32, tightness: u32) -> Vec<(String, f32)> {
  let chars: Vec<char> = text.chars().collect();
  let count = chars.len();
  if count == 0 {
    return Vec::new();
  }
  let front = tightness as f32 / 100.0;
  // `calc(k * (100% + fw) - fw)` et `calc(k * (100% + fw))`.
  let start = fill * (1.0 + front) - front;
  let end = fill * (1.0 + front);
  // Filled share of a character: average of the gradient over its width, since text can only be colored character by character.
  let amount = |rank: usize| -> f32 {
    let at = |x: f32| {
      if x <= start {
        1.0
      } else if x >= end {
        0.0
      } else {
        (end - x) / (end - start)
      }
    };
    let total: f32 = (0..SAMPLES)
      .map(|sample| at((rank as f32 + (sample as f32 + 0.5) / SAMPLES as f32) / count as f32))
      .sum();
    (total / SAMPLES as f32 * SAMPLES as f32).round() / SAMPLES as f32
  };
  let mut runs: Vec<(String, f32)> = Vec::new();
  for (rank, ch) in chars.iter().enumerate() {
    let value = amount(rank);
    match runs.last_mut() {
      Some((run, last)) if (*last - value).abs() < f32::EPSILON => run.push(*ch),
      _ => runs.push((ch.to_string(), value)),
    }
  }
  runs
}

#[cfg(test)]
mod tests {
  use super::*;

  fn params(style: WordStyle, word_mode: bool) -> LayoutParams {
    LayoutParams {
      width: 100.0,
      viewport: 200.0,
      font: 10.0,
      face: lyric_font(false),
      spacing: LINE_SPACING,
      style,
      word_mode,
      tvk: false,
      scale: 1.0,
    }
  }

  /// A character as wide as the font, line wrap by width.
  fn fake_measure(content: &str, size: f32, _face: Font, width: f32) -> Size {
    let chars = content.chars().count() as f32 * size;
    if width.is_finite() {
      let rows = (chars / width).ceil().max(1.0);
      Size::new(chars.min(width), rows * 14.0)
    } else {
      Size::new(chars, 14.0)
    }
  }

  fn layout(raw: &str, style: WordStyle, word_mode: bool) -> LyricsLayout {
    LyricsLayout::compute_with(
      &Lyrics::parse(raw, false),
      params(style, word_mode),
      None,
      &mut fake_measure,
    )
  }

  #[test]
  fn words_wrap_in_rows_and_the_line_grows() {
    let result = layout("[00:01.00]aaaa bbbb cccc", WordStyle::Words, true);
    assert_eq!(result.lines[0].rows, vec![0..2, 2..3]);
    assert_eq!(result.boxes[0].height, 2.0 * 14.5 + 16.0);
    assert_eq!(result.boxes[0].top, 84.0);
  }

  #[test]
  fn the_gradient_mode_measures_the_whole_line() {
    let result = layout("[00:01.00]aaaa bbbb cccc", WordStyle::Gradient, true);
    assert!(result.lines[0].rows.is_empty());
    assert_eq!(result.boxes[0].height, 2.0 * 14.0 + 16.0);
  }

  #[test]
  fn the_line_mode_uses_words_even_with_the_gradient_style() {
    let result = layout("[00:01.00]aaaa", WordStyle::Gradient, false);
    assert_eq!(result.lines[0].rows, vec![0..1]);
  }

  #[test]
  fn rtl_lines_are_marked_and_gaps_have_their_own_height() {
    let result = layout(
      "[00:00.00]مرحبا\n[00:01.00]hello\n[00:02.00]♪",
      WordStyle::Words,
      true,
    );
    assert!(result.lines[0].rtl && !result.lines[1].rtl);
    assert_eq!(result.boxes[2].height, GAP_HEIGHT);
  }

  #[test]
  fn a_translation_adds_its_height() {
    let lyrics = Lyrics::parse("[00:01.00]aaaa", false);
    let plain = LyricsLayout::compute_with(
      &lyrics,
      params(WordStyle::Words, true),
      None,
      &mut fake_measure,
    );
    let translated = LyricsLayout::compute_with(
      &lyrics,
      params(WordStyle::Words, true),
      Some(&["bonjour".to_string()]),
      &mut fake_measure,
    );
    assert_eq!(
      translated.boxes[0].height,
      plain.boxes[0].height + TRANSLATION_HEIGHT
    );
  }

  #[test]
  fn the_source_line_adds_its_height_below_the_last_line() {
    let mut lyrics = Lyrics::parse("[00:01.00]aaaa", false);
    let params = params(WordStyle::Words, true);
    let without = LyricsLayout::compute_with(&lyrics, params, None, &mut fake_measure);
    lyrics.source = Some("LRCLIB".to_string());
    let with = LyricsLayout::compute_with(&lyrics, params, None, &mut fake_measure);
    assert_eq!(with.boxes, without.boxes);
    assert_eq!(with.content_height, without.content_height + SOURCE_HEIGHT);
  }

  #[test]
  fn the_content_has_a_padding_on_both_ends() {
    let result = layout("[00:01.00]aaaa", WordStyle::Words, true);
    assert_eq!(result.content_height, 84.0 + result.boxes[0].height + 84.0);
  }

  #[test]
  fn the_full_screen_font_follows_the_width_of_the_window() {
    assert!((tvk_font(500.0) - 28.8 * tokens::ZOOM).abs() < 1e-3);
    assert!((tvk_font(1280.0) - 40.96).abs() < 1e-3);
    assert!((tvk_font(3000.0) - 44.8 * tokens::ZOOM).abs() < 1e-3);
  }

  #[test]
  fn small_parentheses_do_not_add_a_row_when_they_fit() {
    // "aaaa" 40 px, margin 2.8 px, "(bb)" 26.4 px small: 69.2 px in an area of 100.
    let result = layout("[00:01.00]aaaa (bb)", WordStyle::Gradient, true);
    assert_eq!(result.boxes[0].height, 14.5 + 16.0);
    // 70 + 2.8 + 26.4 px exceed 80 px: two rows.
    let lyrics = Lyrics::parse("[00:01.00]aaaaaaa (bb)", false);
    let narrow = LayoutParams {
      width: 80.0,
      ..params(WordStyle::Gradient, true)
    };
    let wrapped = LyricsLayout::compute_with(&lyrics, narrow, None, &mut fake_measure);
    assert_eq!(wrapped.boxes[0].height, 2.0 * 14.5 + 16.0);
  }

  #[test]
  fn the_lyric_font_is_the_interface_font() {
    assert_eq!(lyric_font(false).family, fonts::UI.family);
    assert_eq!(lyric_font(true).weight, Weight::Bold);
  }

  #[test]
  fn a_real_measure_gives_a_positive_width() {
    assert!(measure_text("hello", 20.0, lyric_font(false), f32::INFINITY).width > 0.0);
  }

  #[test]
  fn parentheses_are_marked_until_they_close() {
    let lyrics = Lyrics::parse("[00:01.00]one (two three) four", false);
    let parens: Vec<bool> = line_words(&lyrics.lines[0])
      .iter()
      .map(|word| word.paren)
      .collect();
    assert_eq!(parens, vec![false, true, true, false]);
  }

  fn sync_state() -> SyncState {
    let line = |text: &str| SyncLine {
      text: text.into(),
      is_gap: false,
      time: None,
    };
    SyncState {
      track: Track::default(),
      lines: vec![line("a"), line("b"), line("c")],
      current: 0,
    }
  }

  #[test]
  fn marking_a_line_moves_to_the_next_without_time() {
    let mut sync = sync_state();
    sync.mark(0, 1.0);
    assert_eq!(sync.current, 1);
    sync.lines[2].time = Some(9.0);
    sync.mark(1, 2.0);
    assert_eq!(sync.current, 3, "no more lines after");
    assert_eq!(sync.synced(), 3);
    sync.mark(99, 2.0);
    assert_eq!(sync.synced(), 3);
  }

  #[test]
  fn restarting_clears_every_time() {
    let mut sync = sync_state();
    sync.mark(0, 1.0);
    sync.restart();
    assert_eq!((sync.synced(), sync.current), (0, 0));
  }

  #[test]
  fn the_lrc_is_written_like_riff() {
    let mut sync = sync_state();
    sync.mark(0, 5.5);
    sync.mark(1, 65.123);
    assert_eq!(sync.to_lrc(), "[0:05.50]a\n[1:05.12]b\nc");
  }

  #[test]
  fn the_gradient_fills_from_the_start_of_the_text() {
    assert_eq!(gradient_runs("", 0.5, 2), Vec::new());
    assert_eq!(
      gradient_runs("abcd", 0.0, 2),
      vec![("abcd".to_string(), 0.0)]
    );
    assert_eq!(
      gradient_runs("abcd", 1.0, 2),
      vec![("abcd".to_string(), 1.0)]
    );
    let middle = gradient_runs("abcd", 0.5, 2);
    assert_eq!(
      middle.first().map(|run| (run.0.as_str(), run.1)),
      Some(("ab", 1.0))
    );
    assert_eq!(middle.last().map(|run| run.1), Some(0.0));
  }

  #[test]
  fn a_wider_front_softens_more_characters() {
    let soft = |runs: Vec<(String, f32)>| {
      runs
        .iter()
        .filter(|run| run.1 > 0.0 && run.1 < 1.0)
        .map(|run| run.0.chars().count())
        .sum::<usize>()
    };
    let text = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz";
    assert!(soft(gradient_runs(text, 0.5, 40)) > soft(gradient_runs(text, 0.5, 2)));
  }

  #[test]
  fn the_filled_part_grows_with_the_fill() {
    let filled = |fill: f32| {
      gradient_runs("abcdefghij", fill, 2)
        .iter()
        .map(|run| run.0.chars().count() as f32 * run.1)
        .sum::<f32>()
    };
    let mut previous = -1.0;
    for step in 0..=20 {
      let value = filled(step as f32 / 20.0);
      assert!(value >= previous, "{value} {previous}");
      previous = value;
    }
    assert!((filled(1.0) - 10.0).abs() < 1e-3);
  }
}
