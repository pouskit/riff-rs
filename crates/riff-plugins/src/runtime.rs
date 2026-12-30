//! Plugin thread: engine, host API according to permissions, budgets, persistent state.

use crate::api::{
  EVENT_BUDGET, HostCall, HostRequest, HostResponse, Lifecycle, MAX_FAILURES, NotifyKind, Outgoing,
  PICK_BUDGET, PickResult, PluginEvent, READ_WAIT, SEARCH_WAIT, Sink,
};
use crate::manifest::{Permission, PluginSource, clean_text};
use crate::sandbox::{base_engine, compile_with};
use crate::track;
use rhai::{AST, Array, CallFnOptions, Dynamic, Engine, EvalAltResult, Map, Scope};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io::{self, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

/// Maximum size of a plugin's saved state.
pub const STATE_MAX_BYTES: usize = 256 * 1024;
/// Stack of a plugin thread. Rhai copies, prints and drops nested values recursively, and its limits allow
/// 20 000 levels: measured, that takes up to 64 MiB in release. Closures that capture each other escape these
/// limits: about 500 000 levels within an event, measured above 200 MiB. Only address space is reserved.
const STACK_SIZE: usize = 1024 * 1024 * 1024;
/// Nesting of a value that leaves the plugin: the application handles it on threads with a small stack.
const MAX_DEPTH: usize = 32;
/// Requests to the application in one call: waiting for them does not count toward the budget.
const MAX_ASKS: u32 = 64;
/// Error message of a plugin, for the log, the plugins page and the notifications.
const ERROR_CHARS: usize = 300;
/// Absolute cap of a call, application waits included.
const HOST_WAIT_CAP: Duration = Duration::from_secs(30);
/// Lists returned to the plugin (queue, favorites, history), in number of tracks.
const HOST_LIST_MAX: usize = 2_000;
const APPEND_MAX: usize = 50;
const NOTIFY_CHARS: usize = 200;
const LOG_CHARS: usize = 500;
const QUERY_CHARS: usize = 200;
/// Rhai operations allowed per millisecond of budget (500 ms: 2 billion). About 4 times the throughput
/// measured for an empty loop in release (465 million per second): time stops the script first.
const OPS_PER_MS: u64 = 4_000_000;
/// Pending commands per plugin: beyond that, an event is dropped.
pub(crate) const COMMAND_QUEUE: usize = 32;

/// Start of the name of every plugin thread.
pub const THREAD_PREFIX: &str = "plugin ";

static THREADS_SPAWNED: AtomicUsize = AtomicUsize::new(0);

/// Number of plugin threads created since launch: no plugin, no thread.
#[must_use]
pub fn threads_spawned() -> usize {
  THREADS_SPAWNED.load(Ordering::Relaxed)
}

/// API functions gated by a permission. Absent from the engine without it.
const GUARDED: [(&str, Permission); 10] = [
  ("queue", Permission::Queue),
  ("queue_index", Permission::Queue),
  ("queue_context", Permission::Queue),
  ("queue_append", Permission::Queue),
  ("favorites", Permission::Library),
  ("history", Permission::Library),
  ("search", Permission::Search),
  ("vibe", Permission::Search),
  ("notify", Permission::Notify),
  ("shuffle_on", Permission::Shuffle),
];

pub(crate) enum Command {
  Event(PluginEvent),
  Pick {
    ctx: Value,
    reply: SyncSender<PickResult>,
  },
}

/// Host side of a plugin thread.
pub(crate) struct Spawned {
  pub commands: SyncSender<Command>,
  pub cancel: Arc<AtomicBool>,
  /// True when the script is compiled, has `shuffle_pick` and the `shuffle` permission.
  pub picks: Arc<AtomicBool>,
}

/// Sliding rate window.
struct Rate {
  max: usize,
  span: Duration,
  times: VecDeque<Instant>,
}

impl Rate {
  const fn new(max: usize, span: Duration) -> Self {
    Self {
      max,
      span,
      times: VecDeque::new(),
    }
  }

  fn allow(&mut self, now: Instant) -> bool {
    while self
      .times
      .front()
      .is_some_and(|at| now.duration_since(*at) >= self.span)
    {
      self.times.pop_front();
    }
    if self.times.len() >= self.max {
      return false;
    }
    self.times.push_back(now);
    true
  }
}

/// State of a call in progress, shared with the host functions and the progress callback.
struct Ctx {
  file: String,
  out: Sink,
  cancel: Arc<AtomicBool>,
  deadline: Cell<Instant>,
  hard_deadline: Cell<Instant>,
  over_budget: Cell<bool>,
  asks: Cell<u32>,
  rng: Cell<u64>,
  notify: RefCell<Rate>,
  search: RefCell<Rate>,
  log: RefCell<Rate>,
}

impl Ctx {
  fn begin(&self, budget: Duration) {
    let now = Instant::now();
    self.deadline.set(now + budget);
    self.hard_deadline.set(now + budget + HOST_WAIT_CAP);
    self.over_budget.set(false);
    self.asks.set(0);
  }

  fn send(&self, request: HostRequest) {
    let _ = (self.out)(Outgoing::Call(HostCall::new(
      self.file.clone(),
      request,
      None,
    )));
  }

  /// Asks the application and waits for its reply. The wait does not count toward the plugin's budget,
  /// within the absolute cap.
  fn ask(&self, request: HostRequest, wait: Duration) -> Result<Value, Box<EvalAltResult>> {
    if self.asks.get() >= MAX_ASKS {
      return Err(runtime_error("too many requests in one call"));
    }
    self.asks.set(self.asks.get() + 1);
    let started = Instant::now();
    let (reply, answer) = mpsc::sync_channel(1);
    let delivered = (self.out)(Outgoing::Call(HostCall::new(
      self.file.clone(),
      request,
      Some(reply),
    )));
    if !delivered {
      return Err(runtime_error("application stopped"));
    }
    let result = answer.recv_timeout(wait);
    let credited = (self.deadline.get() + started.elapsed()).min(self.hard_deadline.get());
    self.deadline.set(credited);
    if self.cancel.load(Ordering::Acquire) {
      return Err(runtime_error("plugin stopped"));
    }
    match result {
      Ok(HostResponse::Value(value)) => Ok(value),
      Ok(HostResponse::Error(message)) => Err(runtime_error(&message)),
      Err(RecvTimeoutError::Timeout) => Err(runtime_error(&format!(
        "application did not reply within {} s",
        wait.as_secs()
      ))),
      Err(RecvTimeoutError::Disconnected) => Err(runtime_error("application stopped")),
    }
  }

  /// `Math.random()`: xorshift64*, reproducible with a fixed seed.
  fn random(&self) -> f64 {
    let mut x = self.rng.get();
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    self.rng.set(x);
    let mixed = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (mixed >> 11) as f64 / (1_u64 << 53) as f64
  }
}

fn runtime_error(message: &str) -> Box<EvalAltResult> {
  message.to_string().into()
}

fn to_dynamic(value: &Value) -> Dynamic {
  rhai::serde::to_dynamic(value).unwrap_or(Dynamic::UNIT)
}

/// Nested deeper than `left` levels. Stops there: never recursive beyond.
fn deeper_than(value: &Dynamic, left: usize) -> bool {
  if let Some(map) = value.read_lock::<Map>() {
    left == 0 || map.values().any(|item| deeper_than(item, left - 1))
  } else if let Some(items) = value.read_lock::<Array>() {
    left == 0 || items.iter().any(|item| deeper_than(item, left - 1))
  } else {
    false
  }
}

/// Holds a function, at a depth already checked by [`deeper_than`]. A function cannot be saved, and a chain of
/// closures kept from one call to the next would grow until its removal overflows the stack.
fn holds_function(value: &Dynamic) -> bool {
  if let Some(map) = value.read_lock::<Map>() {
    map.values().any(holds_function)
  } else if let Some(items) = value.read_lock::<Array>() {
    items.iter().any(holds_function)
  } else {
    value.is_fnptr()
  }
}

/// `Null` for a value nested deeper than [`MAX_DEPTH`].
fn from_dynamic(value: &Dynamic) -> Value {
  if deeper_than(value, MAX_DEPTH) {
    return Value::Null;
  }
  rhai::serde::from_dynamic(value).unwrap_or(Value::Null)
}

/// Track list from the application, bounded, sanitized.
fn track_list(value: &Value) -> Dynamic {
  let tracks: Vec<Value> = value
    .as_array()
    .map(|items| {
      items
        .iter()
        .take(HOST_LIST_MAX)
        .filter_map(track::sanitize)
        .collect()
    })
    .unwrap_or_default();
  to_dynamic(&Value::Array(tracks))
}

fn register_api(engine: &mut Engine, ctx: &Rc<Ctx>, permissions: &[Permission]) {
  let allows = |perm: Permission| permissions.contains(&perm);
  // Simulates a host fault: the test checks that a panic disables the plugin without killing the application.
  #[cfg(test)]
  engine.register_fn("__test_panic", || -> bool { panic!("test panic") });

  let c = Rc::clone(ctx);
  engine.register_fn("track", move || -> Result<Dynamic, Box<EvalAltResult>> {
    let value = c.ask(HostRequest::Track, READ_WAIT)?;
    Ok(track::sanitize(&value).map_or(Dynamic::UNIT, |track| to_dynamic(&track)))
  });
  let c = Rc::clone(ctx);
  engine.register_fn("is_playing", move || -> Result<bool, Box<EvalAltResult>> {
    Ok(c.ask(HostRequest::IsPlaying, READ_WAIT)?.as_bool() == Some(true))
  });
  engine.register_fn("same_track", |a: Dynamic, b: Dynamic| {
    track::same_track(&from_dynamic(&a), &from_dynamic(&b))
  });
  let c = Rc::clone(ctx);
  engine.register_fn("random", move || c.random());
  let c = Rc::clone(ctx);
  engine.register_fn("log", move |message: Dynamic| {
    if c.log.borrow_mut().allow(Instant::now()) {
      c.send(HostRequest::Log(clean_text(
        &message.to_string(),
        LOG_CHARS,
      )));
    }
  });

  if allows(Permission::Queue) {
    let c = Rc::clone(ctx);
    engine.register_fn("queue", move || -> Result<Dynamic, Box<EvalAltResult>> {
      Ok(track_list(&c.ask(HostRequest::Queue, READ_WAIT)?))
    });
    let c = Rc::clone(ctx);
    engine.register_fn(
      "queue_index",
      move || -> Result<Dynamic, Box<EvalAltResult>> {
        Ok(
          c.ask(HostRequest::QueueIndex, READ_WAIT)?
            .as_i64()
            .map_or(Dynamic::UNIT, Dynamic::from),
        )
      },
    );
    let c = Rc::clone(ctx);
    engine.register_fn(
      "queue_context",
      move || -> Result<String, Box<EvalAltResult>> {
        let value = c.ask(HostRequest::QueueContext, READ_WAIT)?;
        Ok(clean_text(value.as_str().unwrap_or(""), 64))
      },
    );
    let c = Rc::clone(ctx);
    engine.register_fn(
      "queue_append",
      move |tracks: Array| -> Result<Dynamic, Box<EvalAltResult>> {
        let cleaned: Vec<Value> = tracks
          .iter()
          .take(APPEND_MAX)
          .filter_map(|item| track::incoming(&from_dynamic(item)))
          .collect();
        if cleaned.is_empty() {
          return Ok(Dynamic::from_array(Array::new()));
        }
        Ok(track_list(
          &c.ask(HostRequest::QueueAppend(cleaned), READ_WAIT)?,
        ))
      },
    );
  }

  if allows(Permission::Library) {
    let c = Rc::clone(ctx);
    engine.register_fn(
      "favorites",
      move || -> Result<Dynamic, Box<EvalAltResult>> {
        Ok(track_list(&c.ask(HostRequest::Favorites, READ_WAIT)?))
      },
    );
    let c = Rc::clone(ctx);
    engine.register_fn("history", move || -> Result<Dynamic, Box<EvalAltResult>> {
      Ok(track_list(&c.ask(HostRequest::History, READ_WAIT)?))
    });
  }

  if allows(Permission::Search) {
    let search = {
      let c = Rc::clone(ctx);
      move |query: &str, options: &Map| -> Result<Dynamic, Box<EvalAltResult>> {
        if !c.search.borrow_mut().allow(Instant::now()) {
          return Ok(Dynamic::from_array(Array::new()));
        }
        let limit = options
          .get("limit")
          .and_then(|limit| limit.as_int().ok())
          .unwrap_or(10)
          .clamp(1, 30) as u32;
        let platform = options
          .get("platform")
          .map(|platform| clean_text(&platform.to_string(), 32))
          .filter(|platform| {
            !platform.is_empty()
              && platform
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
          });
        let value = c.ask(
          HostRequest::Search {
            query: clean_text(query, QUERY_CHARS),
            limit,
            platform,
          },
          SEARCH_WAIT,
        )?;
        Ok(track_list(&value))
      }
    };
    let with_options = search.clone();
    engine.register_fn("search", move |query: &str, options: Map| {
      with_options(query, &options)
    });
    engine.register_fn("search", move |query: &str| search(query, &Map::new()));
    let c = Rc::clone(ctx);
    let library = allows(Permission::Library);
    engine.register_fn(
      "vibe",
      move |body: Map| -> Result<Dynamic, Box<EvalAltResult>> {
        if !c.search.borrow_mut().allow(Instant::now()) {
          return Ok(Dynamic::from_array(Array::new()));
        }
        let body = from_dynamic(&Dynamic::from_map(body));
        Ok(track_list(
          &c.ask(HostRequest::Vibe { body, library }, READ_WAIT)?,
        ))
      },
    );
  }

  if allows(Permission::Notify) {
    let notify = {
      let c = Rc::clone(ctx);
      move |message: &Dynamic, kind: &str| -> bool {
        if !c.notify.borrow_mut().allow(Instant::now()) {
          return false;
        }
        let message = clean_text(&message.to_string(), NOTIFY_CHARS);
        if message.is_empty() {
          return false;
        }
        c.send(HostRequest::Notify {
          message,
          kind: NotifyKind::parse(kind),
        });
        true
      }
    };
    let with_kind = notify.clone();
    engine.register_fn("notify", move |message: Dynamic, kind: &str| {
      with_kind(&message, kind)
    });
    engine.register_fn("notify", move |message: Dynamic| notify(&message, "info"));
  }

  if allows(Permission::Shuffle) {
    let c = Rc::clone(ctx);
    engine.register_fn("shuffle_on", move || -> Result<bool, Box<EvalAltResult>> {
      Ok(c.ask(HostRequest::ShuffleOn, READ_WAIT)?.as_bool() == Some(true))
    });
  }
}

/// Displayable error message, with "permission denied" for a missing guarded function.
fn describe(err: &EvalAltResult, permissions: &[Permission]) -> String {
  if let EvalAltResult::ErrorFunctionNotFound(signature, _) = err.unwrap_inner() {
    let name = signature
      .split([' ', '('])
      .next()
      .unwrap_or(signature.as_str());
    if let Some((_, perm)) = GUARDED
      .iter()
      .find(|(guarded, perm)| *guarded == name && !permissions.contains(perm))
    {
      return format!("permission denied: {} ({name})", perm.as_str());
    }
  }
  err.to_string()
}

/// Outcome of a script function call.
enum Outcome {
  Done(Dynamic),
  /// Function missing: nothing to do.
  Missing,
  Failed(String),
  /// Time or operation budget exceeded: immediate deactivation.
  OverBudget(String),
  Cancelled,
}

struct Plugin {
  file: String,
  permissions: Vec<Permission>,
  engine: Engine,
  ast: AST,
  ctx: Rc<Ctx>,
  functions: HashSet<(String, usize)>,
  state: Dynamic,
  saved_state: String,
  state_path: PathBuf,
  failures: u32,
}

impl Plugin {
  fn has(&self, name: &str, arity: usize) -> bool {
    self.functions.contains(&(name.to_string(), arity))
  }

  fn call(&mut self, name: &str, args: Vec<Dynamic>, budget: Duration) -> Outcome {
    if !self.has(name, args.len()) {
      return Outcome::Missing;
    }
    self.ctx.begin(budget);
    // Operation cap proportional to the budget: second barrier behind time.
    self
      .engine
      .set_max_operations(OPS_PER_MS.saturating_mul(budget.as_millis() as u64));
    let mut scope = Scope::new();
    let options = CallFnOptions::new().bind_this_ptr(&mut self.state);
    let engine = &self.engine;
    let ast = &self.ast;
    let result = catch_unwind(AssertUnwindSafe(|| {
      engine.call_fn_with_options::<Dynamic>(options, &mut scope, ast, name, args)
    }));
    if self.ctx.cancel.load(Ordering::Acquire) {
      return Outcome::Cancelled;
    }
    let outcome = match result {
      Err(_) => return Outcome::OverBudget(format!("panic during {name}")),
      Ok(Ok(value)) => Outcome::Done(value),
      Ok(Err(err)) => {
        let over = self.ctx.over_budget.get()
          || matches!(err.unwrap_inner(), EvalAltResult::ErrorTooManyOperations(_));
        if over {
          return Outcome::OverBudget(format!(
            "{name} exceeded its budget ({} ms)",
            budget.as_millis()
          ));
        }
        Outcome::Failed(format!("{name}: {}", describe(&err, &self.permissions)))
      }
    };
    match self.save_state() {
      Ok(()) => outcome,
      Err(reason) => Outcome::Failed(reason),
    }
  }

  /// Writes the state if it changed. Keys starting with `_` are not saved.
  fn save_state(&mut self) -> Result<(), String> {
    if !self.state.is_map() {
      self.state = Dynamic::from_map(Map::new());
      return Err("state (this) must stay a map".to_string());
    }
    if deeper_than(&self.state, MAX_DEPTH) {
      self.state = Dynamic::from_map(Map::new());
      return Err("state (this) nested too deeply".to_string());
    }
    if holds_function(&self.state) {
      self.state = Dynamic::from_map(Map::new());
      return Err("state (this) cannot hold a function".to_string());
    }
    let mut value = from_dynamic(&self.state);
    if let Some(map) = value.as_object_mut() {
      map.retain(|key, _| !key.starts_with('_'));
    }
    let text = serde_json::to_string(&value).unwrap_or_default();
    if text.len() > STATE_MAX_BYTES {
      return Err(format!(
        "state too large: {} bytes (maximum {STATE_MAX_BYTES})",
        text.len()
      ));
    }
    if text == self.saved_state {
      return Ok(());
    }
    write_atomic(&self.state_path, text.as_bytes())
      .map_err(|err| format!("state not saved: {err}"))?;
    self.saved_state = text;
    Ok(())
  }
}

/// Pauses before each new attempt to rename a file held by another program (antivirus on Windows). Same rule as
/// `riff_core::persist::rename_retry`, copied so that the sandbox stays alone.
const RENAME_RETRY_MS: [u64; 3] = [20, 50, 100];

/// Windows answers "access denied" or, when the source is held, a sharing (32) or lock (33) violation.
fn is_held(err: &io::Error) -> bool {
  err.kind() == io::ErrorKind::PermissionDenied
    || (cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)))
}

