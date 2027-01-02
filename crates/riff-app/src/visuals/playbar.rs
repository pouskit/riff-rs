//! Playbar animations: play/pause button (width, radius), icon that transforms, wave phase and tracking
//! of the progress bar. Everything is computed from the `App` clock (`App::now`): the views never read the time.

use crate::app::App;
use crate::theme::tokens::playbar as bar;
use crate::visuals::state::bezier_ease;
use crate::widgets::ticker::TickerState;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::{Color, Point, Rectangle, Renderer, Theme, Vector, mouse};
use std::f32::consts::TAU;
use std::time::{Duration, Instant};

/// Gap under which two values of a transition are the same.
const EPSILON: f32 = 1e-4;

/// CSS `transition` of a scalar value, from the displayed value when the target changes. If the target returns to the start value
/// of a running transition (back and forth), the duration is shortened as CSS Transitions 1 does ("reversing shortening factor").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transition {
  from: f32,
  to: f32,
  start: Instant,
  /// Duration of the running transition (shortened after a reversal).
  duration: Duration,
  /// Duration of `transition-duration`.
  base: Duration,
  curve: [f32; 4],
  /// Shortening factor of the running transition (1 when not reversed).
  factor: f32,
  /// "Reversing-adjusted start value": value whose return triggers a shortening.
  adjusted_start: f32,
}

impl Transition {
  /// Transition finished, at rest on `value`.
  #[must_use]
  pub fn rest(value: f32, millis: u64, curve: [f32; 4], now: Instant) -> Self {
    Self {
      from: value,
      to: value,
      start: now,
      duration: Duration::from_millis(millis),
      base: Duration::from_millis(millis),
      curve,
      factor: 1.0,
      adjusted_start: value,
    }
  }

  fn linear(&self, now: Instant) -> f32 {
    let duration = self.duration.as_secs_f32();
    if duration <= 0.0 {
      return 1.0;
    }
    now.saturating_duration_since(self.start).as_secs_f32() / duration
  }

  /// Progress after the transition curve (can exceed 1 with an overshooting curve).
  fn eased(&self, now: Instant) -> f32 {
    bezier_ease(self.curve, self.linear(now))
  }

  /// Value displayed at `now`.
  #[must_use]
  pub fn value(&self, now: Instant) -> f32 {
    self.from + (self.to - self.from) * self.eased(now)
  }

  /// The transition has not reached its end.
  #[must_use]
  pub fn running(&self, now: Instant) -> bool {
    (self.to - self.from).abs() > EPSILON && self.linear(now) < 1.0
  }

  /// New target at `now`: starts again from the displayed value.
  pub fn retarget(&mut self, to: f32, now: Instant) {
    if (to - self.to).abs() < EPSILON {
      return;
    }
    let current = self.value(now);
    let reversing = self.running(now) && (to - self.adjusted_start).abs() < EPSILON;
    let factor = if reversing {
      (self.eased(now) * self.factor + (1.0 - self.factor))
        .abs()
        .clamp(0.0, 1.0)
    } else {
      1.0
    };
    self.adjusted_start = if reversing { self.to } else { current };
    self.from = current;
    self.to = to;
    self.start = now;
    self.duration = self.base.mul_f32(factor);
    self.factor = factor;
  }
}

/// Play/pause button: width and radius (jelly, 200 ms) and icon shape (400 ms), from 0 (playing) to 1 (pause, `.playing` class).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayButton {
  state: Option<ButtonState>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ButtonState {
  playing: bool,
  jelly: Transition,
  morph: Transition,
}

/// Button look at an instant, in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayPose {
  pub width: f32,
  pub radius: f32,
  /// Icon shape during its transformation (0 = play, 1 = pause); `None` at rest: the SVG icon is shown as is.
  pub morph: Option<f32>,
}

impl PlayButton {
  /// Follows the `.playing` state of the button. The first observed state is not animated. True if the state changed.
  pub fn track(&mut self, playing: bool, now: Instant) -> bool {
    let target = if playing { 1.0 } else { 0.0 };
    match &mut self.state {
      None => {
        self.state = Some(ButtonState {
          playing,
          jelly: Transition::rest(target, bar::PLAY_JELLY_MS, bar::PLAY_JELLY_CURVE, now),
          morph: Transition::rest(target, bar::PLAY_MORPH_MS, bar::PLAY_MORPH_CURVE, now),
        });
        false
      }
      Some(state) if state.playing != playing => {
        state.playing = playing;
        state.jelly.retarget(target, now);
        state.morph.retarget(target, now);
        true
      }
      Some(_) => false,
    }
  }

