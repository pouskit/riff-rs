//! Core of the audio callback: voices (current track, the one that follows, crossfade tail) and processing chain.
//!
//! Forbidden here: allocation, locking, I/O, waiting. Removed voices leave through `trash` to be
//! freed outside the callback.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_2;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rtrb::{Consumer, Producer, PushError};

use crate::AudioSettings;
use crate::dsp::Chain;
use crate::dsp::hq::HqSettings;
use crate::engine::Event;

const CHANNELS: usize = 2;
const SCRATCH_FRAMES: usize = 1024;
const MIN_TAIL_SECONDS: f32 = 0.5;
const MAX_SEGMENTS: usize = 512;
/// Time constant of a track gain change: settled within 20 ms.
const GAIN_TIME_CONSTANT: f32 = 0.005;
/// Distance to the target under which a gain is taken as reached.
const GAIN_SNAP: f32 = 1e-4;

/// Turn of a voice: `PLAYING` unless it waits for the end of the current one. The callback takes a waiting voice
/// and the control drops it by the same exchange: only one of them wins.
const PLAYING: u8 = 0;
const WAITING: u8 = 1;
const STARTED: u8 = 2;
const DROPPED: u8 = 3;

/// Mapping between written samples and position in the track.
#[derive(Clone, Copy, Debug)]
struct Segment {
  written: u64,
  position: Duration,
  speed: f64,
}

/// State shared between the decoding thread, the control and the callback.
pub struct VoiceShared {
  output_rate: u32,
  consumed: AtomicU64,
  seek_request: AtomicU32,
  seek_decoded: AtomicU32,
  seek_ack: AtomicU32,
  finished: AtomicBool,
  drained: AtomicBool,
  starved: AtomicBool,
  failed: AtomicBool,
  replaced: AtomicBool,
  turn: AtomicU8,
  /// While the voice waits, what its decoding thread has to tell. Never touched by the callback.
  held: Mutex<Option<Vec<Event>>>,
  /// Linear gain of the track.
  gain: AtomicU32,
  /// Never touched by the callback.
  segments: Mutex<VecDeque<Segment>>,
}

impl VoiceShared {
  fn new(output_rate: u32) -> Self {
    Self {
      output_rate,
      consumed: AtomicU64::new(0),
      seek_request: AtomicU32::new(0),
      seek_decoded: AtomicU32::new(0),
      seek_ack: AtomicU32::new(0),
      finished: AtomicBool::new(false),
      drained: AtomicBool::new(false),
      starved: AtomicBool::new(false),
      failed: AtomicBool::new(false),
      replaced: AtomicBool::new(false),
      turn: AtomicU8::new(PLAYING),
      held: Mutex::new(None),
      gain: AtomicU32::new(1f32.to_bits()),
      segments: Mutex::new(VecDeque::new()),
    }
  }

  /// Makes a new voice wait for its turn: it keeps its events until then.
  pub fn wait_turn(&self) {
    *self.held() = Some(Vec::new());
    self.turn.store(WAITING, Ordering::Release);
  }

  /// The voice waits for the end of the current one.
  pub(crate) fn is_waiting(&self) -> bool {
    self.turn.load(Ordering::Acquire) == WAITING
  }

  /// Takes a waiting voice out. False if the callback has already started it.
  pub fn drop_turn(&self) -> bool {
    self.exchange_turn(DROPPED)
  }

  /// The callback has started this waiting voice.
  pub fn has_started(&self) -> bool {
    self.turn.load(Ordering::Acquire) == STARTED
  }

  pub(crate) fn start_turn(&self) -> bool {
    self.exchange_turn(STARTED)
  }

  fn exchange_turn(&self, to: u8) -> bool {
    self
      .turn
      .compare_exchange(WAITING, to, Ordering::AcqRel, Ordering::Acquire)
      .is_ok()
  }

  /// Events kept while the voice waits, `None` otherwise.
  pub(crate) fn held(&self) -> MutexGuard<'_, Option<Vec<Event>>> {
    self.held.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// The decoding thread notes the position of the block it is about to write.
  pub fn record_segment(&self, written: u64, position: Duration, speed: f64) {
    if let Ok(mut segments) = self.segments.lock() {
      if segments.len() == MAX_SEGMENTS {
        segments.pop_front();
      }
      segments.push_back(Segment {
        written,
        position,
        speed,
      });
    }
  }

  /// Gain of this voice's track, applied before the chain.
  pub fn set_gain_db(&self, db: f32) {
    let gain = if db.is_finite() {
      10f32.powf(db / 20.0)
    } else {
      1.0
    };
    self.gain.store(gain.to_bits(), Ordering::Relaxed);
  }

  /// Playback position, from the number of samples consumed by the callback.
  pub fn position(&self) -> Option<Duration> {
    let consumed = self.consumed.load(Ordering::Acquire);
    let mut segments = self.segments.lock().ok()?;
    while segments.len() > 1 && segments.get(1).is_some_and(|s| s.written <= consumed) {
      segments.pop_front();
    }
    let segment = segments.front()?;
    let frames = consumed.saturating_sub(segment.written);
    let seconds = frames as f64 / f64::from(self.output_rate) * segment.speed;
    Some(segment.position + Duration::from_secs_f64(seconds))
  }

  /// Requests a seek and returns its number.
  pub fn request_seek(&self) -> u32 {
    self
      .seek_request
      .fetch_add(1, Ordering::AcqRel)
      .wrapping_add(1)
  }

  /// Number of the last requested seek.
  pub fn seek_request_now(&self) -> u32 {
    self.seek_request.load(Ordering::Acquire)
  }

  /// The decoding thread has moved the decoder: the callback may flush the buffer.
  pub fn mark_seek_decoded(&self, generation: u32) {
    if let Ok(mut segments) = self.segments.lock() {
      segments.clear();
    }
    self.finished.store(false, Ordering::Release);
    self.drained.store(false, Ordering::Release);
    self.seek_decoded.store(generation, Ordering::Release);
  }

  /// True once the callback has flushed the buffer for this seek.
  pub fn seek_acknowledged(&self, generation: u32) -> bool {
    self.seek_ack.load(Ordering::Acquire) == generation
  }

