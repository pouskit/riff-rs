//! Storage, Advanced, About, Custom themes, Plugins and Account categories of `#view-settings` (Riff 44.1.1).
//! The frame, the navigation and the common rows are in `settings.rs`; here: icon rows, pill buttons,
//! headers (`.ct-head`, About hero, account hero), card lists and the collapsible Advanced section.

use super::chrome::tip;
use super::settings::{
  NICKNAME_ID, Palette, VERSION, dropdown, input_control, options_of, row_radius, send, switch,
  with_alpha,
};
use crate::app::{App, Message};
use crate::backups::{self, counts_label, date_label};
use crate::code_editor::{EditorMessage, EditorTarget};
use crate::manage::human_size;
use crate::manage::{BREW_FFMPEG, FolderKind, ImportKind, ManageMessage, Progress};
use crate::offline::OfflineMessage;
use crate::plugins::PluginMessage;
use crate::prefs::{Category, Control, Entry, Panel, SettingsMessage, TextKey};
use crate::prefs_visual::VisualMessage;
use crate::settings::DiscordStatus;
use crate::system::update_install::{self, InstallState};
use crate::system::updates::{Outcome, UpdateState};
use crate::theme::tokens::settings::system as t;
use crate::theme::{fonts, icons, tokens};
use crate::ui::UiMessage;
use crate::ui_ids::{named, named_key};
use crate::user_data::YtmSyncState;
use crate::widgets::button::outlined;
use crate::widgets::dialog::Dialog;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::gradient::Linear;
use iced::widget::{
  Column, Row, button, column, container, mouse_area, responsive, row, space, stack, svg, text,
  text_input,
};
use iced::{
  Background, Border, Color, Element, Fill, Font, Padding, Radians, Shrink, Theme, border,
};
use riff_core::backup::Reason;
use riff_core::net::system_proxy::Notice;
use riff_core::services::tools::{Tool, ToolState};
use riff_plugins::{ConsentState, PluginEntry, PluginKind};

const PROXY_ID: &str = "settings-proxy";
const SVG_CACHE: &[u8] = include_bytes!("../../assets/icons/set-cache.svg");
const SVG_TOOL: &[u8] = include_bytes!("../../assets/icons/set-tool.svg");
const SVG_STORAGE: &[u8] = include_bytes!("../../assets/icons/set-storage.svg");
const SVG_IMPORT: &[u8] = include_bytes!("../../assets/icons/set-import.svg");
const SVG_EXPORT: &[u8] = include_bytes!("../../assets/icons/set-export.svg");
const SVG_FOLDER: &[u8] = include_bytes!("../../assets/icons/set-folder.svg");
const SVG_TRASH: &[u8] = include_bytes!("../../assets/icons/set-trash.svg");
const SVG_YOUTUBE_TILE: &[u8] = include_bytes!("../../assets/icons/set-yt-logo.svg");
const SVG_DISCORD: &[u8] = include_bytes!("../../assets/icons/acc-discord.svg");
const SVG_CHEVRON: &[u8] = include_bytes!("../../assets/icons/set-arrow.svg");
const SVG_RIFF: &[u8] = include_bytes!("../../assets/icons/riff-logo.svg");
/// Avatar of an account without a photo.
const SVG_PERSON: &[u8] = include_bytes!("../../assets/icons/sp-artists.svg");
const SATELLITE_SVG: [&[u8]; 7] = [
  include_bytes!("../../assets/icons/acc-soundcloud.svg"),
  include_bytes!("../../assets/icons/acc-wave.svg"),
  include_bytes!("../../assets/icons/acc-lastfm.svg"),
  include_bytes!("../../assets/icons/acc-discord.svg"),
  include_bytes!("../../assets/icons/acc-ytmusic.svg"),
  include_bytes!("../../assets/icons/acc-spotify.svg"),
  include_bytes!("../../assets/icons/acc-youtube.svg"),
];

fn rgb((r, g, b): t::Rgb8) -> Color {
  Color::from_rgb8(r, g, b)
}

/// SVG icon of `css_px` CSS pixels; `color` the tint (SVGs in `currentColor`), otherwise original colors.
fn glyph<'a>(bytes: &'static [u8], css_px: f32, color: Option<Color>) -> Element<'a, Message> {
  let size = tokens::css(css_px);
  let widget = svg(svg::Handle::from_memory(bytes))
    .width(size)
    .height(size);
  match color {
    Some(color) => widget
      .opacity(color.a)
      .style(move |_: &Theme, _| svg::Style {
        color: Some(Color { a: 1.0, ..color }),
      })
      .into(),
    None => widget.into(),
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
  /// `.btn-pill-primary`.
  Primary,
  /// `.btn-outline-pill`.
  Outline,
}

/// Dimensions d'un bouton en pastille.
#[derive(Clone, Copy)]
struct Size {
  height: f32,
  padding_x: f32,
  text: f32,
  font: Font,
}

impl Size {
  /// Buttons of the Storage and About rows: inline `padding` `6px 14px`, 12 px, weight 500.
  const ROW: Self = Self {
    height: t::BTN_HEIGHT,
    padding_x: t::BTN_PADDING_X,
    text: t::BTN_TEXT,
    font: fonts::MEDIUM,
  };
  /// Buttons without inline style: `.ct-head` headers.
  const HEAD: Self = Self {
    height: t::BTN_HEIGHT,
    padding_x: t::HEAD_BTN_PADDING_X,
    text: t::HEAD_BTN_TEXT,
    font: fonts::MEDIUM,
  };
  /// "Reconnect" of "Discord RPC": `padding: 4px 10px`, 12 px, height of `.btn-outline-pill`.
  const RECONNECT: Self = Self {
    height: t::BTN_HEIGHT,
    padding_x: tokens::css(10.0),
    text: t::BTN_TEXT,
    font: fonts::MEDIUM,
  };
  const SMALL: Self = Self {
    height: t::SMALL_BTN_HEIGHT,
    padding_x: t::BTN_PADDING_X,
    text: t::SMALL_BTN_TEXT,
    font: fonts::MEDIUM,
  };
  const SIGN: Self = Self {
    height: t::SMALL_BTN_HEIGHT,
    padding_x: t::SIGN_BTN_PADDING_X,
    text: t::SIGN_BTN_TEXT,
    font: fonts::MEDIUM,
  };
  /// Account `.acc-btn`.
  const ACCOUNT: Self = Self {
    height: t::ACC_BTN_HEIGHT,
    padding_x: t::ACC_BTN_PADDING_X,
    text: t::ACC_BTN_TEXT,
    font: fonts::SEMIBOLD,
  };
}

/// Pill button, with an optional icon before the label. Without message: disabled.
fn pill<'a>(
  p: Palette,
  label: String,
  kind: Kind,
  size: Size,
  lead: Option<&'static [u8]>,
  message: Option<Message>,
) -> Element<'a, Message> {
  let foreground = match kind {
    Kind::Primary => p.roles.on_primary,
    Kind::Outline => p.roles.variant,
  };
  let caption = text(label)
    .size(size.text)
    .font(size.font)
    .wrapping(text::Wrapping::None);
  let mut content = Row::new().spacing(t::ACC_BTN_GAP).align_y(Vertical::Center);
  if let Some(bytes) = lead {
    content = content.push(glyph(bytes, t::ACC_BTN_ICON, Some(foreground)));
  }
  let content = content.push(caption);
  let mut widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(Padding::from([0.0, size.padding_x]))
    .height(size.height)
    .style(move |theme, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let (background, color) = match (kind, hovered) {
        (Kind::Primary, false) => (p.roles.primary, p.roles.on_primary),
        (Kind::Primary, true) => (with_alpha(p.roles.primary, 0.9), p.roles.on_primary),
        (Kind::Outline, false) => (p.roles.high, p.roles.variant),
        (Kind::Outline, true) => (p.roles.highest, p.roles.on_surface),
      };
      let fade = if matches!(status, button::Status::Disabled) {
        0.4
      } else {
        1.0
      };
      outlined(
        theme,
        status,
        button::Style {
          background: Some(Background::Color(with_alpha(
            background,
            background.a * fade,
          ))),
          text_color: with_alpha(color, fade),
          border: border::rounded(9999),
          ..button::Style::default()
        },
      )
    });
  if let Some(message) = message.clone() {
    widget = widget.on_press(message);
  }
  focusable(widget)
    .on_activate(message)
    .radius(size.height / 2.0)
    .into()
}

/// Name of a row, 13 px weight 500 (`.setting-name`).
fn name<'a>(p: Palette, label: String) -> Element<'a, Message> {
  text(label)
    .size(tokens::settings::NAME_TEXT)
    .font(fonts::MEDIUM)
    .color(p.roles.on_surface)
    .into()
}

/// Description : `.setting-hint` (78 %, interligne 1,35) ou texte en ligne de 12 px en `outline` plein.
fn hint<'a>(p: Palette, hinted: bool, label: String) -> Element<'a, Message> {
  // A Windows path has nowhere to wrap: it breaks anywhere instead of running under the buttons.
  let line = text(label)
    .size(tokens::settings::HINT_TEXT)
    .wrapping(text::Wrapping::WordOrGlyph);
  if hinted {
    line
      .line_height(tokens::settings::HINT_LINE)
      .color(with_alpha(p.roles.outline, tokens::settings::HINT_OPACITY))
      .into()
  } else {
    line.color(p.roles.outline).into()
  }
}

/// Name and description of the entry.
fn name_column<'a>(app: &App, p: Palette, entry: &Entry, hinted: bool) -> Column<'a, Message> {
  let mut column = column![name(p, app.i18n.t(entry.label))].width(Fill);
  if hinted {
    column = column.spacing(tokens::css(2.0));
  }
  if !entry.hint.is_empty() {
    column = column.push(hint(p, hinted, app.i18n.t(entry.hint)));
  }
  column
}

