//! Previous, play or pause, and next under the taskbar preview of the main window: what the buttons show and when
//! the taskbar is told. The Win32 side is in [`win32`].

mod win32;

pub use win32::Taskbar;

use crate::app::App;
use crate::system::Command;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const PREVIOUS: u16 = 0x5201;
const TOGGLE: u16 = 0x5202;
const NEXT: u16 = 0x5203;

/// UTF-16 units of a tooltip, the closing zero excluded.
const TOOLTIP_UNITS: usize = 259;

/// What the buttons depend on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
  pub playing: bool,
  /// A track is loaded: without one, the buttons are greyed.
  pub loaded: bool,
  /// Tooltips, from left to right.
  pub labels: [String; 3],
}

impl State {
  #[must_use]
  pub fn of(app: &App) -> Self {
    let playing = app.playback.is_playing;
    let middle = if playing { "Pause" } else { "Play" };
    Self {
      playing,
      loaded: app.player.current.is_some(),
      labels: ["Previous", middle, "Next"].map(|key| app.i18n.t(key)),
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
  Previous,
  Play,
  Pause,
  Next,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
  pub id: u16,
  pub glyph: Glyph,
  pub tooltip: String,
  pub enabled: bool,
}

#[must_use]
pub fn buttons(state: &State) -> [Button; 3] {
  let middle = if state.playing {
    Glyph::Pause
  } else {
    Glyph::Play
  };
  let [previous, toggle, next] = &state.labels;
  [
    (PREVIOUS, Glyph::Previous, previous),
    (TOGGLE, middle, toggle),
    (NEXT, Glyph::Next, next),
  ]
  .map(|(id, glyph, label)| Button {
    id,
    glyph,
    tooltip: shortened(label),
    enabled: state.loaded,
  })
}

/// The start of `text` that fits a tooltip, without half a character.
fn shortened(text: &str) -> String {
  let mut units = 0;
  text
    .chars()
    .take_while(|c| {
      units += c.len_utf16();
      units <= TOOLTIP_UNITS
    })
    .collect()
}

#[must_use]
pub fn command_of(id: u16) -> Option<Command> {
  match id {
    PREVIOUS => Some(Command::Previous),
    TOGGLE => Some(Command::Toggle),
    NEXT => Some(Command::Next),
    _ => None,
  }
}

/// Points sampled along each side of a pixel, to smooth the edges.
const SAMPLES: u32 = 4;

/// A shape as a `size` x `size` image, top row first, in BGRA with straight alpha.
#[must_use]
pub fn glyph(glyph: Glyph, size: u32, color: [u8; 3]) -> Vec<u8> {
  let [red, green, blue] = color;
  // One sixteenth of the side, in the integer unit of the sample points: mirrored shapes stay exact.
  let unit = i64::from(2 * SAMPLES * size);
  let point = |pixel: u32, sample: u32| i64::from(16 * (2 * (SAMPLES * pixel + sample) + 1));
  (0..size)
    .flat_map(|row| (0..size).map(move |column| (column, row)))
    .flat_map(|(column, row)| {
      let covered = (0..SAMPLES * SAMPLES)
        .filter(|sample| {
          let x = point(column, sample % SAMPLES);
          let y = point(row, sample / SAMPLES);
          inside(glyph, x, y, unit)
        })
        .count() as u32;
      let alpha = (covered * 255 / (SAMPLES * SAMPLES)) as u8;
      [blue, green, red, alpha]
    })
    .collect()
}

/// Whether the point is in the shape, drawn on a square of 16 units of side.
fn inside(glyph: Glyph, x: i64, y: i64, unit: i64) -> bool {
  let between = |value: i64, low: i64, high: i64| (low * unit..=high * unit).contains(&value);
  let off_center = (y - 8 * unit).abs();
  match glyph {
    // A bar, then a triangle that points at it.
    Glyph::Previous => {
      between(y, 3, 13)
        && (between(x, 3, 5) || between(x, 5, 13) && 8 * off_center <= 5 * (x - 5 * unit))
    }
    Glyph::Next => inside(Glyph::Previous, 16 * unit - x, y, unit),
    Glyph::Play => between(x, 4, 13) && 9 * off_center <= 5 * (13 * unit - x),
    Glyph::Pause => between(y, 3, 13) && (between(x, 4, 7) || between(x, 9, 12)),
  }
}

/// Where the buttons are drawn. Both calls say whether the taskbar took them.
pub trait Bar {
  fn add(&self, buttons: &[Button; 3]) -> bool;
  fn update(&self, buttons: &[Button; 3]) -> bool;
}

/// What the taskbar shows. A call to the taskbar lets window messages in, which can come back here: no borrow is
/// held across it, and what arrives meanwhile is applied by the call already running.
pub struct Buttons<B> {
  state: RefCell<State>,
  bar: RefCell<Option<Rc<Target<B>>>>,
  /// The taskbar is behind what is to be shown.
  stale: Cell<bool>,
  calling: Cell<bool>,
}

struct Target<B> {
  bar: B,
  added: Cell<bool>,
}

impl<B: Bar> Default for Buttons<B> {
  fn default() -> Self {
    Self {
      state: RefCell::default(),
      bar: RefCell::new(None),
      stale: Cell::new(false),
      calling: Cell::new(false),
    }
  }
}

impl<B: Bar> Buttons<B> {
  pub fn show(&self, state: State) {
    if *self.state.borrow() == state {
      return;
    }
    self.state.replace(state);
    self.refresh();
  }

  /// The taskbar button of the window has just appeared: the buttons are added to it again.
  pub fn created(&self, bar: B) {
    let target = Target {
      bar,
      added: Cell::new(false),
    };
    self.bar.replace(Some(Rc::new(target)));
    self.refresh();
  }

  /// Draws again what is shown: the images changed.
  pub fn refresh(&self) {
    self.stale.set(true);
    if self.calling.replace(true) {
      return;
    }
    while self.stale.replace(false) {
      let Some(target) = self.bar.borrow().clone() else {
        break;
      };
      let all = buttons(&self.state.borrow());
      if target.added.get() {
        target.bar.update(&all);
      } else if target.bar.add(&all) || target.bar.update(&all) {
        target.added.set(true);
      } else {
        // Given up until the next creation, unless one arrived during the calls.
        let current = self.bar.borrow().clone();
        if current.is_some_and(|current| Rc::ptr_eq(&current, &target)) {
          self.bar.replace(None);
        }
      }
    }
    self.calling.set(false);
  }

  /// The window is gone.
  pub fn close(&self) {
    self.bar.replace(None);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::rc::Weak;

  const SIZES: [u32; 4] = [16, 20, 24, 32];
  const GLYPHS: [Glyph; 4] = [Glyph::Previous, Glyph::Play, Glyph::Pause, Glyph::Next];

  fn state(playing: bool, loaded: bool) -> State {
    State {
      playing,
      loaded,
      labels: [
        "Previous".into(),
        if playing { "Pause" } else { "Play" }.into(),
        "Next".into(),
      ],
    }
  }

  #[test]
  fn the_three_buttons_are_previous_play_or_pause_and_next() {
    for (playing, middle) in [(false, Glyph::Play), (true, Glyph::Pause)] {
      let all = buttons(&state(playing, true));
      assert_eq!(
        all.each_ref().map(|button| button.glyph),
        [Glyph::Previous, middle, Glyph::Next]
      );
      assert_eq!(
        all.each_ref().map(|button| command_of(button.id)),
        [
          Some(Command::Previous),
          Some(Command::Toggle),
          Some(Command::Next)
        ]
      );
      assert_eq!(all[1].tooltip, if playing { "Pause" } else { "Play" });
      assert!(all.iter().all(|button| button.enabled));
    }
  }

  #[test]
  fn the_buttons_are_greyed_without_a_track() {
    let all = buttons(&state(false, false));
    assert!(all.iter().all(|button| !button.enabled));
    assert_eq!(all[0].tooltip, "Previous");
  }

  #[test]
  fn a_long_tooltip_is_cut_between_two_characters() {
    let mut long = state(false, true);
    long.labels = [
      "a".repeat(300),
      format!("{}\u{1F3B5}", "a".repeat(258)),
      format!("{}\u{1F3B5}b", "a".repeat(257)),
    ];
    let tips = buttons(&long).map(|button| button.tooltip);
    assert_eq!(tips[0], "a".repeat(259));
    assert_eq!(tips[1], "a".repeat(258));
    assert_eq!(tips[2], format!("{}\u{1F3B5}", "a".repeat(257)));
  }

  #[test]
  fn an_unknown_identifier_is_no_command() {
    for id in [0, 1, PREVIOUS - 1, NEXT + 1, u16::MAX] {
      assert_eq!(command_of(id), None, "{id}");
    }
  }

  fn alpha(image: &[u8]) -> Vec<u8> {
    image
      .as_chunks::<4>()
      .0
      .iter()
      .map(|pixel| pixel[3])
      .collect()
  }

  fn mirrored(image: &[u8], size: u32) -> Vec<u8> {
    alpha(image)
      .chunks_exact(size as usize)
      .flat_map(|row| row.iter().rev().copied())
      .collect()
  }

  #[test]
  fn the_shapes_are_drawn_distinct_and_symmetric() {
    for size in SIZES {
      let images = GLYPHS.map(|shape| glyph(shape, size, [255; 3]));
      for (index, image) in images.iter().enumerate() {
        assert_eq!(image.len(), (size * size * 4) as usize);
        assert!(alpha(image).contains(&255), "{index} at {size}");
        assert!(alpha(image).contains(&0), "{index} at {size}");
        for other in &images[index + 1..] {
          assert_ne!(image, other, "{index} at {size}");
        }
      }
      let [previous, play, pause, next] = &images;
      assert_eq!(alpha(previous), mirrored(next, size), "{size}");
      assert_eq!(alpha(pause), mirrored(pause, size), "{size}");
      let upside_down: Vec<u8> = alpha(play)
        .chunks_exact(size as usize)
        .rev()
        .flatten()
        .copied()
        .collect();
      assert_eq!(alpha(play), upside_down, "{size}");
    }
  }

  #[test]
  fn the_color_is_written_blue_first_with_smoothed_edges() {
    let image = glyph(Glyph::Play, 16, [1, 2, 3]);
    assert!(
      image
        .as_chunks::<4>()
        .0
        .iter()
        .all(|pixel| pixel[..3] == [3, 2, 1])
    );
    assert!(alpha(&image).iter().any(|&a| a > 0 && a < 255));
  }

  /// Counts the calls, and can change the state from inside one, as a re-entrant message does.
  #[derive(Clone, Default)]
  struct Fake(Rc<Log>);

  #[derive(Default)]
  struct Log {
    calls: RefCell<Vec<(&'static str, String, bool)>>,
    refuses_add: Cell<bool>,
    refuses_update: Cell<bool>,
    reenter: RefCell<Option<(Weak<Buttons<Fake>>, State)>>,
  }

  impl Fake {
    fn record(&self, call: &'static str, buttons: &[Button; 3]) {
      let entry = (call, buttons[1].tooltip.clone(), buttons[1].enabled);
      self.0.calls.borrow_mut().push(entry);
      let reenter = self.0.reenter.borrow_mut().take();
      if let Some((target, state)) = reenter
        && let Some(target) = target.upgrade()
      {
        target.show(state);
      }
    }

    fn calls(&self) -> Vec<(&'static str, String, bool)> {
      std::mem::take(&mut self.0.calls.borrow_mut())
    }
  }

  impl Bar for Fake {
    fn add(&self, buttons: &[Button; 3]) -> bool {
      self.record("add", buttons);
      !self.0.refuses_add.get()
    }

    fn update(&self, buttons: &[Button; 3]) -> bool {
      self.record("update", buttons);
      !self.0.refuses_update.get()
    }
  }

  fn call(name: &'static str, middle: &str, enabled: bool) -> (&'static str, String, bool) {
    (name, middle.to_string(), enabled)
  }

  #[test]
  fn an_unchanged_state_calls_nothing() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    shown.show(state(false, true));
    assert_eq!(bar.calls(), []);
    shown.created(bar.clone());
    assert_eq!(bar.calls(), [call("add", "Play", true)]);
    shown.show(state(false, true));
    assert_eq!(bar.calls(), []);
    shown.show(state(true, true));
    assert_eq!(bar.calls(), [call("update", "Pause", true)]);
  }

  #[test]
  fn a_new_taskbar_button_gets_the_current_state() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    shown.created(bar.clone());
    shown.show(state(true, true));
    bar.calls();
    shown.created(bar.clone());
    assert_eq!(bar.calls(), [call("add", "Pause", true)]);
  }

  #[test]
  fn refused_buttons_are_updated_instead() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    bar.0.refuses_add.set(true);
    shown.created(bar.clone());
    assert_eq!(bar.calls().len(), 2);
    shown.show(state(false, true));
    assert_eq!(bar.calls(), [call("update", "Play", true)]);
  }

  #[test]
  fn a_failure_is_tried_again_at_the_next_creation() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    bar.0.refuses_add.set(true);
    bar.0.refuses_update.set(true);
    shown.created(bar.clone());
    bar.calls();
    shown.show(state(true, true));
    assert_eq!(bar.calls(), []);
    bar.0.refuses_add.set(false);
    shown.created(bar.clone());
    assert_eq!(bar.calls(), [call("add", "Pause", true)]);
  }