  pub fn mark_finished(&self) {
    self.finished.store(true, Ordering::Release);
  }

  /// Samples already consumed by the callback (heard or flushed).
  pub fn consumed_frames(&self) -> u64 {
    self.consumed.load(Ordering::Acquire)
  }

  /// The track could not be opened.
  pub fn mark_failed(&self) {
    self.failed.store(true, Ordering::Release);
  }

  /// Another track took over, even if this voice still plays as a crossfade tail.
  pub fn mark_replaced(&self) {
    self.replaced.store(true, Ordering::Release);
  }

  pub fn is_replaced(&self) -> bool {
    self.replaced.load(Ordering::Acquire)
  }

  /// The last requested seek is still to be done by the decoding thread.
  pub fn seek_is_waiting(&self) -> bool {
    self.seek_request_now() != self.seek_decoded.load(Ordering::Acquire)
  }

  pub fn has_failed(&self) -> bool {
    self.failed.load(Ordering::Acquire)
  }

  /// True once everything has been played.
  pub fn is_drained(&self) -> bool {
    self.drained.load(Ordering::Acquire)
  }

  pub fn is_starved(&self) -> bool {
    self.starved.load(Ordering::Acquire)
  }
}

/// Callback side of a voice.
pub struct Voice {
  consumer: Consumer<f32>,
  shared: Arc<VoiceShared>,
  /// Gain of the last sample given, `None` before the first.
  gain: Option<f32>,
  /// Share of the way to the target covered by each frame.
  gain_step: f32,
  fade_in: Option<FadeIn>,
}

/// Rise of a voice that takes over in a crossfade, counted on the samples it gives.
struct FadeIn {
  elapsed_frames: f32,
  total_frames: f32,
}

/// Creates a voice: write side for decoding, read side for the callback.
pub fn voice_channel(frames: usize, output_rate: u32) -> (Producer<f32>, Voice, Arc<VoiceShared>) {
  let (producer, consumer) = rtrb::RingBuffer::new(frames * CHANNELS);
  let shared = Arc::new(VoiceShared::new(output_rate));
  (
    producer,
    Voice {
      consumer,
      shared: shared.clone(),
      gain: None,
      gain_step: 1.0 - (-1.0 / (output_rate as f32 * GAIN_TIME_CONSTANT)).exp(),
      fade_in: None,
    },
    shared,
  )
}

/// Commands sent to the callback. None requires an allocation from the application.
pub enum MixerCommand {
  SetVoice(Voice),
  ClearVoice,
  /// Voice that takes over at the last sample of the current one, replacing the one already waiting.
  Queue(Voice),
  DropQueued,
  Crossfade {
    next: Voice,
    seconds: f32,
  },
  Settings(AudioSettings),
  Hq {
    enabled: bool,
    settings: HqSettings,
  },
  /// Lowers the vocals, or restores them.
  Vocals(bool),
  /// Share of the centre taken while the vocals are lowered.
  VocalCut(f32),
  FadeOut(f32),
  FadeIn(f32),
  BeginPauseFade,
  Pause,
  Resume,
  FlushEffects,
}

/// Continuous values, read at each block without going through the command queue.
pub struct MixerControls {
  volume: AtomicU32,
  muted: AtomicBool,
  /// Set by the callback: the vocals were asked to be lowered on an input without stereo.
  vocals_mono: AtomicBool,
}

impl MixerControls {
  pub fn new(volume: f32, muted: bool) -> Self {
    Self {
      volume: AtomicU32::new(volume.to_bits()),
      muted: AtomicBool::new(muted),
      vocals_mono: AtomicBool::new(false),
    }
  }

  /// Stands for the callback in the tests of the control.
  #[cfg(test)]
  pub(crate) fn flag_vocals_mono(&self) {
    self.vocals_mono.store(true, Ordering::Relaxed);
  }

  /// Takes the mono flag: true once for each time it was set.
  pub fn take_vocals_mono(&self) -> bool {
    self.vocals_mono.swap(false, Ordering::Relaxed)
  }

  pub fn set_volume(&self, volume: f32, muted: bool) {
    self.volume.store(volume.to_bits(), Ordering::Relaxed);
    self.muted.store(muted, Ordering::Relaxed);
  }

  pub fn volume(&self) -> (f32, bool) {
    (
      f32::from_bits(self.volume.load(Ordering::Relaxed)),
      self.muted.load(Ordering::Relaxed),
    )
  }
}

/// Outgoing voice of a crossfade: added to the input of the chain.
struct Tail {
  voice: Voice,
  elapsed_frames: f32,
  total_frames: f32,
}

fn retire(trash: &mut Producer<Voice>, voice: Voice) {
  if let Err(PushError::Full(voice)) = trash.push(voice) {
    // Queue full (the control drains every 50 ms): leaking preferred over freeing here.
    std::mem::forget(voice);
  }
}

/// The first samples of a voice are at its gain already, later changes are smoothed.
fn apply_gain(voice: &mut Voice, left: &mut [f32], right: &mut [f32]) {
  let target = f32::from_bits(voice.shared.gain.load(Ordering::Relaxed));
  let mut gain = voice.gain.unwrap_or(target);
  for (l, r) in left.iter_mut().zip(right) {
    if gain != target {
      gain += (target - gain) * voice.gain_step;
      if (target - gain).abs() < GAIN_SNAP {
        gain = target;
      }
    }
    *l *= gain;
    *r *= gain;
  }
  voice.gain = Some(gain);
}

/// Sine rise, the tail falls as the cosine of the same progress: constant power.
fn apply_fade_in(voice: &mut Voice, left: &mut [f32], right: &mut [f32]) {
  let Some(fade) = &mut voice.fade_in else {
    return;
  };
  for (l, r) in left.iter_mut().zip(right) {
    let progress = (fade.elapsed_frames / fade.total_frames).min(1.0);
    let gain = (progress * FRAC_PI_2).sin();
    *l *= gain;
    *r *= gain;
    fade.elapsed_frames += 1.0;
  }
  if fade.elapsed_frames >= fade.total_frames {
    voice.fade_in = None;
  }
}

