//! Lowers what is mixed in the middle of the stereo image, most often the lead vocals.
//!
//! A sliding transform finds, frequency by frequency, the part both channels share (the centre). Only that part is
//! rebuilt, then subtracted from the input delayed by one window: everything else stays the original, to the sample.

use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Share of the centre taken away unless set otherwise: -20 dB on a bare voice, 12 to 13 dB measured on a real song,
/// with fewer artefacts than all of it.
pub const CUT_DEFAULT: f32 = 0.9;
/// Shares that can be asked for.
pub const CUT_RANGE: (f32, f32) = (0.3, 1.0);
/// Windows covering each sample. Their square root Hann windows, twice over, add up to half of this.
const OVERLAP: usize = 4;
/// Band in Hz: nothing below the first edge or above the last, everything between the two middle ones.
const BAND: [f64; 4] = [120.0, 180.0, 6_500.0, 8_000.0];
/// Crossfade with the delayed signal. Short: both are heard together, which is an echo.
const FADE_SECONDS: f64 = 0.03;
/// Time the vocals take to leave and to come back, within the delayed signal.
const SWITCH_SECONDS: f64 = 0.5;
/// Side to middle energy under which the input is taken as mono (-40 dB, codec noise included).
const STEREO_RATIO: f32 = 1e-4;
/// Mean square of `left + right` in the band above which a window counts as audible (about -60 dBFS).
const AUDIBLE: f32 = 1e-6;
/// Power of a bin under which its share of centre is not worth computing.
const POWER_FLOOR: f32 = 1e-12;
const SMOOTHING_SECONDS: f64 = 1.0;
/// A bin whose side is this far under its middle, in power, tells how the centre is balanced.
const CENTRAL_RATIO: f32 = 0.1;
/// Bounds of the gain that levels the centre: 3 dB between the channels.
const BALANCE_RANGE: (f32, f32) = (0.841_4, 1.188_5);
/// Share of the way to the new balance made at each sample.
const BALANCE_STEP: f32 = 1e-3;
const MONO_SECONDS: f64 = 3.0;
/// Larger or non-finite samples are taken as silence, so that they cannot poison what is kept.
const SAMPLE_LIMIT: f32 = 1e6;

fn window_size(sample_rate: f64) -> usize {
  if sample_rate <= 50_000.0 {
    2_048
  } else if sample_rate <= 100_000.0 {
    4_096
  } else {
    8_192
  }
}

/// Share of the centre to take at `freq`, with cosine transitions.
fn band_gain(freq: f64) -> f32 {
  let [low, full_low, full_high, high] = BAND;
  let rise = ((freq - low) / (full_low - low)).clamp(0.0, 1.0);
  let fall = ((high - freq) / (high - full_high)).clamp(0.0, 1.0);
  (0.5 - 0.5 * (PI * rise.min(fall)).cos()) as f32
}

fn sanitize(sample: f32) -> f32 {
  if sample.abs() < SAMPLE_LIMIT {
    sample
  } else {
    0.0
  }
}

/// Vocal cut, off until [`VocalCut::set_enabled`]. Never switched on, it leaves the signal untouched and costs
/// nothing. On, the output is one window late, and stays so once off: going back and forth would play that window
/// twice at each switch. All the memory is taken by [`VocalCut::new`].
pub struct VocalCut {
  forward: Arc<dyn Fft<f32>>,
  inverse: Arc<dyn Fft<f32>>,
  scratch: Box<[Complex32]>,
  frame: Box<[Complex32]>,
  window: Box<[f32]>,
  /// [`band_gain`] of the bins below the Nyquist frequency.
  mask: Box<[f32]>,
  /// Last window of input, circular: the delay line and the input of the transform.
  delay: [Box<[f32]>; 2],
  /// Centre rebuilt so far for the samples of the delay line.
  centre: Box<[f32]>,
  /// Oldest sample of the delay line.
  pos: usize,
  /// Samples received since the buffers were empty, up to one window.
  filled: usize,
  /// Share of the centre taken now, on its way to `target`.
  cut: f32,
  target: f32,
  /// Change of `cut` per sample.
  cut_step: f32,
  /// Progress of the crossfade from the input to the delayed output.
  fade: u32,
  fade_frames: u32,
  /// Part of the cut in use: 0 when switched off, 1 when on, in between while the vocals leave or come back.
  strength: f32,
  strength_step: f32,
  /// Smoothed energies of the central bins, left and right.
  central: [f32; 2],
  /// Gain of the left that levels the centre, its inverse for the right. A record 0.5 dB louder on one side would
  /// otherwise leave 5 dB more of the voice there.
  balance: f32,
  balance_target: f32,
  smoothing: f32,
  /// Smoothed energies of `left + right` and `left - right` in the band.
  middle: f32,
  side: f32,
  stereo: bool,
  /// Audible samples heard while no stereo had been.
  unheard: usize,
  mono_after: usize,
  enabled: bool,
}