  /// Button look when the view shows the `playing` state. If the tracker did not see this state (state set without going through `update`),
  /// the button is at rest on `playing`.
  #[must_use]
  pub fn pose(&self, playing: bool, now: Instant) -> PlayPose {
    let rest = if playing { 1.0 } else { 0.0 };
    let (jelly, morph) = match &self.state {
      Some(state) if state.playing == playing => (
        state.jelly.value(now),
        state.morph.running(now).then(|| state.morph.value(now)),
      ),
      _ => (rest, None),
    };
    // `a * (1 - t) + b * t` gives `a` and `b` exactly at the ends (no one-ulp gap at rest).
    let mix = |paused: f32, playing: f32| paused * (1.0 - jelly) + playing * jelly;
    let width = mix(bar::PLAY_WIDTH_PAUSED, bar::PLAY_WRAPPER_WIDTH);
    let radius = mix(bar::PLAY_RADIUS_PAUSED, bar::PLAY_RADIUS_PLAYING);
    PlayPose {
      width,
      // The computed radius is not bounded by CSS, the rendering reduces it to half of the smaller side.
      radius: radius.clamp(0.0, width.min(bar::PLAY_HEIGHT) / 2.0),
      morph,
    }
  }

  /// A button transition is running.
  #[must_use]
  pub fn animating(&self, now: Instant) -> bool {
    self
      .state
      .is_some_and(|state| state.jelly.running(now) || state.morph.running(now))
  }
}

/// Wave phase `scrubPhase`: advances at 3.5 rad/s during playback, frozen when paused, never reset by a track change or
/// a search. It is computed from the resume instant, not from a frame counter.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wave {
  /// Phase in radians at the last resume or pause. The first observed state takes it from the position (at launch: 0, like Riff).
  base: Option<f64>,
  /// Instant of the current resume.
  since: Option<Instant>,
}

impl Wave {
  /// Wave while playing since `since`, at phase `phase` (radians) at that instant.
  #[must_use]
  pub fn running(phase: f32, since: Instant) -> Self {
    Self {
      base: Some(f64::from(phase)),
      since: Some(since),
    }
  }

  /// Wave while paused at phase `phase` (radians).
  #[must_use]
  pub fn frozen(phase: f32) -> Self {
    Self {
      base: Some(f64::from(phase)),
      since: None,
    }
  }

  /// Follows the playback state at the real instant `at`.
  pub fn track(&mut self, playing: bool, position: f32, at: Instant) {
    let base = *self
      .base
      .get_or_insert_with(|| f64::from((position * bar::WAVE_RATE as f32) % TAU));
    match (playing, self.since) {
      (true, None) => self.since = Some(at),
      (false, Some(since)) => {
        let elapsed = at.saturating_duration_since(since).as_secs_f64();
        self.base = Some((base + bar::WAVE_RATE * elapsed) % f64::from(TAU));
        self.since = None;
      }
      _ => {}
    }
  }

  /// Wave phase at `now`, in radians in `[0, 2π)`. `position` is used as long as the tracker has observed nothing.
  #[must_use]
  pub fn phase(&self, now: Instant, position: f32) -> f32 {
    let Some(base) = self.base else {
      return (position * bar::WAVE_RATE as f32) % TAU;
    };
    let elapsed = self.since.map_or(0.0, |since| {
      now.saturating_duration_since(since).as_secs_f64()
    });
    if elapsed <= 0.0 {
      return base as f32;
    }
    ((base + bar::WAVE_RATE * elapsed) % f64::from(TAU)) as f32
  }
}

/// Position tracking of the bar: `scrubProgress += (target - scrubProgress) * min(1, dt * k)`, `k` = 45, or 32
/// during a drag. Riff advances this lerp at each frame: at 60 frames per second it leaves `1 - k/60` of the gap per frame. The exponential approach
/// with the same time constant, `exp(-r * dt)` with `r = -60 * ln(1 - k/60)`, gives the same value at each frame of 1/60 s
/// and no longer depends on the frame rate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Follow {
  state: Option<FollowState>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FollowState {
  value: f32,
  target: f32,
  at: Instant,
  rate: f32,
  /// Tracked title: a new title resets the tracking to the target (`scrubProgress = 0`).
  key: u64,
}

/// Constant of the exponential approach equivalent to `lerp(dt * k)` at 60 frames per second.
#[must_use]
pub fn follow_rate(k: f32) -> f32 {
  let hz = bar::SCRUB_FOLLOW_REFERENCE_HZ;
  -hz * (1.0 - (k / hz).min(1.0 - 1e-6)).ln()
}

impl FollowState {
  fn at(&self, now: Instant) -> f32 {
    let elapsed = now.saturating_duration_since(self.at).as_secs_f32();
    self.target + (self.value - self.target) * (-self.rate * elapsed).exp()
  }
}

