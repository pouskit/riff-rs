//! Full file decoding and the waveform shown for the trim. Call off the UI thread.

use crate::AudioError;
use crate::decode::Decoder;
use crate::source::Source;

const CHANNELS: usize = 2;

/// Decoded audio: interleaved stereo.
#[derive(Debug, Clone, PartialEq)]
pub struct Pcm {
  pub samples: Vec<f32>,
  pub rate: u32,
}

impl Pcm {
  /// Duration in seconds.
  #[must_use]
  pub fn duration_secs(&self) -> f64 {
    if self.rate == 0 {
      return 0.0;
    }
    (self.samples.len() / CHANNELS) as f64 / f64::from(self.rate)
  }
}

/// Longest audio decoded in memory: 3 h at 48 kHz, 4 GB.
const MAX_FRAMES: usize = 3 * 3_600 * 48_000;
/// Samples always free before a block is decoded: more than any codec gives at once.
const SPARE: usize = 1 << 18;
/// Longest audio whose waveform is computed.
const MAX_WAVE_SECS: u64 = 24 * 3_600;

/// Peaks and duration of a source, without keeping its audio.
///
/// # Errors
/// Same as [`decode_all`], or more than a day of audio.
pub fn wave(source: &Source, width: usize) -> Result<(Vec<f32>, f64), AudioError> {
  let mut decoder = Decoder::open(source)?;
  let rate = decoder.sample_rate();
  let mut meter = PeakMeter::new(width);
  let mut block = Vec::new();
  while decoder.next_block(&mut block)?.is_some() {
    meter.push(&block);
    block.clear();
    if meter.frames as u64 > u64::from(rate) * MAX_WAVE_SECS {
      return Err(too_long());
    }
  }
  let seconds = meter.frames as f64 / f64::from(rate);
  Ok((meter.columns(width), seconds))
}

fn too_long() -> AudioError {
  AudioError::Decode("audio too long".into())
}

/// Peaks of an audio whose length is unknown until its end: slots of equal length, merged two by two when they are too
/// many.
struct PeakMeter {
  slots: Vec<f32>,
  max_slots: usize,
  /// Frames per slot.
  span: usize,
  frames: usize,
}

impl PeakMeter {
  /// Slots kept per column: a column boundary is off by at most a 64th of a column.
  const PER_COLUMN: usize = 64;

  fn new(width: usize) -> Self {
    Self {
      slots: Vec::new(),
      max_slots: width.max(1) * Self::PER_COLUMN * 2,
      span: 1,
      frames: 0,
    }
  }

  fn push(&mut self, samples: &[f32]) {
    for frame in samples.as_chunks::<CHANNELS>().0 {
      let peak = frame
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
      if self.frames == self.slots.len() * self.span {
        if self.slots.len() == self.max_slots {
          self.slots = self
            .slots
            .chunks(2)
            .map(|pair| pair.iter().copied().fold(0.0, f32::max))
            .collect();
          self.span *= 2;
        }
        self.slots.push(0.0);
      }
      if let Some(slot) = self.slots.last_mut() {
        *slot = slot.max(peak);
      }
      self.frames += 1;
    }
  }

  /// Same columns as [`peaks`].
  fn columns(&self, width: usize) -> Vec<f32> {
    if width == 0 || self.frames == 0 {
      return vec![0.0; width];
    }
    (0..width)
      .map(|column| {
        let first = column * self.frames / width / self.span;
        let last = ((column + 1) * self.frames / width)
          .div_ceil(self.span)
          .clamp(first + 1, self.slots.len().max(first + 1));
        self.slots[first..last.min(self.slots.len())]
          .iter()
          .fold(0.0_f32, |peak, slot| peak.max(*slot))
          .min(1.0)
      })
      .collect()
  }
}

/// Decodes the whole source.
///
/// # Errors
/// Unreadable source, unknown format, read error, or more than 3 h of audio.
pub fn decode_all(source: &Source) -> Result<Pcm, AudioError> {
  decode_at_most(source, None, MAX_FRAMES)
}

/// Decodes the audio between two positions in seconds, clamped to the duration. The rest is never kept.
///
/// # Errors
/// Same as [`decode_all`].
pub fn decode_part(source: &Source, part: (f64, f64)) -> Result<Pcm, AudioError> {
  decode_at_most(source, Some(part), MAX_FRAMES)
}

fn decode_at_most(
  source: &Source,
  part: Option<(f64, f64)>,
  max_frames: usize,
) -> Result<Pcm, AudioError> {
  let mut decoder = Decoder::open(source)?;
  let rate = decoder.sample_rate();
  let at = |seconds: f64| (seconds.max(0.0) * f64::from(rate)).round() as usize * CHANNELS;
  // Samples still to drop before the part, then its length.
  let (mut before, wanted) = part.map_or((0, usize::MAX), |(start, end)| {
    (at(start), at(end).saturating_sub(at(start)))
  });
  let max = max_frames * CHANNELS;
  let mut samples: Vec<f32> = Vec::new();
  loop {
    // Doubles like `Vec`, but a PC without enough memory gives an error instead of closing the app.
    if samples.capacity() - samples.len() < SPARE {
      let more = samples.len().min(max.saturating_sub(samples.len())) + SPARE;
      samples
        .try_reserve_exact(more)
        .map_err(|_| AudioError::Decode("not enough memory for this audio".into()))?;
    }
    let ended = decoder.next_block(&mut samples)?.is_none();
    if before > 0 {
      let dropped = before.min(samples.len());
      samples.drain(..dropped);
      before -= dropped;
    }
    if ended || samples.len() >= wanted {
      samples.truncate(wanted);
      return Ok(Pcm { samples, rate });
    }
    if samples.len() > max {
      return Err(too_long());
    }
  }
}

