//! Management screen views: tools, imports, accounts, storage.

use crate::app::{App, Message};
use crate::manage::{BREW_FFMPEG, ImportKind, ImportMode, ManageMessage, Progress, ToolsWhy};
use crate::past_listens::Mostly;
use crate::ui::UiMessage;
use crate::ui_ids::named;
use crate::user_data::YtmSyncState;
use crate::widgets::button::{filled, text_button, tonal};
use crate::widgets::focus::focusable;
use crate::widgets::text_field::{secret_field, text_field};
use iced::alignment::Vertical;
use iced::widget::{Column, Row, column, pick_list, progress_bar, row, text, toggler};
use iced::{Element, Fill, Font};
use riff_core::services::tools::{Tool, ToolState};

const IMPORT_URL_ID: &str = "import-url";
const SPOTIFY_ID: &str = "spotify-client-id";
const LASTFM_KEY_ID: &str = "lastfm-key";
const LASTFM_SECRET_ID: &str = "lastfm-secret";

/// Choice of a drop-down list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
  value: String,
  label: String,
}

impl std::fmt::Display for Choice {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.write_str(&self.label)
  }
}

fn send(message: ManageMessage) -> Message {
  Message::Manage(message)
}

/// "ffmpeg (92 MB)"; no size where Riff does not download it.
fn tool_label(app: &App, tool: Tool) -> String {
  let downloadable = app.ui.manage.tools.status.downloadable(tool);
  match tool
    .download_size_mb(std::env::consts::OS, std::env::consts::ARCH)
    .filter(|_| downloadable)
  {
    Some(size) => format!("{} ({size} {})", tool.name(), app.i18n.t("MB")),
    None => tool.name().to_string(),
  }
}

fn tool_row<'a>(app: &App, tool: Tool, label: String) -> Element<'a, Message> {
  let status = &app.ui.manage.tools.status;
  let installed = status.installed(tool);
  let percent = status.progress_of(tool.name(), installed);
  let state = if installed {
    app.i18n.t("Installed")
  } else if status.downloadable(tool) {
    format!("{percent} %")
  } else {
    app.i18n.t("Missing")
  };
  let mut body =
    column![row![text(label).size(14).width(Fill), text(state).size(12)].align_y(Vertical::Center)]
      .spacing(4);
  if status.downloadable(tool) {
    body = body.push(progress_bar(0.0..=100.0, percent as f32).girth(6));
  }
  body.into()
}

/// yt-dlp and ffmpeg installation window.
#[must_use]
pub fn tools_window(app: &App) -> Element<'_, Message> {
  let tools = &app.ui.manage.tools;
  let status = &tools.status;
  let (why, needed) = tools.ask.as_ref().map_or_else(
    || {
      let missing = Tool::ALL
        .into_iter()
        .filter(|tool| !status.installed(*tool));
      (ToolsWhy::Download, missing.collect())
    },
    |ask| (ask.why, ask.tools.clone()),
  );
  let single = match needed.as_slice() {
    [tool] => Some(*tool),
    _ => None,
  };
  let sentence = match single {
    Some(tool) => app
      .i18n
      .t(match why {
        ToolsWhy::Download => "To download, Riff needs {tool}",
        ToolsWhy::Playback => "This track needs {tool}",
        ToolsWhy::Import => "To import this playlist, Riff needs {tool}",
      })
      .replace("{tool}", &tool_label(app, tool)),
    None => app.i18n.t("To download, Riff needs:"),
  };
  let mut body = column![text(sentence).size(13)].spacing(12);
  let mut troubled = false;
  for &tool in &needed {
    let problem = match status.state_of(tool) {
      ToolState::Gone => "Riff installed {tool}, but it is no longer there",
      ToolState::Broken => "{tool} does not start",
      ToolState::Installed | ToolState::Missing => continue,
    };
    troubled = true;
    body = body.push(text(app.i18n.t(problem).replace("{tool}", tool.name())).size(13));
  }
  if troubled {
    body = body.push(text(app.i18n.t("An antivirus may have removed or blocked it")).size(13));
  }
  for &tool in &needed {
    let label = match single {
      Some(_) => tool.name().to_string(),
      None => tool_label(app, tool),
    };
    body = body.push(tool_row(app, tool, label));
  }
  if needed
    .iter()
    .any(|tool| !status.installed(*tool) && !status.downloadable(*tool))
  {
    body = body
      .push(text(app.i18n.t("Install ffmpeg with Homebrew, in a terminal:")).size(13))
      .push(
        row![
          text(BREW_FFMPEG).size(13).font(Font::MONOSPACE).width(Fill),
          tonal(app.i18n.t("Copy"), Some(send(ManageMessage::CopyBrew)))
        ]
        .align_y(Vertical::Center),
      );
  }
  let failure = status.failure();
  if let Some(failure) = failure {
    body = body.push(text(app.i18n.t(failure)).size(13).style(text::danger));
  }
  let mut actions = row![text_button(
    app.i18n.t("Close"),
    Some(Message::Ui(UiMessage::ModalClose))
  )]
  .spacing(8);
  if troubled {
    actions = actions.push(tonal(
      app.i18n.t("Open folder"),
      Some(send(ManageMessage::OpenToolsFolder)),
    ));
  }
  if needed
    .iter()
    .any(|tool| !status.installed(*tool) && status.downloadable(*tool))
  {
    let label = if failure.is_some() {
      "Retry"
    } else {
      "Install"
    };
    actions = actions.push(filled(
      app.i18n.t(label),
      app
        .tools_to_request()
        .then_some(send(ManageMessage::InstallTools)),
    ));
  }
  body.push(actions).into()
}

