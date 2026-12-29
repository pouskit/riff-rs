//! Decoding via `symphonia`: formats, sample-accurate seeking, interleaved stereo output.

use std::time::Duration;

use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::{FORMAT_ID_MKV, FORMAT_ID_OGG};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use crate::AudioError;
use crate::opus::{self, OpusDecoder};
use crate::source::{self, SegmentReader, Segmented, Source};

fn decode_error(err: impl std::fmt::Display) -> AudioError {
  AudioError::Decode(err.to_string())
}

/// Sample rates of real files. The one a file announces sizes the resampler and the buffers.
const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 1_000..=768_000;

/// Track reader: produces interleaved stereo `f32` blocks.
pub struct Decoder {
  source: Source,
  format: Box<dyn FormatReader>,
  decoder: Box<dyn AudioDecoder>,
  track_id: u32,
  time_base: Option<TimeBase>,
  sample_rate: u32,
  duration: Option<Duration>,
  /// The container says how many samples the encoder added: they are cut.
  counted: bool,
  /// Timestamp of the first audible sample.
  origin: Timestamp,
  /// Position of the first packet: a reader refuses to seek before it.
  start: Duration,
  /// Audio to decode before a seek target.
  preroll: Duration,
  /// Seek by reading from the start of the file: the WebM reader of `symphonia` misses its target,
  /// its Ogg reader never returns when several streams are interleaved.
  linear: bool,
  /// After a seek: timestamp from which to keep samples.
  keep_from: Option<Timestamp>,
  scratch: Vec<f32>,
  /// Segmented track: `symphonia` sees one segment at a time, hence the three fields.
  segmented: Option<Segmented>,
  /// Start, within the track, of the segment read by `format`.
  offset: Duration,
  /// Lazy rebuild of the reader at this instant, before the next read.
  reopen_at: Option<Duration>,
  /// Nothing left to read before the next seek.
  ended: bool,
}

fn probe(media: Box<dyn MediaSource>, hint: &Hint) -> Result<Box<dyn FormatReader>, AudioError> {
  let stream = MediaSourceStream::new(media, Default::default());
  symphonia::default::get_probe()
    .probe(
      hint,
      stream,
      FormatOptions::default(),
      MetadataOptions::default(),
    )
    .map_err(decode_error)
}

impl Decoder {
  /// # Errors
  /// Unreadable source, unknown format or no audio track.
  pub fn open(source: &Source) -> Result<Self, AudioError> {
    let (media, hint) = source::open(source)?;
    let format = probe(media, &hint)?;
    let track = format
      .default_track(TrackType::Audio)
      .ok_or_else(|| AudioError::Decode("no audio track".into()))?;
    let params = track
      .codec_params
      .as_ref()
      .and_then(|params| params.audio())
      .ok_or_else(|| AudioError::Decode("missing audio parameters".into()))?;
    let sample_rate = params
      .sample_rate
      .ok_or_else(|| AudioError::Decode("unknown sample rate".into()))?;
    if !SAMPLE_RATES.contains(&sample_rate) {
      return Err(AudioError::Decode(format!(
        "unsupported sample rate: {sample_rate} Hz"
      )));
    }
    let is_opus = params.codec == CODEC_ID_OPUS;
    let decoder = if is_opus {
      Box::new(OpusDecoder::new(params).map_err(decode_error)?)
    } else {
      symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(decode_error)?
    };
    let time_base = track.time_base;
    // In Ogg, the timestamps of Opus count the encoder delay, and so does its duration.
    let delay = track.delay.filter(|_| is_opus).unwrap_or(0);
    // Read by `symphonia` from an MP3 or Ogg header, not from the edit list of an MP4.
    let counted = track.delay.is_some_and(|delay| delay > 0);
    // A segment's duration says nothing about the track: `symphonia` only reads the first `sidx`.
    let segmented = match source {
      Source::Segmented(segmented) => Some(segmented.clone()),
      _ => None,
    };
    let duration = match (time_base, track.duration, track.num_frames) {
      (Some(base), Some(ticks), _) => base
        .calc_duration(ticks.saturating_sub(u64::from(delay).into()))
        .map(time_to_duration),
      (_, _, Some(frames)) => {
        Duration::try_from_secs_f64(frames as f64 / f64::from(sample_rate)).ok()
      }
      // WebM only gives the duration of the whole file.
      _ => {
        let info = format.media_info();
        let duration = info.time_base.zip(info.duration);
        duration.and_then(|(base, ticks)| base.calc_duration(ticks).map(time_to_duration))
      }
    };
    let duration = segmented
      .as_ref()
      .map_or(duration, |seg| Some(seg.duration));
    let track_id = track.id;
    let container = format.format_info().format;
    let linear =
      container == FORMAT_ID_MKV || (container == FORMAT_ID_OGG && format.tracks().len() > 1);
    // The quarter of a tick keeps the conversion back to a timestamp from landing just before.
    let start = (track.start_ts.get().max(0) as f64 + 0.25)
      / (f64::from(sample_rate) * ticks_per_frame(time_base, sample_rate));
    let start = Duration::try_from_secs_f64(start).unwrap_or(Duration::ZERO);
    Ok(Self {
      source: source.clone(),
      format,
      decoder,
      track_id,
      time_base,
      sample_rate,
      duration,
      counted,
      origin: Timestamp::new(i64::from(delay)),
      start,
      linear,
      preroll: if is_opus || linear {
        opus::PREROLL
      } else {
        Duration::ZERO
      },
      keep_from: is_opus.then(|| Timestamp::new(i64::from(delay))),
      scratch: Vec::new(),
      reopen_at: segmented.as_ref().map(|_| Duration::ZERO),
      segmented,
      offset: Duration::ZERO,
      ended: false,
    })
  }

