//! Code editor (replaces Monaco): `.rhai` plugins and native `.json` themes.
//! Search, replace, save (Ctrl+S), warning before closing a modified file.

use crate::app::{App, Effect, Message};
use crate::i18n::I18n;
use crate::lyrics::state::EditorContent;
use crate::theme::file::ThemeError;
use crate::widgets::toast::ToastKind;
use iced::widget::text_editor::{self, Action, Cursor, Position};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Largest saved file: the plugin cap (1 MB).
pub const MAX_EDITOR_BYTES: u64 = riff_plugins::manifest::MAX_SOURCE_BYTES;
/// Largest file opened in the editor: beyond that, opening would block the UI for more than 100 ms
/// (measured by `tests/editor_open.rs` in release). A larger file stays runnable, but cannot be edited here.
pub const MAX_EDITOR_OPEN_BYTES: u64 = 128 * 1024;
/// Template of a new plugin.
pub const PLUGIN_TEMPLATE: &str = "// @name My plugin\n// @author\n// @version 1.0.0\n// @description\n// @permissions notify\n\nfn on_trackchange(track) {\n  if track != () {\n    notify(\"Now playing: \" + track.title);\n  }\n}\n";

/// Why a file was not opened or saved.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorError {
  Symlink,
  TooLargeToOpen(u64),
  TooLarge(u64),
  Io(String),
  NoFreeName(String),
  PluginName(String),
  /// The manifest or the script of a saved plugin: the words of `riff-plugins`.
  Plugin(String),
  Theme(ThemeError),
}

impl EditorError {
  /// The message shown, in the language of the app. The technical cause stays as it is.
  #[must_use]
  pub fn message(&self, i18n: &I18n) -> String {
    let sized = |key: &str, size: u64, max: u64| {
      i18n
        .t(key)
        .replace("{size}", &size.to_string())
        .replace("{max}", &max.to_string())
    };
    let because = |key: &str, reason: &str| i18n.t(key).replace("{reason}", reason);
    match self {
      Self::Symlink => i18n.t("Symbolic link rejected"),
      Self::TooLargeToOpen(size) => sized(
        "File too large for the editor: {size} bytes (maximum {max})",
        *size,
        MAX_EDITOR_OPEN_BYTES,
      ),
      Self::TooLarge(size) => sized(
        "File too large: {size} bytes (maximum {max})",
        *size,
        MAX_EDITOR_BYTES,
      ),
      Self::Io(reason) => because("File error: {reason}", reason),
      Self::NoFreeName(name) => i18n
        .t("No free name left for the theme {name}")
        .replace("{name}", name),
      Self::PluginName(reason) => because("Invalid plugin file name: {reason}", reason),
      Self::Plugin(reason) => reason.clone(),
      Self::Theme(error) => error.message(i18n),
    }
  }

  fn io(error: std::io::Error) -> Self {
    Self::Io(error.to_string())
  }
}

/// In English, for the logs and the tests.
impl std::fmt::Display for EditorError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message(&I18n::default()))
  }
}

/// Open file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorTarget {
  /// `.rhai` file in the plugins folder.
  Plugin(String),
  /// Native theme `<themes folder>/native/<id>.json`.
  Theme(String),
}

impl EditorTarget {
  /// File path: the name is validated, it never leaves its folder.
  ///
  /// # Errors
  /// Name rejected.
  pub fn path(&self) -> Result<PathBuf, EditorError> {
    match self {
      Self::Plugin(file) => {
        riff_plugins::manifest::validate_file_name(file)
          .map_err(|err| EditorError::PluginName(err.to_string()))?;
        Ok(crate::plugins::plugins_dir().join(file))
      }
      Self::Theme(id) => {
        crate::theme::file::validate_id(id).map_err(EditorError::Theme)?;
        Ok(
          riff_core::paths::themes_dir()
            .join(crate::theme::file::NATIVE_DIR)
            .join(format!("{id}.json")),
        )
      }
    }
  }

  /// Displayed name.
  #[must_use]
  pub fn label(&self) -> String {
    match self {
      Self::Plugin(file) => file.clone(),
      Self::Theme(id) => format!("{id}.json"),
    }
  }