fn retry_denied(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
  let mut delays = RENAME_RETRY_MS.iter();
  loop {
    match op() {
      Err(err) if is_held(&err) => match delays.next() {
        Some(ms) => thread::sleep(Duration::from_millis(*ms)),
        None => return Err(err),
      },
      other => return other,
    }
  }
}

/// Full write to a temporary file, then rename. On failure the temporary file is removed.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
  if let Some(dir) = path.parent() {
    fs::create_dir_all(dir)?;
  }
  let tmp = path.with_extension("json.tmp");
  let mut file = fs::File::create(&tmp)?;
  let written = file.write_all(bytes).and_then(|()| file.sync_all());
  drop(file);
  written
    .and_then(|()| retry_denied(|| fs::rename(&tmp, path)))
    .inspect_err(|_| {
      let _ = fs::remove_file(&tmp);
    })
}

/// Reads the saved state: missing or unreadable, an empty map.
fn read_state(path: &Path) -> (Dynamic, String) {
  let text = fs::metadata(path)
    .ok()
    .filter(|meta| meta.len() <= STATE_MAX_BYTES as u64)
    .and_then(|_| fs::read_to_string(path).ok())
    .unwrap_or_default();
  match serde_json::from_str::<Value>(&text) {
    Ok(value @ Value::Object(_)) => (to_dynamic(&value), text),
    _ => (Dynamic::from_map(Map::new()), String::new()),
  }
}

