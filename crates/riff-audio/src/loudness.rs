//! Same loudness from one track to the next: a fixed gain per voice, computed from the integrated loudness of the
//! track (ITU-R BS.1770-4, EBU R128).

use std::f64::consts::PI;

use crate::dsp::biquad::BiquadCoeffs;

const TARGET_LKFS: f64 = -14.0;
const MIN_GAIN_DB: f64 = -12.0;
const MAX_GAIN_DB: f64 = 6.0;
const ABSOLUTE_GATE_LKFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
/// Constant of the loudness formula of BS.1770.
const OFFSET_LKFS: f64 = -0.691;
/// A block of 400 ms moves forward by steps of 100 ms.
const STEPS_PER_BLOCK: usize = 4;
/// Six hours of blocks. Beyond, what has been measured stands.
const MAX_BLOCKS: usize = 6 * 60 * 60 * 10;
/// Below, the K-weighting filters are unstable: nothing is measured.
const MIN_RATE: u32 = 4_000;

/// Gain in dB that brings a track of loudness `lkfs` to the target, 0 if unknown.
pub fn gain_db(lkfs: Option<f64>) -> f32 {
  lkfs.filter(|lkfs| lkfs.is_finite()).map_or(0.0, |lkfs| {
    (TARGET_LKFS - lkfs).clamp(MIN_GAIN_DB, MAX_GAIN_DB) as f32
  })
}

/// The two K-weighting stages of BS.1770 (high shelf then high-pass) at any rate, by bilinear transform of the
/// analog filters behind the 48 kHz coefficients of the recommendation, as `libebur128` does.
fn k_weighting(rate: f64) -> [BiquadCoeffs; 2] {
  let q = 0.707_175_236_955_419_6;
  let k = (PI * 1_681.974_450_955_533 / rate).tan();
  let high = 10f64.powf(3.999_843_853_973_347 / 20.0);
  let band = high.powf(0.499_666_774_154_541_6);
  let a0 = 1.0 + k / q + k * k;
  let shelf = BiquadCoeffs {
    b0: (high + band * k / q + k * k) / a0,
    b1: 2.0 * (k * k - high) / a0,
    b2: (high - band * k / q + k * k) / a0,
    a1: 2.0 * (k * k - 1.0) / a0,
    a2: (1.0 - k / q + k * k) / a0,
  };
  let q = 0.500_327_037_323_877_3;
  let k = (PI * 38.135_470_876_024_44 / rate).tan();
  let a0 = 1.0 + k / q + k * k;
  let high_pass = BiquadCoeffs {
    b0: 1.0,
    b1: -2.0,
    b2: 1.0,
    a1: 2.0 * (k * k - 1.0) / a0,
    a2: (1.0 - k / q + k * k) / a0,
  };
  [shelf, high_pass]
}

/// Transposed direct form II.
fn filtered(c: &BiquadCoeffs, z: &mut [f64; 2], x: f64) -> f64 {
  let y = c.b0 * x + z[0];
  z[0] = c.b1 * x - c.a1 * y + z[1];
  z[1] = c.b2 * x - c.a2 * y;
  y
}

/// Integrated loudness of a stereo stream.
pub struct Meter {
  filters: [BiquadCoeffs; 2],
  /// Filter states, per channel then per stage.
  states: [[[f64; 2]; 2]; 2],
  step_frames: usize,
  /// Frames and weighted energy of the current step.
  frames: usize,
  energy: f64,
  /// Energies of the last steps, and how many have ended.
  recent: [f64; STEPS_PER_BLOCK],
  steps: usize,
  /// Mean square of each block.
  blocks: Vec<f64>,
  max_blocks: usize,
}

impl Meter {
  pub fn new(rate: u32) -> Self {
    Self::with_capacity(rate, MAX_BLOCKS)
  }

  fn with_capacity(rate: u32, blocks: usize) -> Self {
    Self {
      filters: k_weighting(f64::from(rate)),
      states: [[[0.0; 2]; 2]; 2],
      step_frames: (rate as usize).div_ceil(10).max(1),
      frames: 0,
      energy: 0.0,
      recent: [0.0; STEPS_PER_BLOCK],
      steps: 0,
      blocks: Vec::new(),
      max_blocks: if rate < MIN_RATE { 0 } else { blocks },
    }
  }

  /// Interleaved stereo samples.
  pub fn push(&mut self, samples: &[f32]) {
    for frame in samples.as_chunks::<2>().0 {
      if self.blocks.len() >= self.max_blocks {
        return;
      }
      for (sample, states) in frame.iter().zip(&mut self.states) {
        let mut value = if sample.is_finite() {
          f64::from(*sample)
        } else {
          0.0
        };
        for (coeffs, state) in self.filters.iter().zip(states) {
          value = filtered(coeffs, state, value);
        }
        self.energy += value * value;
      }
      self.frames += 1;
      if self.frames == self.step_frames {
        self.end_step();
      }
    }
  }

  fn end_step(&mut self) {
    self.recent[self.steps % STEPS_PER_BLOCK] = self.energy;
    self.steps += 1;
    self.energy = 0.0;
    self.frames = 0;
    if self.steps >= STEPS_PER_BLOCK {
      let frames = STEPS_PER_BLOCK * self.step_frames;
      self
        .blocks
        .push(self.recent.iter().sum::<f64>() / frames as f64);
    }
  }

