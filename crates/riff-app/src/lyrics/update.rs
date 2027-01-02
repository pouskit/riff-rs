//! Lyrics messages and animation frame. Port of `loadSyncedLyrics`, `updateSyncedLyricsHighlight`,
//! `openCustomLyricsEditor`, `openSyncMode`, and the decision whether to start `startVisualizers`.

use super::model::Lyrics;
use super::scroll::{Easing, ScrollAnimation};
use super::state::{
  EditorContent, LINE_PADDING_X, LINE_SPACING, LayoutParams, LyricsLayout, PANEL_FONT, SyncLine,
  SyncState, lyric_font, tvk_font,
};
use super::tvk::{self, TvkMessage};
use crate::app::{App, Effect};
use crate::jam::protocol::Op;
use crate::theme::tokens;
use crate::ui::{Modal, ReplyTag, SidePanel};
use crate::user_data::is_youtube_id;
use crate::visuals::viz::{self, FREQ_BINS};
use crate::widgets::ticker;
use crate::widgets::toast::ToastKind;
use iced::widget::text_editor;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// Frames closer together than this share of the period are ignored: two windows keep the step of one.
pub const MIN_TICK: f32 = 0.84;
/// `body.perf` : `timestamp - lastFrameTime < 33` saute l'image.
pub const PERF_TICK: Duration = Duration::from_millis(33);
/// Maximum gap of the smoothed position from the last engine event.
const MAX_INTERPOLATION: f64 = 1.0;

static GAP_LINE: LazyLock<Regex> = LazyLock::new(|| {
  Regex::new(r"(?i)^\[?\s*(?:instrumental|music|intro|outro|solo)\s*\]?$").expect("motif valide")
});

/// Lyrics messages.
#[derive(Debug, Clone)]
pub enum LyricsMessage {
  ToggleMode,
  ToggleTranslate,
  Scrolled { offset: f32, viewport: f32 },
  LineClicked(usize),
  OpenEditor,
  EditorAction(text_editor::Action),
  EditorSave,
  EditorClose,
  OpenSync,
  SyncLine(usize),
  SyncRestart,
  SyncSave,
  SyncClose,
  OpenTvk,
  CloseTvk,
  Tvk(TvkMessage),
  ToggleMini,
  MiniOnTop,
  MiniClosed,
  MiniMoved(iced::Point),
  MiniResized(iced::Size),
  MiniDrag,
}

impl App {
  /// Requests the lyrics of the current track.
  /// Forgets the lyrics shown, without asking for others.
  pub(crate) fn drop_lyrics(&mut self) {
    let token = self.player.token;
    let state = &mut self.lyrics;
    // The next answer is not there yet: the one before still tells.
    if !state.loading && state.token != 0 {
      state.had_lines = state.has_lines();
    }
    state.lyrics = None;
    state.layout = LyricsLayout::default();
    state.active = None;
    state.transition = None;
    state.animation = None;
    state.offset = 0.0;
    state.position = 0.0;
    state.clock_at = None;
    state.clock_base = 0.0;
    state.translations = None;
    state.translate_on = false;
    state.loading = false;
    state.token = token;
  }

  /// Requests the lyrics of the current track.
  pub(crate) fn load_lyrics(&mut self) -> Vec<Effect> {
    self.drop_lyrics();
    let token = self.player.token;
    let state = &mut self.lyrics;
    state.loading = true;
    let Some(track) = self.player.current.as_ref() else {
      state.loading = false;
      return Vec::new();
    };
    let mut query = vec![
      ("title".to_string(), track.title.clone().unwrap_or_default()),
      (
        "artist".to_string(),
        track.artist.clone().unwrap_or_default(),
      ),
      (
        "online".to_string(),
        if self.settings.visual.online_lyrics {
          "1"
        } else {
          "0"
        }
        .to_string(),
      ),
    ];
    let video = track
      .chosen_video()
      .or_else(|| track.id.as_deref().filter(|id| is_youtube_id(id)));
    if let Some(video) = video {
      query.push(("id".to_string(), video.to_string()));
    }
    if let Some(duration) = track.duration {
      query.push(("duration".to_string(), duration.to_string()));
    }
    vec![Effect::CoreJson {
      tag: ReplyTag::Lyrics { token },
      path: "/api/lyrics",
      query,
      body: None,
      search: false,
    }]
  }

  fn lyrics_words_request(&self, token: u64) -> Vec<Effect> {
    if !self.settings.visual.online_lyrics {
      return Vec::new();
    }
    let Some(track) = self.player.current.as_ref() else {
      return Vec::new();
    };
    let duration = track
      .duration
      .map(|value| value.to_string())
      .or_else(|| {
        self
          .playback
          .duration
          .map(|value| value.as_secs_f64().to_string())
      })
      .unwrap_or_default();
    let query = vec![
      ("title".to_string(), track.title.clone().unwrap_or_default()),
      (
        "artist".to_string(),
        track.artist.clone().unwrap_or_default(),
      ),
      ("duration".to_string(), duration),
    ];
    vec![Effect::CoreJson {
      tag: ReplyTag::LyricsWords { token },
      path: "/api/lyrics-words",
      query,
      body: None,
      search: false,
    }]
  }

  /// Core responses for the lyrics.
  pub(crate) fn lyrics_reply(
    &mut self,
    tag: &ReplyTag,
    result: Result<Value, String>,
  ) -> Vec<Effect> {
    match *tag {
      ReplyTag::Lyrics { token } => {
        if token != self.lyrics.token {
          return Vec::new();
        }
        self.lyrics.loading = false;
        let Ok(reply) = result else {
          return Vec::new();
        };
        let Some(lyrics) = Lyrics::from_reply(&reply) else {
          self.lyrics.lyrics = None;
          self.relayout();
          return Vec::new();
        };
        self.lyrics.lyrics = Some(lyrics);
        self.relayout();
        self.lyrics_words_request(token)
      }
      ReplyTag::LyricsWords { token } => {
        if token != self.lyrics.token {
          return Vec::new();
        }
        if let (Ok(reply), Some(lyrics)) = (result, self.lyrics.lyrics.as_mut())
          && lyrics.merge_words(&reply)
        {
          self.relayout();
        }
        Vec::new()
      }
      ReplyTag::LyricsTranslated { token } => {
        if token != self.lyrics.token || !self.lyrics.translate_on {
          return Vec::new();
        }
        match result {
          Ok(reply) if reply.get("success").and_then(Value::as_bool) == Some(true) => {
            if let Some(items) = reply.get("translations").and_then(Value::as_array) {
              self.lyrics.translations = Some(
                items
                  .iter()
                  .map(|item| item.as_str().unwrap_or("").to_string())
                  .collect(),
              );
              self.relayout();
            }
            if reply.get("partial").and_then(Value::as_bool) == Some(true) {
              return translation_failed("Some lines could not be translated");
            }
          }
          Ok(reply) => {
            let error = reply.get("error").and_then(Value::as_str).unwrap_or("");
            tracing::warn!(
              error = %riff_core::logging::redact_urls(error),
              "lyrics translation rejected"
            );
            return translation_failed("Lyrics translation failed");
          }
          Err(error) => {
            tracing::warn!(
              error = %riff_core::logging::redact_urls(&error),
              "lyrics translation failed"
            );
            return translation_failed("Lyrics translation failed");
          }
        }
        Vec::new()
      }
      ReplyTag::LyricsSaved { success_message } => match result {
        Ok(reply) if reply.get("success").and_then(Value::as_bool) == Some(true) => {
          self.lyrics.editor = None;
          self.lyrics.sync = None;
          let mut effects = vec![Effect::Toast(success_message.to_string(), ToastKind::Info)];
          effects.extend(self.load_lyrics());
          effects
        }
        Ok(reply) => vec![save_failed(
          reply
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Save failed"),
        )],
        Err(reason) => vec![save_failed(&reason)],
      },
      _ => Vec::new(),
    }
  }

  /// Width and height of the lyrics area.
  fn lyric_zone(&self) -> (f32, f32) {
    let window = self.window.size.unwrap_or(crate::app::DEFAULT_WINDOW);
    let line = tokens::css(LINE_PADDING_X) * 2.0;
    if !self.lyrics.tvk_open && self.expanded_open() {
      let (width, height) = crate::screens::expanded_player::lyrics_area(window);
      return ((width - line).max(40.0), height.max(60.0));
    }
    if self.lyrics.tvk_open {
      let geometry = tvk::geometry(window);
      return (
        (geometry.line - tokens::css(LINE_PADDING_X) * 2.0).max(40.0),
        (window.height - geometry.pad_y * 2.0 - geometry.under_corner).max(100.0),
      );
    }
    let panel = self.settings.visual.right_panel_width;
    // Panel, lyrics area, then margin of each line: all converted from CSS pixels.
    let width = tokens::css(panel)
      - tokens::right_panel::PADDING_SIDE * 2.0
      - tokens::right_panel::LYRICS_PADDING_X * 2.0
      - tokens::css(LINE_PADDING_X) * 2.0;
    (
      width.max(40.0),
      (window.height - tokens::right_panel::chrome_height(panel)).max(60.0),
    )
  }

  /// Recomputes the layout after a change of lyrics, surface or size.
  pub(crate) fn relayout(&mut self) {
    let (width, estimated) = self.lyric_zone();
    let viewport = self.lyrics.reported_viewport.unwrap_or(estimated);
    let window_width = self.window.size.unwrap_or(crate::app::DEFAULT_WINDOW).width;
    let state = &mut self.lyrics;
    state.viewport = viewport;
    let tvk = state.tvk_open;
    let params = LayoutParams {
      width,
      viewport,
      font: if tvk {
        tvk_font(window_width) * tvk::metrics(&self.settings.visual.tvk).scale
      } else {
        tokens::css(PANEL_FONT)
      },
      face: if tvk {
        tvk::face(&self.settings.visual.tvk)
      } else {
        lyric_font(false)
      },
      spacing: if tvk {
        tvk::line_spacing(&self.settings.visual.tvk)
      } else {
        tokens::css(LINE_SPACING)
      },
      word_mode: state.word_mode && self.settings.visual.karaoke_words,
      tvk,
      scale: tokens::ZOOM,
    };
    state.layout = match state.lyrics.as_ref() {
      Some(lyrics) => LyricsLayout::compute(
        lyrics,
        params,
        state.translations.as_deref().filter(|_| state.translate_on),
      ),
      None => LyricsLayout::default(),
    };
    state.active = None;
    state.transition = None;
    state.animation = None;
  }

  /// The gradient mode is active (`isGradientMode`).
  #[must_use]
  pub fn is_gradient_mode(&self) -> bool {
    self.lyrics.word_mode && self.settings.visual.karaoke_words
  }