/// Icon badge: 32 px on `surface-container-high`, icon in `primary`.
fn icon_disc<'a>(p: Palette, bytes: &'static [u8]) -> Element<'a, Message> {
  container(glyph(bytes, t::ICON_GLYPH, Some(p.roles.primary)))
    .center(t::ICON_CIRCLE)
    .style(move |_: &Theme| {
      container::Style::default()
        .background(p.roles.high)
        .border(border::rounded(t::ICON_CIRCLE / 2.0))
    })
    .into()
}

/// Icon row: badge, name, secondary texts, buttons on the right.
fn icon_row<'a>(
  p: Palette,
  lead: Element<'a, Message>,
  texts: Column<'a, Message>,
  actions: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
  let mut line = row![lead, texts.width(Fill)]
    .spacing(t::ICON_GAP)
    .align_y(Vertical::Center);
  if !actions.is_empty() {
    line = line.push(Row::with_children(actions).spacing(t::HEAD_ACTIONS_GAP));
  }
  let _ = p;
  line.into()
}

fn toggle_row<'a>(
  app: &App,
  p: Palette,
  entry: &Entry,
  hinted: bool,
  on: bool,
  message: Message,
) -> Element<'a, Message> {
  row![name_column(app, p, entry, hinted), switch(p, on, message)]
    .spacing(tokens::settings::ROW_TOP_GAP)
    .align_y(Vertical::Center)
    .into()
}

/// Message of the `OpenDialog` confirmation box.
fn confirm(app: &App, title: &str, body: &str, accept: &str, on_accept: Message) -> Message {
  Message::OpenDialog(
    Dialog {
      title: app.i18n.t(title),
      body: app.i18n.t(body),
      cancel: app.i18n.t("Cancel"),
      confirm: Some(app.i18n.t(accept)),
    },
    Some(Box::new(on_accept)),
  )
}

fn manage(message: ManageMessage) -> Message {
  Message::Manage(message)
}

fn progress_text(app: &App, progress: &Progress) -> Option<(String, bool)> {
  match progress {
    Progress::Idle => None,
    Progress::Running => Some((app.i18n.t("Please wait..."), false)),
    Progress::Done(message) => Some((app.i18n.t(message), false)),
    Progress::Failed(message) => Some((app.i18n.t(message), true)),
  }
}

// ---------------------------------------------------------------------------------------------
// Stockage
// ---------------------------------------------------------------------------------------------

fn tool_state_text(app: &App, tool: Tool) -> String {
  let tools = &app.ui.manage.tools;
  let status = &tools.status;
  if status.installed(tool) {
    app.i18n.t("Installed")
  } else if !status.downloadable(tool) {
    format!("{} ({BREW_FFMPEG})", app.i18n.t("Missing"))
  } else if tools.installing && tools.requested.contains(&tool) {
    let percent = status.progress_of(tool.name(), false);
    format!("{} {percent}%", app.i18n.t("Downloading..."))
  } else if status.failure().is_some() {
    app.i18n.t("Download failed")
  } else {
    app.i18n.t(match status.state_of(tool) {
      ToolState::Gone => "Removed",
      ToolState::Broken => "Does not start",
      ToolState::Installed | ToolState::Missing => "Missing",
    })
  }
}

fn tools_status(app: &App) -> String {
  Tool::ALL
    .map(|tool| format!("{}: {}", tool.name(), tool_state_text(app, tool)))
    .join("  ·  ")
}

fn storage_row<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
) -> Option<Element<'a, Message>> {
  let storage = &app.ui.manage.storage;
  let hinted = false;
  let two_lines = |extra: Option<String>| {
    let mut column = name_column(app, p, entry, hinted);
    if let Some(line) = extra {
      column = column.push(hint(p, hinted, line));
    }
    column
  };
  let outline = |label: &str, lead: Option<&'static [u8]>, message: Message| {
    pill(
      p,
      app.i18n.t(label),
      Kind::Outline,
      Size::ROW,
      lead,
      Some(message),
    )
  };
  let row = match (entry.label, entry.control) {
    ("Clear cache", _) => {
      let clear = confirm(
        app,
        "Clear cache",
        "Cached audio and thumbnails will be downloaded again when needed.",
        "Clear",
        manage(ManageMessage::ClearCache),
      );
      let line = icon_row(
        p,
        icon_disc(p, SVG_CACHE),
        name_column(app, p, entry, hinted),
        Vec::new(),
      );
      return Some(mouse_area(line).on_press(clear).into());
    }
    ("Offline music", _) => {
      let (tracks, bytes) = app.offline_totals();
      let total = format!(
        "{} \u{2022} {}",
        app.i18n.count(tracks, "1 track", "{count} tracks"),
        human_size(bytes)
      );
      let used = tracks > 0 || !app.data.offline_lists.is_empty();
      let remove = used.then(|| {
        confirm(
          app,
          "Offline music",
          "Remove all offline music? Your playlists and liked tracks stay in your library.",
          "Remove all",
          Message::Offline(OfflineMessage::RemoveAll),
        )
      });
      let actions = vec![pill(
        p,
        app.i18n.t("Remove all"),
        Kind::Outline,
        Size::ROW,
        None,
        remove,
      )];
      icon_row(
        p,
        icon_disc(p, SVG_STORAGE),
        two_lines(Some(total)),
        actions,
      )
    }
    ("Tools for downloads", _) => {
      let status = &app.ui.manage.tools.status;
      let missing = Tool::ALL
        .iter()
        .any(|tool| !status.installed(*tool) && status.downloadable(*tool));
      let installing = app.ui.manage.tools.installing;
      let actions = if !missing {
        Vec::new()
      } else {
        vec![pill(
          p,
          app.i18n.t("Download"),
          Kind::Primary,
          Size::ROW,
          None,
          (!installing).then_some(manage(ManageMessage::InstallTools)),
        )]
      };
      icon_row(
        p,
        icon_disc(p, SVG_TOOL),
        two_lines(Some(tools_status(app))),
        actions,
      )
    }
    ("Music folder", _) => icon_row(
      p,
      icon_disc(p, SVG_FOLDER),
      two_lines(Some(storage.data_dir.clone())),
      // "Change without moving" does not exist in Riff: riff-rs function kept next to "Change".
      vec![
        outline(
          "Change without moving",
          None,
          manage(ManageMessage::ChangeFolder(FolderKind::Data {
            move_data: false,
          })),
        ),
        outline(
          "Change",
          None,
          manage(ManageMessage::ChangeFolder(FolderKind::Data {
            move_data: true,
          })),
        ),
      ],
    ),
    ("Download folder", _) => icon_row(
      p,
      icon_disc(p, SVG_IMPORT),
      two_lines(Some(storage.download_dir.clone())),
      vec![
        outline("Reset", None, manage(ManageMessage::ResetDownloadFolder)),
        outline(
          "Change",
          None,
          manage(ManageMessage::ChangeFolder(FolderKind::Download)),
        ),
      ],
    ),
    ("Playlists (JSON)", _) => icon_row(
      p,
      icon_disc(p, SVG_EXPORT),
      two_lines(None),
      vec![
        outline("Export", None, manage(ManageMessage::ExportPlaylists)),
        outline("Import", None, manage(ManageMessage::ImportJsonPick)),
      ],
    ),
    ("Backups", _) => backups_row(app, p, entry),
    _ => return None,
  };
  Some(row)
}

/// The "Backups" line, then one row per copy with its "Restore".
fn backups_row<'a>(app: &'a App, p: Palette, entry: &'static Entry) -> Element<'a, Message> {
  let head = icon_row(
    p,
    icon_disc(p, SVG_CACHE),
    name_column(app, p, entry, false),
    Vec::new(),
  );
  let backups = &app.ui.manage.backups;
  let Some(copies) = &backups.list else {
    return head;
  };
  let mut list = Column::new()
    .spacing(tokens::css(10.0))
    .padding(Padding::ZERO.left(t::ICON_CIRCLE + t::ICON_GAP));
  if copies.is_empty() {
    list = list.push(hint(p, false, app.i18n.t("No backup yet")));
  }
  let today = jiff::ZonedDateTime::now().date();
  for copy in copies {
    let reason = match copy.reason {
      Some(Reason::Import) => Some("Before an import"),
      Some(Reason::Restore) => Some("Before a restore"),
      Some(Reason::Upgrade) => Some("Before an update"),
      Some(Reason::Daily) | None => None,
    };
    let mut detail = counts_label(&app.i18n, copy.likes, copy.playlists);
    if let Some(reason) = reason {
      detail = format!("{detail} · {}", app.i18n.t(reason));
    }
    let mut texts = column![
      name(p, date_label(&app.i18n, copy.at, today)),
      hint(p, false, detail),
    ]
    .width(Fill);
    if !copy.restorable {
      texts = texts.push(hint(p, false, app.i18n.t(backups::NEWER)));
    }
    let restore = (copy.restorable && !backups.restoring).then(|| {
      confirm(
        app,
        "Restore this backup?",
        "Your library and settings are replaced with this copy. A copy of the current state is kept first.",
        "Restore",
        manage(ManageMessage::RestoreBackup(copy.name.clone())),
      )
    });
    let restore = pill(
      p,
      app.i18n.t("Restore"),
      Kind::Outline,
      Size::ROW,
      None,
      restore,
    );
    list = list.push(
      row![texts, restore]
        .spacing(t::ICON_GAP)
        .align_y(Vertical::Center),
    );
  }
  column![head, list].spacing(tokens::css(10.0)).into()
}

/// Account replacement: confirmation before reading the file.
fn import_account(app: &App) -> Message {
  confirm(
    app,
    "Import Riff account",
    "Importing an account will replace your current data.",
    "Import",
    manage(ManageMessage::ImportAccount),
  )
}

/// Status line under the Storage list: last export, import or folder change.
fn storage_tail<'a>(app: &App, p: Palette) -> Option<Element<'a, Message>> {
  let storage = &app.ui.manage.storage;
  let mut lines = Column::new().spacing(tokens::css(4.0));
  let mut any = false;
  if storage.restart_needed {
    any = true;
    lines = lines.push(hint(
      p,
      false,
      app.i18n.t("Restart Riff to use the new folder."),
    ));
  }
  if let Some((line, failed)) = progress_text(app, &storage.progress) {
    any = true;
    let color = if failed {
      error_color(app)
    } else {
      p.roles.variant
    };
    lines = lines.push(text(line).size(tokens::settings::HINT_TEXT).color(color));
  }
  any.then(|| {
    container(lines)
      .padding(Padding::ZERO.left(tokens::css(14.0)).top(tokens::css(8.0)))
      .into()
  })
}