  /// Language used to highlight the file.
  #[must_use]
  pub const fn syntax(&self) -> crate::code_highlight::Lang {
    match self {
      Self::Plugin(_) => crate::code_highlight::Lang::Rhai,
      Self::Theme(_) => crate::code_highlight::Lang::Json,
    }
  }
}

/// State of the open editor.
#[derive(Debug, Clone)]
pub struct CodeEditor {
  pub target: EditorTarget,
  pub content: EditorContent,
  pub modified: bool,
  pub find: String,
  pub replace: String,
  pub case_sensitive: bool,
  pub find_open: bool,
  /// Close requested with unsaved changes: warning shown.
  pub confirm_close: bool,
  /// Last message: saved, syntax error, not found.
  pub status: Option<String>,
}

/// Editor messages.
#[derive(Debug, Clone)]
pub enum EditorMessage {
  Open(EditorTarget),
  /// New plugin from the template.
  NewPlugin,
  Opened(EditorTarget, Result<String, EditorError>),
  Action(Action),
  ToggleFind,
  Find(String),
  Replace(String),
  ToggleCase,
  Next,
  Previous,
  ReplaceOne,
  ReplaceAll,
  Save,
  Saved(EditorTarget, Result<Option<EditorError>, EditorError>),
  Close,
  CloseAnyway,
  KeepEditing,
}

/// Reads a file to open: size checked before reading, cap [`MAX_EDITOR_OPEN_BYTES`].
///
/// # Errors
/// File missing, too large or not UTF-8.
pub fn read_capped(path: &Path) -> Result<String, EditorError> {
  let meta = fs::symlink_metadata(path).map_err(EditorError::io)?;
  if meta.file_type().is_symlink() {
    return Err(EditorError::Symlink);
  }
  if meta.len() > MAX_EDITOR_OPEN_BYTES {
    return Err(EditorError::TooLargeToOpen(meta.len()));
  }
  fs::read_to_string(path).map_err(EditorError::io)
}

/// Atomic capped write.
///
/// # Errors
/// Text too large or write failed.
pub fn write_capped(path: &Path, text: &str) -> Result<(), EditorError> {
  if text.len() as u64 > MAX_EDITOR_BYTES {
    return Err(EditorError::TooLarge(text.len() as u64));
  }
  if let Some(dir) = path.parent() {
    fs::create_dir_all(dir).map_err(EditorError::io)?;
  }
  let tmp = path.with_extension("tmp");
  let mut file = fs::File::create(&tmp).map_err(EditorError::io)?;
  file
    .write_all(text.as_bytes())
    .and_then(|()| file.sync_all())
    .map_err(EditorError::io)?;
  drop(file);
  riff_core::persist::rename_retry(&tmp, path).map_err(EditorError::io)
}

/// Writes a new theme under `base`, or `base-2`, `base-3`…: the first missing file.
///
/// Exclusive creation avoids overwriting an existing theme, even one created in the meantime.
///
/// # Errors
/// Invalid id, text too large or write failed.
pub fn write_new_theme(base: &str, text: &str) -> Result<String, EditorError> {
  if text.len() as u64 > MAX_EDITOR_BYTES {
    return Err(EditorError::TooLarge(text.len() as u64));
  }
  for n in 1..=10_000 {
    let id = if n == 1 {
      base.to_string()
    } else {
      format!("{base}-{n}")
    };
    let path = EditorTarget::Theme(id.clone()).path()?;
    if let Some(dir) = path.parent() {
      fs::create_dir_all(dir).map_err(EditorError::io)?;
    }
    match fs::OpenOptions::new()
      .write(true)
      .create_new(true)
      .open(&path)
    {
      Ok(mut file) => {
        let written = file
          .write_all(text.as_bytes())
          .and_then(|()| file.sync_all());
        return match written {
          Ok(()) => Ok(id),
          Err(err) => {
            drop(file);
            let _ = fs::remove_file(&path);
            Err(EditorError::io(err))
          }
        };
      }
      Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
      Err(err) => return Err(EditorError::io(err)),
    }
  }
  Err(EditorError::NoFreeName(base.to_string()))
}

