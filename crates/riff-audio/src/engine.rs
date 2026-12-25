//! Engine: control thread, decoding threads, events.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer};

use crate::analyser::{Analyser, DEFAULT_FFT_SIZE, HIDDEN_FFT_SIZE, RING_CAPACITY, SampleRing};
use crate::decode::Decoder;
use crate::dsp::hq::HqSettings;
use crate::dsp::vocal::CUT_DEFAULT;
use crate::dsp::waveshaper::Oversample;
use crate::dsp::{Chain, ChainConfig};
use crate::loudness::Meter;
use crate::mixer::{Mixer, MixerCommand, MixerControls, Voice, VoiceShared, voice_channel};
use crate::output::{self, CpalBackend, DeviceInfo, OutputBackend, OutputNotice, OutputStream};
use crate::source::Source;
use crate::tempo::{TempoParams, TempoStage};
use crate::trim::Edges;
use crate::{AudioError, AudioSettings};

const TICK: Duration = Duration::from_millis(50);
const POSITION_PERIOD: Duration = Duration::from_millis(250);
/// `pauseSmooth` delay before the actual stop and the effects flush.
const PAUSE_FADE: Duration = Duration::from_millis(170);
/// `suspendAudioContextDebounced(5000)`.
const SUSPEND_DELAY: Duration = Duration::from_secs(5);
/// Streams lost in a row as soon as they opened before the engine stops trying.
const MAX_SHORT_LOSSES: u32 = 5;
/// Delay between two attempts to reopen the output.
const OUTPUT_RETRY: Duration = Duration::from_millis(500);
/// How often to check the default device.
const DEVICE_POLL: Duration = Duration::from_millis(500);
const BUFFER_SECONDS: f64 = 0.25;
const COMMAND_CAPACITY: usize = 256;
const TRASH_CAPACITY: usize = 16;
const DEFAULT_VOLUME: f32 = 0.85;
/// Decoding thread wait when the ring is full: the ring holds `BUFFER_SECONDS`, the rest is margin.
const RING_FULL_WAIT: Duration = Duration::from_millis(100);
/// Decoding thread wait when the ring is full and the callback consumed nothing (voice stopped).
/// `DecodeCommand::Wake` ends it early on resume.
const PARK_WAIT: Duration = Duration::from_secs(1);
/// Decoding thread wait at the end of the stream (producer abandonment check).
const EOF_WAIT: Duration = Duration::from_millis(500);
const SEEK_ACK_TIMEOUT: Duration = Duration::from_millis(500);
const SEEK_ACK_POLL: Duration = Duration::from_millis(1);
/// Share of a track that a voice abandoned before its end must have decoded for its loudness to count.
const MEASURED_SHARE: f64 = 0.9;

/// Startup settings.
#[derive(Clone, Debug, Default)]
pub struct EngineConfig {
  /// Device identifier, `None` for the default device.
  pub output_device: Option<String>,
}

/// Level of a track: the gain to play it at and, for a track never measured, the key under which to report its
/// loudness.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackLevel {
  pub gain_db: f32,
  pub measure: Option<Arc<str>>,
}

/// Events emitted by the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
  Loaded {
    duration: Option<Duration>,
    sample_rate: u32,
  },
  /// Emitted at most 4 times per second.
  Position(Duration),
  Ended,
  /// The track prepared under this id has taken over from the current one, at its last sample. Its `Loaded`
  /// follows.
  Advanced {
    id: u64,
  },
  Buffering(bool),
  DeviceChanged(String),
  Error(AudioError),
  /// The vocals were asked to be lowered on a track without stereo: nothing is removed from it.
  VocalsMono,
  /// Integrated loudness of the track loaded with this key, even if another one has taken over since.
  Loudness {
    key: Arc<str>,
    lkfs: f64,
  },
}

enum Control {
  Load {
    source: Source,
    start: Duration,
    autoplay: bool,
    level: TrackLevel,
  },
  TrackGain(f32),
  PrepareNext {
    id: u64,
    source: Source,
    start: Duration,
    level: TrackLevel,
  },
  DropNext,
  Play,
  Pause,
  Stop,
  Seek(Duration),
  Settings(AudioSettings),
  Hq {
    enabled: bool,
    settings: HqSettings,
  },
  Vocals(bool),
  VocalCut(f32),
  FadeOut(f32),
  FadeIn(f32),
  Crossfade {
    next: Source,
    seconds: f32,
    level: TrackLevel,
  },
  SetDevice(Option<String>),
  OutputLost(String),
  OutputRerouted,
  Shutdown,
}

enum DecodeCommand {
  Seek {
    to: Duration,
    generation: u32,
  },
  Tempo(TempoParams),
  /// The voice resumed: stop waiting on a full ring.
  Wake,
}

struct ActiveVoice {
  shared: Arc<VoiceShared>,
  commands: Sender<DecodeCommand>,
  seek_pending: Option<u32>,
}

struct NextVoice {
  /// Told back by [`Event::Advanced`].
  id: u64,
  source: Source,
  start: Duration,
  level: TrackLevel,
  active: ActiveVoice,
}

struct OpenOutput {
  stream: Box<dyn OutputStream>,
  commands: Producer<MixerCommand>,
  trash: Consumer<Voice>,
  sample_rate: u32,
  suspended: bool,
}

/// Name of the decoding threads, whose panics are caught.
pub const DECODE_THREAD: &str = "riff-audio-decode";

/// Audio player.
pub struct Engine {
  control: Sender<Control>,
  events: Sender<Event>,
  controls: Arc<MixerControls>,
  analyser: Mutex<Analyser>,
  thread: Option<JoinHandle<()>>,
}

impl Engine {
  /// Creates the engine. A missing device is not an error here: it is reported by
  /// `Event::Error(AudioError::NoDevice)` on the first load.
  ///
  /// # Errors
  /// Unable to start the control thread.
  pub fn new(cfg: EngineConfig) -> Result<(Self, Receiver<Event>), AudioError> {
    Self::with_backend(cfg, Box::new(CpalBackend))
  }

  pub(crate) fn with_backend(
    cfg: EngineConfig,
    backend: Box<dyn OutputBackend>,
  ) -> Result<(Self, Receiver<Event>), AudioError> {
    let (events, event_rx) = mpsc::channel();
    let (control, control_rx) = mpsc::channel();
    let controls = Arc::new(MixerControls::new(DEFAULT_VOLUME, false));
    let analyser_ring = Arc::new(SampleRing::new(RING_CAPACITY));
    let analyser = Mutex::new(Analyser::new(analyser_ring.clone()));
    // The output (`cpal::Stream`) is not necessarily `Send`: the controller is born in its thread.
    let device = cfg.output_device;
    let (thread_control, thread_controls) = (control.clone(), controls.clone());
    let (thread_events, stopped_events) = (events.clone(), events.clone());
    let thread = thread::Builder::new()
      .name("riff-audio-control".into())
      .spawn(move || {
        let controller = Controller {
          backend,
          device,
          control: thread_control,
          events: thread_events,
          controls: thread_controls,
          analyser_ring,
          settings: AudioSettings::default(),
          hq: (false, HqSettings::default()),
          vocals: false,
          vocal_cut: CUT_DEFAULT,
          output: None,
          source: None,
          level: TrackLevel::default(),
          voice: None,
          next: None,
          playing: false,
          position: Duration::ZERO,
          last_emit: None,
          ended: false,
          buffering: false,
          pause_at: None,
          suspend_at: None,
          retry_at: None,
          reopen_at: None,
          opened_at: None,
          short_losses: 0,
          gave_up: false,
          next_device_poll: Instant::now() + DEVICE_POLL,
          resume_playing: false,
        };
        let run = catch_unwind(AssertUnwindSafe(|| controller.run(&control_rx)));
        // Closed before the event: from then on, a command fails to send.
        drop(control_rx);
        if run.is_err() {
          let _ = stopped_events.send(Event::Error(AudioError::Stopped));
        }
      })
      .map_err(|err| AudioError::Stream(err.to_string()))?;
    Ok((
      Self {
        control,
        events,
        controls,
        analyser,
        thread: Some(thread),
      },
      event_rx,
    ))
  }

  fn send(&self, command: Control) -> bool {
    let sent = self.control.send(command).is_ok();
    if !sent {
      tracing::error!("audio control thread stopped");
    }
    sent
  }

  /// For the commands that ask for sound: a dead engine says so. Not for the others, a volume slider would pile up
  /// messages.
  fn send_audible(&self, command: Control) {
    if !self.send(command) {
      let _ = self.events.send(Event::Error(AudioError::Stopped));
    }
  }

  pub fn load(&self, src: Source, start: Duration, autoplay: bool, level: TrackLevel) {
    self.send_audible(Control::Load {
      source: src,
      start,
      autoplay,
      level,
    });
  }

  /// Opens `src` beside the current track, to take over at its last sample: [`Event::Advanced`] tells it did.
  /// Ignored without a current track.
  pub fn prepare_next(&self, id: u64, src: Source, start: Duration, level: TrackLevel) {
    self.send(Control::PrepareNext {
      id,
      source: src,
      start,
      level,
    });
  }

  /// Forgets the prepared track, unless it has already taken over.
  pub fn drop_next(&self) {
    self.send(Control::DropNext);
  }

  /// Changes the gain of the current track.
  pub fn set_track_gain_db(&self, db: f32) {
    self.send(Control::TrackGain(db));
  }

  pub fn play(&self) {
    self.send_audible(Control::Play);
  }

  pub fn pause(&self) {
    self.send(Control::Pause);
  }

  pub fn stop(&self) {
    self.send(Control::Stop);
  }

  pub fn seek(&self, to: Duration) {
    self.send(Control::Seek(to));
  }

  /// `volume` from 0 to 1: the square is applied by the chain.
  pub fn set_volume(&self, volume: f32, muted: bool) {
    self.controls.set_volume(volume, muted);
  }

  pub fn set_settings(&self, settings: AudioSettings) {
    self.send(Control::Settings(settings));
  }

  pub fn set_hq(&self, enabled: bool, settings: HqSettings) {
    self.send(Control::Hq { enabled, settings });
  }

  /// Lowers what is mixed in the middle of the stereo image, most often the lead vocals. Stays until restored.
  pub fn set_vocals_lowered(&self, lowered: bool) {
    self.send(Control::Vocals(lowered));
  }

  /// Share of the middle that lowering the vocals takes, from 0.3 to 1. Stays until set again.
  pub fn set_vocal_cut(&self, cut: f32) {
    self.send(Control::VocalCut(cut));
  }

  pub fn fade_out(&self, secs: f32) {
    self.send(Control::FadeOut(secs));
  }

  pub fn fade_in(&self, secs: f32) {
    self.send(Control::FadeIn(secs));
  }

  /// The current track becomes the crossfade tail, `next` starts with a fade-in.
  pub fn crossfade_to(&self, next: Source, secs: f32, level: TrackLevel) {
    self.send(Control::Crossfade {
      next,
      seconds: secs,
      level,
    });
  }

  pub fn set_output_device(&self, id: Option<String>) {
    self.send(Control::SetDevice(id));
  }

  pub fn list_devices() -> Vec<DeviceInfo> {
    output::list_devices()
  }

  pub fn frequency_bytes(&self, out: &mut [u8]) {
    if let Ok(mut analyser) = self.analyser.lock() {
      analyser.frequency_bytes(out);
    }
  }

  pub fn time_bytes(&self, out: &mut [u8]) {
    if let Ok(analyser) = self.analyser.lock() {
      analyser.time_bytes(out);
    }
  }

  pub fn set_analyser_hidden(&self, hidden: bool) {
    if let Ok(mut analyser) = self.analyser.lock() {
      analyser.set_fft_size(if hidden {
        HIDDEN_FFT_SIZE
      } else {
        DEFAULT_FFT_SIZE
      });
    }
  }
}

impl Drop for Engine {
  fn drop(&mut self) {
    self.send(Control::Shutdown);
    if let Some(thread) = self.thread.take()
      && thread.join().is_err()
    {
      tracing::error!("audio control thread ended with an error");
    }
  }
}

struct Controller {
  backend: Box<dyn OutputBackend>,
  device: Option<String>,
  control: Sender<Control>,
  events: Sender<Event>,
  controls: Arc<MixerControls>,
  analyser_ring: Arc<SampleRing>,
  settings: AudioSettings,
  hq: (bool, HqSettings),
  vocals: bool,
  vocal_cut: f32,
  output: Option<OpenOutput>,
  source: Option<Source>,
  /// Level of `source`.
  level: TrackLevel,
  voice: Option<ActiveVoice>,
  /// Voice of the track that follows, waiting for the end of the current one.
  next: Option<NextVoice>,
  playing: bool,
  position: Duration,
  last_emit: Option<Instant>,
  ended: bool,
  buffering: bool,
  pause_at: Option<Instant>,
  suspend_at: Option<Instant>,
  /// Output unavailable: next attempt to reopen.
  retry_at: Option<Instant>,
  /// Output lost over and over: when to open it again.
  reopen_at: Option<Instant>,
  opened_at: Option<Instant>,
  /// Streams lost in a row as soon as they opened.
  short_losses: u32,
  /// Too many of them: the output stays closed until sound is asked for again.
  gave_up: bool,
  next_device_poll: Instant,
  /// Playback will resume when the output returns.
  resume_playing: bool,
}