/// Reads up to `left.len()` stereo samples and pads with silence.
fn pull_voice(voice: &mut Voice, left: &mut [f32], right: &mut [f32]) -> usize {
  let frames = left.len();
  let available = voice.consumer.slots() / CHANNELS;
  let count = available.min(frames);
  let mut read = 0;
  if count > 0
    && let Ok(chunk) = voice.consumer.read_chunk(count * CHANNELS)
  {
    let (first, second) = chunk.as_slices();
    let mut samples = first.iter().chain(second).copied();
    for (l, r) in left[..count].iter_mut().zip(&mut right[..count]) {
      *l = samples.next().unwrap_or(0.0);
      *r = samples.next().unwrap_or(0.0);
    }
    chunk.commit_all();
    read = count;
    apply_gain(voice, &mut left[..count], &mut right[..count]);
    apply_fade_in(voice, &mut left[..count], &mut right[..count]);
    voice
      .shared
      .consumed
      .fetch_add(count as u64, Ordering::AcqRel);
  }
  left[read..].fill(0.0);
  right[read..].fill(0.0);
  read
}

fn discard_all(voice: &mut Voice) {
  let slots = voice.consumer.slots();
  if slots > 0
    && let Ok(chunk) = voice.consumer.read_chunk(slots)
  {
    chunk.commit_all();
    voice
      .shared
      .consumed
      .fetch_add((slots / CHANNELS) as u64, Ordering::AcqRel);
  }
}

/// Mix: current voice and crossfade tail, both through the chain.
pub struct Mixer {
  chain: Chain,
  commands: Consumer<MixerCommand>,
  trash: Producer<Voice>,
  controls: Arc<MixerControls>,
  sample_rate: f32,
  current: Option<Voice>,
  queued: Option<Voice>,
  tail: Option<Tail>,
  paused: bool,
  applied_volume: (u32, bool),
  /// The mono flag has been set since the last [`MixerCommand::Vocals`].
  vocals_mono_told: bool,
  tail_left: Box<[f32; SCRATCH_FRAMES]>,
  tail_right: Box<[f32; SCRATCH_FRAMES]>,
}

impl Mixer {
  pub fn new(
    chain: Chain,
    commands: Consumer<MixerCommand>,
    trash: Producer<Voice>,
    controls: Arc<MixerControls>,
    sample_rate: f32,
  ) -> Self {
    Self {
      chain,
      commands,
      trash,
      controls,
      sample_rate,
      current: None,
      queued: None,
      tail: None,
      paused: false,
      applied_volume: (f32::NAN.to_bits(), false),
      vocals_mono_told: false,
      tail_left: Box::new([0.0; SCRATCH_FRAMES]),
      tail_right: Box::new([0.0; SCRATCH_FRAMES]),
    }
  }

  fn apply_commands(&mut self) {
    while let Ok(command) = self.commands.pop() {
      match command {
        MixerCommand::SetVoice(voice) => {
          self.drop_queued();
          self.drop_tail();
          if let Some(old) = self.current.replace(voice) {
            retire(&mut self.trash, old);
          }
        }
        MixerCommand::ClearVoice => {
          self.drop_queued();
          self.drop_tail();
          if let Some(old) = self.current.take() {
            retire(&mut self.trash, old);
          }
        }
        MixerCommand::Queue(voice) => {
          self.drop_queued();
          self.queued = Some(voice);
        }
        MixerCommand::DropQueued => self.drop_queued(),
        MixerCommand::Crossfade { next, seconds } => {
          self.drop_queued();
          self.start_crossfade(next, seconds);
        }
        MixerCommand::Settings(settings) => self.chain.set_settings(&settings),
        MixerCommand::Hq { enabled, settings } => self.chain.set_hq(enabled, &settings),
        MixerCommand::Vocals(lowered) => {
          self.chain.set_vocals_lowered(lowered);
          self.vocals_mono_told = false;
          self.controls.vocals_mono.store(false, Ordering::Relaxed);
        }
        MixerCommand::VocalCut(cut) => self.chain.set_vocal_cut(cut),
        MixerCommand::FadeOut(seconds) => self.chain.fade_out(seconds),
        MixerCommand::FadeIn(seconds) => self.chain.fade_in(seconds),
        MixerCommand::BeginPauseFade => self.chain.begin_pause_fade(),
        MixerCommand::Pause => {
          self.paused = true;
          self.chain.flush_effects();
        }
        MixerCommand::Resume => {
          self.paused = false;
          self.chain.end_pause_fade();
        }
        MixerCommand::FlushEffects => self.chain.flush_effects(),
      }
    }
  }

  fn drop_queued(&mut self) {
    if let Some(voice) = self.queued.take() {
      retire(&mut self.trash, voice);
    }
  }

  fn drop_tail(&mut self) {
    if let Some(tail) = self.tail.take() {
      retire(&mut self.trash, tail.voice);
    }
  }

  fn start_crossfade(&mut self, mut next: Voice, seconds: f32) {
    self.drop_tail();
    // `max` also turns a NaN into the minimum.
    let total_frames = seconds.max(MIN_TAIL_SECONDS) * self.sample_rate;
    next.fade_in = Some(FadeIn {
      elapsed_frames: 0.0,
      total_frames,
    });
    if let Some(old) = self.current.replace(next) {
      self.tail = Some(Tail {
        voice: old,
        elapsed_frames: 0.0,
        total_frames,
      });
    }
  }

  fn apply_controls(&mut self) {
    let (volume, muted) = self.controls.volume();
    if self.applied_volume != (volume.to_bits(), muted) {
      self.applied_volume = (volume.to_bits(), muted);
      self.chain.set_volume(volume, muted);
    }
  }

