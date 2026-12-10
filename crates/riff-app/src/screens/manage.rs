//! Management screen views: tools, imports, accounts, storage.

use crate::app::{App, Message};
use crate::manage::{ImportKind, ImportMode, ManageMessage, Progress};
use crate::ui::UiMessage;
use crate::user_data::YtmSyncState;
use crate::widgets::button::{filled, text_button, tonal};
use crate::widgets::focus::focusable;
use crate::widgets::text_field::{secret_field, text_field};
use iced::alignment::Vertical;
use iced::widget::{Column, Row, column, pick_list, progress_bar, row, text, toggler};
use iced::{Element, Fill};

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

fn tool_row<'a>(app: &App, name: &'static str, installed: bool) -> Element<'a, Message> {
  let status = &app.ui.manage.tools.status;
  let percent = status.progress_of(name, installed);
  let state = if installed {
    app.i18n.t("Installed")
  } else {
    format!("{percent} %")
  };
  column![
    row![text(name).size(14).width(Fill), text(state).size(12)].align_y(Vertical::Center),
    progress_bar(0.0..=100.0, percent as f32).girth(6),
  ]
  .spacing(4)
  .into()
}

/// yt-dlp and ffmpeg installation window.
#[must_use]
pub fn tools_window(app: &App) -> Element<'_, Message> {
  let tools = &app.ui.manage.tools;
  let status = &tools.status;
  let mut body = column![
    text(
      app
        .i18n
        .t("Riff needs yt-dlp and ffmpeg to play and save tracks (~400 MB).")
    )
    .size(13),
    tool_row(app, "yt-dlp", status.ytdlp),
    tool_row(app, "ffmpeg", status.ffmpeg),
  ]
  .spacing(12);
  if let Some(failure) = status.failure() {
    body = body.push(text(failure.to_string()).size(13).style(text::danger));
  }
  let label = if status.failure().is_some() {
    "Retry"
  } else {
    "Install"
  };
  let mut actions = row![text_button(
    app.i18n.t("Close"),
    Some(Message::Ui(UiMessage::ModalClose))
  )]
  .spacing(8);
  if !status.is_ready() {
    actions = actions.push(filled(
      app.i18n.t(label),
      (!tools.installing).then_some(send(ManageMessage::InstallTools)),
    ));
  }
  body.push(actions).into()
}

fn progress_line<'a>(app: &App, progress: &Progress) -> Option<Element<'a, Message>> {
  match progress {
    Progress::Idle => None,
    Progress::Running => Some(text(app.i18n.t("Please wait...")).size(13).into()),
    Progress::Done(message) => Some(text(message.clone()).size(13).into()),
    Progress::Failed(message) => Some(text(message.clone()).size(13).style(text::danger).into()),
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
  targets.extend(app.data.playlists.iter().filter_map(|playlist| {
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
      (!running).then_some(send(ManageMessage::ImportStart(kind)))
    ),
  ]
  .spacing(8);
  let body = match progress_line(app, &import.progress) {
    Some(line) => body.push(line),
    None => body,
  };
  body.push(actions).into()
}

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
  pane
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
        focusable(text_field(SPOTIFY_ID, "Client ID", id, |value| send(ManageMessage::SpotifyClientId(value)), None)),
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
      ));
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
        "API key",
        &lastfm.api_key,
        |value| send(ManageMessage::LastfmKey(value)),
        None,
      )))
      .push(focusable(secret_field(
        LASTFM_SECRET_ID,
        "API secret",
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

/// YouTube connection: sign-in, sync of the liked songs, sign-out.
#[must_use]
pub fn youtube_panel(app: &App) -> Element<'_, Message> {
  let youtube = &app.ui.manage.youtube;
  let mut body = Column::new().spacing(8);
  let windows = cfg!(windows);
  let sign_in = || {
    filled(
      app.i18n.t("Sign in to YouTube"),
      (!(youtube.signing_in || youtube.syncing)).then_some(send(ManageMessage::YtmSignIn)),
    )
  };
  if youtube.signed_in {
    let busy = youtube.signing_in || youtube.syncing;
    body = body
      .push(
        row![
          text(app.i18n.t("Signed in")).size(13).width(Fill),
          text_button(
            app.i18n.t("Log out"),
            Some(send(ManageMessage::CookiesDelete))
          ),
        ]
        .align_y(Vertical::Center),
      )
      .push(switch(
        app.i18n.t("Sync liked songs"),
        app.settings.ytm_likes_sync,
        |value| send(ManageMessage::YtmSyncToggle(value)),
      ))
      .push(text(app.i18n.t("Changes made in Riff are not sent to YouTube.")).size(12))
      .push(text(app.i18n.t("Syncs the main channel of the account.")).size(12));
    let mut actions = Row::new().spacing(6).push(tonal(
      app.i18n.t("Sync now"),
      (!busy).then_some(send(ManageMessage::YtmSyncNow)),
    ));
    if windows && app.data.ytm_sync.state != YtmSyncState::Ok {
      actions = actions.push(sign_in());
    }
    body = body.push(actions.wrap());
    if youtube.pending > 0 {
      body = body
        .push(text(crate::ytm_sync::pending_line(youtube.pending)).size(13))
        .push(tonal(
          crate::ytm_sync::remove_label(youtube.pending),
          Some(send(ManageMessage::YtmRemovePending)),
        ));
    }
  } else {
    if windows {
      body = body.push(sign_in());
      let mut links = Row::new().spacing(6).push(text_button(
        app.i18n.t("Other ways to sign in"),
        Some(send(ManageMessage::YtmOtherWays)),
      ));
      if youtube.webview_missing {
        links = links.push(tonal(
          app.i18n.t("Get WebView2"),
          Some(send(ManageMessage::YtmGetWebView2)),
        ));
      }
      body = body.push(links.wrap());
    }
    if youtube.others_open || !windows {
      let mut actions = Row::new().spacing(6).push(tonal(
        app.i18n.t("Import cookies.txt"),
        Some(send(ManageMessage::CookiesPick)),
      ));
      for browser in riff_core::services::ytdlp::cookie_browsers() {
        actions = actions.push(tonal(
          format!("{} {browser}", app.i18n.t("Read from")),
          (youtube.progress != Progress::Running)
            .then_some(send(ManageMessage::CookiesBrowser((*browser).to_string()))),
        ));
      }
      body = body.push(actions.wrap());
    }
  }
  let body = match progress_line(app, &youtube.progress) {
    Some(line) => body.push(line),
    None if !youtube.line.is_empty() => {
      let line = text(youtube.line.clone()).size(13);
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
