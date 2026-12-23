//! Opus for `symphonia`, which reads its containers (Ogg, WebM) but has no decoder for it.

use std::time::Duration;

use opus_pure::{MAX_PACKET_SAMPLES, OpusMSDecoder};
use symphonia::core::audio::{
  AsGenericAudioBufferRef, AudioBuffer, AudioMut, AudioSpec, Channels, GenericAudioBufferRef,
  Position,
};
use symphonia::core::codecs::CodecInfo;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, FinalizeResult};
use symphonia::core::errors::{Result, decode_error, unsupported_error};
use symphonia::core::packet::PacketRef;

const RATE: u32 = 48_000;
/// Audio to decode before a seek target for the decoder to converge (RFC 7845, section 4.6).
pub(crate) const PREROLL: Duration = Duration::from_millis(80);

/// Fields of the `OpusHead` header used for playback (RFC 7845, section 5.1).
#[derive(Clone, Copy)]
struct Head {
  channels: u8,
  gain_q8: i16,
  family: u8,
}

impl Head {
  fn parse(data: &[u8]) -> Option<Self> {
    let head: &[u8; 19] = data.first_chunk()?;
    if !head.starts_with(b"OpusHead") {
      return None;
    }
    let gain = [head[16], head[17]];
    Some(Self {
      channels: head[9],
      // Version 0 is the MP4 variant, in big-endian.
      gain_q8: match head[8] {
        0 => i16::from_be_bytes(gain),
        _ => i16::from_le_bytes(gain),
      },
      family: head[18],
    })
  }

  fn decoder(self) -> opus_pure::Result<OpusMSDecoder> {
    OpusMSDecoder::new(RATE as i32, usize::from(self.channels), self.family)
  }

  /// Decoded channels to keep: surround (Vorbis order, center second) gives its front left and right.
  fn kept(self) -> &'static [usize] {
    match self.channels {
      1 => &[0],
      2 | 4 => &[0, 1],
      _ => &[0, 2],
    }
  }
}

pub(crate) struct OpusDecoder {
  head: Head,
  decoder: OpusMSDecoder,
  gain: f32,
  params: AudioCodecParameters,
  pcm: Vec<f32>,
  buffer: AudioBuffer<f32>,
}

impl OpusDecoder {
  /// # Errors
  /// Missing or invalid header, unsupported channel layout.
  pub(crate) fn new(params: &AudioCodecParameters) -> Result<Self> {
    let Some(head) = params.extra_data.as_deref().and_then(Head::parse) else {
      return decode_error("opus: invalid header");
    };
    let Ok(decoder) = head.decoder() else {
      return unsupported_error("opus: unsupported channel layout");
    };
    let channels = match head.kept().len() {
      1 => Position::FRONT_LEFT,
      _ => Position::FRONT_LEFT | Position::FRONT_RIGHT,
    };
    let spec = AudioSpec::new(RATE, Channels::Positioned(channels));
    Ok(Self {
      head,
      decoder,
      gain: 10f32.powf(f32::from(head.gain_q8) / (20.0 * 256.0)),
      params: params.clone(),
      pcm: vec![0.0; MAX_PACKET_SAMPLES * usize::from(head.channels)],
      buffer: AudioBuffer::new(spec, MAX_PACKET_SAMPLES),
    })
  }
}

impl AudioDecoder for OpusDecoder {
  fn reset(&mut self) {
    if let Ok(decoder) = self.head.decoder() {
      self.decoder = decoder;
    }
  }

  fn codec_info(&self) -> &CodecInfo {
    &CodecInfo {
      short_name: "opus",
      long_name: "Opus",
      profiles: &[],
    }
  }

  fn codec_params(&self) -> &AudioCodecParameters {
    &self.params
  }

