//! Every keyboard shortcut, in one table: the "Keyboard shortcuts" window is drawn from it.

use crate::system::Command;
use iced::keyboard::{Modifiers, key::Named};

/// `{mod}` of the shown keys: the command modifier of `app::shortcut`.
pub const MOD: &str = if cfg!(target_os = "macos") {
  "⌘"
} else {
  "Ctrl"
};

/// A key that triggers an entry.
#[derive(Debug, Clone, Copy)]
pub enum Press {
  Named(Named),
  Char(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub enum Handler {
  /// Read by `app::shortcut`: each press triggers the entry.
  App(&'static [(Press, Modifiers)]),
  /// Taken by the row under the ring of a list (`Focus::list_row`).
  Row(&'static [(Press, Modifiers)]),
  /// A global shortcut, bound in `system::hotkeys::bindings`.
  Global(Command),
}

#[derive(Debug)]
pub struct Entry {
  /// Keys as shown: a translation key, only translated where a key has another name.
  pub keys: &'static str,
  pub label: &'static str,
  pub handler: Handler,
}

#[derive(Debug)]
pub struct Group {
  pub title: &'static str,
  pub entries: &'static [Entry],
}

const fn app(
  keys: &'static str,
  label: &'static str,
  presses: &'static [(Press, Modifiers)],
) -> Entry {
  Entry {
    keys,
    label,
    handler: Handler::App(presses),
  }
}

const fn row(
  keys: &'static str,
  label: &'static str,
  presses: &'static [(Press, Modifiers)],
) -> Entry {
  Entry {
    keys,
    label,
    handler: Handler::Row(presses),
  }
}

/// Global shortcuts are not registered on macOS.
#[cfg(any(windows, target_os = "linux"))]
const fn global(keys: &'static str, label: &'static str, command: Command) -> Entry {
  Entry {
    keys,
    label,
    handler: Handler::Global(command),
  }
}

/// Mac laptops have no Delete key: the list takes Backspace too (`widgets/list_focus.rs`).
const DELETE_KEYS: &str = if cfg!(target_os = "macos") {
  "⌫ / Del"
} else {
  "Del"
};

const NONE: Modifiers = Modifiers::empty();
const SHIFT: Modifiers = Modifiers::SHIFT;
const CMD: Modifiers = Modifiers::COMMAND;

pub const PLAYBACK: Group = Group {
  title: "Playback",
  entries: &[
    app("Space", "Play/Pause", &[(Press::Named(Named::Space), NONE)]),
    app(
      "{mod} + →",
      "Next",
      &[(Press::Named(Named::ArrowRight), CMD)],
    ),
    app(
      "{mod} + ←",
      "Previous",
      &[(Press::Named(Named::ArrowLeft), CMD)],
    ),
    app(
      "Shift + →",
      "Forward 5 seconds",
      &[(Press::Named(Named::ArrowRight), SHIFT)],
    ),
    app(
      "Shift + ←",
      "Back 5 seconds",
      &[(Press::Named(Named::ArrowLeft), SHIFT)],
    ),
    app(
      "{mod} + ↑",
      "Volume up",
      &[(Press::Named(Named::ArrowUp), CMD)],
    ),
    app(
      "{mod} + ↓",
      "Volume down",
      &[(Press::Named(Named::ArrowDown), CMD)],
    ),
    app("M", "Mute", &[(Press::Char("m"), NONE)]),
    app("H", "Shuffle", &[(Press::Char("h"), NONE)]),
    app("R", "Repeat", &[(Press::Char("r"), NONE)]),
    app("L", "Lyrics", &[(Press::Char("l"), NONE)]),
    app("F", "Karaoke view", &[(Press::Char("f"), NONE)]),
    app("P", "Compact window", &[(Press::Char("p"), NONE)]),
    app(
      "1 – 4",
      "Answer in a blind test",
      &[
        (Press::Char("1"), NONE),
        (Press::Char("2"), NONE),
        (Press::Char("3"), NONE),
        (Press::Char("4"), NONE),
      ],
    ),
  ],
};

pub const NAVIGATION: Group = Group {
  title: "Navigation",
  entries: &[
    app("{mod} + K", "Search", &[(Press::Char("k"), CMD)]),
    app(
      "Tab / Shift + Tab",
      "Next or previous control",
      &[
        (Press::Named(Named::Tab), NONE),
        (Press::Named(Named::Tab), SHIFT),
      ],
    ),
    app(
      "Alt + ←",
      "Back",
      &[(Press::Named(Named::ArrowLeft), Modifiers::ALT)],
    ),
    app(
      "Esc",
      "Close or go back",
      &[(Press::Named(Named::Escape), NONE)],
    ),
    app(
      "{mod} + +",
      "Larger interface",
      &[(Press::Char("+"), CMD), (Press::Char("="), CMD)],
    ),
    app("{mod} + −", "Smaller interface", &[(Press::Char("-"), CMD)]),
    app("{mod} + 0", "Default size", &[(Press::Char("0"), CMD)]),
    app("?", "Keyboard shortcuts", &[(Press::Char("?"), SHIFT)]),
  ],
};

/// Keys of a list that has the keyboard; the arrows also enter the list of the page.
pub const LISTS: Group = Group {
  title: "Lists",
  entries: &[
    app(
      "↑ ↓",
      "Move up or down",
      &[
        (Press::Named(Named::ArrowUp), NONE),
        (Press::Named(Named::ArrowDown), NONE),
      ],
    ),
    app(
      "Page Up / Page Down",
      "Move one page",
      &[
        (Press::Named(Named::PageUp), NONE),
        (Press::Named(Named::PageDown), NONE),
      ],
    ),
    app(
      "Home / End",
      "First or last row",
      &[
        (Press::Named(Named::Home), NONE),
        (Press::Named(Named::End), NONE),
      ],
    ),
    row(
      "Enter",
      "Play the row",
      &[(Press::Named(Named::Enter), NONE)],
    ),
    row(
      "Menu / Shift + F10",
      "Open the row menu",
      &[
        (Press::Named(Named::ContextMenu), NONE),
        (Press::Named(Named::F10), SHIFT),
      ],
    ),
    app(
      DELETE_KEYS,
      "Remove from the list",
      &[(Press::Named(Named::Delete), NONE)],
    ),
    app("{mod} + Z", "Undo a removal", &[(Press::Char("z"), CMD)]),
  ],
};

#[cfg(any(windows, target_os = "linux"))]
pub const EVERYWHERE: Group = Group {
  title: "Everywhere on the computer",
  entries: &[
    global("Ctrl + Shift + Space", "Play/Pause", Command::Toggle),
    global("Ctrl + Alt + Shift + →", "Next", Command::Next),
    global("Ctrl + Alt + Shift + ←", "Previous", Command::Previous),
    global("Ctrl + Alt + Shift + ↑", "Volume up", Command::VolumeUp),
    global("Ctrl + Alt + Shift + ↓", "Volume down", Command::VolumeDown),
  ],
};

/// The table, in the order of the window: the first group is its left column.
pub const GROUPS: &[&Group] = &[
  &PLAYBACK,
  &NAVIGATION,
  &LISTS,
  #[cfg(any(windows, target_os = "linux"))]
  &EVERYWHERE,
];

/// Global shortcuts the system refused at startup, as `hotkeys::describe` writes them.
#[cfg(any(windows, target_os = "linux"))]
#[must_use]
pub fn refused() -> Vec<String> {
  crate::system::startup::report()
    .map(|report| report.failed())
    .unwrap_or_default()
}

/// Whether another program holds the global shortcut of `command`.
#[must_use]
pub fn is_refused(command: Command) -> bool {
  #[cfg(any(windows, target_os = "linux"))]
  {
    use crate::system::hotkeys;
    let refused = refused();
    hotkeys::bindings()
      .iter()
      .any(|(hotkey, bound)| *bound == command && refused.contains(&hotkeys::describe(hotkey)))
  }
  #[cfg(not(any(windows, target_os = "linux")))]
  {
    let _ = command;
    false
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::shortcut;
  use crate::i18n::{I18n, UI_KEYS};
  use iced::keyboard::Key;

  fn entries() -> impl Iterator<Item = &'static Entry> {
    GROUPS.iter().flat_map(|group| group.entries)
  }

  #[test]
  fn every_entry_of_the_table_answers() {
    for entry in entries() {
      match entry.handler {
        Handler::App(presses) => {
          assert!(!presses.is_empty(), "{}", entry.keys);
          for &(press, modifiers) in presses {
            let key = match press {
              Press::Named(named) => Key::Named(named),
              Press::Char(text) => Key::Character(text.into()),
            };
            assert!(
              shortcut(&key, modifiers).is_some(),
              "{}: {press:?}",
              entry.keys
            );
          }
        }
        // Checked on the widget: `widgets/focus.rs`.
        Handler::Row(presses) => assert!(!presses.is_empty(), "{}", entry.keys),
        Handler::Global(command) => {
          #[cfg(any(windows, target_os = "linux"))]
          assert!(
            crate::system::hotkeys::bindings()
              .iter()
              .any(|(_, bound)| *bound == command),
            "{}",
            entry.keys
          );
          #[cfg(not(any(windows, target_os = "linux")))]
          panic!("{command:?}: no global shortcut on this system");
        }
      }
    }
  }

  #[test]
  fn every_label_of_the_table_is_translated() {
    let fr = I18n::load("fr", std::path::Path::new("nowhere"));
    let titles = GROUPS.iter().map(|group| group.title);
    for key in titles.chain(entries().map(|entry| entry.label)) {
      assert!(UI_KEYS.contains(&key), "{key} is not a UI key");
    }
    for keys in [
      "Space",
      "Shift + →",
      "Shift + ←",
      "Esc",
      "Tab / Shift + Tab",
      "Page Up / Page Down",
      "Home / End",
      "Enter",
      "Menu / Shift + F10",
      DELETE_KEYS,
    ] {
      assert_ne!(fr.t(keys), keys);
      assert!(UI_KEYS.contains(&keys), "{keys} is not a UI key");
    }
  }
}
