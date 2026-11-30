//! Active plugins: one thread per plugin, non-blocking events, `shuffle_pick`.

use crate::api::{Outgoing, PickResult, PluginEvent, Sink};
use crate::manifest::PluginSource;
use crate::runtime::{self, Command, Spawned};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

struct Running {
  file: String,
  spawned: Spawned,
}

/// Plugin host. With no active plugin: no thread, no allocation per event.
pub struct PluginHost {
  plugins: Vec<Running>,
  out: Sink,
  state_dir: PathBuf,
  seed: Option<u64>,
}

impl std::fmt::Debug for PluginHost {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("PluginHost")
      .field(
        "plugins",
        &self.plugins.iter().map(|p| &p.file).collect::<Vec<_>>(),
      )
      .field("state_dir", &self.state_dir)
      .finish_non_exhaustive()
  }
}

/// 64-bit mixing (splitmix64): distinct seeds per plugin.
const fn mix(mut x: u64) -> u64 {
  x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
  x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
  x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
  x ^ (x >> 31)
}

fn file_seed(file: &str) -> u64 {
  file.bytes().fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
    (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
  })
}

impl PluginHost {
  /// Creates the host and the channel through which plugins talk to the application.
  /// `state_dir` holds the states (`<file>.json`); plugins never see its path.
  #[must_use]
  pub fn new(state_dir: PathBuf) -> (Self, Receiver<Outgoing>) {
    let (out, incoming) = mpsc::channel();
    let sink: Sink = Arc::new(move |message| out.send(message).is_ok());
    (Self::with_sink(state_dir, sink), incoming)
  }

  /// Like [`PluginHost::new`], with a destination provided by the application (async channel).
  #[must_use]
  pub fn with_sink(state_dir: PathBuf, out: Sink) -> Self {
    Self {
      plugins: Vec::new(),
      out,
      state_dir,
      seed: None,
    }
  }

  /// Fixed seed for `random()`, for reproducible tests.
  #[must_use]
  pub const fn with_seed(mut self, seed: u64) -> Self {
    self.seed = Some(seed);
    self
  }

  /// At least one plugin is active.
  #[inline]
  #[must_use]
  pub const fn is_active(&self) -> bool {
    !self.plugins.is_empty()
  }

  #[must_use]
  pub fn is_running(&self, file: &str) -> bool {
    self.plugins.iter().any(|plugin| plugin.file == file)
  }

  /// Files of the active plugins.
  pub fn running(&self) -> impl Iterator<Item = &str> {
    self.plugins.iter().map(|plugin| plugin.file.as_str())
  }

  /// Activates a plugin: its thread compiles the source then calls `on_ready`. The result arrives as a
  /// [`crate::Lifecycle`]. An already active plugin with the same name is stopped first.
  ///
  /// # Errors
  /// The thread could not be created.
  pub fn activate(&mut self, source: PluginSource) -> Result<(), String> {
    self.deactivate(&source.file);
    let seed = mix(
      self.seed.unwrap_or_else(|| {
        SystemTime::now()
          .duration_since(UNIX_EPOCH)
          .map_or(0, |elapsed| elapsed.as_nanos() as u64)
      }) ^ file_seed(&source.file),
    );
    let file = source.file.clone();
    let spawned = runtime::spawn(source, self.state_dir.clone(), self.out.clone(), seed)
      .map_err(|err| format!("plugin thread not created: {err}"))?;
    self.plugins.push(Running { file, spawned });
    Ok(())
  }

  /// Deactivates a plugin: the running call is interrupted, `stop()` is called, then the engine is destroyed,
  /// on its thread. Does not block.
  pub fn deactivate(&mut self, file: &str) {
    if let Some(index) = self.plugins.iter().position(|plugin| plugin.file == file) {
      let running = self.plugins.swap_remove(index);
      running.spawned.cancel.store(true, Ordering::Release);
      // The channel closes here: the thread calls `stop()` and exits.
      drop(running);
    }
  }

  /// Forgets a plugin whose thread has already stopped (automatic deactivation, compile failure).
  pub fn forget(&mut self, file: &str) {
    self.plugins.retain(|plugin| plugin.file != file);
  }

  /// Forwards an event to the active plugins, without waiting. A busy plugin loses the event.
  #[inline]
  pub fn dispatch(&self, event: &PluginEvent) {
    for plugin in &self.plugins {
      let _ = plugin
        .spawned
        .commands
        .try_send(Command::Event(event.clone()));
    }
  }

  /// An active plugin suggests the next track in shuffle.
  #[must_use]
  pub fn picks(&self) -> bool {
    self
      .plugins
      .iter()
      .any(|plugin| plugin.spawned.picks.load(Ordering::Acquire))
  }

  /// Asks the first plugin that offers it for `shuffle_pick(ctx)`. `None`: none, or plugin busy.
  #[must_use]
  pub fn shuffle_pick(&self, ctx: Value) -> Option<Receiver<PickResult>> {
    let plugin = self
      .plugins
      .iter()
      .find(|plugin| plugin.spawned.picks.load(Ordering::Acquire))?;
    let (reply, answer) = mpsc::sync_channel(1);
    plugin
      .spawned
      .commands
      .try_send(Command::Pick { ctx, reply })
      .ok()?;
    Some(answer)
  }
}

impl Drop for PluginHost {
  fn drop(&mut self) {
    for plugin in &self.plugins {
      plugin.spawned.cancel.store(true, Ordering::Release);
    }
  }
}
