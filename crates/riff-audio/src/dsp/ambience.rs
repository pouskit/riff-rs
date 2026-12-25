//! Rain and vinyl noise computed sample by sample: no file, no looped table, no allocation.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

use super::QUANTUM;
use super::biquad::{Biquad, BiquadCoeffs};

/// Time the gate takes to open or close.
const GATE_SECONDS: f64 = 0.3;
/// Rate at which the bed amplitude is defined: its band keeps the same level at other rates.
const REFERENCE_RATE: f64 = 48_000.0;

/// Band of the rain bed.
const BED_LOW: f64 = 400.0;
const BED_HIGH: f64 = 8_000.0;
const BED_GAIN: f32 = 0.19;
/// Slow swell of the bed: two rates below 0.3 Hz, under 2 dB from trough to crest.
const SWELL_RATES: [f64; 2] = [0.07, 0.19];
const SWELL_DEPTHS: [f32; 2] = [0.07, 0.04];

/// Few and quiet: louder and lower drops were tried, and heard as dripping water.
const DROPS: usize = 16;
const DROPS_PER_SECOND: f64 = 25.0;
/// Amplitude of the loudest drop. Drawn as a cube: few are loud.
const DROP_PEAK: f32 = 0.25;
const DROP_PITCH: (f64, f64) = (1_500.0, 6_000.0);
const DROP_SECONDS: (f64, f64) = (0.004, 0.015);
/// Level left when a drop is dropped.
const DROP_END: f64 = 0.01;

const CRACKLES_PER_SECOND: f64 = 11.0;
/// Time between two loud crackles: 2 s on average.
const LOUD_SECONDS: (f64, f64) = (1.0, 3.0);
const CRACKLE_BAND: (f64, f64) = (1_500.0, 4_000.0);
const CRACKLE_SECONDS: f64 = 0.000_15;
const CRACKLE_GAIN: f32 = 0.85;
const HISS_LOW: f64 = 4_000.0;
const HISS_GAIN: f32 = 0.024;

/// `xorshift32` with a fixed seed: the same output at every launch.
#[derive(Clone, Copy)]
struct Noise(u32);

impl Noise {
  #[inline]
  fn next(&mut self) -> u32 {
    let mut x = self.0;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    self.0 = x;
    x
  }

  /// In `[0, 1)`.
  #[inline]
  fn unit(&mut self) -> f32 {
    (self.next() >> 8) as f32 * (1.0 / 16_777_216.0)
  }

  /// In `[-1, 1)`.
  #[inline]
  fn signed(&mut self) -> f32 {
    self.unit().mul_add(2.0, -1.0)
  }

  fn within(&mut self, (low, high): (f64, f64)) -> f64 {
    low + (high - low) * f64::from(self.unit())
  }

  /// Samples until the next event of a random (Poisson) series of mean period `period` samples.
  fn wait(&mut self, period: f64) -> usize {
    (-(1.0 - f64::from(self.unit())).ln() * period) as usize + 1
  }

  /// Equal-power gains of a random place between the two channels.
  fn place(&mut self) -> [f32; 2] {
    let at = self.unit();
    [(1.0 - at).sqrt(), at.sqrt()]
  }
}

/// One-pole high-pass of one channel: the signal minus its low-passed copy.
#[derive(Clone, Copy, Default)]
struct HighPass(f32);

impl HighPass {
  fn coefficient(fs: f64, cutoff: f64) -> f32 {
    (1.0 - (-TAU * cutoff / fs).exp()) as f32
  }

  #[inline]
  fn process(&mut self, a: f32, x: f32) -> f32 {
    self.0 += a * (x - self.0);
    x - self.0
  }

  fn flush(&mut self) {
    if self.0.abs() < 1e-20 {
      self.0 = 0.0;
    }
  }
}

/// Damped sine of one drop, by recurrence.
#[derive(Clone, Copy, Default)]
struct Drop {
  now: f32,
  before: f32,
  k1: f32,
  k2: f32,
  gains: [f32; 2],
  left: usize,
}