fn progress_line<'a>(app: &App, progress: &Progress) -> Option<Element<'a, Message>> {
  match progress {
    Progress::Idle => None,
    Progress::Running => Some(text(app.i18n.t("Please wait...")).size(13).into()),
    Progress::Done(message) => Some(text(app.i18n.t(message)).size(13).into()),
    Progress::Failed(message) => Some(
      text(app.i18n.t(message))
        .size(13)
        .style(text::danger)
        .into(),
    ),
  }
}

fn with_progress<'a>(
  app: &App,
  body: Column<'a, Message>,
  progress: &Progress,
) -> Element<'a, Message> {
  match progress_line(app, progress) {
    Some(line) => body.push(line).into(),
    None => body.into(),
  }
}

fn switch<'a>(
  label: String,
  value: bool,
  on_toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
  let activate = on_toggle(!value);
  row![
    text(label).size(13).width(Fill),
    focusable(toggler(value).on_toggle(on_toggle)).on_activate(Some(activate))
  ]
  .align_y(Vertical::Center)
  .into()
}

/// Playlist import window.
#[must_use]
pub fn import_window(app: &App, kind: ImportKind) -> Element<'_, Message> {
  let import = &app.ui.manage.import;
  let running = import.progress == Progress::Running;
  let mut targets = vec![
    Choice {
      value: "__new__".to_string(),
      label: app.i18n.t("New playlist"),
    },
    Choice {
      value: "__favorites__".to_string(),
      label: app.i18n.t("Liked songs"),
    },
  ];
  let by_hand = app
    .data
    .playlists
    .iter()
    .filter(|list| list.rules.is_none());
  targets.extend(by_hand.filter_map(|playlist| {
    Some(Choice {
      value: playlist.id.clone()?,
      label: playlist.name.clone().unwrap_or_default(),
    })
  }));
  let selected = targets
    .iter()
    .find(|choice| choice.value == import.target)
    .cloned();
  let link = column![
    text(app.i18n.t(kind.hint())).size(13),
    focusable(text_field(
      IMPORT_URL_ID,
      "https://",
      &import.url,
      |value| send(ManageMessage::ImportUrl(value)),
      Some(send(ManageMessage::ImportStart(kind)))
    )),
    text(app.i18n.t("Import into")).size(13),
    pick_list(targets, selected, |choice: Choice| send(
      ManageMessage::ImportTarget(choice.value)
    ))
    .text_size(13)
    .width(Fill),
  ]
  .spacing(10);
  let body = if kind.export_source().is_none() {
    link
  } else {
    let tab = |label: &str, mode: ImportMode| {
      let message = Some(send(ManageMessage::ImportMode(mode)));
      if import.mode == mode {
        filled(app.i18n.t(label), message)
      } else {
        tonal(app.i18n.t(label), message)
      }
    };
    let pane = match import.mode {
      ImportMode::Link => link,
      ImportMode::File => export_pane(app, kind),
    };
    column![
      row![
        tab("Playlist link", ImportMode::Link),
        tab("Export files", ImportMode::File)
      ]
      .spacing(6),
      pane
    ]
    .spacing(10)
  };
  let actions = row![
    text_button(
      app.i18n.t("Close"),
      Some(Message::Ui(UiMessage::ModalClose))
    ),
    filled(
      app.i18n.t(if running { "Importing..." } else { "Import" }),
      (!running && !(import.mode == ImportMode::File && import.unanswered()))
        .then_some(send(ManageMessage::ImportStart(kind)))
    ),
  ]
  .spacing(8);
  let body = match progress_line(app, &import.progress) {
    Some(line) => body.push(line),
    None => body,
  };
  body.push(actions).into()
}