  #[test]
  fn a_failed_update_keeps_the_state_for_later() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    shown.created(bar.clone());
    bar.0.refuses_update.set(true);
    shown.show(state(true, true));
    bar.calls();
    shown.show(state(true, true));
    assert_eq!(bar.calls(), []);
    shown.created(bar.clone());
    assert_eq!(bar.calls(), [call("add", "Pause", true)]);
  }

  #[test]
  fn a_change_received_during_a_call_is_applied_after_it() {
    let (shown, bar) = (Rc::new(Buttons::default()), Fake::default());
    shown.show(state(false, true));
    bar
      .0
      .reenter
      .replace(Some((Rc::downgrade(&shown), state(true, true))));
    shown.created(bar.clone());
    assert_eq!(
      bar.calls(),
      [call("add", "Play", true), call("update", "Pause", true)]
    );
  }

  #[test]
  fn new_images_are_drawn_and_a_closed_window_is_left_alone() {
    let (shown, bar) = (Buttons::default(), Fake::default());
    shown.refresh();
    assert_eq!(bar.calls(), []);
    shown.created(bar.clone());
    bar.calls();
    shown.refresh();
    assert_eq!(bar.calls().len(), 1);
    shown.close();
    shown.refresh();
    shown.show(state(true, true));
    assert_eq!(bar.calls(), []);
  }
}
