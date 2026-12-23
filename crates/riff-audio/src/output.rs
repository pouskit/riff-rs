//! Audio output via `cpal`, behind a trait so the engine can be tested without a device.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, ErrorKind, FromSample, Host, Sample, SampleFormat, SizedSample, StreamConfig};

use crate::AudioError;
use crate::mixer::Mixer;

const BUFFER_FRAMES: usize = 1024;

/// Description of an output device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
  pub id: String,
  pub name: String,
  pub is_default: bool,
}

/// What the output reports to the controller.
pub(crate) enum OutputNotice {
  /// Unusable stream: to be reopened.
  Lost(String),
  /// The system moved the stream to another device: the stream stays active.
  Rerouted,
}

/// Callback from the output to the controller.
pub(crate) type OutputNotifier = Arc<dyn Fn(OutputNotice) + Send + Sync>;

pub(crate) trait OutputStream {
  fn sample_rate(&self) -> u32;
  fn name(&self) -> String;
  /// True if the stream follows the default device and the default has changed.
  fn device_changed(&self) -> bool {
    false
  }
  fn suspend(&self);
  fn resume(&self);
}

pub(crate) trait OutputBackend: Send {
  /// Opens the output: `build` receives the chosen sample rate and supplies the callback's mixer.
  fn open(
    &mut self,
    device: Option<&str>,
    build: &mut dyn FnMut(u32) -> Mixer,
    notifier: OutputNotifier,
  ) -> Result<Box<dyn OutputStream>, AudioError>;
}

/// Real output.
pub(crate) struct CpalBackend;

struct CpalStream {
  stream: cpal::Stream,
  sample_rate: u32,
  name: String,
  /// Identifier of the open device if it was chosen as the default, otherwise `None`.
  default_id: Option<cpal::DeviceId>,
}

impl OutputStream for CpalStream {
  fn sample_rate(&self) -> u32 {
    self.sample_rate
  }

  fn name(&self) -> String {
    self.name.clone()
  }

  fn device_changed(&self) -> bool {
    let Some(opened) = &self.default_id else {
      return false;
    };
    let current = cpal::default_host()
      .default_output_device()
      .and_then(|device| device.id().ok());
    current.is_some_and(|id| id != *opened)
  }

  fn suspend(&self) {
    if let Err(err) = self.stream.pause() {
      tracing::warn!(error = %err, "output suspend refused");
    }
  }

  fn resume(&self) {
    if let Err(err) = self.stream.play() {
      tracing::warn!(error = %err, "output resume refused");
    }
  }
}

fn stream_error(err: impl std::fmt::Display) -> AudioError {
  AudioError::Stream(err.to_string())
}

/// Picks the device and also returns the default's identifier if that is the one opened.
///
/// The default is opened by its exact identifier, not through `cpal`'s virtual device:
/// measured on Windows 11 with an unplugged headset, the virtual one then fails on every open
/// across the whole process (`0x80010106`), even once the device is plugged back in, whereas the
/// exact one succeeds.
fn select_device(host: &Host, id: Option<&str>) -> Option<(Device, Option<cpal::DeviceId>)> {
  if let Some(id) = id
    && let Ok(parsed) = id.parse()
    && let Some(device) = host.device_by_id(&parsed)
  {
    return Some((device, None));
  }
  let default = host.default_output_device()?;
  let Ok(default_id) = default.id() else {
    return Some((default, None));
  };
  let device = host.device_by_id(&default_id).unwrap_or(default);
  Some((device, Some(default_id)))
}

fn device_name(device: &Device) -> String {
  device
    .description()
    .map_or_else(|_| "unknown device".to_string(), |d| d.name().to_string())
}

impl OutputBackend for CpalBackend {
  fn open(
    &mut self,
    device: Option<&str>,
    build: &mut dyn FnMut(u32) -> Mixer,
    notifier: OutputNotifier,
  ) -> Result<Box<dyn OutputStream>, AudioError> {
    let host = cpal::default_host();
    let (device, default_id) = select_device(&host, device).ok_or(AudioError::NoDevice)?;
    let supported = device.default_output_config().map_err(stream_error)?;
    let sample_rate = supported.sample_rate();
    let config = supported.config();
    let mixer = build(sample_rate);
    let stream = match supported.sample_format() {
      SampleFormat::F32 => build_stream::<f32>(&device, config, mixer, notifier),
      SampleFormat::F64 => build_stream::<f64>(&device, config, mixer, notifier),
      SampleFormat::I16 => build_stream::<i16>(&device, config, mixer, notifier),
      SampleFormat::I32 => build_stream::<i32>(&device, config, mixer, notifier),
      SampleFormat::U16 => build_stream::<u16>(&device, config, mixer, notifier),
      SampleFormat::U8 => build_stream::<u8>(&device, config, mixer, notifier),
      other => Err(AudioError::Stream(format!(
        "unsupported sample format: {other}"
      ))),
    }?;
    stream.play().map_err(stream_error)?;
    let name = device_name(&device);
    Ok(Box::new(CpalStream {
      stream,
      sample_rate,
      name,
      default_id,
    }))
  }
}