const HISTORY_HINT: &str = "For your listening history, ask on the same Privacy page for “Account data” (the last year) or “Extended streaming history” (every listen), then pick those .json files too. Nothing is sent.";
const MOSTLY: &str = "Where did you mostly listen?";

/// "Export files" tab: file choice, checkboxes and summary.
fn export_pane(app: &App, kind: ImportKind) -> Column<'_, Message> {
  let import = &app.ui.manage.import;
  let names = if import.files.is_empty() {
    app.i18n.t("No files selected")
  } else {
    import.files.join(", ")
  };
  let mut pane = column![
    text(app.i18n.t(kind.file_hint())).size(13),
    row![
      tonal(
        app.i18n.t("Choose files"),
        Some(send(ManageMessage::ImportFilesPick(kind)))
      ),
      text(names).size(13)
    ]
    .spacing(10)
    .align_y(Vertical::Center),
  ]
  .spacing(10);
  // Riff only shows the Apple checkboxes if the files have both kinds of content.
  let both = !import.export.likes.is_empty() && !import.export.playlists.is_empty();
  if kind == ImportKind::Spotify || both {
    pane = pane
      .push(switch(app.i18n.t("Liked songs"), import.likes, |checked| {
        send(ManageMessage::ImportLikes(checked))
      }))
      .push(switch(
        app.i18n.t("Playlists"),
        import.playlists,
        |checked| send(ManageMessage::ImportPlaylists(checked)),
      ));
  }
  if kind == ImportKind::Apple
    && let Some(summary) = app.export_summary()
  {
    pane = pane.push(text(summary).size(13));
  }
  if kind == ImportKind::Spotify {
    pane = spotify_history(app, pane);
  }
  pane
}

/// The listens of the Spotify history files, or where to ask for them.
fn spotify_history<'a>(app: &'a App, pane: Column<'a, Message>) -> Column<'a, Message> {
  let import = &app.ui.manage.import;
  if import.played.is_empty() {
    return pane.push(text(app.i18n.t(HISTORY_HINT)).size(12));
  }
  let (first, last) = &import.days;
  let summary = crate::ytm_sync::songs(
    &app.i18n,
    import.played.len(),
    "1 listen from {first} to {last}",
    "{count} listens from {first} to {last}",
  )
  .replace("{first}", first)
  .replace("{last}", last);
  let pane = pane.push(text(summary).size(13)).push(switch(
    app.i18n.t("Listening history"),
    import.history,
    |checked| send(ManageMessage::ImportHistory(checked)),
  ));
  if !import.history || !import.asks_device {
    return pane;
  }
  pane
    .push(text(app.i18n.t(MOSTLY)).size(13))
    .push(mostly_row(app, import.mostly, ManageMessage::ImportMostly))
}

/// "This computer", "My phone", "Both": none filled until one is chosen.
fn mostly_row<'a>(
  app: &App,
  chosen: Option<Mostly>,
  choose: fn(Mostly) -> ManageMessage,
) -> Element<'a, Message> {
  let choice = |id: &'static str, label: &str, mostly: Mostly| {
    let message = Some(send(choose(mostly)));
    let label = app.i18n.t(label);
    named(
      id,
      if chosen == Some(mostly) {
        filled(label, message)
      } else {
        tonal(label, message)
      },
    )
  };
  row![
    choice("listens-computer", "This computer", Mostly::Computer),
    choice("listens-phone", "My phone", Mostly::Phone),
    choice("listens-both", "Both", Mostly::Both),
  ]
  .spacing(6)
  .wrap()
  .into()
}