impl Follow {
  /// New target at the real instant `at`.
  pub fn track(&mut self, target: f32, dragging: bool, key: u64, at: Instant) {
    let k = if dragging {
      bar::SCRUB_FOLLOW_RATE_DRAG
    } else {
      bar::SCRUB_FOLLOW_RATE
    };
    let value = match &self.state {
      Some(state) if state.key == key => state.at(at),
      _ => target,
    };
    self.state = Some(FollowState {
      value,
      target,
      at,
      rate: follow_rate(k),
      key,
    });
  }

  /// Progress displayed at `now` for the target `target`. A target the tracker has not seen is displayed as is.
  #[must_use]
  pub fn value(&self, now: Instant, target: f32) -> f32 {
    match &self.state {
      Some(state) if (state.target - target).abs() < 1e-6 => state.at(now),
      _ => target,
    }
  }

  /// The displayed progress has not reached the target (less than 0.06 px over 600 px).
  #[must_use]
  pub fn settling(&self, now: Instant) -> bool {
    self
      .state
      .is_some_and(|state| (state.at(now) - state.target).abs() > 1e-4)
  }
}

/// Longest time, in seconds, the bar runs ahead of the engine, which tells its position about four times per second.
const MAX_AHEAD: f32 = 0.4;
/// Step back, in seconds, under which the bar waits for the playback instead of moving back. Above [`MAX_AHEAD`]: a bar
/// that ran ahead never comes back.
const MAX_HOLD: f32 = 0.5;
/// Pixels the end of the line moves between two redraws: less cannot be seen.
const GLIDE_STEP: f32 = 0.25;

/// Last position told by the engine, and the real instant it came.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PlaybackClock {
  position: f32,
  /// The sound advances: playing, neither loading nor buffering.
  moving: bool,
  key: u64,
  at: Instant,
}

/// What a bar needs to move by itself between two positions of the engine, without a message: the view is not rebuilt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glide {
  clock: PlaybackClock,
  duration: f32,
  /// Seconds of the track played per second.
  rate: f32,
  /// Shortest time between two redraws.
  frame: Duration,
}

impl Glide {
  /// Position of the playback at the real instant `now`, in seconds.
  fn position(&self, now: Instant) -> f32 {
    if !self.clock.moving {
      return self.clock.position;
    }
    let elapsed = now.saturating_duration_since(self.clock.at).as_secs_f32();
    self.clock.position + elapsed.min(MAX_AHEAD) * self.rate
  }
}

/// Position shown by a bar that glides, kept in the state of its canvas.
#[derive(Debug, Clone, Copy, Default)]
pub struct GlideState {
  shown: Option<f32>,
  clock: TickerState,
}

impl GlideState {
  /// A redraw at `now` of a bar whose whole track spans `width` pixels. Returns when the next one is worth it.
  pub fn redraw(&mut self, glide: Option<&Glide>, width: f32, now: Instant) -> Option<Instant> {
    let Some(glide) = glide else {
      self.shown = None;
      return None;
    };
    let position = glide.position(now);
    let hold = 0.0..MAX_HOLD * glide.rate.max(1.0);
    let held = self
      .shown
      .filter(|shown| hold.contains(&(shown - position)));
    self.shown = held.or_else(|| glide.clock.moving.then_some(position));
    let speed = width * glide.rate / glide.duration;
    let moves = glide.clock.moving && speed.is_finite() && speed > 0.0;
    moves.then(|| {
      // A very long track: the next position of the engine comes first anyway.
      let step = Duration::from_secs_f32((GLIDE_STEP / speed).min(1.0));
      self.clock.deadline(now, step.max(glide.frame))
    })
  }

  /// Share of the track to draw; `still`: the one of the view, for a bar that does not glide.
  #[must_use]
  pub fn progress(&self, duration: f32, still: f32) -> f32 {
    self
      .shown
      .map_or(still, |shown| scrub_target(duration, shown))
  }
}

/// Input values of the tracker, read from `App` after each message.
#[derive(Debug, Clone, Copy)]
pub struct BarInput {
  /// The button has the `.playing` look: playing, or waiting for loading.
  pub button_playing: bool,
  pub playing: bool,
  /// The sound advances: playing, neither loading nor buffering.
  pub moving: bool,
  pub position: f32,
  pub progress: f32,
  pub dragging: bool,
  pub key: u64,
}

/// Playbar animations.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BarMotion {
  pub button: PlayButton,
  pub wave: Wave,
  pub scrub: Follow,
  clock: Option<PlaybackClock>,
}

