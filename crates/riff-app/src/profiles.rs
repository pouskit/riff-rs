use crate::theme::{ActiveTheme, fonts, icons};
use iced::widget::{button, checkbox, column, container, row, scrollable, svg, text, text_input};
use iced::{Border, Color, Element, Fill, Task, Theme};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub const PICK: &str = "--choose-profile";
pub const SELECT: &str = "--local-profile=";
static SWITCH: AtomicBool = AtomicBool::new(false);

#[derive(Default, Deserialize, Serialize)]
struct Profiles {
  #[serde(default)]
  extra: Vec<Profile>,
  #[serde(default)]
  remembered: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Profile {
  id: String,
  name: String,
}

fn path() -> PathBuf {
  riff_core::paths::base_config_dir().join("profiles.json")
}

fn load() -> Result<Profiles, String> {
  match std::fs::read(path()) {
    Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Profiles::default()),
    Err(error) => Err(error.to_string()),
  }
}

pub enum Launch {
  Use(String),
  Ask,
}

fn valid(id: &str) -> bool {
  id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn launch(args: &mut Vec<String>) -> Launch {
  let selected = args
    .iter()
    .find_map(|arg| arg.strip_prefix(SELECT))
    .map(str::to_owned);
  let ask = args.iter().any(|arg| arg == PICK);
  args.retain(|arg| arg != PICK && !arg.starts_with(SELECT));
  if riff_core::paths::data_dir_override().is_some()
    || args.iter().any(|arg| {
      matches!(
        arg.as_str(),
        "--scene" | "--t0" | "--bench-scroll" | "--latency-log"
      )
    })
  {
    return Launch::Use(String::new());
  }
  let Ok(profiles) = load() else {
    return Launch::Ask;
  };
  if ask {
    return Launch::Ask;
  }
  let exists = |id: &str| {
    id.is_empty() || (valid(id) && profiles.extra.iter().any(|profile| profile.id == id))
  };
  match selected.or(profiles.remembered).filter(|id| exists(id)) {
    Some(id) => Launch::Use(id),
    None if profiles.extra.is_empty() => Launch::Use(String::new()),
    None => Launch::Ask,
  }
}

pub fn switch() {
  SWITCH.store(true, Ordering::Relaxed);
}

pub fn open_after_exit() -> std::io::Result<()> {
  if SWITCH.load(Ordering::Relaxed) {
    std::process::Command::new(std::env::current_exe()?)
      .arg(PICK)
      .spawn()?;
  }
  Ok(())
}

pub fn choose(args: Vec<String>) -> iced::Result {
  let app = iced::application(
    move || Picker::new(args.clone()),
    Picker::update,
    Picker::view,
  )
  .title("Corrode music")
  .window(iced::window::Settings {
    size: iced::Size::new(680.0, 540.0),
    min_size: Some(iced::Size::new(390.0, 450.0)),
    position: iced::window::Position::Centered,
    icon: crate::window::app_icon(),
    ..Default::default()
  })
  .theme(ActiveTheme::from_accent(&Default::default()).theme)
  .default_font(fonts::UI)
  .antialiasing(true);
  fonts::bytes()
    .into_iter()
    .fold(app, |app, font| app.font(font))
    .run()
}

struct Picker {
  profiles: Option<Profiles>,
  args: Vec<String>,
  remember: bool,
  name: String,
  error: Option<String>,
  adding: bool,
  french: bool,
}

#[derive(Clone, Debug)]
enum Action {
  Select(String),
  Remember(bool),
  Name(String),
  ShowCreate,
  CancelCreate,
  Create,
}

fn nickname(id: &str, fallback: &str) -> String {
  let root = if id.is_empty() {
    riff_core::paths::resolve_data_dir()
  } else {
    riff_core::paths::base_config_dir()
      .join("profiles")
      .join(id)
  };
  std::fs::read(root.join("native-settings.json"))
    .ok()
    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    .and_then(|value| value["nickname"].as_str().map(str::to_owned))
    .filter(|name| !name.trim().is_empty())
    .unwrap_or_else(|| fallback.to_owned())
}

impl Picker {
  fn new(args: Vec<String>) -> Self {
    let (profiles, error) = match load() {
      Ok(profiles) => (Some(profiles), None),
      Err(error) => (None, Some(error)),
    };
    let french = std::fs::read(riff_core::paths::resolve_data_dir().join("native-settings.json"))
      .ok()
      .and_then(|bytes| serde_json::from_slice::<crate::settings::NativeSettings>(&bytes).ok())
      .is_some_and(|settings| settings.ui_lang.starts_with("fr"));
    Self {
      profiles,
      args,
      remember: false,
      name: String::new(),
      error,
      adding: false,
      french,
    }
  }

  fn select(&mut self, id: &str) -> Result<(), String> {
    let profiles = self.profiles.as_mut().ok_or("Could not load profiles.")?;
    profiles.remembered = self.remember.then(|| id.to_owned());
    riff_core::persist::write_atomic(
      &path(),
      &serde_json::to_vec(profiles).map_err(|e| e.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    std::process::Command::new(std::env::current_exe().map_err(|error| error.to_string())?)
      .arg(format!("{SELECT}{id}"))
      .args(&self.args)
      .spawn()
      .map_err(|error| error.to_string())?;
    Ok(())
  }

  fn create(&mut self) -> Result<(), String> {
    let profiles = self.profiles.as_mut().ok_or("Could not load profiles.")?;
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| error.to_string())?;
    let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = self.name.trim().to_owned();
    let dir = riff_core::paths::base_config_dir()
      .join("profiles")
      .join(&id);
    let settings = crate::settings::NativeSettings {
      nickname: name.clone(),
      ..Default::default()
    };
    settings
      .save(&dir.join("native-settings.json"))
      .map_err(|error| error.to_string())?;
    profiles.extra.push(Profile {
      id: id.clone(),
      name,
    });
    self.select(&id)
  }

  fn update(&mut self, action: Action) -> Task<Action> {
    let result = match action {
      Action::ShowCreate => {
        self.adding = true;
        self.error = None;
        return iced::widget::operation::focus(CREATE_INPUT);
      }
      Action::CancelCreate => {
        self.adding = false;
        self.name.clear();
        self.error = None;
        return Task::none();
      }
      Action::Remember(value) => {
        self.remember = value;
        return Task::none();
      }
      Action::Name(value) => {
        self.name = value.chars().filter(|c| !c.is_control()).take(64).collect();
        return Task::none();
      }
      Action::Select(id) => self.select(&id),
      Action::Create if !self.name.trim().is_empty() => self.create(),
      Action::Create => return Task::none(),
    };
    match result {
      Ok(()) => iced::exit(),
      Err(error) => {
        self.error = Some(error);
        Task::none()
      }
    }
  }

  fn view(&self) -> Element<'_, Action> {
    let label =
      |english: &'static str, french: &'static str| if self.french { french } else { english };
    let add = label("Add a profile", "Ajouter un profil");
    let title = if self.adding {
      add
    } else {
      label("Choose your profile", "Choisis ton profil")
    };
    let mut body = column![
      container(logo(32.0)).center(52).style(profile_mark),
      text("Corrode music").font(fonts::BOLD).size(16),
      text(title).font(fonts::BOLD).size(32),
    ]
    .align_x(iced::Alignment::Center)
    .spacing(10)
    .width(Fill);
    if let Some(profiles) = &self.profiles {
      if self.adding {
        body = body.push(
          container(
            column![
              text_input(label("First name", "Prénom"), &self.name)
                .id(CREATE_INPUT)
                .padding([12, 14])
                .on_input(Action::Name)
                .on_submit(Action::Create),
              row![
                button(label("Cancel", "Annuler"))
                  .padding([9, 18])
                  .style(|theme, status| profile_form_button(theme, status, false))
                  .on_press(Action::CancelCreate),
                button(label("Create profile", "Créer le profil"))
                  .padding([9, 18])
                  .style(|theme, status| profile_form_button(theme, status, true))
                  .on_press_maybe((!self.name.trim().is_empty()).then_some(Action::Create)),
              ]
              .spacing(10),
            ]
            .spacing(16)
            .align_x(iced::Alignment::Center),
          )
          .padding(22)
          .max_width(360)
          .style(profile_mark),
        )
      } else {
        let mut users = row![profile_card(
          nickname("", "User"),
          Action::Select(String::new())
        )]
        .spacing(16);
        for profile in &profiles.extra {
          users = users.push(profile_card(
            nickname(&profile.id, &profile.name),
            Action::Select(profile.id.clone()),
          ));
        }
        let users = users
          .push(profile_card(add.into(), Action::ShowCreate))
          .wrap();
        body = body.push(
          container(users)
            .padding([14, 0])
            .center_x(Fill)
            .max_width(560),
        );
      }
      body = body.push(
        checkbox(self.remember)
          .label(label("Remember me", "Se souvenir de moi"))
          .on_toggle(Action::Remember),
      );
    }
    if let Some(error) = &self.error {
      body = body.push(text(error));
    }
    container(scrollable(container(body).padding([34, 24]).center_x(Fill)).height(Fill))
      .width(Fill)
      .height(Fill)
      .style(|theme: &Theme| {
        let palette = theme.extended_palette();
        container::Style::default()
          .color(palette.background.base.text)
          .background(
            iced::gradient::Linear::new(iced::Radians::PI)
              .add_stop(0.0, palette.background.strong.color)
              .add_stop(1.0, palette.background.base.color),
          )
      })
      .into()
  }
}

const CREATE_INPUT: iced::widget::Id = iced::widget::Id::new("profile-first-name");

fn logo(size: f32) -> Element<'static, Action> {
  svg(svg::Handle::from_memory(
    include_bytes!("../assets/icons/corrode-logo.svg").as_slice(),
  ))
  .width(size)
  .height(size)
  .into()
}

