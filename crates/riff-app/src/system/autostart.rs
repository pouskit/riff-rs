//! Start with the Windows session: `Run` value of `HKCU`, launch in the notification area (`--tray`).
//! The presence of the value, not disabled in `StartupApproved` (Task Manager, Settings), is the only
//! source of truth for the menu checkbox.

use std::path::Path;

/// Argument of an automatic launch: the main window stays hidden.
pub const TRAY_ARG: &str = "--tray";
/// Stable name of the registry value.
pub const VALUE_NAME: &str = riff_core::APP_NAME;
const DATA_DIR_ENV: &str = "RIFF_DATA_DIR";

/// State of the "Start with Windows" entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
  /// Greyed out: a system other than Windows, or a test profile.
  #[default]
  Unavailable,
  Off,
  On,
}

/// Automatic start value. The real registry goes through [`system_key`], tests through a double.
pub trait RunKey {
  fn read(&self) -> Option<String>;
  fn write(&self, command: &str) -> Result<(), String>;
  fn remove(&self) -> Result<(), String>;
  /// False if the user disabled the entry in Windows (`StartupApproved`): the value exists but no longer starts.
  fn approved(&self) -> bool;
  /// Lifts the Windows disabling by removing the `StartupApproved` entry.
  fn approve(&self) -> Result<(), String>;
}

/// Command line of the value: executable path in quotes, then the launch argument.
#[must_use]
pub fn command_for(exe: &Path) -> String {
  format!("\"{}\" {TRAY_ARG}", exe.display())
}

/// Session launch: the `--tray` argument is present.
#[must_use]
pub fn is_tray_launch(args: &[String]) -> bool {
  args.iter().any(|arg| arg == TRAY_ARG)
}

/// Executable targeted by a `Run` value: the quoted path, otherwise the first word.
fn exe_of(command: &str) -> &str {
  let command = command.trim();
  match command.strip_prefix('"') {
    Some(rest) => rest.split('"').next().unwrap_or(rest),
    None => command.split(' ').next().unwrap_or(command),
  }
}

/// First byte of the binary `StartupApproved` value: bit 0 set (03, 07) for a disabled entry.
#[cfg(any(windows, test))]
fn disabled_by_windows(data: &[u8]) -> bool {
  data.first().is_some_and(|byte| byte & 1 == 1)
}

/// Test profiles (`RIFF_DATA_DIR`, `RIFF_IPC_NAME`) never register for startup.
fn profile_isolated(is_set: impl Fn(&str) -> bool) -> bool {
  is_set(DATA_DIR_ENV) || is_set(super::channel::NAME_OVERRIDE_ENV)
}

fn state_of(key: &dyn RunKey) -> State {
  if key.read().is_some() && key.approved() {
    State::On
  } else {
    State::Off
  }
}

/// Registers or removes the value, then re-reads the registry: the returned state is the one that really exists.
fn set(key: &dyn RunKey, exe: &Path, on: bool) -> State {
  let result = if on {
    key.write(&command_for(exe)).and_then(|()| key.approve())
  } else {
    key.remove()
  };
  if let Err(error) = result {
    tracing::warn!(%error, on, "start with Windows not changed");
  }
  state_of(key)
}

fn toggled(key: &dyn RunKey, exe: &Path) -> State {
  set(key, exe, state_of(key) == State::Off)
}

/// Registers the current path if the value exists but targets a missing executable (moved program).
/// An executable still present is never replaced: a dev build or a portable copy does not take its place.
fn refresh(key: &dyn RunKey, exe: &Path, exists: impl Fn(&Path) -> bool) {
  let expected = command_for(exe);
  if key
    .read()
    .is_some_and(|stored| stored != expected && !exists(Path::new(exe_of(&stored))))
    && let Err(error) = key.write(&expected)
  {
    tracing::warn!(%error, "start with Windows path not updated");
  }
}

/// Real key, except for test profiles and outside Windows.
fn system_key() -> Option<Box<dyn RunKey>> {
  if profile_isolated(|name| std::env::var_os(name).is_some()) {
    return None;
  }
  #[cfg(windows)]
  {
    Some(Box::new(registry::Run))
  }
  #[cfg(not(windows))]
  {
    None
  }
}

#[must_use]
pub fn current_state() -> State {
  system_key().map_or(State::Unavailable, |key| state_of(&*key))
}

/// Toggles the entry and returns the re-read state.
pub fn toggle() -> State {
  match (system_key(), std::env::current_exe()) {
    (Some(key), Ok(exe)) => toggled(&*key, &exe),
    (Some(key), Err(_)) => state_of(&*key),
    (None, _) => State::Unavailable,
  }
}

/// At launch: rewrites the value if the executable moved.
pub fn refresh_at_launch() {
  if let (Some(key), Ok(exe)) = (system_key(), std::env::current_exe()) {
    refresh(&*key, &exe, Path::exists);
  }
}