impl BarMotion {
  /// Follows the bar state at the real instant `at`. True if the button changed look: the `App` clock must then advance to `at`.
  pub fn track(&mut self, input: &BarInput, at: Instant) -> bool {
    self.wave.track(input.playing, input.position, at);
    let clock = PlaybackClock {
      position: input.position,
      moving: input.moving,
      key: input.key,
      at,
    };
    if self
      .clock
      .is_none_or(|last| PlaybackClock { at, ..last } != clock)
    {
      self.clock = Some(clock);
    }
    self
      .scrub
      .track(input.progress, input.dragging, input.key, at);
    self.button.track(input.button_playing, at)
  }
}

/// Track duration and displayed position (the preview of a running search, otherwise playback), in seconds.
#[must_use]
pub fn scrub_extent(app: &App) -> (f32, f32) {
  if let Some((position, duration)) = app.blind_clock() {
    return (duration.as_secs_f32(), position.as_secs_f32());
  }
  let duration = app
    .playback
    .duration
    .map(|duration| duration.as_secs_f32())
    .or_else(|| {
      app
        .player
        .current
        .as_ref()
        .and_then(|track| track.duration)
        .map(|duration| duration as f32)
    })
    .unwrap_or(0.0);
  let position = app.playback.position.as_secs_f32();
  let shown = app
    .ui
    .seek_preview
    .unwrap_or(position)
    .min(duration.max(0.001));
  (duration, shown)
}

/// Share of the track reached by `shown` (`targetProgress`).
#[must_use]
pub fn scrub_target(duration: f32, shown: f32) -> f32 {
  if duration > 0.0 {
    (shown / duration).clamp(0.0, 1.0)
  } else {
    0.0
  }
}

impl App {
  /// Tracker inputs for the current state of the bar.
  fn bar_input(&self) -> BarInput {
    let (duration, shown) = scrub_extent(self);
    BarInput {
      button_playing: self.playback.is_playing || self.player.loading || self.playback.buffering,
      playing: self.playback.is_playing,
      moving: self.sound_moves(),
      position: self.playback.position.as_secs_f32(),
      progress: scrub_target(duration, shown),
      dragging: self.ui.seek_preview.is_some(),
      key: self.player.token,
    }
  }

  fn sound_moves(&self) -> bool {
    self.playback.is_playing && !self.player.loading && !self.playback.buffering
  }

  /// What lets the bar glide; `None` while it shows something else than the playback, and when nothing would see it.
  #[must_use]
  pub fn scrub_glide(&self) -> Option<Glide> {
    if crate::motion::perf()
      || self.is_minimized()
      || self.ui.seek_preview.is_some()
      || self.blind_clock().is_some()
    {
      return None;
    }
    // A state set without going through `update` is shown as is.
    let clock = self.playbar_motion.clock.filter(|clock| {
      clock.position == self.playback.position.as_secs_f32() && clock.moving == self.sound_moves()
    })?;
    Some(Glide {
      clock,
      duration: scrub_extent(self).0,
      rate: crate::system::bridge::discord_rate(self) as f32,
      frame: self.frame_period(),
    })
  }

  /// Share of the track played at `App::now`, for the ring of the cover, which moves with the animations.
  #[must_use]
  pub fn ring_progress(&self) -> f32 {
    let duration = self
      .playback
      .duration
      .map_or(0.0, |duration| duration.as_secs_f32());
    let position = self
      .scrub_glide()
      .map_or(self.playback.position.as_secs_f32(), |glide| {
        glide.position(self.now)
      });
    scrub_target(duration, position)
  }

  /// Dates the look changes of the playbar (see `BarMotion::track`).
  pub(crate) fn track_playbar(&mut self) {
    let at = Instant::now();
    let input = self.bar_input();
    if self.playbar_motion.track(&input, at) {
      self.now = at;
    }
  }

  /// Bar progress displayed at `App::now`, tracking of the position included; straight to the position on a straight line.
  #[must_use]
  pub fn scrub_progress(&self, duration: f32, shown: f32) -> f32 {
    if !self.wavy_progress_on() {
      return scrub_target(duration, shown);
    }
    self
      .playbar_motion
      .scrub
      .value(self.now, scrub_target(duration, shown))
  }

  /// Wave phase at `App::now`.
  #[must_use]
  pub fn wave_phase(&self) -> f32 {
    self
      .playbar_motion
      .wave
      .phase(self.now, self.playback.position.as_secs_f32())
  }
}

/// Points of the two paths of `#play-icon`: play, then pause. Same structure
/// (four points, closed path), so `d` interpolates point by point.
const PLAY_PATHS: [[(f32, f32); 4]; 2] = [
  [(8.8, 5.8), (13.5, 8.8), (13.5, 15.2), (8.8, 18.2)],
  [(13.5, 8.8), (18.0, 12.0), (18.0, 12.0), (13.5, 15.2)],
];
const PAUSE_PATHS: [[(f32, f32); 4]; 2] = [
  [(6.8, 5.8), (9.2, 5.8), (9.2, 18.2), (6.8, 18.2)],
  [(14.8, 5.8), (17.2, 5.8), (17.2, 18.2), (14.8, 18.2)],
];