  fn decode_ref(&mut self, packet: &PacketRef<'_>) -> Result<GenericAudioBufferRef<'_>> {
    self.buffer.clear();
    // The decoder takes an empty packet for a lost one and makes up 120 ms of sound.
    if packet.data.is_empty() {
      return decode_error("opus: empty packet");
    }
    let decoded = self
      .decoder
      .decode(packet.data, MAX_PACKET_SAMPLES, &mut self.pcm);
    let Ok(frames) = decoded else {
      return decode_error("opus: invalid packet");
    };
    self.buffer.render_uninit(Some(frames));
    let channels = usize::from(self.head.channels);
    for (plane, &from) in self.buffer.iter_planes_mut().zip(self.head.kept()) {
      let samples = self.pcm.iter().skip(from).step_by(channels);
      for (out, sample) in plane.iter_mut().zip(samples) {
        *out = sample * self.gain;
      }
    }
    Ok(self.buffer.as_generic_audio_buffer_ref())
  }

  fn finalize(&mut self) -> FinalizeResult {
    FinalizeResult::default()
  }

  fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
    self.buffer.as_generic_audio_buffer_ref()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use symphonia::core::packet::Packet;
  use symphonia::core::units::{Duration as Ticks, Timestamp};

  fn params(channels: u8, gain_q8: i16, family: u8) -> AudioCodecParameters {
    let mut head = b"OpusHead\x01".to_vec();
    head.extend([channels, 0x38, 1, 0x80, 0xBB, 0, 0]);
    head.extend(gain_q8.to_le_bytes());
    head.push(family);
    let mut params = AudioCodecParameters::new();
    params.with_extra_data(head.into());
    params
  }

  fn tone_packet() -> Packet {
    let mut encoder =
      opus_pure::OpusEncoder::new(48_000, 1, opus_pure::Application::Audio).expect("encoder");
    let samples: Vec<f32> = (0..960).map(|i| (i as f32 * 0.13).sin() * 0.2).collect();
    let mut packet = vec![0; 4000];
    let len = encoder.encode(&samples, 960, &mut packet).expect("encode");
    packet.truncate(len);
    Packet::new(0, Timestamp::ZERO, Ticks::new(960), packet)
  }

  fn peak(gain_q8: i16) -> f32 {
    let mut decoder = OpusDecoder::new(&params(1, gain_q8, 0)).expect("decoder");
    let buffer = decoder.decode(&tone_packet()).expect("decode");
    assert_eq!(buffer.frames(), 960);
    let mut samples = vec![0f32; 960];
    buffer.copy_to_slice_interleaved(&mut samples);
    samples.iter().fold(0f32, |max, v| max.max(v.abs()))
  }

  #[test]
  fn header_gain_is_applied() {
    let ratio = peak(1541) / peak(0);
    assert!((ratio - 2.0).abs() < 0.001, "{ratio}");
  }

  #[test]
  fn mp4_header_gain_is_big_endian() {
    let mut params = params(1, 1541i16.swap_bytes(), 0);
    let mut head = params.extra_data.take().expect("header");
    head[8] = 0;
    assert_eq!(Head::parse(&head).expect("header").gain_q8, 1541);
  }

  #[test]
  fn unusable_headers_are_refused() {
    for (channels, family) in [(0, 0), (3, 0), (9, 1), (2, 2), (2, 255)] {
      assert!(OpusDecoder::new(&params(channels, 0, family)).is_err());
    }
    assert!(OpusDecoder::new(&AudioCodecParameters::new()).is_err());
    let mut short = params(2, 0, 0);
    short.with_extra_data(b"OpusHead\x01\x02".to_vec().into());
    assert!(OpusDecoder::new(&short).is_err());
  }

  #[test]
  fn an_empty_packet_makes_no_sound() {
    let mut decoder = OpusDecoder::new(&params(2, 0, 0)).expect("decoder");
    let empty = Packet::new(0, Timestamp::ZERO, Ticks::ZERO, Vec::new());
    assert!(decoder.decode(&empty).is_err());
    assert_eq!(decoder.last_decoded().frames(), 0);
  }
}