/// Checks the saved text: `None` if it is valid, otherwise the problem (syntax, contrast).
#[must_use]
pub fn check(target: &EditorTarget, text: &str) -> Option<EditorError> {
  match target {
    EditorTarget::Plugin(file) => {
      if let Err(err) = riff_plugins::manifest::from_bytes(file, text.as_bytes()) {
        return Some(EditorError::Plugin(err.to_string()));
      }
      riff_plugins::compile(text)
        .err()
        .map(|err| EditorError::Plugin(err.to_string()))
    }
    EditorTarget::Theme(_) => crate::theme::file::parse(text)
      .err()
      .map(EditorError::Theme),
  }
}

/// Positions (line, start byte, end byte) of the occurrences of `needle` in the lines.
#[must_use]
pub fn find_all(
  lines: &[String],
  needle: &str,
  case_sensitive: bool,
) -> Vec<(usize, usize, usize)> {
  if needle.is_empty() {
    return Vec::new();
  }
  let needle_cmp = if case_sensitive {
    needle.to_string()
  } else {
    needle.to_lowercase()
  };
  let mut found = Vec::new();
  for (index, line) in lines.iter().enumerate() {
    // Case-insensitive comparison: only if lowercasing keeps the lengths.
    let haystack = if case_sensitive {
      line.clone()
    } else {
      let lower = line.to_lowercase();
      if lower.len() != line.len() {
        continue;
      }
      lower
    };
    found.extend(
      haystack
        .match_indices(&needle_cmp)
        .map(|(begin, hit)| (index, begin, begin + hit.len())),
    );
  }
  found
}

impl CodeEditor {
  #[must_use]
  pub fn new(target: EditorTarget, text: &str) -> Self {
    Self {
      target,
      content: EditorContent(text_editor::Content::with_text(text)),
      modified: false,
      find: String::new(),
      replace: String::new(),
      case_sensitive: false,
      find_open: false,
      confirm_close: false,
      status: None,
    }
  }

  fn lines(&self) -> Vec<String> {
    self
      .content
      .0
      .lines()
      .map(|line| line.text.into_owned())
      .collect()
  }

  /// Cursor line and column, from 1, column in characters.
  #[must_use]
  pub fn cursor_label(&self) -> (usize, usize) {
    let position = self.content.0.cursor().position;
    let column = self
      .content
      .0
      .line(position.line)
      .map_or(position.column, |line| {
        line
          .text
          .get(..position.column)
          .map_or(position.column, |before| before.chars().count())
      });
    (position.line + 1, column + 1)
  }

  fn select(&mut self, (line, start, end): (usize, usize, usize)) {
    self.content.0.move_to(Cursor {
      position: Position { line, column: end },
      selection: Some(Position {
        line,
        column: start,
      }),
    });
  }

  /// Next (or previous) occurrence from the cursor, cycling.
  pub fn find_step(&mut self, forward: bool) {
    let matches = find_all(&self.lines(), &self.find, self.case_sensitive);
    if matches.is_empty() {
      self.status = Some("Not found".to_string());
      return;
    }
    let cursor = self.content.0.cursor();
    let here = cursor.position;
    let anchor = cursor.selection.unwrap_or(here);
    let (from_line, from_col) = if forward {
      (here.line, here.column.max(anchor.column))
    } else {
      (here.line, here.column.min(anchor.column))
    };
    let pick = if forward {
      matches
        .iter()
        .find(|(line, start, _)| (*line, *start) >= (from_line, from_col))
        .or_else(|| matches.first())
    } else {
      matches
        .iter()
        .rev()
        .find(|(line, start, _)| (*line, *start) < (from_line, from_col))
        .or_else(|| matches.last())
    };
    if let Some(found) = pick.copied() {
      self.select(found);
      self.status = Some(format!("{} matches", matches.len()));
    }
  }