/// Points of the two paths when `d` is at the `morph` share from play (0) to pause (1).
#[must_use]
pub fn morph_points(morph: f32) -> [[(f32, f32); 4]; 2] {
  let mut out = PLAY_PATHS;
  for (path, (play, pause)) in out.iter_mut().zip(PLAY_PATHS.iter().zip(&PAUSE_PATHS)) {
    for (point, (from, to)) in path.iter_mut().zip(play.iter().zip(pause)) {
      *point = (
        from.0 + (to.0 - from.0) * morph,
        from.1 + (to.1 - from.1) * morph,
      );
    }
  }
  out
}

/// Play/pause icon being transformed: two filled paths with a 1.6 round stroke, `currentColor`.
pub struct MorphIcon {
  pub morph: f32,
  pub color: Color,
  /// Side of the SVG in screen pixels (22 CSS px).
  pub size: f32,
}

impl<Message> canvas::Program<Message> for MorphIcon {
  type State = ();

  fn draw(
    &self,
    _state: &(),
    renderer: &Renderer,
    _theme: &Theme,
    bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    let mut frame = Frame::new(renderer, bounds.size());
    // The 22 px SVG stays centered in its cell when `size` shrinks (scale 0.65 during the wait).
    frame.translate(Vector::new(
      (bounds.width - self.size) / 2.0,
      (bounds.height - self.size) / 2.0,
    ));
    frame.scale(self.size / bar::PLAY_ICON_VIEW_BOX);
    for points in morph_points(self.morph) {
      let path = Path::new(|builder| {
        builder.move_to(Point::new(points[0].0, points[0].1));
        for point in &points[1..] {
          builder.line_to(Point::new(point.0, point.1));
        }
        builder.close();
      });
      frame.fill(&path, self.color);
      frame.stroke(
        &path,
        Stroke::default()
          .with_color(self.color)
          .with_width(bar::PLAY_ICON_STROKE)
          .with_line_cap(LineCap::Round)
          .with_line_join(LineJoin::Round),
      );
    }
    vec![frame.into_geometry()]
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
  }

  fn jelly(now: Instant) -> Transition {
    Transition::rest(0.0, bar::PLAY_JELLY_MS, bar::PLAY_JELLY_CURVE, now)
  }

  #[test]
  fn the_jelly_curve_overshoots_and_settles() {
    let curve = bar::PLAY_JELLY_CURVE;
    let peak = (1..100)
      .map(|step| bezier_ease(curve, step as f32 / 100.0))
      .fold(0.0_f32, f32::max);
    assert!(peak > 1.05 && peak < 1.15, "{peak}");
    assert_eq!(
      (bezier_ease(curve, 0.0), bezier_ease(curve, 1.0)),
      (0.0, 1.0)
    );
    // Value computed by hand: s = 0.5 gives x = 0.605 and y = 1.04.
    let x =
      |s: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * 0.34 + 3.0 * (1.0 - s) * s * s * 0.64 + s * s * s;
    let y = |s: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * 1.56 + 3.0 * (1.0 - s) * s * s + s * s * s;
    assert!((bezier_ease(curve, x(0.5)) - y(0.5)).abs() < 0.01);
  }

  #[test]
  fn the_button_width_follows_the_measured_jelly_between_play_and_pause() {
    // `10-lecture-pause/samples.json`, from 70 to 48 px: 64.15 px at 67.3 ms, 62.40 at 71.5, 52.99 at 100.7, 47.40 at 134, dip of 46.02 at
    // 183.9 ms, 48 at 254.8 ms. The CSS starts 55 ms after the trigger (injection latency: total gap of 0.3 px on these 5 points
    // for 55 ms, 5.5 px for 50 ms and 4 px for 58 ms). Width = 48 + 22 s.
    let t0 = Instant::now();
    let mut transition = Transition::rest(1.0, bar::PLAY_JELLY_MS, bar::PLAY_JELLY_CURVE, t0);
    transition.retarget(0.0, t0);
    let width = |at: u64| 48.0 + 22.0 * transition.value(t0 + ms(at));
    assert!((width(0) - 70.0).abs() < 1e-3);
    let trough = (0..=200).map(&width).fold(f32::MAX, f32::min);
    assert!(trough < 46.5 && trough > 45.5, "{trough}");
    assert!((width(200) - 48.0).abs() < 1e-3);
    assert!((width(400) - 48.0).abs() < 1e-3);
    for (measured_at, measured) in [
      (67.3, 64.15),
      (71.5, 62.40),
      (100.7, 52.99),
      (134.0, 47.40),
      (183.9, 46.02),
    ] {
      let at = (measured_at - 55.0_f32).round() as u64;
      assert!(
        (width(at) - measured).abs() < 0.5,
        "{measured_at} ms : {}",
        width(at)
      );
    }
  }