struct Rain {
  noise: Noise,
  high_pass: [HighPass; 2],
  high_pass_a: f32,
  low_pass: Biquad,
  bed_gain: f32,
  swell: [f64; 2],
  drops: [Drop; DROPS],
  next_drop: usize,
}

impl Rain {
  fn new(fs: f64) -> Self {
    let mut noise = Noise(0x9E37_79B9);
    let next_drop = noise.wait(fs / DROPS_PER_SECOND);
    Self {
      noise,
      high_pass: [HighPass::default(); 2],
      high_pass_a: HighPass::coefficient(fs, BED_LOW),
      low_pass: Biquad::new(BiquadCoeffs::low_pass(fs, BED_HIGH, FRAC_1_SQRT_2)),
      bed_gain: BED_GAIN * (fs / REFERENCE_RATE).sqrt() as f32,
      swell: [0.0; 2],
      drops: [Drop::default(); DROPS],
      next_drop,
    }
  }

  /// Writes at most one quantum of rain, at full amount.
  fn fill(&mut self, fs: f64, left: &mut [f32], right: &mut [f32]) {
    let mut swell = 1.0;
    for ((phase, rate), depth) in self.swell.iter_mut().zip(SWELL_RATES).zip(SWELL_DEPTHS) {
      *phase = (*phase + rate * left.len() as f64 / fs).fract();
      swell += depth * (TAU * *phase).sin() as f32;
    }
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
      *l = self.high_pass[0].process(self.high_pass_a, self.noise.signed());
      *r = self.high_pass[1].process(self.high_pass_a, self.noise.signed());
    }
    self.low_pass.process(left, right);
    let gain = self.bed_gain * swell;
    for sample in left.iter_mut().chain(right.iter_mut()) {
      *sample *= gain;
    }
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
      self.next_drop -= 1;
      if self.next_drop == 0 {
        self.start_drop(fs);
      }
      for drop in self.drops.iter_mut().filter(|drop| drop.left > 0) {
        *l += drop.now * drop.gains[0];
        *r += drop.now * drop.gains[1];
        let next = drop.k1 * drop.now - drop.k2 * drop.before;
        drop.before = drop.now;
        drop.now = next;
        drop.left -= 1;
      }
    }
  }

  /// Every voice busy: this drop is not heard.
  fn start_drop(&mut self, fs: f64) {
    self.next_drop = self.noise.wait(fs / DROPS_PER_SECOND);
    let step = TAU * self.noise.within(DROP_PITCH) / fs;
    let frames = (self.noise.within(DROP_SECONDS) * fs) as usize;
    let loudness = self.noise.unit();
    let sign = if self.noise.next() & 1 == 0 {
      1.0
    } else {
      -1.0
    };
    let gains = self.noise.place();
    let Some(drop) = self.drops.iter_mut().find(|drop| drop.left == 0) else {
      return;
    };
    let decay = DROP_END.powf(1.0 / frames as f64);
    let amplitude = f64::from(sign * DROP_PEAK * loudness * loudness * loudness);
    *drop = Drop {
      now: (amplitude * decay * step.sin()) as f32,
      before: 0.0,
      k1: (2.0 * decay * step.cos()) as f32,
      k2: (decay * decay) as f32,
      gains,
      left: frames,
    };
  }
}

struct Vinyl {
  noise: Noise,
  /// Short burst that excites the crackle filter.
  burst: [f32; 2],
  burst_decay: f32,
  next_crackle: usize,
  next_loud: usize,
  crackle_high: [HighPass; 2],
  crackle_high_a: f32,
  crackle_low: Biquad,
  hiss_high: [[HighPass; 2]; 2],
  hiss_high_a: f32,
}