impl Controller {
  fn run(mut self, commands: &Receiver<Control>) {
    loop {
      let now = Instant::now();
      let received = match self.control_wait(now) {
        Some(at) => commands.recv_timeout(at.saturating_duration_since(now)),
        None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
      };
      match received {
        Ok(Control::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
        Ok(command) => self.handle(command),
        Err(RecvTimeoutError::Timeout) => {}
      }
      self.tick();
    }
  }

  /// Next wake-up of the control loop, `None` to sleep until a command arrives.
  fn control_wait(&self, now: Instant) -> Option<Instant> {
    let poll = self
      .output
      .as_ref()
      .filter(|output| !output.suspended)
      .map(|_| self.next_device_poll);
    control_wait(
      now,
      self.playing
        || self
          .voice
          .as_ref()
          .is_some_and(|voice| voice.seek_pending.is_some()),
      [
        self.retry_at.into_iter().chain(self.reopen_at).min(),
        self.pause_at,
        self.suspend_at,
        poll,
      ],
    )
  }

  fn emit(&self, event: Event) {
    // The receiver may have been dropped by the caller: nothing more to do.
    let _ = self.events.send(event);
  }

  fn handle(&mut self, command: Control) {
    // A seek or a gain sent before the voice changed was meant for the title that has gone.
    if self.observe_next() && matches!(command, Control::Seek(_) | Control::TrackGain(_)) {
      return;
    }
    match command {
      Control::Load {
        source,
        start,
        autoplay,
        level,
      } => self.load(source, start, autoplay, level),
      Control::TrackGain(db) => self.set_track_gain(db),
      Control::PrepareNext {
        id,
        source,
        start,
        level,
      } => self.prepare_next(id, source, start, level),
      Control::DropNext => {
        // Too late if it has taken over: the next look at it tells so.
        self.drop_next();
      }
      Control::Play => self.play(),
      Control::Pause => self.pause(),
      Control::Stop => self.stop(),
      Control::Seek(to) => self.seek(to),
      Control::Settings(settings) => self.apply_settings(settings),
      Control::Hq { enabled, settings } => {
        self.hq = (enabled, settings);
        self.send_mixer(MixerCommand::Hq { enabled, settings });
      }
      Control::Vocals(lowered) => {
        self.vocals = lowered;
        self.send_mixer(MixerCommand::Vocals(lowered));
      }
      Control::VocalCut(cut) => {
        self.vocal_cut = cut;
        self.send_mixer(MixerCommand::VocalCut(cut));
      }
      Control::FadeOut(seconds) => self.send_mixer(MixerCommand::FadeOut(seconds)),
      Control::FadeIn(seconds) => self.send_mixer(MixerCommand::FadeIn(seconds)),
      Control::Crossfade {
        next,
        seconds,
        level,
      } => self.crossfade(next, seconds, level),
      Control::SetDevice(id) => {
        self.try_afresh();
        self.device = id;
        self.reopen_output();
      }
      Control::OutputLost(reason) => {
        tracing::warn!(%reason, "audio output lost");
        self.output_lost();
      }
      Control::OutputRerouted => {
        if let Some(output) = &self.output {
          self.emit(Event::DeviceChanged(output.stream.name()));
        }
      }
      Control::Shutdown => {}
    }
  }

  fn send_mixer(&mut self, command: MixerCommand) {
    if let Some(output) = &mut self.output
      && output.commands.push(command).is_err()
    {
      tracing::warn!("audio command queue full, command dropped");
    }
  }

  /// Opens the output if needed. Failure: error reported once, playback paused, new attempt
  /// scheduled (a device being removed may refuse to open for a moment).
  fn ensure_output(&mut self) -> bool {
    if self.output.is_some() {
      return true;
    }
    match self.open_output() {
      Ok(output) => {
        self.output = Some(output);
        self.retry_at = None;
        self.reopen_at = None;
        self.opened_at = Some(Instant::now());
        let settings = self.settings;
        let (enabled, hq) = self.hq;
        self.send_mixer(MixerCommand::Settings(settings));
        self.send_mixer(MixerCommand::Hq {
          enabled,
          settings: hq,
        });
        // Before the switch: set while off, it is heard without a ramp.
        self.send_mixer(MixerCommand::VocalCut(self.vocal_cut));
        self.send_mixer(MixerCommand::Vocals(self.vocals));
        true
      }
      Err(err) => {
        self.resume_playing |= self.playing;
        self.playing = false;
        self.reopen_at = None;
        if self.retry_at.is_none() {
          self.emit(Event::Error(err));
        } else {
          tracing::debug!(error = %err, "output still unavailable");
        }
        self.retry_at = Some(Instant::now() + OUTPUT_RETRY);
        false
      }
    }
  }

  fn open_output(&mut self) -> Result<OpenOutput, AudioError> {
    let (commands, command_rx) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
    let (trash_tx, trash) = rtrb::RingBuffer::new(TRASH_CAPACITY);
    let mut parts = Some((command_rx, trash_tx));
    let (controls, analyser_ring) = (self.controls.clone(), self.analyser_ring.clone());
    let mut build = move |rate: u32| {
      let mut chain = Chain::new(ChainConfig {
        sample_rate: f64::from(rate),
        hq_oversample: Oversample::X2,
        output_stage: true,
      });
      chain.set_analyser_tap(Some(analyser_ring.clone()));
      let (command_rx, trash_tx) = parts.take().expect("mixer built only once");
      Mixer::new(chain, command_rx, trash_tx, controls.clone(), rate as f32)
    };
    let control = self.control.clone();
    let notifier: output::OutputNotifier = Arc::new(move |notice| {
      let _ = control.send(match notice {
        OutputNotice::Lost(reason) => Control::OutputLost(reason),
        OutputNotice::Rerouted => Control::OutputRerouted,
      });
    });
    let stream = self
      .backend
      .open(self.device.as_deref(), &mut build, notifier)?;
    let sample_rate = stream.sample_rate();
    Ok(OpenOutput {
      stream,
      commands,
      trash,
      sample_rate,
      suspended: false,
    })
  }

  /// Reopens at once, except when streams die as soon as they open (a renderer that panics on every block): from the
  /// second in a row the next opening waits, and after [`MAX_SHORT_LOSSES`] the engine gives up.
  fn output_lost(&mut self) {
    // A stream may report its loss more than once.
    if self.gave_up {
      return;
    }
    let short = self.opened_at.is_some_and(|at| at.elapsed() < OUTPUT_RETRY);
    self.short_losses = if short { self.short_losses + 1 } else { 0 };
    if self.short_losses >= MAX_SHORT_LOSSES {
      self.give_up();
    } else if self.short_losses > 1 {
      self.close_output();
      self.reopen_at = Some(Instant::now() + OUTPUT_RETRY);
    } else {
      self.reopen_output();
    }
  }

  fn give_up(&mut self) {
    self.gave_up = true;
    self.close_output();
    self.playing = false;
    self.resume_playing = false;
    self.retry_at = None;
    self.reopen_at = None;
    self.pause_at = None;
    self.suspend_at = None;
    self.emit(Event::Error(AudioError::Stopped));
  }

  /// Sound is asked for again: the output gets a new series of attempts.
  fn try_afresh(&mut self) {
    if std::mem::take(&mut self.gave_up) {
      self.short_losses = 0;
    }
  }

  /// A stream that held ends the series of losses.
  fn settle(&mut self) {
    if self.output.is_some()
      && self
        .opened_at
        .is_some_and(|at| at.elapsed() >= OUTPUT_RETRY)
    {
      self.short_losses = 0;
    }
  }

  /// Closes the stream, then takes note of a track change it made before stopping.
  fn close_output(&mut self) {
    self.output = None;
    self.observe_next();
    self.abandon_next();
    self.set_voice(None);
  }

  /// Reopens the output and resumes at the last known position.
  fn reopen_output(&mut self) {
    self.settle();
    self.reopen_at = None;
    self.close_output();
    let was_playing = self.playing;
    if !self.ensure_output() {
      return;
    }
    self.resume_playing = false;
    if let Some(output) = &self.output {
      let name = output.stream.name();
      self.emit(Event::DeviceChanged(name));
    }
    if self.source.is_some() {
      self.start_voice(self.position, was_playing);
    }
  }

  fn spawn_voice(
    &self,
    source: Source,
    start: Duration,
    rate: u32,
    level: &TrackLevel,
    waiting: bool,
  ) -> (Voice, ActiveVoice) {
    let frames = (BUFFER_SECONDS * f64::from(rate)) as usize;
    let (producer, voice, shared) = voice_channel(frames, rate);
    shared.set_gain_db(level.gain_db);
    if waiting {
      shared.wait_turn();
    }
    let (commands, command_rx) = mpsc::channel();
    let events = self.events.clone();
    let tempo = self.settings.tempo();
    let thread_shared = shared.clone();
    let task = DecodeTask {
      source,
      start,
      rate,
      tempo,
      events,
      shared: thread_shared,
      opened: Cell::new(false),
      measure: level.measure.clone(),
    };
    let spawned = thread::Builder::new()
      .name(DECODE_THREAD.into())
      .spawn(move || task.run_guarded(producer, &command_rx));
    if let Err(err) = spawned {
      if waiting {
        tracing::warn!(error = %err, "no thread for the next track");
        shared.mark_failed();
      } else {
        self.emit(Event::Error(AudioError::Decode(err.to_string())));
      }
    }
    (
      voice,
      ActiveVoice {
        shared,
        commands,
        seek_pending: None,
      },
    )
  }

  fn set_voice(&mut self, voice: Option<ActiveVoice>) {
    if let Some(old) = std::mem::replace(&mut self.voice, voice) {
      old.shared.mark_replaced();
    }
  }

  fn start_voice(&mut self, start: Duration, autoplay: bool) {
    let (Some(source), Some(output)) = (self.source.clone(), &self.output) else {
      return;
    };
    let rate = output.sample_rate;
    let (voice, active) = self.spawn_voice(source, start, rate, &self.level, false);
    // The mixer drops the waiting voice with the one it replaces.
    self.abandon_next();
    self.set_voice(Some(active));
    self.ended = false;
    self.buffering = false;
    self.position = start;
    self.playing = autoplay;
    self.last_emit = None;
    self.resume_stream();
    self.send_mixer(if autoplay {
      MixerCommand::Resume
    } else {
      MixerCommand::Pause
    });
    self.send_mixer(MixerCommand::SetVoice(voice));
    self.pause_at = None;
    self.suspend_at = (!autoplay).then(|| Instant::now() + SUSPEND_DELAY);
  }

  fn resume_stream(&mut self) {
    if let Some(output) = &mut self.output
      && output.suspended
    {
      output.stream.resume();
      output.suspended = false;
    }
  }

  fn set_track_gain(&mut self, db: f32) {
    self.level.gain_db = db;
    if let Some(voice) = &self.voice {
      voice.shared.set_gain_db(db);
    }
  }

  fn load(&mut self, source: Source, start: Duration, autoplay: bool, level: TrackLevel) {
    self.try_afresh();
    self.resume_playing = false;
    self.source = Some(source);
    self.level = level;
    self.position = start;
    self.playing = autoplay;
    self.abandon_next();
    self.set_voice(None);
    if self.ensure_output() {
      self.start_voice(start, autoplay);
    }
  }

  /// New open attempt: on success, resumes where playback had stopped.
  fn retry_output(&mut self) {
    if !self.ensure_output() {
      return;
    }
    let resume = std::mem::take(&mut self.resume_playing);
    if let Some(output) = &self.output {
      let name = output.stream.name();
      self.emit(Event::DeviceChanged(name));
    }
    if self.source.is_some() {
      self.start_voice(self.position, resume);
    }
  }

  fn play(&mut self) {
    self.try_afresh();
    if self.output.is_none() {
      self.playing = true;
      if !self.ensure_output() {
        return;
      }
      self.resume_playing = false;
      self.start_voice(self.position, true);
      return;
    }
    if self.voice.is_none() {
      self.start_voice(self.position, true);
      return;
    }
    self.pause_at = None;
    self.suspend_at = None;
    self.resume_stream();
    self.send_mixer(MixerCommand::Resume);
    if let Some(voice) = &self.voice {
      // The decoding thread may be parked on a full ring. A closed channel only means it ended.
      let _ = voice.commands.send(DecodeCommand::Wake);
    }
    self.playing = true;
  }

  fn pause(&mut self) {
    self.resume_playing = false;
    if !self.playing {
      return;
    }
    self.playing = false;
    self.send_mixer(MixerCommand::BeginPauseFade);
    self.pause_at = Some(Instant::now() + PAUSE_FADE);
  }

  fn stop(&mut self) {
    self.playing = false;
    self.resume_playing = false;
    self.retry_at = None;
    self.reopen_at = None;
    self.source = None;
    self.abandon_next();
    self.set_voice(None);
    self.position = Duration::ZERO;
    self.pause_at = None;
    self.send_mixer(MixerCommand::ClearVoice);
    self.send_mixer(MixerCommand::FlushEffects);
    self.suspend_at = Some(Instant::now() + SUSPEND_DELAY);
  }

  fn seek(&mut self, to: Duration) {
    self.position = to;
    self.ended = false;
    self.resume_stream();
    if !self.playing {
      self.suspend_at = Some(Instant::now() + SUSPEND_DELAY);
    }
    if let Some(voice) = &mut self.voice {
      let generation = voice.shared.request_seek();
      voice.seek_pending = Some(generation);
      if voice
        .commands
        .send(DecodeCommand::Seek { to, generation })
        .is_err()
      {
        tracing::warn!("decoding thread stopped, seek ignored");
      }
    }
  }

  fn apply_settings(&mut self, settings: AudioSettings) {
    self.settings = settings;
    self.send_mixer(MixerCommand::Settings(settings));
    let next = self.next.as_ref().map(|next| &next.active);
    for voice in self.voice.iter().chain(next) {
      if voice
        .commands
        .send(DecodeCommand::Tempo(settings.tempo()))
        .is_err()
      {
        tracing::warn!("decoding thread stopped, speed ignored");
      }
    }
  }

  fn crossfade(&mut self, next: Source, seconds: f32, level: TrackLevel) {
    self.try_afresh();
    self.source = Some(next.clone());
    self.level = level;
    self.abandon_next();
    if !self.ensure_output() {
      return;
    }
    let Some(rate) = self.output.as_ref().map(|output| output.sample_rate) else {
      return;
    };
    self.resume_stream();
    let (voice, active) = self.spawn_voice(next, Duration::ZERO, rate, &self.level, false);
    // The old decoding thread continues for the tail: it stops when its voice is freed.
    self.set_voice(Some(active));
    self.position = Duration::ZERO;
    self.ended = false;
    self.buffering = false;
    self.playing = true;
    self.last_emit = None;
    self.pause_at = None;
    self.suspend_at = None;
    self.send_mixer(MixerCommand::Resume);
    self.send_mixer(MixerCommand::Crossfade {
      next: voice,
      seconds,
    });
  }

  fn prepare_next(&mut self, id: u64, source: Source, start: Duration, level: TrackLevel) {
    // The one that has just taken over was prepared from a queue that has since moved.
    if !self.drop_next() || self.voice.is_none() || self.ended {
      return;
    }
    let Some(rate) = self.output.as_ref().map(|output| output.sample_rate) else {
      return;
    };
    let (voice, active) = self.spawn_voice(source.clone(), start, rate, &level, true);
    self.next = Some(NextVoice {
      id,
      source,
      start,
      level,
      active,
    });
    self.send_mixer(MixerCommand::Queue(voice));
  }

  /// Forgets the waiting voice whatever its turn: for the callers that replace or remove the voices of the mixer.
  fn abandon_next(&mut self) {
    if let Some(next) = self.next.take() {
      next.active.shared.drop_turn();
      next.active.shared.mark_replaced();
    }
  }

  /// Takes the waiting voice out. False if it has taken over first: it is then the current one.
  fn drop_next(&mut self) -> bool {
    let Some(next) = &self.next else {
      return true;
    };
    if !next.active.shared.drop_turn() {
      return false;
    }
    self.abandon_next();
    self.send_mixer(MixerCommand::DropQueued);
    true
  }

  /// True if the waiting voice has just been found playing: it is now the current one.
  fn observe_next(&mut self) -> bool {
    let Some(next) = &self.next else {
      return false;
    };
    if !next.active.shared.has_started() {
      if next.active.shared.has_failed() && self.drop_next() {
        tracing::warn!("next track unreadable, left for the end of the current one");
      }
      return false;
    }
    let Some(next) = self.next.take() else {
      return false;
    };
    let shared = next.active.shared.clone();
    // It parked on a full buffer while waiting. A closed channel only means it ended.
    let _ = next.active.commands.send(DecodeCommand::Wake);
    self.set_voice(Some(next.active));
    self.source = Some(next.source);
    self.level = next.level;
    self.position = next.start;
    self.ended = false;
    self.last_emit = None;
    // Locked until the last one is sent: what the decoding thread says from now on comes after.
    let mut held = shared.held();
    self.emit(Event::Advanced { id: next.id });
    for event in held.take().into_iter().flatten() {
      self.emit(event);
    }
    true
  }

  fn tick(&mut self) {
    let now = Instant::now();
    self.settle();
    if self.retry_at.is_some_and(|at| now >= at) {
      self.retry_output();
    }
    if self.reopen_at.is_some_and(|at| now >= at) {
      self.reopen_output();
    }
    // A suspended output is not probed: the first tick after the resume probes at once.
    if now >= self.next_device_poll
      && let Some(output) = &self.output
      && !output.suspended
    {
      self.next_device_poll = now + DEVICE_POLL;
      if output.stream.device_changed() {
        self.reopen_output();
      }
    }
    if let Some(output) = &mut self.output {
      while output.trash.pop().is_ok() {}
    }
    if self.pause_at.is_some_and(|at| now >= at) {
      self.pause_at = None;
      self.send_mixer(MixerCommand::Pause);
      self.suspend_at = Some(now + SUSPEND_DELAY);
    }
    if self.suspend_at.is_some_and(|at| now >= at) {
      self.suspend_at = None;
      if let Some(output) = &mut self.output
        && !output.suspended
      {
        output.stream.suspend();
        output.suspended = true;
      }
    }
    self.observe_next();
    self.observe_voice(now);
    // Taken even when restored meanwhile, so that it cannot warn later.
    if self.controls.take_vocals_mono() && self.vocals {
      self.emit(Event::VocalsMono);
    }
  }

  fn observe_voice(&mut self, now: Instant) {
    let Some(voice) = &mut self.voice else {
      return;
    };
    if voice.shared.has_failed() {
      self.abandon_next();
      self.set_voice(None);
      self.playing = false;
      self.send_mixer(MixerCommand::ClearVoice);
      return;
    }
    if let Some(generation) = voice.seek_pending {
      if voice.shared.seek_acknowledged(generation) {
        voice.seek_pending = None;
      } else {
        return;
      }
    }
    let position = voice.shared.position();
    let (drained, starved) = (voice.shared.is_drained(), voice.shared.is_starved());
    if let Some(position) = position {
      self.position = position;
    }
    if drained && !self.ended {
      // A waiting voice that missed the end is dropped, unless it has taken over meanwhile.
      if !self.drop_next() {
        self.observe_next();
        return;
      }
      self.ended = true;
      self.playing = false;
      self.suspend_at = Some(now + SUSPEND_DELAY);
      self.emit(Event::Ended);
      return;
    }
    if !self.playing {
      return;
    }
    if starved != self.buffering {
      self.buffering = starved;
      self.emit(Event::Buffering(starved));
    }
    if position.is_some() && self.last_emit.is_none_or(|at| now - at >= POSITION_PERIOD) {
      self.last_emit = Some(now);
      self.emit(Event::Position(self.position));
    }
  }
}

/// Decoding thread: source → decoder → speed and resampling → callback buffer.
struct DecodeTask {
  source: Source,
  start: Duration,
  rate: u32,
  tempo: TempoParams,
  events: Sender<Event>,
  shared: Arc<VoiceShared>,
  opened: Cell<bool>,
  /// Key under which to report the loudness of the track, if it is to be measured.
  measure: Option<Arc<str>>,
}

impl DecodeTask {
  /// Nothing from a replaced voice: it would be taken for the current track's. A waiting voice keeps its events.
  fn emit(&self, event: Event) {
    if self.shared.is_replaced() {
      return;
    }
    match self.shared.held().as_mut() {
      Some(held) => held.push(event),
      None => {
        let _ = self.events.send(event);
      }
    }
  }