  /// Restarts from the segment containing `at`, on a fresh stream reader.
  fn reopen_segmented(&mut self, at: Duration) -> Result<(), AudioError> {
    let Some(segmented) = self.segmented.clone() else {
      return Ok(());
    };
    let index = segmented.segment_at(at);
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    self.format = probe(
      Box::new(SegmentReader::new(segmented.clone(), index)),
      &hint,
    )?;
    self.offset = segmented.starts[index];
    self.decoder.reset();
    self.keep_from = None;
    let inside = at.saturating_sub(self.offset);
    if !inside.is_zero()
      && let Err(err) = self.seek_format(inside)
    {
      // The sum of `EXTINF` exceeds the real audio by one frame: a seek at the very end
      // lands past the last segment, which is the end of the track and not an error.
      if index + 1 < segmented.starts.len() {
        return Err(err);
      }
      tracing::debug!(error = %err, "seek past the end of the last segment");
      self.ended = true;
    }
    Ok(())
  }

  pub fn sample_rate(&self) -> u32 {
    self.sample_rate
  }

  pub fn duration(&self) -> Option<Duration> {
    self.duration
  }

  /// The silence added by the encoder is already cut.
  pub(crate) fn trims_encoder_silence(&self) -> bool {
    self.counted
  }

  /// Appends a block to `out` and returns its position, or `None` at the end of the track.
  ///
  /// # Errors
  /// Unrecoverable read error.
  pub fn next_block(&mut self, out: &mut Vec<f32>) -> Result<Option<Duration>, AudioError> {
    if let Some(at) = self.reopen_at.take() {
      self.reopen_segmented(at)?;
    }
    if self.ended {
      return Ok(None);
    }
    loop {
      let packet = match self.format.next_packet() {
        Ok(Some(packet)) => packet,
        Ok(None) | Err(SymphoniaError::ResetRequired) => {
          self.ended = true;
          return Ok(None);
        }
        Err(err) => {
          self.ended = true;
          return Err(decode_error(err));
        }
      };
      if packet.track_id != self.track_id || self.is_before_target(packet.pts) {
        continue;
      }
      let buffer = match self.decoder.decode(&packet) {
        Ok(buffer) => buffer,
        Err(SymphoniaError::DecodeError(err)) => {
          tracing::warn!(error = err, "audio packet skipped");
          continue;
        }
        Err(SymphoniaError::IoError(err)) => {
          tracing::warn!(error = %err, "audio packet skipped");
          continue;
        }
        Err(err) => return Err(decode_error(err)),
      };
      let rate = buffer.spec().rate();
      let ticks_per_frame = ticks_per_frame(self.time_base, rate);
      // Useful packet duration: the AAC decoder does not strip the encoder end padding.
      let valid = packet.dur.get() as f64 / ticks_per_frame;
      // Less than one tick short is only rounding: WebM counts in milliseconds.
      let padded = buffer.frames() as f64 - valid >= 1.0 / ticks_per_frame;
      let frames = if valid > 0.0 && padded {
        valid.round() as usize
      } else {
        buffer.frames()
      };
      if frames == 0 {
        continue;
      }
      let channels = buffer.spec().channels().count().max(1);
      self.scratch.resize(buffer.samples_interleaved(), 0.0);
      buffer.copy_to_slice_interleaved(self.scratch.as_mut_slice());

      let mut skip = 0usize;
      let mut pts = packet.pts;
      if let Some(keep_from) = self.keep_from {
        let packet_end = packet.pts.get() as f64 + frames as f64 * ticks_per_frame;
        if packet_end <= keep_from.get() as f64 {
          continue;
        }
        let ahead = keep_from.get().saturating_sub(packet.pts.get()).max(0);
        skip = ((ahead as f64 / ticks_per_frame).round() as usize).min(frames);
        pts = Timestamp::new(packet.pts.get().max(keep_from.get()));
        self.keep_from = None;
      }
      append_stereo(
        &self.scratch[skip * channels..frames * channels],
        channels,
        out,
      );
      return Ok(Some(self.position_of(pts, rate)));
    }
  }