impl VocalCut {
  pub fn new(sample_rate: f64) -> Self {
    let size = window_size(sample_rate);
    let mut planner = FftPlanner::new();
    let forward = planner.plan_fft_forward(size);
    let inverse = planner.plan_fft_inverse(size);
    let scratch_len = forward
      .get_inplace_scratch_len()
      .max(inverse.get_inplace_scratch_len());
    let zeros = || vec![0.0; size].into_boxed_slice();
    Self {
      forward,
      inverse,
      scratch: vec![Complex32::default(); scratch_len].into_boxed_slice(),
      frame: vec![Complex32::default(); size].into_boxed_slice(),
      // Square root of a periodic Hann window.
      window: (0..size)
        .map(|n| (0.5 * TAU * n as f64 / size as f64).sin() as f32)
        .collect(),
      mask: (0..size / 2)
        .map(|k| band_gain(k as f64 * sample_rate / size as f64))
        .collect(),
      delay: [zeros(), zeros()],
      centre: zeros(),
      pos: 0,
      filled: 0,
      cut: CUT_DEFAULT,
      target: CUT_DEFAULT,
      cut_step: 0.0,
      fade: 0,
      fade_frames: ((FADE_SECONDS * sample_rate) as u32).max(1),
      strength: 0.0,
      strength_step: (1.0 / (SWITCH_SECONDS * sample_rate)) as f32,
      central: [0.0; 2],
      balance: 1.0,
      balance_target: 1.0,
      smoothing: (1.0 - (-((size / OVERLAP) as f64) / (sample_rate * SMOOTHING_SECONDS)).exp())
        as f32,
      middle: 0.0,
      side: 0.0,
      stereo: false,
      unheard: 0,
      mono_after: (MONO_SECONDS * sample_rate) as usize,
      enabled: false,
    }
  }

  /// Share of the centre to take, within [`CUT_RANGE`]; a value that is not a number gives the default. Heard, it moves
  /// over the time of a fade, sample by sample.
  pub fn set_cut(&mut self, cut: f32) {
    self.target = if cut.is_finite() {
      cut.clamp(CUT_RANGE.0, CUT_RANGE.1)
    } else {
      CUT_DEFAULT
    };
    if !self.enabled && self.fade == 0 {
      self.cut = self.target;
    }
    self.cut_step = (self.target - self.cut).abs() / self.fade_frames as f32;
  }

  /// Switching on is heard once the delay line is full. Both ways, the vocals move over [`SWITCH_SECONDS`].
  pub fn set_enabled(&mut self, enabled: bool) {
    if enabled == self.enabled {
      return;
    }
    self.enabled = enabled;
    if enabled {
      self.forget_stereo();
    } else if self.fade == 0 {
      self.reset();
    }
  }

  /// The input has had no stereo since the cut was switched on: there is nothing it can lower.
  pub fn is_mono(&self) -> bool {
    self.enabled && !self.stereo && self.unheard >= self.mono_after
  }

  fn forget_stereo(&mut self) {
    self.middle = 0.0;
    self.side = 0.0;
    self.stereo = false;
    self.unheard = 0;
  }

  fn reset(&mut self) {
    self.delay.iter_mut().for_each(|channel| channel.fill(0.0));
    self.centre.fill(0.0);
    self.pos = 0;
    self.filled = 0;
    self.fade = 0;
    self.strength = 0.0;
    self.central = [0.0; 2];
    self.balance = 1.0;
    self.balance_target = 1.0;
    self.cut = self.target;
    self.forget_stereo();
  }

  pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
    // Never switched on, or not long enough to fill the delay line.
    if !self.enabled && self.fade == 0 {
      return;
    }
    let size = self.window.len();
    let hop = size / OVERLAP;
    let frames = left.len().min(right.len());
    let mut done = 0;
    while done < frames {
      // A run never crosses a hop, hence never the end of the delay line.
      let run = (frames - done).min(hop - self.pos % hop);
      let (span, ring) = (done..done + run, self.pos..self.pos + run);
      let [delay_left, delay_right] = &mut self.delay;
      let (Some(left), Some(right), Some(delay_left), Some(delay_right), Some(centre)) = (
        left.get_mut(span.clone()),
        right.get_mut(span),
        delay_left.get_mut(ring.clone()),
        delay_right.get_mut(ring.clone()),
        self.centre.get_mut(ring),
      ) else {
        return;
      };
      let samples = left.iter_mut().zip(right);
      let delayed = delay_left.iter_mut().zip(delay_right).zip(centre);
      for ((l, r), ((old_left, old_right), centre)) in samples.zip(delayed) {
        if self.cut < self.target {
          self.cut = (self.cut + self.cut_step).min(self.target);
        } else if self.cut > self.target {
          self.cut = (self.cut - self.cut_step).max(self.target);
        }
        self.balance += BALANCE_STEP * (self.balance_target - self.balance);
        let removed = self.cut * self.strength * *centre;
        let (wet_left, wet_right) = (
          *old_left - removed / self.balance,
          *old_right - removed * self.balance,
        );
        *centre = 0.0;
        *old_left = sanitize(*l);
        *old_right = sanitize(*r);
        if self.filled < size {
          self.filled += 1;
          continue;
        }
        self.fade = (self.fade + 1).min(self.fade_frames);
        self.strength = if self.enabled {
          (self.strength + self.strength_step).min(1.0)
        } else {
          (self.strength - self.strength_step).max(0.0)
        };
        if self.fade == self.fade_frames {
          (*l, *r) = (wet_left, wet_right);
        } else if self.fade > 0 {
          let share = self.fade as f32 / self.fade_frames as f32;
          *l += share * (wet_left - *l);
          *r += share * (wet_right - *r);
        }
      }
      done += run;
      self.pos = (self.pos + run) % size;
      if self.pos.is_multiple_of(hop) && (self.enabled || self.strength > 0.0) {
        self.analyse();
      }
    }
  }

  /// Takes the last window, keeps its centre and adds it where the delay line will give these samples back.
  fn analyse(&mut self) {
    let size = self.window.len();
    let [left, right] = &self.delay;
    let oldest_first = left.iter().zip(right.iter()).cycle().skip(self.pos);
    // Left in the real part and right in the imaginary one: a single transform for both.
    for ((slot, weight), (l, r)) in self.frame.iter_mut().zip(&self.window).zip(oldest_first) {
      *slot = Complex32::new(l * weight, r * weight);
    }
    self
      .forward
      .process_with_scratch(&mut self.frame, &mut self.scratch);

    let (low, high) = self.frame.split_at_mut(size / 2);
    let (mut middle, mut side) = (0.0, 0.0);
    let mut central = [0.0; 2];
    let level = self.balance_target;
    let pairs = low.iter_mut().skip(1).zip(high.iter_mut().skip(1).rev());
    for ((bin, mirror), &mask) in pairs.zip(self.mask.iter().skip(1)) {
      let mirrored = mirror.conj();
      let l = (*bin + mirrored) * 0.5;
      let r = (*bin - mirrored) * Complex32::new(0.0, -0.5);
      if (l - r).norm_sqr() < CENTRAL_RATIO * (l + r).norm_sqr() {
        central[0] += mask * l.norm_sqr();
        central[1] += mask * r.norm_sqr();
      }
      let (l, r) = (l * level, r / level);
      let (sum, difference) = (l + r, l - r);
      let (sum_power, difference_power) = (sum.norm_sqr(), difference.norm_sqr());
      middle += mask * sum_power;
      side += mask * difference_power;
      // 0.5 in the middle (left = right = centre), 0 on one side or out of phase. The ratio of the powers, not of the
      // amplitudes: a real voice has some room around it, and would drop by 3 dB less.
      let alpha = if sum_power > POWER_FLOOR {
        (0.5 - 0.5 * difference_power / sum_power).max(0.0)
      } else {
        0.0
      };
      *bin = sum * (alpha * mask);
      *mirror = bin.conj();
    }
    // Neither has a mirror, and both are out of the band.
    for bin in [low.first_mut(), high.first_mut()].into_iter().flatten() {
      *bin = Complex32::default();
    }

    for (smoothed, energy) in self.central.iter_mut().zip(central) {
      *smoothed += self.smoothing * (energy - *smoothed);
    }
    let [left, right] = self.central;
    if left > POWER_FLOOR && right > POWER_FLOOR {
      self.balance_target = (right / left)
        .sqrt()
        .sqrt()
        .clamp(BALANCE_RANGE.0, BALANCE_RANGE.1);
    }

    if !self.stereo {
      // Mean squares over the window.
      let scale = 4.0 / (size as f32 * size as f32);
      let (middle, side) = (middle * scale, side * scale);
      self.middle += self.smoothing * (middle - self.middle);
      self.side += self.smoothing * (side - self.side);
      if middle + side <= AUDIBLE {
        return;
      }
      self.stereo = self.side > STEREO_RATIO * self.middle;
      if !self.stereo {
        self.unheard = self.unheard.saturating_add(size / OVERLAP);
        return;
      }
    }

    self
      .inverse
      .process_with_scratch(&mut self.frame, &mut self.scratch);
    let Some((head, tail)) = self.centre.split_at_mut_checked(self.pos) else {
      return;
    };
    let norm = 1.0 / (size * OVERLAP / 2) as f32;
    let slots = tail.iter_mut().chain(head);
    for ((slot, value), weight) in slots.zip(&self.frame).zip(&self.window) {
      *slot += value.re * weight * norm;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::f64::consts::TAU;
  use std::time::Instant;

  const FS: f64 = 48_000.0;

  type Stereo = [Vec<f32>; 2];

  fn frames(fs: f64, seconds: f64) -> usize {
    (fs * seconds) as usize
  }

  fn window(fs: f64) -> usize {
    match fs as u32 {
      0..=50_000 => 2_048,
      50_001..=100_000 => 4_096,
      _ => 8_192,
    }
  }

  fn tone(fs: f64, freq: f64, amplitude: f64, seconds: f64) -> Vec<f32> {
    (0..frames(fs, seconds))
      .map(|i| (amplitude * (TAU * freq * i as f64 / fs).sin()) as f32)
      .collect()
  }

  fn add(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
  }

  fn centred(signal: Vec<f32>) -> Stereo {
    [signal.clone(), signal]
  }

  fn left_only(signal: Vec<f32>) -> Stereo {
    let silence = vec![0.0; signal.len()];
    [signal, silence]
  }

  fn run_in(cut: &mut VocalCut, input: &Stereo, block: usize) -> Stereo {
    let [mut left, mut right] = input.clone();
    for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
      cut.process(l, r);
    }
    [left, right]
  }

  fn run(cut: &mut VocalCut, input: &Stereo) -> Stereo {
    run_in(cut, input, 128)
  }

  fn switched_on(fs: f64) -> VocalCut {
    let mut cut = VocalCut::new(fs);
    cut.set_enabled(true);
    cut
  }

  /// Switched on, and past half a second of an instrument on the left: stereo has been heard.
  fn armed(fs: f64) -> VocalCut {
    let mut cut = switched_on(fs);
    run(&mut cut, &left_only(tone(fs, 500.0, 0.2, 0.5)));
    cut
  }

  /// Amplitude of the component at `freq` over the last second.
  fn amplitude(fs: f64, signal: &[f32], freq: f64) -> f64 {
    let tail = &signal[signal.len() - frames(fs, 1.0)..];
    let (mut re, mut im) = (0.0, 0.0);
    for (i, v) in tail.iter().enumerate() {
      let angle = TAU * freq * i as f64 / fs;
      re += f64::from(*v) * angle.cos();
      im += f64::from(*v) * angle.sin();
    }
    2.0 * re.hypot(im) / tail.len() as f64
  }

  fn db(ratio: f64) -> f64 {
    20.0 * ratio.max(1e-12).log10()
  }

  /// Level of a tone in the middle after the cut, against the level it had.
  fn centre_level(fs: f64, freq: f64) -> f64 {
    let mut cut = armed(fs);
    let out = run(&mut cut, &centred(tone(fs, freq, 0.3, 2.0)));
    db(amplitude(fs, &out[0], freq) / 0.3).max(db(amplitude(fs, &out[1], freq) / 0.3))
  }

  /// Largest gap between the output and the input one window earlier, over the last second, against the input.
  fn left_instrument_error(fs: f64) -> f64 {
    let input = left_only(add(
      &tone(fs, 440.0, 0.3, 2.0),
      &tone(fs, 2_500.0, 0.2, 2.0),
    ));
    let out = run(&mut switched_on(fs), &input);
    let (delay, total) = (window(fs), input[0].len());
    let error = (total - frames(fs, 1.0)..total).fold(0f32, |worst, i| {
      worst
        .max((out[0][i] - input[0][i - delay]).abs())
        .max(out[1][i].abs())
    });
    db(f64::from(error) / 0.5)
  }

  fn cut_to(cut: f32) -> VocalCut {
    let mut vocal = switched_on(FS);
    vocal.set_cut(cut);
    run(&mut vocal, &left_only(tone(FS, 500.0, 0.2, 0.5)));
    vocal
  }

  #[test]
  fn the_cut_sets_how_much_of_the_centre_leaves() {
    for (cut, level) in [(0.3, db(0.7)), (0.5, db(0.5)), (CUT_DEFAULT, -20.0)] {
      let out = run(&mut cut_to(cut), &centred(tone(FS, 1_000.0, 0.3, 2.0)));
      let found = db(amplitude(FS, &out[0], 1_000.0) / 0.3);
      assert!((found - level).abs() < 0.5, "{cut}: {found} dB");
    }
    let out = run(&mut cut_to(1.0), &centred(tone(FS, 1_000.0, 0.3, 2.0)));
    let found = db(amplitude(FS, &out[0], 1_000.0) / 0.3);
    assert!(found < -40.0, "1.0: {found} dB");
  }

  #[test]
  fn a_hostile_cut_is_brought_back_within_bounds() {
    let same = |a: f32, b: f32| {
      let voice = centred(tone(FS, 1_000.0, 0.3, 1.0));
      assert_eq!(
        run(&mut cut_to(a), &voice),
        run(&mut cut_to(b), &voice),
        "{a} {b}"
      );
    };
    same(-5.0, CUT_RANGE.0);
    same(0.0, CUT_RANGE.0);
    same(7.0, CUT_RANGE.1);
    same(f32::NAN, CUT_DEFAULT);
    same(f32::INFINITY, CUT_DEFAULT);
  }

  /// While it plays, the cut moves over 30 ms: no step larger than one of the signal.
  #[test]
  fn changing_the_cut_makes_no_click() {
    let mut vocal = cut_to(CUT_RANGE.0);
    let input = centred(tone(FS, 1_000.0, 0.3, 3.0));
    let [mut left, mut right] = input.clone();
    for (block, (l, r)) in left.chunks_mut(128).zip(right.chunks_mut(128)).enumerate() {
      // Changed back and forth, also before the previous ramp is over.
      for (at, cut) in [(200, 1.0), (300, 0.3), (302, 1.0), (500, 0.3)] {
        if block == at {
          vocal.set_cut(cut);
        }
      }
      vocal.process(l, r);
    }
    let step = (TAU / FS * 0.3 * 1_000.0) as f32 * 1.02;
    // Past the fill and the fade in.
    for (i, pair) in left.windows(2).enumerate().skip(2 * window(FS)) {
      let jump = (pair[1] - pair[0]).abs();
      assert!(jump <= step, "i={i}: {jump} over {step}");
    }
    let end = db(amplitude(FS, &left, 1_000.0) / 0.3);
    assert!((end - db(0.7)).abs() < 0.5, "{end} dB");
  }

  /// Sample for sample: choosing the default changes nothing.
  #[test]
  fn the_default_cut_is_the_untouched_one() {
    let voice = tone(FS, 1_000.0, 0.3, 1.0);
    let input = [add(&voice, &tone(FS, 440.0, 0.3, 1.0)), voice];
    let mut chosen = switched_on(FS);
    chosen.set_cut(CUT_DEFAULT);
    assert_eq!(run(&mut chosen, &input), run(&mut switched_on(FS), &input));
    assert_eq!(CUT_DEFAULT.to_bits(), 0.9_f32.to_bits());
  }

  #[test]
  fn switched_off_leaves_every_bit_alone() {
    let input = [
      add(&tone(FS, 300.0, 0.4, 0.5), &[-0.0; 24_000]),
      tone(FS, 3_000.0, 0.4, 0.5),
    ];
    let out = run(&mut VocalCut::new(FS), &input);
    for (a, b) in out.iter().flatten().zip(input.iter().flatten()) {
      assert_eq!(a.to_bits(), b.to_bits());
    }
  }

  #[test]
  fn switched_off_again_only_the_delay_is_left() {
    let mut cut = armed(FS);
    let input = [tone(FS, 300.0, 0.4, 0.5), tone(FS, 700.0, 0.4, 0.5)];
    run(&mut cut, &input);
    cut.set_enabled(false);
    // The way back of the vocals.
    run(&mut cut, &input);
    run(&mut cut, &input);
    let out = run(&mut cut, &input);
    for (out, input) in out.iter().zip(&input) {
      for (a, b) in out[window(FS)..].iter().zip(input) {
        assert_eq!(a.to_bits(), b.to_bits());
      }
    }
    assert!(!cut.is_mono());
  }

  #[test]
  fn voice_in_the_middle_drops_by_at_least_12_db() {
    for freq in [300.0, 1_000.0, 3_000.0] {
      let level = centre_level(FS, freq);
      assert!(level < -12.0, "{freq} Hz: {level} dB");
    }
  }

  /// Side 15 dB under the middle, as the reverb of a mixed voice.
  #[test]
  fn a_voice_with_some_room_around_it_drops_as_much() {
    let input = [
      tone(FS, 1_000.0, 0.3 * 1.178, 2.0),
      tone(FS, 1_000.0, 0.3 * 0.822, 2.0),
    ];
    let [left, right] = run(&mut armed(FS), &input);
    let middle: Vec<f32> = left
      .iter()
      .zip(&right)
      .map(|(l, r)| 0.5 * (l + r))
      .collect();
    let level = db(amplitude(FS, &middle, 1_000.0) / 0.3);
    assert!(level < -15.0, "{level} dB");
  }

  #[test]
  fn bass_and_treble_in_the_middle_stay() {
    for freq in [60.0, 10_000.0] {
      let level = centre_level(FS, freq);
      assert!(level.abs() < 0.5, "{freq} Hz: {level} dB");
    }
  }

  #[test]
  fn instrument_on_one_side_is_the_input_one_window_later() {
    let error = left_instrument_error(FS);
    assert!(error < -40.0, "{error} dB");
  }

  #[test]
  fn voice_drops_and_the_instrument_beside_it_stays() {
    let voice = tone(FS, 1_000.0, 0.3, 2.0);
    let instrument = tone(FS, 440.0, 0.3, 2.0);
    let out = run(&mut switched_on(FS), &[add(&voice, &instrument), voice]);
    for channel in &out {
      let level = db(amplitude(FS, channel, 1_000.0) / 0.3);
      assert!(level < -12.0, "voice: {level} dB");
    }
    let kept = db(amplitude(FS, &out[0], 440.0) / 0.3);
    assert!(kept.abs() < 1.0, "instrument: {kept} dB");
    let leaked = db(amplitude(FS, &out[1], 440.0) / 0.3);
    assert!(leaked < -40.0, "instrument on the right: {leaked} dB");
  }

  #[test]
  fn mono_keeps_its_voice_and_is_told_after_three_seconds() {
    let input = centred(tone(FS, 1_000.0, 0.3, 4.0));
    let mut cut = switched_on(FS);
    let split = frames(FS, 2.9);
    let early = [input[0][..split].to_vec(), input[1][..split].to_vec()];
    let late = [input[0][split..].to_vec(), input[1][split..].to_vec()];
    let first = run(&mut cut, &early);
    assert!(!cut.is_mono(), "too early");
    let second = run(&mut cut, &late);
    assert!(cut.is_mono());
    cut.set_enabled(false);
    assert!(!cut.is_mono(), "switched off");
    let out = [first[0].clone(), second[0].clone()].concat();
    let delay = window(FS);
    // Past the fill and the fade, nothing but the delay.
    for i in 3 * delay..out.len() {
      assert_eq!(out[i], input[0][i - delay], "i={i}");
    }
  }

  /// Heard as a fade both ways: no sudden drop, and no echo of the delayed signal under it.
  #[test]
  fn the_voice_leaves_and_comes_back_over_half_a_second() {
    let mut cut = armed(FS);
    let voice = |seconds: f64| {
      let [mut left, right] = centred(tone(FS, 1_000.0, 0.3, seconds));
      let side = tone(FS, 300.0, 0.1, seconds);
      left.iter_mut().zip(side).for_each(|(l, s)| *l += s);
      [left, right]
    };
    // The right channel holds the voice alone.
    let peak = |right: &[f32], from: f64| {
      let start = window(FS) + frames(FS, from);
      let part = &right[start..start + frames(FS, 0.02)];
      part.iter().fold(0.0f32, |top, v| top.max(v.abs())) / 0.3
    };
    run(&mut cut, &voice(1.0));
    cut.set_enabled(false);
    let [_, back] = run(&mut cut, &voice(1.2));
    let levels = [0.0, 0.2, 0.7].map(|from| peak(&back, from));
    assert!(levels[0] < 0.45 && levels[1] < 0.8, "back: {levels:?}");
    assert!((0.98..1.02).contains(&levels[2]), "back: {levels:?}");
    cut.set_enabled(true);
    let [_, gone] = run(&mut cut, &voice(1.5));
    let levels = [0.03, 0.25, 0.9].map(|from| peak(&gone, from));
    assert!(levels[0] > 0.7 && levels[1] > 0.3, "gone: {levels:?}");
    assert!(levels[2] < 0.2, "gone: {levels:?}");
  }

  /// Seen on an old record 0.5 dB louder on the left: what was left of it leaned by 3 to 7 dB.
  #[test]
  fn a_centre_louder_on_one_side_leaves_no_louder_side() {
    let mut cut = armed(FS);
    let voice = tone(FS, 1_000.0, 0.3, 4.0);
    let left = voice.iter().map(|v| v * 1.06).collect();
    let [left, right] = run(&mut cut, &[left, voice]);
    let level = |channel: &[f32]| db(amplitude(FS, channel, 1_000.0) / 0.3);
    let (left, right) = (level(&left), level(&right));
    assert!(left < -15.0 && right < -15.0, "{left} dB, {right} dB");
    assert!((left - right).abs() < 1.5, "{left} dB, {right} dB");
  }

  #[test]
  fn silence_and_stereo_are_never_mono() {
    let mut cut = switched_on(FS);
    run(&mut cut, &centred(vec![0.0; frames(FS, 6.0)]));
    assert!(!cut.is_mono(), "silence");
    let mut cut = armed(FS);
    run(&mut cut, &centred(tone(FS, 1_000.0, 0.3, 5.0)));
    assert!(!cut.is_mono(), "stereo heard before");
  }

  #[test]
  fn what_moves_to_the_middle_after_stereo_is_lowered() {
    let mut cut = switched_on(FS);
    let mono = run(&mut cut, &centred(tone(FS, 1_000.0, 0.3, 2.0)));
    assert!(db(amplitude(FS, &mono[0], 1_000.0) / 0.3).abs() < 0.1);
    run(&mut cut, &left_only(tone(FS, 500.0, 0.2, 0.2)));
    let out = run(&mut cut, &centred(tone(FS, 1_000.0, 0.3, 2.0)));
    let level = db(amplitude(FS, &out[0], 1_000.0) / 0.3);
    assert!(level < -12.0, "{level} dB");
  }

  #[test]
  fn switching_makes_no_jump_larger_than_a_fade() {
    let voice = tone(FS, 1_000.0, 0.3, 2.0);
    let input = [add(&voice, &tone(FS, 300.0, 0.2, 2.0)), voice];
    let mut cut = VocalCut::new(FS);
    let (mut left, mut right) = (input[0].clone(), input[1].clone());
    // On, off in the fill, on, off in the fade in, on in the fade out, then off for good, at these blocks of 128.
    let switches = [
      (10, true),
      (15, false),
      (20, true),
      (40, false),
      (44, true),
      (200, false),
      (204, true),
      (400, false),
    ];
    for (block, (l, r)) in left.chunks_mut(128).zip(right.chunks_mut(128)).enumerate() {
      if let Some((_, on)) = switches.iter().find(|(at, _)| *at == block) {
        cut.set_enabled(*on);
      }
      cut.process(l, r);
    }
    let step = TAU / FS * (0.3 * 1_000.0 + 0.2 * 300.0);
    let fade = 2.0 * 0.5 / (FADE_SECONDS * FS);
    let limit = (step * 1.05 + fade) as f32;
    for channel in [&left, &right] {
      for (i, pair) in channel.windows(2).enumerate() {
        let jump = (pair[1] - pair[0]).abs();
        assert!(jump <= limit, "i={i}: {jump} over {limit}");
      }
    }
  }

  #[test]
  fn broken_samples_do_not_poison_what_follows() {
    let mut cut = armed(FS);
    let broken = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX];
    run(&mut cut, &[broken.clone(), broken]);
    let voice = tone(FS, 1_000.0, 0.3, 2.0);
    let out = run(&mut cut, &centred(voice));
    assert!(
      out[0][window(FS)..].iter().all(|v| v.is_finite()),
      "not finite"
    );
    let level = db(amplitude(FS, &out[0], 1_000.0) / 0.3);
    assert!(level < -12.0, "{level} dB");
  }

  #[test]
  fn every_output_rate_has_the_same_cut() {
    for fs in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
      for freq in [200.0, 1_000.0, 6_000.0] {
        let level = centre_level(fs, freq);
        assert!(level < -12.0, "{fs}: {freq} Hz: {level} dB");
      }
      for freq in [60.0, 10_000.0] {
        let level = centre_level(fs, freq);
        assert!(level.abs() < 0.5, "{fs}: {freq} Hz: {level} dB");
      }
      let error = left_instrument_error(fs);
      assert!(error < -40.0, "{fs}: {error} dB");
    }
  }

  #[test]
  fn block_size_does_not_change_the_output() {
    let voice = tone(FS, 1_000.0, 0.3, 0.5);
    let input = [add(&voice, &tone(FS, 440.0, 0.3, 0.5)), voice];
    let want = run_in(&mut switched_on(FS), &input, input[0].len());
    for block in [1, 37, 128] {
      assert_eq!(run_in(&mut switched_on(FS), &input, block), want, "{block}");
    }
  }

  #[test]
  #[ignore = "measure, not a check: run with --profile release-local --ignored --nocapture"]
  fn report_levels_and_cost() {
    for freq in [60.0, 300.0, 1_000.0, 3_000.0, 10_000.0] {
      println!("centre {freq} Hz: {:.2} dB", centre_level(FS, freq));
    }
    println!("left instrument error: {:.1} dB", left_instrument_error(FS));
    for fs in [48_000.0, 192_000.0] {
      let voice = tone(fs, 1_000.0, 0.3, 1.0);
      let input = [add(&voice, &tone(fs, 440.0, 0.3, 1.0)), voice];
      let mut cut = switched_on(fs);
      run(&mut cut, &input);
      let [mut left, mut right] = input.clone();
      let start = Instant::now();
      for _ in 0..20 {
        for (l, r) in left.chunks_mut(128).zip(right.chunks_mut(128)) {
          cut.process(l, r);
        }
      }
      let each = start.elapsed() / 20;
      println!("{fs} Hz: {each:?} of processing for 1 s of sound");
    }
  }
}