  #[test]
  fn the_radius_goes_beyond_its_target_like_the_measure() {
    // Measured radius: 24 -> 18 gives 24.54 at the width dip (jelly), radius = 24 - 6 s.
    let now = Instant::now();
    let mut state = PlayButton::default();
    assert!(!state.track(true, now));
    assert!(state.track(false, now));
    let css = |value: f32| value / crate::theme::tokens::ZOOM;
    let radius = |at: u64| css(state.pose(false, now + ms(at)).radius);
    assert!((radius(0) - 18.0).abs() < 1e-3);
    assert!((radius(300) - 24.0).abs() < 1e-3);
    // At the width dip (46 px) the rendering bounds the computed radius (24.5) to half the side: 23 px.
    let trough = state.pose(false, now + ms(128));
    assert!(trough.radius <= trough.width / 2.0 + 1e-3);
    assert!(
      (css(trough.width) - 46.0).abs() < 0.2,
      "{}",
      css(trough.width)
    );
    assert!(
      (css(trough.radius) - 23.0).abs() < 0.1,
      "{}",
      css(trough.radius)
    );
    // Pause to play: the radius goes under 18 (17.4 measured at 1405 ms).
    let mut back = PlayButton::default();
    back.track(false, now);
    back.track(true, now);
    let narrowest = (0..=200)
      .map(|at| css(back.pose(true, now + ms(at)).radius))
      .fold(f32::MAX, f32::min);
    assert!((narrowest - 17.41).abs() < 0.1, "{narrowest}");
  }

  #[test]
  fn the_first_state_is_not_animated_and_rest_has_no_morph() {
    let now = Instant::now();
    let mut state = PlayButton::default();
    assert!(!state.track(true, now));
    let pose = state.pose(true, now);
    assert_eq!(pose.morph, None);
    assert!((pose.width - bar::PLAY_WRAPPER_WIDTH).abs() < 1e-3);
    assert!(!state.animating(now));
    // A state the tracker has not seen is displayed at rest.
    let paused = state.pose(false, now);
    assert!((paused.width - bar::PLAY_WIDTH_PAUSED).abs() < 1e-3);
    assert_eq!(paused.morph, None);
  }

  #[test]
  fn the_icon_morph_interpolates_the_points_over_400_ms() {
    // `10-lecture-pause/samples.json`: at 67.3 ms point 1 of path 1 is (6.81964 ; 5.8), i.e. 0.0098 of the 2 px course.
    let now = Instant::now();
    let mut state = PlayButton::default();
    state.track(true, now);
    assert!(state.track(false, now));
    assert!(state.animating(now + ms(100)));
    assert!(state.animating(now + ms(399)));
    assert!(!state.animating(now + ms(401)));
    let morph = |at: u64| state.pose(false, now + ms(at)).morph;
    // Play to pause starts from pause (1) toward play (0).
    assert!(morph(0).is_some_and(|value| (value - 1.0).abs() < 1e-3));
    let mid = morph(100).expect("en cours");
    assert!(mid > 0.0 && mid < 1.0);
    // Measured abscissa of the first point of path 1 (6.8 to 8.8): the CSS starts 55 ms after the trigger.
    for (measured_at, measured) in [
      (67.3, 6.81964),
      (100.7, 7.22837),
      (134.0, 7.78993),
      (250.7, 8.54275),
      (379.8, 8.77362),
    ] {
      let at = (measured_at - 55.0_f32).round() as u64;
      let x = morph_points(morph(at).expect("en cours"))[0][0].0;
      assert!((x - measured).abs() < 0.01, "{measured_at} ms : {x}");
    }
    let points = morph_points(0.0);
    assert_eq!(points[0][0], (8.8, 5.8));
    assert_eq!(points[1][1], (18.0, 12.0));
    let pause = morph_points(1.0);
    assert_eq!(pause[0][0], (6.8, 5.8));
    assert_eq!(pause[1][2], (17.2, 18.2));
    let half = morph_points(0.5);
    assert!((half[0][0].0 - 7.8).abs() < 1e-5 && (half[0][1].0 - 11.35).abs() < 1e-5);
  }