  /// Replaces the selection if it matches the search, then moves to the next one.
  pub fn replace_one(&mut self) {
    let selected = self.content.0.selection().unwrap_or_default();
    let matches = if self.case_sensitive {
      selected == self.find
    } else {
      selected.to_lowercase() == self.find.to_lowercase()
    };
    if !self.find.is_empty() && matches {
      self
        .content
        .0
        .perform(Action::Edit(text_editor::Edit::Paste(std::sync::Arc::new(
          self.replace.clone(),
        ))));
      self.modified = true;
    }
    self.find_step(true);
  }

  /// Replaces all occurrences. Returns their count.
  pub fn replace_all(&mut self) -> usize {
    let matches = find_all(&self.lines(), &self.find, self.case_sensitive);
    if matches.is_empty() {
      self.status = Some("Not found".to_string());
      return 0;
    }
    let mut lines = self.lines();
    for (line, start, end) in matches.iter().rev() {
      lines[*line].replace_range(*start..*end, &self.replace);
    }
    let cursor = self.content.0.cursor();
    self.content = EditorContent(text_editor::Content::with_text(&lines.join("\n")));
    self.content.0.move_to(Cursor {
      position: cursor.position,
      selection: None,
    });
    self.modified = true;
    self.status = Some(format!("{} replaced", matches.len()));
    matches.len()
  }
}

impl App {
  /// Code editor messages.
  pub fn update_editor(&mut self, message: EditorMessage) -> Vec<Effect> {
    match message {
      EditorMessage::Open(target) => vec![Effect::OpenEditorFile(target)],
      EditorMessage::NewPlugin => {
        let file = (1..)
          .map(|n| format!("plugin-{n}.rhai"))
          .find(|file| !self.plugins.entries.iter().any(|entry| entry.file == *file))
          .unwrap_or_else(|| "plugin.rhai".to_string());
        let mut editor = CodeEditor::new(EditorTarget::Plugin(file), PLUGIN_TEMPLATE);
        editor.modified = true;
        self.ui.editor = Some(editor);
        Vec::new()
      }
      EditorMessage::Opened(target, Ok(text)) => {
        self.ui.editor = Some(CodeEditor::new(target, &text));
        Vec::new()
      }
      EditorMessage::Opened(_, Err(reason)) => {
        vec![Effect::Toast(reason.message(&self.i18n), ToastKind::Error)]
      }
      EditorMessage::Close => {
        let Some(editor) = &mut self.ui.editor else {
          return Vec::new();
        };
        if editor.modified {
          editor.confirm_close = true;
        } else {
          self.ui.editor = None;
        }
        Vec::new()
      }
      EditorMessage::CloseAnyway => {
        self.ui.editor = None;
        Vec::new()
      }
      EditorMessage::Saved(target, result) => self.editor_saved(target, result),
      other => {
        let Some(editor) = &mut self.ui.editor else {
          return Vec::new();
        };
        match other {
          EditorMessage::Action(action) => {
            if action.is_edit() {
              editor.modified = true;
            }
            editor.content.0.perform(action);
          }
          EditorMessage::ToggleFind => editor.find_open = !editor.find_open,
          EditorMessage::Find(text) => editor.find = text,
          EditorMessage::Replace(text) => editor.replace = text,
          EditorMessage::ToggleCase => editor.case_sensitive = !editor.case_sensitive,
          EditorMessage::Next => editor.find_step(true),
          EditorMessage::Previous => editor.find_step(false),
          EditorMessage::ReplaceOne => editor.replace_one(),
          EditorMessage::ReplaceAll => {
            editor.replace_all();
          }
          EditorMessage::KeepEditing => editor.confirm_close = false,
          EditorMessage::Save => {
            return vec![Effect::SaveEditorFile(
              editor.target.clone(),
              editor.content.0.text(),
            )];
          }
          EditorMessage::Open(_)
          | EditorMessage::NewPlugin
          | EditorMessage::Opened(..)
          | EditorMessage::Close
          | EditorMessage::CloseAnyway
          | EditorMessage::Saved(..) => {}
        }
        Vec::new()
      }
    }
  }