  /// Sent even by a replaced voice: the key says which track it is about.
  fn report(&self, meter: &Meter) {
    if let Some(key) = &self.measure
      && let Some(lkfs) = meter.integrated()
    {
      let _ = self.events.send(Event::Loudness {
        key: key.clone(),
        lkfs,
      });
    }
  }

  fn fail(&self, err: AudioError) {
    self.shared.mark_failed();
    self.emit(Event::Error(err));
  }

  /// A file that makes a decoder panic is reported like an unreadable one, instead of staying silent.
  fn run_guarded(self, mut producer: Producer<f32>, commands: &Receiver<DecodeCommand>) {
    let run = AssertUnwindSafe(|| self.run(&mut producer, commands));
    if catch_unwind(run).is_ok() || producer.is_abandoned() {
      return;
    }
    let err = AudioError::Decode("the decoder crashed on this file".into());
    if self.opened.get() && !self.shared.seek_is_waiting() {
      // Like a read error: what is decoded is played, then the track ends.
      self.emit(Event::Error(err));
      self.shared.mark_finished();
    } else {
      self.fail(err);
    }
  }

  fn run(&self, producer: &mut Producer<f32>, commands: &Receiver<DecodeCommand>) {
    let mut decoder = match Decoder::open(&self.source) {
      Ok(decoder) => decoder,
      Err(err) => return self.fail(err),
    };
    self.opened.set(true);
    self.emit(Event::Loaded {
      duration: decoder.duration(),
      sample_rate: decoder.sample_rate(),
    });
    let mut stage = match TempoStage::new(decoder.sample_rate(), self.rate) {
      Ok(stage) => stage,
      Err(err) => return self.fail(err),
    };
    if let Err(err) = stage.set_params(self.tempo) {
      return self.fail(err);
    }
    if !self.start.is_zero()
      && let Err(err) = decoder.seek(self.start)
    {
      self.emit(Event::Error(err));
    }
    let mut speed = self.tempo.speed_factor();
    // Only a whole track has a loudness, its trimmed ends aside: not one started or moved somewhere else.
    let whole = self.start.is_zero()
      || decoder
        .duration()
        .is_some_and(|duration| self.start <= duration.mul_f64(1.0 - MEASURED_SHARE));
    let mut meter = (self.measure.is_some() && whole).then(|| Meter::new(decoder.sample_rate()));
    let mut measured = 0u64;
    let exact = decoder.trims_encoder_silence();
    let rate = decoder.sample_rate();
    // Asked before anything is written: a voice with nothing to play cannot have been started yet.
    let mut edges = Edges::new(rate, !exact && self.shared.is_waiting(), !exact);
    let (mut block, mut pending) = (Vec::new(), Vec::new());
    let (mut offset, mut written, mut eof) = (0usize, 0u64, false);
    // Command received while waiting, handled first on the next turn.
    let mut carried = None;
    // Frames consumed when the previous full-ring wait began.
    let mut full_at = None;
    while !producer.is_abandoned() {
      for command in carried.take().into_iter().chain(commands.try_iter()) {
        full_at = None;
        match command {
          DecodeCommand::Wake => {}
          DecodeCommand::Tempo(params) => {
            speed = params.speed_factor();
            if let Err(err) = stage.set_params(params) {
              self.emit(Event::Error(err));
            }
          }
          DecodeCommand::Seek { to, generation } => {
            meter = None;
            if let Err(err) = decoder.seek(to) {
              self.emit(Event::Error(err));
            }
            stage.reset();
            edges.reset();
            pending.clear();
            offset = 0;
            eof = false;
            self.wait_for_flush(generation, producer);
            written = self.shared.consumed_frames();
          }
        }
      }
      if offset < pending.len() {
        let pushed = push_samples(producer, &pending[offset..]);
        offset += pushed;
        written += (pushed / 2) as u64;
        if pushed == 0 {
          let consumed = self.shared.consumed_frames();
          let wait = if full_at == Some(consumed) {
            PARK_WAIT
          } else {
            RING_FULL_WAIT
          };
          full_at = Some(consumed);
          carried = wait_command(commands, wait);
        } else {
          full_at = None;
        }
      } else if eof {
        self.shared.mark_finished();
        carried = wait_command(commands, EOF_WAIT);
      } else {
        pending.clear();
        offset = 0;
        block.clear();
        let result = match decoder.next_block(&mut block) {
          Ok(Some(position)) => {
            if let Some(meter) = &mut meter {
              meter.push(&block);
              measured += (block.len() / 2) as u64;
            }
            let (cut, before) = edges.pass(&mut block);
            if block.is_empty() {
              Ok(())
            } else {
              // The position of the first sample written, not of the one decoded.
              let time = |frames: usize| Duration::from_secs_f64(frames as f64 / f64::from(rate));
              let first = (position + time(cut)).saturating_sub(time(before));
              self.shared.record_segment(written, first, speed);
              stage.process(&block, &mut pending)
            }
          }
          Ok(None) => {
            eof = true;
            if let Some(meter) = meter.take() {
              self.report(&meter);
            }
            stage.finish(&mut pending)
          }
          Err(err) => {
            eof = true;
            meter = None;
            // An abandoned voice (track changed while its source was reconnecting) reports nothing:
            // the error would be taken for the current track's.
            if !producer.is_abandoned() {
              self.emit(Event::Error(err));
            }
            stage.finish(&mut pending)
          }
        };
        if let Err(err) = result {
          self.emit(Event::Error(err));
        }
      }
    }
    // Abandoned before its end, as a crossfade or a skip near the end does.
    if let Some(meter) = meter
      && decoder.duration().is_some_and(|duration| {
        let frames = duration.as_secs_f64() * f64::from(decoder.sample_rate());
        measured as f64 >= frames * MEASURED_SHARE
      })
    {
      self.report(&meter);
    }
  }

