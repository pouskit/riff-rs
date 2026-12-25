//! Graphics backend: which one to try, one retry in a new process, and the message when nothing works.

use crate::i18n::{self, I18n};
use crate::settings;
use riff_core::{config, paths};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub const BACKEND_ENV: &str = "WGPU_BACKEND";
/// Set on the process started after a failure: it never starts another one.
pub const RETRY_ENV: &str = "RIFF_GRAPHICS_RETRY";
/// Key of `startup.json`.
const KEY: &str = "graphics";
/// Characters of the technical cause shown in the message box.
const MAX_CAUSE: usize = 300;

/// Value of `WGPU_BACKEND`; `None`: variable absent, wgpu tries everything.
pub type Choice<'a> = Option<&'a str>;

/// Choices in the order they are tried.
pub const WINDOWS: &[Choice<'static>] = &[Some("dx12"), Some("vulkan,gl")];
pub const OTHERS: &[Choice<'static>] = &[None];
pub const CHOICES: &[Choice<'static>] = if cfg!(windows) { WINDOWS } else { OTHERS };

/// A value set by hand wins, then the kept choice, then the first of the list.
#[must_use]
pub fn first_backend<'a>(
  choices: &[Choice<'static>],
  forced: Choice<'a>,
  kept: Choice<'a>,
) -> Choice<'a> {
  forced
    .or(kept)
    .or_else(|| choices.first().copied().flatten())
}

/// Backend of the retry, the first one that differs from the one that failed. Never a second retry.
#[must_use]
pub fn next_backend(
  choices: &[Choice<'static>],
  failed: Choice<'_>,
  already_retried: bool,
) -> Option<Choice<'static>> {
  if already_retried {
    return None;
  }
  choices.iter().copied().find(|choice| *choice != failed)
}

/// Choice kept in `startup.json`, only a listed value written by this version: another one tries the first choice
/// again, the driver may have been updated.
#[must_use]
pub fn kept_backend(choices: &[Choice<'static>], stored: &Value, version: &str) -> Choice<'static> {
  let entry = stored.get(KEY)?;
  if entry.get("version")?.as_str()? != version {
    return None;
  }
  let backend = entry.get("backend")?.as_str()?;
  choices
    .iter()
    .copied()
    .flatten()
    .find(|choice| *choice == backend)
}

/// What the retried process writes under `graphics` once its window is open: the fallback that works, or `null`
/// when the first choice works again. `None`: nothing to write.
#[must_use]
pub fn to_keep(
  choices: &[Choice<'static>],
  backend: Choice<'_>,
  stored: &Value,
  version: &str,
) -> Option<Value> {
  let backend = backend?;
  if !choices.contains(&Some(backend)) {
    return None;
  }
  if choices.first() == Some(&Some(backend)) {
    let kept = stored.get(KEY).is_some_and(|entry| !entry.is_null());
    return kept.then_some(Value::Null);
  }
  Some(json!({ "backend": backend, "version": version }))
}

/// Writes what [`to_keep`] decided. Blocking.
pub fn keep(entry: Value) {
  if !config::write_startup_config(&Map::from_iter([(KEY.to_string(), entry)])) {
    tracing::warn!("the graphics choice could not be written to startup.json");
  }
}

/// Same executable and arguments, with the next backend.
fn relaunch(exe: &Path, args: impl IntoIterator<Item = OsString>, backend: Choice<'_>) -> Command {
  let mut command = Command::new(exe);
  command.args(args).env(RETRY_ENV, "1");
  match backend {
    Some(backend) => command.env(BACKEND_ENV, backend),
    None => command.env_remove(BACKEND_ENV),
  };
  command
}

/// Technical cause on one line, bounded.
fn cause(error: &iced::Error) -> String {
  let detail = match error {
    iced::Error::GraphicsCreationFailed(inner) => format!("{inner:?}"),
    iced::Error::WindowCreationFailed(inner) => inner.to_string(),
    iced::Error::ExecutorCreationFailed(inner) => inner.to_string(),
  };
  let line = detail.split_whitespace().collect::<Vec<_>>().join(" ");
  line.chars().take(MAX_CAUSE).collect()
}

/// Title and text of the message box.
fn message(i18n: &I18n, error: &iced::Error, log: &Path) -> (String, String) {
  let summary = if matches!(error, iced::Error::GraphicsCreationFailed(_)) {
    i18n.t(
      "No usable graphics card was found. Update the graphics driver of this PC, then start Riff again.",
    )
  } else {
    i18n.t("Riff stopped while starting.")
  };
  let log = i18n
    .t("Log: {path}")
    .replace("{path}", &log.display().to_string());
  (
    i18n.t("Riff could not open its window"),
    format!("{summary}\n\n{}\n{log}", cause(error)),
  )
}

/// The interface stopped on `error`: starts Riff once more with another backend, otherwise says why in a message
/// box. Returns the exit code.
pub fn recover(error: &iced::Error, tried: Choice<'_>, retried: bool, log: &Path) -> i32 {
  let backend = tried.unwrap_or("automatic");
  tracing::error!(backend, cause = %cause(error), "the interface could not start");
  if matches!(error, iced::Error::GraphicsCreationFailed(_))
    && let Some(next) = next_backend(CHOICES, tried, retried)
  {
    let backend = next.unwrap_or("automatic");
    tracing::warn!(backend, "starting Riff again with another graphics backend");
    let spawned = std::env::current_exe()
      .and_then(|exe| relaunch(&exe, std::env::args_os().skip(1), next).spawn());
    match spawned {
      Ok(_) => return 0,
      Err(error) => tracing::error!(%error, "Riff could not start again"),
    }
  }
  let lang = settings::read_ui_lang(&settings::settings_path());
  let i18n = I18n::load(&lang, &paths::resolve_data_dir().join(i18n::CACHE_DIR));
  let (title, text) = message(&i18n, error, log);
  rfd::MessageDialog::new()
    .set_level(rfd::MessageLevel::Error)
    .set_title(title)
    .set_description(text)
    .set_buttons(rfd::MessageButtons::Ok)
    .show();
  1
}

#[cfg(test)]
mod tests {
  use super::*;
  use iced::advanced::graphics::Error as GraphicsError;

  #[test]
  fn a_hand_set_value_wins_over_the_kept_one_and_the_default() {
    for (choices, forced, kept, expected) in [
      (WINDOWS, Some("metal"), Some("vulkan,gl"), Some("metal")),
      (WINDOWS, None, Some("vulkan,gl"), Some("vulkan,gl")),
      (WINDOWS, None, None, Some("dx12")),
      (OTHERS, Some("dx12"), None, Some("dx12")),
      (OTHERS, None, None, None),
    ] {
      assert_eq!(first_backend(choices, forced, kept), expected);
    }
  }

  #[test]
  fn a_failure_is_retried_with_another_backend() {
    for (choices, failed, next) in [
      (WINDOWS, Some("dx12"), Some(Some("vulkan,gl"))),
      // The kept choice failed.
      (WINDOWS, Some("vulkan,gl"), Some(Some("dx12"))),
      // A value set by hand failed.
      (WINDOWS, Some("metal"), Some(Some("dx12"))),
      (OTHERS, Some("dx12"), Some(None)),
      // Automatic already tried everything.
      (OTHERS, None, None),
    ] {
      assert_eq!(next_backend(choices, failed, false), next, "{failed:?}");
    }
  }

  #[test]
  fn there_is_never_a_second_retry() {
    for choices in [WINDOWS, OTHERS] {
      for failed in [None, Some("dx12"), Some("vulkan,gl"), Some("metal")] {
        assert_eq!(next_backend(choices, failed, true), None);
      }
    }
  }

  fn stored(backend: &Value, version: &Value) -> Value {
    json!({ "graphics": { "backend": backend, "version": version } })
  }

  #[test]
  fn only_a_listed_backend_kept_by_this_version_is_read_back() {
    let good = stored(&json!("vulkan,gl"), &json!("1.0.0"));
    assert_eq!(kept_backend(WINDOWS, &good, "1.0.0"), Some("vulkan,gl"));
    assert_eq!(kept_backend(OTHERS, &good, "1.0.0"), None);
    for bad in [
      json!({}),
      json!([]),
      json!({ "graphics": null }),
      json!({ "graphics": "vulkan,gl" }),
      stored(&json!("vulkan,gl"), &json!("0.9.0")),
      stored(&json!("vulkan,gl"), &json!(1)),
      stored(&json!("metal"), &json!("1.0.0")),
      stored(&json!(12), &json!("1.0.0")),
      stored(&Value::Null, &json!("1.0.0")),
    ] {
      assert_eq!(kept_backend(WINDOWS, &bad, "1.0.0"), None, "{bad}");
    }
  }

  #[test]
  fn the_retried_process_keeps_a_fallback_and_forgets_it_once_dx12_works() {
    let none = json!({});
    let kept = stored(&json!("vulkan,gl"), &json!("1.0.0"));
    assert_eq!(
      to_keep(WINDOWS, Some("vulkan,gl"), &none, "1.0.0"),
      Some(kept["graphics"].clone())
    );
    assert_eq!(
      to_keep(WINDOWS, Some("dx12"), &kept, "1.0.0"),
      Some(Value::Null)
    );
    for (choices, backend, stored) in [
      (WINDOWS, Some("dx12"), &none),
      (WINDOWS, Some("dx12"), &json!({ "graphics": null })),
      // Not a value Riff chooses, or outside Windows.
      (WINDOWS, Some("metal"), &kept),
      (OTHERS, None, &kept),
      (OTHERS, Some("dx12"), &kept),
    ] {
      assert_eq!(to_keep(choices, backend, stored, "1.0.0"), None);
    }
  }

  #[test]
  fn the_relaunch_keeps_every_argument_in_order_and_sets_the_backend() {
    let args = ["--tray", "riff://jam/K7Q-M2X", "a b.mp3", ""]
      .map(OsString::from)
      .to_vec();
    for backend in [Some("vulkan,gl"), None] {
      let command = relaunch(Path::new("riff-app"), args.clone(), backend);
      assert_eq!(command.get_program(), "riff-app");
      assert!(command.get_args().eq(&args), "{command:?}");
      let envs: Vec<_> = command
        .get_envs()
        .map(|(key, value)| (key.to_str(), value.and_then(|value| value.to_str())))
        .collect();
      assert_eq!(
        envs,
        [(Some(RETRY_ENV), Some("1")), (Some(BACKEND_ENV), backend)]
      );
    }
  }

  fn language(lang: &str) -> I18n {
    I18n::load(lang, Path::new("absent-i18n-cache"))
  }

  fn graphics_error(cause: &str) -> iced::Error {
    iced::Error::GraphicsCreationFailed(GraphicsError::BackendError(cause.to_string()))
  }

  #[test]
  fn the_message_gives_the_cause_and_the_log_in_both_languages() {
    let log = Path::new("logs/riff-app.log");
    let (title, body) = message(&language("en"), &graphics_error("driver gone"), log);
    assert_eq!(title, "Riff could not open its window");
    assert_eq!(
      body,
      "No usable graphics card was found. Update the graphics driver of this PC, then start Riff again.\n\n\
       BackendError(\"driver gone\")\nLog: logs/riff-app.log"
    );
    let (title, body) = message(&language("fr"), &graphics_error("driver gone"), log);
    assert_eq!(title, "Riff n'a pas pu ouvrir sa fenêtre");
    assert_eq!(
      body,
      "Aucune carte graphique utilisable n'a été trouvée. Mettez à jour le pilote graphique de ce PC, puis relancez \
       Riff.\n\nBackendError(\"driver gone\")\nJournal : logs/riff-app.log"
    );
  }

  #[test]
  fn another_error_has_its_own_text_and_its_cause_on_one_line() {
    let error = iced::Error::ExecutorCreationFailed(std::io::Error::other("no thread\r\n  left"));
    for (lang, expected) in [
      ("en", "Riff stopped while starting."),
      ("fr", "Riff s'est arrêté au démarrage."),
    ] {
      let (_, body) = message(&language(lang), &error, Path::new("x.log"));
      let lines: Vec<&str> = body.lines().collect();
      assert_eq!(&lines[..3], [expected, "", "no thread left"], "{body}");
    }
  }

  #[test]
  fn a_long_cause_is_cut() {
    let (_, body) = message(
      &language("en"),
      &graphics_error(&"é".repeat(5_000)),
      Path::new("x.log"),
    );
    let cause = body.lines().nth(2).expect("cause line");
    assert_eq!(cause.chars().count(), 300);
    assert!(cause.starts_with("BackendError(\"é"));
  }
}