  /// `None` for silence or less than one block.
  pub fn integrated(&self) -> Option<f64> {
    let mean_above = |gate: f64| {
      let (count, sum) = self
        .blocks
        .iter()
        .filter(|energy| **energy > gate)
        .fold((0usize, 0.0), |(count, sum), energy| {
          (count + 1, sum + energy)
        });
      (count > 0).then_some(sum / count as f64)
    };
    let absolute = 10f64.powf((ABSOLUTE_GATE_LKFS - OFFSET_LKFS) / 10.0);
    let relative = mean_above(absolute)? * 10f64.powf(RELATIVE_GATE_LU / 10.0);
    let mean = mean_above(relative.max(absolute))?;
    Some(OFFSET_LKFS + 10.0 * mean.log10())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::f64::consts::TAU;

  /// Stereo 1 kHz sine, one `(dBFS, seconds)` part after the other.
  fn sine(rate: u32, parts: &[(f64, f64)]) -> Vec<f32> {
    let mut out = Vec::new();
    for &(dbfs, seconds) in parts {
      let amplitude = 10f64.powf(dbfs / 20.0);
      for _ in 0..(f64::from(rate) * seconds).round() as usize {
        let t = (out.len() / 2) as f64 / f64::from(rate);
        let value = (amplitude * (TAU * 1000.0 * t).sin()) as f32;
        out.extend([value, value]);
      }
    }
    out
  }

  fn integrated(rate: u32, samples: &[f32]) -> Option<f64> {
    let mut meter = Meter::new(rate);
    // Odd-sized blocks, like a decoder's.
    for block in samples.chunks(2 * 1153) {
      meter.push(block);
    }
    meter.integrated()
  }

  fn check(parts: &[(f64, f64)], want: f64) {
    for rate in [48_000, 44_100] {
      let got = integrated(rate, &sine(rate, parts)).expect("loudness");
      assert!(
        (got - want).abs() <= 0.1,
        "{parts:?} at {rate} Hz: {got} instead of {want}"
      );
    }
  }

  /// EBU Tech 3341, cases 1 to 5.
  #[test]
  fn steady_tones_read_their_level() {
    check(&[(-23.0, 20.0)], -23.0);
    check(&[(-33.0, 20.0)], -33.0);
  }

  #[test]
  fn the_relative_gate_drops_the_quiet_parts() {
    check(&[(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)], -23.0);
  }

  #[test]
  fn the_absolute_gate_drops_the_near_silent_parts() {
    check(
      &[
        (-72.0, 10.0),
        (-36.0, 10.0),
        (-23.0, 60.0),
        (-36.0, 10.0),
        (-72.0, 10.0),
      ],
      -23.0,
    );
  }

  #[test]
  fn loud_and_soft_parts_average_their_energy() {
    check(&[(-26.0, 20.0), (-20.0, 20.1), (-26.0, 20.0)], -23.0);
  }

  #[test]
  fn silence_and_too_short_a_signal_have_no_loudness() {
    assert_eq!(integrated(48_000, &vec![0.0; 96_000]), None);
    assert_eq!(integrated(48_000, &sine(48_000, &[(-20.0, 0.3)])), None);
  }

  #[test]
  fn non_finite_samples_are_ignored() {
    let mut samples = sine(48_000, &[(-23.0, 20.0)]);
    samples[1000] = f32::NAN;
    samples[2001] = f32::INFINITY;
    let got = integrated(48_000, &samples).expect("loudness");
    assert!((got - -23.0).abs() <= 0.1, "{got}");
  }

  #[test]
  fn the_measure_is_bounded_and_keeps_what_it_has() {
    let mut meter = Meter::with_capacity(48_000, 100);
    meter.push(&sine(48_000, &[(-23.0, 20.0), (-10.0, 20.0)]));
    let got = meter.integrated().expect("loudness");
    assert!((got - -23.0).abs() <= 0.1, "{got}");
  }

  #[test]
  fn any_accepted_sample_rate_gives_a_finite_result_or_none() {
    for rate in [1_000, 3_000, 8_000, 22_050, 96_000, 192_000, 768_000] {
      let got = integrated(rate, &sine(rate, &[(-23.0, 1.0)]));
      assert!(got.is_none_or(f64::is_finite), "{rate}: {got:?}");
    }
  }

  #[test]
  fn the_gain_aims_at_minus_14_and_is_bounded() {
    assert_eq!(gain_db(None), 0.0);
    assert_eq!(gain_db(Some(-14.0)), 0.0);
    assert_eq!(gain_db(Some(-10.0)), -4.0);
    assert_eq!(gain_db(Some(-18.0)), 4.0);
    assert_eq!(gain_db(Some(-40.0)), 6.0);
    assert_eq!(gain_db(Some(5.0)), -12.0);
    assert_eq!(gain_db(Some(f64::NAN)), 0.0);
    assert_eq!(gain_db(Some(f64::INFINITY)), 0.0);
  }
}
