#![cfg_attr(not(test), windows_subsystem = "windows")]
//! Lancement de l'application native.

use riff_app::app::{Program, StartArgs};
use riff_app::system::startup::{self, Launch, Outcome};
use riff_app::system::{autostart, cli, control_cli};
use riff_app::theme::fonts;
use riff_app::window::PersistedWindowState;
use riff_core::paths;

const WORKER_THREADS: usize = 2;

/// iced executor: tokio (required by `reqwest`) with few threads, the core's blocking work has its own group.
struct Executor(tokio::runtime::Runtime);

impl iced::executor::Executor for Executor {
  fn new() -> Result<Self, iced::futures::io::Error> {
    tokio::runtime::Builder::new_multi_thread()
      .worker_threads(WORKER_THREADS)
      .enable_all()
      .build()
      .map(Self)
  }

  fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
    drop(self.0.spawn(future));
  }

  fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
    self.0.block_on(future)
  }

  fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
    let _guard = self.0.enter();
    f()
  }
}

fn init_tracing() {
  let dir = paths::log_dir();
  let _ = std::fs::create_dir_all(&dir);
  let path = dir.join("riff-app.log");
  let Ok(file) = riff_core::logging::RotatingLog::open(&path) else {
    return;
  };
  let _ = tracing_subscriber::fmt()
    .with_ansi(false)
    .with_max_level(tracing::Level::INFO)
    .with_writer(std::sync::Mutex::new(file))
    .try_init();
}

fn main() -> iced::Result {
  #[cfg(windows)]
  if std::env::var_os("WGPU_BACKEND").is_none() {
    // SAFETY: no other thread has started yet at the very beginning of `main`.
    unsafe {
      std::env::set_var("WGPU_BACKEND", "dx12");
    }
  }
  // Before any access to the data folder (log, `riff lyrics`): takes over the old default folder.
  let adoption = riff_core::adopt::adopt_previous_data();
  // Lossy: `args` panics on an argument that is not Unicode, and a link can carry one.
  let launch = Launch::read(
    std::env::args_os()
      .skip(1)
      .map(|arg| arg.to_string_lossy().into_owned())
      .collect(),
  );
  let raw_args = launch.args();
  // `riff lyrics`: never opens a window or takes the channel, detected first.
  if cli::is_lyrics_command(raw_args) {
    std::process::exit(cli::run());
  }
  // `riff play`, `status` and the like: same rule.
  if let Some(command) = control_cli::parse(raw_args) {
    std::process::exit(control_cli::run(command));
  }
  init_tracing();
  riff_app::crash::install(paths::log_dir());
  if launch == Launch::Link(None) {
    tracing::warn!("unreadable invite link ignored");
  }
  match &adoption {
    riff_core::adopt::Adoption::Skipped => {}
    riff_core::adopt::Adoption::Done {
      from,
      entries,
      skipped,
    } => {
      tracing::info!(from = %from.display(), entries, ?skipped, "data taken over from the old folder")
    }
    riff_core::adopt::Adoption::Failed { from, error } => {
      tracing::warn!(from = %from.display(), %error, "takeover of the old folder failed");
    }
  }
  // Measurements and tests (`--t0`, `--scene`, `--bench-scroll`...) never take the channel of a real instance.
  if !raw_args.iter().any(|arg| {
    arg == "--t0" || arg == "--scene" || arg == "--bench-scroll" || arg == "--latency-log"
  }) {
    if let Outcome::Exit(code) = startup::acquire(&launch) {
      std::process::exit(code);
    }
    if let Some(report) = riff_app::crash::take_pending(&paths::log_dir()) {
      riff_app::crash::set_pending(report);
    }
    // After the previous marker is read: from here, a crash of this run is told at the next one.
    riff_app::crash::arm();
    // A moved executable takes its place again in session startup.
    autostart::refresh_at_launch();
    // Leftovers of the removed Google sign-in: vault entry only, best effort.
    riff_core::secrets::remove_legacy_google();
    // Cookies of the YouTube session of an earlier version: no longer used.
    if riff_core::services::ytdlp::remove_former_session() {
      riff_app::ytm_sync::FORMER_SESSION_REMOVED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
  }
  // Taskbar identity: windows group with the `Riff (natif)` shortcut. Before the first window.
  #[cfg(windows)]
  riff_app::system::platform::windows_shell::set_process_app_id(
    riff_app::system::platform::windows_shell::APP_ID,
  );
  let window_state = PersistedWindowState::read(&paths::window_state_path()).unwrap_or_default();
  let args = StartArgs::parse(raw_args.to_vec());
  // Applied when the fonts are loaded below, before the first text is laid out.
  fonts::select(riff_app::settings::read_ui_font(
    &riff_app::settings::settings_path(),
  ));
  let app = iced::daemon(
    move || Program::boot(&args, window_state.settings()),
    Program::update,
    Program::view,
  )
  .title("Riff")
  .subscription(Program::subscription)
  .theme(|program: &Program, _window: iced::window::Id| program.theme())
  .scale_factor(|program: &Program, _window: iced::window::Id| program.scale_factor())
  .antialiasing(true)
  .default_font(fonts::UI)
  .executor::<Executor>();
  fonts::bytes()
    .into_iter()
    .fold(app, |app, font| app.font(font))
    .run()
}
