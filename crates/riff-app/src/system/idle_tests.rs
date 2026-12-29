use super::*;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The three sources of a gesture, set by a test.
#[derive(Debug, Default)]
pub(crate) struct Fake {
  input: Mutex<Option<u32>>,
  pads: Mutex<[Option<Pad>; PADS]>,
  full_screen: AtomicBool,
  pub(crate) reads: AtomicU32,
}

impl Fake {
  pub(crate) fn input(&self, seconds: Option<u32>) {
    *self.input.lock().unwrap_or_else(PoisonError::into_inner) = seconds;
  }

  fn pad(&self, pad: Option<Pad>) {
    self.pads.lock().unwrap_or_else(PoisonError::into_inner)[1] = pad;
  }

  fn full_screen(&self, on: bool) {
    self.full_screen.store(on, Ordering::Relaxed);
  }
}

impl Sources for Fake {
  fn input(&self) -> Option<u32> {
    self.reads.fetch_add(1, Ordering::Relaxed);
    *self.input.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn pads(&self) -> [Option<Pad>; PADS] {
    *self.pads.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn full_screen(&self) -> bool {
    self.full_screen.load(Ordering::Relaxed)
  }
}

fn gestures() -> (Gestures, Arc<Fake>) {
  let fake = Arc::new(Fake::default());
  (Gestures::new(fake.clone()), fake)
}

const HOUR: i64 = 3_600_000;

#[test]
fn without_any_source_nothing_is_known() {
  let (mut gestures, _fake) = gestures();
  assert_eq!(gestures.since(HOUR), None);
}

#[test]
fn a_command_given_to_riff_is_the_answer_without_the_system() {
  let (mut gestures, _fake) = gestures();
  gestures.command(1_000);
  assert_eq!(gestures.since(91_500), Some(90));
  assert_eq!(gestures.since(0), Some(0), "a clock set back");
}

#[test]
fn the_latest_of_the_system_and_the_command_wins() {
  let (mut gestures, fake) = gestures();
  gestures.command(0);
  fake.input(Some(30));
  assert_eq!(gestures.since(100_000), Some(30));
  fake.input(Some(500));
  assert_eq!(gestures.since(100_000), Some(100));
}

#[test]
fn a_pad_held_while_its_packet_changes_is_a_gesture() {
  let (mut gestures, fake) = gestures();
  let rest = Pad {
    packet: 1,
    ..Pad::default()
  };
  fake.pad(Some(rest));
  assert_eq!(gestures.since(0), None, "a first reading says nothing");
  fake.pad(Some(Pad {
    packet: 2,
    buttons: 0x1000,
    ..Pad::default()
  }));
  assert_eq!(gestures.since(10_000), Some(0));
  // Released since: held at the reading before.
  fake.pad(Some(Pad { packet: 3, ..rest }));
  assert_eq!(gestures.since(20_000), Some(0));
  fake.pad(Some(Pad { packet: 4, ..rest }));
  assert_eq!(gestures.since(30_000), Some(10));
}

#[test]
fn a_pad_that_drifts_alone_is_no_gesture() {
  let (mut gestures, fake) = gestures();
  for packet in 0..5 {
    fake.pad(Some(Pad {
      packet,
      left: (5_000, -5_000),
      right: (-6_000, 6_000),
      left_trigger: 20,
      right_trigger: 30,
      buttons: 0,
    }));
    assert_eq!(gestures.since(i64::from(packet) * 10_000), None);
  }
}

#[test]
fn a_stick_or_a_trigger_past_its_rest_is_held_and_an_unchanged_packet_is_not_a_gesture() {
  let pushed = [
    Pad {
      left: (8_000, 0),
      ..Pad::default()
    },
    Pad {
      right: (0, i16::MIN),
      ..Pad::default()
    },
    Pad {
      left_trigger: 31,
      ..Pad::default()
    },
    Pad {
      right_trigger: 255,
      ..Pad::default()
    },
  ];
  for pad in pushed {
    let (mut gestures, fake) = gestures();
    fake.pad(Some(Pad::default()));
    gestures.since(0);
    fake.pad(Some(Pad { packet: 1, ..pad }));
    assert_eq!(gestures.since(10_000), Some(0), "{pad:?}");
    assert_eq!(gestures.since(40_000), Some(30), "held, but nothing moved");
  }
}

#[test]
fn a_full_screen_application_counts_up_to_three_hours_after_the_last_true_gesture() {
  let (mut gestures, fake) = gestures();
  fake.full_screen(true);
  assert_eq!(gestures.since(HOUR), None, "no gesture ever seen");
  fake.input(Some(2 * 3600 + 59 * 60));
  assert_eq!(gestures.since(HOUR), Some(0));
  fake.input(Some(3 * 3600 + 60));
  assert_eq!(gestures.since(HOUR), Some(3 * 3600 + 60));
  fake.full_screen(false);
  fake.input(Some(600));
  assert_eq!(gestures.since(HOUR), Some(600));
}

#[test]
fn the_tick_count_of_windows_wraps_around() {
  assert_eq!(seconds_between(5_000, 2_000), 3);
  assert_eq!(seconds_between(4_000, u32::MAX - 999), 5);
  assert_eq!(
    seconds_between(1_000, 1_016),
    0,
    "an input after the tick was read"
  );
}