  /// Translation is offered: decision 8. The core's consent is required (`translationEnabled`, off by default)
  /// and `riff_tr_enabled`, which hides the button in Riff. The switch never counts as consent.
  #[must_use]
  pub const fn translation_available(&self) -> bool {
    self.lyrics.translation_enabled && self.settings.visual.tr_enabled
  }

  /// The window is too narrow for the panel to take a column: it opens over the page instead.
  #[must_use]
  pub fn panel_floats(&self) -> bool {
    self
      .window
      .layout_size()
      .is_some_and(|size| size.width < tokens::right_panel::DOCK_MIN_WINDOW)
  }

  /// The view the user has in front of them: a tab of the expanded player, or the right column.
  #[must_use]
  pub fn seen_view(&self) -> SidePanel {
    if !self.expanded_open() {
      return self.side_shown();
    }
    match self.ui.expanded.view {
      // Their words would give the answer away.
      SidePanel::Lyrics if self.blind_active() => SidePanel::Next,
      view => view,
    }
  }

  /// The view of the right column on screen. It stays under `.tv-karaoke`. Never beside the audio window, even when a
  /// track starts or the window widens under it.
  #[must_use]
  pub fn side_shown(&self) -> SidePanel {
    if self.sound_window_open() {
      return SidePanel::Closed;
    }
    self.ui.side_tool.unwrap_or_else(|| self.side_kept())
  }

  /// The audio window is open over the page.
  #[must_use]
  pub fn sound_window_open(&self) -> bool {
    self.ui.modal == Some(Modal::Audio)
  }

  /// The sound settings are on screen: in their window, or in the tab of the expanded player.
  #[must_use]
  pub fn sound_shown(&self) -> bool {
    self.sound_window_open() || self.seen_view() == SidePanel::Sound
  }

  /// The view kept in the settings, or opened over a narrow page: `Closed` without a current track.
  fn side_kept(&self) -> SidePanel {
    let view = if self.player.current.is_none() {
      SidePanel::Closed
    } else if self.panel_floats() {
      self.lyrics.side_over
    } else {
      self.settings.side_panel
    };
    // Put away without touching the setting: the column comes back after the blind test.
    if view == SidePanel::Lyrics && self.blind_active() {
      SidePanel::Closed
    } else {
      view
    }
  }

  /// The right column is on screen, whatever its view.
  #[must_use]
  pub fn panel_shown(&self) -> bool {
    self.side_shown() != SidePanel::Closed
  }

  /// Opens `view` in the right column in place of the one it shows, or closes the column if it already shows it.
  /// Without a track, only `Jam` opens there. `Sound` opens and closes the audio window, which takes the place of the
  /// column, and leaves it to the next view.
  /// Over the column, the expanded player has these views and `Sound`: it changes tab and never closes.
  pub(crate) fn toggle_side(&mut self, view: SidePanel) -> Vec<Effect> {
    if self.expanded_open() {
      return self.show_expanded_view(view);
    }
    if view == SidePanel::Sound {
      return if self.sound_window_open() {
        self.close_sound_window()
      } else {
        self.open_sound()
      };
    }
    if self.sound_window_open() {
      let mut effects = self.close_sound_window();
      if view != self.side_shown() {
        effects.extend(self.toggle_side(view));
      }
      return effects;
    }
    let view = if self.side_shown() == view {
      SidePanel::Closed
    } else {
      view
    };
    if view == SidePanel::Jam {
      return self.open_jam_view();
    }
    if self.player.current.is_none() {
      if view == SidePanel::Closed {
        self.ui.side_tool = None;
      }
      return Vec::new();
    }
    if view == SidePanel::Lyrics
      && let Some(refused) = self.blind_unavailable()
    {
      return refused;
    }
    // The lyrics put away by a blind test come back after it: nothing to close under the tool.
    if self.ui.side_tool.take().is_some() && view == self.side_kept() {
      return if view == SidePanel::Closed {
        Vec::new()
      } else {
        self.side_opened(view)
      };
    }
    let mut effects = Vec::new();
    if self.panel_floats() {
      self.lyrics.side_over = view;
    } else {
      self.settings.side_panel = view;
      effects.push(Effect::SaveSettings(Box::new(self.settings.clone())));
    }
    effects.extend(self.side_opened(view));
    effects
  }

  /// The audio window left: the column it stood for is on screen again, a new widget.
  pub(crate) fn side_back(&mut self) -> Vec<Effect> {
    self.side_opened(self.side_shown())
  }

  /// `view` is a new widget: each one opens at its place.
  fn side_opened(&mut self, view: SidePanel) -> Vec<Effect> {
    match view {
      SidePanel::Next => self.next_up_from_current().into_iter().collect(),
      SidePanel::Lyrics => {
        self.relayout();
        let mut effects: Vec<Effect> = self.snap_lyrics().into_iter().collect();
        effects.extend(self.show_panel_controls());
        effects
      }
      SidePanel::Jam => {
        self.jam_name_shown();
        Vec::new()
      }
      SidePanel::Sound => {
        if self.overlay_motion.enabled {
          self.now = Instant::now();
          self.ui.audio.motion.start_dot(self.now);
        }
        vec![Effect::ListSettingsDevices]
      }
      SidePanel::Closed => Vec::new(),
    }
  }

  /// Shows the Jam: in the expanded player when it is open, else in the right column, whatever it showed.
  pub(crate) fn open_jam_view(&mut self) -> Vec<Effect> {
    if self.expanded_open() {
      return self.show_expanded_view(SidePanel::Jam);
    }
    let mut effects = self.close_sound_window();
    self.ui.side_tool = Some(SidePanel::Jam);
    effects.extend(self.side_opened(SidePanel::Jam));
    effects
  }

  /// Shows the sound settings: the tab of the expanded player when it is open, else their window, in place of the right
  /// column, which comes back as it was when the window closes.
  pub(crate) fn open_sound(&mut self) -> Vec<Effect> {
    if self.expanded_open() {
      return self.show_expanded_view(SidePanel::Sound);
    }
    let mut effects = self.open_modal(Modal::Audio);
    if self.overlay_motion.enabled {
      self.now = Instant::now();
      self.ui.audio.motion.open(self.now);
    }
    effects.push(Effect::ListSettingsDevices);
    effects
  }

  pub(crate) fn close_sound_window(&mut self) -> Vec<Effect> {
    if self.sound_window_open() {
      self.close_modal()
    } else {
      Vec::new()
    }
  }

  /// Another tab of the expanded player. The right column under it stays as it is.
  fn show_expanded_view(&mut self, view: SidePanel) -> Vec<Effect> {
    if view == SidePanel::Closed || view == self.ui.expanded.view {
      return Vec::new();
    }
    if view == SidePanel::Lyrics
      && let Some(refused) = self.blind_unavailable()
    {
      return refused;
    }
    self.ui.expanded.view = view;
    self.lyrics.reported_viewport = None;
    self.side_opened(view)
  }

  /// The expanded player opened or closed: the view in front is a new widget, and the lyrics have another width.
  pub(crate) fn seen_view_changed(&mut self) -> Vec<Effect> {
    self.lyrics.reported_viewport = None;
    self.side_opened(self.seen_view())
  }

  /// The lyrics list is a new widget, at its top: brings it straight to the active line. Without it, a paused track
  /// would show the blank rows above that line.
  fn snap_lyrics(&mut self) -> Option<Effect> {
    self.update_position(Instant::now());
    let state = &mut self.lyrics;
    state.active = state.lyrics.as_ref()?.active_line(state.position);
    let target = state
      .active
      .and_then(|index| state.layout.boxes.get(index))
      .map_or(0.0, |line| {
        super::layout::target_scroll(*line, state.viewport)
      });
    state.offset = target;
    state.last_set_offset = target;
    (target > 0.0).then_some(Effect::LyricsScroll(target))
  }

  /// `showRpControls`: shows the panel controls, then hides them 1.8 s after the last movement.
  pub(crate) fn show_panel_controls(&mut self) -> Vec<Effect> {
    let controls = &mut self.ui.panel_controls;
    controls.visible = true;
    controls.last_move = Some(Instant::now());
    controls.generation += 1;
    vec![Effect::PanelControlsTimer(
      controls.generation,
      tokens::right_panel::CONTROLS_AFTER_MOVE,
    )]
  }

  /// The right column, or the expanded player over it, shows the lyrics.
  #[must_use]
  pub fn panel_visible(&self) -> bool {
    self.seen_view() == SidePanel::Lyrics
  }

  /// Main window minimized or hidden in the notification area.
  #[must_use]
  pub fn is_minimized(&self) -> bool {
    self.window.main_hidden
      || self
        .window
        .position
        .is_some_and(|position| position.x <= crate::window::MINIMIZED_POSITION)
  }

  /// A surface shows the lyrics: the full-screen view's cover mode hides them.
  fn lyrics_visible(&self) -> bool {
    // In full screen, `openTvKaraoke` moved the lyrics out of the panel: it stays shown, without lyrics.
    (self.panel_visible() && !self.lyrics.tvk_open)
      || (self.lyrics.tvk_open && self.tvk_lyrics_shown())
      || self.lyrics.mini_open
      || (self.compact_layout() && self.window.mini_lyrics)
  }

  /// Shaped cover of the playback bar, when chosen: `m3cEnabled` is false under `body.perf`.
  #[must_use]
  pub fn m3_cover_on(&self) -> bool {
    self.settings.visual.animated_cover && !crate::motion::perf()
  }

  /// Progress bar as a wave, when chosen: `body.no-wavy` is set by `body.perf`. Straight, it is still between two positions.
  #[must_use]
  pub fn wavy_progress_on(&self) -> bool {
    self.settings.visual.wavy_progress && !crate::motion::perf()
  }

  /// A visualizer reads the analyzer: otherwise it switches to its small FFT (decision 5).
  #[must_use]
  pub fn visualizer_visible(&self) -> bool {
    // `body.perf`: the analyzer is no longer read and the visualizers are no longer drawn.
    if self.is_minimized() || crate::motion::perf() {
      return false;
    }
    let bars = self.settings.visual.bar_wave && !self.lyrics.tvk_open;
    let tvk = self.tvk_visualizer_shown();
    let gap = self.lyrics.active_gap() && self.lyrics_visible();
    self.player.current.is_some() && (bars || tvk || gap)
  }

  /// A layer or the playback bar needs the next frame (decision 4). False: no render requested.
  #[must_use]
  pub fn animation_needed(&self) -> bool {
    self.layers_need_frames() || self.playbar_needs_frames() || self.theme_fade.running(self.now)
  }