fn error_color(app: &App) -> Color {
  let error = app.theme.scheme.error;
  Color::from_rgb8(error.red, error.green, error.blue)
}

// ---------------------------------------------------------------------------------------------
// Advanced
// ---------------------------------------------------------------------------------------------

/// `#btn-toggle-adv-section`: title and chevron; the chevron turns when the section is expanded.
fn advanced_header<'a>(app: &App, p: Palette) -> Element<'a, Message> {
  let open = app.settings.adv_open;
  let size = tokens::css(18.0);
  let mut chevron = svg(svg::Handle::from_memory(SVG_CHEVRON))
    .width(size)
    .height(size)
    .style(move |_: &Theme, _| svg::Style {
      color: Some(p.roles.outline),
    });
  if open {
    chevron = chevron.rotation(iced::Rotation::Solid(Radians::PI));
  }
  let title = text(app.i18n.t("Advanced"))
    .size(t::SECTION_TITLE_TEXT)
    .font(fonts::MEDIUM)
    .color(with_alpha(p.roles.variant, t::SECTION_TITLE_OPACITY));
  let line = row![title, space().width(Fill), chevron].align_y(Vertical::Center);
  // `.adv-items-list`: `padding-top: 12px`, only when the section is expanded.
  let below = if open { tokens::css(12.0) } else { 0.0 };
  let widget = button(
    container(line)
      .padding(Padding::from([t::ADV_HEADER_PADDING_Y, 0.0]).bottom(below))
      .width(Fill),
  )
  .padding(0)
  .width(Fill)
  .on_press(send(SettingsMessage::ToggleAdvanced))
  .style(|_, _| button::Style::default());
  focusable(widget)
    .on_activate(Some(send(SettingsMessage::ToggleAdvanced)))
    .into()
}

fn proxy_item<'a>(app: &App, p: Palette, proxy: &str, selected: bool) -> Element<'a, Message> {
  let color = if selected {
    p.roles.on_primary
  } else {
    p.roles.on_surface
  };
  let remove = button(icons::glyph_px(icons::CLOSE, 14.0))
    .padding(tokens::css(4.0))
    .on_press(manage(ManageMessage::ProxyRemove(proxy.to_string())))
    .style(move |theme, status| {
      outlined(
        theme,
        status,
        button::Style {
          text_color: color,
          border: border::rounded(9999),
          ..button::Style::default()
        },
      )
    });
  let line = container(
    row![
      text(proxy.to_string())
        .size(tokens::settings::NAME_TEXT)
        .color(color)
        .width(Fill),
      tip(remove.into(), app.i18n.t("Remove"))
    ]
    .align_y(Vertical::Center)
    .spacing(tokens::css(10.0)),
  )
  .padding([t::PROXY_ITEM_PADDING_Y, t::PROXY_ITEM_PADDING_X])
  .width(Fill)
  .style(move |_: &Theme| {
    container::Style::default()
      .background(if selected {
        p.roles.primary
      } else {
        p.roles.container
      })
      .border(border::rounded(t::PROXY_ITEM_RADIUS))
  });
  mouse_area(line)
    .on_press(manage(ManageMessage::ProxySelect(proxy.to_string())))
    .into()
}

/// What Riff goes through since its launch, then what waits for a restart. `true`: said in the error color.
fn proxy_lines(app: &App) -> Vec<(String, bool)> {
  let storage = &app.ui.manage.storage;
  let said = |key, proxy: &str| app.i18n.t(key).replace("{proxy}", proxy);
  let notice = storage.system_proxy.as_ref().map(|notice| match notice {
    Notice::InUse(proxy) if storage.proxy_at_launch.is_some() => {
      (said("Riff goes through {proxy}", proxy), false)
    }
    Notice::InUse(proxy) => (said("System proxy in use: {proxy}", proxy), false),
    Notice::Silent(proxy) => (
      said("{proxy} does not answer: Riff stays offline until it does", proxy),
      true,
    ),
    Notice::Unreadable => (app.i18n.t("Riff cannot read this proxy address"), true),
    Notice::Credentials => (
      app
        .i18n
        .t("The proxy asks for a user name and a password"),
      false,
    ),
    Notice::Script => (
      app.i18n.t(
        "Your PC uses an automatic proxy script (PAC). Riff cannot read it: ask for a fixed proxy address and set it in Windows.",
      ),
      false,
    ),
  });
  let pending = app
    .proxy_pending()
    .then(|| (app.i18n.t("Restart Riff to apply"), false));
  notice.into_iter().chain(pending).collect()
}

/// `#setting-proxy-manager`: switch, then field, "+", "Test" and list.
fn proxy_row<'a>(app: &'a App, p: Palette, entry: &'static Entry) -> Element<'a, Message> {
  let settings = &app.settings;
  let storage = &app.ui.manage.storage;
  // `toggle_row`, its switch named for the UI driver.
  let toggle = switch(
    p,
    settings.proxy_enabled,
    manage(ManageMessage::ProxyToggle(!settings.proxy_enabled)),
  );
  let top = row![
    name_column(app, p, entry, true),
    named("proxy-switch", toggle)
  ]
  .spacing(tokens::settings::ROW_TOP_GAP)
  .align_y(Vertical::Center);
  let input = container(focusable(
    text_input(
      &app
        .i18n
        .t("socks5://127.0.0.1:10808 or http://user:pass@ip:port"),
      &storage.proxy_input,
    )
    .id(PROXY_ID)
    .on_input(|value| manage(ManageMessage::ProxyInput(value)))
    .on_submit(manage(ManageMessage::ProxyAdd))
    .size(t::PROXY_INPUT_TEXT)
    .padding(Padding::from([0.0, t::PROXY_INPUT_PADDING_X]))
    .style(move |_, _| text_input::Style {
      background: Background::Color(p.roles.container),
      border: border::rounded(t::PROXY_INPUT_RADIUS),
      icon: p.roles.variant,
      placeholder: with_alpha(p.roles.variant, 0.7),
      value: p.roles.on_surface,
      selection: with_alpha(p.roles.primary, 0.4),
    }),
  ))
  .height(t::PROXY_HEIGHT)
  .align_y(Vertical::Center)
  .width(Fill);
  let add = Size {
    height: t::PROXY_HEIGHT,
    padding_x: t::BTN_PADDING_X,
    text: t::PROXY_ADD_TEXT,
    font: fonts::SEMIBOLD,
  };
  let test = Size {
    height: t::PROXY_HEIGHT,
    padding_x: t::BTN_PADDING_X,
    text: t::PROXY_TEST_TEXT,
    font: fonts::MEDIUM,
  };
  let controls = row![
    input,
    container(pill(
      p,
      "+".to_string(),
      Kind::Primary,
      add,
      None,
      Some(manage(ManageMessage::ProxyAdd))
    ))
    .center_x(Shrink)
    .width(Shrink)
    .style(|_: &Theme| container::Style::default()),
    pill(
      p,
      app.i18n.t("Test"),
      Kind::Outline,
      test,
      None,
      settings
        .proxy_active
        .is_some()
        .then_some(manage(ManageMessage::ProxyTest))
    ),
  ]
  .spacing(t::PROXY_INPUT_GAP)
  .align_y(Vertical::Center);
  let list: Element<'a, Message> = if settings.proxy_list.is_empty() {
    container(
      text(app.i18n.t("No proxies configured"))
        .size(t::PROXY_EMPTY_TEXT)
        .color(with_alpha(p.roles.on_surface, t::PROXY_EMPTY_OPACITY)),
    )
    .padding([t::PROXY_EMPTY_PADDING_Y, t::PROXY_EMPTY_PADDING_X])
    .into()
  } else {
    Column::with_children(settings.proxy_list.iter().map(|proxy| {
      let selected = settings.proxy_active.as_deref() == Some(proxy.as_str());
      proxy_item(app, p, proxy, selected)
    }))
    .spacing(t::PROXY_LIST_GAP)
    .width(Fill)
    .into()
  };
  let mut body = column![top].spacing(t::PROXY_GAP).width(Fill);
  for (line, failed) in proxy_lines(app) {
    body = body.push(if failed {
      text(line)
        .size(t::PROXY_EMPTY_TEXT)
        .color(error_color(app))
        .into()
    } else {
      hint(p, true, line)
    });
  }
  body = body.push(controls).push(list);
  if let Some((line, failed)) = progress_text(app, &storage.proxy_test) {
    let color = if failed {
      error_color(app)
    } else {
      p.roles.variant
    };
    body = body.push(text(line).size(t::PROXY_EMPTY_TEXT).color(color));
  }
  body.into()
}