  fn wait_for_flush(&self, generation: u32, producer: &Producer<f32>) {
    self.wait_for_flush_within(generation, producer, SEEK_ACK_TIMEOUT);
  }

  fn wait_for_flush_within(&self, generation: u32, producer: &Producer<f32>, timeout: Duration) {
    self.shared.mark_seek_decoded(generation);
    let deadline = Instant::now() + timeout;
    while !self.shared.seek_acknowledged(generation)
      && self.shared.seek_request_now() == generation
      && !producer.is_abandoned()
      && Instant::now() < deadline
    {
      thread::sleep(SEEK_ACK_POLL);
    }
  }
}

/// Earliest deadline of the control loop. A deadline already passed gives `now + TICK`, never an
/// immediate wake-up: the tick that just ran did not consume it.
fn control_wait(now: Instant, active: bool, deadlines: [Option<Instant>; 4]) -> Option<Instant> {
  let next = if active {
    Some(now + TICK)
  } else {
    deadlines.into_iter().flatten().min()
  };
  next.map(|at| if at <= now { now + TICK } else { at })
}

/// Waits up to `d` for a command, which is returned to the caller. A closed channel (voice whose
/// `ActiveVoice` was replaced, crossfade tail) cannot receive `Wake`: it sleeps out the rest of
/// `d`, capped at `RING_FULL_WAIT` so a paused-then-resumed tail never parks past its ring margin.
fn wait_command(rx: &Receiver<DecodeCommand>, d: Duration) -> Option<DecodeCommand> {
  let deadline = Instant::now() + d.min(RING_FULL_WAIT);
  match rx.recv_timeout(d) {
    Ok(command) => Some(command),
    Err(RecvTimeoutError::Timeout) => None,
    Err(RecvTimeoutError::Disconnected) => {
      thread::sleep(deadline.saturating_duration_since(Instant::now()));
      None
    }
  }
}

/// Writes whole frames into the buffer, returns the number of samples written.
fn push_samples(producer: &mut Producer<f32>, samples: &[f32]) -> usize {
  let count = producer.slots().min(samples.len()) & !1;
  if count == 0 {
    return 0;
  }
  match producer.write_chunk_uninit(count) {
    Ok(chunk) => chunk.fill_from_iter(samples[..count].iter().copied()),
    Err(_) => 0,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::decode::test_support::{data_bytes, ramp_wav};
  use crate::mixer::Mixer;
  use crate::output::OutputNotifier;
  use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
  use std::sync::{Arc, Mutex, PoisonError};
  use std::thread;
  use std::time::Instant;

  const RATE: u32 = 48_000;
  const TIMEOUT: Duration = Duration::from_secs(5);

  /// Simulated output: calls the mixer from a thread, at real speed multiplied by `speed`.
  #[derive(Clone)]
  struct FakeOutput {
    state: Arc<FakeState>,
  }

  struct FakeState {
    available: AtomicBool,
    speed: Mutex<u32>,
    opens: AtomicU64,
    frames: AtomicU64,
    /// Samples of the voices rendered, their silences aside.
    heard: AtomicU64,
    /// Value of `heard` at which the output stands still.
    hold_at: AtomicU64,
    peak_bits: AtomicU64,
    captured: Mutex<Vec<f32>>,
    default_changed: AtomicBool,
    /// The backend panics on opening, taking the control thread down.
    panic_on_open: AtomicBool,
    /// Every stream is lost as soon as it opens.
    lose_on_open: AtomicBool,
    /// So are this many streams, the first ones.
    lost_first: AtomicU64,
    device_polls: AtomicU64,
    notifier: Mutex<Option<OutputNotifier>>,
  }

  impl FakeOutput {
    fn new(speed: u32) -> Self {
      Self {
        state: Arc::new(FakeState {
          available: AtomicBool::new(true),
          speed: Mutex::new(speed),
          opens: AtomicU64::new(0),
          frames: AtomicU64::new(0),
          heard: AtomicU64::new(0),
          hold_at: AtomicU64::new(u64::MAX),
          peak_bits: AtomicU64::new(0),
          captured: Mutex::new(Vec::new()),
          default_changed: AtomicBool::new(false),
          panic_on_open: AtomicBool::new(false),
          lose_on_open: AtomicBool::new(false),
          lost_first: AtomicU64::new(0),
          device_polls: AtomicU64::new(0),
          notifier: Mutex::new(None),
        }),
      }
    }

    fn peak(&self) -> f64 {
      f64::from_bits(self.state.peak_bits.load(Ordering::Relaxed))
    }

    fn reset_peak(&self) {
      self.state.peak_bits.store(0, Ordering::Relaxed);
    }

    fn heard(&self) -> u64 {
      self.state.heard.load(Ordering::Relaxed)
    }

    /// Stands still once `seconds` have been heard, however slow the machine: the test acts, then calls `release`.
    fn hold_at(&self, seconds: f64) {
      let samples = (seconds * f64::from(RATE)) as u64;
      self.state.hold_at.store(samples, Ordering::Relaxed);
    }

    fn wait_held(&self) {
      wait_until_within("output held", HANG_GUARD, || {
        self.heard() >= self.state.hold_at.load(Ordering::Relaxed)
      });
    }

    fn release(&self) {
      self.state.hold_at.store(u64::MAX, Ordering::Relaxed);
    }

    fn unplug(&self) {
      let notifier = self.state.notifier.lock().expect("lock").take();
      if let Some(notifier) = notifier {
        notifier(OutputNotice::Lost("device unplugged".to_string()));
      }
    }

    fn reroute(&self) {
      if let Some(notifier) = self.state.notifier.lock().expect("lock").as_ref() {
        notifier(OutputNotice::Rerouted);
      }
    }
  }

  struct FakeStream {
    stop: Arc<AtomicBool>,
    suspended: Arc<AtomicBool>,
    state: Arc<FakeState>,
    thread: Option<thread::JoinHandle<()>>,
  }

  impl OutputStream for FakeStream {
    fn sample_rate(&self) -> u32 {
      RATE
    }

    fn name(&self) -> String {
      "simulated".to_string()
    }

    fn device_changed(&self) -> bool {
      self.state.device_polls.fetch_add(1, Ordering::Relaxed);
      self.state.default_changed.swap(false, Ordering::AcqRel)
    }

    fn suspend(&self) {
      self.suspended.store(true, Ordering::Release);
    }

    fn resume(&self) {
      self.suspended.store(false, Ordering::Release);
    }
  }

  impl Drop for FakeStream {
    fn drop(&mut self) {
      self.stop.store(true, Ordering::Release);
      if let Some(thread) = self.thread.take() {
        let _ = thread.join();
      }
    }
  }

  impl OutputBackend for FakeOutput {
    fn open(
      &mut self,
      _device: Option<&str>,
      build: &mut dyn FnMut(u32) -> Mixer,
      notifier: OutputNotifier,
    ) -> Result<Box<dyn OutputStream>, AudioError> {
      if !self.state.available.load(Ordering::Acquire) {
        return Err(AudioError::NoDevice);
      }
      assert!(
        !self.state.panic_on_open.load(Ordering::Acquire),
        "simulated backend panic"
      );
      let earlier = self.state.opens.fetch_add(1, Ordering::Relaxed);
      if self.state.lose_on_open.load(Ordering::Acquire)
        || earlier < self.state.lost_first.load(Ordering::Acquire)
      {
        notifier(OutputNotice::Lost("renderer crashed".to_string()));
      }
      *self
        .state
        .notifier
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(notifier);
      let mut mixer = build(RATE);
      let stop = Arc::new(AtomicBool::new(false));
      let suspended = Arc::new(AtomicBool::new(false));
      let state = self.state.clone();
      let stream_state = self.state.clone();
      let (thread_stop, thread_suspended) = (stop.clone(), suspended.clone());
      let thread = thread::spawn(move || {
        let (mut left, mut right) = (vec![0.0; 480], vec![0.0; 480]);
        while !thread_stop.load(Ordering::Acquire) {
          let held = state.heard.load(Ordering::Relaxed) >= state.hold_at.load(Ordering::Relaxed);
          if !held && !thread_suspended.load(Ordering::Acquire) {
            mixer.render(&mut left, &mut right);
            state.frames.fetch_add(480, Ordering::Relaxed);
            let heard = left.iter().filter(|value| **value != 0.0).count();
            state.heard.fetch_add(heard as u64, Ordering::Relaxed);
            state
              .captured
              .lock()
              .unwrap_or_else(PoisonError::into_inner)
              .extend_from_slice(&left);
            let peak = left.iter().fold(0f32, |m, v| m.max(v.abs()));
            let previous = f64::from_bits(state.peak_bits.load(Ordering::Relaxed));
            if f64::from(peak) > previous {
              state
                .peak_bits
                .store(f64::from(peak).to_bits(), Ordering::Relaxed);
            }
          }
          let speed = *state.speed.lock().unwrap_or_else(PoisonError::into_inner);
          thread::sleep(Duration::from_micros(10_000 / u64::from(speed.max(1))));
        }
      });
      Ok(Box::new(FakeStream {
        stop,
        suspended,
        state: stream_state,
        thread: Some(thread),
      }))
    }
  }

  fn tone(seconds: u32) -> Source {
    Source::from(ramp_wav(RATE, 2, RATE * seconds))
  }

  fn engine(output: &FakeOutput) -> (Engine, Receiver<Event>) {
    Engine::with_backend(EngineConfig::default(), Box::new(output.clone())).expect("engine")
  }

  fn controller(output: &FakeOutput) -> Controller {
    let (control, _control_rx) = mpsc::channel();
    let (events, _event_rx) = mpsc::channel();
    let analyser_ring = Arc::new(SampleRing::new(RING_CAPACITY));
    Controller {
      backend: Box::new(output.clone()),
      device: None,
      control,
      events,
      controls: Arc::new(MixerControls::new(DEFAULT_VOLUME, false)),
      analyser_ring,
      settings: AudioSettings::default(),
      hq: (false, HqSettings::default()),
      vocals: false,
      vocal_cut: CUT_DEFAULT,
      output: None,
      source: None,
      level: TrackLevel::default(),
      voice: None,
      next: None,
      playing: false,
      position: Duration::ZERO,
      last_emit: None,
      ended: false,
      buffering: false,
      pause_at: None,
      suspend_at: None,
      retry_at: None,
      reopen_at: None,
      opened_at: None,
      short_losses: 0,
      gave_up: false,
      next_device_poll: Instant::now() + DEVICE_POLL,
      resume_playing: false,
    }
  }

  #[test]
  fn control_wait_sleeps_without_deadline() {
    let now = Instant::now();
    assert_eq!(control_wait(now, false, [None; 4]), None);
  }

  #[test]
  fn control_wait_ticks_while_playing() {
    let now = Instant::now();
    let far = Some(now + Duration::from_secs(5));
    assert_eq!(control_wait(now, true, [far; 4]), Some(now + TICK));
  }

  #[test]
  fn control_wait_takes_the_earliest_deadline() {
    let now = Instant::now();
    let poll = Some(now + Duration::from_millis(500));
    let suspend = Some(now + Duration::from_secs(5));
    assert_eq!(control_wait(now, false, [None, None, suspend, poll]), poll);
    assert_eq!(
      control_wait(now, false, [None, None, suspend, None]),
      suspend
    );
  }

  #[test]
  fn control_wait_never_returns_a_passed_deadline() {
    let now = Instant::now();
    let past = Some(now - Duration::from_millis(10));
    assert_eq!(
      control_wait(now, false, [past, None, None, None]),
      Some(now + TICK)
    );
    assert_eq!(
      control_wait(now, false, [None, None, None, Some(now)]),
      Some(now + TICK)
    );
  }

  #[test]
  fn suspended_output_is_not_probed_until_play() {
    let output = FakeOutput::new(10);
    let mut controller = controller(&output);
    controller.handle(Control::Load {
      source: tone(1),
      start: Duration::ZERO,
      autoplay: false,
      level: TrackLevel::default(),
    });
    controller.output.as_mut().expect("output").suspended = true;
    controller.next_device_poll = Instant::now() - Duration::from_millis(1);
    controller.tick();
    assert_eq!(output.state.device_polls.load(Ordering::Relaxed), 0);
    // The suspend deadline has fired in a real run: only the suspended state is under test.
    controller.suspend_at = None;
    assert_eq!(controller.control_wait(Instant::now()), None);
    controller.handle(Control::Play);
    controller.tick();
    assert_eq!(output.state.device_polls.load(Ordering::Relaxed), 1);
  }

  #[test]
  fn wait_command_waits_on_a_closed_channel() {
    let (tx, rx) = mpsc::channel::<DecodeCommand>();
    drop(tx);
    let wait = Duration::from_millis(20);
    let start = Instant::now();
    assert!(wait_command(&rx, wait).is_none());
    assert!(start.elapsed() >= wait);
  }

  #[test]
  fn wait_command_never_parks_a_closed_channel_past_the_ring_margin() {
    let (tx, rx) = mpsc::channel::<DecodeCommand>();
    drop(tx);
    let start = Instant::now();
    assert!(wait_command(&rx, PARK_WAIT).is_none());
    assert!(start.elapsed() >= RING_FULL_WAIT);
    assert!(start.elapsed() < PARK_WAIT);
  }

  #[test]
  fn wait_command_returns_a_command_at_once() {
    let (tx, rx) = mpsc::channel();
    tx.send(DecodeCommand::Wake).expect("send");
    let start = Instant::now();
    assert!(matches!(
      wait_command(&rx, Duration::from_secs(5)),
      Some(DecodeCommand::Wake)
    ));
    assert!(start.elapsed() < Duration::from_secs(1));
  }

  /// Guard against a hung test (dead simulated output thread): never reached when the machine
  /// is merely slow.
  const HANG_GUARD: Duration = Duration::from_secs(60);

  /// Like `wait_for`, but the limit is a budget of audio time rendered by the simulated output, not
  /// a clock duration: each rendered block costs one wake-up of the output thread, which under load takes
  /// tens of milliseconds. An event that does not arrive despite `budget` of its rendering is
  /// a real engine defect; `HANG_GUARD` only bounds the duration of a hung test.
  fn wait_for_rendered(
    events: &Receiver<Event>,
    output: &FakeOutput,
    budget: Duration,
    what: &str,
    test: impl Fn(&Event) -> bool,
  ) -> Event {
    let start = output.state.frames.load(Ordering::Relaxed);
    let budget_frames = (budget.as_secs_f64() * f64::from(RATE)) as u64;
    let guard = Instant::now() + HANG_GUARD;
    loop {
      match events.recv_timeout(Duration::from_millis(10)) {
        Ok(event) if test(&event) => return event,
        Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        Err(RecvTimeoutError::Disconnected) => panic!("engine stopped before: {what}"),
      }
      let rendered = output.state.frames.load(Ordering::Relaxed) - start;
      assert!(
        rendered < budget_frames,
        "expected event not received after {budget:?} of its rendering: {what}"
      );
      assert!(Instant::now() < guard, "hung test: {what}");
    }
  }

  fn wait_for(events: &Receiver<Event>, what: &str, test: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + TIMEOUT;
    loop {
      let remaining = deadline.saturating_duration_since(Instant::now());
      match events.recv_timeout(remaining) {
        Ok(event) if test(&event) => return event,
        Ok(_) => {}
        Err(_) => panic!("expected event not received: {what}"),
      }
    }
  }

  #[test]
  fn load_reports_properties_positions_and_the_end() {
    let output = FakeOutput::new(10);
    let (engine, events) = engine(&output);
    engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
    let loaded = wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    assert_eq!(
      loaded,
      Event::Loaded {
        duration: Some(Duration::from_secs(1)),
        sample_rate: RATE
      }
    );
    let budget = Duration::from_secs(10);
    let position = |e: &Event| matches!(e, Event::Position(_));
    wait_for_rendered(&events, &output, budget, "Position", position);
    wait_for_rendered(&events, &output, budget, "Ended", |e| {
      matches!(e, Event::Ended)
    });
  }

  #[test]
  fn start_offset_is_honoured() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(4), Duration::from_secs(2), true, TrackLevel::default());
    let position = wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    let Event::Position(at) = position else {
      unreachable!()
    };
    assert!(
      at >= Duration::from_secs(2) && at < Duration::from_secs(3),
      "{at:?}"
    );
  }