  #[test]
  fn a_click_during_the_animation_restarts_from_the_displayed_value() {
    let t0 = Instant::now();
    let mut transition = jelly(t0);
    transition.retarget(1.0, t0);
    let before = transition.value(t0 + ms(60));
    assert!(before > 0.0 && before < 1.5);
    // Target different from the start: not a reversal (start at 0, new target 2).
    transition.retarget(2.0, t0 + ms(60));
    assert!((transition.value(t0 + ms(60)) - before).abs() < 1e-4);
    assert_eq!(transition.duration, ms(200));
  }

  #[test]
  fn reversing_shortens_the_duration_like_css_transitions() {
    let t0 = Instant::now();
    let mut transition = Transition::rest(0.0, 400, [0.0, 0.0, 1.0, 1.0], t0);
    transition.retarget(1.0, t0);
    // Linear: at 100 ms the value is 0.25; the return to 0 lasts 400 * 0.25 = 100 ms.
    transition.retarget(0.0, t0 + ms(100));
    assert!(transition.duration.abs_diff(ms(100)) < Duration::from_micros(100));
    assert!((transition.value(t0 + ms(100)) - 0.25).abs() < 1e-4);
    assert!(transition.value(t0 + ms(150)) < 0.2);
    assert!(transition.value(t0 + ms(200)).abs() < 1e-4);
    // After a reversal, a new forward pass is shortened by the cumulated factor: 0.5 * 0.25 + 0.75 = 0.875.
    transition.retarget(1.0, t0 + ms(150));
    assert!(
      (transition.factor - 0.875).abs() < 1e-3,
      "{}",
      transition.factor
    );
  }

  #[test]
  fn the_wave_advances_only_while_playing_and_resumes_where_it_stopped() {
    let t0 = Instant::now();
    let mut wave = Wave::default();
    wave.track(true, 0.0, t0);
    let phase = |wave: &Wave, at: u64| wave.phase(t0 + ms(at), 0.0);
    assert!(phase(&wave, 0).abs() < 1e-6);
    assert!((phase(&wave, 1000) - 3.5).abs() < 1e-4);
    // 3,5 rad/s : un tour (2π) en 1,795 s.
    assert!((phase(&wave, 2000) - (7.0 - TAU)).abs() < 1e-4);
    wave.track(false, 0.0, t0 + ms(1000));
    assert!((phase(&wave, 5000) - 3.5).abs() < 1e-4);
    wave.track(true, 0.0, t0 + ms(5000));
    assert!((phase(&wave, 5500) - (3.5 + 1.75)).abs() < 1e-4);
  }

  fn glide(position: f32, moving: bool, at: Instant) -> Glide {
    Glide {
      clock: PlaybackClock {
        position,
        moving,
        key: 1,
        at,
      },
      duration: 30.0,
      rate: 1.0,
      frame: crate::widgets::ticker::PERIOD,
    }
  }

  /// A 30 s track on a 480 px line, positions of the engine every 250 ms, one of them late and one a bit behind: the
  /// line never jumps nor comes back.
  #[test]
  fn the_line_glides_between_two_positions_of_the_engine() {
    let t0 = Instant::now();
    let mut state = GlideState::default();
    let told = [
      (0, 10.0),
      (250, 10.25),
      (530, 10.5),
      (750, 10.72),
      (1000, 11.0),
    ];
    let mut last = None::<f32>;
    for at in (0..1200).step_by(17) {
      let (since, position) = *told.iter().rfind(|(from, _)| *from <= at).unwrap();
      let bar = glide(position, true, t0 + ms(since));
      let now = t0 + ms(at);
      assert!(state.redraw(Some(&bar), 480.0, now).is_some());
      let x = state.progress(30.0, 0.0) * 480.0;
      if let Some(last) = last {
        assert!((0.0..0.9).contains(&(x - last)), "{at} ms: {last} then {x}");
      }
      last = Some(x);
    }
    assert!((last.unwrap() - 11.19 / 30.0 * 480.0).abs() < 1.0);
  }

  #[test]
  fn the_line_asks_for_the_redraws_it_needs_and_no_more() {
    let t0 = Instant::now();
    let next = |bar: &Glide, width| {
      GlideState::default()
        .redraw(Some(bar), width, t0)
        .map(|at| at.saturating_duration_since(t0))
    };
    let short = glide(10.0, true, t0);
    assert_eq!(next(&short, 480.0), Some(crate::widgets::ticker::PERIOD));
    let song = Glide {
      duration: 240.0,
      ..short
    };
    // 2 px per second: eight redraws per second.
    assert!(next(&song, 480.0).unwrap().abs_diff(ms(125)) < ms(1));
    let unknown = Glide {
      duration: 0.0,
      ..short
    };
    assert_eq!(next(&unknown, 480.0), None);
    assert_eq!(next(&glide(10.0, false, t0), 480.0), None, "paused");
    assert_eq!(GlideState::default().redraw(None, 480.0, t0), None);
  }