/// `#setting-yt-account`: YouTube tile, connection state, sign-in, sync of the liked songs and sign-out.
fn youtube_row<'a>(app: &'a App, p: Palette, entry: &'static Entry) -> Element<'a, Message> {
  let youtube = &app.ui.manage.youtube;
  let connected = app.settings.ytm_account;
  let ended = app.data.ytm_sync.state != YtmSyncState::Ok;
  let tile = container(glyph(SVG_YOUTUBE_TILE, 20.0, None))
    .center(t::YT_TILE)
    .style(|_: &Theme| {
      container::Style::default()
        .background(Color::WHITE)
        .border(border::rounded(t::YT_TILE_RADIUS))
    });
  let lines: &[&str] = if connected {
    &["Signed in", crate::ytm_sync::SENT, crate::ytm_sync::READ]
  } else {
    &["Not connected", crate::ytm_sync::TAKEOUT_HINT]
  };
  let mut texts = lines.iter().fold(
    column![name(p, app.i18n.t(entry.label))].spacing(tokens::css(2.0)),
    |texts, line| texts.push(hint(p, true, app.i18n.t(line))),
  );
  let gap = Padding::ZERO.top(tokens::css(6.0));
  let busy = youtube.busy();
  let action = |label: &str, kind, message: Option<ManageMessage>| {
    pill(
      p,
      app.i18n.t(label),
      kind,
      Size::SIGN,
      None,
      message.map(manage),
    )
  };
  let mut actions = Vec::new();
  if cfg!(windows) && (!connected || ended) {
    actions.push(action(
      "Sign in to YouTube",
      Kind::Primary,
      (!busy).then_some(ManageMessage::YtmSignIn),
    ));
  }
  if connected {
    let daily = app.settings.ytm_daily;
    let toggle = switch(p, daily, manage(ManageMessage::YtmDaily(!daily)));
    texts = texts.push(
      container(
        row![
          column![
            name(p, app.i18n.t(crate::ytm_sync::DAILY)),
            hint(p, true, app.i18n.t(crate::ytm_sync::DAILY_HINT)),
          ]
          .spacing(tokens::css(2.0))
          .width(Fill),
          named("ytm-daily-switch", toggle),
        ]
        .spacing(tokens::settings::ROW_TOP_GAP)
        .align_y(Vertical::Center),
      )
      .padding(gap),
    );
    if youtube.pending > 0 {
      texts = texts.push(
        container(
          row![
            hint(
              p,
              true,
              crate::ytm_sync::pending_line(&app.i18n, youtube.pending)
            ),
            pill(
              p,
              crate::ytm_sync::remove_label(&app.i18n, youtube.pending),
              Kind::Outline,
              Size::SMALL,
              None,
              Some(manage(ManageMessage::YtmRemovePending)),
            ),
          ]
          .spacing(tokens::css(8.0))
          .align_y(Vertical::Center),
        )
        .padding(gap),
      );
    }
    actions.push(action(
      "Sync now",
      Kind::Outline,
      (!busy && !ended).then_some(ManageMessage::YtmSyncNow),
    ));
    actions.push(action(
      "Sign out",
      Kind::Outline,
      Some(ManageMessage::YtmSignOut),
    ));
  }
  let small = |label: &str, message: Option<ManageMessage>| {
    pill(
      p,
      app.i18n.t(label),
      Kind::Outline,
      Size::SMALL,
      None,
      message.map(manage),
    )
  };
  let mut others = Row::new().spacing(tokens::css(6.0)).push(small(
    "Import from Google Takeout",
    (!youtube.takeout_busy).then_some(ManageMessage::TakeoutPick),
  ));
  if youtube.webview_missing {
    others = others.push(small("Get WebView2", Some(ManageMessage::YtmGetWebView2)));
  }
  texts = texts.push(container(others.wrap()).padding(gap));
  if let Some((line, failed)) = youtube_status(app) {
    let color = if failed {
      error_color(app)
    } else {
      p.roles.variant
    };
    texts =
      texts.push(container(text(line).size(tokens::settings::HINT_TEXT).color(color)).padding(gap));
  }
  icon_row(p, tile.into(), texts, actions)
}

/// Line under the YouTube tile: what is happening now, else the outcome of the last sync.
fn youtube_status(app: &App) -> Option<(String, bool)> {
  let youtube = &app.ui.manage.youtube;
  progress_text(app, &youtube.progress).or_else(|| {
    (!youtube.line.is_empty()).then(|| (app.i18n.t(&youtube.line), youtube.line_failed))
  })
}

fn advanced_row<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
) -> Option<(Element<'a, Message>, bool)> {
  let plain = |element| Some((element, false));
  let hinted = |element| Some((element, true));
  match (entry.label, entry.control) {
    ("In-app proxy (YouTube / SoundCloud bypass)", _) => hinted(proxy_row(app, p, entry)),
    ("Song quality", Control::Choice(key, options)) => {
      let select = named_key(
        "settings",
        &key,
        dropdown(
          p,
          options_of(app, options),
          app.text_pref(key),
          move |value| send(SettingsMessage::SetText(key, value)),
        ),
      );
      hinted(
        row![
          name_column(app, p, entry, true),
          container(select).width(tokens::settings::DROPDOWN_WIDTH)
        ]
        .spacing(tokens::settings::ROW_TOP_GAP)
        .align_y(Vertical::Center)
        .into(),
      )
    }
    ("Legacy media key capture (Windows)", Control::Toggle(key)) => {
      // Riff: enabled = key capture. riff-rs: `MediaSession` enabled = system overlay, reverse meaning.
      let capture = !app.bool_pref(key);
      plain(toggle_row(
        app,
        p,
        entry,
        false,
        capture,
        send(SettingsMessage::SetBool(key, capture)),
      ))
    }
    // riff-rs settings that Riff does not have: same rows as Riff's.
    ("Update yt-dlp automatically", _) => {
      let on = app.ui.manage.storage.yt_dlp_auto_update;
      hinted(toggle_row(
        app,
        p,
        entry,
        true,
        on,
        manage(ManageMessage::YtDlpAutoUpdate(!on)),
      ))
    }
    ("Global shortcuts", _) => plain(icon_row_plain(
      p,
      {
        let names = column![name(p, app.i18n.t(entry.label))];
        match shortcuts_text(app) {
          Some(state) => names
            .push(container(hint(p, false, state)).padding(Padding::ZERO.top(tokens::css(6.0)))),
          None => names,
        }
      },
      vec![pill(
        p,
        app.i18n.t("See all shortcuts"),
        Kind::Outline,
        Size::SMALL,
        None,
        Some(Message::Ui(UiMessage::ShowShortcuts)),
      )],
    )),
    (_, Control::Panel(Panel::JamServers)) => {
      let addresses = || jam_addresses(app, p);
      hinted(unfold_row(app, p, entry, Panel::JamServers, addresses))
    }
    (_, Control::Toggle(key)) => {
      let on = app.bool_pref(key);
      plain(toggle_row(
        app,
        p,
        entry,
        false,
        on,
        send(SettingsMessage::SetBool(key, !on)),
      ))
    }
    (_, Control::VisualToggle(key)) => {
      let on = app.visual_bool(key);
      plain(toggle_row(
        app,
        p,
        entry,
        false,
        on,
        send(SettingsMessage::Visual(VisualMessage::Bool(key, !on))),
      ))
    }
    _ => None,
  }
}

/// The two addresses of `Jam servers`, empty for the default ones.
fn jam_addresses<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
  let address = |label: &str, help: &str, key: TextKey| {
    column![
      name(p, app.i18n.t(label)),
      hint(p, true, app.i18n.t(help)),
      input_control(app, key)
    ]
    .spacing(tokens::css(4.0))
  };
  column![
    address(
      "Jam relay URL",
      "Leave empty to use the default encrypted relays",
      TextKey::JamRelay
    ),
    address(
      "Jam rendezvous URL",
      "Leave empty to use the default server that resolves Jam codes",
      TextKey::JamRendezvous
    ),
  ]
  .spacing(tokens::settings::ROW_GAP)
  .into()
}

fn icon_row_plain<'a>(
  p: Palette,
  texts: Column<'a, Message>,
  actions: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
  let mut line = row![texts.width(Fill)]
    .spacing(tokens::settings::ROW_TOP_GAP)
    .align_y(Vertical::Center);
  if !actions.is_empty() {
    line = line.push(Row::with_children(actions).spacing(t::HEAD_ACTIONS_GAP));
  }
  let _ = p;
  line.into()
}

// ---------------------------------------------------------------------------------------------
// About
// ---------------------------------------------------------------------------------------------

/// Under "Global shortcuts": those the system refused, written as in the window of all shortcuts. `None`: all work.
fn shortcuts_text(app: &App) -> Option<String> {
  #[cfg(any(windows, target_os = "linux"))]
  {
    let refused: Vec<String> = crate::shortcuts::EVERYWHERE
      .entries
      .iter()
      .filter(|entry| {
        matches!(entry.handler, crate::shortcuts::Handler::Global(command)
          if crate::shortcuts::is_refused(command))
      })
      .map(|entry| {
        format!(
          "{} ({}): {}",
          app.i18n.t(entry.label),
          app.i18n.t(entry.keys),
          app.i18n.t("already used by another program")
        )
      })
      .collect();
    (!refused.is_empty()).then(|| refused.join("\n"))
  }
  #[cfg(not(any(windows, target_os = "linux")))]
  {
    Some(app.i18n.t("Not available on this system."))
  }
}

fn update_lines<'a>(app: &App, p: Palette) -> Vec<Element<'a, Message>> {
  let line = |content: String| hint(p, false, content);
  match &app.update {
    UpdateState::Idle | UpdateState::Checking => Vec::new(),
    UpdateState::Done(Outcome::UpToDate) => vec![line(app.i18n.t("You are up to date."))],
    UpdateState::Done(Outcome::NoRelease) => vec![line(app.i18n.t("No public release found."))],
    UpdateState::Done(Outcome::Available(release)) => vec![line(format!(
      "{} {}",
      app.i18n.t("Version available:"),
      release.version
    ))],
    UpdateState::Failed(error) => vec![line(format!(
      "{} {}",
      app.i18n.t("Update check failed:"),
      error.message(&app.i18n)
    ))],
  }
  .into_iter()
  .chain(install_line(app).map(line))
  .collect()
}

/// Download and install state, only once started.
pub(super) fn install_line(app: &App) -> Option<String> {
  Some(match &app.install {
    InstallState::Idle => return None,
    InstallState::Downloading(percent) => format!("{} {percent} %", app.i18n.t("Downloading…")),
    InstallState::Verifying => app.i18n.t("Verifying…"),
    InstallState::Launched => app.i18n.t("Installing: Riff closes and restarts."),
    InstallState::Failed(error) => format!("{} {error}", app.i18n.t("Update failed:")),
  })
}

/// "Download and install": only when a newer version is offered, on Windows, outside the installation.
pub(super) fn can_start_install(app: &App) -> bool {
  update_install::can_install()
    && matches!(app.install, InstallState::Idle | InstallState::Failed(_))
}