/// The question a Takeout history is confirmed by.
pub(super) fn listen_device_window(app: &App) -> Element<'_, Message> {
  column![
    text(&app.ui.manage.youtube.takeout_body).size(13),
    text(app.i18n.t(MOSTLY)).size(13),
    mostly_row(app, None, ManageMessage::TakeoutListens),
    text_button(
      app.i18n.t("Cancel"),
      Some(Message::Ui(UiMessage::ModalClose))
    ),
  ]
  .spacing(10)
  .into()
}

/// Compte Spotify.
#[must_use]
pub fn spotify_panel(app: &App) -> Element<'_, Message> {
  let spotify = &app.ui.manage.spotify;
  let mut body = Column::new().spacing(8);
  if spotify.connected {
    body = body.push(
      row![
        text(app.i18n.t("Connected")).size(13).width(Fill),
        tonal(
          app.i18n.t("Import library"),
          (spotify.progress != Progress::Running)
            .then_some(send(ManageMessage::SpotifyImportLibrary))
        ),
        text_button(
          app.i18n.t("Log out"),
          Some(send(ManageMessage::SpotifyLogout))
        ),
      ]
      .spacing(8)
      .align_y(Vertical::Center),
    );
  } else {
    let id = &app.settings.spotify_client_id;
    body = body
      .push(text(app.i18n.t("Client ID of your Spotify application. Allowed address: http://127.0.0.1/api/spotify-callback")).size(12))
      .push(row![
        focusable(text_field(SPOTIFY_ID, &app.i18n.t("Client ID"), id, |value| send(ManageMessage::SpotifyClientId(value)), None)),
        filled(app.i18n.t("Log in"), (!id.trim().is_empty() && spotify.progress != Progress::Running).then_some(send(ManageMessage::SpotifyConnect))),
      ].spacing(8).align_y(Vertical::Center));
  }
  with_progress(app, body, &spotify.progress)
}

/// Compte Last.fm.
#[must_use]
pub fn lastfm_panel(app: &App) -> Element<'_, Message> {
  let lastfm = &app.ui.manage.lastfm;
  let mut body = Column::new().spacing(8);
  if lastfm.connected {
    body = body
      .push(
        row![
          text(format!(
            "{} {}",
            app.i18n.t("Connected account"),
            app.settings.lastfm_user
          ))
          .size(13)
          .width(Fill),
          text_button(
            app.i18n.t("Log out"),
            Some(send(ManageMessage::LastfmLogout))
          ),
        ]
        .align_y(Vertical::Center),
      )
      .push(switch(
        app.i18n.t("Scrobble what I listen to"),
        app.settings.lastfm_enabled,
        |value| send(ManageMessage::LastfmToggle(value)),
      ))
      .push(lastfm_history(app));
  } else {
    body = body
      .push(
        text(
          app
            .i18n
            .t("Your Last.fm API key and secret. The secret goes in the system vault."),
        )
        .size(12),
      )
      .push(focusable(text_field(
        LASTFM_KEY_ID,
        &app.i18n.t("API key"),
        &lastfm.api_key,
        |value| send(ManageMessage::LastfmKey(value)),
        None,
      )))
      .push(focusable(secret_field(
        LASTFM_SECRET_ID,
        &app.i18n.t("API secret"),
        &lastfm.api_secret,
        |value| send(ManageMessage::LastfmSecret(value)),
      )))
      .push(filled(
        app.i18n.t("Connect in browser"),
        (lastfm.progress != Progress::Running).then_some(send(ManageMessage::LastfmConnect)),
      ));
  }
  with_progress(app, body, &lastfm.progress)
}