  /// Packet to skip without decoding it, on the way to the target of a linear seek.
  fn is_before_target(&self, pts: Timestamp) -> bool {
    let preroll = self.ticks(self.preroll.as_secs_f64());
    self.linear
      && self
        .keep_from
        .is_some_and(|keep_from| pts.get() < keep_from.get().saturating_sub(preroll))
  }

  fn shifted(&self, from: Timestamp, secs: f64) -> Timestamp {
    Timestamp::new(from.get().saturating_add(self.ticks(secs)))
  }

  fn ticks(&self, secs: f64) -> i64 {
    let rate = f64::from(self.sample_rate);
    (secs * rate * ticks_per_frame(self.time_base, self.sample_rate)).round() as i64
  }

  fn position_of(&self, pts: Timestamp, rate: u32) -> Duration {
    let pts = pts.saturating_sub_delta(self.origin.saturating_delta(Timestamp::ZERO));
    let local = match self.time_base {
      Some(base) => base.calc_time(pts).map_or(Duration::ZERO, time_to_duration),
      None => Duration::try_from_secs_f64(pts.get().max(0) as f64 / f64::from(rate))
        .unwrap_or(Duration::ZERO),
    };
    self.offset + local
  }

  /// # Errors
  /// Format without seek support or position outside the track.
  pub fn seek(&mut self, to: Duration) -> Result<(), AudioError> {
    if let Some(segmented) = &self.segmented {
      if to > segmented.duration {
        return Err(AudioError::Decode("position outside the track".into()));
      }
      self.reopen_at = Some(to);
      self.ended = false;
      return Ok(());
    }
    if self.linear && self.duration.is_some_and(|duration| to > duration) {
      return Err(AudioError::Decode("position outside the track".into()));
    }
    let ended = self.ended;
    // Once at the end, the MP4 and WebM readers no longer read after a seek.
    if ended || self.linear {
      *self = Self::open(&self.source)?;
    }
    let result = self.seek_format(to);
    self.ended = ended && result.is_err();
    result
  }

  fn seek_format(&mut self, to: Duration) -> Result<(), AudioError> {
    if self.linear {
      self.keep_from = Some(self.shifted(self.origin, to.as_secs_f64()));
      return Ok(());
    }
    let from = to.saturating_sub(self.preroll).max(self.start);
    let time = Time::try_from_secs_f64(from.as_secs_f64())
      .ok_or_else(|| AudioError::Decode("invalid position".into()))?;
    let seeked = self
      .format
      .seek(
        SeekMode::Accurate,
        SeekTo::Time {
          time,
          track_id: Some(self.track_id),
        },
      )
      .map_err(decode_error)?;
    self.decoder.reset();
    let ahead = to.as_secs_f64() - from.as_secs_f64();
    let target = self.shifted(seeked.required_ts, ahead);
    let origin = self.origin.saturating_delta(Timestamp::ZERO);
    self.keep_from = Some(target.saturating_add_delta(origin));
    Ok(())
  }
}

/// Silence decoded at most by [`warm`] while looking for the first sound.
const WARM_SILENCE_SECS: usize = 5;

/// Does what a voice does with `source` up to its first sound: opens it, seeks `start`, decodes the first audible
/// block. Everything is dropped, only what a fetcher kept remains. Blocks on the source: never on the audio thread
/// nor the interface one.
///
/// # Errors
/// Those of [`Decoder::open`], [`Decoder::seek`] and [`Decoder::next_block`].
pub fn warm(source: &Source, start: Duration) -> Result<(), AudioError> {
  let mut decoder = Decoder::open(source)?;
  if !start.is_zero() {
    decoder.seek(start)?;
  }
  let limit = decoder.sample_rate() as usize * 2 * WARM_SILENCE_SECS;
  let (mut block, mut decoded) = (Vec::new(), 0);
  while decoded < limit && decoder.next_block(&mut block)?.is_some() {
    if block
      .iter()
      .any(|sample| sample.abs() >= crate::trim::SILENCE)
    {
      break;
    }
    decoded += block.len();
    block.clear();
  }
  Ok(())
}

fn time_to_duration(time: Time) -> Duration {
  Duration::from_secs_f64(time.as_secs_f64().max(0.0))
}

fn ticks_per_frame(time_base: Option<TimeBase>, rate: u32) -> f64 {
  time_base.map_or(1.0, |base| {
    f64::from(base.denom.get()) / (f64::from(base.numer.get()) * f64::from(rate))
  })
}

/// Mono duplicated, stereo copied, beyond that: the first two channels (see `NOTES.md`).
fn append_stereo(samples: &[f32], channels: usize, out: &mut Vec<f32>) {
  match channels {
    1 => out.extend(samples.iter().flat_map(|v| [*v, *v])),
    2 => out.extend_from_slice(samples),
    _ => out.extend(
      samples
        .chunks_exact(channels)
        .flat_map(|frame| [frame[0], frame[1]]),
    ),
  }
}