fn about_row<'a>(app: &'a App, p: Palette, entry: &'static Entry) -> Option<Element<'a, Message>> {
  let outline = |label: &str, message: Message| {
    pill(
      p,
      app.i18n.t(label),
      Kind::Outline,
      Size::ROW,
      None,
      Some(message),
    )
  };
  match entry.label {
    "Riff" => {
      let mut texts = column![
        name(p, app.i18n.t("Riff")),
        hint(p, false, format!("{} {}", app.i18n.t("Version"), VERSION))
      ];
      for line in update_lines(app, p) {
        texts = texts.push(line);
      }
      let checking = app.update == UpdateState::Checking;
      let mut actions = vec![pill(
        p,
        app.i18n.t(if checking {
          "Checking…"
        } else {
          "Check for updates"
        }),
        Kind::Primary,
        Size::ROW,
        None,
        (!checking).then_some(Message::UpdateCheck),
      )];
      if let UpdateState::Done(Outcome::Available(_)) = &app.update {
        if update_install::can_install() {
          actions.push(pill(
            p,
            app.i18n.t("Download and install"),
            Kind::Primary,
            Size::ROW,
            None,
            can_start_install(app).then_some(Message::UpdateInstall),
          ));
        }
        actions.push(outline("Open release page", Message::OpenReleasePage));
      }
      Some(icon_row_plain(p, texts, actions))
    }
    "Support Riff" => Some(icon_row_plain(
      p,
      column![name(p, app.i18n.t("Support Riff"))],
      vec![outline("Donate on Ko-fi", Message::OpenSupportPage)],
    )),
    "Diagnostics" => Some(icon_row_plain(
      p,
      column![name(p, app.i18n.t("Diagnostics"))],
      vec![outline(
        "Copy diagnostics",
        manage(ManageMessage::CopyDiagnostics),
      )],
    )),
    "Logs" => {
      let mut actions = vec![outline("Open logs folder", manage(ManageMessage::OpenLogs))];
      if app.ui.manage.storage.crash_report {
        actions.push(outline(
          "Open last crash report",
          manage(ManageMessage::OpenCrashReport(None)),
        ));
      }
      Some(icon_row_plain(
        p,
        column![name(p, app.i18n.t("Logs"))],
        actions,
      ))
    }
    _ => None,
  }
}

/// About page banner: purple background and central "cookie", title below.
fn about_hero<'a>(p: Palette) -> Element<'a, Message> {
  let radius = border::Radius {
    top_left: t::HERO_RADIUS_TOP,
    top_right: t::HERO_RADIUS_TOP,
    bottom_right: t::HERO_RADIUS_BOTTOM,
    bottom_left: t::HERO_RADIUS_BOTTOM,
  };
  let background = Linear::new(Radians::PI)
    .add_stop(0.0, rgb(t::HERO_TOP))
    .add_stop(0.52, rgb(t::HERO_MIDDLE))
    .add_stop(1.0, rgb(t::HERO_BOTTOM));
  let cookie = container(glyph(SVG_RIFF, 46.0, Some(rgb(t::COOKIE_LOGO_COLOR))))
    .center(t::COOKIE)
    .style(move |_: &Theme| {
      container::Style::default()
        .background(rgb(t::COOKIE_COLOR))
        .border(border::rounded(t::COOKIE * 0.34))
    });
  let banner = container(cookie)
    .center_x(Fill)
    .center_y(t::HERO_HEIGHT)
    .style(move |_: &Theme| {
      container::Style::default()
        .background(Background::Gradient(background.into()))
        .border(Border::default().rounded(radius))
    });
  let title = text("Riff")
    .size(t::HERO_TITLE_TEXT)
    .font(fonts::BOLD)
    .color(p.roles.on_surface);
  column![banner, title]
    .spacing(t::HERO_GAP)
    .align_x(Horizontal::Center)
    .width(Fill)
    .padding(Padding::ZERO.bottom(t::HERO_MARGIN_BOTTOM))
    .into()
}

// ---------------------------------------------------------------------------------------------
// Compte
// ---------------------------------------------------------------------------------------------

/// Account hero: gradient tinted by the avatar, logo pattern, 96 px avatar and editable username.
fn account_hero<'a>(app: &'a App) -> Element<'a, Message> {
  let background = Linear::new(Radians::PI)
    .add_stop(0.0, rgb(t::ACCOUNT_C1))
    .add_stop(1.0, rgb(t::ACCOUNT_C2));
  let radius = t::ACCOUNT_RADIUS;
  let nickname = app.text_pref(TextKey::Nickname).to_string();
  let input = text_input(&app.i18n.t("User"), &nickname)
    .id(NICKNAME_ID)
    .on_input(|value| send(SettingsMessage::SetText(TextKey::Nickname, value)))
    .size(t::ACCOUNT_NAME_TEXT)
    .font(fonts::BOLD)
    .align_x(Horizontal::Center)
    .padding(Padding::from([tokens::css(2.0), tokens::css(10.0)]))
    .width(tokens::css(260.0))
    .style(|_, status| {
      let active = matches!(
        status,
        text_input::Status::Hovered | text_input::Status::Focused { .. }
      );
      text_input::Style {
        background: Background::Color(if active {
          Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
          Color::TRANSPARENT
        }),
        border: border::rounded(tokens::css(10.0)),
        icon: Color::WHITE,
        placeholder: Color::from_rgba(1.0, 1.0, 1.0, 0.6),
        value: Color::WHITE,
        selection: Color::from_rgba(1.0, 1.0, 1.0, 0.3),
      }
    });
  let avatar = container(glyph(SVG_PERSON, 48.0, Some(rgb(t::COOKIE_COLOR))))
    .center(t::ACCOUNT_AVATAR)
    .style(|_: &Theme| {
      container::Style::default()
        .background(Color::from_rgba(0.0, 0.0, 0.0, 0.25))
        .border(border::rounded(t::ACCOUNT_AVATAR / 2.0))
    });
  let pattern = responsive(move |size| {
    let fill = container(space())
      .width(Fill)
      .height(Fill)
      .style(move |_: &Theme| {
        container::Style::default()
          .background(Background::Gradient(background.into()))
          .border(border::rounded(radius))
      });
    let mut layers = stack![fill].width(Fill).height(Fill);
    for (top, left, scale, opacity) in t::PATTERN {
      layers = layers.push(
        container(glyph(
          SVG_RIFF,
          t::PATTERN_SIZE * scale,
          Some(Color::from_rgba(0.0, 0.0, 0.0, t::PATTERN_ALPHA * opacity)),
        ))
        .padding(Padding::ZERO.top(size.height * top).left(size.width * left)),
      );
    }
    layers.into()
  });
  let center = container(
    column![avatar, input]
      .spacing(t::ACCOUNT_CENTER_GAP)
      .align_x(Horizontal::Center),
  )
  .center(Fill);
  container(stack![pattern, center])
    .height(t::ACCOUNT_HEIGHT + t::ACCOUNT_MARGIN_BOTTOM)
    .width(Fill)
    .padding(Padding::ZERO.bottom(t::ACCOUNT_MARGIN_BOTTOM))
    .into()
}

/// Satellites around the logo: `.acc-orbital-widget`.
fn orbital<'a>() -> Element<'a, Message> {
  let mut layers = stack![space().width(t::ORBIT).height(t::ORBIT)]
    .width(t::ORBIT)
    .height(t::ORBIT);
  let offset = (t::ORBIT - t::ORBIT_CENTER) / 2.0;
  layers = layers.push(
    container(glyph(SVG_RIFF, 66.0, Some(Color::WHITE)))
      .padding(Padding::ZERO.top(offset).left(offset)),
  );
  for (index, (top, left, color, px)) in t::SATELLITES.into_iter().enumerate() {
    let disc = container(glyph(SATELLITE_SVG[index], px, None))
      .center(t::SATELLITE)
      .style(move |_: &Theme| {
        container::Style::default()
          .background(rgb(color))
          .border(border::rounded(t::SATELLITE / 2.0))
      });
    layers = layers
      .push(container(disc).padding(Padding::ZERO.top(tokens::css(top)).left(tokens::css(left))));
  }
  layers.into()
}

fn account_row<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
) -> Option<(Element<'a, Message>, Padding)> {
  let acc = |label: &str, kind: Kind, message: Message| {
    pill(
      p,
      app.i18n.t(label),
      kind,
      Size::ACCOUNT,
      None,
      Some(message),
    )
  };
  let row = match entry.label {
    "Profile avatar" => (
      icon_row_plain(
        p,
        name_column(app, p, entry, true),
        vec![acc(
          "Reset avatar",
          Kind::Outline,
          send(SettingsMessage::ResetAvatar),
        )],
      ),
      hint_padding(),
    ),
    "Export Riff account (.rfacc)" => (
      icon_row_plain(
        p,
        name_column(app, p, entry, true),
        vec![acc(
          "Export",
          Kind::Primary,
          manage(ManageMessage::ExportAccount),
        )],
      ),
      hint_padding(),
    ),
    "Import Riff account (.rfacc)" => (
      icon_row_plain(
        p,
        name_column(app, p, entry, true),
        vec![acc("Import", Kind::Outline, import_account(app))],
      ),
      hint_padding(),
    ),
    "Connected services" => {
      let texts = column![
        text(app.i18n.t(entry.label))
          .size(t::SERVICES_NAME_TEXT)
          .font(fonts::SEMIBOLD)
          .color(p.roles.on_surface),
        container(
          text(app.i18n.t(entry.hint))
            .size(tokens::settings::HINT_TEXT)
            .line_height(1.45)
            .color(with_alpha(p.roles.outline, tokens::settings::HINT_OPACITY))
        )
        .max_width(t::SERVICES_HINT_WIDTH),
        container(acc(
          "Manage integrations",
          Kind::Outline,
          send(SettingsMessage::OpenCategory(Category::Integrations)),
        ))
        .padding(Padding::ZERO.top(t::SERVICES_BUTTON_TOP - t::SERVICES_GAP)),
      ]
      .spacing(t::SERVICES_GAP)
      .width(Fill);
      (
        row![texts, orbital()]
          .spacing(tokens::css(20.0))
          .align_y(Vertical::Center)
          .into(),
        Padding::from([t::SERVICES_PADDING_Y, t::SERVICES_PADDING_X]),
      )
    }
    _ => return None,
  };
  Some(row)
}