/// Path of a plugin's state: `<folder>/<file>.json`, name already validated.
#[must_use]
pub fn state_path(state_dir: &Path, file: &str) -> PathBuf {
  state_dir.join(format!("{file}.json"))
}

struct Thread {
  source: PluginSource,
  state_dir: PathBuf,
  out: Sink,
  commands: Receiver<Command>,
  cancel: Arc<AtomicBool>,
  picks: Arc<AtomicBool>,
  seed: u64,
}

impl Thread {
  /// Errors quote the script: one short line, so that it cannot forge log lines nor flood the interface.
  fn lifecycle(&self, mut event: Lifecycle) {
    if let Lifecycle::Error { message: text, .. }
    | Lifecycle::Failed { reason: text, .. }
    | Lifecycle::Disabled { reason: text, .. } = &mut event
    {
      *text = clean_text(text, ERROR_CHARS);
    }
    let _ = (self.out)(Outgoing::Lifecycle(event));
  }

  fn load(&self) -> Result<Plugin, String> {
    let ctx = Rc::new(Ctx {
      file: self.source.file.clone(),
      out: self.out.clone(),
      cancel: Arc::clone(&self.cancel),
      deadline: Cell::new(Instant::now()),
      hard_deadline: Cell::new(Instant::now()),
      over_budget: Cell::new(false),
      asks: Cell::new(0),
      rng: Cell::new(self.seed | 1),
      notify: RefCell::new(Rate::new(5, Duration::from_secs(10))),
      search: RefCell::new(Rate::new(30, Duration::from_secs(60))),
      log: RefCell::new(Rate::new(20, Duration::from_secs(10))),
    });
    let mut engine = base_engine();
    let progress = Rc::clone(&ctx);
    engine.on_progress(move |operations| {
      if operations % 128 != 0 {
        return None;
      }
      if progress.cancel.load(Ordering::Acquire) {
        return Some("plugin stopped".into());
      }
      if Instant::now() > progress.deadline.get() {
        progress.over_budget.set(true);
        return Some("budget exceeded".into());
      }
      None
    });
    let permissions = self.source.manifest.permissions.clone();
    register_api(&mut engine, &ctx, &permissions);
    let ast = compile_with(&engine, &self.source.code).map_err(|err| err.to_string())?;
    let functions = ast
      .iter_functions()
      .map(|f| (f.name.to_string(), f.params.len()))
      .collect();
    let state_path = state_path(&self.state_dir, &self.source.file);
    let (state, saved_state) = read_state(&state_path);
    Ok(Plugin {
      file: self.source.file.clone(),
      permissions,
      engine,
      ast,
      ctx,
      functions,
      state,
      saved_state,
      state_path,
      failures: 0,
    })
  }