  #[test]
  fn positions_are_emitted_at_most_four_times_per_second() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(10), Duration::ZERO, true, TrackLevel::default());
    let budget = Duration::from_secs(10);
    wait_for_rendered(&events, &output, budget, "Position", |e| {
      matches!(e, Event::Position(_))
    });
    // Window of 1.5 s of rendered sound, not clock: the simulated output never renders faster than
    // real time, so the window lasts at least 1.5 s, more under load. The cadence is
    // limited by the clock (`POSITION_PERIOD`): it is compared with the measured real duration.
    let window = Instant::now();
    let rendered_at_start = output.state.frames.load(Ordering::Relaxed);
    let window_frames = (1.5 * f64::from(RATE)) as u64;
    let mut count = 0u32;
    while output.state.frames.load(Ordering::Relaxed) - rendered_at_start < window_frames {
      if let Ok(Event::Position(_)) = events.recv_timeout(Duration::from_millis(10)) {
        count += 1;
      }
      assert!(window.elapsed() < HANG_GUARD, "hung test: positions");
    }
    let elapsed = window.elapsed();
    // At most one event per period, plus one of margin (the first was emitted before the window).
    let at_most = (elapsed.as_secs_f64() / POSITION_PERIOD.as_secs_f64()) as u32 + 1;
    assert!(
      (2..=at_most).contains(&count),
      "{count} positions in {elapsed:?} (2 to {at_most} expected)"
    );
  }

  #[test]
  fn seek_moves_the_position() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(10), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    engine.seek(Duration::from_secs(7));
    wait_for(
      &events,
      "Position after seek",
      |e| matches!(e, Event::Position(at) if *at >= Duration::from_secs(7)),
    );
  }

  #[test]
  fn segmented_source_reports_the_sum_of_durations_and_seeks() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    let (source, _) = crate::decode::test_support::hls_fixture();
    engine.load(source, Duration::ZERO, true, TrackLevel::default());
    let loaded = wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    let Event::Loaded { duration, .. } = loaded else {
      unreachable!()
    };
    let secs = duration.expect("duration").as_secs_f64();
    assert!((secs - 3.041_814).abs() < 1e-6, "{secs} s");
    engine.seek(Duration::from_millis(2500));
    wait_for(
      &events,
      "Position after seek",
      |e| matches!(e, Event::Position(at) if *at >= Duration::from_millis(2500)),
    );
  }

  #[test]
  fn superseded_seek_does_not_wait_for_the_previous_flush_timeout() {
    let (producer, _voice, shared) = voice_channel(1024, RATE);
    let (events, _rx) = mpsc::channel();
    let task = DecodeTask {
      source: tone(2),
      start: Duration::ZERO,
      rate: RATE,
      tempo: TempoParams::default(),
      events,
      shared: shared.clone(),
      opened: Cell::new(false),
      measure: None,
    };
    let g1 = shared.request_seek();
    // Delay much longer than `TIMEOUT`: only a more recent seek can free the thread.
    let waiter = thread::spawn(move || {
      task.wait_for_flush_within(g1, &producer, Duration::from_secs(60));
      producer
    });
    thread::sleep(Duration::from_millis(5));
    let _g2 = shared.request_seek();
    wait_until("thread freed by the second seek", || waiter.is_finished());
    let _producer = waiter.join().expect("decoding thread");
  }

  #[test]
  fn pause_stops_the_positions_and_play_resumes_them() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(10), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    engine.pause();
    thread::sleep(Duration::from_millis(300));
    while events.try_recv().is_ok() {}
    assert!(
      events.recv_timeout(Duration::from_millis(400)).is_err(),
      "no event while paused"
    );
    output.reset_peak();
    thread::sleep(Duration::from_millis(50));
    assert_eq!(output.peak(), 0.0, "silence while paused");
    engine.play();
    wait_for(&events, "Position after resume", |e| {
      matches!(e, Event::Position(_))
    });
  }

  #[test]
  fn resume_after_a_parked_pause_does_not_starve() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(10), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    engine.pause();
    // Long enough for the decoder to see a frozen ring and park (`PARK_WAIT`).
    thread::sleep(PARK_WAIT + Duration::from_millis(500));
    while events.try_recv().is_ok() {}
    engine.play();
    let until = Instant::now() + PARK_WAIT;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
      if let Ok(event) = events.recv_timeout(left) {
        assert!(
          !matches!(event, Event::Buffering(true)),
          "parked decoder must be woken on resume"
        );
      }
    }
  }

  #[test]
  fn load_without_autoplay_stays_silent_until_play() {
    let output = FakeOutput::new(5);
    let (engine, events) = engine(&output);
    engine.load(tone(2), Duration::ZERO, false, TrackLevel::default());
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    thread::sleep(Duration::from_millis(200));
    assert_eq!(output.peak(), 0.0);
    engine.play();
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
  }

  #[test]
  fn unreadable_source_reports_an_error() {
    let output = FakeOutput::new(5);
    let (engine, events) = engine(&output);
    engine.load(
      Source::from(vec![0u8; 512]),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Error", |e| {
      matches!(e, Event::Error(AudioError::Decode(_)))
    });
    let after = events.recv_timeout(Duration::from_millis(400));
    assert!(
      after.is_err(),
      "nothing after the error, above all not Ended: {after:?}"
    );
    engine.play();
    assert!(
      events.recv_timeout(Duration::from_millis(500)).is_ok(),
      "new attempt reported"
    );
  }

  /// Panics when reading past the first `good` bytes.
  struct PanickingFetcher {
    bytes: Vec<u8>,
    good: usize,
  }

  impl PanickingFetcher {
    fn source(seconds: u32, good_seconds: f64) -> Source {
      let bytes = ramp_wav(RATE, 2, RATE * seconds);
      let good = (good_seconds * f64::from(RATE) * 4.0) as usize;
      Source::Http(Arc::new(Self { bytes, good }))
    }
  }

  impl crate::source::RangeFetcher for PanickingFetcher {
    fn fetch(&self, start: u64, _: Option<u64>) -> std::io::Result<Box<dyn std::io::Read + Send>> {
      struct Bomb;
      impl std::io::Read for Bomb {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
          panic!("panic of the test");
        }
      }
      let start = start as usize;
      // The end of the file is read when opening it.
      if start > self.good {
        return Ok(Box::new(std::io::Cursor::new(self.bytes[start..].to_vec())));
      }
      let good = std::io::Cursor::new(self.bytes[start..self.good].to_vec());
      Ok(Box::new(std::io::Read::chain(good, Bomb)))
    }

    fn len(&self) -> Option<u64> {
      Some(self.bytes.len() as u64)
    }
  }

  #[test]
  fn a_panic_while_decoding_reports_an_error() {
    let output = FakeOutput::new(5);
    let (engine, events) = engine(&output);
    engine.load(
      PanickingFetcher::source(2, 0.0),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Error", |e| {
      matches!(e, Event::Error(AudioError::Decode(_)))
    });
    engine.load(tone(2), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
  }

  /// The queue goes on, as after a read error.
  #[test]
  fn a_panic_in_the_middle_of_a_track_ends_it() {
    let output = FakeOutput::new(5);
    let (engine, events) = engine(&output);
    engine.load(
      PanickingFetcher::source(4, 1.0),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Error", |e| {
      matches!(e, Event::Error(AudioError::Decode(_)))
    });
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));
  }

  /// Its error would stop the track that has just started.
  #[test]
  fn a_crossfade_tail_reports_no_error() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(
      PanickingFetcher::source(20, 1.5),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    engine.crossfade_to(tone(20), 5.0, TrackLevel::default());
    let until = Instant::now() + Duration::from_secs(3);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
      if let Ok(event) = events.recv_timeout(left) {
        assert!(!matches!(event, Event::Error(_)), "{event:?}");
      }
    }
  }

  #[test]
  fn automatic_reroute_reports_the_device_without_reopening() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.reroute();
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    assert_eq!(
      output.state.opens.load(Ordering::Relaxed),
      1,
      "the stream stays open"
    );
    wait_for(&events, "Position after switch", |e| {
      matches!(e, Event::Position(_))
    });
  }

  #[test]
  fn no_device_reports_an_error_without_panicking() {
    let output = FakeOutput::new(5);
    output.state.available.store(false, Ordering::Release);
    let (engine, events) = engine(&output);
    engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "NoDevice", |e| {
      matches!(e, Event::Error(AudioError::NoDevice))
    });
    output.state.available.store(true, Ordering::Release);
    engine.play();
    wait_for(&events, "Position after the device returns", |e| {
      matches!(e, Event::Position(_))
    });
  }

  #[test]
  fn device_loss_reopens_the_output_and_resumes_at_the_last_position() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(
      tone(20),
      Duration::from_secs(5),
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.unplug();
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    assert_eq!(output.state.opens.load(Ordering::Relaxed), 2);
    let position = wait_for(&events, "Position after resume", |e| {
      matches!(e, Event::Position(_))
    });
    let Event::Position(at) = position else {
      unreachable!()
    };
    assert!(
      at >= Duration::from_secs(5) && at < Duration::from_secs(7),
      "{at:?}"
    );
    drop(engine);
  }

  #[test]
  fn device_loss_without_replacement_reports_no_device() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.state.available.store(false, Ordering::Release);
    output.unplug();
    wait_for(&events, "NoDevice", |e| {
      matches!(e, Event::Error(AudioError::NoDevice))
    });
    drop(engine);
  }

  #[test]
  fn change_of_default_device_reopens_the_output_at_the_last_position() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(
      tone(20),
      Duration::from_secs(5),
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.state.default_changed.store(true, Ordering::Release);
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    assert_eq!(output.state.opens.load(Ordering::Relaxed), 2);
    let position = wait_for(&events, "Position after switch", |e| {
      matches!(e, Event::Position(_))
    });
    let Event::Position(at) = position else {
      unreachable!()
    };
    assert!(
      at >= Duration::from_secs(5) && at < Duration::from_secs(7),
      "{at:?}"
    );
  }

  #[test]
  fn playback_resumes_by_itself_when_a_device_comes_back() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(
      tone(20),
      Duration::from_secs(5),
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.state.available.store(false, Ordering::Release);
    output.unplug();
    wait_for(&events, "NoDevice", |e| {
      matches!(e, Event::Error(AudioError::NoDevice))
    });
    thread::sleep(Duration::from_millis(700));
    output.state.available.store(true, Ordering::Release);
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    let position = wait_for(&events, "Position after return", |e| {
      matches!(e, Event::Position(_))
    });
    let Event::Position(at) = position else {
      unreachable!()
    };
    assert!(
      at >= Duration::from_secs(5) && at < Duration::from_secs(7),
      "{at:?}"
    );
  }

  #[test]
  fn missing_device_reports_a_single_error_while_retrying() {
    let output = FakeOutput::new(1);
    output.state.available.store(false, Ordering::Release);
    let (engine, events) = engine(&output);
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "NoDevice", |e| {
      matches!(e, Event::Error(AudioError::NoDevice))
    });
    assert!(
      events.recv_timeout(Duration::from_millis(1500)).is_err(),
      "a single error during the retries"
    );
  }

  #[test]
  fn pause_during_the_absence_stays_paused_when_the_device_returns() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    output.state.available.store(false, Ordering::Release);
    output.unplug();
    wait_for(&events, "NoDevice", |e| {
      matches!(e, Event::Error(AudioError::NoDevice))
    });
    engine.pause();
    thread::sleep(Duration::from_millis(100));
    output.state.available.store(true, Ordering::Release);
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    output.reset_peak();
    assert!(
      events.recv_timeout(Duration::from_millis(500)).is_err(),
      "stays paused"
    );
    assert_eq!(output.peak(), 0.0);
  }

  /// A voice's buffer lasts 250 ms: the tail of a fade must keep being decoded. Real speed: faster, the buffer would
  /// run dry during one `RING_FULL_WAIT`.
  #[test]
  fn crossfade_tail_keeps_decoding_past_its_buffer() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.load(tone(30), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "first Loaded", |e| {
      matches!(e, Event::Loaded { .. })
    });
    let mut silent = ramp_wav(RATE, 2, RATE * 30);
    assert_eq!(&silent[36..40], b"data");
    silent[44..].fill(0);
    engine.crossfade_to(Source::from(silent), 2.0, TrackLevel::default());
    wait_for(&events, "second Loaded", |e| {
      matches!(e, Event::Loaded { .. })
    });
    output.state.captured.lock().expect("lock").clear();
    let frames = |seconds: f32| (seconds * RATE as f32) as usize;
    wait_until_within("output rendered", HANG_GUARD, || {
      output.state.captured.lock().expect("lock").len() >= frames(1.2)
    });
    let samples = output.state.captured.lock().expect("lock").clone();
    assert!(samples.len() >= frames(1.2), "output too short");
    let window = &samples[frames(0.8)..frames(1.2)];
    let peak = window.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.01, "tail silent after its buffer: peak {peak}");
  }

  #[test]
  fn crossfade_loads_the_next_title_and_reports_its_end_only() {
    let output = FakeOutput::new(10);
    let (engine, events) = engine(&output);
    engine.load(tone(30), Duration::ZERO, true, TrackLevel::default());
    let budget = Duration::from_secs(10);
    wait_for_rendered(&events, &output, budget, "first Loaded", |e| {
      matches!(e, Event::Loaded { .. })
    });
    engine.crossfade_to(tone(1), 0.5, TrackLevel::default());
    let next = wait_for_rendered(&events, &output, budget, "second Loaded", |e| {
      matches!(e, Event::Loaded { .. })
    });
    assert_eq!(
      next,
      Event::Loaded {
        duration: Some(Duration::from_secs(1)),
        sample_rate: RATE
      }
    );
    wait_for_rendered(&events, &output, budget, "Ended of the next track", |e| {
      matches!(e, Event::Ended)
    });
  }
  /// Waits until the simulated output has rendered `frames` more samples: the wait follows audio
  /// time rendered, not the clock, so a loaded machine does not starve the test.
  fn wait_rendered(output: &FakeOutput, frames: u64) {
    let target = output.state.frames.load(Ordering::Relaxed) + frames;
    wait_until_within("samples rendered", HANG_GUARD, || {
      output.state.frames.load(Ordering::Relaxed) >= target
    });
  }

  fn wait_until(what: &str, condition: impl FnMut() -> bool) {
    wait_until_within(what, TIMEOUT, condition);
  }

  fn wait_until_within(what: &str, limit: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !condition() {
      assert!(Instant::now() < deadline, "condition not reached: {what}");
      thread::sleep(Duration::from_millis(1));
    }
  }

  /// Voice at 1,000 Hz in the middle, instrument at 440 Hz on the left.
  fn song(seconds: u32) -> Source {
    stereo_wav(seconds, |t| {
      let voice = 0.2 * (std::f64::consts::TAU * 1_000.0 * t).sin();
      let instrument = 0.2 * (std::f64::consts::TAU * 440.0 * t).sin();
      (voice + instrument, voice)
    })
  }

  /// Level of the voice of [`song`] in the last fifth of a second of the left output, against its own.
  fn voice_level(output: &FakeOutput) -> f64 {
    output.state.captured.lock().expect("lock").clear();
    let frames = (RATE / 5) as usize;
    wait_until_within("voice captured", HANG_GUARD, || {
      output.state.captured.lock().expect("lock").len() >= frames
    });
    let captured = output.state.captured.lock().expect("lock");
    let (mut re, mut im) = (0.0, 0.0);
    for (i, v) in captured[captured.len() - frames..].iter().enumerate() {
      let angle = std::f64::consts::TAU * 1_000.0 * i as f64 / f64::from(RATE);
      re += f64::from(*v) * angle.cos();
      im += f64::from(*v) * angle.sin();
    }
    2.0 * re.hypot(im) / frames as f64 / 0.2
  }

  #[test]
  fn lowered_vocals_reach_the_output_and_the_one_reopened() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    // Before any output: kept for the one to come.
    engine.set_vocals_lowered(true);
    engine.load(song(30), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    wait_rendered(&output, u64::from(RATE / 2));
    let level = voice_level(&output);
    assert!(level < 0.25, "lowered: {level}");
    output.unplug();
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    wait_rendered(&output, u64::from(RATE / 2));
    let level = voice_level(&output);
    assert!(level < 0.25, "after reopening: {level}");
    engine.set_vocals_lowered(false);
    wait_rendered(&output, u64::from(RATE / 2));
    let level = voice_level(&output);
    assert!(level > 0.9, "restored: {level}");
  }

  #[test]
  fn the_vocal_cut_reaches_the_output_and_the_one_reopened() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    engine.set_vocal_cut(0.3);
    engine.set_vocals_lowered(true);
    engine.load(song(30), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    wait_rendered(&output, u64::from(RATE / 2));
    // Between the default cut, under 0.25, and no cut, over 0.9: the chain compresses, hence no exact figure.
    let level = voice_level(&output);
    assert!((0.6..0.85).contains(&level), "0.3 taken: {level}");
    output.unplug();
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    wait_rendered(&output, u64::from(RATE / 2));
    let level = voice_level(&output);
    assert!((0.6..0.85).contains(&level), "after reopening: {level}");
  }

  #[test]
  fn a_mono_track_is_told_once() {
    let output = FakeOutput::new(4);
    let (engine, events) = engine(&output);
    engine.set_vocals_lowered(true);
    engine.load(
      sine_wav(1_000.0, 0.3, 60),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    let budget = Duration::from_secs(10);
    wait_for_rendered(&events, &output, budget, "VocalsMono", |e| {
      matches!(e, Event::VocalsMono)
    });
    wait_rendered(&output, u64::from(RATE * 5));
    assert!(!events.try_iter().any(|e| e == Event::VocalsMono));
  }

  #[test]
  fn a_mono_flag_left_from_restored_vocals_says_nothing() {
    let output = FakeOutput::new(1);
    let mut controller = controller(&output);
    let (events, event_rx) = mpsc::channel();
    controller.events = events;
    controller.handle(Control::Vocals(false));
    controller.controls.flag_vocals_mono();
    controller.tick();
    assert!(!controller.controls.take_vocals_mono(), "left in place");
    assert_eq!(event_rx.try_iter().count(), 0);
  }

  #[test]
  fn volume_settings_and_hq_reach_the_output() {
    let output = FakeOutput::new(2);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, true);
    engine.load(
      tone(10),
      Duration::from_secs(1),
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    // 50 ms then 100 ms of rendered signal (output at 48 kHz).
    wait_rendered(&output, 2_400);
    output.reset_peak();
    wait_rendered(&output, 4_800);
    assert_eq!(output.peak(), 0.0, "muted");
    engine.set_volume(1.0, false);
    engine.set_hq(true, HqSettings::default());
    engine.set_settings(AudioSettings {
      reverb: 30.0,
      ..AudioSettings::default()
    });
    engine.set_track_gain_db(3.0);
    wait_until("sound restored", || output.peak() > 0.0);
  }
  fn sine_wav(freq: f64, amplitude: f64, seconds: u32) -> Source {
    stereo_wav(seconds, |t| {
      let value = amplitude * (std::f64::consts::TAU * freq * t).sin();
      (value, value)
    })
  }

  fn stereo_wav(seconds: u32, sample: impl Fn(f64) -> (f64, f64)) -> Source {
    let frames = RATE * seconds;
    let data_size = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data_size as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..frames {
      let t = f64::from(i) / f64::from(RATE);
      let (left, right) = sample(t);
      for value in [left, right] {
        bytes.extend_from_slice(&((value * 32_767.0) as i16).to_le_bytes());
      }
    }
    Source::from(bytes)
  }

  fn settled_peak(settings: AudioSettings) -> f64 {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    // Same order as the play example: settings first, loading afterwards.
    engine.set_settings(settings);
    engine.load(
      sine_wav(64.0, 0.05, 10),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    thread::sleep(Duration::from_millis(400));
    output.reset_peak();
    thread::sleep(Duration::from_millis(300));
    output.peak()
  }

  #[test]
  fn equalizer_set_before_loading_changes_the_output() {
    let neutral = settled_peak(AudioSettings::default());
    let eq = crate::dsp::eq::EqGains {
      bands: [9.0, 9.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
      ..Default::default()
    };
    let boosted = settled_peak(AudioSettings {
      eq,
      ..AudioSettings::default()
    });
    let gain_db = 20.0 * (boosted / neutral).log10();
    eprintln!("neutral {neutral:.4}, equalizer {boosted:.4}, gap {gain_db:.2} dB");
    assert!(gain_db > 6.0, "measured gap {gain_db:.2} dB");
  }

  fn output_frequency(settings: AudioSettings) -> f64 {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    engine.set_settings(settings);
    engine.load(
      sine_wav(1000.0, 0.1, 10),
      Duration::ZERO,
      true,
      TrackLevel::default(),
    );
    let budget = Duration::from_secs(10);
    wait_for_rendered(&events, &output, budget, "Position", |e| {
      matches!(e, Event::Position(_))
    });
    wait_rendered(&output, u64::from(RATE / 2));
    output.state.captured.lock().expect("lock").clear();
    // Half a second of rendered sound, not clock: under load, the clock would render less.
    wait_until_within("half second rendered", HANG_GUARD, || {
      output.state.captured.lock().expect("lock").len() >= (RATE / 2) as usize
    });
    let samples = output.state.captured.lock().expect("lock").clone();
    let rising: Vec<usize> = samples
      .windows(2)
      .enumerate()
      .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
      .map(|(i, _)| i)
      .collect();
    assert!(rising.len() > 10, "no signal at the output");
    let span = (rising[rising.len() - 1] - rising[0]) as f64;
    (rising.len() - 1) as f64 * f64::from(RATE) / span
  }

  #[test]
  fn speed_pitch_lowers_the_frequency_at_the_output() {
    let neutral = output_frequency(AudioSettings::default());
    assert!((neutral - 1000.0).abs() < 5.0, "neutral {neutral} Hz");
    let slowed = output_frequency(AudioSettings {
      speed_pitch: 0.82,
      ..AudioSettings::default()
    });
    assert!((slowed - 820.0).abs() < 5.0, "speedPitch 0.82: {slowed} Hz");
  }

  #[test]
  fn analyser_sees_the_output_with_and_without_the_equalizer() {
    let output = FakeOutput::new(2);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    engine.load(
      tone(10),
      Duration::from_secs(1),
      true,
      TrackLevel::default(),
    );
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    let mut time = [0u8; 128];
    wait_until_within("signal visible", HANG_GUARD, || {
      engine.time_bytes(&mut time);
      time.iter().any(|v| *v != 128)
    });
    let mut freq = [0u8; 64];
    engine.frequency_bytes(&mut freq);
    engine.set_analyser_hidden(true);
    let mut hidden = [0u8; 16];
    engine.frequency_bytes(&mut hidden);

    let eq = crate::dsp::eq::EqGains {
      low: 3.0,
      ..Default::default()
    };
    engine.set_settings(AudioSettings {
      eq,
      ..AudioSettings::default()
    });
    wait_until_within("equalizer active: signal visible", HANG_GUARD, || {
      engine.time_bytes(&mut time);
      time.iter().any(|v| *v != 128)
    });
  }

  #[test]
  fn every_command_without_a_device_is_harmless_and_silent() {
    let output = FakeOutput::new(1);
    output.state.available.store(false, Ordering::Release);
    let (engine, events) = engine(&output);
    engine.set_volume(0.5, false);
    engine.set_settings(AudioSettings {
      reverb: 30.0,
      echo: 30.0,
      distortion: 30.0,
      ..AudioSettings::default()
    });
    engine.set_hq(true, HqSettings::default());
    engine.set_track_gain_db(3.0);
    engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
    engine.play();
    engine.seek(Duration::from_millis(500));
    engine.fade_out(0.1);
    engine.fade_in(0.1);
    engine.crossfade_to(tone(1), 0.1, TrackLevel::default());
    engine.pause();
    engine.set_output_device(Some("absent".to_string()));
    engine.stop();
    // Commands are processed in order: closing the engine joins the control thread, which
    // makes the event list complete without a timed wait.
    let mut time = [0u8; 64];
    engine.time_bytes(&mut time);
    assert!(time.iter().all(|v| *v == 128), "no signal without output");
    drop(engine);
    let received: Vec<Event> = events.try_iter().collect();
    assert!(
      received
        .iter()
        .any(|e| matches!(e, Event::Error(AudioError::NoDevice))),
      "{received:?}"
    );
    assert!(
      received.iter().all(|e| matches!(
        e,
        Event::Error(_) | Event::Buffering(_) | Event::Loaded { .. }
      )),
      "no position or end without output: {received:?}"
    );
    assert_eq!(output.state.opens.load(Ordering::Relaxed), 0);
    assert_eq!(output.state.frames.load(Ordering::Relaxed), 0);
  }

  /// Seek latency in rendered frames (audio time, not clock): between the `seek` call and the
  /// first frame of the new position in the simulated output.
  #[test]
  fn seek_reaches_the_output_within_a_quarter_of_a_second_of_audio() {
    let output = FakeOutput::new(2);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    engine.load(tone(10), Duration::ZERO, true, TrackLevel::default());
    wait_for_rendered(&events, &output, Duration::from_secs(10), "Position", |e| {
      matches!(e, Event::Position(_))
    });
    wait_rendered(&output, 4_800);
    let before = output.state.captured.lock().expect("lock").len();
    // The `tone` ramp is `frame / 32768`: frame 30,000 is at 0.92, far from the pre-seek content.
    engine.seek(Duration::from_millis(625));
    let mut index = None;
    // Bounded by two seconds of rendered sound: past this budget, the seek did not reach the output.
    wait_until_within("new position at the output", HANG_GUARD, || {
      let captured = output.state.captured.lock().expect("lock");
      index = captured[before..].iter().position(|v| *v > 0.6);
      index.is_some() || captured.len() - before > 2 * RATE as usize
    });
    let latency = index.expect("found") as f64 / f64::from(RATE);
    eprintln!("seek latency: {:.1} ms of audio time", latency * 1000.0);
    assert!(latency < 0.25, "{latency:.3} s");
    let max_before = output.state.captured.lock().expect("lock")[..before]
      .iter()
      .fold(0f32, |m, v| m.max(*v));
    assert!(max_before < 0.6, "content before the seek: {max_before}");
  }

  #[test]
  fn a_control_thread_panic_is_told_and_so_are_later_loads() {
    let output = FakeOutput::new(1);
    output.state.panic_on_open.store(true, Ordering::Release);
    let (engine, events) = engine(&output);
    let stopped = |e: &Event| matches!(e, Event::Error(AudioError::Stopped));
    engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Stopped", stopped);
    engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Stopped after load", stopped);
    engine.play();
    wait_for(&events, "Stopped after play", stopped);
    engine.pause();
    engine.stop();
    assert!(events.try_recv().is_err(), "only load and play tell it");
  }

  #[test]
  fn an_output_that_dies_on_every_open_is_reopened_at_a_slow_pace() {
    let output = FakeOutput::new(1);
    // Four losses, short of giving up: the fifth stream holds.
    output.state.lost_first.store(4, Ordering::Release);
    let (engine, events) = engine(&output);
    let started = Instant::now();
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    wait_until_within("fifth opening", HANG_GUARD, || {
      output.state.opens.load(Ordering::Relaxed) >= 5
    });
    // Two openings at once, then one every `OUTPUT_RETRY`. A loaded machine only makes it longer.
    let taken = started.elapsed();
    assert!(taken >= 3 * OUTPUT_RETRY, "reopened too fast: {taken:?}");
    // The stream holds: playback resumes by itself.
    while let Ok(event) = events.try_recv() {
      assert!(!matches!(event, Event::Error(AudioError::Stopped)));
    }
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    assert_eq!(output.state.opens.load(Ordering::Relaxed), 5);
  }

  #[test]
  fn an_output_that_never_holds_is_given_up_until_asked_again() {
    let output = FakeOutput::new(1);
    output.state.lose_on_open.store(true, Ordering::Release);
    let (engine, events) = engine(&output);
    let stopped = |e: &Event| matches!(e, Event::Error(AudioError::Stopped));
    engine.load(tone(20), Duration::ZERO, true, TrackLevel::default());
    for round in 1..=2 {
      wait_for(&events, "Stopped", stopped);
      thread::sleep(Duration::from_millis(1200));
      // A count of its own each time.
      assert_eq!(output.state.opens.load(Ordering::Relaxed), 5 * round);
      assert!(!events.try_iter().any(|e| stopped(&e)), "told once");
      if round == 1 {
        engine.play();
      }
    }
    output.state.lose_on_open.store(false, Ordering::Release);
    engine.play();
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
  }

  #[test]
  fn a_stream_that_holds_forgets_the_earlier_losses() {
    let output = FakeOutput::new(1);
    let mut controller = controller(&output);
    assert!(controller.ensure_output());
    controller.short_losses = 4;
    thread::sleep(OUTPUT_RETRY + Duration::from_millis(50));
    controller.tick();
    assert_eq!(controller.short_losses, 0);
  }

  #[test]
  fn a_failed_opening_cancels_the_delayed_one_and_keeps_the_resume() {
    let output = FakeOutput::new(1);
    let mut controller = controller(&output);
    controller.source = Some(tone(20));
    controller.reopen_at = Some(Instant::now());
    output.state.available.store(false, Ordering::Release);
    controller.play();
    assert_eq!(controller.reopen_at, None);
    // The headset is back before either deadline.
    output.state.available.store(true, Ordering::Release);
    controller.tick();
    thread::sleep(OUTPUT_RETRY + Duration::from_millis(50));
    controller.tick();
    assert!(controller.playing, "playback resumes");
  }

  #[test]
  fn stop_cancels_the_delayed_opening() {
    let mut controller = controller(&FakeOutput::new(1));
    controller.reopen_at = Some(Instant::now() + OUTPUT_RETRY);
    controller.stop();
    assert_eq!(controller.reopen_at, None);
  }

  fn measured(key: &str) -> TrackLevel {
    TrackLevel {
      gain_db: 0.0,
      measure: Some(key.into()),
    }
  }

  /// Keys of the loudness reports among the events up to the end of the track.
  fn reports_until_the_end(events: &Receiver<Event>) -> Vec<String> {
    let mut reports = Vec::new();
    let deadline = Instant::now() + HANG_GUARD;
    loop {
      let left = deadline.saturating_duration_since(Instant::now());
      match events.recv_timeout(left).expect("end of the track") {
        Event::Loudness { key, .. } => reports.push(key.to_string()),
        Event::Ended => return reports,
        _ => {}
      }
    }
  }

  #[test]
  fn a_reopened_output_keeps_the_gain_of_the_track() {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    let level = TrackLevel {
      gain_db: -12.0,
      measure: None,
    };
    engine.load(sine_wav(1000.0, 0.5, 20), Duration::ZERO, true, level);
    wait_for(&events, "Position", |e| matches!(e, Event::Position(_)));
    let settled = |want: f64| {
      wait_rendered(&output, 4_800);
      output.reset_peak();
      wait_rendered(&output, 4_800);
      // Make-up gain of the output limiter.
      let want = want * 10f64.powf(1.14 / 20.0);
      let got = output.peak();
      assert!((got - want).abs() < 0.002, "peak {got} instead of {want}");
    };
    settled(0.5 * 10f64.powf(-0.6));
    engine.set_track_gain_db(-6.0);
    settled(0.5 * 10f64.powf(-0.3));
    output.unplug();
    wait_for(&events, "DeviceChanged", |e| {
      matches!(e, Event::DeviceChanged(_))
    });
    settled(0.5 * 10f64.powf(-0.3));
  }

  #[test]
  fn a_track_heard_to_the_end_is_measured_once() {
    let output = FakeOutput::new(10);
    let (engine, events) = engine(&output);
    engine.load(tone(2), Duration::ZERO, true, measured("whole"));
    assert_eq!(reports_until_the_end(&events), ["whole"]);
  }

  #[test]
  fn a_seek_or_a_start_offset_cancels_the_measure() {
    let output = FakeOutput::new(10);
    let (engine, events) = engine(&output);
    engine.load(tone(4), Duration::ZERO, true, measured("seek"));
    engine.seek(Duration::from_secs(1));
    assert_eq!(reports_until_the_end(&events), Vec::<String>::new());
    engine.load(tone(4), Duration::from_secs(2), true, measured("offset"));
    assert_eq!(reports_until_the_end(&events), Vec::<String>::new());
  }

  #[test]
  fn a_track_with_a_trimmed_beginning_is_measured() {
    let output = FakeOutput::new(10);
    let (engine, events) = engine(&output);
    engine.load(
      tone(4),
      Duration::from_millis(300),
      true,
      measured("trimmed"),
    );
    assert_eq!(reports_until_the_end(&events), ["trimmed"]);
  }

  /// Decodes 5 s, hears `seconds` of them, then drops the voice as a track change does.
  fn reports_of_a_replaced_voice(seconds: f64) -> Vec<Event> {
    let (producer, voice, shared) = voice_channel((0.25 * f64::from(RATE)) as usize, RATE);
    let (events, received) = mpsc::channel();
    let (_commands, command_rx) = mpsc::channel();
    let task = DecodeTask {
      source: tone(5),
      start: Duration::ZERO,
      rate: RATE,
      tempo: AudioSettings::default().tempo(),
      events,
      shared: shared.clone(),
      opened: Cell::new(false),
      measure: Some("key".into()),
    };
    let thread = thread::spawn(move || task.run_guarded(producer, &command_rx));
    let chain = Chain::new(ChainConfig {
      sample_rate: f64::from(RATE),
      hq_oversample: Oversample::X2,
      output_stage: false,
    });
    let (mut commands, mixer_rx) = rtrb::RingBuffer::new(4);
    let (trash, _trash_rx) = rtrb::RingBuffer::new(4);
    let controls = Arc::new(MixerControls::new(1.0, false));
    let mut mixer = Mixer::new(chain, mixer_rx, trash, controls, RATE as f32);
    assert!(commands.push(MixerCommand::SetVoice(voice)).is_ok());
    let (mut left, mut right) = (vec![0.0; 480], vec![0.0; 480]);
    let wanted = (seconds * f64::from(RATE)) as u64;
    wait_until_within("frames heard", HANG_GUARD, || {
      mixer.render(&mut left, &mut right);
      shared.consumed_frames() >= wanted
    });
    shared.mark_replaced();
    drop(mixer);
    thread.join().expect("decoding thread");
    received
      .try_iter()
      .filter(|event| matches!(event, Event::Loudness { .. }))
      .collect()
  }

  #[test]
  fn a_voice_replaced_near_its_end_is_measured_and_a_skipped_one_is_not() {
    assert_eq!(reports_of_a_replaced_voice(4.75).len(), 1);
    assert_eq!(reports_of_a_replaced_voice(2.5), []);
  }

  fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut bytes = ramp_wav(rate, 2, u32::try_from(samples.len()).expect("short"));
    for (frame, value) in bytes[44..].as_chunks_mut::<4>().0.iter_mut().zip(samples) {
      frame[..2].copy_from_slice(&value.to_le_bytes());
      frame[2..].copy_from_slice(&value.to_le_bytes());
    }
    bytes
  }

  fn sine(rate: u32, amplitude: f64, frames: usize) -> Vec<i16> {
    (0..frames)
      .map(|i| {
        let t = i as f64 / f64::from(rate);
        (amplitude * (std::f64::consts::TAU * 997.0 * t).sin() * 32_767.0) as i16
      })
      .collect()
  }

  /// Output of `first` then `next`, from the first sound, over `frames`. Both are decoded before the play, so
  /// that the opening of the files leaves no trace.
  fn heard(first: Vec<u8>, next: Option<(Vec<u8>, f32)>, frames: usize) -> Vec<f32> {
    let output = FakeOutput::new(1);
    let (engine, events) = engine(&output);
    engine.set_volume(1.0, false);
    engine.load(
      Source::from(first),
      Duration::ZERO,
      false,
      TrackLevel::default(),
    );
    if let Some((next, gain_db)) = next {
      let level = TrackLevel {
        gain_db,
        measure: None,
      };
      engine.prepare_next(1, Source::from(next), Duration::ZERO, level);
    }
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    // Loaded paused, the output fades to silence, and the play starts from what is left of it. In rendered time: a
    // slow machine renders less during the same wait.
    wait_rendered(&output, u64::from(RATE) / 2);
    output.state.captured.lock().expect("lock").clear();
    engine.play();
    let budget = Duration::from_secs(20);
    wait_for_rendered(&events, &output, budget, "Ended", |e| {
      matches!(e, Event::Ended)
    });
    wait_rendered(&output, 4_800);
    let captured = output.state.captured.lock().expect("lock").clone();
    let first_sound = captured.iter().position(|v| *v != 0.0).expect("sound");
    let mut heard = captured[first_sound..].to_vec();
    assert!(heard.len() >= frames, "{} samples", heard.len());
    heard.truncate(frames);
    heard
  }

  #[test]
  fn two_halves_of_a_sine_sound_like_the_whole() {
    let samples = sine(RATE, 0.3, 96_000);
    let (first, second) = samples.split_at(48_137);
    let whole = heard(wav(RATE, &samples), None, 95_000);
    let split = heard(wav(RATE, first), Some((wav(RATE, second), 0.0)), 95_000);
    let differ = whole.iter().zip(&split).position(|(a, b)| a != b);
    assert_eq!(differ, None, "first different sample");
  }

  #[test]
  fn each_title_keeps_its_own_gain_across_the_junction() {
    let samples = sine(RATE, 0.3, 24_000);
    let out = heard(
      wav(RATE, &samples),
      Some((wav(RATE, &samples), -6.0)),
      47_000,
    );
    let peak = |window: &[f32]| window.iter().fold(0f32, |m, v| m.max(v.abs()));
    let (first, second) = (peak(&out[4_800..19_200]), peak(&out[28_800..43_200]));
    let db = 20.0 * (second / first).log10();
    assert!((db + 6.0).abs() < 0.05, "{db} dB");
  }

  #[test]
  fn a_resampled_junction_keeps_its_level() {
    let rate = 44_100;
    let samples = sine(rate, 0.3, 66_150);
    let (first, second) = samples.split_at(33_000);
    let out = heard(wav(rate, first), Some((wav(rate, second), 0.0)), 70_000);
    let rms =
      |window: &[f32]| (window.iter().map(|v| v * v).sum::<f32>() / window.len() as f32).sqrt();
    let level = rms(&out[9_600..28_800]);
    for (i, window) in out[9_600..62_400].windows(480).step_by(48).enumerate() {
      let db = 20.0 * (rms(window) / level).log10();
      assert!(db > -1.0, "window at {}: {db} dB", 9_600 + i * 48);
    }
  }

  /// Every event up to `count` ends of track, then those of a little more audio.
  fn events_until_ended(events: &Receiver<Event>, output: &FakeOutput) -> Vec<Event> {
    let budget = Duration::from_secs(30);
    let mut seen = Vec::new();
    let start = output.state.frames.load(Ordering::Relaxed);
    while !seen.contains(&Event::Ended) {
      if let Ok(event) = events.recv_timeout(Duration::from_millis(10)) {
        seen.push(event);
      }
      let rendered = output.state.frames.load(Ordering::Relaxed) - start;
      assert!(
        rendered < (budget.as_secs_f64() * f64::from(RATE)) as u64,
        "no end: {seen:?}"
      );
    }
    wait_rendered(output, 9_600);
    seen.extend(events.try_iter());
    seen
  }

  fn advances(events: &[Event]) -> Vec<u64> {
    events
      .iter()
      .filter_map(|event| match event {
        Event::Advanced { id } => Some(*id),
        _ => None,
      })
      .collect()
  }

  fn loaded_durations(events: &[Event]) -> Vec<u64> {
    events
      .iter()
      .filter_map(|event| match event {
        Event::Loaded { duration, .. } => duration.map(|d| d.as_secs()),
        _ => None,
      })
      .collect()
  }

  fn playing(output: &FakeOutput, source: Source) -> (Engine, Receiver<Event>) {
    let (engine, events) = engine(output);
    engine.load(source, Duration::ZERO, true, TrackLevel::default());
    wait_for(&events, "Loaded", |e| matches!(e, Event::Loaded { .. }));
    (engine, events)
  }

  fn prepare(engine: &Engine, id: u64, source: Source) {
    engine.prepare_next(id, source, Duration::ZERO, TrackLevel::default());
  }

  #[test]
  fn the_next_title_is_told_before_its_load_and_its_positions() {
    let output = FakeOutput::new(1);
    let (engine, events) = playing(&output, tone(1));
    prepare(&engine, 7, tone(2));
    let all = events_until_ended(&events, &output);
    let at = all
      .iter()
      .position(|e| *e == Event::Advanced { id: 7 })
      .expect("advanced");
    assert!(
      !all[..at]
        .iter()
        .any(|e| matches!(e, Event::Loaded { .. } | Event::Ended)),
      "{all:?}"
    );
    assert_eq!(
      all[at + 1],
      Event::Loaded {
        duration: Some(Duration::from_secs(2)),
        sample_rate: RATE
      }
    );
    let first_position = all[at..]
      .iter()
      .find_map(|e| match e {
        Event::Position(p) => Some(*p),
        _ => None,
      })
      .expect("position");
    assert!(
      first_position < Duration::from_millis(500),
      "{first_position:?}"
    );
    assert_eq!(advances(&all), [7]);
  }

  #[test]
  fn a_next_title_dropped_before_the_end_never_starts() {
    let output = FakeOutput::new(1);
    output.hold_at(1.0);
    let (engine, events) = playing(&output, tone(2));
    prepare(&engine, 1, tone(1));
    output.wait_held();
    engine.drop_next();
    output.release();
    let all = events_until_ended(&events, &output);
    assert_eq!(advances(&all), [0u64; 0]);
    assert_eq!(loaded_durations(&all), [0u64; 0]);
  }

  #[test]
  fn the_last_prepared_title_is_the_one_that_plays() {
    let output = FakeOutput::new(1);
    let (engine, events) = playing(&output, tone(1));
    prepare(&engine, 1, tone(5));
    prepare(&engine, 2, tone(2));
    let all = events_until_ended(&events, &output);
    assert_eq!(advances(&all), [2]);
    assert_eq!(loaded_durations(&all), [2]);
  }

  #[test]
  fn an_unreadable_next_title_leaves_the_normal_end() {
    let output = FakeOutput::new(1);
    let (engine, events) = playing(&output, tone(1));
    prepare(&engine, 1, Source::from(vec![0u8; 100]));
    let all = events_until_ended(&events, &output);
    assert_eq!(advances(&all), [0u64; 0]);
    assert!(!all.iter().any(|e| matches!(e, Event::Error(_))), "{all:?}");
  }

  #[test]
  fn a_pause_over_the_end_keeps_the_next_title() {
    for pause_at in [0.6, 0.85] {
      let output = FakeOutput::new(1);
      output.hold_at(pause_at);
      let (engine, events) = playing(&output, tone(1));
      // Long enough not to end before the pause reaches a slow machine.
      prepare(&engine, 1, tone(3));
      output.wait_held();
      engine.pause();
      output.release();
      wait_rendered(&output, 24_000);
      let mut all: Vec<Event> = events.try_iter().collect();
      engine.play();
      all.extend(events_until_ended(&events, &output));
      assert_eq!(advances(&all), [1], "pause at {pause_at}: {all:?}");
      let ends = all.iter().filter(|e| **e == Event::Ended).count();
      assert_eq!(ends, 1, "pause at {pause_at}: {all:?}");
    }
  }

  #[test]
  fn a_seek_back_after_the_decoding_ended_waits_for_the_real_end() {
    let output = FakeOutput::new(1);
    output.hold_at(0.8);
    // Driven by hand: the seek is done before the output moves again.
    let mut controller = controller(&output);
    controller.handle(Control::Load {
      source: tone(1),
      start: Duration::ZERO,
      autoplay: true,
      level: TrackLevel::default(),
    });
    controller.handle(Control::PrepareNext {
      id: 1,
      source: tone(1),
      start: Duration::ZERO,
      level: TrackLevel::default(),
    });
    output.wait_held();
    let start = output.heard();
    controller.handle(Control::Seek(Duration::from_millis(200)));
    output.release();
    wait_until("the next title", || {
      controller.tick();
      controller.next.is_none()
    });
    let heard = output.heard() - start;
    assert!(heard > u64::from(RATE) * 7 / 10, "{heard} samples");
  }

  #[test]
  fn a_lost_output_forgets_the_next_title() {
    let output = FakeOutput::new(1);
    output.hold_at(0.5);
    let (engine, events) = playing(&output, tone(2));
    prepare(&engine, 1, tone(1));
    output.wait_held();
    output.unplug();
    output.release();
    let all = events_until_ended(&events, &output);
    assert_eq!(advances(&all), [0u64; 0], "{all:?}");
  }

  #[test]
  fn a_speed_change_reaches_the_waiting_title() {
    let output = FakeOutput::new(1);
    let (engine, events) = playing(&output, tone(1));
    prepare(&engine, 1, tone(2));
    engine.set_settings(AudioSettings {
      speed: 2.0,
      ..AudioSettings::default()
    });
    wait_for(&events, "Advanced", |e| matches!(e, Event::Advanced { .. }));
    let start = output.heard();
    wait_for(&events, "Ended", |e| matches!(e, Event::Ended));
    let heard = output.heard() - start;
    // 2 s at twice the speed, its first quarter of a second already decoded at the old one.
    assert!(heard < u64::from(RATE) * 16 / 10, "{heard} samples");
  }

  #[test]
  fn the_thread_of_a_dropped_title_ends() {
    let output = FakeOutput::new(1);
    let (engine, _events) = playing(&output, tone(10));
    for stop in [false, true] {
      let bytes: Arc<[u8]> = ramp_wav(RATE, 2, RATE).into();
      prepare(&engine, 1, Source::Memory(bytes.clone()));
      wait_until("source taken", || Arc::strong_count(&bytes) > 1);
      if stop {
        engine.stop();
      } else {
        engine.drop_next();
      }
      wait_until("source released", || Arc::strong_count(&bytes) == 1);
    }
  }

  #[test]
  fn a_seek_or_a_gain_sent_before_the_advance_is_ignored() {
    let output = FakeOutput::new(1);
    let mut controller = controller(&output);
    controller.handle(Control::Load {
      source: tone(5),
      start: Duration::ZERO,
      autoplay: false,
      level: TrackLevel::default(),
    });
    controller.handle(Control::PrepareNext {
      id: 1,
      source: tone(5),
      start: Duration::ZERO,
      level: TrackLevel::default(),
    });
    let shared = controller
      .next
      .as_ref()
      .expect("queued")
      .active
      .shared
      .clone();
    // As the callback would, between two commands: too late for a drop.
    assert!(shared.start_turn(), "waiting");
    controller.handle(Control::Seek(Duration::from_secs(3)));
    controller.handle(Control::DropNext);
    assert_eq!(controller.position, Duration::ZERO);
    assert_eq!(shared.seek_request_now(), 0);
    assert!(controller.next.is_none());
    assert!(
      controller
        .voice
        .as_ref()
        .is_some_and(|voice| Arc::ptr_eq(&voice.shared, &shared))
    );
  }

  /// Longest run of near silence of `window`, in samples.
  fn longest_quiet(window: &[f32]) -> usize {
    let mut run = 0;
    let mut longest = 0;
    for value in window {
      run = if value.abs() < 0.03 { run + 1 } else { 0 };
      longest = longest.max(run);
    }
    longest
  }

  /// Silence, in samples, between two halves of a sine encoded as `extension` and played in a row.
  fn hole_between_halves(extension: &str) -> usize {
    let half = |name: &str| data_bytes(&format!("half_{name}.{extension}"));
    let out = heard(half("a"), Some((half("b"), 0.0)), 43_000);
    longest_quiet(&out[19_200..])
  }

  #[test]
  fn encoded_halves_join_without_a_hole() {
    for extension in ["mp3", "opus"] {
      let hole = hole_between_halves(extension);
      assert!(hole <= 240, "{extension}: {hole} samples of silence");
    }
  }

  /// `symphonia` reads the edit list of an MP4 without applying it, and the 1024 priming samples of AAC decode
  /// above the silence level: they stay, about 27 ms. This bound only guards against worse.
  #[test]
  fn aac_halves_still_hold_the_priming_of_the_encoder() {
    let hole = hole_between_halves("m4a");
    assert!(hole <= 1_400, "{hole} samples of silence");
  }

  #[test]
  fn a_silence_of_the_work_loses_at_most_sixty_milliseconds() {
    let tone = sine(RATE, 0.3, 24_000);
    let mut late = vec![0i16; 48_000];
    late.extend_from_slice(&tone);
    let out = heard(wav(RATE, &tone), Some((wav(RATE, &late), 0.0)), 80_000);
    let silence = longest_quiet(&out[..76_000]);
    assert!(
      (45_000..=48_000 - 2_800).contains(&silence),
      "{silence} samples of silence"
    );
  }

  #[test]
  fn silent_tracks_still_end() {
    let output = FakeOutput::new(10);
    for frames in [100, 4_800, 48_000] {
      let silent = || Source::from(wav(RATE, &vec![0i16; frames]));
      let (engine, events) = playing(&output, silent());
      events_until_ended(&events, &output);
      engine.load(tone(1), Duration::ZERO, true, TrackLevel::default());
      prepare(&engine, 1, silent());
      events_until_ended(&events, &output);
    }
  }
}