#[cfg(test)]
pub(crate) mod test_support {
  use crate::source::Source;
  use std::io::{Cursor, Read};
  use std::path::PathBuf;
  use std::sync::{Arc, PoisonError};
  use std::time::Duration;

  /// 16-bit WAV file generated by the test: sample `i` equals `i` (ramp), to check
  /// a sample-accurate seek.
  pub(crate) fn ramp_wav(rate: u32, channels: u16, frames: u32) -> Vec<u8> {
    let data_size = frames * u32::from(channels) * 2;
    let mut bytes = Vec::with_capacity(44 + data_size as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&rate.wrapping_mul(u32::from(channels) * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    for frame in 0..frames {
      for _ in 0..channels {
        bytes.extend_from_slice(&((frame % 32_768) as i16).to_le_bytes());
      }
    }
    bytes
  }

  pub(crate) fn data_bytes(name: &str) -> Vec<u8> {
    std::fs::read(
      PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name),
    )
    .expect("fixture")
  }

  /// HLS segments from `tests/data/hls`, with a request log.
  pub(crate) struct FixtureSegments {
    pub(crate) init: Vec<u8>,
    segments: Vec<Vec<u8>>,
    pub(crate) calls: std::sync::Mutex<Vec<usize>>,
  }

  impl crate::source::SegmentFetcher for FixtureSegments {
    fn fetch(&self, index: usize) -> std::io::Result<Box<dyn Read + Send>> {
      self
        .calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(index);
      Ok(Box::new(Cursor::new(self.segments[index].clone())))
    }
  }

  /// EXTINF durations of `tone.m3u8`.
  pub(crate) const EXTINF: [f64; 4] = [1.021678, 0.998458, 0.998458, 0.023220];

  pub(crate) fn hls_fixture() -> (Source, Arc<FixtureSegments>) {
    let fetcher = Arc::new(FixtureSegments {
      init: data_bytes("hls/init.mp4"),
      segments: (0..4)
        .map(|i| data_bytes(&format!("hls/seg{i}.m4s")))
        .collect(),
      calls: std::sync::Mutex::new(Vec::new()),
    });
    let mut starts = Vec::new();
    let mut total = 0.0;
    for duration in EXTINF {
      starts.push(Duration::from_secs_f64(total));
      total += duration;
    }
    let source = Source::Segmented(crate::source::Segmented {
      init: fetcher.init.clone().into(),
      starts: starts.into(),
      duration: Duration::from_secs_f64(total),
      fetcher: fetcher.clone(),
    });
    (source, fetcher)
  }
}

#[cfg(test)]
mod tests {
  use super::test_support::{FixtureSegments, data_bytes, hls_fixture, ramp_wav};
  use super::*;
  use crate::source::RangeFetcher;
  use std::io::{Cursor, Read};
  use std::path::PathBuf;
  use std::sync::atomic::{AtomicUsize, Ordering};
  use std::sync::{Arc, PoisonError};

  const FORMATS: [&str; 4] = ["tone.flac", "tone.mp3", "tone.ogg", "tone.m4a"];

  fn data(name: &str) -> Source {
    Source::File(
      PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name),
    )
  }

  fn decode_all(decoder: &mut Decoder) -> Vec<f32> {
    let mut out = Vec::new();
    while decoder.next_block(&mut out).expect("decode").is_some() {}
    out
  }

  fn sample_index(value: f32) -> i32 {
    (value * 32_768.0).round() as i32
  }

  #[test]
  fn wav_is_decoded_with_its_properties() {
    let mut decoder = Decoder::open(&Source::from(ramp_wav(44_100, 2, 44_100))).expect("open");
    assert_eq!(decoder.sample_rate(), 44_100);
    assert_eq!(decoder.duration(), Some(Duration::from_secs(1)));
    let out = decode_all(&mut decoder);
    assert_eq!(out.len(), 88_200);
    assert_eq!(sample_index(out[2000]), 1000);
    assert_eq!(sample_index(out[2001]), 1000);
  }

  #[test]
  fn mono_is_duplicated_to_stereo() {
    let mut decoder = Decoder::open(&Source::from(ramp_wav(48_000, 1, 4800))).expect("open");
    let out = decode_all(&mut decoder);
    assert_eq!(out.len(), 9600);
    assert_eq!(out[200], out[201]);
    assert_eq!(sample_index(out[200]), 100);
  }

  /// The rate sizes the resampler and every buffer after it.
  #[test]
  fn an_absurd_sample_rate_is_refused() {
    let open = |rate: u32| Decoder::open(&Source::from(ramp_wav(rate, 1, 100)));
    for rate in [1, 999, 768_001, 2_000_000_000] {
      assert!(open(rate).is_err(), "{rate}");
    }
    for rate in [1_000, 8_000, 192_000, 768_000] {
      assert!(open(rate).is_ok(), "{rate}");
    }
  }