  /// The playback bar requests frames: the wave ripples with the clock during playback and glides to its position, and
  /// the button play/pause has a transition in progress. A straight line asks for none.
  fn playbar_needs_frames(&self) -> bool {
    if self.is_minimized() {
      return false;
    }
    let motion = &self.playbar_motion;
    let ripples =
      self.player.current.is_some() && self.playback.is_playing && !self.lyrics.tvk_open;
    let wave = self.wavy_progress_on() && (ripples || motion.scrub.settling(self.now));
    wave || motion.button.animating(self.now)
  }

  /// A layer needs the next frame, without the playback bar.
  #[must_use]
  pub fn layers_need_frames(&self) -> bool {
    if self.is_minimized() {
      return self.lyrics.mini_open && self.playback.is_playing && self.lyrics.is_synced();
    }
    if self.visuals.warmup_frames > 0 {
      return true;
    }
    let visual = &self.settings.visual;
    let playing = self.playback.is_playing;
    let scrolling = (self.lyrics.animation.is_some() || self.lyrics.transition.is_some())
      && self.lyrics_visible();
    let lyrics = playing && self.lyrics.is_synced() && self.lyrics_visible();
    let current = self.player.current.is_some();
    let drawn = !crate::motion::perf();
    let bars = drawn && current && visual.bar_wave && (playing || self.visuals.bar.active);
    let tvk = drawn && self.tvk_visualizer_shown() && (playing || self.visuals.tvk.active);
    let shape = current
      && self.m3_cover_on()
      && !self.lyrics.tvk_open
      && (playing || self.visuals.shape.is_settling(playing));
    // The `.g-spinner` (toast spinner, album loading) and the `.m3-circular-progress` of the home turn with `App`'s clock.
    let spinners = self.toasts.animating(self.now)
      || self.play_wait.animating(self.now)
      || (self.screen == crate::screens::Screen::Search
        && (self.ui.search.page().loading || self.ui.search.page().error.is_some()))
      || (self.screen == crate::screens::Screen::Album && self.ui.album.loading)
      || self.explore_spinner_shown()
      || self.home_spinner.animating()
      || self.trending_spinner.animating();
    // Artist page: the badge turns while it is shown (`infinite`), the loader while the response has not arrived.
    let artist = self.screen == crate::screens::Screen::Artist && {
      let view = &self.ui.artist;
      let motion = &self.artist_motion;
      (motion.badge.is_some()
        && view.verified
        && !view.loading
        && !crate::motion::Gate::BOTH.instant())
        || (motion.loader.is_some() && view.loading)
        || motion.pane_running(self.now)
    };
    let motion = artist
      || self.view_motion.running(self.now)
      || self.ui.home.lift.animating(self.now)
      || self.ui.controls.animating(self.now)
      || self.ui.row_fade.animating(self.now)
      || self.bars_animating()
      || self.overlay_motion.animating(self.now)
      || self.ui.expanded.running(self.now)
      || self.audio_animating()
      || self.lyrics.tvk_motion.running(self.now)
      || self.lyrics.panel_motion.running(self.now)
      || self
        .entry_motion
        .running(self.now, self.data.playlists.len());
    // The background orbs turn while the full-screen view is open (`tvkOrbit1-4`, `infinite`).
    let orbits = self.lyrics.tvk_open && self.lyrics.tvk_motion.orbiting();
    scrolling
      || motion
      || orbits
      || lyrics
      || bars
      || tvk
      || shape
      || spinners
      || self.visuals.layers_active()
      || self.splash.is_some()
  }

  /// Riff fills the screen: maximized window, full-screen lyrics or expanded player.
  #[must_use]
  pub fn fills_screen(&self) -> bool {
    self.window.mini.is_none()
      && (self.window.is_maximized || self.lyrics.tvk_open || self.ui.expanded.open)
  }

  /// Time between two frames of the animations: 60 Hz in a window, the rate of the screen when Riff fills it.
  #[must_use]
  pub fn frame_period(&self) -> Duration {
    self
      .window
      .screen_hz()
      .filter(|_| self.fills_screen() && !crate::motion::perf())
      .map_or(ticker::PERIOD, ticker::screen_period)
  }

  /// The timer lives in the main window while it is drawn.
  #[must_use]
  pub fn main_ticker(&self) -> bool {
    !self.visuals.unthrottled && !self.is_minimized() && self.animation_needed()
  }

  /// Main window minimized: the timer moves to the mini lyrics.
  #[must_use]
  pub fn mini_ticker(&self) -> bool {
    !self.visuals.unthrottled && self.is_minimized() && self.animation_needed()
  }

  /// An animation frame: `freq` holds the analyzer bytes if a visualizer is visible.
  pub fn animation_tick(&mut self, at: Instant, freq: &[u8; FREQ_BINS]) -> Vec<Effect> {
    let mut effects = self.toast_frame(at);
    if self.menu_leaving.is_some() && !self.overlay_motion.menu_fading(at) {
      self.menu_leaving = None;
    }
    self.expanded_settled(at);
    self.tvk_settled(at);
    self.visuals.warmup_frames = self.visuals.warmup_frames.saturating_sub(1);
    self.sync_layers(at);
    let tvk_bars = self.tvk_visualizer_shown();
    let playing = self.playback.is_playing;
    let delta_ms = self.visuals.last_tick.map_or(0.0, |last| {
      at.saturating_duration_since(last).as_secs_f32() * 1000.0
    });
    self.visuals.last_tick = Some(at);
    self.visuals.freq = *freq;
    // `body.perf`: neither analyzer reads nor visualizer drawing, the bars keep their last state.
    let drawn = !crate::motion::perf() && !self.visuals.viz_held;
    if drawn && self.settings.visual.bar_wave {
      if playing {
        self.visuals.bar.update(freq, viz::SMOOTH, viz::SENSITIVITY);
      } else {
        self.visuals.bar.decay();
      }
    }
    if drawn && tvk_bars {
      if playing {
        self
          .visuals
          .tvk
          .update(freq, viz::SMOOTH, viz::SENSITIVITY, TVK_BAR_ZONE);
      } else {
        self.visuals.tvk.decay();
      }
    }
    if self.m3_cover_on() {
      self.visuals.shape.advance(f64::from(delta_ms), playing);
    }
    self.update_position(at);
    effects.extend(self.follow_active_line(at));
    effects
  }

  /// Smooths the position between two engine events.
  fn update_position(&mut self, at: Instant) {
    let engine = self.playback.position.as_secs_f64();
    let state = &mut self.lyrics;
    if state.clock_at.is_none() || (engine - state.clock_base).abs() > f64::EPSILON {
      state.clock_base = engine;
      state.clock_at = Some(at);
    }
    state.position = if self.playback.is_playing {
      let elapsed = state
        .clock_at
        .map_or(0.0, |base| at.saturating_duration_since(base).as_secs_f64());
      engine + elapsed.min(MAX_INTERPOLATION)
    } else {
      engine
    };
  }