  fn editor_saved(
    &mut self,
    target: EditorTarget,
    result: Result<Option<EditorError>, EditorError>,
  ) -> Vec<Effect> {
    let problem = match result {
      Err(reason) => return vec![Effect::Toast(reason.message(&self.i18n), ToastKind::Error)],
      Ok(problem) => problem.map(|problem| problem.message(&self.i18n)),
    };
    if let Some(editor) = &mut self.ui.editor
      && editor.target == target
    {
      editor.modified = false;
      editor.confirm_close = false;
      editor.status = Some(problem.clone().unwrap_or_else(|| "Saved".to_string()));
    }
    let mut effects = Vec::new();
    match &target {
      // The active code is no longer the file's: the plugin stops; its consent (tied to the
      // hash) will be given again on reactivation, after reading the permissions.
      EditorTarget::Plugin(file) => {
        if self.plugins.names.remove(file).is_some() {
          effects.push(Effect::DeactivatePlugin(file.clone()));
        }
        effects.push(self.scan_plugins());
      }
      EditorTarget::Theme(id) => {
        effects.push(Effect::ListSettingsThemes);
        if problem.is_none() && self.settings.native_theme.as_deref() == Some(id.as_str()) {
          effects.extend(self.update(Message::SelectThemeFile(id.clone())));
        }
      }
    }
    if let Some(problem) = problem {
      effects.push(Effect::Toast(problem, ToastKind::Warning));
    }
    effects
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
  }

  #[test]
  fn find_all_respects_the_case_option() {
    let text = lines("let Track = track;\nTRACK");
    assert_eq!(find_all(&text, "track", true), vec![(0, 12, 17)]);
    assert_eq!(
      find_all(&text, "track", false),
      vec![(0, 4, 9), (0, 12, 17), (1, 0, 5)]
    );
    assert!(find_all(&text, "", false).is_empty());
  }

  #[test]
  fn next_and_previous_select_matches_in_a_loop() {
    let mut editor = CodeEditor::new(EditorTarget::Plugin("a.rhai".into()), "ab\nxab\nab");
    editor.find = "ab".into();
    editor.find_step(true);
    assert_eq!(editor.content.0.selection().as_deref(), Some("ab"));
    assert_eq!(editor.cursor_label(), (1, 3));
    editor.find_step(true);
    assert_eq!(editor.cursor_label(), (2, 4));
    editor.find_step(true);
    assert_eq!(editor.cursor_label(), (3, 3));
    editor.find_step(true);
    assert_eq!(editor.cursor_label(), (1, 3), "back to start");
    editor.find_step(false);
    assert_eq!(editor.cursor_label(), (3, 3));
  }

  #[test]
  fn replace_one_and_replace_all_mark_the_file_modified() {
    let mut editor = CodeEditor::new(EditorTarget::Plugin("a.rhai".into()), "one two one\nOne");
    editor.find = "one".into();
    editor.replace = "1".into();
    editor.find_step(true);
    editor.replace_one();
    assert!(editor.modified);
    assert_eq!(editor.content.0.text(), "1 two one\nOne");
    assert_eq!(editor.replace_all(), 2);
    assert_eq!(editor.content.0.text(), "1 two 1\n1");
  }

  #[test]
  fn the_column_counts_characters_not_bytes() {
    let mut editor = CodeEditor::new(EditorTarget::Plugin("a.rhai".into()), "é é x");
    editor.find = "x".into();
    editor.find_step(true);
    assert_eq!(editor.cursor_label(), (1, 6));
  }

  #[test]
  fn plugin_and_theme_files_are_checked_on_save() {
    let plugin = EditorTarget::Plugin("a.rhai".into());
    assert_eq!(check(&plugin, "// @name A\nfn on_ready() {}\n"), None);
    let err = check(&plugin, "// @name A\nfn on_ready( {\n").unwrap();
    assert!(err.to_string().contains("line 2"), "{err}");
    let unnamed = check(&plugin, "fn x() {}").unwrap();
    assert!(unnamed.to_string().contains("@name"));
    let theme = EditorTarget::Theme("nuit".into());
    assert_eq!(
      check(
        &theme,
        r##"{ "name": "Nuit", "mode": "dark", "source": "#5247D1" }"##
      ),
      None
    );
    assert!(check(&theme, "{").is_some());
  }