// ---------------------------------------------------------------------------------------------
// Custom themes and Plugins
// ---------------------------------------------------------------------------------------------

/// `.ct-head`: title and text on the left, buttons on the right.
fn ct_head<'a>(
  p: Palette,
  title: String,
  body: Element<'a, Message>,
  actions: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
  let left = column![
    text(title)
      .size(t::HEAD_TITLE_TEXT)
      .font(fonts::SEMIBOLD)
      .color(p.roles.on_surface),
    body
  ]
  .spacing(t::HEAD_TITLE_MARGIN)
  .width(Fill);
  container(
    row![
      left,
      Row::with_children(actions)
        .spacing(t::HEAD_ACTIONS_GAP)
        .align_y(Vertical::Center)
    ]
    .spacing(t::HEAD_GAP)
    .align_y(Vertical::Center),
  )
  .padding(Padding::ZERO.bottom(t::HEAD_MARGIN_BOTTOM))
  .into()
}

fn head_line<'a>(p: Palette, line: f32, content: String) -> Element<'a, Message> {
  text(content)
    .size(t::HEAD_TEXT)
    .line_height(line)
    .color(p.roles.variant)
    .into()
}

fn themes_head<'a>(app: &App, p: Palette) -> Element<'a, Message> {
  use crate::theme_editor::ThemeEditorMessage;
  let body = head_line(
    p,
    t::HEAD_LINE_THEMES,
    app
      .i18n
      .t("Native themes are JSON files. Add opens the theme editor."),
  );
  ct_head(
    p,
    app.i18n.t("Native themes"),
    body,
    vec![pill(
      p,
      app.i18n.t("Add"),
      Kind::Primary,
      Size::HEAD,
      None,
      Some(Message::ThemeEditor(ThemeEditorMessage::New)),
    )],
  )
}

fn plugins_head<'a>(app: &App, p: Palette) -> Element<'a, Message> {
  let warning = app.theme.scheme.error;
  let warning = Color::from_rgb8(warning.red, warning.green, warning.blue);
  let body = iced::widget::rich_text::<(), Message, Theme, iced::Renderer>([
    iced::widget::span(app.i18n.t("Only add plugins you trust."))
      .color(warning),
    iced::widget::span(format!(
      " {}",
      app.i18n.t(
        "Plugins are Rhai scripts in the plugins folder. They only get the permissions you approve; delete a file and the plugin is gone."
      )
    ))
    .color(p.roles.variant),
  ])
  .size(t::HEAD_TEXT)
  .line_height(t::HEAD_LINE_PLUGINS);
  let action = |label: &str, kind: Kind, message: Message| {
    pill(p, app.i18n.t(label), kind, Size::HEAD, None, Some(message))
  };
  ct_head(
    p,
    app.i18n.t("Plugins"),
    body.into(),
    vec![
      action(
        "Open folder",
        Kind::Outline,
        send_plugin(PluginMessage::OpenFolder),
      ),
      action(
        "Reload list",
        Kind::Outline,
        send_plugin(PluginMessage::Scan),
      ),
      action("Add", Kind::Primary, send_plugin(PluginMessage::Import)),
    ],
  )
}

fn send_plugin(message: PluginMessage) -> Message {
  Message::Plugin(message)
}

/// `.ct-empty`: text centered on `surface-container-high`.
fn empty_card<'a>(p: Palette, content: String) -> Element<'a, Message> {
  container(
    text(content)
      .size(t::EMPTY_TEXT)
      .color(with_alpha(p.roles.on_surface, t::EMPTY_OPACITY)),
  )
  .padding([t::EMPTY_PADDING_Y, t::EMPTY_PADDING_X])
  .center_x(Fill)
  .into()
}

/// `.ct-card`: name, meta, then buttons.
/// Shortens `text` to fit in `width` pixels at `size`, with "…" (average character width: 0.5 em).
fn ellipsize(text: &str, width: f32, size: f32) -> String {
  let fit = (width / (size * 0.5)).floor().max(1.0) as usize;
  if text.chars().count() <= fit {
    return text.to_string();
  }
  let kept: String = text.chars().take(fit.saturating_sub(1)).collect();
  format!("{}…", kept.trim_end())
}

fn card<'a>(
  p: Palette,
  title: String,
  meta: String,
  extra: Vec<Element<'a, Message>>,
  actions: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
  let meta_color = with_alpha(p.roles.on_surface, t::CARD_META_OPACITY);
  let mut info = column![
    text(title)
      .size(t::CARD_NAME_TEXT)
      .font(fonts::BOLD)
      .color(p.roles.on_surface)
      .wrapping(text::Wrapping::None),
    container(responsive(move |size| {
      // `text-overflow: ellipsis`: iced does not cut with "…", the line is shortened from its average width.
      text(ellipsize(&meta, size.width, t::CARD_META_TEXT))
        .size(t::CARD_META_TEXT)
        .color(meta_color)
        .wrapping(text::Wrapping::None)
        .into()
    }))
    .height(t::CARD_META_TEXT * 1.35)
    .width(Fill)
    .padding(Padding::ZERO.top(t::CARD_META_TOP)),
  ]
  .width(Fill);
  for line in extra {
    info = info.push(line);
  }
  row![
    container(info).width(Fill).clip(true),
    Row::with_children(actions)
      .spacing(t::CARD_GAP / 2.0)
      .align_y(Vertical::Center)
  ]
  .spacing(t::CARD_GAP)
  .align_y(Vertical::Center)
  .into()
}

fn delete_button<'a>(p: Palette, message: Message, label: String) -> Element<'a, Message> {
  let widget =
    button(container(glyph(SVG_TRASH, 22.0, Some(p.roles.variant))).center(t::CARD_DELETE_SIZE))
      .padding(0)
      .on_press(message.clone())
      .style(move |theme, status| {
        outlined(
          theme,
          status,
          button::Style {
            background: matches!(status, button::Status::Hovered | button::Status::Pressed)
              .then(|| Background::Color(with_alpha(p.roles.on_surface, 0.08))),
            border: border::rounded(9999),
            ..button::Style::default()
          },
        )
      });
  tip(
    focusable(widget)
      .on_activate(Some(message))
      .radius(t::CARD_DELETE_SIZE / 2.0)
      .into(),
    label,
  )
}

/// What each permission allows, shown before activation.
const fn permission_text(permission: riff_plugins::Permission) -> &'static str {
  use riff_plugins::Permission;
  match permission {
    Permission::Queue => "queue: read and add to the play queue",
    Permission::Library => "library: read liked songs and history",
    Permission::Search => "search: search and get recommendations through Riff",
    Permission::Shuffle => "shuffle: choose the next track in shuffle",
    Permission::Notify => "notify: show notifications",
  }
}

fn plugin_card<'a>(app: &'a App, p: Palette, entry: &'a PluginEntry) -> Element<'a, Message> {
  let file = entry.file.clone();
  let remove = delete_button(
    p,
    send_plugin(PluginMessage::Remove(file.clone())),
    app.i18n.t("Delete"),
  );
  match &entry.kind {
    PluginKind::Native {
      manifest, consent, ..
    } => {
      let on = *consent == ConsentState::Granted && app.plugins.names.contains_key(&file);
      let mut title = manifest.name.clone();
      if !manifest.version.is_empty() {
        title.push_str(&format!(" v{}", manifest.version));
      }
      let mut parts = Vec::new();
      if !manifest.author.is_empty() {
        parts.push(format!("{} {}", app.i18n.t("by"), manifest.author));
      }
      if !manifest.description.is_empty() {
        parts.push(manifest.description.clone());
      }
      parts.push(file.clone());
      let permissions = if manifest.permissions.is_empty() {
        app.i18n.t("No permission")
      } else {
        manifest
          .permissions
          .iter()
          .map(|permission| app.i18n.t(permission_text(*permission)))
          .collect::<Vec<_>>()
          .join(" · ")
      };
      let mut extra: Vec<Element<'a, Message>> = vec![hint(p, false, permissions)];
      if *consent == ConsentState::Changed {
        extra.push(hint(
          p,
          false,
          app.i18n.t("Changed since you enabled it. Check its permissions, then enable it again."),
        ));
      }
      let problem = app
        .plugins
        .errors
        .get(&file)
        .or_else(|| app.plugins.consent.disabled.get(&file));
      if let Some(problem) = problem {
        extra.push(hint(p, false, format!("{}: {problem}", app.i18n.t("Error"))));
      }
      let target = EditorTarget::Plugin(file.clone());
      let edit = target
        .path()
        .is_ok()
        .then(|| Message::Editor(EditorMessage::Open(target)));
      card(
        p,
        title,
        parts.join(" · "),
        extra,
        vec![
          pill(p, app.i18n.t("Edit"), Kind::Outline, Size::SMALL, None, edit),
          remove,
          switch(p, on, send_plugin(PluginMessage::Toggle(file, !on))),
        ],
      )
    }
    PluginKind::Invalid(reason) => card(p, file, reason.clone(), Vec::new(), vec![remove]),
    PluginKind::Incompatible => card(
      p,
      file,
      app.i18n.t(
        "JavaScript plugin from Riff, incompatible. See docs/plugins/PORTING.md to port it to Rhai.",
      ),
      Vec::new(),
      vec![remove],
    ),
  }
}

