use iced::widget::{button, checkbox, column, container, row, scrollable, text, text_input};
use iced::{Element, Fill, Task};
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
  iced::application(
    move || Picker::new(args.clone()),
    Picker::update,
    Picker::view,
  )
  .title("Corrode music")
  .window_size(iced::Size::new(420.0, 480.0))
  .theme(iced::Theme::Dark)
  .run()
}

struct Picker {
  profiles: Option<Profiles>,
  args: Vec<String>,
  remember: bool,
  name: String,
  error: Option<String>,
}

#[derive(Clone, Debug)]
enum Action {
  Select(String),
  Remember(bool),
  Name(String),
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
    Self {
      profiles,
      args,
      remember: false,
      name: String::new(),
      error,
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
    let mut body = column![text("Choose a profile").size(28)].spacing(16);
    if let Some(profiles) = &self.profiles {
      let mut users = column![
        button(text(nickname("", "User")))
          .width(Fill)
          .on_press(Action::Select(String::new()))
      ]
      .spacing(8);
      for profile in &profiles.extra {
        users = users.push(
          button(text(nickname(&profile.id, &profile.name)))
            .width(Fill)
            .on_press(Action::Select(profile.id.clone())),
        );
      }
      body = body
        .push(scrollable(users).height(Fill))
        .push(
          checkbox(self.remember)
            .label("Remember me")
            .on_toggle(Action::Remember),
        )
        .push(
          row![
            text_input("New profile name", &self.name)
              .on_input(Action::Name)
              .on_submit(Action::Create),
            button("Create profile")
              .on_press_maybe((!self.name.trim().is_empty()).then_some(Action::Create))
          ]
          .spacing(8),
        );
    }
    if let Some(error) = &self.error {
      body = body.push(text(error));
    }
    container(body).padding(24).width(Fill).height(Fill).into()
  }
}