  #[test]
  fn seek_on_wav_is_sample_accurate() {
    let mut decoder = Decoder::open(&Source::from(ramp_wav(48_000, 2, 48_000))).expect("open");
    for (to_ms, frame) in [(500u64, 24_000), (123, 5904), (900, 43_200), (0, 0)] {
      decoder.seek(Duration::from_millis(to_ms)).expect("seek");
      let mut block = Vec::new();
      let position = decoder
        .next_block(&mut block)
        .expect("decode")
        .expect("block");
      assert_eq!(sample_index(block[0]), frame % 32_768, "at {to_ms} ms");
      let got_ms = position.as_secs_f64() * 1000.0;
      assert!(
        (got_ms - to_ms as f64).abs() < 0.05,
        "position {got_ms} ms after seek to {to_ms} ms"
      );
    }
  }

  #[test]
  fn compressed_formats_decode_to_about_one_second_of_tone() {
    for name in FORMATS {
      let mut decoder = Decoder::open(&data(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
      assert_eq!(decoder.sample_rate(), 44_100, "{name}");
      let out = decode_all(&mut decoder);
      let frames = out.len() / 2;
      assert!(
        (frames as i64 - 44_100).abs() < 1200,
        "{name}: {frames} samples"
      );
      let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
      assert!(peak > 0.05, "{name}: peak {peak}");
      let middle: Vec<f32> = out[40_000..60_000].iter().step_by(2).copied().collect();
      let crossings = middle
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
      let freq = crossings as f64 / (middle.len() as f64 / 44_100.0);
      assert!((freq - 1000.0).abs() < 20.0, "{name}: {freq} Hz");
    }
  }

  #[test]
  fn alac_and_aiff_are_decoded_to_the_end() {
    for (name, rate) in [("alac.m4a", 44_100), ("tone.aiff", 22_050)] {
      let mut decoder = Decoder::open(&data(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
      assert_eq!(decoder.sample_rate(), rate, "{name}");
      let out = decode_all(&mut decoder);
      // 0.3 s, both channels.
      assert_eq!(out.len() as u32, rate * 3 / 10 * 2, "{name}");
      let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
      assert!(peak > 0.05, "{name}: peak {peak}");
    }
  }

  #[test]
  fn seek_on_compressed_formats_lands_on_the_requested_frame() {
    for name in FORMATS {
      let mut reference = Decoder::open(&data(name)).expect("open");
      let total = decode_all(&mut reference).len() / 2;
      let mut decoder = Decoder::open(&data(name)).expect("open");
      decoder.seek(Duration::from_millis(500)).expect("seek");
      let rest = decode_all(&mut decoder).len() / 2;
      let want = total - 22_050;
      assert!(
        (rest as i64 - want as i64).abs() <= 1,
        "{name}: {rest} instead of {want}"
      );
    }
  }

  struct MemoryFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
  }

  impl RangeFetcher for MemoryFetcher {
    fn fetch(&self, start: u64, end: Option<u64>) -> std::io::Result<Box<dyn Read + Send>> {
      self.calls.fetch_add(1, Ordering::Relaxed);
      let end = end.map_or(self.bytes.len(), |e| e as usize);
      Ok(Box::new(Cursor::new(
        self.bytes[start as usize..end].to_vec(),
      )))
    }

    fn len(&self) -> Option<u64> {
      Some(self.bytes.len() as u64)
    }
  }

  #[test]
  fn http_source_reads_and_seeks_through_the_fetcher() {
    let fetcher = Arc::new(MemoryFetcher {
      bytes: ramp_wav(48_000, 2, 48_000),
      calls: AtomicUsize::new(0),
    });
    let mut decoder = Decoder::open(&Source::Http(fetcher.clone())).expect("open");
    decoder.seek(Duration::from_millis(500)).expect("seek");
    let mut block = Vec::new();
    decoder
      .next_block(&mut block)
      .expect("decode")
      .expect("block");
    assert_eq!(sample_index(block[0]), 24_000);
    assert!(
      fetcher.calls.load(Ordering::Relaxed) >= 2,
      "one request per seek"
    );
  }

  /// Records the start byte of each request.
  struct LoggingFetcher {
    bytes: Vec<u8>,
    starts: std::sync::Mutex<Vec<u64>>,
  }

  impl LoggingFetcher {
    fn new(bytes: Vec<u8>) -> Arc<Self> {
      Arc::new(Self {
        bytes,
        starts: std::sync::Mutex::new(Vec::new()),
      })
    }

    fn starts(&self) -> Vec<u64> {
      self.starts.lock().expect("lock").clone()
    }
  }

  impl RangeFetcher for LoggingFetcher {
    fn fetch(&self, start: u64, end: Option<u64>) -> std::io::Result<Box<dyn Read + Send>> {
      self
        .starts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(start);
      let end = end.map_or(self.bytes.len(), |e| e as usize);
      Ok(Box::new(Cursor::new(
        self.bytes[start as usize..end].to_vec(),
      )))
    }

    fn len(&self) -> Option<u64> {
      Some(self.bytes.len() as u64)
    }
  }

  #[test]
  fn two_track_mp4_after_seek_needs_few_requests() {
    let bytes = data_bytes("tone_video.mp4");
    let reference = {
      let mut decoder = Decoder::open(&Source::from(bytes.clone())).expect("open");
      decoder.seek(Duration::from_secs(2)).expect("seek");
      decode_all(&mut decoder)
    };
    assert!(reference.len() > 100_000, "fixture read incorrectly");
    let fetcher = LoggingFetcher::new(bytes);
    let mut decoder = Decoder::open(&Source::Http(fetcher.clone())).expect("open");
    decoder.seek(Duration::from_secs(2)).expect("seek");
    let out = decode_all(&mut decoder);
    assert_eq!(out, reference, "decoded samples differ");
    let starts = fetcher.starts();
    eprintln!("mp4 two tracks: {} requests {starts:?}", starts.len());
    assert!(starts.len() <= 3, "{} requests: {starts:?}", starts.len());
  }

  #[test]
  fn warming_opens_seeks_and_stops_at_the_first_audible_block() {
    let mut bytes = data_bytes("hls/init.mp4");
    for i in 0..4 {
      bytes.extend(data_bytes(&format!("hls/seg{i}.m4s")));
    }
    let fetcher = LoggingFetcher::new(bytes.clone());
    let middle = Duration::from_millis(1500);
    warm(&Source::Http(fetcher.clone()), middle).expect("warm");
    let warmed = fetcher.starts();
    let listened = LoggingFetcher::new(bytes);
    let mut decoder = Decoder::open(&Source::Http(listened.clone())).expect("open");
    decoder.seek(middle).expect("seek");
    decoder.next_block(&mut Vec::new()).expect("block");
    assert_eq!(warmed, listened.starts(), "the requests of a voice");
    // Silence from end to end, then not an audio file at all.
    let mut silent = ramp_wav(8_000, 1, 80_000);
    silent[44..].fill(0);
    warm(&Source::from(silent), Duration::ZERO).expect("silence ends");
    assert!(warm(&Source::from(vec![0u8; 64]), Duration::ZERO).is_err());
  }

  fn hls_reference() -> Vec<f32> {
    let mut bytes = data_bytes("hls/init.mp4");
    for i in 0..4 {
      bytes.extend(data_bytes(&format!("hls/seg{i}.m4s")));
    }
    let mut decoder = Decoder::open(&Source::from(bytes)).expect("open");
    decode_all(&mut decoder)
  }

  fn hls_calls(fetcher: &FixtureSegments) -> Vec<usize> {
    let mut calls = fetcher.calls.lock().expect("lock").clone();
    calls.sort_unstable();
    calls.dedup();
    calls
  }

  #[test]
  fn segmented_open_makes_no_request_and_reports_the_sum_of_durations() {
    let (source, fetcher) = hls_fixture();
    let decoder = Decoder::open(&source).expect("open");
    assert_eq!(decoder.sample_rate(), 44_100);
    let secs = decoder.duration().expect("duration").as_secs_f64();
    assert!((secs - 3.041_814).abs() < 1e-6, "{secs} s");
    assert!(hls_calls(&fetcher).is_empty());
  }

  #[test]
  fn segmented_decodes_like_the_concatenated_file_with_growing_positions() {
    let reference = hls_reference();
    assert!(reference.len() > 100_000, "fixture read incorrectly");
    let (source, _) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    let mut out = Vec::new();
    let mut last = Duration::ZERO;
    while let Some(position) = decoder.next_block(&mut out).expect("decode") {
      assert!(position >= last, "decreasing position");
      last = position;
    }
    assert_eq!(out, reference);
    assert!(
      last > Duration::from_secs(2),
      "offset not applied: {last:?}"
    );
  }

  #[test]
  fn segmented_seek_lands_on_the_requested_frame_and_fetches_only_needed_segments() {
    let reference = hls_reference();
    let total = reference.len() / 2;
    let (source, fetcher) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    decoder.seek(Duration::from_millis(1500)).expect("seek");
    let mut out = Vec::new();
    let position = decoder
      .next_block(&mut out)
      .expect("decode")
      .expect("block");
    assert!(
      (position.as_secs_f64() - 1.5).abs() < 0.001,
      "position {position:?}"
    );
    out.extend(decode_all(&mut decoder));
    let want = total - 66_150;
    assert!(
      (out.len() as i64 / 2 - want as i64).abs() <= 1,
      "{} instead of {want}",
      out.len() / 2
    );
    let start = reference.len() - out.len();
    // The MDCT overlap of the first packet is missing after the rebuild: 2 packets skipped.
    let settle = 2 * 2048;
    assert!(
      reference[start + settle..]
        .iter()
        .zip(&out[settle..])
        .all(|(a, b)| (a - b).abs() < 1e-6),
      "samples differ from the reference"
    );
    assert_eq!(hls_calls(&fetcher), vec![1, 2, 3]);
  }

  #[test]
  fn segmented_seek_skips_the_leading_segments() {
    let (source, fetcher) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    decoder.seek(Duration::from_millis(2500)).expect("seek");
    decode_all(&mut decoder);
    assert_eq!(hls_calls(&fetcher), vec![2, 3]);
  }

  #[test]
  fn segmented_backward_seek_after_reading_restarts_the_stream() {
    let (source, _) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    let mut out = Vec::new();
    for _ in 0..200 {
      decoder.next_block(&mut out).expect("decode");
    }
    decoder.seek(Duration::from_millis(500)).expect("seek");
    let mut block = Vec::new();
    let position = decoder
      .next_block(&mut block)
      .expect("decode")
      .expect("block");
    assert!((position.as_secs_f64() - 0.5).abs() < 0.001, "{position:?}");
  }

  #[test]
  fn segmented_seek_to_the_exact_end_finishes_the_track() {
    let (source, _) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    let duration = decoder.duration().expect("duration");
    decoder.seek(duration).expect("seek");
    let mut out = Vec::new();
    assert_eq!(decoder.next_block(&mut out).expect("end of track"), None);
    assert_eq!(decoder.next_block(&mut out).expect("end of track"), None);
    decoder
      .seek(duration - Duration::from_millis(1))
      .expect("seek");
    assert_eq!(decoder.next_block(&mut out).expect("end of track"), None);
    decoder.seek(Duration::from_millis(500)).expect("seek");
    assert!(decoder.next_block(&mut out).expect("decode").is_some());
  }

  #[test]
  fn segmented_seek_past_the_end_is_an_error() {
    let (source, _) = hls_fixture();
    let mut decoder = Decoder::open(&source).expect("open");
    assert!(decoder.seek(Duration::from_secs(4)).is_err());
  }

  /// Strength of `freq` in one channel of interleaved stereo, 1.0 for a pure sine starting at phase 0.
  fn sine_match(stereo: &[f32], channel: usize, freq: f64) -> f64 {
    let (mut dot, mut energy, mut reference) = (0.0, 0.0, 0.0);
    for (i, frame) in stereo.as_chunks::<2>().0.iter().enumerate() {
      let want = (std::f64::consts::TAU * freq * i as f64 / 48_000.0).sin();
      let got = f64::from(frame[channel]);
      dot += want * got;
      energy += got * got;
      reference += want * want;
    }
    dot / (energy * reference).sqrt()
  }

  /// The encoder delay is 6.5 periods of the tone: kept, it would flip the sign of the match.
  #[test]
  fn opus_in_ogg_is_exact_to_the_sample() {
    let mut decoder = Decoder::open(&data("tone.opus")).expect("open");
    assert_eq!(decoder.sample_rate(), 48_000);
    assert_eq!(decoder.duration(), Some(Duration::from_secs(1)));
    let out = decode_all(&mut decoder);
    assert_eq!(out.len(), 96_000);
    let score = sine_match(&out, 0, 1000.0);
    assert!(score > 0.995, "{score}");
  }

  /// WebM counts in milliseconds.
  #[test]
  fn opus_in_webm_is_exact_to_the_millisecond() {
    for (name, frames) in [("tone.webm", 48_000), ("short_frames.webm", 14_400)] {
      let mut decoder = Decoder::open(&data(name)).expect("open");
      let duration = decoder.duration().expect("duration").as_secs_f64();
      assert!((duration - f64::from(frames) / 48_000.0).abs() < 0.01);
      let got = decode_all(&mut decoder).len() as i64 / 2;
      assert!((got - i64::from(frames)).abs() <= 48, "{name}: {got}");
    }
  }

  #[test]
  fn opus_keeps_the_front_left_and_right_channels() {
    for name in ["stereo.opus", "surround.opus"] {
      let mut decoder = Decoder::open(&data(name)).expect("open");
      let out = decode_all(&mut decoder);
      for (channel, freq) in [(0, 1000.0), (1, 500.0)] {
        let score = sine_match(&out, channel, freq);
        assert!(score > 0.97, "{name}, channel {channel}: {score}");
      }
    }
  }

  #[test]
  fn opus_seek_lands_on_the_requested_frame_with_a_settled_decoder() {
    let reference = decode_all(&mut Decoder::open(&data("tone.opus")).expect("open"));
    let mut decoder = Decoder::open(&data("tone.opus")).expect("open");
    for ms in [500, 123, 900, 0, 40] {
      decoder.seek(Duration::from_millis(ms)).expect("seek");
      let mut out = Vec::new();
      let position = decoder.next_block(&mut out).expect("decode");
      assert_eq!(position, Some(Duration::from_millis(ms)));
      out.extend(decode_all(&mut decoder));
      let tail = &reference[ms as usize * 96..];
      assert_eq!(out.len(), tail.len(), "at {ms} ms");
      let gap = tail.iter().zip(&out).map(|(a, b)| (a - b).abs());
      let gap = gap.fold(0f32, f32::max);
      assert!(gap < 0.01, "at {ms} ms: {gap}");
    }
  }

  /// `tone.webm` has several clusters, `copied.opus` starts at a timestamp above 0, `two_streams.opus`
  /// interleaves two tracks: the readers of `symphonia` miss these seeks or never return.
  #[test]
  fn seek_works_where_the_container_reader_fails() {
    for name in ["tone.webm", "copied.opus", "two_streams.opus"] {
      let reference = decode_all(&mut Decoder::open(&data(name)).expect("open"));
      let mut decoder = Decoder::open(&data(name)).expect("open");
      for ms in [700, 0, 40, 950, 300] {
        decoder.seek(Duration::from_millis(ms)).expect("seek");
        let mut out = Vec::new();
        let position = decoder.next_block(&mut out).expect("decode");
        let gap = position.expect("block").as_secs_f64() - ms as f64 / 1000.0;
        assert!(gap.abs() < 0.0015, "{name} at {ms} ms: {gap}");
        let rest = (out.len() + decode_all(&mut decoder).len()) as i64;
        let want = reference.len() as i64 - ms as i64 * 96;
        assert!((rest - want).abs() <= 96, "{name} at {ms} ms: {rest}");
      }
    }
  }

  #[test]
  fn a_finished_track_can_be_seeked_again() {
    for name in ["tone.opus", "tone.webm", "tone.flac", "tone.m4a"] {
      let mut decoder = Decoder::open(&data(name)).expect("open");
      decode_all(&mut decoder);
      assert!(decoder.seek(Duration::from_secs(9)).is_err(), "{name}");
      let mut out = Vec::new();
      assert_eq!(decoder.next_block(&mut out).expect("end"), None, "{name}");
      decoder.seek(Duration::from_millis(500)).expect("seek");
      let position = decoder.next_block(&mut out).expect("decode");
      let position = position.expect("block").as_secs_f64();
      assert!((position - 0.5).abs() < 0.001, "{name}: {position}");
    }
  }

  /// Without it, the reader drops the damaged pages before the decoder sees them.
  fn fix_ogg_checksums(bytes: &mut [u8]) {
    let mut at = 0;
    while let Some(page) = bytes.get_mut(at..).filter(|page| page.starts_with(b"OggS")) {
      let Some(&segments) = page.get(26) else {
        return;
      };
      let header = 27 + usize::from(segments);
      let Some(table) = page.get(27..header) else {
        return;
      };
      let len = header + table.iter().map(|&size| usize::from(size)).sum::<usize>();
      let Some(page) = page.get_mut(..len) else {
        return;
      };
      page[22..26].fill(0);
      let crc = page.iter().fold(0u32, |crc, &byte| {
        (0..8).fold(crc ^ (u32::from(byte) << 24), |crc, _| {
          (crc << 1) ^ if crc >> 31 == 1 { 0x04C1_1DB7 } else { 0 }
        })
      });
      page[22..26].copy_from_slice(&crc.to_le_bytes());
      at += len;
    }
  }

  #[test]
  fn damaged_opus_files_never_panic() {
    let mut state = 0x2545_F491u32;
    let mut random = |below: usize| {
      state ^= state << 13;
      state ^= state >> 17;
      state ^= state << 5;
      state as usize % below
    };
    for name in ["tone.opus", "tone.webm", "surround.opus"] {
      let intact = data_bytes(name);
      for _ in 0..60 {
        let mut bytes = intact.clone();
        bytes.truncate(1 + random(intact.len()));
        for _ in 0..random(8) {
          let at = random(bytes.len());
          bytes[at] = random(256) as u8;
        }
        fix_ogg_checksums(&mut bytes);
        let Ok(mut decoder) = Decoder::open(&Source::from(bytes)) else {
          continue;
        };
        let mut out = Vec::new();
        while let Ok(Some(_)) = decoder.next_block(&mut out) {}
        let _ = decoder.seek(Duration::from_millis(300));
        while let Ok(Some(_)) = decoder.next_block(&mut out) {}
        assert!(out.iter().all(|v| v.is_finite()), "{name}");
      }
    }
  }

  #[test]
  fn invalid_data_returns_an_error_instead_of_panicking() {
    assert!(Decoder::open(&Source::from(vec![0u8; 2048])).is_err());
    assert!(Decoder::open(&Source::File(PathBuf::from("absent.flac"))).is_err());
  }

  #[test]
  fn a_wav_without_sample_rate_is_an_error_instead_of_a_panic() {
    assert!(Decoder::open(&Source::from(ramp_wav(0, 2, 64))).is_err());
  }
}
