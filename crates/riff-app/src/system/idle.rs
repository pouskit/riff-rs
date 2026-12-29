//! How long since a person last did something: the latest of the system, a game pad and the commands given to
//! Riff. A duration only, never a key. Read with the playback position, never on a timer.

use std::fmt::Debug;
use std::sync::Arc;

/// Slots of XInput.
pub const PADS: usize = 4;
/// Past this long without a true gesture, a full screen says nothing: a game or a video may run alone.
const FULL_SCREEN_SECS: u32 = 3 * 3600;
/// Rest of the sticks and triggers, as XInput gives them.
const LEFT_DEAD_ZONE: i32 = 7849;
const RIGHT_DEAD_ZONE: i32 = 8689;
const TRIGGER_DEAD_ZONE: u8 = 30;

/// State of a game pad.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pad {
  /// Changes with every change of the state, drift included.
  pub packet: u32,
  pub buttons: u16,
  pub left_trigger: u8,
  pub right_trigger: u8,
  pub left: (i16, i16),
  pub right: (i16, i16),
}

impl Pad {
  /// A button, a trigger or a stick out of its rest.
  fn held(self) -> bool {
    let out = |(x, y): (i16, i16), dead: i32| {
      let (x, y) = (i64::from(x), i64::from(y));
      x * x + y * y > i64::from(dead) * i64::from(dead)
    };
    self.buttons != 0
      || self.left_trigger > TRIGGER_DEAD_ZONE
      || self.right_trigger > TRIGGER_DEAD_ZONE
      || out(self.left, LEFT_DEAD_ZONE)
      || out(self.right, RIGHT_DEAD_ZONE)
  }
}

/// What the system can tell.
pub trait Sources: Debug + Send + Sync {
  /// Seconds since the last key or mouse event; `None`: not told.
  fn input(&self) -> Option<u32>;
  /// `None` for a slot without a pad.
  fn pads(&self) -> [Option<Pad>; PADS];
  /// An application in front fills the screen.
  fn full_screen(&self) -> bool;
}

#[derive(Debug, Clone)]
pub struct Gestures {
  sources: Arc<dyn Sources>,
  command_ms: Option<i64>,
  pads: [Option<Pad>; PADS],
  pad_ms: Option<i64>,
}

impl Gestures {
  #[must_use]
  pub fn new(sources: Arc<dyn Sources>) -> Self {
    Self {
      sources,
      command_ms: None,
      pads: [None; PADS],
      pad_ms: None,
    }
  }

  /// The sources of this computer.
  #[must_use]
  pub fn system() -> Self {
    Self::new(Arc::new(System))
  }

  /// A person just gave Riff a command.
  pub fn command(&mut self, now_ms: i64) {
    self.command_ms = Some(now_ms);
  }

  /// Seconds since the last gesture; `None`: nothing ever told.
  pub fn since(&mut self, now_ms: i64) -> Option<u32> {
    for (before, now) in self.pads.iter_mut().zip(self.sources.pads()) {
      if let (Some(before), Some(now)) = (*before, now)
        && before.packet != now.packet
        && (before.held() || now.held())
      {
        self.pad_ms = Some(now_ms);
      }
      *before = now;
    }
    let ago = |at: i64| u32::try_from(now_ms.saturating_sub(at).max(0) / 1000).unwrap_or(u32::MAX);
    let last = [
      self.sources.input(),
      self.pad_ms.map(ago),
      self.command_ms.map(ago),
    ]
    .into_iter()
    .flatten()
    .min()?;
    Some(if last < FULL_SCREEN_SECS && self.sources.full_screen() {
      0
    } else {
      last
    })
  }
}

/// Seconds from the tick `then` to the tick `now` of `GetTickCount`, which starts over every 49 days. An input
/// dated after `now` happened in between.
#[cfg(any(windows, test))]
const fn seconds_between(now: u32, then: u32) -> u32 {
  let millis = now.wrapping_sub(then);
  if millis > u32::MAX / 2 {
    0
  } else {
    millis / 1000
  }
}

/// The computer itself.
#[derive(Debug)]
struct System;

#[cfg(windows)]
impl Sources for System {
  fn input(&self) -> Option<u32> {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut last = LASTINPUTINFO {
      cbSize: size_of::<LASTINPUTINFO>() as u32,
      dwTime: 0,
    };
    // SAFETY: `last` is a live `LASTINPUTINFO` whose size is set as the call requires.
    if !unsafe { GetLastInputInfo(&mut last) }.as_bool() {
      return None;
    }
    // SAFETY: no argument, no precondition.
    let now = unsafe { GetTickCount() };
    Some(seconds_between(now, last.dwTime))
  }

  fn pads(&self) -> [Option<Pad>; PADS] {
    use windows::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
    std::array::from_fn(|slot| {
      let mut state = XINPUT_STATE::default();
      // SAFETY: `state` is a live `XINPUT_STATE`, and an empty slot is answered with an error code.
      let code = unsafe { XInputGetState(slot as u32, &mut state) };
      (code == 0).then_some(Pad {
        packet: state.dwPacketNumber,
        buttons: state.Gamepad.wButtons.0,
        left_trigger: state.Gamepad.bLeftTrigger,
        right_trigger: state.Gamepad.bRightTrigger,
        left: (state.Gamepad.sThumbLX, state.Gamepad.sThumbLY),
        right: (state.Gamepad.sThumbRX, state.Gamepad.sThumbRY),
      })
    })
  }

  fn full_screen(&self) -> bool {
    use windows::Win32::UI::Shell::{
      QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    // SAFETY: no argument; the result is returned by value.
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| {
      [
        QUNS_BUSY,
        QUNS_RUNNING_D3D_FULL_SCREEN,
        QUNS_PRESENTATION_MODE,
      ]
      .contains(&state)
    })
  }
}

/// `CGEventSourceSecondsSinceLastEventType` of the whole session, any kind of event.
#[cfg(target_os = "macos")]
fn other_input() -> Option<u32> {
  #[link(name = "CoreGraphics", kind = "framework")]
  unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
  }
  // SAFETY: both arguments are plain numbers: the combined session state, and every event type.
  let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(0, !0) };
  (seconds.is_finite() && seconds >= 0.0).then_some(seconds as u32)
}

/// The system does not tell.
#[cfg(not(any(windows, target_os = "macos")))]
const fn other_input() -> Option<u32> {
  None
}

#[cfg(not(windows))]
impl Sources for System {
  fn input(&self) -> Option<u32> {
    other_input()
  }

  fn pads(&self) -> [Option<Pad>; PADS] {
    [None; PADS]
  }

  fn full_screen(&self) -> bool {
    false
  }
}

#[cfg(test)]
#[path = "idle_tests.rs"]
pub(crate) mod tests;