/// The history of the account: read on click, then once a day.
fn lastfm_history(app: &App) -> Element<'_, Message> {
  let lastfm = &app.ui.manage.lastfm;
  let read_ms = app.data.lastfm_read_ms;
  let mut body = Column::new().spacing(8);
  match &lastfm.read {
    Some(read) if !read.silent => {
      let line = if read.pages == 0 {
        app.i18n.t("Please wait...")
      } else {
        app
          .i18n
          .t("Page {page} of {pages}")
          .replace("{page}", &app.i18n.number(read.page.into()))
          .replace("{pages}", &app.i18n.number(read.pages.into()))
      };
      let cancel = (!read.importing).then(|| {
        text_button(
          app.i18n.t("Cancel"),
          Some(send(ManageMessage::LastfmCancelRead)),
        )
      });
      body = body.push(
        row![text(line).size(13).width(Fill)]
          .push(cancel)
          .align_y(Vertical::Center),
      );
    }
    _ if read_ms == 0 => {
      body = body
        .push(tonal(
          app.i18n.t("Read my listening history"),
          Some(send(ManageMessage::LastfmReadHistory)),
        ))
        .push(
          text(
            app
              .i18n
              .t("Riff learns your habits from it. It stays on this computer."),
          )
          .size(12),
        );
    }
    _ => {
      let offset = i64::from(app.clock.moment_at(read_ms).offset_minutes);
      let line = app
        .i18n
        .t("Read on {date}. New listens are read once a day.")
        .replace("{date}", &crate::library::local_day(read_ms, offset));
      body = body.push(text(line).size(12));
    }
  }
  body.push(progress_line(app, &lastfm.history)).into()
}

/// [`switch`], its toggler named for the UI driver.
fn daily_switch(app: &App) -> Element<'_, Message> {
  let on = app.settings.ytm_daily;
  let toggle = focusable(toggler(on).on_toggle(|on| send(ManageMessage::YtmDaily(on))))
    .on_activate(Some(send(ManageMessage::YtmDaily(!on))));
  row![
    text(app.i18n.t(crate::ytm_sync::DAILY))
      .size(13)
      .width(Fill),
    named("ytm-daily-switch", toggle)
  ]
  .align_y(Vertical::Center)
  .into()
}

/// YouTube connection: sign-in, sync of the liked songs, sign-out, Google Takeout.
#[must_use]
pub fn youtube_panel(app: &App) -> Element<'_, Message> {
  let youtube = &app.ui.manage.youtube;
  let connected = app.settings.ytm_account;
  let ended = app.data.ytm_sync.state != YtmSyncState::Ok;
  let busy = youtube.busy();
  let mut body = Column::new().spacing(8);
  let mut actions = Row::new().spacing(6);
  if cfg!(windows) && (!connected || ended) {
    actions = actions.push(filled(
      app.i18n.t("Sign in to YouTube"),
      (!busy).then_some(send(ManageMessage::YtmSignIn)),
    ));
  }
  if connected {
    body = body
      .push(
        row![
          text(app.i18n.t("Signed in")).size(13).width(Fill),
          text_button(app.i18n.t("Log out"), Some(send(ManageMessage::YtmSignOut))),
        ]
        .align_y(Vertical::Center),
      )
      .push(text(app.i18n.t(crate::ytm_sync::SENT)).size(12))
      .push(text(app.i18n.t(crate::ytm_sync::READ)).size(12))
      .push(daily_switch(app))
      .push(text(app.i18n.t(crate::ytm_sync::DAILY_HINT)).size(12));
    actions = actions.push(tonal(
      app.i18n.t("Sync now"),
      (!busy && !ended).then_some(send(ManageMessage::YtmSyncNow)),
    ));
    if youtube.pending > 0 {
      body = body
        .push(text(crate::ytm_sync::pending_line(&app.i18n, youtube.pending)).size(13))
        .push(tonal(
          crate::ytm_sync::remove_label(&app.i18n, youtube.pending),
          Some(send(ManageMessage::YtmRemovePending)),
        ));
    }
  } else {
    body = body.push(text(app.i18n.t(crate::ytm_sync::TAKEOUT_HINT)).size(12));
  }
  actions = actions.push(tonal(
    app.i18n.t("Import from Google Takeout"),
    (!youtube.takeout_busy).then_some(send(ManageMessage::TakeoutPick)),
  ));
  if youtube.webview_missing {
    actions = actions.push(tonal(
      app.i18n.t("Get WebView2"),
      Some(send(ManageMessage::YtmGetWebView2)),
    ));
  }
  body = body.push(actions.wrap());
  let body = match progress_line(app, &youtube.progress) {
    Some(line) => body.push(line),
    None if !youtube.line.is_empty() => {
      let line = text(app.i18n.t(&youtube.line)).size(13);
      body.push(if youtube.line_failed {
        line.style(text::danger)
      } else {
        line
      })
    }
    None => body,
  };
  body.into()
}