fn theme_card<'a>(
  app: &'a App,
  p: Palette,
  theme: &'a crate::theme::file::ThemeEntry,
) -> Element<'a, Message> {
  use crate::theme::file::ThemeStatus;
  use crate::theme_editor::ThemeEditorMessage;
  let selected = app.settings.native_theme.as_deref() == Some(theme.id.as_str());
  let toggle = if selected {
    Message::ClearThemeFile
  } else {
    Message::SelectThemeFile(theme.id.clone())
  };
  match &theme.status {
    ThemeStatus::Incompatible => card(
      p,
      theme.name.clone(),
      app.i18n.t("Old CSS theme of Riff: not importable."),
      Vec::new(),
      Vec::new(),
    ),
    ThemeStatus::Refused(reason) => card(
      p,
      theme.name.clone(),
      reason.message(&app.i18n),
      Vec::new(),
      Vec::new(),
    ),
    ThemeStatus::Valid(_) => card(
      p,
      theme.name.clone(),
      theme.id.clone(),
      Vec::new(),
      vec![
        pill(
          p,
          app.i18n.t("Edit"),
          Kind::Outline,
          Size::SMALL,
          None,
          Some(Message::ThemeEditor(ThemeEditorMessage::Edit(
            theme.id.clone(),
          ))),
        ),
        pill(
          p,
          app.i18n.t("Edit as text"),
          Kind::Outline,
          Size::SMALL,
          None,
          Some(Message::Editor(EditorMessage::Open(EditorTarget::Theme(
            theme.id.clone(),
          )))),
        ),
        switch(p, selected, toggle),
      ],
    ),
  }
}

/// `.ct-card` in `.ct-list.m3-group`: `surface-container-high`, group corners.
fn card_shell<'a>(
  p: Palette,
  content: Element<'a, Message>,
  padding: Padding,
  index: usize,
  count: usize,
) -> Element<'a, Message> {
  container(content)
    .padding(padding)
    .width(Fill)
    .style(move |_: &Theme| {
      container::Style::default()
        .background(p.roles.high)
        .border(Border::default().rounded(row_radius(index, count)))
    })
    .into()
}

/// Liste en groupe de cartes.
fn card_group<'a>(p: Palette, cards: Vec<Element<'a, Message>>) -> Element<'a, Message> {
  let count = cards.len();
  let padding = Padding {
    top: t::CARD_PADDING_Y,
    right: t::CARD_PADDING_RIGHT,
    bottom: t::CARD_PADDING_Y,
    left: t::CARD_PADDING_LEFT,
  };
  Column::with_children(
    cards
      .into_iter()
      .enumerate()
      .map(|(index, content)| card_shell(p, content, padding, index, count)),
  )
  .spacing(tokens::settings::GROUP_GAP)
  .padding(tokens::settings::GROUP_PADDING)
  .width(Fill)
  .into()
}

fn empty_group<'a>(p: Palette, content: String) -> Element<'a, Message> {
  container(card_shell(p, empty_card(p, content), Padding::ZERO, 0, 1))
    .padding(tokens::settings::GROUP_PADDING)
    .width(Fill)
    .into()
}

// ---------------------------------------------------------------------------------------------
// Entry points of `settings.rs`
// ---------------------------------------------------------------------------------------------

fn plain_padding() -> Padding {
  Padding::from([
    tokens::settings::ROW_PADDING_Y,
    tokens::settings::ROW_PADDING_X,
  ])
}

fn hint_padding() -> Padding {
  Padding::from([
    tokens::settings::ROW_HINT_PADDING_Y,
    tokens::settings::ROW_HINT_PADDING_X,
  ])
}

/// A row whose `Show` button unfolds `body` under its name.
fn unfold_row<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
  panel: Panel,
  body: impl FnOnce() -> Element<'a, Message>,
) -> Element<'a, Message> {
  let open = app.ui.prefs.unfolded == Some(panel);
  let toggle = pill(
    p,
    app.i18n.t(if open { "Hide" } else { "Show" }),
    Kind::Outline,
    Size::ROW,
    None,
    Some(send(SettingsMessage::Unfold(panel))),
  );
  let head = row![
    name_column(app, p, entry, true),
    named_key("settings-unfold", &entry.label, toggle)
  ]
  .spacing(tokens::settings::ROW_TOP_GAP)
  .align_y(Vertical::Center);
  if open {
    column![head, body()]
      .spacing(tokens::settings::ROW_GAP)
      .into()
  } else {
    head.into()
  }
}

/// The services a library or a playlist can be imported from. Spotify comes with its account.
const IMPORT_SERVICES: [(&str, ImportKind); 7] = [
  ("Spotify", ImportKind::Spotify),
  ("YouTube", ImportKind::Link),
  ("YouTube Music", ImportKind::Link),
  ("SoundCloud", ImportKind::Link),
  ("Apple Music", ImportKind::Apple),
  ("Deezer", ImportKind::Link),
  ("Yandex Music", ImportKind::Yandex),
];

fn import_services<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
  let mut list = Column::new().spacing(tokens::settings::ROW_GAP);
  for (service, kind) in IMPORT_SERVICES {
    let import = pill(
      p,
      app.i18n.t("Import"),
      Kind::Outline,
      Size::ROW,
      None,
      Some(manage(ManageMessage::OpenImport(kind))),
    );
    list = list.push(
      row![
        name(p, app.i18n.t(service)),
        space().width(Fill),
        named_key("import", &service, import)
      ]
      .align_y(Vertical::Center),
    );
    if kind == ImportKind::Spotify {
      // Its buttons share their labels with those of Last.fm: without salt, hovering one could light the other.
      list = list.push(crate::motion::keyed("spotify", || {
        super::manage::spotify_panel(app)
      }));
    }
  }
  list.into()
}

/// Discord rows of the Integrations tab and `Import`; the others stay common. The settings
/// of the activity take over the "Show artist in Discord status" row, which they replace, without its description:
/// `.setting-item` margins without `.setting-hint`.
fn integrations_row<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
) -> Option<(Element<'a, Message>, Padding)> {
  let hinted = !entry.hint.is_empty();
  let padding = if hinted {
    hint_padding()
  } else {
    plain_padding()
  };
  let key = match entry.control {
    Control::Toggle(key) => key,
    Control::Choice(key @ TextKey::DiscordStatus, options) => {
      let select = named_key(
        "settings",
        &key,
        dropdown(
          p,
          options_of(app, options),
          app.text_pref(key),
          move |value| send(SettingsMessage::SetText(key, value)),
        ),
      );
      let line = row![
        name_column(app, p, entry, hinted),
        container(select).width(tokens::settings::DROPDOWN_WIDTH)
      ]
      .spacing(tokens::settings::ROW_TOP_GAP)
      .align_y(Vertical::Center);
      if app.settings.discord_status != DiscordStatus::Lyrics {
        return Some((line.into(), padding));
      }
      let warning = app
        .i18n
        .t("Anyone who sees your profile can read the line being sung.");
      let lines = column![line, hint(p, true, warning)].spacing(tokens::css(2.0));
      return Some((lines.into(), hint_padding()));
    }
    Control::Panel(Panel::Import) => {
      let services = || import_services(app, p);
      return Some((
        unfold_row(app, p, entry, Panel::Import, services),
        hint_padding(),
      ));
    }
    _ => return None,
  };
  let on = app.bool_pref(key);
  let message = send(SettingsMessage::SetBool(key, !on));
  match entry.label {
    "Discord RPC" => {
      let reconnect = pill(
        p,
        app.i18n.t("Reconnect"),
        Kind::Outline,
        Size::RECONNECT,
        None,
        Some(send(SettingsMessage::DiscordReconnect)),
      );
      let line = row![
        glyph(SVG_DISCORD, t::ICON_GLYPH, Some(rgb(t::DISCORD_BLURPLE))),
        name(p, app.i18n.t(entry.label)),
        space().width(Fill),
        reconnect,
        switch(p, on, message),
      ]
      .spacing(tokens::css(8.0))
      .align_y(Vertical::Center);
      Some((line.into(), plain_padding()))
    }
    "YouTube Account" => Some((youtube_row(app, p, entry), hint_padding())),
    "Show when paused" => Some((toggle_row(app, p, entry, hinted, on, message), padding)),
    _ => None,
  }
}

fn with_row_padding(row: (Element<'_, Message>, bool)) -> (Element<'_, Message>, Padding) {
  let (row, hinted) = row;
  (
    row,
    if hinted {
      hint_padding()
    } else {
      plain_padding()
    },
  )
}

/// Rows drawn by [`advanced_row`] whatever their category: the common row does not fit their control.
fn has_own_row(label: &str) -> bool {
  label == "Song quality"
}

/// Body and margins of a row of these categories; `None`: common row.
pub(super) fn body<'a>(
  app: &'a App,
  p: Palette,
  entry: &'static Entry,
) -> Option<(Element<'a, Message>, Padding)> {
  match entry.category {
    Category::Storage => storage_row(app, p, entry).map(|row| (row, plain_padding())),
    Category::Advanced => advanced_row(app, p, entry).map(with_row_padding),
    // Rows with their own shape that moved out of Advanced to the category of their feature.
    _ if has_own_row(entry.label) => advanced_row(app, p, entry).map(with_row_padding),
    Category::About => about_row(app, p, entry).map(|row| (row, plain_padding())),
    Category::Integrations => integrations_row(app, p, entry),
    Category::Account => account_row(app, p, entry),
    _ => None,
  }
}

/// Is the row part of the displayed group? The account username is in the hero, the themes are cards below the rows.
pub(super) fn grouped(entry: &Entry) -> bool {
  !(entry.category == Category::Account && entry.label == "Nickname")
    && entry.control != Control::Panel(Panel::NativeThemes)
}

/// Advanced section collapsed: no row.
pub(super) fn hides(app: &App, category: Category) -> bool {
  category == Category::Advanced && !app.settings.adv_open
}

/// Header above the group.
pub(super) fn head<'a>(
  app: &'a App,
  p: Palette,
  category: Category,
) -> Option<Element<'a, Message>> {
  match category {
    Category::Advanced => Some(advanced_header(app, p)),
    Category::About => Some(about_hero(p)),
    Category::Account => Some(account_hero(app)),
    Category::Plugins => Some(plugins_head(app, p)),
    _ => None,
  }
}