fn profile_mark(theme: &Theme) -> container::Style {
  let palette = theme.extended_palette();
  container::Style::default()
    .background(palette.background.weak.color)
    .border(Border::default().rounded(18))
}

fn profile_form_button(theme: &Theme, status: button::Status, primary: bool) -> button::Style {
  let style = if primary {
    button::primary(theme, status)
  } else {
    button::secondary(theme, status)
  };
  button::Style {
    border: style.border.rounded(20),
    ..style
  }
}

fn profile_card(name: String, action: Action) -> Element<'static, Action> {
  let add = matches!(action, Action::ShowCreate);
  let mark = if add {
    icons::glyph_px(icons::ADD, 34.0)
  } else {
    logo(65.0)
  };
  button(
    column![
      container(mark).center(116).style(move |theme: &Theme| {
        let palette = theme.extended_palette();
        profile_mark(theme)
          .background(if add {
            iced::Background::Color(palette.background.weak.color)
          } else {
            iced::gradient::Linear::new(iced::Radians::PI * 0.75)
              .add_stop(0.0, palette.background.strong.color)
              .add_stop(1.0, palette.background.base.color)
              .into()
          })
          .color(palette.primary.base.color)
      }),
      text(name).font(fonts::MEDIUM).size(14).width(116).center(),
    ]
    .spacing(9)
    .align_x(iced::Alignment::Center),
  )
  .padding(4)
  .style(|theme: &Theme, status| {
    let palette = theme.extended_palette();
    let active = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
      background: active.then_some(palette.background.weak.color.into()),
      text_color: palette.background.base.text,
      border: Border::default().rounded(22).width(1).color(if active {
        palette.primary.base.color
      } else {
        Color::TRANSPARENT
      }),
      ..Default::default()
    }
  })
  .on_press(action)
  .into()
}