/// The main window stays hidden: `--tray` launch with a notification area about to exist.
#[must_use]
pub const fn starts_hidden(tray_arg: bool, tray_expected: bool) -> bool {
  tray_arg && tray_expected
}

#[cfg(windows)]
mod registry {
  use super::{RunKey, VALUE_NAME};
  use std::ffi::OsStr;
  use std::os::windows::ffi::OsStrExt;
  use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
  use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegCloseKey,
    RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
  };
  use windows::core::PCWSTR;

  const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
  const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

  fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text)
      .encode_wide()
      .chain(std::iter::once(0))
      .collect()
  }

  pub struct Run;

  /// Opens the key for writing and closes it after `action`, which returns a Win32 error code.
  /// A missing key is not an error when there is nothing left to remove (`missing_ok`).
  fn with_key(
    key_path: &str,
    missing_ok: bool,
    action: impl FnOnce(HKEY) -> u32,
  ) -> Result<(), String> {
    let path = wide(key_path);
    let mut key = HKEY::default();
    // SAFETY: `path` is nul-terminated and lives during the call; `key` is a valid output.
    let opened = unsafe {
      RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR(path.as_ptr()),
        None,
        KEY_SET_VALUE,
        &mut key,
      )
    };
    if missing_ok && opened == ERROR_FILE_NOT_FOUND {
      return Ok(());
    }
    if opened.0 != 0 {
      return Err(format!("RegOpenKeyExW: {}", opened.0));
    }
    let code = action(key);
    // SAFETY: `key` was just opened successfully.
    unsafe {
      let _ = RegCloseKey(key);
    }
    if code == 0 || code == ERROR_FILE_NOT_FOUND.0 {
      Ok(())
    } else {
      Err(format!("code {code}"))
    }
  }

  impl RunKey for Run {
    fn read(&self) -> Option<String> {
      let path = wide(RUN_KEY);
      let name = wide(VALUE_NAME);
      let mut size = 0u32;
      // SAFETY: nul-terminated strings; without a buffer, the call only returns the size in bytes.
      let probe = unsafe {
        RegGetValueW(
          HKEY_CURRENT_USER,
          PCWSTR(path.as_ptr()),
          PCWSTR(name.as_ptr()),
          RRF_RT_REG_SZ,
          None,
          None,
          Some(&mut size),
        )
      };
      if probe.0 != 0 || size == 0 {
        return None;
      }
      let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
      // SAFETY: the buffer covers at least `size` bytes.
      let read = unsafe {
        RegGetValueW(
          HKEY_CURRENT_USER,
          PCWSTR(path.as_ptr()),
          PCWSTR(name.as_ptr()),
          RRF_RT_REG_SZ,
          None,
          Some(buffer.as_mut_ptr().cast()),
          Some(&mut size),
        )
      };
      if read.0 != 0 {
        return None;
      }
      let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
      Some(String::from_utf16_lossy(&buffer[..end]))
    }

    fn write(&self, command: &str) -> Result<(), String> {
      let name = wide(VALUE_NAME);
      let data: Vec<u8> = wide(command)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
      with_key(RUN_KEY, false, |key| {
        // SAFETY: `name` is nul-terminated; `data` holds the string and its final nul.
        unsafe { RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data)).0 }
      })
    }

    fn remove(&self) -> Result<(), String> {
      let name = wide(VALUE_NAME);
      with_key(RUN_KEY, false, |key| {
        // SAFETY: `name` is nul-terminated and lives during the call.
        unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())).0 }
      })
    }

    fn approved(&self) -> bool {
      let path = wide(APPROVED_KEY);
      let name = wide(VALUE_NAME);
      let mut data = [0u8; 16];
      let mut size = data.len() as u32;
      // SAFETY: nul-terminated strings; `data` covers `size` bytes. A longer value fails: accepted.
      let read = unsafe {
        RegGetValueW(
          HKEY_CURRENT_USER,
          PCWSTR(path.as_ptr()),
          PCWSTR(name.as_ptr()),
          RRF_RT_REG_BINARY,
          None,
          Some(data.as_mut_ptr().cast()),
          Some(&mut size),
        )
      };
      read.0 != 0 || !super::disabled_by_windows(&data[..size as usize])
    }

    fn approve(&self) -> Result<(), String> {
      let name = wide(VALUE_NAME);
      with_key(APPROVED_KEY, true, |key| {
        // SAFETY: `name` is nul-terminated and lives during the call.
        unsafe { RegDeleteValueW(key, PCWSTR(name.as_ptr())).0 }
      })
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::RefCell;
  use std::path::PathBuf;

  #[derive(Default)]
  struct Fake(RefCell<Option<String>>, RefCell<bool>);

  impl RunKey for Fake {
    fn read(&self) -> Option<String> {
      self.0.borrow().clone()
    }
    fn write(&self, command: &str) -> Result<(), String> {
      *self.0.borrow_mut() = Some(command.to_string());
      Ok(())
    }
    fn remove(&self) -> Result<(), String> {
      *self.0.borrow_mut() = None;
      Ok(())
    }
    fn approved(&self) -> bool {
      !*self.1.borrow()
    }
    fn approve(&self) -> Result<(), String> {
      *self.1.borrow_mut() = false;
      Ok(())
    }
  }

  /// Write refused: the re-read tells the truth.
  struct Denied;

  impl RunKey for Denied {
    fn read(&self) -> Option<String> {
      None
    }
    fn write(&self, _: &str) -> Result<(), String> {
      Err("refused".into())
    }
    fn remove(&self) -> Result<(), String> {
      Err("refused".into())
    }
    fn approved(&self) -> bool {
      true
    }
    fn approve(&self) -> Result<(), String> {
      Err("refused".into())
    }
  }

  fn exe() -> PathBuf {
    PathBuf::from(r"C:\Program Files\Corrode music\corrode-music.exe")
  }

  #[test]
  fn the_command_quotes_the_path_and_adds_the_tray_argument() {
    assert_eq!(
      command_for(&exe()),
      r#""C:\Program Files\Corrode music\corrode-music.exe" --tray"#
    );
  }

  #[test]
  fn the_checkbox_follows_the_presence_of_the_value() {
    let key = Fake::default();
    assert_eq!(state_of(&key), State::Off);
    assert_eq!(toggled(&key, &exe()), State::On);
    assert_eq!(key.read(), Some(command_for(&exe())));
    assert_eq!(toggled(&key, &exe()), State::Off);
    assert_eq!(key.read(), None);
  }

  #[test]
  fn a_value_written_by_someone_else_still_counts_as_on() {
    let key = Fake(
      RefCell::new(Some("autre commande".into())),
      RefCell::default(),
    );
    assert_eq!(state_of(&key), State::On);
    assert_eq!(toggled(&key, &exe()), State::Off);
  }

  #[test]
  fn a_refused_write_leaves_the_state_off() {
    assert_eq!(toggled(&Denied, &exe()), State::Off);
  }

  #[test]
  fn a_missing_executable_is_replaced_only_when_the_value_exists() {
    let key = Fake::default();
    refresh(&key, &exe(), |_| false);
    assert_eq!(key.read(), None);
    key.write(r#""D:\ancien\riff-app.exe" --tray"#).unwrap();
    refresh(&key, &exe(), |_| false);
    assert_eq!(key.read(), Some(command_for(&exe())));
  }

  #[test]
  fn an_executable_that_still_exists_keeps_its_place() {
    let key = Fake::default();
    let stored = r#""D:\ancien\riff-app.exe" --tray"#;
    key.write(stored).unwrap();
    refresh(&key, &exe(), |path| {
      path == Path::new(r"D:\ancien\riff-app.exe")
    });
    assert_eq!(key.read().as_deref(), Some(stored));
  }

  #[test]
  fn the_executable_is_read_from_the_stored_command() {
    assert_eq!(exe_of(r#""C:\a b\riff.exe" --tray"#), r"C:\a b\riff.exe");
    assert_eq!(exe_of(r"C:\riff.exe --tray"), r"C:\riff.exe");
  }

  #[test]
  fn an_entry_disabled_in_windows_shows_unchecked_and_enabling_clears_it() {
    let key = Fake(RefCell::new(Some(command_for(&exe()))), RefCell::new(true));
    assert_eq!(state_of(&key), State::Off);
    assert_eq!(toggled(&key, &exe()), State::On);
    assert!(key.approved());
    assert!(disabled_by_windows(&[0x03, 0, 0, 0]));
    assert!(!disabled_by_windows(&[0x02, 0, 0, 0]));
    assert!(!disabled_by_windows(&[]));
  }

  #[test]
  fn only_the_tray_argument_marks_a_session_launch() {
    let args = |list: &[&str]| {
      list
        .iter()
        .map(|arg| (*arg).to_string())
        .collect::<Vec<_>>()
    };
    assert!(is_tray_launch(&args(&["--tray"])));
    assert!(!is_tray_launch(&args(&["a.mp3", "--dev"])));
  }

  #[test]
  fn a_test_profile_is_isolated_from_the_registry() {
    assert!(!profile_isolated(|_| false));
    assert!(profile_isolated(|name| name == "RIFF_DATA_DIR"));
    assert!(profile_isolated(|name| name == "RIFF_IPC_NAME"));
  }

  #[test]
  fn the_window_stays_hidden_only_for_a_tray_launch_with_a_tray() {
    assert!(starts_hidden(true, true));
    assert!(!starts_hidden(true, false));
    assert!(!starts_hidden(false, true));
    assert!(!starts_hidden(false, false));
  }
}