  /// `updateSyncedLyricsHighlight`: active line, then scrolling.
  fn follow_active_line(&mut self, at: Instant) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut changed_from = None;
    let visual = &self.settings.visual;
    let state = &mut self.lyrics;
    if let Some(lyrics) = state.lyrics.as_ref() {
      let active = lyrics.active_line(state.position);
      if active != state.active {
        changed_from = Some(state.active);
        state.active = active;
        let target = active
          .and_then(|index| state.layout.boxes.get(index))
          .map_or(0.0, |line| {
            super::layout::target_scroll(*line, state.viewport)
          });
        state.animation = ScrollAnimation::new(
          state.offset,
          target,
          at,
          Easing::from_key(&visual.lyrics_ease),
        );
      }
    }
    if let Some(animation) = state.animation {
      let (value, done) = animation.at(at);
      state.offset = value;
      state.last_set_offset = value;
      effects.push(Effect::LyricsScroll(value));
      if done {
        state.animation = None;
      }
    }
    if let Some(previous) = changed_from {
      self.lyrics.transition = self.line_transition(previous, at);
    }
    self.line_advance(at);
    effects
  }

  /// Lyrics messages.
  pub(crate) fn update_lyrics(&mut self, message: LyricsMessage) -> Vec<Effect> {
    if matches!(
      message,
      LyricsMessage::ToggleTranslate
        | LyricsMessage::OpenEditor
        | LyricsMessage::OpenSync
        | LyricsMessage::OpenTvk
    ) && let Some(refused) = self.blind_unavailable()
    {
      return refused;
    }
    match message {
      LyricsMessage::ToggleMode => {
        if !self.lyrics.is_synced() {
          return Vec::new();
        }
        self.lyrics.word_mode = !self.lyrics.word_mode && self.settings.visual.karaoke_words;
        self.relayout();
        Vec::new()
      }
      LyricsMessage::ToggleTranslate => self.toggle_translate(),
      LyricsMessage::Tvk(message) => self.update_tvk(message),
      LyricsMessage::Scrolled { offset, viewport } => {
        let state = &mut self.lyrics;
        state.offset = offset;
        // `wheel` cancels the animation in Riff.
        if state.animation.is_some() && (offset - state.last_set_offset).abs() > 2.0 {
          state.animation = None;
        }
        if viewport > 0.0 && (viewport - state.viewport).abs() > 0.5 {
          state.reported_viewport = Some(viewport);
          self.relayout();
        }
        Vec::new()
      }
      LyricsMessage::LineClicked(index) => {
        let start = self
          .lyrics
          .lyrics
          .as_ref()
          .map_or(-1.0, |lyrics| lyrics.line_start(index));
        let Ok(position) = Duration::try_from_secs_f64(start) else {
          return Vec::new();
        };
        if let Some(effects) = self.jam_seek(position) {
          return effects;
        }
        self.playback.position = position;
        self.lyrics.clock_at = None;
        vec![Effect::AudioSeek(position)]
      }
      LyricsMessage::OpenEditor => {
        if self.player.current.is_none() {
          return Vec::new();
        }
        let text = self
          .lyrics
          .lyrics
          .as_ref()
          .map_or_else(String::new, |lyrics| {
            lyrics
              .lines
              .iter()
              .map(|line| {
                if line.is_gap {
                  "[Instrumental]"
                } else {
                  line.text.as_str()
                }
              })
              .collect::<Vec<_>>()
              .join("\n")
          });
        self.lyrics.editor = Some(EditorContent(text_editor::Content::with_text(&text)));
        Vec::new()
      }
      LyricsMessage::EditorAction(action) => {
        if let Some(editor) = &mut self.lyrics.editor {
          editor.0.perform(action);
        }
        Vec::new()
      }
      LyricsMessage::EditorSave => {
        let Some(editor) = &self.lyrics.editor else {
          return Vec::new();
        };
        let text = editor.0.text().trim().to_string();
        let message = if text.is_empty() {
          "Lyrics removed"
        } else {
          "Lyrics saved successfully"
        };
        self.save_custom_lyrics(&text, message)
      }
      LyricsMessage::EditorClose => {
        self.lyrics.editor = None;
        Vec::new()
      }
      LyricsMessage::OpenSync => self.open_sync(),
      LyricsMessage::SyncLine(index) => {
        let position = self.lyrics_position();
        if let Some(sync) = &mut self.lyrics.sync {
          sync.mark(index, position);
        }
        Vec::new()
      }
      LyricsMessage::SyncRestart => {
        if let Some(sync) = &mut self.lyrics.sync {
          sync.restart();
          let toast = Effect::Toast("Sync restarted".to_string(), ToastKind::Info);
          if let Some(mut effects) = self.jam_seek(Duration::ZERO) {
            effects.push(toast);
            return effects;
          }
          self.playback.position = Duration::ZERO;
          return vec![Effect::AudioSeek(Duration::ZERO), toast];
        }
        Vec::new()
      }
      LyricsMessage::SyncSave => {
        let Some(sync) = &self.lyrics.sync else {
          return Vec::new();
        };
        let track = sync.track.clone();
        let text = sync.to_lrc();
        self.save_lyrics_for(&track, &text, "Synced lyrics saved")
      }
      LyricsMessage::SyncClose => {
        self.lyrics.sync = None;
        Vec::new()
      }
      LyricsMessage::OpenTvk => {
        if self.player.current.is_none() || !self.lyrics.is_synced() {
          return Vec::new();
        }
        if !self.lyrics.tvk_open {
          if self.lyrics.tvk_motion.enabled {
            // Outside animation, `now` is dated from the last frame: `tvk-in` starts from the real instant.
            self.now = Instant::now();
          }
          self.lyrics.tvk_motion.open(self.now);
        }
        self.lyrics.tvk_open = true;
        self.lyrics.tvk_idle = false;
        self.lyrics.tvk_active = Some(Instant::now());
        self.lyrics.reported_viewport = None;
        self.relayout();
        Vec::new()
      }
      LyricsMessage::CloseTvk => {
        if self.lyrics.tvk_open {
          if self.lyrics.tvk_motion.enabled {
            self.now = Instant::now();
          }
          self.lyrics.tvk_motion.close(self.now);
          self.lyrics.tvk_release = true;
        }
        self.lyrics.tvk_open = false;
        self.tvk_settled(self.now);
        self.set_tvk_panel(false);
        self.lyrics.tvk_idle = false;
        self.lyrics.reported_viewport = None;
        self.relayout();
        // No button left to give the voice back.
        self.restore_vocals().into_iter().collect()
      }
      LyricsMessage::ToggleMini => {
        self.settings.visual.mini_lyrics = !self.lyrics.mini_open;
        let effect = if self.lyrics.mini_open {
          Effect::CloseMini
        } else {
          Effect::OpenMini(self.settings.visual.mini_window)
        };
        self.lyrics.mini_open = !self.lyrics.mini_open;
        vec![
          effect,
          Effect::SaveSettings(Box::new(self.settings.clone())),
        ]
      }
      LyricsMessage::MiniOnTop => {
        self.settings.visual.mini_window.always_on_top =
          !self.settings.visual.mini_window.always_on_top;
        vec![
          Effect::MiniLevel(self.settings.visual.mini_window.always_on_top),
          Effect::SaveSettings(Box::new(self.settings.clone())),
        ]
      }
      LyricsMessage::MiniClosed => {
        self.lyrics.mini_open = false;
        self.settings.visual.mini_lyrics = false;
        vec![
          Effect::CloseMini,
          Effect::SaveSettings(Box::new(self.settings.clone())),
        ]
      }
      LyricsMessage::MiniMoved(position) => {
        self.settings.visual.mini_window.x = position.x;
        self.settings.visual.mini_window.y = position.y;
        vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
      }
      LyricsMessage::MiniResized(size) => {
        self.settings.visual.mini_window.width = size.width;
        self.settings.visual.mini_window.height = size.height;
        vec![Effect::SaveSettings(Box::new(self.settings.clone()))]
      }
      LyricsMessage::MiniDrag => vec![Effect::MiniDrag],
    }
  }

  pub(crate) fn lyrics_position(&self) -> f64 {
    if self.lyrics.clock_at.is_some() {
      self.lyrics.position
    } else {
      self.playback.position.as_secs_f64()
    }
  }

  fn toggle_translate(&mut self) -> Vec<Effect> {
    if !self.translation_available() {
      return Vec::new();
    }
    if self.lyrics.translate_on {
      self.stop_translation();
      return Vec::new();
    }
    self.start_translation()
  }

  /// Hides the translated lines (`state.trActive = false`).
  pub(crate) fn stop_translation(&mut self) {
    self.lyrics.translate_on = false;
    self.lyrics.translations = None;
    self.relayout();
  }

  /// Enables the translation and the request if lyrics are loaded.
  pub(crate) fn start_translation(&mut self) -> Vec<Effect> {
    if !self.translation_available() {
      return Vec::new();
    }
    self.lyrics.translate_on = true;
    self.request_translation()
  }

  /// Requests the translated lines in the current target language (`fetchAndApplyTranslation`). Nothing is sent without consent.
  pub(crate) fn request_translation(&self) -> Vec<Effect> {
    if !self.translation_available() {
      return Vec::new();
    }
    let Some(lyrics) = self.lyrics.lyrics.as_ref() else {
      return Vec::new();
    };
    let texts: Vec<&str> = lyrics.lines.iter().map(|line| line.text.as_str()).collect();
    let body = json!({ "texts": texts, "targetLang": self.translation_target() }).to_string();
    vec![Effect::CoreJson {
      tag: ReplyTag::LyricsTranslated {
        token: self.lyrics.token,
      },
      path: "/api/translate",
      query: Vec::new(),
      body: Some(body),
      search: false,
    }]
  }

  fn save_custom_lyrics(&self, text: &str, message: &'static str) -> Vec<Effect> {
    match self.player.current.clone() {
      Some(track) => self.save_lyrics_for(&track, text, message),
      None => Vec::new(),
    }
  }

  fn save_lyrics_for(
    &self,
    track: &crate::user_data::Track,
    text: &str,
    message: &'static str,
  ) -> Vec<Effect> {
    let query = vec![
      ("title".to_string(), track.title.clone().unwrap_or_default()),
      (
        "artist".to_string(),
        track.artist.clone().unwrap_or_default(),
      ),
    ];
    vec![Effect::CoreJson {
      tag: ReplyTag::LyricsSaved {
        success_message: message,
      },
      path: "/api/save-custom-lyrics",
      query,
      body: Some(json!({ "lyrics": text }).to_string()),
      search: false,
    }]
  }

  /// `openSyncMode`.
  fn open_sync(&mut self) -> Vec<Effect> {
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    let lines: Vec<SyncLine> = self
      .lyrics
      .lyrics
      .as_ref()
      .map(|lyrics| {
        lyrics
          .lines
          .iter()
          .map(|line| {
            let is_gap = line.is_gap || GAP_LINE.is_match(&line.text);
            SyncLine {
              text: if is_gap {
                "[Instrumental]".to_string()
              } else {
                line.text.trim().to_string()
              },
              is_gap,
              time: None,
            }
          })
          .filter(|line| !line.text.is_empty())
          .collect()
      })
      .unwrap_or_default();
    if lines.is_empty() {
      return vec![Effect::Toast(
        "Add lyrics first using the edit button, then sync them".to_string(),
        ToastKind::Info,
      )];
    }
    self.lyrics.sync = Some(SyncState {
      track,
      lines,
      current: 0,
    });
    let toast = Effect::Toast(
      "Click or tap each line when you hear it".to_string(),
      ToastKind::Info,
    );
    if let Some(mut effects) = self.jam_seek(Duration::ZERO) {
      effects.extend(self.jam_divert(Op::Play).unwrap_or_default());
      effects.push(toast);
      return effects;
    }
    self.playback.position = Duration::ZERO;
    self.playback.is_playing = true;
    vec![Effect::AudioSeek(Duration::ZERO), Effect::AudioPlay, toast]
  }

  /// Space during sync: records the expected line. `None` if sync is closed.
  pub(crate) fn sync_space(&mut self) -> Option<Vec<Effect>> {
    let current = self.lyrics.sync.as_ref()?.current;
    Some(self.update_lyrics(LyricsMessage::SyncLine(current)))
  }

  /// Escape: first the sync, then the editor, the customization panel, then the full-screen view.
  pub(crate) fn escape_lyrics(&mut self) -> Option<Vec<Effect>> {
    if self.lyrics.sync.take().is_some() || self.lyrics.editor.take().is_some() {
      return Some(Vec::new());
    }
    if self.lyrics.tvk_open && self.lyrics.tvk_panel {
      self.set_tvk_panel(false);
      return Some(Vec::new());
    }
    self
      .lyrics
      .tvk_open
      .then(|| self.update_lyrics(LyricsMessage::CloseTvk))
  }
}

fn save_failed(reason: &str) -> Effect {
  Effect::Toast(format!("Failed to save lyrics: {reason}"), ToastKind::Error)
}

/// Maximum height of the bars area of the full-screen view, in CSS pixels: `clamp(52px, 8.5vh, 84px)`.
pub const TVK_BAR_ZONE: f32 = 84.0;