  #[test]
  fn the_line_stays_where_a_pause_stops_it_and_jumps_with_a_seek() {
    let t0 = Instant::now();
    let mut state = GlideState::default();
    state.redraw(Some(&glide(10.0, true, t0)), 480.0, t0 + ms(200));
    assert!((state.progress(30.0, 0.0) - 10.2 / 30.0).abs() < 1e-4);
    // The engine stops at its last position: no step back.
    state.redraw(Some(&glide(10.0, false, t0)), 480.0, t0 + ms(220));
    assert!((state.progress(30.0, 0.0) - 10.2 / 30.0).abs() < 1e-4);
    // A seek of a paused track: the view tells where.
    state.redraw(Some(&glide(20.0, false, t0)), 480.0, t0 + ms(240));
    assert_eq!(state.progress(30.0, 0.5), 0.5);
    state.redraw(Some(&glide(2.0, true, t0)), 480.0, t0);
    assert!((state.progress(30.0, 0.0) - 2.0 / 30.0).abs() < 1e-4);
    // During a drag, the line is under the pointer.
    state.redraw(None, 480.0, t0);
    assert_eq!(state.progress(30.0, 0.7), 0.7);
  }

  #[test]
  fn the_app_gives_a_glide_while_the_sound_advances() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    app.playback.is_playing = true;
    app.playback.position = Duration::from_secs(10);
    app.playback.duration = Some(Duration::from_secs(30));
    assert!(app.scrub_glide().is_none(), "not seen yet");
    app.track_playbar();
    let bar = app.scrub_glide().expect("playing");
    assert!(bar.clock.moving);
    let at = bar.clock.at;
    app.track_playbar();
    assert_eq!(app.scrub_glide().unwrap().clock.at, at, "same position");
    app.now = at + ms(300);
    assert!((app.ring_progress() - 10.3 / 30.0).abs() < 1e-4);
    app.playback.buffering = true;
    app.track_playbar();
    assert!(!app.scrub_glide().unwrap().clock.moving);
    app.ui.seek_preview = Some(4.0);
    assert!(app.scrub_glide().is_none());
  }

  #[test]
  fn the_wave_before_any_tracking_keeps_the_position_based_phase() {
    let wave = Wave::default();
    let now = Instant::now();
    assert!((wave.phase(now, 105.0) - (105.0_f32 * 3.5) % TAU).abs() < 1e-6);
    // First observed state: same phase, then the clock makes it advance.
    let mut tracked = Wave::default();
    tracked.track(true, 105.0, now);
    assert_eq!(tracked.phase(now, 105.0), wave.phase(now, 105.0));
  }

  #[test]
  fn the_follow_matches_riffs_lerp_at_sixty_frames_per_second() {
    // Riff: p += (target - p) * min(1, dt * 45) at each frame of 1/60 s.
    let t0 = Instant::now();
    let mut follow = Follow::default();
    follow.track(0.0, false, 1, t0);
    follow.track(1.0, false, 1, t0);
    let mut lerp = 0.0_f32;
    for frame in 1..=10_u32 {
      lerp += (1.0 - lerp) * (45.0_f32 / 60.0).min(1.0);
      let at = t0 + Duration::from_secs_f64(f64::from(frame) / 60.0);
      assert!((follow.value(at, 1.0) - lerp).abs() < 1e-3, "image {frame}");
    }
    // Pendant un glissement : 32.
    let mut drag = Follow::default();
    drag.track(0.0, true, 1, t0);
    drag.track(1.0, true, 1, t0);
    let mut lerp = 0.0_f32;
    for frame in 1..=10_u32 {
      lerp += (1.0 - lerp) * (32.0_f32 / 60.0).min(1.0);
      let at = t0 + Duration::from_secs_f64(f64::from(frame) / 60.0);
      assert!((drag.value(at, 1.0) - lerp).abs() < 1e-3, "image {frame}");
    }
  }

  #[test]
  fn the_follow_snaps_on_a_new_track_and_settles() {
    let t0 = Instant::now();
    let mut follow = Follow::default();
    follow.track(0.8, false, 1, t0);
    assert_eq!(follow.value(t0, 0.8), 0.8);
    assert!(!follow.settling(t0));
    follow.track(0.0, false, 2, t0 + ms(10));
    assert_eq!(follow.value(t0 + ms(10), 0.0), 0.0);
    follow.track(0.5, false, 2, t0 + ms(20));
    assert!(follow.settling(t0 + ms(20)));
    assert!(!follow.settling(t0 + ms(500)));
    // A target the tracker has not seen is displayed as is.
    assert_eq!(follow.value(t0, 0.3), 0.3);
  }
}