fn build_stream<T>(
  device: &Device,
  config: StreamConfig,
  mut mixer: Mixer,
  notifier: OutputNotifier,
) -> Result<cpal::Stream, AudioError>
where
  T: SizedSample + FromSample<f32> + Send + 'static,
{
  let channels = usize::from(config.channels).max(1);
  let mut left = vec![0.0f32; BUFFER_FRAMES];
  let mut right = vec![0.0f32; BUFFER_FRAMES];
  let mut broken = false;
  let on_render = Arc::clone(&notifier);
  let data = move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
    render_guarded(output, &mut broken, &on_render, |output| {
      for frames in output.chunks_mut(BUFFER_FRAMES * channels) {
        let count = frames.len() / channels;
        mixer.render(&mut left[..count], &mut right[..count]);
        interleave(frames, channels, &left[..count], &right[..count]);
      }
    });
  };
  let error = move |err: cpal::Error| match err.kind() {
    ErrorKind::DeviceChanged => notifier(OutputNotice::Rerouted),
    ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
      tracing::warn!(error = %err, "audio output event");
    }
    _ => notifier(OutputNotice::Lost(err.to_string())),
  };
  device
    .build_output_stream::<T, _, _>(config, data, error, None)
    .map_err(stream_error)
}

/// Runs the renderer of one callback. A panic, which must not reach the system's audio thread, gives silence, retires
/// the renderer for good and reports the stream lost, once.
fn render_guarded<T: Sample>(
  output: &mut [T],
  broken: &mut bool,
  notifier: &OutputNotifier,
  render: impl FnOnce(&mut [T]),
) {
  if !*broken {
    if catch_unwind(AssertUnwindSafe(|| render(&mut *output))).is_ok() {
      return;
    }
    *broken = true;
    // Allocates: once, on a path where the stream is lost anyway.
    notifier(OutputNotice::Lost("the audio renderer crashed".to_string()));
  }
  output.fill(T::EQUILIBRIUM);
}

/// Writes the output: stereo on the first two channels, mono average, silence beyond.
fn interleave<T>(output: &mut [T], channels: usize, left: &[f32], right: &[f32])
where
  T: Sample + FromSample<f32>,
{
  for ((frame, l), r) in output.chunks_mut(channels).zip(left).zip(right) {
    if let [mono] = frame {
      *mono = T::from_sample((0.5 * (l + r)).clamp(-1.0, 1.0));
    } else {
      let (front, rest) = frame.split_at_mut(2);
      front[0] = T::from_sample(l.clamp(-1.0, 1.0));
      front[1] = T::from_sample(r.clamp(-1.0, 1.0));
      rest.iter_mut().for_each(|sample| *sample = T::EQUILIBRIUM);
    }
  }
}

/// List of output devices.
pub(crate) fn list_devices() -> Vec<DeviceInfo> {
  let host = cpal::default_host();
  let default_id = host
    .default_output_device()
    .and_then(|device| device.id().ok());
  let Ok(devices) = host.output_devices() else {
    return Vec::new();
  };
  devices
    .filter_map(|device| {
      let id = device.id().ok()?;
      Some(DeviceInfo {
        is_default: default_id.as_ref() == Some(&id),
        id: id.to_string(),
        name: device_name(&device),
      })
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn stereo_goes_to_the_first_two_channels() {
    let mut out = [9.0f32; 8];
    interleave(&mut out, 4, &[0.5, -0.5], &[0.25, -0.25]);
    assert_eq!(out, [0.5, 0.25, 0.0, 0.0, -0.5, -0.25, 0.0, 0.0]);
  }

  #[test]
  fn mono_output_averages_the_channels() {
    let mut out = [9.0f32; 2];
    interleave(&mut out, 1, &[1.0, 0.5], &[0.0, 0.5]);
    assert_eq!(out, [0.5, 0.5]);
  }

  #[test]
  fn a_renderer_panic_gives_silence_and_one_notice() {
    let lost = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&lost);
    let notifier: OutputNotifier = Arc::new(move |notice| {
      assert!(matches!(notice, OutputNotice::Lost(_)));
      count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    let mut broken = false;
    let mut out = [0.0f32; 4];
    render_guarded(&mut out, &mut broken, &notifier, |out| out.fill(0.5));
    assert_eq!(out, [0.5; 4]);
    render_guarded(&mut out, &mut broken, &notifier, |out| {
      out.fill(0.7);
      panic!("renderer bug");
    });
    assert_eq!(out, [0.0; 4]);
    out.fill(9.0);
    render_guarded(&mut out, &mut broken, &notifier, |_| {
      unreachable!("a broken renderer is never called again")
    });
    assert_eq!(out, [0.0; 4]);
    assert_eq!(lost.load(std::sync::atomic::Ordering::Relaxed), 1);
  }

  #[test]
  fn values_are_clipped_at_the_conversion() {
    let mut out = [0.0f32; 2];
    interleave(&mut out, 2, &[2.0], &[-2.0]);
    assert_eq!(out, [1.0, -1.0]);
    let mut ints = [0i16; 2];
    interleave(&mut ints, 2, &[2.0], &[-2.0]);
    assert!(ints[0] > 32_000 && ints[1] < -32_000);
  }
}