  /// Fills the stereo output.
  pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
    self.apply_commands();
    self.apply_controls();
    let read = self.pull_current(left, right);
    // The tail falls as the incoming voice rises: it waits for the samples of a slow opening, not for a voice that
    // has nothing left to give.
    let drained = self
      .current
      .as_ref()
      .is_some_and(|voice| voice.shared.is_drained());
    let advance = if drained { left.len() } else { read };
    let tail = self.mix_tail(left, right, advance);
    self.chain.set_ambience_gate(read > 0 || tail);
    self.chain.process(left, right);
    if !self.vocals_mono_told && self.chain.vocals_are_mono() {
      self.vocals_mono_told = true;
      self.controls.vocals_mono.store(true, Ordering::Relaxed);
    }
  }

  /// Number of frames given by the current voice.
  fn pull_current(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
    let Some(voice) = &mut self.current else {
      left.fill(0.0);
      right.fill(0.0);
      return 0;
    };
    let shared = &voice.shared;
    let request = shared.seek_request.load(Ordering::Acquire);
    if request != shared.seek_ack.load(Ordering::Relaxed) {
      discard_all(voice);
      let shared = &voice.shared;
      if shared.seek_decoded.load(Ordering::Acquire) == request {
        shared.seek_ack.store(request, Ordering::Release);
      }
      left.fill(0.0);
      right.fill(0.0);
      return 0;
    }
    if self.paused {
      left.fill(0.0);
      right.fill(0.0);
      return 0;
    }
    // Loaded before the buffer is read: a voice seen as finished has all its samples in it.
    let finished = voice.shared.finished.load(Ordering::Acquire);
    let mut read = pull_voice(voice, left, right);
    if finished && voice.consumer.is_empty() && self.take_queued() {
      // The rest of the block, to the sample: nothing if the old voice filled it.
      if let Some(voice) = &mut self.current {
        read += pull_voice(voice, &mut left[read..], &mut right[read..]);
      }
    }
    let Some(voice) = &self.current else {
      return read;
    };
    let shared = &voice.shared;
    if shared.finished.load(Ordering::Acquire) && voice.consumer.is_empty() {
      shared.drained.store(true, Ordering::Release);
      shared.starved.store(false, Ordering::Relaxed);
    } else {
      shared.starved.store(read < left.len(), Ordering::Relaxed);
    }
    read
  }

  /// The waiting voice becomes the current one, if it has samples and the control has not dropped it.
  fn take_queued(&mut self) -> bool {
    let ready = self
      .queued
      .as_ref()
      .is_some_and(|next| next.consumer.slots() >= CHANNELS && next.shared.start_turn());
    if ready && let Some(old) = std::mem::replace(&mut self.current, self.queued.take()) {
      retire(&mut self.trash, old);
    }
    ready
  }

  /// Adds the tail to `left` and `right`, its fall following the first `advance` frames. True if it gave samples.
  fn mix_tail(&mut self, left: &mut [f32], right: &mut [f32], advance: usize) -> bool {
    let Some(tail) = &mut self.tail else {
      return false;
    };
    if self.paused {
      return false;
    }
    let (mut read, mut frame, mut done) = (0, 0, false);
    for (out_left, out_right) in left
      .chunks_mut(SCRATCH_FRAMES)
      .zip(right.chunks_mut(SCRATCH_FRAMES))
    {
      let frames = out_left.len();
      let (tail_left, tail_right) = (
        &mut self.tail_left[..frames],
        &mut self.tail_right[..frames],
      );
      read += pull_voice(&mut tail.voice, tail_left, tail_right);
      let samples = tail_left.iter().zip(tail_right.iter());
      for ((l, r), (tl, tr)) in out_left.iter_mut().zip(out_right.iter_mut()).zip(samples) {
        let progress = (tail.elapsed_frames / tail.total_frames).min(1.0);
        let gain = (progress * FRAC_PI_2).cos();
        *l += tl * gain;
        *r += tr * gain;
        if frame < advance {
          tail.elapsed_frames += 1.0;
        }
        frame += 1;
      }
      if tail.elapsed_frames >= tail.total_frames {
        done = true;
        break;
      }
    }
    if done {
      self.drop_tail();
    }
    read > 0
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::dsp::ChainConfig;
  use crate::dsp::waveshaper::Oversample;

  const RATE: u32 = 48_000;

  struct Fixture {
    mixer: Mixer,
    commands: Producer<MixerCommand>,
    trash: Consumer<Voice>,
    controls: Arc<MixerControls>,
  }

  fn fixture() -> Fixture {
    fixture_with(false)
  }

  fn fixture_with(output_stage: bool) -> Fixture {
    let chain = Chain::new(ChainConfig {
      sample_rate: f64::from(RATE),
      hq_oversample: Oversample::X2,
      output_stage,
    });
    let (commands, command_rx) = rtrb::RingBuffer::new(32);
    let (trash_tx, trash) = rtrb::RingBuffer::new(8);
    let controls = Arc::new(MixerControls::new(1.0, false));
    let mixer = Mixer::new(chain, command_rx, trash_tx, controls.clone(), RATE as f32);
    Fixture {
      mixer,
      commands,
      trash,
      controls,
    }
  }

  fn send(fixture: &mut Fixture, command: MixerCommand) {
    assert!(fixture.commands.push(command).is_ok(), "command queue full");
  }

  fn filled_voice(value: f32, frames: usize) -> (Voice, Arc<VoiceShared>, Producer<f32>) {
    let (mut producer, voice, shared) = voice_channel(frames.max(64), RATE);
    for _ in 0..frames * CHANNELS {
      assert!(producer.push(value).is_ok());
    }
    (voice, shared, producer)
  }

  fn render(fixture: &mut Fixture, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![9.0; frames], vec![9.0; frames]);
    fixture.mixer.render(&mut left, &mut right);
    (left, right)
  }

  fn push_sine(producer: &mut Producer<f32>, freq: f32, amplitude: f32, frames: usize) {
    for i in 0..frames {
      let t = i as f32 / RATE as f32;
      let value = amplitude * (std::f32::consts::TAU * freq * t).sin();
      for _ in 0..CHANNELS {
        assert!(producer.push(value).is_ok());
      }
    }
  }

  fn sine_voice(
    freq: f32,
    amplitude: f32,
    seconds: usize,
  ) -> (Voice, Arc<VoiceShared>, Producer<f32>) {
    let frames = RATE as usize * seconds;
    let (mut producer, voice, shared) = voice_channel(frames, RATE);
    push_sine(&mut producer, freq, amplitude, frames);
    (voice, shared, producer)
  }

  /// Left channel of `frames`, rendered in blocks the size of a callback's.
  fn render_blocks(fixture: &mut Fixture, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    while out.len() < frames {
      out.extend(render(fixture, 480.min(frames - out.len())).0);
    }
    out
  }

  fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |max, v| max.max(v.abs()))
  }

  fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt()
  }

  #[test]
  fn empty_mixer_outputs_silence() {
    let mut f = fixture();
    let (left, right) = render(&mut f, 256);
    assert!(left.iter().chain(&right).all(|v| *v == 0.0));
  }

  #[test]
  fn voice_samples_reach_the_output_and_are_counted() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 480);
    send(&mut f, MixerCommand::SetVoice(voice));
    let (left, right) = render(&mut f, 128);
    assert!((left[64] - 0.5).abs() < 1e-6 && (right[64] - 0.5).abs() < 1e-6);
    assert_eq!(shared.consumed.load(Ordering::Relaxed), 128);
  }

  #[test]
  fn interleaved_channels_stay_separated() {
    let mut f = fixture();
    let (mut producer, voice, _shared) = voice_channel(64, RATE);
    for _ in 0..16 {
      assert!(producer.push(0.25).is_ok());
      assert!(producer.push(-0.25).is_ok());
    }
    send(&mut f, MixerCommand::SetVoice(voice));
    let (left, right) = render(&mut f, 16);
    assert!((left[8] - 0.25).abs() < 1e-6);
    assert!((right[8] + 0.25).abs() < 1e-6);
  }

  #[test]
  fn underrun_outputs_silence_and_flags_starvation() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 64);
    send(&mut f, MixerCommand::SetVoice(voice));
    let (left, _) = render(&mut f, 128);
    assert!((left[32] - 0.5).abs() < 1e-6);
    assert_eq!(left[100], 0.0);
    assert!(shared.is_starved());
    assert!(!shared.is_drained());
  }

  #[test]
  fn finished_voice_reports_drained_once_empty() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 64);
    shared.mark_finished();
    send(&mut f, MixerCommand::SetVoice(voice));
    render(&mut f, 32);
    assert!(!shared.is_drained());
    render(&mut f, 64);
    assert!(shared.is_drained());
    assert!(!shared.is_starved(), "end of track: no waiting for data");
  }

  #[test]
  fn pause_stops_consuming_and_resume_continues() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 480);
    send(&mut f, MixerCommand::SetVoice(voice));
    render(&mut f, 64);
    send(&mut f, MixerCommand::Pause);
    let (left, _) = render(&mut f, 64);
    assert!(left.iter().all(|v| *v == 0.0));
    assert_eq!(shared.consumed.load(Ordering::Relaxed), 64);
    assert!(!shared.is_starved());
    send(&mut f, MixerCommand::Resume);
    let (left, _) = render(&mut f, 64);
    assert!((left[32] - 0.5).abs() < 1e-6);
    assert_eq!(shared.consumed.load(Ordering::Relaxed), 128);
  }

  #[test]
  fn seek_discards_old_audio_until_the_decoder_is_ready() {
    let mut f = fixture();
    let (voice, shared, mut producer) = filled_voice(0.5, 256);
    send(&mut f, MixerCommand::SetVoice(voice));
    render(&mut f, 16);
    let generation = shared.request_seek();
    let (left, _) = render(&mut f, 64);
    assert!(
      left.iter().all(|v| *v == 0.0),
      "old sound cut as soon as requested"
    );
    assert!(!shared.seek_acknowledged(generation));

    shared.mark_seek_decoded(generation);
    render(&mut f, 16);
    assert!(shared.seek_acknowledged(generation));
    for _ in 0..64 * CHANNELS {
      assert!(producer.push(0.75).is_ok());
    }
    let (left, _) = render(&mut f, 64);
    assert!((left[10] - 0.75).abs() < 1e-6);
  }

  #[test]
  fn replacing_the_voice_sends_the_old_one_to_the_trash() {
    let mut f = fixture();
    let (first, _a, _pa) = filled_voice(0.5, 64);
    let (second, _b, _pb) = filled_voice(0.25, 64);
    send(&mut f, MixerCommand::SetVoice(first));
    render(&mut f, 16);
    send(&mut f, MixerCommand::SetVoice(second));
    let (left, _) = render(&mut f, 16);
    assert!((left[8] - 0.25).abs() < 1e-6);
    assert!(
      f.trash.pop().is_ok(),
      "old voice reclaimed outside the callback"
    );
  }

  #[test]
  fn the_tail_falls_as_a_cosine_while_the_next_title_plays() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.5, 48_000);
    let (next, _b, _pb) = filled_voice(0.0, 48_000);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 128);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.5 });
    let frames = 24_000;
    let (left, _) = render(&mut f, frames);
    let at = |seconds: f32| left[(seconds * RATE as f32) as usize];
    let expected = |seconds: f32| 0.5 * (seconds / 0.5 * FRAC_PI_2).cos();
    for seconds in [0.1f32, 0.25, 0.4] {
      assert!(
        (at(seconds) - expected(seconds)).abs() < 2e-3,
        "at {seconds} s: {}",
        at(seconds)
      );
    }
    let (left, _) = render(&mut f, 256);
    assert!(left.iter().all(|v| v.abs() < 1e-6), "tail finished");
    assert!(f.trash.pop().is_ok(), "tail returned to the control");
  }

  #[test]
  fn the_tail_stays_full_until_the_next_title_gives_samples() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.5, 96_000);
    let (mut producer, next, _shared) = voice_channel(48_000, RATE);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 128);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.5 });
    let (left, _) = render(&mut f, 48_000);
    assert!((left[47_999] - 0.5).abs() < 1e-6, "{}", left[47_999]);
    for _ in 0..24_000 * CHANNELS {
      assert!(producer.push(0.0).is_ok());
    }
    let (left, _) = render(&mut f, 12_000);
    let want = 0.5 * (0.5 * FRAC_PI_2).cos();
    assert!((left[11_999] - want).abs() < 2e-3, "{}", left[11_999]);
  }

  #[test]
  fn the_tail_ends_when_the_next_title_is_shorter_than_the_crossfade() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.5, 96_000);
    let (next, shared, _pb) = filled_voice(0.0, 4_800);
    shared.mark_finished();
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 128);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.5 });
    let out = render_blocks(&mut f, 48_000);
    assert_eq!(peak(&out[30_000..]), 0.0);
    assert!(f.trash.pop().is_ok(), "tail returned to the control");
  }

  #[test]
  fn next_title_fades_in_from_its_first_samples() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.0, 48_000);
    let (mut producer, next, _shared) = voice_channel(48_000, RATE);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 64);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.5 });
    // The fade waits for the first samples: a slow load does not consume it.
    render(&mut f, 4800);
    let frames = 24_000;
    for _ in 0..frames * CHANNELS {
      assert!(producer.push(1.0).is_ok());
    }
    let (left, _) = render(&mut f, frames);
    assert!(left[0] < 0.01, "start at {}", left[0]);
    let middle = left[(0.25 * RATE as f32) as usize];
    let want = (0.5 * FRAC_PI_2).sin();
    assert!(
      (middle - want).abs() < 1e-3,
      "middle {middle} instead of {want}"
    );
    assert!(
      (left[frames - 1] - 1.0).abs() < 1e-3,
      "end {}",
      left[frames - 1]
    );
  }

  #[test]
  fn next_title_fades_in_over_the_whole_crossfade() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.0, 48_000);
    let (mut producer, next, _shared) = voice_channel(96_000, RATE);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 64);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 2.0 });
    let frames = 96_000;
    for _ in 0..frames * CHANNELS {
      assert!(producer.push(1.0).is_ok());
    }
    let (left, _) = render(&mut f, frames);
    let middle = left[frames / 2];
    let want = (0.5 * FRAC_PI_2).sin();
    assert!(
      (middle - want).abs() < 1e-3,
      "middle {middle} instead of {want}"
    );
    assert!(
      (left[frames - 1] - 1.0).abs() < 1e-3,
      "end {}",
      left[frames - 1]
    );
  }

  /// Level of each 20 ms window of a 2 s crossfade between two tones of equal level, in dB from one tone alone.
  fn crossfade_levels(open_delay: usize) -> Vec<f32> {
    let mut f = fixture();
    let (old, _a, _pa) = sine_voice(500.0, 0.2, 4);
    let (mut producer, new, _shared) = voice_channel(RATE as usize * 3, RATE);
    send(&mut f, MixerCommand::SetVoice(old));
    render(&mut f, 480);
    send(
      &mut f,
      MixerCommand::Crossfade {
        next: new,
        seconds: 2.0,
      },
    );
    let mut out = render_blocks(&mut f, open_delay);
    push_sine(&mut producer, 850.0, 0.2, RATE as usize * 3);
    out.extend(render_blocks(&mut f, RATE as usize * 5 / 2));
    let alone = 0.2 / 2f32.sqrt();
    out
      .as_chunks::<960>()
      .0
      .iter()
      .map(|window| 20.0 * (rms(window) / alone).log10())
      .collect()
  }

  #[test]
  fn a_crossfade_has_no_dip() {
    for delay in [0, 14_400] {
      for (window, db) in crossfade_levels(delay).into_iter().enumerate() {
        assert!(db.abs() < 1.0, "delay {delay}, window {window}: {db} dB");
      }
    }
  }

  #[test]
  fn two_loud_titles_stay_under_the_limiter() {
    let loud = |freq: f32| {
      let (voice, shared, producer) = sine_voice(freq, 0.5, 4);
      shared.set_gain_db(6.0);
      (voice, shared, producer)
    };
    let heard = |crossfade: bool| {
      let mut f = fixture_with(true);
      let (old, _a, _pa) = loud(500.0);
      let (new, _b, _pb) = loud(850.0);
      send(&mut f, MixerCommand::SetVoice(old));
      render_blocks(&mut f, 24_000);
      if crossfade {
        send(
          &mut f,
          MixerCommand::Crossfade {
            next: new,
            seconds: 2.0,
          },
        );
      }
      peak(&render_blocks(&mut f, 96_000))
    };
    let (alone, both) = (heard(false), heard(true));
    // The beat of two tones is faster than the attack: within 1 dB, and never past full scale.
    assert!(
      both < alone * 1.12 && both <= 1.0,
      "{both} for {alone} alone"
    );
  }

  #[test]
  fn the_equalizer_applies_to_the_tail() {
    let heard = |gain: f32| {
      let mut f = fixture();
      let mut settings = AudioSettings::default();
      settings.eq.bands = [gain; 10];
      send(&mut f, MixerCommand::Settings(settings));
      let (old, _a, _pa) = sine_voice(500.0, 0.2, 2);
      let (new, _b, _pb) = sine_voice(500.0, 0.0, 0);
      send(&mut f, MixerCommand::SetVoice(old));
      render_blocks(&mut f, 24_000);
      send(
        &mut f,
        MixerCommand::Crossfade {
          next: new,
          seconds: 1.0,
        },
      );
      rms(&render_blocks(&mut f, 24_000))
    };
    let (flat, cut) = (heard(0.0), heard(-12.0));
    assert!(cut < flat * 0.5, "{cut} for {flat} without equalizer");
  }

  #[test]
  fn replacing_or_clearing_the_voice_removes_the_tail() {
    for clear in [false, true] {
      let mut f = fixture();
      let (current, _a, _pa) = filled_voice(0.5, 48_000);
      let (next, _b, _pb) = filled_voice(0.25, 48_000);
      let (third, _c, _pc) = filled_voice(0.0, 48_000);
      send(&mut f, MixerCommand::SetVoice(current));
      render(&mut f, 128);
      send(&mut f, MixerCommand::Crossfade { next, seconds: 2.0 });
      render(&mut f, 128);
      send(
        &mut f,
        if clear {
          MixerCommand::ClearVoice
        } else {
          MixerCommand::SetVoice(third)
        },
      );
      let (left, _) = render(&mut f, 128);
      assert_eq!(peak(&left), 0.0, "clear {clear}");
      assert!(f.trash.pop().is_ok() && f.trash.pop().is_ok());
    }
  }

  #[test]
  fn crossfade_duration_has_a_minimum_of_half_a_second() {
    let mut f = fixture();
    let (current, _a, _pa) = filled_voice(0.5, 48_000);
    let (next, _b, _pb) = filled_voice(0.0, 48_000);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 16);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.1 });
    let (left, _) = render(&mut f, 12_000);
    assert!(left[11_000] > 0.05, "still audible after 0.23 s");
  }

  #[test]
  fn the_tail_follows_the_user_volume_squared_times_master() {
    let mut f = fixture();
    f.controls.set_volume(0.5, false);
    send(
      &mut f,
      MixerCommand::Settings(AudioSettings {
        volume: 0.8,
        ..AudioSettings::default()
      }),
    );
    let (current, _a, _pa) = filled_voice(1.0, 48_000);
    let (next, _b, _pb) = filled_voice(0.0, 48_000);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 256);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 1.0 });
    let (left, _) = render(&mut f, 64);
    assert!((left[1] - 0.25 * 0.8).abs() < 2e-3, "{}", left[1]);
  }

  #[test]
  fn a_silent_volume_stays_silent_through_a_crossfade() {
    let mut f = fixture();
    f.controls.set_volume(0.0, false);
    let (current, _a, _pa) = filled_voice(1.0, 48_000);
    let (next, _b, _pb) = filled_voice(1.0, 48_000);
    send(&mut f, MixerCommand::SetVoice(current));
    render(&mut f, 256);
    send(&mut f, MixerCommand::Crossfade { next, seconds: 0.5 });
    assert_eq!(peak(&render_blocks(&mut f, 30_000)), 0.0);
    assert!(f.trash.pop().is_ok(), "tail returned to the control");
  }

  #[test]
  fn controls_apply_volume_without_a_command() {
    let mut f = fixture();
    let (voice, _shared, _producer) = filled_voice(1.0, 4800);
    send(&mut f, MixerCommand::SetVoice(voice));
    f.controls.set_volume(0.5, false);
    render(&mut f, 256);
    let (left, _) = render(&mut f, 64);
    assert!((left[32] - 0.25).abs() < 1e-5);
  }

  #[test]
  fn position_follows_the_consumed_samples_and_the_speed() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 48_000);
    shared.record_segment(0, Duration::from_secs(10), 1.5);
    send(&mut f, MixerCommand::SetVoice(voice));
    render(&mut f, 4800);
    let got = shared.position().expect("position").as_secs_f64();
    assert!((got - 10.15).abs() < 1e-6, "{got}");
  }

  /// Peak of the last of `count` blocks of 100 ms.
  fn peak_after(fixture: &mut Fixture, count: usize) -> f32 {
    let mut peak = 0.0;
    for _ in 0..count {
      let (left, _) = render(fixture, RATE as usize / 10);
      peak = left.iter().fold(0.0f32, |max, v| max.max(v.abs()));
    }
    peak
  }

  #[test]
  fn the_rain_sounds_only_while_a_voice_plays() {
    let mut f = fixture();
    send(
      &mut f,
      MixerCommand::Settings(AudioSettings {
        rain: 100.0,
        ..AudioSettings::default()
      }),
    );
    assert_eq!(peak_after(&mut f, 5), 0.0, "no voice");
    let (voice, shared, _producer) = filled_voice(0.0, RATE as usize * 2);
    shared.mark_finished();
    send(&mut f, MixerCommand::SetVoice(voice));
    assert!(peak_after(&mut f, 10) > 0.01, "playing");
    send(&mut f, MixerCommand::Pause);
    assert_eq!(peak_after(&mut f, 5), 0.0, "paused");
    send(&mut f, MixerCommand::Resume);
    assert!(peak_after(&mut f, 5) > 0.01, "resumed");
    assert_eq!(peak_after(&mut f, 20), 0.0, "end of the queue");
  }

  /// Level in dB of a settled constant signal at `volume`, with a track gain.
  fn level_at(volume: f32, gain_db: f32) -> f32 {
    let mut f = fixture();
    f.controls.set_volume(volume, false);
    let (voice, shared, _producer) = filled_voice(0.1, 4800);
    shared.set_gain_db(gain_db);
    send(&mut f, MixerCommand::SetVoice(voice));
    render(&mut f, 1024);
    let (left, _) = render(&mut f, 64);
    20.0 * left[32].log10()
  }

  #[test]
  fn the_volume_keeps_its_effect_over_a_track_gain() {
    for gain in [0.0, 6.0] {
      let drop = level_at(1.0, gain) - level_at(0.4, gain);
      assert!((drop - 15.92).abs() < 0.05, "gain {gain}: {drop} dB");
    }
    let raised = level_at(0.4, 6.0) - level_at(0.4, 0.0);
    assert!((raised - 6.0).abs() < 0.01, "{raised} dB");
  }

  #[test]
  fn the_gain_of_a_voice_applies_from_its_first_sample() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.25, 480);
    shared.set_gain_db(6.0);
    send(&mut f, MixerCommand::SetVoice(voice));
    let (left, right) = render(&mut f, 64);
    let want = 0.25 * 10f32.powf(0.3);
    assert!((left[0] - want).abs() < 1e-6, "{}", left[0]);
    assert!((right[0] - want).abs() < 1e-6, "{}", right[0]);
  }

  #[test]
  fn a_gain_change_during_playback_has_no_step() {
    let mut f = fixture();
    let (voice, shared, _producer) = filled_voice(0.5, 48_000);
    send(&mut f, MixerCommand::SetVoice(voice));
    let (before, _) = render(&mut f, 64);
    shared.set_gain_db(-12.0);
    let (after, _) = render(&mut f, 2_400);
    let mut previous = before[63];
    for value in &after {
      assert!(
        (value - previous).abs() < 0.002,
        "step {previous} -> {value}"
      );
      previous = *value;
    }
    let want = 0.5 * 10f32.powf(-0.6);
    assert!(
      (after[960] - want).abs() < 0.01,
      "{} after 20 ms",
      after[960]
    );
    assert!((after[2_399] - want).abs() < 1e-4, "{}", after[2_399]);
  }

  #[test]
  fn each_side_of_a_crossfade_keeps_its_own_gain() {
    let heard = |current: f32, next: f32| {
      let mut f = fixture();
      let (old, old_shared, _a) = filled_voice(current, 48_000);
      let (new, new_shared, _b) = filled_voice(next, 48_000);
      old_shared.set_gain_db(-6.0);
      new_shared.set_gain_db(6.0);
      send(&mut f, MixerCommand::SetVoice(old));
      render(&mut f, 128);
      send(
        &mut f,
        MixerCommand::Crossfade {
          next: new,
          seconds: 0.5,
        },
      );
      render(&mut f, 30_000).0
    };
    let tail = heard(0.5, 0.0);
    let want = 0.5 * 10f32.powf(-0.3);
    assert!(
      (tail[0] - want).abs() < 2e-3,
      "{} instead of {want}",
      tail[0]
    );
    let next = heard(0.0, 0.25);
    let want = 0.25 * 10f32.powf(0.3);
    assert!((next[29_999] - want).abs() < 2e-3, "{}", next[29_999]);
  }

  fn queued_voice(value: f32, frames: usize) -> (Voice, Arc<VoiceShared>, Producer<f32>) {
    let (voice, shared, producer) = filled_voice(value, frames);
    shared.wait_turn();
    (voice, shared, producer)
  }

  #[test]
  fn a_queued_voice_takes_over_at_the_last_sample() {
    // The current voice ends inside a block, then exactly with one.
    for frames in [100, 128] {
      let mut f = fixture();
      let (current, old, _a) = filled_voice(0.5, frames);
      old.mark_finished();
      let (next, shared, _b) = queued_voice(0.25, 480);
      send(&mut f, MixerCommand::SetVoice(current));
      send(&mut f, MixerCommand::Queue(next));
      let mut out = render(&mut f, 64).0;
      out.extend(render(&mut f, 64).0);
      assert!(shared.has_started(), "{frames} frames");
      out.extend(render(&mut f, 64).0);
      for (i, value) in out.iter().enumerate() {
        let want = if i < frames { 0.5 } else { 0.25 };
        assert!(
          (value - want).abs() < 1e-6,
          "{frames} frames, sample {i}: {value}"
        );
      }
      assert!(!old.is_drained(), "no end to report");
      assert_eq!(old.consumed_frames(), frames as u64);
      assert_eq!(shared.consumed_frames(), 192 - frames as u64);
      assert!(f.trash.pop().is_ok(), "old voice returned to the control");
    }
  }

  #[test]
  fn a_queued_voice_waits_for_samples_the_end_and_the_resume() {
    let mut f = fixture();
    let (current, old, _a) = filled_voice(0.5, 64);
    let (mut producer, next, shared) = voice_channel(480, RATE);
    shared.wait_turn();
    send(&mut f, MixerCommand::SetVoice(current));
    send(&mut f, MixerCommand::Queue(next));
    render(&mut f, 128);
    assert!(!shared.has_started(), "the current one is not finished");
    old.mark_finished();
    render(&mut f, 128);
    assert!(!shared.has_started(), "nothing to play yet");
    assert!(old.is_drained());
    send(&mut f, MixerCommand::Pause);
    for _ in 0..128 * CHANNELS {
      assert!(producer.push(0.25).is_ok());
    }
    render(&mut f, 128);
    assert!(!shared.has_started(), "paused");
    send(&mut f, MixerCommand::Resume);
    let (left, _) = render(&mut f, 128);
    assert!(shared.has_started());
    assert!((left[0] - 0.25).abs() < 1e-6);
  }

  #[test]
  fn a_dropped_or_replaced_queued_voice_never_plays() {
    for case in 0..5 {
      let mut f = fixture();
      let (current, old, _a) = filled_voice(0.5, 64);
      let (next, shared, _b) = queued_voice(0.25, 480);
      send(&mut f, MixerCommand::SetVoice(current));
      send(&mut f, MixerCommand::Queue(next));
      render(&mut f, 16);
      let (other, _c, _pc) = queued_voice(0.0, 480);
      match case {
        0 => send(&mut f, MixerCommand::DropQueued),
        1 => send(&mut f, MixerCommand::Queue(other)),
        2 => send(&mut f, MixerCommand::SetVoice(other)),
        3 => send(&mut f, MixerCommand::ClearVoice),
        _ => send(
          &mut f,
          MixerCommand::Crossfade {
            next: other,
            seconds: 0.5,
          },
        ),
      }
      old.mark_finished();
      render(&mut f, 128);
      render(&mut f, 128);
      assert!(!shared.has_started(), "case {case}");
      assert_eq!(shared.consumed_frames(), 0, "case {case}");
      assert!(
        f.trash.pop().is_ok(),
        "case {case}: returned to the control"
      );
    }
  }

  #[test]
  fn a_voice_dropped_by_the_control_is_not_taken() {
    let mut f = fixture();
    let (current, old, _a) = filled_voice(0.5, 64);
    old.mark_finished();
    let (next, shared, _b) = queued_voice(0.25, 480);
    send(&mut f, MixerCommand::SetVoice(current));
    send(&mut f, MixerCommand::Queue(next));
    assert!(shared.drop_turn());
    let (left, _) = render(&mut f, 128);
    assert_eq!(left[100], 0.0);
    assert!(old.is_drained());
  }

  /// Renders `seconds` in blocks of 10 ms, counting the mono flags taken meanwhile.
  fn flags_over(f: &mut Fixture, seconds: usize) -> usize {
    (0..seconds * 100).fold(0, |flags, _| {
      render(f, 480);
      flags + usize::from(f.controls.take_vocals_mono())
    })
  }

  #[test]
  fn a_mono_voice_is_flagged_once_and_never_after_the_cut_is_switched_off() {
    let mut f = fixture();
    let frames = 16 * RATE as usize;
    let (mut producer, voice, _shared) = voice_channel(frames, RATE);
    push_sine(&mut producer, 1_000.0, 0.3, frames);
    send(&mut f, MixerCommand::SetVoice(voice));
    assert_eq!(flags_over(&mut f, 4), 0, "cut off");
    send(&mut f, MixerCommand::Vocals(true));
    assert_eq!(flags_over(&mut f, 4), 1);
    send(&mut f, MixerCommand::Vocals(false));
    assert_eq!(flags_over(&mut f, 1), 0);
    // A flag not taken before the switch off would warn about the next title.
    send(&mut f, MixerCommand::Vocals(true));
    for _ in 0..400 {
      render(&mut f, 480);
    }
    send(&mut f, MixerCommand::Vocals(false));
    render(&mut f, 480);
    assert!(!f.controls.take_vocals_mono());
  }
}