fn translation_failed(text: &str) -> Vec<Effect> {
  vec![Effect::Toast(text.to_string(), ToastKind::Error)]
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::{Message, Playback};
  use crate::i18n::I18n;
  use crate::settings::NativeSettings;
  use crate::ui::{PlayerMessage, UiMessage};
  use crate::user_data::{Track, UserData};
  use crate::window::PersistedWindowState;
  use iced::Size;

  fn track(id: &str) -> Track {
    Track {
      id: Some(id.to_string()),
      title: Some("Track".to_string()),
      artist: Some("Artiste".to_string()),
      duration: Some(200.0),
      url: Some(format!("https://exemple.org/{id}")),
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    }
  }

  fn app() -> App {
    let data = UserData {
      favorites: vec![track("a"), track("b")],
      autoplay: false,
      ..UserData::default()
    };
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(data);
    app.window.size = Some(Size::new(1280.0, 800.0));
    app
  }

  type LyricRequest<'a> = (&'a ReplyTag, &'static str, &'a [(String, String)]);

  fn lyric_request(effects: &[Effect]) -> Option<LyricRequest<'_>> {
    effects.iter().find_map(|effect| match effect {
      Effect::CoreJson {
        tag:
          tag @ (ReplyTag::Lyrics { .. }
          | ReplyTag::LyricsWords { .. }
          | ReplyTag::LyricsSaved { .. }
          | ReplyTag::LyricsTranslated { .. }),
        path,
        query,
        ..
      } => Some((tag, *path, query.as_slice())),
      _ => None,
    })
  }

  fn query_value<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
    query
      .iter()
      .find(|(name, _)| name == key)
      .map(|(_, value)| value.as_str())
  }

  fn playing(mut app: App) -> App {
    app.player.current = Some(track("a"));
    app.playback.is_playing = true;
    app
  }

  fn with_lyrics(raw: &str) -> App {
    let mut app = playing(app());
    app.lyrics.lyrics = Some(Lyrics::parse(raw, false));
    app.relayout();
    app
  }

  const SYNCED: &str = "[00:01.00]one\n[00:03.00]two\n[00:05.00]three\n[00:07.00]four";

  /// A frame: `AnimationFrame` sets `App`'s clock before the tick.
  fn tick(app: &mut App, at: Instant) -> Vec<Effect> {
    app.now = at;
    app.animation_tick(at, &[0; FREQ_BINS])
  }

  fn at_position(app: &mut App, seconds: f64) {
    app.playback.position = Duration::from_secs_f64(seconds);
  }

  #[test]
  fn starting_a_track_asks_for_its_lyrics() {
    let mut app = app();
    let effects = app.update(Message::Ui(UiMessage::RowActivated(
      crate::ui::ListId::Favorites,
      0,
    )));
    let (tag, path, query) = lyric_request(&effects).expect("lyrics request");
    assert_eq!(
      *tag,
      ReplyTag::Lyrics {
        token: app.player.token
      }
    );
    assert_eq!(path, "/api/lyrics");
    assert_eq!(query_value(query, "title"), Some("Track"));
    assert_eq!(query_value(query, "artist"), Some("Artiste"));
    assert_eq!(query_value(query, "source"), None);
    assert_eq!(query_value(query, "id"), None, "not a YouTube id");
    assert_eq!(query_value(query, "online"), Some("1"));
    assert_eq!(query_value(query, "duration"), Some("200"));
  }

  #[test]
  fn the_online_setting_reaches_the_request() {
    let mut app = playing(app());
    app.settings.visual.online_lyrics = false;
    let effects = app.load_lyrics();
    let (_, _, query) = lyric_request(&effects).unwrap();
    assert_eq!(query_value(query, "online"), Some("0"));
  }

  #[test]
  fn the_video_of_the_track_goes_with_the_request() {
    let mut app = app();
    app.player.current = Some(track("aaaaaaaaaaa"));
    let effects = app.load_lyrics();
    let (_, _, query) = lyric_request(&effects).unwrap();
    assert_eq!(query_value(query, "id"), Some("aaaaaaaaaaa"));
    if let Some(current) = app.player.current.as_mut() {
      current.set_chosen_video(Some("ccccccccccc"));
    }
    let effects = app.load_lyrics();
    let (_, _, query) = lyric_request(&effects).unwrap();
    assert_eq!(query_value(query, "id"), Some("ccccccccccc"));
  }

  #[test]
  fn without_online_lyrics_the_words_are_not_asked() {
    let mut app = playing(app());
    app.settings.visual.online_lyrics = false;
    app.load_lyrics();
    let tag = ReplyTag::Lyrics {
      token: app.lyrics.token,
    };
    let effects = app.lyrics_reply(
      &tag,
      Ok(json!({ "success": true, "lyrics": "[00:01.00]a" })),
    );
    assert!(lyric_request(&effects).is_none());
  }

  #[test]
  fn a_reply_for_another_track_is_ignored() {
    let mut app = playing(app());
    app.load_lyrics();
    let stale = ReplyTag::Lyrics {
      token: app.lyrics.token + 1,
    };
    let effects = app.lyrics_reply(
      &stale,
      Ok(json!({ "success": true, "lyrics": "[00:01.00]a" })),
    );
    assert!(effects.is_empty());
    assert_eq!(app.lyrics.lyrics, None);
    assert!(app.lyrics.loading);
  }

  #[test]
  fn a_reply_sets_the_lyrics_then_asks_for_the_words() {
    let mut app = playing(app());
    app.load_lyrics();
    let tag = ReplyTag::Lyrics {
      token: app.lyrics.token,
    };
    let effects = app.lyrics_reply(
      &tag,
      Ok(json!({ "success": true, "lyrics": "[00:01.00]a" })),
    );
    assert!(!app.lyrics.loading);
    assert!(app.lyrics.is_synced());
    assert_eq!(app.lyrics.layout.lines.len(), 1);
    let (_, path, _) = lyric_request(&effects).unwrap();
    assert_eq!(path, "/api/lyrics-words");
  }

  #[test]
  fn no_lyrics_leaves_the_panel_empty_without_asking_for_words() {
    let mut app = playing(app());
    app.load_lyrics();
    let tag = ReplyTag::Lyrics {
      token: app.lyrics.token,
    };
    assert!(
      app
        .lyrics_reply(&tag, Ok(json!({ "success": true, "lyrics": "" })))
        .is_empty()
    );
    assert_eq!(app.lyrics.lyrics, None);
    assert!(!app.lyrics.loading);
  }

  #[test]
  fn the_words_upgrade_the_loaded_lyrics() {
    let mut app = with_lyrics("[00:01.00]one two");
    let tag = ReplyTag::LyricsWords {
      token: app.lyrics.token,
    };
    app.lyrics_reply(&tag, Ok(json!({ "success": true, "lines": [{ "start": 1.0, "text": "one two", "words": [{ "text": "one", "start": 1.0, "end": 1.5 }, { "text": "two", "start": 1.5, "end": 2.0 }] }] })));
    assert_eq!(app.lyrics.lyrics.as_ref().unwrap().lines[0].words.len(), 2);
  }

  #[test]
  fn a_tick_finds_the_line_and_scrolls_towards_it() {
    let mut app = with_lyrics(SYNCED);
    let start = Instant::now();
    at_position(&mut app, 5.0);
    let effects = tick(&mut app, start);
    assert_eq!(app.lyrics.active, Some(2));
    assert!(app.lyrics.animation.is_some());
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::LyricsScroll(_)))
    );
    let target =
      crate::lyrics::layout::target_scroll(app.lyrics.layout.boxes[2], app.lyrics.viewport);
    let effects = tick(&mut app, start + Duration::from_secs(3));
    assert!(app.lyrics.animation.is_none());
    assert_eq!(app.lyrics.offset, target);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::LyricsScroll(value) if *value == target))
    );
    assert!(
      tick(&mut app, start + Duration::from_secs(3)).is_empty(),
      "nothing while the line does not change"
    );
  }

  #[test]
  fn the_position_is_smoothed_between_engine_events() {
    let mut app = with_lyrics(SYNCED);
    let start = Instant::now();
    at_position(&mut app, 2.0);
    tick(&mut app, start);
    tick(&mut app, start + Duration::from_millis(100));
    assert!(
      (app.lyrics.position - 2.1).abs() < 1e-6,
      "{}",
      app.lyrics.position
    );
    at_position(&mut app, 2.25);
    tick(&mut app, start + Duration::from_millis(200));
    assert_eq!(app.lyrics.position, 2.25);
    tick(&mut app, start + Duration::from_secs(60));
    assert_eq!(app.lyrics.position, 3.25, "the gap stays bounded");
    app.playback.is_playing = false;
    tick(&mut app, start + Duration::from_secs(61));
    assert_eq!(app.lyrics.position, 2.25, "at rest, the engine position");
  }

  #[test]
  fn clicking_a_line_seeks_to_its_start() {
    let mut app = with_lyrics(SYNCED);
    let effects = app.update_lyrics(LyricsMessage::LineClicked(1));
    assert!(
      matches!(effects.as_slice(), [Effect::AudioSeek(position)] if *position == Duration::from_secs(3))
    );
    assert!(app.update_lyrics(LyricsMessage::LineClicked(99)).is_empty());
  }

  #[test]
  fn clicking_a_line_without_time_does_nothing() {
    let mut app = with_lyrics("one\ntwo");
    assert!(app.update_lyrics(LyricsMessage::LineClicked(0)).is_empty());
  }

  #[test]
  fn clicking_a_line_with_an_absurd_time_does_nothing() {
    let mut app = with_lyrics(SYNCED);
    app.lyrics.lyrics.as_mut().unwrap().lines[1].time = 1e300;
    assert!(app.update_lyrics(LyricsMessage::LineClicked(1)).is_empty());
  }

  #[test]
  fn playing_with_lyrics_needs_frames_and_stopping_does_not() {
    let mut app = with_lyrics(SYNCED);
    assert!(app.animation_needed());
    app.playback.is_playing = false;
    assert!(
      !app.animation_needed(),
      "at rest, no continuous effect: no render"
    );
  }

  #[test]
  fn lyrics_without_times_need_no_frames() {
    let app = with_lyrics("one\ntwo");
    let _guard = without_shaped_cover();
    assert!(!app.layers_need_frames());
  }

  #[test]
  fn a_closed_panel_needs_no_frames() {
    let mut app = with_lyrics(SYNCED);
    let _guard = without_shaped_cover();
    app.settings.side_panel = SidePanel::Closed;
    assert!(!app.layers_need_frames());
  }

  #[test]
  fn a_minimized_window_needs_no_frames_and_no_analyser() {
    let mut app = with_lyrics(SYNCED);
    app.settings.visual.bar_wave = true;
    assert!(app.animation_needed() && app.visualizer_visible());
    app.window.position = Some(iced::Point::new(-32000.0, -32000.0));
    assert!(!app.animation_needed());
    assert!(!app.visualizer_visible());
  }

  #[test]
  fn the_mini_window_keeps_its_lyrics_alive_when_the_main_window_is_minimized() {
    let mut app = with_lyrics(SYNCED);
    app.window.position = Some(iced::Point::new(-32000.0, -32000.0));
    app.lyrics.mini_open = true;
    assert!(app.animation_needed());
    assert!(
      !app.main_ticker() && app.mini_ticker(),
      "the timer lives in the window still drawn"
    );
    app.playback.is_playing = false;
    assert!(!app.animation_needed());
  }

  #[test]
  fn the_ticker_lives_in_the_main_window_and_stops_without_animation() {
    let mut app = with_lyrics(SYNCED);
    assert!(app.main_ticker() && !app.mini_ticker());
    app.visuals.unthrottled = true;
    assert!(
      !app.main_ticker(),
      "the capacity measure follows the screen"
    );
    app.visuals.unthrottled = false;
    app.playback.is_playing = false;
    assert!(!app.main_ticker() && !app.mini_ticker());
  }

  #[test]
  fn the_startup_frames_run_out_then_nothing_is_rendered() {
    let mut app = app();
    assert!(!app.animation_needed());
    app.visuals.warmup_frames = 3;
    assert!(app.animation_needed() && app.main_ticker());
    let start = Instant::now();
    tick(&mut app, start);
    tick(&mut app, start);
    assert!(app.animation_needed());
    tick(&mut app, start);
    assert!(!app.animation_needed() && !app.main_ticker());
  }

  #[test]
  fn a_minimized_window_skips_the_startup_frames() {
    let mut app = app();
    app.visuals.warmup_frames = 3;
    app.window.position = Some(iced::Point::new(-32000.0, -32000.0));
    assert!(!app.animation_needed());
  }

  #[test]
  fn a_running_scroll_keeps_frames_during_a_pause() {
    let mut app = with_lyrics(SYNCED);
    at_position(&mut app, 5.0);
    tick(&mut app, Instant::now());
    app.playback.is_playing = false;
    assert!(app.lyrics.animation.is_some());
    assert!(app.animation_needed());
  }

  #[test]
  fn the_bars_keep_frames_until_they_rest_after_a_pause() {
    let mut app = playing(app());
    app.settings.visual.bar_wave = true;
    let start = Instant::now();
    app.animation_tick(start, &[255; FREQ_BINS]);
    app.playback.is_playing = false;
    assert!(app.animation_needed());
    let mut frames = 0_u64;
    while app.animation_needed() {
      frames += 1;
      tick(&mut app, start + Duration::from_millis(frames * 16));
      assert!(frames < 200, "the bars do not stop");
    }
  }

  #[test]
  fn the_shape_keeps_frames_until_its_rotation_settles() {
    let mut app = playing(app());
    app.settings.visual.animated_cover = true;
    assert!(app.animation_needed());
    // The speed approaches are computed on the elapsed time: frames at 60 Hz.
    let start = Instant::now();
    let mut frames = 0_u32;
    let mut next = |app: &mut App| {
      frames += 1;
      tick(app, start + Duration::from_millis(u64::from(frames) * 16))
    };
    for _ in 0..100 {
      next(&mut app);
    }
    app.playback.is_playing = false;
    assert!(app.animation_needed());
    let mut settling = 0;
    while app.animation_needed() {
      next(&mut app);
      settling += 1;
      assert!(settling < 200);
    }
    assert!(settling > 5);
  }

  /// Performance mode removes the shaped cover, which asks for frames on its own during playback: what is left asking is
  /// the lyrics.
  fn without_shaped_cover() -> MotionGuard {
    MotionGuard::new(false, true)
  }

  /// Each style of the playback bar is chosen alone, and the two plain ones leave the bar still while the music plays.
  #[test]
  fn the_styles_of_the_playback_bar_are_apart_and_the_plain_ones_ask_for_no_frame() {
    use crate::prefs::SettingsMessage;
    use crate::prefs_visual::{VisualChoice, VisualMessage};
    let mut app = with_lyrics(SYNCED);
    app.settings.side_panel = SidePanel::Closed;
    app.settings.visual.bar_wave = false;
    app.visuals.warmup_frames = 0;
    app.splash = None;
    app.playback.is_playing = true;
    let choose = |app: &mut App, key, value: &str| {
      let message = VisualMessage::Choice(key, value.to_string());
      let effects = app.update(Message::Settings(SettingsMessage::Visual(message)));
      let saved = effects.iter().find_map(|effect| match effect {
        Effect::SaveSettings(settings) => Some(serde_json::to_value(settings).unwrap()),
        _ => None,
      });
      // The next launch reads this file.
      let read: crate::settings::NativeSettings =
        serde_json::from_value(saved.expect("written at once")).unwrap();
      (read.visual.wavy_progress, read.visual.animated_cover)
    };
    let shown = |app: &App| (app.wavy_progress_on(), app.m3_cover_on());
    let (progress, cover) = (VisualChoice::BarProgress, VisualChoice::BarCover);
    assert_eq!(shown(&app), (false, false), "by default");
    // Positions arrive, nothing moves between two of them.
    for seconds in [10, 11] {
      let position = Duration::from_secs(seconds);
      app.update(Message::Audio(riff_audio::Event::Position(position)));
      assert!(!app.playbar_needs_frames() && !app.animation_needed());
    }
    assert_eq!(app.scrub_progress(100.0, 50.0), 0.5, "straight to it");

    assert_eq!(choose(&mut app, progress, "wavy"), (true, false));
    assert_eq!(shown(&app), (true, false));
    assert!(app.playbar_needs_frames() && !app.layers_need_frames());
    assert_eq!(choose(&mut app, cover, "animated"), (true, true));
    assert_eq!(choose(&mut app, progress, "straight"), (false, true));
    assert_eq!(shown(&app), (false, true));
    assert!(!app.playbar_needs_frames() && app.layers_need_frames());

    // The performance mode comes first.
    assert_eq!(choose(&mut app, progress, "wavy"), (true, true));
    let _guard = without_shaped_cover();
    assert_eq!(shown(&app), (false, false));
    assert!(!app.animation_needed());
  }

  /// Resets the motion switches when a test ends.
  struct MotionGuard;

  impl MotionGuard {
    fn new(reduced: bool, perf: bool) -> Self {
      crate::motion::set_reduced(reduced);
      crate::motion::set_perf(perf);
      Self
    }
  }

  impl Drop for MotionGuard {
    fn drop(&mut self) {
      crate::motion::set_reduced(false);
      crate::motion::set_perf(false);
    }
  }

  #[test]
  fn the_orbits_keep_frames_when_reduced_and_stop_in_performance_mode() {
    let mut app = app();
    app.lyrics.tvk_open = true;
    app.lyrics.tvk_motion = crate::motion::TvkMotion::launched();
    // The `tvk-in` entry is finished: only the orbs still keep the rhythm (`body.perf` does not touch `tvk-in`).
    app
      .lyrics
      .tvk_motion
      .open(Instant::now() - Duration::from_secs(5));
    assert!(app.animation_needed());
    {
      let _guard = MotionGuard::new(true, false);
      assert!(
        app.animation_needed(),
        "`!important` more specific than `.force-reduced-motion *`"
      );
    }
    let _guard = MotionGuard::new(false, true);
    assert!(!app.animation_needed());
  }

  #[test]
  fn the_performance_mode_stops_the_visualizers_the_wave_and_the_shaped_cover() {
    let mut app = playing(app());
    app.settings.visual.bar_wave = true;
    app.settings.visual.wavy_progress = true;
    app.settings.visual.animated_cover = true;
    assert!(app.visualizer_visible() && app.m3_cover_on());
    let start = Instant::now();
    app.animation_tick(start, &[255; FREQ_BINS]);
    let bars = app.visuals.bar.clone();
    let _guard = MotionGuard::new(false, true);
    assert!(!app.visualizer_visible(), "the analyzer is no longer read");
    assert!(!app.m3_cover_on());
    app.animation_tick(start + Duration::from_millis(40), &[255; FREQ_BINS]);
    assert_eq!(app.visuals.bar, bars, "the bars keep their last state");
    assert!(
      !app.animation_needed(),
      "no bars, no wave, no shaped cover to animate"
    );
  }

  #[test]
  fn the_performance_mode_ticks_every_33_ms_at_most() {
    assert_eq!(PERF_TICK, Duration::from_millis(33));
    assert!(PERF_TICK > ticker::PERIOD.mul_f32(MIN_TICK));
  }

  #[test]
  fn the_analyser_is_only_needed_by_a_visible_visualizer() {
    let mut app = with_lyrics(SYNCED);
    assert!(!app.visualizer_visible(), "lyrics only");
    app.settings.visual.bar_wave = true;
    assert!(app.visualizer_visible());
    app.settings.visual.bar_wave = false;
    app.lyrics.tvk_open = true;
    assert!(app.visualizer_visible(), "full screen: always with lyrics");
    app.lyrics.tvk_open = false;
    assert!(!app.visualizer_visible());
  }

  #[test]
  fn an_active_gap_reads_the_analyser() {
    let mut app = with_lyrics("[00:00.00]♪\n[00:02.00]one");
    at_position(&mut app, 0.5);
    tick(&mut app, Instant::now());
    assert!(app.lyrics.active_gap());
    assert!(app.visualizer_visible());
    app.settings.side_panel = SidePanel::Closed;
    assert!(!app.visualizer_visible());
  }

  #[test]
  fn nothing_is_read_without_a_track() {
    let mut app = app();
    app.settings.visual.bar_wave = true;
    assert!(!app.visualizer_visible());
    assert!(!app.animation_needed());
  }

  #[test]
  fn translation_is_hidden_and_silent_unless_enabled() {
    let mut app = with_lyrics(SYNCED);
    assert!(!app.translation_available());
    assert!(app.update_lyrics(LyricsMessage::ToggleTranslate).is_empty());
    assert!(!app.lyrics.translate_on);
  }

  #[test]
  fn translation_asks_the_core_and_shows_the_lines() {
    let mut app = with_lyrics("[00:01.00]one");
    app.lyrics.translation_enabled = true;
    app.settings.visual.tr_enabled = true;
    app.settings.tr_lang = "fr".to_string();
    let effects = app.update_lyrics(LyricsMessage::ToggleTranslate);
    let Some(Effect::CoreJson {
      path,
      body: Some(body),
      ..
    }) = effects.first()
    else {
      panic!("expected: translation request");
    };
    assert_eq!(*path, "/api/translate");
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(body, json!({ "texts": ["one"], "targetLang": "fr" }));
    let height = app.lyrics.layout.boxes[0].height;
    let tag = ReplyTag::LyricsTranslated {
      token: app.lyrics.token,
    };
    app.lyrics_reply(&tag, Ok(json!({ "success": true, "translations": ["un"] })));
    assert_eq!(
      app.lyrics.translations.as_deref(),
      Some(&["un".to_string()][..])
    );
    assert!(app.lyrics.layout.boxes[0].height > height);
    app.update_lyrics(LyricsMessage::ToggleTranslate);
    assert_eq!(app.lyrics.translations, None);
  }

  #[test]
  fn a_failed_translation_is_said() {
    let mut app = with_lyrics("[00:01.00]one");
    app.lyrics.translation_enabled = true;
    app.settings.visual.tr_enabled = true;
    app.lyrics.translate_on = true;
    let tag = ReplyTag::LyricsTranslated {
      token: app.lyrics.token,
    };
    let effects = app.lyrics_reply(
      &tag,
      Ok(json!({ "success": false, "error": "DeepL API HTTP 456", "translations": [] })),
    );
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert_eq!(app.lyrics_reply(&tag, Err("x".into())).len(), 1);
    let partial = json!({ "success": true, "partial": true, "translations": ["one"] });
    assert_eq!(app.lyrics_reply(&tag, Ok(partial)).len(), 1);
    assert_eq!(
      app.lyrics.translations.as_deref(),
      Some(&["one".to_string()][..])
    );
  }

  #[test]
  fn the_editor_opens_with_the_lines_and_saves_them() {
    let mut app = with_lyrics("[00:00.00]♪\n[00:01.00]one");
    app.update_lyrics(LyricsMessage::OpenEditor);
    assert_eq!(
      app.lyrics.editor.as_ref().unwrap().0.text().trim_end(),
      "[Instrumental]\none"
    );
    let effects = app.update_lyrics(LyricsMessage::EditorSave);
    let Some(Effect::CoreJson {
      path,
      query,
      body: Some(body),
      ..
    }) = effects.first()
    else {
      panic!("expected: recording");
    };
    assert_eq!(*path, "/api/save-custom-lyrics");
    assert_eq!(query_value(query, "title"), Some("Track"));
    assert_eq!(
      serde_json::from_str::<Value>(body).unwrap(),
      json!({ "lyrics": "[Instrumental]\none" })
    );
  }

  #[test]
  fn saved_lyrics_close_the_editor_and_reload() {
    let mut app = with_lyrics("[00:01.00]one");
    app.update_lyrics(LyricsMessage::OpenEditor);
    let effects = app.lyrics_reply(
      &ReplyTag::LyricsSaved {
        success_message: "Lyrics saved successfully",
      },
      Ok(json!({ "success": true })),
    );
    assert!(app.lyrics.editor.is_none());
    assert!(
      matches!(&effects[0], Effect::Toast(message, ToastKind::Info) if message == "Lyrics saved successfully")
    );
    assert_eq!(
      lyric_request(&effects).map(|request| request.1),
      Some("/api/lyrics")
    );
  }

  #[test]
  fn a_failed_save_keeps_the_editor_open() {
    let mut app = with_lyrics("[00:01.00]one");
    app.update_lyrics(LyricsMessage::OpenEditor);
    let effects = app.lyrics_reply(
      &ReplyTag::LyricsSaved {
        success_message: "x",
      },
      Ok(json!({ "success": false, "error": "disque plein" })),
    );
    assert!(app.lyrics.editor.is_some());
    assert!(
      matches!(&effects[0], Effect::Toast(message, ToastKind::Error) if message.contains("disque plein"))
    );
  }

  #[test]
  fn sync_needs_lyrics() {
    let mut app = playing(app());
    assert!(matches!(
      app.update_lyrics(LyricsMessage::OpenSync).as_slice(),
      [Effect::Toast(..)]
    ));
    assert!(app.lyrics.sync.is_none());
  }

  #[test]
  fn sync_restarts_the_track_then_marks_lines_and_saves_an_lrc() {
    let mut app = with_lyrics("[00:01.00]one\n[00:02.00]two");
    let effects = app.update_lyrics(LyricsMessage::OpenSync);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioSeek(position) if position.is_zero()))
    );
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioPlay))
    );
    at_position(&mut app, 1.5);
    app.update_lyrics(LyricsMessage::SyncLine(0));
    at_position(&mut app, 3.25);
    assert!(app.sync_space().is_some());
    let effects = app.update_lyrics(LyricsMessage::SyncSave);
    let Some(Effect::CoreJson {
      path,
      body: Some(body),
      ..
    }) = effects.first()
    else {
      panic!("expected: recording");
    };
    assert_eq!(*path, "/api/save-custom-lyrics");
    assert_eq!(
      serde_json::from_str::<Value>(body).unwrap(),
      json!({ "lyrics": "[0:01.50]one\n[0:03.25]two" })
    );
  }

  #[test]
  fn space_toggles_playback_outside_of_sync_and_marks_inside() {
    let mut app = with_lyrics("[00:01.00]one");
    assert!(app.sync_space().is_none());
    app.update_lyrics(LyricsMessage::OpenSync);
    let was_playing = app.playback.is_playing;
    app.update(Message::Player(PlayerMessage::TogglePlay));
    assert_eq!(
      app.playback.is_playing, was_playing,
      "Space records the line"
    );
    assert_eq!(app.lyrics.sync.as_ref().unwrap().synced(), 1);
  }

  #[test]
  fn escape_closes_sync_then_editor_then_full_screen() {
    let mut app = with_lyrics("[00:01.00]one");
    app.update_lyrics(LyricsMessage::OpenTvk);
    app.update_lyrics(LyricsMessage::OpenEditor);
    app.update_lyrics(LyricsMessage::OpenSync);
    app.update(Message::Escape);
    assert!(app.lyrics.sync.is_none() && app.lyrics.editor.is_some());
    app.update(Message::Escape);
    assert!(app.lyrics.editor.is_none() && app.lyrics.tvk_open);
    app.update(Message::Escape);
    assert!(!app.lyrics.tvk_open);
  }

  #[test]
  fn the_full_screen_view_has_its_own_layout_and_gives_back_the_panel() {
    let mut app = with_lyrics(SYNCED);
    let panel = app.lyrics.layout.boxes[0].height;
    app.update_lyrics(LyricsMessage::OpenTvk);
    assert!(app.lyrics.layout.boxes[0].height > panel);
    assert!(
      app.panel_visible(),
      "Riff garde #right-panel sous .tv-karaoke"
    );
    app.update_lyrics(LyricsMessage::CloseTvk);
    assert_eq!(app.lyrics.layout.boxes[0].height, panel);
    assert!(app.panel_visible());
  }

  #[test]
  fn the_mini_window_is_remembered_and_closes_cleanly() {
    let mut app = with_lyrics(SYNCED);
    let effects = app.update_lyrics(LyricsMessage::ToggleMini);
    assert!(matches!(effects[0], Effect::OpenMini(_)));
    assert!(app.lyrics.mini_open && app.settings.visual.mini_lyrics);
    app.update_lyrics(LyricsMessage::MiniMoved(iced::Point::new(5.0, 6.0)));
    app.update_lyrics(LyricsMessage::MiniResized(Size::new(300.0, 200.0)));
    let window = app.settings.visual.mini_window;
    assert_eq!(
      (window.x, window.y, window.width, window.height),
      (5.0, 6.0, 300.0, 200.0)
    );
    let effects = app.update_lyrics(LyricsMessage::MiniOnTop);
    assert!(matches!(effects[0], Effect::MiniLevel(true)));
    let effects = app.update_lyrics(LyricsMessage::MiniClosed);
    assert!(matches!(effects[0], Effect::CloseMini));
    assert!(!app.lyrics.mini_open && !app.settings.visual.mini_lyrics);
  }

  #[test]
  fn the_mini_window_alone_needs_frames_for_the_lyrics() {
    let mut app = with_lyrics(SYNCED);
    let _guard = without_shaped_cover();
    app.settings.side_panel = SidePanel::Closed;
    assert!(!app.layers_need_frames());
    app.lyrics.mini_open = true;
    assert!(app.animation_needed());
  }

  #[test]
  fn the_mode_button_goes_between_word_and_line() {
    let mut app = with_lyrics(SYNCED);
    assert!(app.is_gradient_mode());
    assert!(app.lyrics.layout.lines[0].rows.is_empty());
    app.update_lyrics(LyricsMessage::ToggleMode);
    assert!(!app.is_gradient_mode());
    assert!(!app.lyrics.layout.lines[0].rows.is_empty());
    app.settings.visual.karaoke_words = false;
    app.update_lyrics(LyricsMessage::ToggleMode);
    assert!(
      !app.lyrics.word_mode,
      "without karaoke_words, the mode stays in lines"
    );
  }

  #[test]
  fn full_screen_and_mode_do_nothing_without_synced_lyrics() {
    let mut app = with_lyrics("plain one\nplain two");
    assert!(!app.lyrics.is_synced());
    app.update_lyrics(LyricsMessage::OpenTvk);
    assert!(!app.lyrics.tvk_open);
    let before = app.lyrics.word_mode;
    app.update_lyrics(LyricsMessage::ToggleMode);
    assert_eq!(app.lyrics.word_mode, before);
  }

  #[test]
  fn full_screen_already_open_stays_open_when_the_lyrics_lose_their_times() {
    let mut app = with_lyrics(SYNCED);
    app.update_lyrics(LyricsMessage::OpenTvk);
    assert!(app.lyrics.tvk_open);
    app.lyrics.lyrics = Some(Lyrics::parse("plain one\nplain two", false));
    app.relayout();
    assert!(app.lyrics.tvk_open);
  }

  #[test]
  fn a_user_scroll_cancels_the_animation() {
    let mut app = with_lyrics(SYNCED);
    at_position(&mut app, 5.0);
    tick(&mut app, Instant::now());
    let viewport = app.lyrics.viewport;
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: app.lyrics.last_set_offset + 1.0,
      viewport,
    });
    assert!(app.lyrics.animation.is_some(), "our own scrolling");
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: 900.0,
      viewport,
    });
    assert!(app.lyrics.animation.is_none());
  }

  #[test]
  fn the_reported_zone_is_kept_and_does_not_reset_the_active_line() {
    let mut app = with_lyrics(SYNCED);
    at_position(&mut app, 5.0);
    let start = Instant::now();
    tick(&mut app, start);
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: 0.0,
      viewport: 512.0,
    });
    assert_eq!(app.lyrics.viewport, 512.0);
    tick(&mut app, start + Duration::from_millis(16));
    assert_eq!(app.lyrics.active, Some(2));
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: 10.0,
      viewport: 512.0,
    });
    assert_eq!(app.lyrics.active, Some(2), "the same area restarts nothing");
  }

  #[test]
  fn another_surface_or_window_size_forgets_the_reported_zone() {
    let mut app = with_lyrics(SYNCED);
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: 0.0,
      viewport: 512.0,
    });
    app.update_lyrics(LyricsMessage::OpenTvk);
    assert_ne!(app.lyrics.viewport, 512.0);
    app.update_lyrics(LyricsMessage::Scrolled {
      offset: 0.0,
      viewport: 400.0,
    });
    assert_eq!(app.lyrics.viewport, 400.0);
    app.update(Message::WindowResized(Size::new(1600.0, 1000.0)));
    assert_ne!(app.lyrics.viewport, 400.0);
  }

  #[test]
  fn the_panel_needs_a_current_track() {
    let app = app();
    assert_eq!(app.playback, Playback::default());
    assert!(!app.panel_visible() && !app.panel_shown());
  }

  #[test]
  fn the_column_stays_under_full_screen() {
    let mut app = with_lyrics(SYNCED);
    app.lyrics.tvk_open = true;
    assert!(app.panel_shown(), "the panel stays shown under full screen");
  }

  #[test]
  fn under_1200_px_the_panel_is_closed_and_opens_over_the_page() {
    let mut app = with_lyrics(SYNCED);
    let resize = |app: &mut App, width| {
      app.update(Message::WindowResized(Size::new(width, 720.0)));
    };
    let lyrics = |app: &mut App| app.toggle_side(SidePanel::Lyrics);
    let kept = |app: &App| app.settings.side_panel == SidePanel::Lyrics;
    resize(&mut app, 1920.0);
    assert!(app.panel_shown() && !app.panel_floats());
    resize(&mut app, 1199.0);
    assert!(!app.panel_shown() && kept(&app));
    lyrics(&mut app);
    assert!(app.panel_shown() && kept(&app));
    app.update(Message::Escape);
    assert!(!app.panel_shown() && kept(&app));
    // A second press closes it too.
    lyrics(&mut app);
    lyrics(&mut app);
    assert!(!app.panel_shown());
    lyrics(&mut app);
    resize(&mut app, 1300.0);
    assert!(app.panel_shown(), "the column is back as it was");
    resize(&mut app, 1000.0);
    assert!(!app.panel_shown(), "the panel over the page is forgotten");
    // A closed column stays closed, whatever was opened over the page.
    resize(&mut app, 1300.0);
    lyrics(&mut app);
    resize(&mut app, 1000.0);
    lyrics(&mut app);
    assert!(app.panel_shown() && !kept(&app));
    resize(&mut app, 1300.0);
    assert!(!app.panel_shown() && !kept(&app));
  }

  #[test]
  fn one_view_replaces_the_other_in_the_same_column() {
    let mut app = with_lyrics(SYNCED);
    app.update(Message::WindowResized(Size::new(1920.0, 1080.0)));
    assert_eq!(app.side_shown(), SidePanel::Lyrics);
    for view in [SidePanel::Jam, SidePanel::Next] {
      app.toggle_side(view);
      assert_eq!(app.side_shown(), view, "one click is enough");
    }
    assert_eq!(app.settings.side_panel, SidePanel::Next);
    // The Jam is never written to disk.
    assert!(app.toggle_side(SidePanel::Jam).is_empty());
    assert_eq!(app.settings.side_panel, SidePanel::Next);
    // The view under it comes back in one click too, without a useless save: its list is only put at the current track.
    assert!(matches!(
      app.toggle_side(SidePanel::Next)[..],
      [Effect::NextUpScroll(_)]
    ));
    assert_eq!(app.side_shown(), SidePanel::Next);
  }

  #[test]
  fn closing_a_tool_closes_the_column_and_not_only_the_tool() {
    let mut app = with_lyrics(SYNCED);
    app.update(Message::WindowResized(Size::new(1920.0, 1080.0)));
    for close in [SidePanel::Jam, SidePanel::Closed] {
      app.settings.side_panel = SidePanel::Lyrics;
      app.toggle_side(SidePanel::Jam);
      app.toggle_side(close);
      assert_eq!(app.side_shown(), SidePanel::Closed, "{close:?}");
      assert_eq!(app.settings.side_panel, SidePanel::Closed);
    }
  }

  /// Whatever opens, in whatever order: the window and the column are never on screen together.
  #[test]
  fn the_audio_window_and_the_column_take_each_other_s_place() {
    let mut app = with_lyrics(SYNCED);
    let apart = |app: &App| !(app.sound_window_open() && app.panel_shown());
    for width in [1920.0, 1000.0] {
      app.update(Message::WindowResized(Size::new(width, 900.0)));
      for view in [SidePanel::Next, SidePanel::Lyrics, SidePanel::Jam] {
        if app.side_shown() != view {
          app.toggle_side(view);
        }
        assert_eq!(app.side_shown(), view, "{width}");
        app.toggle_side(SidePanel::Sound);
        assert!(app.sound_window_open() && !app.panel_shown(), "{width}");
        app.toggle_side(SidePanel::Sound);
        assert!(!app.sound_window_open(), "closed");
        assert_eq!(app.side_shown(), view, "{width}: the column is back");
        // Its button and that of another view leave the window in one click too.
        app.toggle_side(SidePanel::Sound);
        app.toggle_side(view);
        assert!(!app.sound_window_open(), "{width}: {view:?}");
        assert_eq!(app.side_shown(), view, "{width}");
        let other = if view == SidePanel::Next {
          SidePanel::Lyrics
        } else {
          SidePanel::Next
        };
        app.toggle_side(SidePanel::Sound);
        app.toggle_side(other);
        assert!(!app.sound_window_open() && app.side_shown() == other);
      }
      // A closed column stays closed.
      let shown = app.side_shown();
      app.toggle_side(shown);
      app.toggle_side(SidePanel::Sound);
      app.toggle_side(SidePanel::Sound);
      assert!(!app.panel_shown(), "{width}");
    }
    // A wide window brings its column back, a track opens it: not beside the audio window.
    app.settings.side_panel = SidePanel::Lyrics;
    app.toggle_side(SidePanel::Sound);
    app.update(Message::WindowResized(Size::new(1920.0, 900.0)));
    assert!(app.sound_window_open() && apart(&app));
    // Back, a paused track has its lyrics at their line, not at their top.
    app.lyrics.position = 0.0;
    app.lyrics.offset = 12.0;
    app.update(Message::Escape);
    assert_eq!(app.side_shown(), SidePanel::Lyrics);
    assert_ne!(app.lyrics.offset, 12.0);
    app.toggle_side(SidePanel::Sound);
    let current = app.player.current.take();
    app.player.current = current;
    assert!(apart(&app));
    // Neither under the expanded player.
    app.update(Message::Ui(crate::ui::UiMessage::ExpandPlayer));
    assert!(!app.sound_window_open());
    app.toggle_side(SidePanel::Sound);
    assert!(!app.sound_window_open() && app.seen_view() == SidePanel::Sound);
  }

  #[test]
  fn without_a_track_the_column_only_opens_on_the_jam() {
    let mut app = app();
    for view in [SidePanel::Next, SidePanel::Lyrics] {
      app.toggle_side(view);
      assert_eq!(app.side_shown(), SidePanel::Closed);
    }
    let kept = app.settings.side_panel;
    app.toggle_side(SidePanel::Sound);
    assert!(app.sound_window_open());
    app.toggle_side(SidePanel::Jam);
    assert_eq!(app.side_shown(), SidePanel::Jam);
    app.toggle_side(SidePanel::Closed);
    assert_eq!(app.side_shown(), SidePanel::Closed);
    assert_eq!(app.settings.side_panel, kept);
  }

  #[test]
  fn escape_closes_a_tool_opened_over_a_narrow_page_only() {
    let mut app = with_lyrics(SYNCED);
    app.update(Message::WindowResized(Size::new(1000.0, 720.0)));
    app.toggle_side(SidePanel::Jam);
    app.update(Message::Escape);
    assert!(!app.panel_shown());
    app.update(Message::WindowResized(Size::new(1920.0, 1080.0)));
    app.toggle_side(SidePanel::Jam);
    app.update(Message::Escape);
    assert_eq!(app.side_shown(), SidePanel::Jam);
  }

  #[test]
  fn the_next_up_view_asks_for_no_frame_for_the_lyrics() {
    let mut app = with_lyrics(SYNCED);
    let _guard = without_shaped_cover();
    app.visuals.warmup_frames = 0;
    app.settings.visual.bar_wave = false;
    app.playback.is_playing = true;
    assert!(app.animation_needed(), "the lyrics follow the track");
    app.toggle_side(SidePanel::Next);
    app.ui.panel_controls.visible = false;
    assert!(!app.layers_need_frames());
  }

  #[test]
  fn the_lyrics_view_opens_on_the_active_line_even_when_paused() {
    let mut app = with_lyrics(SYNCED);
    app.lyrics.layout.boxes[1].top = app.lyrics.viewport * 2.0;
    app.playback.position = Duration::from_secs_f64(3.5);
    app.toggle_side(SidePanel::Next);
    let effects = app.toggle_side(SidePanel::Lyrics);
    assert!(app.lyrics.active.is_some());
    assert_eq!(app.lyrics.offset, app.lyrics.last_set_offset);
    assert_eq!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::LyricsScroll(_))),
      app.lyrics.offset > 0.0
    );
  }

  #[test]
  fn the_panel_controls_follow_the_pointer_like_riff() {
    use crate::theme::tokens::right_panel::{CONTROLS_AFTER_LEAVE, CONTROLS_AFTER_MOVE};
    let mut app = app();
    assert!(!app.ui.panel_controls.visible);
    let effects = app.update_ui(UiMessage::PanelMoved);
    let [Effect::PanelControlsTimer(first, delay)] = effects.as_slice() else {
      panic!("expected a deadline: {effects:?}");
    };
    assert!(app.ui.panel_controls.visible);
    assert_eq!(*delay, CONTROLS_AFTER_MOVE);
    // One more movement starts no other timer.
    assert!(app.update_ui(UiMessage::PanelMoved).is_empty());
    // Deadline reached during a recent movement: the panel waits for the rest of the delay.
    let effects = app.update_ui(UiMessage::PanelControlsDue(*first));
    assert!(matches!(
      effects.as_slice(),
      [Effect::PanelControlsTimer(generation, rest)] if generation == first && *rest <= CONTROLS_AFTER_MOVE
    ));
    assert!(app.ui.panel_controls.visible);
    // Exit: 350 ms, and the old deadline no longer counts.
    let effects = app.update_ui(UiMessage::PanelLeft);
    let [Effect::PanelControlsTimer(second, delay)] = effects.as_slice() else {
      panic!("expected a deadline: {effects:?}");
    };
    assert_eq!(*delay, CONTROLS_AFTER_LEAVE);
    assert!(second > first);
    assert!(
      app
        .update_ui(UiMessage::PanelControlsDue(*first))
        .is_empty()
    );
    assert!(app.ui.panel_controls.visible);
    assert!(
      app
        .update_ui(UiMessage::PanelControlsDue(*second))
        .is_empty()
    );
    assert!(!app.ui.panel_controls.visible);
  }

  #[test]
  fn opening_the_panel_shows_its_controls_for_a_moment() {
    let mut app = with_lyrics(SYNCED);
    app.toggle_side(SidePanel::Lyrics);
    let effects = app.toggle_side(SidePanel::Lyrics);
    assert!(app.ui.panel_controls.visible);
    assert!(matches!(
      effects.as_slice(),
      [Effect::SaveSettings(_), Effect::PanelControlsTimer(..)]
    ));
  }
}