  /// Applies the failure rule. `Some(reason)`: the plugin must be disabled.
  fn settle(&self, plugin: &mut Plugin, outcome: &Outcome) -> Option<String> {
    match outcome {
      Outcome::Done(_) => {
        plugin.failures = 0;
        None
      }
      Outcome::Missing | Outcome::Cancelled => None,
      Outcome::OverBudget(reason) => Some(reason.clone()),
      Outcome::Failed(message) => {
        plugin.failures += 1;
        self.lifecycle(Lifecycle::Error {
          file: plugin.file.clone(),
          message: message.clone(),
        });
        (plugin.failures >= MAX_FAILURES)
          .then(|| format!("{MAX_FAILURES} consecutive failures, last: {message}"))
      }
    }
  }

  fn run(self) {
    let file = self.source.file.clone();
    let mut plugin = match self.load() {
      Ok(plugin) => plugin,
      Err(reason) => {
        self.lifecycle(Lifecycle::Failed { file, reason });
        return;
      }
    };
    let picks = plugin.has("shuffle_pick", 1) && plugin.permissions.contains(&Permission::Shuffle);
    self.picks.store(picks, Ordering::Release);
    self.lifecycle(Lifecycle::Started { file: file.clone() });

    let ready = plugin.call("on_ready", Vec::new(), EVENT_BUDGET);
    if let Some(reason) = self.settle(&mut plugin, &ready) {
      self.disable(&file, reason);
      return;
    }
    // The channel closes when the host deactivates the plugin: `stop()`, then the thread ends.
    while let Ok(command) = self.commands.recv() {
      if self.cancel.load(Ordering::Acquire) {
        if let Command::Pick { reply, .. } = command {
          let _ = reply.try_send(Err("plugin stopped".to_string()));
        }
        continue;
      }
      let outcome = match command {
        Command::Event(event) => {
          let args = match &event {
            PluginEvent::TrackChange(track) => vec![to_dynamic(track)],
            _ => Vec::new(),
          };
          plugin.call(event.function(), args, EVENT_BUDGET)
        }
        Command::Pick { ctx, reply } => {
          let outcome = if picks {
            plugin.call("shuffle_pick", vec![to_dynamic(&ctx)], PICK_BUDGET)
          } else {
            Outcome::Missing
          };
          let _ = reply.try_send(match &outcome {
            Outcome::Done(value) if value.is_unit() => Ok(None),
            Outcome::Done(value) => Ok(track::sanitize(&from_dynamic(value))),
            Outcome::Missing => Ok(None),
            Outcome::Failed(reason) | Outcome::OverBudget(reason) => {
              Err(clean_text(reason, ERROR_CHARS))
            }
            Outcome::Cancelled => Err("plugin stopped".to_string()),
          });
          outcome
        }
      };
      if let Some(reason) = self.settle(&mut plugin, &outcome) {
        self.disable(&file, reason);
        return;
      }
    }
    self.picks.store(false, Ordering::Release);
    // `stop()` runs even if the stop interrupted the previous call.
    self.cancel.store(false, Ordering::Release);
    let _ = plugin.call("stop", Vec::new(), EVENT_BUDGET);
    self.lifecycle(Lifecycle::Stopped { file });
  }