impl Vinyl {
  fn new(fs: f64) -> Self {
    let mut noise = Noise(0x2545_F491);
    let next_crackle = noise.wait(fs / CRACKLES_PER_SECOND);
    let next_loud = (noise.within(LOUD_SECONDS) * fs) as usize;
    Self {
      noise,
      burst: [0.0; 2],
      burst_decay: (-1.0 / (CRACKLE_SECONDS * fs)).exp() as f32,
      next_crackle,
      next_loud,
      crackle_high: [HighPass::default(); 2],
      crackle_high_a: HighPass::coefficient(fs, CRACKLE_BAND.0),
      crackle_low: Biquad::new(BiquadCoeffs::low_pass(fs, CRACKLE_BAND.1, FRAC_1_SQRT_2)),
      hiss_high: [[HighPass::default(); 2]; 2],
      hiss_high_a: HighPass::coefficient(fs, HISS_LOW),
    }
  }

  fn crackle(&mut self, amplitude: f32) {
    let sign = if self.noise.next() & 1 == 0 {
      1.0
    } else {
      -1.0
    };
    for (burst, gain) in self.burst.iter_mut().zip(self.noise.place()) {
      *burst += sign * amplitude * gain;
    }
  }

  /// Writes at most one quantum of vinyl noise, at full amount.
  fn fill(&mut self, fs: f64, left: &mut [f32], right: &mut [f32]) {
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
      self.next_crackle -= 1;
      if self.next_crackle == 0 {
        self.next_crackle = self.noise.wait(fs / CRACKLES_PER_SECOND);
        let loudness = self.noise.unit();
        self.crackle(0.2 + 0.45 * loudness * loudness);
      }
      self.next_loud -= 1;
      if self.next_loud == 0 {
        self.next_loud = (self.noise.within(LOUD_SECONDS) * fs) as usize;
        let loudness = self.noise.unit();
        self.crackle(1.0 + 0.2 * loudness);
      }
      *l = self.crackle_high[0].process(self.crackle_high_a, self.burst[0]);
      *r = self.crackle_high[1].process(self.crackle_high_a, self.burst[1]);
      for burst in &mut self.burst {
        *burst *= self.burst_decay;
      }
    }
    self.crackle_low.process(left, right);
    for (samples, stages) in [left, right].into_iter().zip(&mut self.hiss_high) {
      for sample in samples {
        let mut hiss = self.noise.signed();
        for stage in stages.iter_mut() {
          hiss = stage.process(self.hiss_high_a, hiss);
        }
        *sample = *sample * CRACKLE_GAIN + hiss * HISS_GAIN;
      }
    }
    for burst in &mut self.burst {
      if burst.abs() < 1e-20 {
        *burst = 0.0;
      }
    }
    self.crackle_high.iter_mut().for_each(HighPass::flush);
  }
}

/// One of the two ambiences: its amount and the gain it is heard at.
#[derive(Clone, Copy, Default)]
struct Level {
  /// 0 to 1.
  amount: f32,
  /// Gain reached at the end of the last quantum.
  gain: f32,
}

impl Level {
  /// Gains of the start and of the end of a quantum; `None` when silent, with nothing to compute.
  fn step(&mut self, scale: f32) -> Option<(f32, f32)> {
    let from = self.gain;
    let to = self.amount * scale;
    self.gain = to;
    (from != 0.0 || to != 0.0).then_some((from, to))
  }
}

fn mix(samples: &mut [f32], source: &[f32], (from, to): (f32, f32)) {
  let step = (to - from) / samples.len() as f32;
  let mut gain = from;
  for (sample, value) in samples.iter_mut().zip(source) {
    gain += step;
    *sample += value * gain;
  }
}

/// Rain and vinyl added to the chain. No allocation in `process` or in the settings.
pub struct Ambience {
  fs: f64,
  rain: Rain,
  vinyl: Vinyl,
  rain_level: Level,
  vinyl_level: Level,
  open: bool,
  /// 0 closed, 1 open.
  gate: f32,
  scratch: [[f32; QUANTUM]; 2],
}