/// Peak per waveform column, from 0 to 1.
#[must_use]
pub fn peaks(samples: &[f32], width: usize) -> Vec<f32> {
  let frames = samples.len() / CHANNELS;
  if width == 0 || frames == 0 {
    return vec![0.0; width];
  }
  (0..width)
    .map(|column| {
      let first = column * frames / width;
      let last = ((column + 1) * frames / width).max(first + 1).min(frames);
      samples[first * CHANNELS..last * CHANNELS]
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
        .min(1.0)
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::offline::encode_wav_16;

  fn stereo(values: &[f32]) -> Vec<f32> {
    values.iter().flat_map(|value| [*value, *value]).collect()
  }

  #[test]
  fn a_peak_is_found_in_its_column() {
    let peaks = peaks(&stereo(&[0.0, 0.1, 0.0, -0.8]), 2);
    assert!((peaks[0] - 0.1).abs() < 1e-6);
    assert!((peaks[1] - 0.8).abs() < 1e-6);
  }

  #[test]
  fn more_columns_than_samples_do_not_panic() {
    let peaks = peaks(&stereo(&[0.5, 0.25]), 5);
    assert_eq!(peaks.len(), 5);
    assert!(peaks.iter().all(|peak| *peak > 0.0));
  }

  #[test]
  fn nothing_to_draw_gives_silence() {
    assert_eq!(peaks(&[], 3), [0.0; 3]);
    assert!(peaks(&stereo(&[0.5]), 0).is_empty());
  }

  #[test]
  fn a_peak_above_full_scale_stays_at_one() {
    assert_eq!(peaks(&stereo(&[3.0]), 1), [1.0]);
  }

  #[test]
  fn a_wav_is_decoded_with_its_duration() {
    let rate = 8000;
    let wav = encode_wav_16(&stereo(&vec![0.5; 16000]), 2, rate);
    let pcm = decode_all(&Source::from(wav)).unwrap();
    assert_eq!(pcm.rate, rate);
    assert!((pcm.duration_secs() - 2.0).abs() < 1e-6);
    assert!(pcm.samples.iter().all(|sample| (sample - 0.5).abs() < 1e-3));
  }

  #[test]
  fn an_audio_longer_than_the_limit_is_refused() {
    let wav = |frames: usize| Source::from(encode_wav_16(&stereo(&vec![0.5; frames]), 2, 8000));
    assert!(decode_at_most(&wav(16_000), None, 16_000).is_ok());
    assert!(decode_at_most(&wav(16_001), None, 16_000).is_err());
    // Only what is kept counts.
    let part = decode_at_most(&wav(16_001), Some((1.5, 2.0)), 5_000).unwrap();
    assert_eq!(part.samples.len(), 4_000 * CHANNELS);
  }

  #[test]
  fn the_wave_read_on_the_fly_matches_the_one_of_the_whole_audio() {
    let rate = 8000;
    // A ramp, with a click that must stay in its column.
    let mut values: Vec<f32> = (0..100_003).map(|i| i as f32 / 200_000.0).collect();
    values[30_000] = 0.9;
    let source = Source::from(encode_wav_16(&stereo(&values), 2, rate));
    for width in [1, 7, 300] {
      let (peaks, seconds) = wave(&source, width).unwrap();
      let whole = super::peaks(&decode_all(&source).unwrap().samples, width);
      assert_eq!(peaks.len(), width);
      assert!((seconds - 100_003.0 / 8000.0).abs() < 1e-9);
      for (column, (a, b)) in peaks.iter().zip(&whole).enumerate() {
        assert!((a - b).abs() < 0.002, "{width} columns, {column}: {a} {b}");
      }
    }
    let short = Source::from(encode_wav_16(&stereo(&[0.5, 0.25]), 2, rate));
    let (peaks, _) = wave(&short, 5).unwrap();
    assert!(peaks.iter().all(|peak| *peak > 0.0), "{peaks:?}");
  }

  #[test]
  fn an_unreadable_source_is_an_error() {
    assert!(decode_all(&Source::from(vec![1, 2, 3])).is_err());
  }

  #[test]
  fn a_part_is_the_same_audio_and_stays_inside_the_source() {
    let values: Vec<f32> = (0..20_000).map(|i| i as f32 / 40_000.0).collect();
    let source = Source::from(encode_wav_16(&stereo(&values), 2, 8000));
    let whole = decode_all(&source).unwrap().samples;
    let part = |start: f64, end: f64| decode_part(&source, (start, end)).unwrap().samples;
    assert_eq!(part(0.5, 1.5), whole[4_000 * 2..12_000 * 2]);
    assert_eq!(part(-4.0, 99.0), whole);
    assert_eq!(part(2.4, 99.0), whole[19_200 * 2..]);
    assert!(part(1.5, 0.5).is_empty());
    assert!(part(99.0, 100.0).is_empty());
  }
}