  #[test]
  fn targets_never_leave_their_folder() {
    assert!(EditorTarget::Plugin("../x.rhai".into()).path().is_err());
    assert!(EditorTarget::Plugin("x.js".into()).path().is_err());
    assert!(EditorTarget::Theme("../x".into()).path().is_err());
    assert!(EditorTarget::Plugin("ok.rhai".into()).path().is_ok());
  }

  #[test]
  fn read_and_write_refuse_files_over_one_megabyte() {
    let dir = crate::test_temp::TempDir::new("app-editor");
    let path = dir.join("big.rhai");
    let big = fs::File::create(&path).unwrap();
    big.set_len(MAX_EDITOR_BYTES + 1).unwrap();
    drop(big);
    assert_eq!(
      read_capped(&path),
      Err(EditorError::TooLargeToOpen(MAX_EDITOR_BYTES + 1))
    );
    let text = "x".repeat(MAX_EDITOR_BYTES as usize + 1);
    assert_eq!(
      write_capped(&dir.join("w.rhai"), &text),
      Err(EditorError::TooLarge(MAX_EDITOR_BYTES + 1))
    );
    write_capped(&dir.join("w.rhai"), "ok").unwrap();
    assert_eq!(read_capped(&dir.join("w.rhai")).unwrap(), "ok");
  }

  fn app() -> App {
    App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    )
  }

  #[test]
  fn closing_a_modified_file_asks_first() {
    let mut app = app();
    app.update_editor(EditorMessage::Opened(
      EditorTarget::Plugin("a.rhai".into()),
      Ok("x".into()),
    ));
    app.update_editor(EditorMessage::Action(Action::Edit(
      text_editor::Edit::Insert('y'),
    )));
    assert!(app.ui.editor.as_ref().unwrap().modified);
    app.update_editor(EditorMessage::Close);
    assert!(app.ui.editor.as_ref().unwrap().confirm_close);
    app.update_editor(EditorMessage::KeepEditing);
    assert!(!app.ui.editor.as_ref().unwrap().confirm_close);
    app.update_editor(EditorMessage::CloseAnyway);
    assert!(app.ui.editor.is_none());
  }

  #[test]
  fn ctrl_s_saves_the_current_text_then_restarts_an_edited_plugin() {
    let mut app = app();
    app.update_editor(EditorMessage::Opened(
      EditorTarget::Plugin("a.rhai".into()),
      Ok("// @name A\n".into()),
    ));
    let effects = app.update_editor(EditorMessage::Save);
    assert_eq!(
      effects,
      vec![Effect::SaveEditorFile(
        EditorTarget::Plugin("a.rhai".into()),
        "// @name A\n".into()
      )]
    );
    app.plugins.names.insert("a.rhai".into(), "A".into());
    let effects = app.update_editor(EditorMessage::Saved(
      EditorTarget::Plugin("a.rhai".into()),
      Ok(None),
    ));
    assert_eq!(effects[0], Effect::DeactivatePlugin("a.rhai".into()));
    let editor = app.ui.editor.as_ref().unwrap();
    assert!(!editor.modified);
    assert_eq!(editor.status.as_deref(), Some("Saved"));
  }

  #[test]
  fn a_new_plugin_starts_from_the_template_with_a_free_name() {
    let mut app = app();
    app.update_editor(EditorMessage::NewPlugin);
    let editor = app.ui.editor.as_ref().unwrap();
    assert_eq!(editor.target, EditorTarget::Plugin("plugin-1.rhai".into()));
    assert!(editor.modified);
    assert_eq!(check(&editor.target, &editor.content.0.text()), None);
  }

  #[test]
  fn find_all_gives_byte_positions_in_any_script() {
    let text = ["é日é日é".to_string(), String::new()];
    assert_eq!(find_all(&text, "日", true), vec![(0, 2, 5), (0, 7, 10)]);
    assert_eq!(find_all(&text, "é日é", false), vec![(0, 0, 7)]);
    assert!(find_all(&[String::new()], "é", true).is_empty());
    assert!(find_all(&text, "", true).is_empty());
  }
}
