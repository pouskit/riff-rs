//! Parsing of the options shared by `play` and `render`.

use riff_audio::{AudioSettings, HqEngine, HqSettings};

/// Command-line effect options.
#[derive(Debug, Default)]
pub struct EffectOptions {
  pub settings: AudioSettings,
  pub hq: Option<HqSettings>,
}

fn number(flag: &str, value: Option<String>) -> Result<f32, String> {
  let value = value.ok_or_else(|| format!("{flag}: missing value"))?;
  value
    .parse()
    .map_err(|_| format!("{flag}: invalid number: {value}"))
}

fn engine(value: Option<String>) -> Result<HqEngine, String> {
  match value.as_deref() {
    Some("hqmusic-3") => Ok(HqEngine::HqMusic3),
    Some("glyphs-7B") => Ok(HqEngine::Glyphs7B),
    Some("fyro1.1") => Ok(HqEngine::Fyro11),
    other => Err(format!("--hq: unknown engine: {other:?}")),
  }
}

fn bands(value: Option<String>) -> Result<[f32; 10], String> {
  let value = value.ok_or("--eq: missing value")?;
  let gains: Vec<f32> = value
    .split(',')
    .map(|gain| {
      gain
        .trim()
        .parse()
        .map_err(|_| format!("--eq: invalid number: {gain}"))
    })
    .collect::<Result<_, _>>()?;
  gains
    .try_into()
    .map_err(|_| "--eq: 10 gains expected".to_string())
}

impl EffectOptions {
  /// Applies `flag` if it is an effect option. Returns false if it is unknown.
  ///
  /// # Errors
  /// Missing or invalid value.
  pub fn apply(
    &mut self,
    flag: &str,
    args: &mut impl Iterator<Item = String>,
  ) -> Result<bool, String> {
    let settings = &mut self.settings;
    match flag {
      "--eq" => settings.eq.bands = bands(args.next())?,
      "--reverb" => settings.reverb = number(flag, args.next())?,
      "--echo" => settings.echo = number(flag, args.next())?,
      "--distortion" => settings.distortion = number(flag, args.next())?,
      "--muffled" => settings.muffled = number(flag, args.next())?,
      "--speed" => settings.speed = number(flag, args.next())?,
      "--speed-pitch" => settings.speed_pitch = number(flag, args.next())?,
      "--pitch" => settings.pitch = number(flag, args.next())?,
      "--hq" => {
        self.hq = Some(HqSettings {
          engine: engine(args.next())?,
          ..HqSettings::default()
        });
      }
      _ => return Ok(false),
    }
    Ok(true)
  }
}