impl Ambience {
  #[must_use]
  pub fn new(fs: f64) -> Self {
    Self {
      fs,
      rain: Rain::new(fs),
      vinyl: Vinyl::new(fs),
      rain_level: Level::default(),
      vinyl_level: Level::default(),
      open: false,
      gate: 0.0,
      scratch: [[0.0; QUANTUM]; 2],
    }
  }

  /// Amounts, 0 to 100.
  pub fn set_amounts(&mut self, rain: f32, vinyl: f32) {
    let share = |amount: f32| {
      if amount.is_finite() {
        amount.clamp(0.0, 100.0) / 100.0
      } else {
        0.0
      }
    };
    self.rain_level.amount = share(rain);
    self.vinyl_level.amount = share(vinyl);
  }

  /// The gate is open while a voice plays.
  pub fn set_open(&mut self, open: bool) {
    self.open = open;
  }

  /// Gate and gains at their target at once (offline rendering). `level`: the one given to `process`.
  pub fn settle(&mut self, level: f32) {
    self.gate = if self.open { 1.0 } else { 0.0 };
    for ambience in [&mut self.rain_level, &mut self.vinyl_level] {
      ambience.gain = ambience.amount * self.gate * level;
    }
  }

  /// Adds the ambience to at most one quantum. `level`: user volume and master gain at the end of the quantum.
  pub fn process(&mut self, level: f32, left: &mut [f32], right: &mut [f32]) {
    let frames = left.len().min(QUANTUM);
    let step = (frames as f64 / (GATE_SECONDS * self.fs)) as f32;
    self.gate = if self.open {
      (self.gate + step).min(1.0)
    } else {
      (self.gate - step).max(0.0)
    };
    let scale = self.gate * level;
    let [scratch_left, scratch_right] = &mut self.scratch;
    let (scratch_left, scratch_right) = (&mut scratch_left[..frames], &mut scratch_right[..frames]);
    if let Some(gains) = self.rain_level.step(scale) {
      self.rain.fill(self.fs, scratch_left, scratch_right);
      mix(&mut left[..frames], scratch_left, gains);
      mix(&mut right[..frames], scratch_right, gains);
    }
    if let Some(gains) = self.vinyl_level.step(scale) {
      self.vinyl.fill(self.fs, scratch_left, scratch_right);
      mix(&mut left[..frames], scratch_left, gains);
      mix(&mut right[..frames], scratch_right, gains);
    }
    self.rain.high_pass.iter_mut().for_each(HighPass::flush);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const RATES: [f64; 3] = [44_100.0, 48_000.0, 96_000.0];

  /// `seconds` of ambience at `fs` on silence, gate open from the start.
  fn render(fs: f64, rain: f32, vinyl: f32, seconds: f64) -> (Vec<f32>, Vec<f32>) {
    let mut ambience = Ambience::new(fs);
    ambience.set_amounts(rain, vinyl);
    ambience.set_open(true);
    ambience.settle(1.0);
    let frames = (fs * seconds) as usize;
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    run(&mut ambience, 1.0, &mut left, &mut right);
    (left, right)
  }

  fn run(ambience: &mut Ambience, level: f32, left: &mut [f32], right: &mut [f32]) {
    for (l, r) in left.chunks_mut(QUANTUM).zip(right.chunks_mut(QUANTUM)) {
      ambience.process(level, l, r);
    }
  }

  fn rms(samples: &[f32]) -> f64 {
    (samples.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
  }

  fn db(value: f64) -> f64 {
    20.0 * value.max(1e-12).log10()
  }

  fn peak(samples: &[f32]) -> f64 {
    f64::from(samples.iter().fold(0.0f32, |max, v| max.max(v.abs())))
  }

  fn mean(samples: &[f32]) -> f64 {
    samples.iter().map(|v| f64::from(*v)).sum::<f64>() / samples.len() as f64
  }

  fn correlation(left: &[f32], right: &[f32]) -> f64 {
    let dot = left
      .iter()
      .zip(right)
      .map(|(l, r)| f64::from(*l) * f64::from(*r))
      .sum::<f64>();
    dot / (rms(left) * rms(right) * left.len() as f64)
  }

  #[test]
  fn full_rain_sits_around_minus_24_dbfs_at_every_rate() {
    for fs in RATES {
      let (left, right) = render(fs, 100.0, 0.0, 10.0);
      for channel in [&left, &right] {
        assert!(channel.iter().all(|v| v.is_finite()), "{fs}");
        let level = db(rms(channel));
        assert!((-26.0..=-22.0).contains(&level), "{fs}: {level} dBFS");
        assert!(peak(channel) < 0.6, "{fs}: peak {}", peak(channel));
        assert!(mean(channel).abs() < 1e-3, "{fs}: mean {}", mean(channel));
      }
      let shared = correlation(&left, &right);
      assert!(shared.abs() < 0.3, "{fs}: correlation {shared}");
    }
  }

  #[test]
  fn full_vinyl_crackles_around_minus_10_dbfs_over_a_hiss_near_minus_43() {
    for fs in RATES {
      let (left, right) = render(fs, 0.0, 100.0, 20.0);
      for channel in [&left, &right] {
        assert!(channel.iter().all(|v| v.is_finite()), "{fs}");
        let top = db(peak(channel));
        assert!((-13.0..=-7.0).contains(&top), "{fs}: peak {top} dBFS");
        // The median 10 ms window holds hiss only: 11 crackles a second leave most of them empty.
        let mut windows: Vec<f64> = channel
          .chunks_exact((fs / 100.0) as usize)
          .map(rms)
          .collect();
        windows.sort_by(f64::total_cmp);
        let hiss = db(windows[windows.len() / 2]);
        assert!((-46.0..=-40.0).contains(&hiss), "{fs}: hiss {hiss} dBFS");
        assert!(mean(channel).abs() < 1e-3, "{fs}: mean {}", mean(channel));
      }
      let shared = correlation(&left, &right);
      assert!(shared.abs() < 0.6, "{fs}: correlation {shared}");
    }
  }

  #[test]
  fn the_same_seed_gives_the_same_output() {
    assert_eq!(
      render(48_000.0, 60.0, 40.0, 2.0),
      render(48_000.0, 60.0, 40.0, 2.0)
    );
  }

  #[test]
  fn amounts_at_zero_leave_the_signal_untouched() {
    let mut ambience = Ambience::new(48_000.0);
    ambience.set_open(true);
    let input: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.013).sin() * -0.0).collect();
    let (mut left, mut right) = (input.clone(), input.clone());
    run(&mut ambience, 1.0, &mut left, &mut right);
    for (out, sample) in left.iter().chain(&right).zip(input.iter().chain(&input)) {
      assert_eq!(out.to_bits(), sample.to_bits());
    }
  }

  #[test]
  fn the_gate_opens_and_closes_in_about_300_ms() {
    let fs = 48_000.0;
    let mut ambience = Ambience::new(fs);
    ambience.set_amounts(100.0, 0.0);
    let block = (fs * 0.05) as usize;
    let next = |ambience: &mut Ambience| {
      let (mut left, mut right) = (vec![0.0; block], vec![0.0; block]);
      run(ambience, 1.0, &mut left, &mut right);
      left
    };
    assert_eq!(peak(&next(&mut ambience)), 0.0, "closed by default");
    ambience.set_open(true);
    let first = rms(&next(&mut ambience));
    for _ in 0..8 {
      next(&mut ambience);
    }
    // Over a second: a loud drop fills a block of 50 ms on its own.
    let steady: Vec<f32> = (0..20).flat_map(|_| next(&mut ambience)).collect();
    let full = rms(&steady);
    assert!(first < full * 0.3, "fades in: {first} then {full}");
    ambience.set_open(false);
    assert!(rms(&next(&mut ambience)) > full * 0.5, "fades out, no cut");
    for _ in 0..6 {
      next(&mut ambience);
    }
    assert_eq!(peak(&next(&mut ambience)), 0.0, "closed: nothing left");
  }
}