  fn disable(&self, file: &str, reason: String) {
    self.picks.store(false, Ordering::Release);
    self.lifecycle(Lifecycle::Disabled {
      file: file.to_string(),
      reason,
    });
  }
}

/// Starts a plugin thread. It compiles, calls `on_ready`, then waits for its commands.
///
/// # Errors
/// The system refuses to create the thread.
pub(crate) fn spawn(
  source: PluginSource,
  state_dir: PathBuf,
  out: Sink,
  seed: u64,
) -> io::Result<Spawned> {
  let (commands, receiver) = mpsc::sync_channel(COMMAND_QUEUE);
  let cancel = Arc::new(AtomicBool::new(false));
  let picks = Arc::new(AtomicBool::new(false));
  let thread = Thread {
    source,
    state_dir,
    out,
    commands: receiver,
    cancel: Arc::clone(&cancel),
    picks: Arc::clone(&picks),
    seed,
  };
  let name = format!("{THREAD_PREFIX}{}", thread.source.file);
  let panic_out = thread.out.clone();
  let panic_file = thread.source.file.clone();
  thread::Builder::new()
    .name(name)
    .stack_size(STACK_SIZE)
    .spawn(move || {
      if catch_unwind(AssertUnwindSafe(|| thread.run())).is_err() {
        let _ = panic_out(Outgoing::Lifecycle(Lifecycle::Disabled {
          file: panic_file,
          reason: "plugin thread panic".to_string(),
        }));
      }
    })?;
  THREADS_SPAWNED.fetch_add(1, Ordering::Relaxed);
  Ok(Spawned {
    commands,
    cancel,
    picks,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  /// As deep as the array and map limits allow together: 20 000 levels.
  fn nested(turns: usize) -> Dynamic {
    (0..turns).fold(Dynamic::from_map(Map::new()), |inner, _| {
      let mut outer = Map::new();
      outer.insert("a".into(), Dynamic::from_array(vec![inner]));
      Dynamic::from_map(outer)
    })
  }

  /// A stack overflow cannot be caught: it would take the whole application down.
  #[test]
  fn the_deepest_value_a_script_can_build_fits_in_the_stack_of_a_plugin() {
    thread::Builder::new()
      .stack_size(STACK_SIZE)
      .spawn(|| {
        let mut scope = Scope::new();
        scope.push_dynamic("m", nested(10_000));
        let length = base_engine()
          .eval_with_scope::<i64>(&mut scope, "let k = m; `${k}`.len()")
          .unwrap_or(0);
        assert!(length <= crate::sandbox::MAX_STRING_BYTES as i64);
        drop(scope);
      })
      .unwrap()
      .join()
      .unwrap();
  }

  #[test]
  fn a_value_nested_too_deeply_never_leaves_the_plugin() {
    let copied = thread::Builder::new()
      .stack_size(STACK_SIZE)
      .spawn(|| from_dynamic(&nested(10_000)))
      .unwrap()
      .join()
      .unwrap();
    assert_eq!(copied, Value::Null);
    let shallow = from_dynamic(&nested(4));
    assert_eq!(
      shallow.pointer("/a/0/a/0/a/0/a/0"),
      Some(&serde_json::json!({}))
    );
  }

  /// Number of calls of an operation refused `refusals` times, and what the retry returns.
  fn retried(refusals: usize, kind: io::ErrorKind) -> (usize, Result<(), io::ErrorKind>) {
    let mut calls = 0;
    let result = retry_denied(|| {
      calls += 1;
      if calls > refusals {
        return Ok(());
      }
      Err(io::Error::from(kind))
    });
    (calls, result.map_err(|err| err.kind()))
  }

  #[test]
  fn a_refused_rename_is_tried_again() {
    let denied = io::ErrorKind::PermissionDenied;
    assert_eq!(retried(2, denied), (3, Ok(())));
    assert_eq!(retried(usize::MAX, denied), (4, Err(denied)));
    let other = io::ErrorKind::NotFound;
    assert_eq!(retried(usize::MAX, other), (1, Err(other)));
    for code in [32, 33] {
      assert_eq!(is_held(&io::Error::from_raw_os_error(code)), cfg!(windows));
    }
  }

  #[test]
  fn a_failed_write_leaves_no_temporary_file() {
    let dir = crate::test_support::temp_dir("atomic");
    let path = dir.join("state.json");
    fs::create_dir(&path).unwrap();
    assert!(write_atomic(&path, b"{}").is_err());
    assert!(!dir.join("state.json.tmp").exists());
  }

  #[cfg(windows)]
  #[test]
  fn a_file_held_for_a_moment_is_still_written() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let dir = crate::test_support::temp_dir("held");
    let path = dir.join("state.json");
    fs::write(&path, "old").unwrap();
    let held = fs::OpenOptions::new()
      .read(true)
      .share_mode(0)
      .open(&path)
      .unwrap();
    let release = thread::spawn(move || {
      thread::sleep(Duration::from_millis(60));
      drop(held);
    });
    write_atomic(&path, b"new").unwrap();
    release.join().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
  }
}