/// Card list in place of rows (Plugins).
pub(super) fn custom_group<'a>(
  app: &'a App,
  p: Palette,
  category: Category,
) -> Option<Element<'a, Message>> {
  match category {
    Category::Plugins => {
      let cards: Vec<Element<'a, Message>> = app
        .plugins
        .entries
        .iter()
        .map(|entry| plugin_card(app, p, entry))
        .collect();
      let list = if cards.is_empty() {
        empty_group(
          p,
          app
            .i18n
            .t("No plugins. Put .rhai files into the plugins folder or click Add."),
        )
      } else {
        card_group(p, cards)
      };
      // "New plugin" does not exist in Riff: extra button, under the list.
      let create = row![
        space().width(Fill),
        pill(
          p,
          app.i18n.t("New plugin"),
          Kind::Outline,
          Size::SMALL,
          None,
          Some(Message::Editor(EditorMessage::NewPlugin)),
        )
      ];
      Some(column![list, create].spacing(tokens::css(6.0)).into())
    }
    _ => None,
  }
}

/// What follows the rows: the theme files of Appearance, the status line of Storage.
pub(super) fn tail<'a>(
  app: &'a App,
  p: Palette,
  category: Category,
) -> Option<Element<'a, Message>> {
  match category {
    Category::Appearance => Some(themes_section(app, p)),
    Category::Storage => storage_tail(app, p),
    _ => None,
  }
}

/// The header with `Add`, then the theme cards, or the editor of one of them.
fn themes_section<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
  let cards = if let Some(draft) = &app.ui.theme_editor {
    super::theme_editor::panel(app, draft)
  } else if app.ui.prefs.themes.is_empty() {
    empty_group(p, app.i18n.t("No themes yet. Click Add to create one."))
  } else {
    card_group(
      p,
      app
        .ui
        .prefs
        .themes
        .iter()
        .map(|theme| theme_card(app, p, theme))
        .collect(),
    )
  };
  // The header is not a row: its title lines up with the subtitles of the groups.
  let head = container(themes_head(app, p)).padding(
    Padding::ZERO
      .left(tokens::settings::GROUP_PADDING + tokens::settings::ROW_PADDING_X)
      .right(tokens::settings::GROUP_PADDING),
  );
  column![head, cards].into()
}

/// `#settings-nav-account`: 30 px avatar, username and "Account", 48 px tall.
pub(super) fn account_nav_button<'a>(
  app: &App,
  p: Palette,
  selected: bool,
) -> Element<'a, Message> {
  let nickname = app.text_pref(TextKey::Nickname).trim().to_string();
  // "User" is also what the settings hold until a name is chosen.
  let name = if nickname.is_empty() || nickname == "User" {
    app.i18n.t("User")
  } else {
    nickname
  };
  let (name_color, sub_color) = if selected {
    (p.roles.on_primary, with_alpha(p.roles.on_primary, 0.72))
  } else {
    (p.roles.on_surface, with_alpha(p.roles.variant, 0.72))
  };
  let high = p.roles.highest;
  let avatar = container(glyph(SVG_PERSON, 18.0, Some(p.roles.primary)))
    .center(t::NAV_ACCOUNT_AVATAR)
    .style(move |_: &Theme| {
      container::Style::default()
        .background(high)
        .border(border::rounded(9999))
    });
  let meta = column![
    text(name)
      .size(t::NAV_ACCOUNT_NAME_TEXT)
      .font(fonts::BOLD)
      .color(name_color)
      .wrapping(text::Wrapping::None),
    text(app.i18n.t("Account"))
      .size(t::NAV_ACCOUNT_SUB_TEXT)
      .color(sub_color)
  ];
  let content = row![avatar, meta]
    .spacing(tokens::css(10.0))
    .align_y(Vertical::Center);
  let radius = t::NAV_ACCOUNT_HEIGHT / 2.0;
  let widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(Padding::from([0.0, tokens::css(12.0)]))
    .width(Fill)
    .height(t::NAV_ACCOUNT_HEIGHT)
    .on_press(send(SettingsMessage::OpenCategory(Category::Account)))
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let background = if selected {
        Some(p.roles.primary)
      } else if hovered {
        Some(with_alpha(p.roles.on_surface, 0.08))
      } else {
        None
      };
      button::Style {
        background: background.map(Background::Color),
        border: border::rounded(9999),
        ..button::Style::default()
      }
    });
  focusable(widget)
    .on_activate(Some(send(SettingsMessage::OpenCategory(Category::Account))))
    .radius(radius)
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_support_button_opens_the_donation_page() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let entry = crate::prefs::in_category(Category::About)
      .nth(1)
      .expect("the row under the version");
    assert_eq!(entry.label, "Support Riff");
    let messages: Vec<Message> = {
      let (row, _) = body(&app, Palette::of(&app), entry).expect("its row");
      let mut ui = iced_test::simulator(row);
      ui.click("Donate on Ko-fi").expect("the button");
      ui.into_messages().collect()
    };
    let effects: Vec<_> = messages
      .into_iter()
      .flat_map(|message| app.update(message))
      .collect();
    assert_eq!(
      effects,
      [crate::app::Effect::OpenUrl(
        "https://ko-fi.com/pouskit".to_string()
      )]
    );
  }

  /// `settings::panel` only draws these: every other panel is a row of this file, or is drawn whole by `entry_body`
  /// (blocked list, order lists, media rows). Anything else it was asked to draw would be dead code.
  #[test]
  fn no_panel_is_left_to_the_fallback_but_these() {
    let app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let p = Palette::of(&app);
    let own_body = [Panel::SidebarOrder, Panel::Blocked, Panel::BackgroundMedia];
    let drawn = [
      Panel::NativeThemes,
      Panel::Plugins,
      Panel::Lastfm,
      Panel::YoutubeSignIn,
      Panel::AudioWindow,
    ];
    for entry in crate::prefs::ENTRIES {
      if let Control::Panel(panel) = entry.control
        && body(&app, p, entry).is_none()
      {
        assert!(
          own_body.contains(&panel) || drawn.contains(&panel),
          "{}: {panel:?} reaches the fallback of `panel`",
          entry.label
        );
      }
    }
  }

  /// Their row is drawn whole by `advanced_row` (title and switch): the `panel` fallback would ask "Enabled" a second time.
  #[test]
  fn the_switch_panels_are_drawn_by_their_own_row_never_by_the_fallback() {
    let app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let p = Palette::of(&app);
    let rows: Vec<_> = crate::prefs::ENTRIES
      .iter()
      .filter(|entry| matches!(entry.control, Control::Panel(Panel::YtDlp)))
      .collect();
    assert_eq!(rows.len(), 1);
    for entry in rows {
      assert!(body(&app, p, entry).is_some(), "{}", entry.label);
    }
  }

  #[test]
  fn the_discord_activity_rows_without_a_hint_take_the_plain_padding() {
    let app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let p = Palette::of(&app);
    let rows: Vec<_> = crate::prefs::in_category(Category::Integrations)
      .filter(|entry| entry.label != "Discord RPC" && entry.hint.is_empty())
      .filter_map(|entry| integrations_row(&app, p, entry).map(|(_, padding)| (entry, padding)))
      .collect();
    assert_eq!(rows.len(), 2);
    for (entry, padding) in rows {
      assert_eq!(padding, plain_padding(), "{}", entry.label);
    }
  }

  #[test]
  fn the_nickname_lives_in_the_account_hero_not_in_the_rows() {
    let nickname = crate::prefs::in_category(Category::Account)
      .find(|entry| entry.label == "Nickname")
      .expect("username setting");
    assert!(!grouped(nickname));
    assert!(crate::prefs::in_category(Category::Storage).all(grouped));
  }

  #[test]
  fn the_storage_rows_follow_riff() {
    let labels: Vec<&str> = crate::prefs::in_category(Category::Storage)
      .map(|entry| entry.label)
      .collect();
    assert_eq!(
      labels,
      [
        "Clear cache",
        "Offline music",
        "Tools for downloads",
        "Music folder",
        "Download folder",
        "Backups",
        "Playlists (JSON)",
      ]
    );
  }

  #[test]
  fn the_youtube_account_row_sits_right_above_the_import_row() {
    let labels: Vec<&str> = crate::prefs::in_category(Category::Integrations)
      .map(|entry| entry.label)
      .collect();
    let youtube = labels
      .iter()
      .position(|label| *label == "YouTube Account")
      .unwrap();
    assert_eq!(labels[youtube + 1], "Import");
    assert!(
      crate::prefs::in_category(Category::Advanced).all(|entry| entry.label != "YouTube Account")
    );
  }

  #[test]
  fn the_proxy_lines_say_what_riff_goes_through_and_what_waits() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let line = |text: &str, failed| (text.to_string(), failed);
    let shown = |app: &mut App, notice| {
      app.ui.manage.storage.system_proxy = notice;
      proxy_lines(app)
    };
    let at = || "p:1".to_string();
    assert_eq!(shown(&mut app, None), []);
    assert_eq!(
      shown(&mut app, Some(Notice::InUse(at()))),
      [line("System proxy in use: p:1", false)]
    );
    app.settings.proxy_enabled = true;
    app.settings.proxy_active = Some("http://p:1".to_string());
    app.ui.manage.storage.proxy_at_launch = app.settings.proxy_active.clone();
    assert_eq!(
      shown(&mut app, Some(Notice::InUse(at()))),
      [line("Riff goes through p:1", false)]
    );
    assert_eq!(
      shown(&mut app, Some(Notice::Silent(at()))),
      [line(
        "p:1 does not answer: Riff stays offline until it does",
        true
      )]
    );
    assert_eq!(
      shown(&mut app, Some(Notice::Unreadable)),
      [line("Riff cannot read this proxy address", true)]
    );
    assert_eq!(
      shown(&mut app, Some(Notice::Credentials)),
      [line("The proxy asks for a user name and a password", false)]
    );
    app.settings.proxy_enabled = false;
    assert_eq!(
      shown(&mut app, Some(Notice::InUse(at()))),
      [
        line("Riff goes through p:1", false),
        line("Restart Riff to apply", false)
      ]
    );
    app.ui.manage.storage.proxy_at_launch = None;
    app.settings.proxy_enabled = true;
    assert_eq!(
      shown(&mut app, None),
      [line("Restart Riff to apply", false)]
    );
  }
}
