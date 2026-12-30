//! Track download and trimming. The view is in `screens/download.rs`.

use crate::app::{App, Effect, Message};
use crate::manage::{FolderKind, ToolsWhy, tools_status_read};
use crate::ui::{Modal, ReplyTag};
use crate::update::post_json;
use crate::user_data::Track;
use riff_audio::{AudioSettings, HqSettings};
use riff_core::services::tools::Tool;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

/// Formats de `#format-chips-grid`.
pub const FORMATS: [(&str, &str); 5] = [
  ("mp3", "Universal"),
  ("flac", "Lossless"),
  ("m4a", "M4A"),
  ("opus", "Modern"),
  ("wav", "WAV"),
];
/// Qualities of `#quality-chips-grid`.
pub const QUALITIES: [(&str, &str); 4] = [
  ("0", "Studio"),
  ("2", "High quality"),
  ("4", "Standard"),
  ("5", "Compact"),
];
/// Minimum gap between the handles (`minRatio`).
pub const MIN_TRIM: f64 = 1.0;
/// Colonnes de l'onde.
pub const WAVE_COLUMNS: usize = 420;
/// Assumed duration of a track with no known duration (`openDownloadModal`).
const UNKNOWN_DURATION: f64 = 180.0;
/// `saveTrackTrim`: a trim covering the whole track is removed.
const FULL_START: f64 = 0.15;
const FULL_END: f64 = 0.25;

/// Tabs of the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DownloadTab {
  #[default]
  File,
  Trim,
}

/// Trim handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
  Start,
  End,
}

/// Trim selection, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimRange {
  pub start: f64,
  pub end: f64,
  pub duration: f64,
}

fn tenth(value: f64) -> f64 {
  (value * 10.0).round() / 10.0
}

impl TrimRange {
  /// The whole duration.
  #[must_use]
  pub fn whole(duration: f64) -> Self {
    let duration = if duration.is_finite() && duration > 0.0 {
      duration
    } else {
      UNKNOWN_DURATION
    };
    Self {
      start: 0.0,
      end: duration,
      duration,
    }
  }

  /// Moves a handle: rounded to the tenth, at least [`MIN_TRIM`] between the two, never outside the track.
  #[must_use]
  pub fn moved(self, handle: Handle, seconds: f64) -> Self {
    let seconds = if seconds.is_finite() {
      tenth(seconds)
    } else {
      return self;
    };
    match handle {
      Handle::Start => Self {
        start: seconds.min(self.end - MIN_TRIM).max(0.0),
        ..self
      },
      Handle::End => Self {
        end: seconds.max(self.start + MIN_TRIM).min(self.duration),
        ..self
      },
    }
  }

  /// The whole duration is selected.
  #[must_use]
  pub fn is_whole(self) -> bool {
    self.start <= FULL_START && self.end >= self.duration - FULL_END
  }

  /// Selected duration.
  #[must_use]
  pub fn length(self) -> f64 {
    self.end - self.start
  }
}

/// What to do to produce the file.
#[derive(Debug, Clone, PartialEq)]
pub enum DownloadPlan {
  /// Online track, without effects: `/api/download`.
  Remote,
  /// Local file: trim and encode through `encode_file`, without network.
  Local(PathBuf),
  /// With effects: raw audio, `offline::render`, then `encode_file`.
  Rendered {
    local: Option<PathBuf>,
    settings: Box<AudioSettings>,
    hq: Option<HqSettings>,
  },
}

impl DownloadPlan {
  /// yt-dlp needs ffmpeg to extract the audio it fetches.
  #[must_use]
  pub const fn tools(&self) -> &'static [Tool] {
    match self {
      Self::Local(_) | Self::Rendered { local: Some(_), .. } => &[Tool::Ffmpeg],
      Self::Remote | Self::Rendered { local: None, .. } => &Tool::ALL,
    }
  }
}

/// Requested download.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadJob {
  pub token: u64,
  pub track: Box<Track>,
  pub format: String,
  pub quality: String,
  pub trim: Option<(f64, f64)>,
  pub plan: DownloadPlan,
}

/// Parameters of `/api/download`, as in Riff's `downloadTrack`.
#[must_use]
pub fn download_query(job: &DownloadJob, raw: bool) -> Vec<(String, String)> {
  let track = &job.track;
  let (id, url) = crate::stream::online_address(track);
  let mut query = vec![
    ("title".to_string(), track.title.clone().unwrap_or_default()),
    (
      "artist".to_string(),
      track.artist.clone().unwrap_or_default(),
    ),
    ("id".to_string(), id.unwrap_or_default()),
    ("url".to_string(), url.unwrap_or_default()),
    (
      "duration".to_string(),
      track.duration.unwrap_or(0.0).to_string(),
    ),
    (
      "thumbnail".to_string(),
      crate::images::download_thumbnail(&track.thumb_url().unwrap_or_default()),
    ),
    ("format".to_string(), job.format.clone()),
    ("quality".to_string(), job.quality.clone()),
  ];
  if raw {
    query.push(("raw".to_string(), "1".to_string()));
  } else if let Some((start, end)) = job.trim {
    query.push(("start".to_string(), start.to_string()));
    query.push(("end".to_string(), end.to_string()));
  }
  query
}

/// Download state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DownloadState {
  #[default]
  Idle,
  Running,
  Done(String),
  Failed(String),
}

/// Trim waveform: computed on demand.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum WaveState {
  #[default]
  Empty,
  Loading,
  Ready(Vec<f32>),
  Failed(String),
}

/// Result of the waveform computation.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveData {
  pub peaks: Vec<f32>,
  pub duration: f64,
}

/// `Download all`: remote tracks of a playlist, downloaded one after another.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadBatch {
  pub name: String,
  pub tracks: Vec<Track>,
  /// Rank of the current track, or of the next one.
  pub current: usize,
  pub done: usize,
  pub failed: usize,
  /// Cancel requested: the batch stops at the end of the current track.
  pub cancelling: bool,
  /// Which titles are in the downloads folder; `None` while it is read.
  pub present: Option<Vec<bool>>,
  /// The titles already there are downloaded again.
  pub again: bool,
  /// Titles left out of the started batch.
  pub skipped: usize,
}

impl DownloadBatch {
  /// Titles of the list, those left out included.
  #[must_use]
  pub fn total(&self) -> usize {
    self.tracks.len() + self.skipped
  }

  /// Titles found in the downloads folder.
  #[must_use]
  pub fn already(&self) -> usize {
    let found = self.present.iter().flatten().filter(|here| **here).count();
    self.skipped + found
  }

  /// Titles `Start` downloads: none while the folder is read.
  #[must_use]
  pub fn to_download(&self) -> usize {
    self.present.as_ref().map_or(0, |present| {
      present.iter().filter(|here| self.again || !**here).count()
    })
  }

  /// Leaves out the titles already there, unless they are asked again.
  fn skip_present(&mut self) {
    let Some(present) = &mut self.present else {
      return;
    };
    if !self.again {
      let mut here = present.iter();
      self.tracks.retain(|_| here.next() != Some(&true));
      self.skipped = present.len() - self.tracks.len();
    }
    *present = vec![false; self.tracks.len()];
  }
}

/// State of the window.
#[derive(Debug, Clone, Default)]
pub struct DownloadUi {
  pub batch: Option<DownloadBatch>,
  pub track: Option<Box<Track>>,
  pub tab: DownloadTab,
  pub quality: String,
  pub with_effects: bool,
  pub state: DownloadState,
  pub token: u64,
  pub trim: Option<TrimRange>,
  pub wave: WaveState,
  pub wave_token: u64,
  /// Excerpt preview: playback stops at this position.
  pub preview_end: Option<f64>,
  /// The single title of the window is in the downloads folder.
  pub already: bool,
  /// Number of the last check of the downloads folder: an older answer is ignored.
  pub check_token: u64,
  /// Download that waits for the folder the dialog asks for.
  pub waiting: Option<Box<DownloadJob>>,
}

/// Messages of the window.
#[derive(Debug, Clone)]
pub enum DownloadMessage {
  Open(Box<Track>),
  Tab(DownloadTab),
  Format(String),
  Again(bool),
  OpenFolder,
  Quality(String),
  ToggleEffects(bool),
  Start,
  Cancel,
  /// No folder was chosen and the default one cannot be written: nothing was downloaded yet.
  NoFolder(Box<DownloadJob>),
  Finished(u64, Result<String, String>),
  WaveReady(u64, Result<WaveData, String>),
  MoveHandle(Handle, f64),
  SaveTrim,
  ResetTrim,
  Preview,
}

impl App {
  /// Saved trim of a track (`getTrackTrim`): ignored if it is shorter than 1.5 s, as in Riff.
  #[must_use]
  pub fn saved_trim(&self, track: &Track) -> Option<(f64, f64)> {
    let trim = self
      .data
      .track_trims
      .get(&track.canonical_id(&self.data.platform))?;
    let start = trim
      .get("start")
      .and_then(serde_json::Value::as_f64)
      .unwrap_or(0.0)
      .max(0.0);
    let end = trim.get("end").and_then(serde_json::Value::as_f64)?;
    (end > start + 1.5 && end <= crate::user_data::MAX_TRACK_SECS).then_some((start, end))
  }

  fn open_download(&mut self, mut track: Box<Track>) -> Vec<Effect> {
    self.adopt_chosen_video(&mut track);
    if self.batch_running() {
      return Vec::new();
    }
    self.ui.download.batch = None;
    let duration = track.duration.unwrap_or(0.0);
    let mut range = TrimRange::whole(duration);
    if let Some((start, end)) = self.saved_trim(&track) {
      range.start = start.min(range.duration);
      range.end = end.min(range.duration);
    }
    let download = &mut self.ui.download;
    download.track = Some(track);
    download.tab = DownloadTab::File;
    download.state = DownloadState::Idle;
    download.wave = WaveState::Empty;
    download.trim = Some(range);
    download.preview_end = None;
    if download.quality.is_empty() {
      QUALITIES[0].0.clone_into(&mut download.quality);
    }
    let mut effects = self.open_modal(Modal::Download);
    effects.extend(self.check_downloaded());
    effects
  }

  /// Asks which files of the downloads folder the window would write again: the batch, or else its remote title.
  fn check_downloaded(&mut self) -> Vec<Effect> {
    let download = &mut self.ui.download;
    download.check_token += 1;
    download.already = false;
    let tracks = match &mut download.batch {
      Some(batch) => {
        batch.present = None;
        batch.tracks.as_slice()
      }
      None => match download.track.as_deref() {
        Some(track) if !track.is_local() => std::slice::from_ref(track),
        _ => return Vec::new(),
      },
    };
    let tracks: Vec<Value> = tracks
      .iter()
      .map(|track| {
        json!({
          "title": track.title.as_deref().unwrap_or_default(),
          "artist": track.artist.as_deref().unwrap_or_default(),
        })
      })
      .collect();
    vec![post_json(
      ReplyTag::Downloaded {
        token: download.check_token,
      },
      "/api/downloaded",
      &json!({ "format": self.settings.download_format, "tracks": tracks }),
    )]
  }

  /// Answer of `/api/downloaded`. Anything unexpected: nothing is there.
  pub(crate) fn downloaded_reply(&mut self, token: u64, result: Result<Value, String>) {
    let download = &mut self.ui.download;
    if token != download.check_token {
      return;
    }
    let reply = result.unwrap_or_default();
    let files = reply["files"].as_array().map_or(&[][..], Vec::as_slice);
    match &mut download.batch {
      Some(batch) => {
        batch.present = Some(if files.len() == batch.tracks.len() {
          files.iter().map(Value::is_string).collect()
        } else {
          vec![false; batch.tracks.len()]
        });
      }
      None => download.already = files.first().is_some_and(Value::is_string),
    }
  }

  fn batch_running(&self) -> bool {
    self.ui.download.batch.is_some() && self.ui.download.state == DownloadState::Running
  }

  /// `Downloading i/N` during a batch.
  #[must_use]
  pub fn batch_progress(&self) -> Option<String> {
    let batch = self.ui.download.batch.as_ref()?;
    (self.ui.download.state == DownloadState::Running).then(|| {
      format!(
        "{} {}/{}",
        self.i18n.t("Downloading"),
        batch.current + 1,
        batch.tracks.len()
      )
    })
  }

  /// `openDownloadAllModal`: local tracks excluded, toast if none remain.
  pub(crate) fn open_download_batch(
    &mut self,
    name: String,
    tracks: Vec<Track>,
    empty_toast: &str,
  ) -> Vec<Effect> {
    if self.ui.download.state == DownloadState::Running {
      return Vec::new();
    }
    let tracks: Vec<Track> = tracks
      .into_iter()
      .filter(|track| !track.is_local())
      .map(|mut track| {
        self.adopt_chosen_video(&mut track);
        track
      })
      .collect();
    if tracks.is_empty() {
      return vec![Effect::Toast(
        empty_toast.to_string(),
        crate::widgets::toast::ToastKind::Info,
      )];
    }
    let download = &mut self.ui.download;
    download.batch = Some(DownloadBatch {
      name,
      tracks,
      current: 0,
      done: 0,
      failed: 0,
      cancelling: false,
      present: None,
      again: false,
      skipped: 0,
    });
    download.tab = DownloadTab::File;
    download.state = DownloadState::Idle;
    if download.quality.is_empty() {
      QUALITIES[0].0.clone_into(&mut download.quality);
    }
    let mut effects = self.open_modal(Modal::Download);
    effects.extend(self.check_downloaded());
    effects
  }

  /// Starts the current track of the batch, through `DownloadPlan::Remote`.
  fn run_batch_track(&mut self) -> Vec<Effect> {
    let download = &mut self.ui.download;
    let Some(track) = download
      .batch
      .as_ref()
      .and_then(|batch| batch.tracks.get(batch.current))
      .cloned()
    else {
      return Vec::new();
    };
    download.token += 1;
    download.state = DownloadState::Running;
    vec![Effect::RunDownload(Box::new(DownloadJob {
      token: download.token,
      track: Box::new(track),
      format: self.settings.download_format.clone(),
      quality: download.quality.clone(),
      trim: None,
      plan: DownloadPlan::Remote,
    }))]
  }

  /// A track of the batch finished: next one, or the end with Riff's toast.
  fn batch_finished(&mut self, succeeded: bool) -> Vec<Effect> {
    use crate::widgets::toast::ToastKind;
    let Some(batch) = &mut self.ui.download.batch else {
      return Vec::new();
    };
    if succeeded {
      batch.done += 1;
    } else {
      batch.failed += 1;
    }
    batch.current += 1;
    if !batch.cancelling && batch.current < batch.tracks.len() {
      return self.run_batch_track();
    }
    let (done, failed, total) = (batch.done, batch.failed, batch.tracks.len());
    let skipped = batch.skipped;
    self.ui.download.batch = None;
    self.ui.download.state = DownloadState::Idle;
    let downloaded = self.i18n.t("Downloaded");
    let (mut text, kind) = if failed > 0 || done < total {
      (
        format!(
          "{downloaded} {done}/{total} ({failed} {})",
          self.i18n.t("failed")
        ),
        if failed > 0 {
          ToastKind::Error
        } else {
          ToastKind::Info
        },
      )
    } else {
      let count = self.i18n.count(total, "1 track", "{count} tracks");
      (format!("{downloaded} {count}"), ToastKind::Success)
    };
    if skipped > 0 {
      let here = self
        .i18n
        .count(skipped, "1 already here", "{count} already here");
      text = format!("{text}, {here}");
    }
    let mut effects = if self.ui.modal == Some(Modal::Download) {
      self.dismiss_modal().unwrap_or_default()
    } else {
      Vec::new()
    };
    effects.push(Effect::Toast(text, kind));
    effects
  }

  fn current_effects(&self, track: &Track) -> (Box<AudioSettings>, Option<HqSettings>) {
    let sound = &self.settings.sound;
    (
      Box::new(self.download_sound(track).to_engine()),
      sound.hq_enabled.then(|| sound.hq.to_engine()),
    )
  }

  /// Prepares the work to start.
  #[must_use]
  pub fn download_job(&self) -> Option<DownloadJob> {
    let download = &self.ui.download;
    let track = download.track.clone()?;
    let local = track
      .is_local()
      .then(|| track.path.as_deref().map(PathBuf::from))
      .flatten();
    let plan = if download.with_effects {
      let (settings, hq) = self.current_effects(&track);
      DownloadPlan::Rendered {
        local,
        settings,
        hq,
      }
    } else if let Some(path) = local {
      DownloadPlan::Local(path)
    } else {
      DownloadPlan::Remote
    };
    Some(DownloadJob {
      token: download.token + 1,
      track,
      format: self.settings.download_format.clone(),
      quality: download.quality.clone(),
      trim: download
        .trim
        .filter(|range| !range.is_whole())
        .map(|range| (range.start, range.end)),
      plan,
    })
  }

  fn load_wave(&mut self) -> Vec<Effect> {
    let Some(track) = self.ui.download.track.clone() else {
      return Vec::new();
    };
    if matches!(
      self.ui.download.wave,
      WaveState::Loading | WaveState::Ready(_)
    ) {
      return Vec::new();
    }
    if !(track.is_local() && track.path.is_some())
      && let Some(effects) = self.require_tools(
        &Tool::ALL,
        ToolsWhy::Download,
        Message::Download(DownloadMessage::Tab(DownloadTab::Trim)),
      )
    {
      return effects;
    }
    self.ui.download.wave = WaveState::Loading;
    self.ui.download.wave_token += 1;
    vec![Effect::LoadWave {
      token: self.ui.download.wave_token,
      track,
    }]
  }

  fn save_trim(&mut self) -> Vec<Effect> {
    let (Some(track), Some(range)) = (self.ui.download.track.clone(), self.ui.download.trim) else {
      return Vec::new();
    };
    let id = track.canonical_id(&self.data.platform);
    if range.is_whole() {
      self.data.track_trims.remove(&id);
    } else {
      let saved = serde_json::json!({ "start": tenth(range.start), "end": tenth(range.end), "updatedAt": self.clock.ms() });
      self.data.track_trims.insert(id, saved);
    }
    vec![
      self.data_changed(),
      Effect::Toast(
        "Track trim saved".to_string(),
        crate::widgets::toast::ToastKind::Info,
      ),
    ]
  }

  /// Messages of the window.
  pub fn update_download(&mut self, message: DownloadMessage) -> Vec<Effect> {
    match message {
      DownloadMessage::Open(track) => self.open_download(track),
      DownloadMessage::Tab(_) | DownloadMessage::ToggleEffects(_)
        if self.ui.download.batch.is_some() =>
      {
        Vec::new()
      }
      DownloadMessage::Tab(tab) => {
        self.ui.download.tab = tab;
        if tab == DownloadTab::Trim {
          self.load_wave()
        } else {
          Vec::new()
        }
      }
      DownloadMessage::Format(format) => {
        let changed = self.settings.download_format != format;
        self.settings.download_format = format;
        let mut effects = vec![Effect::SaveSettings(Box::new(self.settings.clone()))];
        if changed && !self.batch_running() {
          effects.extend(self.check_downloaded());
        }
        effects
      }
      DownloadMessage::Again(again) => {
        if !self.batch_running()
          && let Some(batch) = &mut self.ui.download.batch
        {
          batch.again = again;
        }
        Vec::new()
      }
      DownloadMessage::OpenFolder => vec![Effect::OpenDownloadsFolder],
      DownloadMessage::Quality(quality) => {
        self.ui.download.quality = quality;
        Vec::new()
      }
      DownloadMessage::ToggleEffects(enabled) => {
        self.ui.download.with_effects = enabled;
        Vec::new()
      }
      DownloadMessage::Start => {
        let batch = self.ui.download.batch.as_ref();
        if self.ui.download.state == DownloadState::Running
          || batch.is_some_and(|batch| batch.to_download() == 0)
        {
          return Vec::new();
        }
        let tools = if self.ui.download.batch.is_some() {
          Some(DownloadPlan::Remote.tools())
        } else {
          self.download_job().map(|job| job.plan.tools())
        };
        if let Some(effects) = tools.and_then(|tools| {
          self.require_tools(
            tools,
            ToolsWhy::Download,
            Message::Download(DownloadMessage::Start),
          )
        }) {
          return effects;
        }
        if let Some(batch) = &mut self.ui.download.batch {
          batch.skip_present();
          return self.run_batch_track();
        }
        let Some(job) = self.download_job() else {
          return Vec::new();
        };
        self.ui.download.token = job.token;
        self.ui.download.state = DownloadState::Running;
        vec![Effect::RunDownload(Box::new(job))]
      }
      DownloadMessage::Cancel => {
        if self.batch_running() {
          // Riff has no cancel: the current track runs to its end.
          if let Some(batch) = &mut self.ui.download.batch {
            batch.cancelling = true;
          }
          return Vec::new();
        }
        if self.ui.download.state == DownloadState::Running {
          self.ui.download.state = DownloadState::Idle;
          self.ui.download.token += 1;
          return vec![Effect::AbortDownload];
        }
        Vec::new()
      }
      DownloadMessage::NoFolder(job) => {
        if job.token != self.ui.download.token {
          return Vec::new();
        }
        self.ui.download.waiting = Some(job);
        vec![Effect::PickDataFolder(FolderKind::Download)]
      }
      DownloadMessage::Finished(token, result) => {
        if token != self.ui.download.token {
          return Vec::new();
        }
        // A tool may have vanished or stopped starting: the next request must know.
        let refresh = result.is_err().then(tools_status_read);
        if self.ui.download.batch.is_some() {
          let mut effects = self.batch_finished(result.is_ok());
          effects.extend(refresh);
          return effects;
        }
        match result {
          Ok(name) => {
            self.ui.download.state = DownloadState::Done(name);
            vec![Effect::Toast(
              "Download complete".to_string(),
              crate::widgets::toast::ToastKind::Info,
            )]
          }
          Err(error) => {
            self.ui.download.state = DownloadState::Failed(error);
            refresh.into_iter().collect()
          }
        }
      }
      DownloadMessage::WaveReady(token, result) => {
        if token != self.ui.download.wave_token {
          return Vec::new();
        }
        match result {
          Ok(wave) => {
            // The actual duration replaces the metadata one.
            if let Some(range) = &mut self.ui.download.trim {
              let full = range.is_whole();
              range.duration = wave.duration;
              range.end = if full {
                wave.duration
              } else {
                range.end.min(wave.duration)
              };
              range.start = range.start.min((range.end - MIN_TRIM).max(0.0));
            }
            self.ui.download.wave = WaveState::Ready(wave.peaks);
          }
          Err(error) => self.ui.download.wave = WaveState::Failed(error),
        }
        Vec::new()
      }
      DownloadMessage::MoveHandle(handle, seconds) => {
        self.ui.download.trim = self
          .ui
          .download
          .trim
          .map(|range| range.moved(handle, seconds));
        Vec::new()
      }
      DownloadMessage::SaveTrim => self.save_trim(),
      DownloadMessage::ResetTrim => {
        if let Some(range) = &mut self.ui.download.trim {
          *range = TrimRange::whole(range.duration);
        }
        self.save_trim()
      }
      DownloadMessage::Preview => self.preview_trim(),
    }
  }

  /// The folder dialog of the downloads closed: the download that waited runs, or is given up.
  pub(crate) fn download_folder_answered(&mut self, chosen: bool) -> Vec<Effect> {
    let download = &mut self.ui.download;
    let Some(job) = download.waiting.take() else {
      return Vec::new();
    };
    // Cancelled while the dialog was open.
    if job.token != download.token {
      return Vec::new();
    }
    let cancelled = download
      .batch
      .as_ref()
      .is_some_and(|batch| batch.cancelling);
    if chosen && !cancelled {
      return vec![Effect::RunDownload(job)];
    }
    download.state = DownloadState::Idle;
    let batch = download.batch.take().is_some();
    let mut effects = if batch && self.ui.modal == Some(Modal::Download) {
      self.dismiss_modal().unwrap_or_default()
    } else {
      Vec::new()
    };
    if !chosen {
      effects.push(Effect::Toast(
        "No download folder chosen: nothing was downloaded".to_string(),
        crate::widgets::toast::ToastKind::Error,
      ));
    }
    effects
  }

  /// Artist and title of every track the profile names: how the file of an earlier download is recognized.
  pub(crate) fn profile_track_names(&self) -> Vec<(String, String)> {
    let data = &self.data;
    data
      .favorites
      .iter()
      .chain(data.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&data.history)
      .map(|track| {
        (
          track.artist.clone().unwrap_or_default(),
          track.title.clone().unwrap_or_default(),
        )
      })
      .collect()
  }

  fn preview_trim(&mut self) -> Vec<Effect> {
    if let Some(blocked) = self.jam_unavailable() {
      return blocked;
    }
    let (Some(track), Some(range)) = (self.ui.download.track.clone(), self.ui.download.trim) else {
      return Vec::new();
    };
    self.ui.download.preview_end = Some(range.end);
    let start = Duration::from_secs_f64(range.start);
    let platform = self.data.platform.clone();
    if self
      .player
      .current
      .as_ref()
      .is_some_and(|current| current.is_same(&track, &platform))
    {
      return vec![Effect::AudioSeek(start), Effect::AudioPlay];
    }
    self.player.play_single(*track, &platform);
    self.start_current_at(start)
  }

  /// Stops the excerpt preview at its end. True if playback must stop.
  pub(crate) fn preview_reached(&mut self, position: f64) -> bool {
    match self.ui.download.preview_end {
      Some(end) if position >= end => {
        self.ui.download.preview_end = None;
        true
      }
      _ => false,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::Message;
  use crate::i18n::I18n;
  use crate::manage::ManageMessage;
  use crate::settings::NativeSettings;
  use crate::ui::{ListCommand, ListRef, ReplyTag, UiMessage};
  use crate::window::PersistedWindowState;

  /// With its tools installed: nothing to ask before a download.
  fn app() -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    app.ui.manage.tools.status = crate::manage::ToolsStatus {
      read: true,
      ytdlp: true,
      ffmpeg: true,
      ..Default::default()
    };
    app
  }

  fn track() -> Box<Track> {
    Box::new(Track {
      id: Some("abc".to_string()),
      title: Some("T".to_string()),
      artist: Some("A".to_string()),
      duration: Some(100.0),
      url: Some("https://www.youtube.com/watch?v=abc".to_string()),
      ..Track::default()
    })
  }

  fn send(app: &mut App, message: DownloadMessage) -> Vec<Effect> {
    app.update(Message::Download(message))
  }

  fn job_of(effects: &[Effect]) -> &DownloadJob {
    effects
      .iter()
      .find_map(|effect| match effect {
        Effect::RunDownload(job) => Some(&**job),
        _ => None,
      })
      .expect("download started")
  }

  #[test]
  fn every_download_format_can_be_played() {
    for (format, _) in FORMATS {
      assert!(
        riff_core::services::playback::PLAYABLE.contains(&format),
        "{format}"
      );
    }
  }

  #[test]
  fn a_handle_never_leaves_the_track() {
    let range = TrimRange::whole(100.0);
    assert_eq!(range.moved(Handle::Start, -5.0).start, 0.0);
    assert_eq!(range.moved(Handle::End, 500.0).end, 100.0);
  }

  #[test]
  fn the_handles_keep_one_second_between_them() {
    let range = TrimRange {
      start: 10.0,
      end: 20.0,
      duration: 100.0,
    };
    assert_eq!(range.moved(Handle::Start, 19.9).start, 19.0);
    assert_eq!(range.moved(Handle::End, 10.2).end, 11.0);
  }

  #[test]
  fn a_position_is_rounded_to_a_tenth() {
    assert_eq!(
      TrimRange::whole(100.0).moved(Handle::Start, 12.34).start,
      12.3
    );
  }

  #[test]
  fn an_invalid_position_changes_nothing() {
    let range = TrimRange::whole(100.0);
    assert_eq!(range.moved(Handle::Start, f64::NAN), range);
  }

  #[test]
  fn an_unknown_duration_uses_three_minutes() {
    assert_eq!(TrimRange::whole(0.0).duration, 180.0);
    assert_eq!(TrimRange::whole(f64::NAN).duration, 180.0);
  }

  #[test]
  fn the_rendered_length_is_ceil_of_length_over_speed() {
    let frames = |speed: f32, speed_pitch: f32| {
      let settings = AudioSettings {
        speed,
        speed_pitch,
        ..AudioSettings::default()
      };
      riff_audio::offline::render(&vec![0.25; 2000], 2, 8000, &settings, None).len() / 2
    };
    assert_eq!(frames(1.0, 1.0), 1000);
    assert_eq!(frames(2.0, 1.0), 500);
    assert_eq!(frames(1.0, 2.0), 500);
    assert_eq!(frames(0.5, 1.0), 2000);
    assert_eq!(frames(1.5, 1.0), 667);
  }

  #[test]
  fn opening_keeps_the_format_and_takes_the_duration() {
    let mut app = app();
    app.settings.download_format = "flac".to_string();
    send(&mut app, DownloadMessage::Open(track()));
    assert_eq!(app.ui.modal, Some(Modal::Download));
    assert_eq!(app.ui.download.trim, Some(TrimRange::whole(100.0)));
    assert_eq!(app.ui.download.quality, "0");
    assert_eq!(app.download_job().unwrap().format, "flac");
  }

  #[test]
  fn choosing_a_format_is_remembered() {
    let mut app = app();
    let effects = send(&mut app, DownloadMessage::Format("opus".to_string()));
    assert_eq!(app.settings.download_format, "opus");
    assert!(matches!(effects[0], Effect::SaveSettings(_)));
  }

  #[test]
  fn a_remote_download_sends_the_fields_of_riff() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::Quality("4".to_string()));
    let effects = send(&mut app, DownloadMessage::Start);
    let job = job_of(&effects);
    assert_eq!(job.plan, DownloadPlan::Remote);
    let query = download_query(job, false);
    let value = |key: &str| {
      query
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("id"), Some("abc"));
    assert_eq!(value("format"), Some("mp3"));
    assert_eq!(value("quality"), Some("4"));
    assert_eq!(value("start"), None);
    assert_eq!(value("raw"), None);
    assert_eq!(app.ui.download.state, DownloadState::Running);
  }

  #[test]
  fn the_chosen_version_is_the_one_downloaded() {
    let mut app = app();
    let mut chosen = track();
    chosen.set_chosen_video(Some("ccccccccccc"));
    send(&mut app, DownloadMessage::Open(chosen));
    let effects = send(&mut app, DownloadMessage::Start);
    let query = download_query(job_of(&effects), false);
    for (key, want) in [
      ("id", "ccccccccccc"),
      ("url", "https://www.youtube.com/watch?v=ccccccccccc"),
      ("title", "T"),
      ("duration", "100"),
    ] {
      let found = query.iter().find(|(name, _)| name == key);
      assert_eq!(found.map(|(_, value)| value.as_str()), Some(want), "{key}");
    }
  }

  #[test]
  fn a_trimmed_download_sends_its_bounds() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::MoveHandle(Handle::Start, 10.0));
    send(&mut app, DownloadMessage::MoveHandle(Handle::End, 30.5));
    let effects = send(&mut app, DownloadMessage::Start);
    let job = job_of(&effects);
    assert_eq!(job.trim, Some((10.0, 30.5)));
    let query = download_query(job, false);
    assert!(query.contains(&("start".to_string(), "10".to_string())));
    assert!(query.contains(&("end".to_string(), "30.5".to_string())));
    assert!(download_query(job, true).contains(&("raw".to_string(), "1".to_string())));
    assert!(
      !download_query(job, true)
        .iter()
        .any(|(key, _)| key == "start")
    );
  }

  #[test]
  fn a_local_file_needs_no_network() {
    let mut app = app();
    let local = Track {
      platform: Some("local".to_string()),
      path: Some("D:/a.mp3".to_string()),
      ..*track()
    };
    assert!(local.is_local());
    send(&mut app, DownloadMessage::Open(Box::new(local)));
    assert_eq!(
      app.download_job().unwrap().plan,
      DownloadPlan::Local(PathBuf::from("D:/a.mp3"))
    );
  }

  #[test]
  fn effects_use_the_current_sound() {
    let mut app = app();
    app.ui.audio.live.speed = 1.5;
    app.settings.sound.hq_enabled = true;
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::ToggleEffects(true));
    let job = app.download_job().unwrap();
    let DownloadPlan::Rendered {
      local,
      settings,
      hq,
    } = job.plan
    else {
      panic!("rendu attendu")
    };
    assert_eq!(local, None);
    assert!((settings.speed - 1.5).abs() < 1e-6);
    assert!(hq.is_some());
  }

  #[test]
  fn a_second_start_does_nothing_while_running() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::Start);
    assert!(send(&mut app, DownloadMessage::Start).is_empty());
  }

  #[test]
  fn cancelling_aborts_and_ignores_the_late_answer() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    let token = job_of(&send(&mut app, DownloadMessage::Start)).token;
    assert_eq!(
      send(&mut app, DownloadMessage::Cancel),
      [Effect::AbortDownload]
    );
    assert_eq!(app.ui.download.state, DownloadState::Idle);
    send(
      &mut app,
      DownloadMessage::Finished(token, Ok("a.mp3".to_string())),
    );
    assert_eq!(app.ui.download.state, DownloadState::Idle);
  }

  #[test]
  fn the_end_and_the_failure_are_shown() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    let token = job_of(&send(&mut app, DownloadMessage::Start)).token;
    send(
      &mut app,
      DownloadMessage::Finished(token, Err("network".to_string())),
    );
    assert_eq!(
      app.ui.download.state,
      DownloadState::Failed("network".to_string())
    );
    let token = job_of(&send(&mut app, DownloadMessage::Start)).token;
    send(
      &mut app,
      DownloadMessage::Finished(token, Ok("a.mp3".to_string())),
    );
    assert_eq!(
      app.ui.download.state,
      DownloadState::Done("a.mp3".to_string())
    );
  }

  fn folder_answer(app: &mut App, path: &str) -> Vec<Effect> {
    let chosen = Ok(path.to_string());
    let message = ManageMessage::FolderChanged(FolderKind::Download, chosen);
    app.update(Message::Manage(message))
  }

  /// Starts the download of the window and finds no folder to write it in.
  fn without_folder(app: &mut App) -> DownloadJob {
    let job = job_of(&send(app, DownloadMessage::Start)).clone();
    let effects = send(app, DownloadMessage::NoFolder(Box::new(job.clone())));
    assert_eq!(effects, vec![Effect::PickDataFolder(FolderKind::Download)]);
    job
  }

  #[test]
  fn without_a_folder_the_download_asks_for_one_then_runs() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    let job = without_folder(&mut app);
    assert!(send(&mut app, DownloadMessage::Start).is_empty(), "waits");
    let effects = folder_answer(&mut app, "somewhere");
    assert_eq!(effects, vec![Effect::RunDownload(Box::new(job))]);
    assert!(folder_answer(&mut app, "elsewhere").is_empty(), "once");
  }

  #[test]
  fn a_closed_folder_dialog_downloads_nothing_and_says_so() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    without_folder(&mut app);
    let effects = folder_answer(&mut app, "");
    assert!(
      matches!(effects.as_slice(), [Effect::Toast(text, _)] if text.starts_with("No download folder")),
      "{effects:?}"
    );
    assert_eq!(app.ui.download.state, DownloadState::Idle);
    assert!(folder_answer(&mut app, "").is_empty(), "no loop");
  }

  #[test]
  fn a_download_cancelled_during_the_folder_dialog_does_not_start() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    without_folder(&mut app);
    send(&mut app, DownloadMessage::Cancel);
    assert!(folder_answer(&mut app, "somewhere").is_empty());
  }

  #[test]
  fn a_batch_without_a_folder_stops_when_none_is_chosen() {
    let mut app = app();
    app.open_download_batch("Mix".to_string(), vec![*track(), *track()], "Nothing");
    app.ui.download.batch.as_mut().unwrap().present = Some(vec![false; 2]);
    without_folder(&mut app);
    let effects = folder_answer(&mut app, "");
    assert!(app.ui.download.batch.is_none());
    assert_eq!(app.ui.modal, None);
    assert!(
      !effects
        .iter()
        .any(|effect| matches!(effect, Effect::RunDownload(_))),
      "{effects:?}"
    );
  }

  #[test]
  fn the_wave_is_computed_once_when_the_tab_opens() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    let effects = send(&mut app, DownloadMessage::Tab(DownloadTab::Trim));
    assert!(matches!(effects[0], Effect::LoadWave { .. }));
    assert_eq!(app.ui.download.wave, WaveState::Loading);
    assert!(send(&mut app, DownloadMessage::Tab(DownloadTab::Trim)).is_empty());
  }

  #[test]
  fn the_real_duration_replaces_the_metadata() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::Tab(DownloadTab::Trim));
    let token = app.ui.download.wave_token;
    send(
      &mut app,
      DownloadMessage::WaveReady(
        token,
        Ok(WaveData {
          peaks: vec![0.5],
          duration: 90.0,
        }),
      ),
    );
    let range = app.ui.download.trim.unwrap();
    assert_eq!((range.start, range.end, range.duration), (0.0, 90.0, 90.0));
    assert_eq!(app.ui.download.wave, WaveState::Ready(vec![0.5]));
  }

  #[test]
  fn a_late_wave_is_ignored() {
    let mut app = app();
    send(&mut app, DownloadMessage::Open(track()));
    send(&mut app, DownloadMessage::Tab(DownloadTab::Trim));
    send(
      &mut app,
      DownloadMessage::WaveReady(
        99,
        Ok(WaveData {
          peaks: vec![0.5],
          duration: 90.0,
        }),
      ),
    );
    assert_eq!(app.ui.download.wave, WaveState::Loading);
  }

  #[test]
  fn a_saved_trim_is_read_back_and_a_full_one_is_removed() {
    let mut app = app();
    let track = track();
    send(&mut app, DownloadMessage::Open(track.clone()));
    send(&mut app, DownloadMessage::MoveHandle(Handle::Start, 10.0));
    send(&mut app, DownloadMessage::MoveHandle(Handle::End, 20.0));
    send(&mut app, DownloadMessage::SaveTrim);
    assert_eq!(app.saved_trim(&track), Some((10.0, 20.0)));
    send(&mut app, DownloadMessage::ResetTrim);
    assert_eq!(app.saved_trim(&track), None);
  }

  #[test]
  fn opening_again_takes_the_saved_trim() {
    let mut app = app();
    let track = track();
    app.data.track_trims.insert(
      track.canonical_id(&app.data.platform),
      serde_json::json!({ "start": 5.0, "end": 50.0 }),
    );
    send(&mut app, DownloadMessage::Open(track));
    let range = app.ui.download.trim.unwrap();
    assert_eq!((range.start, range.end), (5.0, 50.0));
  }

  #[test]
  fn a_trim_with_an_absurd_start_is_ignored() {
    let mut app = app();
    let track = track();
    app.data.track_trims.insert(
      track.canonical_id(&app.data.platform),
      serde_json::json!({ "start": 1e299, "end": 1e300 }),
    );
    assert_eq!(app.saved_trim(&track), None);
  }

  #[test]
  fn a_trim_of_less_than_a_second_and_a_half_is_ignored_like_riff() {
    let mut app = app();
    let track = track();
    app.data.track_trims.insert(
      track.canonical_id(&app.data.platform),
      serde_json::json!({ "start": 5.0, "end": 6.0 }),
    );
    assert_eq!(app.saved_trim(&track), None);
  }

  #[test]
  fn the_preview_of_the_current_track_seeks_and_stops_at_the_end() {
    let mut app = app();
    let track = track();
    app.player.current = Some(*track.clone());
    send(&mut app, DownloadMessage::Open(track));
    send(&mut app, DownloadMessage::MoveHandle(Handle::Start, 10.0));
    send(&mut app, DownloadMessage::MoveHandle(Handle::End, 20.0));
    let effects = send(&mut app, DownloadMessage::Preview);
    assert_eq!(
      effects,
      [
        Effect::AudioSeek(Duration::from_secs(10)),
        Effect::AudioPlay
      ]
    );
    assert!(!app.preview_reached(15.0));
    assert!(app.preview_reached(20.0));
    assert!(!app.preview_reached(21.0), "only once");
  }

  fn named(id: &str, platform: Option<&str>) -> Track {
    Track {
      id: Some(id.to_string()),
      title: Some(id.to_string()),
      platform: platform.map(str::to_string),
      path: platform.map(|_| format!("D:/{id}.mp3")),
      url: Some(format!("https://www.youtube.com/watch?v={id}")),
      ..Track::default()
    }
  }

  fn download_all(app: &mut App, list: ListRef) -> Vec<Effect> {
    app.update(Message::Ui(UiMessage::List(
      Box::new(list),
      ListCommand::DownloadAll,
    )))
  }

  /// Playlist opened in detail, then `Download all`.
  fn open_all(app: &mut App, tracks: Vec<Track>) -> Vec<Effect> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = app.data.create_playlist("P", tracks, 1, unique).unwrap();
    app.ui.playlist_id = Some(id.clone());
    let effects = download_all(app, ListRef::Playlist(id));
    // Nothing of the batch is in the downloads folder.
    if app.ui.download.state != DownloadState::Running
      && let Some(count) = app.ui.download.batch.as_ref().map(|b| b.tracks.len())
    {
      answer(app, Ok(&vec![false; count]));
    }
    effects
  }

  /// Reply of the core to the last check of the downloads folder.
  fn answer(app: &mut App, present: Result<&[bool], &str>) {
    let token = app.ui.download.check_token;
    reply(app, token, present);
  }

  fn reply(app: &mut App, token: u64, present: Result<&[bool], &str>) {
    let result = present
      .map(|present| {
        let files: Vec<Option<&str>> = present.iter().map(|here| here.then_some("x.mp3")).collect();
        serde_json::json!({ "files": files })
      })
      .map_err(str::to_string);
    app.update(Message::Ui(UiMessage::Reply(
      ReplyTag::Downloaded { token },
      result,
    )));
  }

  /// Token and body of the check among `effects`.
  fn check_of(effects: &[Effect]) -> Option<(u64, serde_json::Value)> {
    effects.iter().find_map(|effect| match effect {
      Effect::CoreJson {
        tag: ReplyTag::Downloaded { token },
        path: "/api/downloaded",
        body: Some(body),
        ..
      } => Some((*token, serde_json::from_str(body).unwrap())),
      _ => None,
    })
  }

  /// Batch of `a`, `b` and `c`, not answered yet.
  fn open_abc(app: &mut App) -> Vec<Effect> {
    app.open_download_batch("P".to_string(), remote(&["a", "b", "c"]), "none")
  }

  /// Starts the batch and finishes every title: the ids downloaded and the final message.
  fn run_all(app: &mut App) -> (Vec<String>, String) {
    let mut seen = Vec::new();
    let mut effects = send(app, DownloadMessage::Start);
    while let Some(job) = runs(&effects).first() {
      seen.push(job.track.id.clone().unwrap());
      effects = finish(app, Ok("x.mp3".to_string()));
    }
    let toast = toast_of(&effects).map_or_else(String::new, |(text, _)| text.to_string());
    (seen, toast)
  }

  #[test]
  fn a_batch_asks_which_titles_are_there() {
    let mut app = app();
    app.settings.download_format = "flac".to_string();
    let (token, body) = check_of(&open_abc(&mut app)).expect("check");
    assert_eq!(token, app.ui.download.check_token);
    assert_eq!(body["format"], "flac");
    assert_eq!(body["tracks"].as_array().map(Vec::len), Some(3));
    assert_eq!(
      body["tracks"][0],
      serde_json::json!({ "title": "a", "artist": "" })
    );
    assert!(
      send(&mut app, DownloadMessage::Start).is_empty(),
      "no answer yet"
    );
  }

  #[test]
  fn only_the_missing_titles_are_downloaded_and_counted() {
    let mut app = app();
    open_abc(&mut app);
    answer(&mut app, Ok(&[false, true, false]));
    let batch = app.ui.download.batch.as_ref().unwrap();
    assert_eq!((batch.already(), batch.to_download()), (1, 2));
    send(&mut app, DownloadMessage::Start);
    assert_eq!(app.batch_progress().as_deref(), Some("Downloading 1/2"));
    let batch = app.ui.download.batch.as_ref().unwrap();
    assert_eq!(
      (batch.total(), batch.already(), batch.to_download()),
      (3, 1, 2)
    );
    finish(&mut app, Ok("a.mp3".to_string()));
    let effects = finish(&mut app, Ok("c.mp3".to_string()));
    assert_eq!(
      toast_of(&effects).map(|(text, _)| text),
      Some("Downloaded 2 tracks, 1 already here")
    );
  }

  #[test]
  fn the_titles_already_there_are_downloaded_again_on_request() {
    let mut app = app();
    open_abc(&mut app);
    answer(&mut app, Ok(&[false, true, false]));
    send(&mut app, DownloadMessage::Again(true));
    assert_eq!(app.ui.download.batch.as_ref().unwrap().to_download(), 3);
    let (seen, toast) = run_all(&mut app);
    assert_eq!(seen, ["a", "b", "c"]);
    assert_eq!(toast, "Downloaded 3 tracks");
  }

  #[test]
  fn nothing_starts_when_every_title_is_there() {
    let mut app = app();
    app.ui.manage.tools.status.ytdlp = false;
    open_abc(&mut app);
    answer(&mut app, Ok(&[true, true, true]));
    assert!(send(&mut app, DownloadMessage::Start).is_empty());
    assert!(app.ui.manage.tools.ask.is_none(), "no tool is needed");
    assert_eq!(app.ui.download.state, DownloadState::Idle);
  }

  #[test]
  fn the_titles_are_left_out_once_after_the_tools_are_installed() {
    let mut app = app();
    app.ui.manage.tools.status.ytdlp = false;
    open_abc(&mut app);
    answer(&mut app, Ok(&[true, false, false]));
    assert!(runs(&send(&mut app, DownloadMessage::Start)).is_empty());
    app.ui.manage.tools.status.ytdlp = true;
    let (seen, toast) = run_all(&mut app);
    assert_eq!(seen, ["b", "c"]);
    assert_eq!(toast, "Downloaded 2 tracks, 1 already here");
  }

  #[test]
  fn another_format_checks_again_and_drops_the_old_answer() {
    let mut app = app();
    let (old, _) = check_of(&open_abc(&mut app)).unwrap();
    answer(&mut app, Ok(&[true, true, true]));
    assert!(check_of(&send(&mut app, DownloadMessage::Format("mp3".to_string()))).is_none());
    let effects = send(&mut app, DownloadMessage::Format("flac".to_string()));
    let (token, body) = check_of(&effects).expect("new check");
    assert_ne!(token, old);
    assert_eq!(body["format"], "flac");
    assert_eq!(app.ui.download.batch.as_ref().unwrap().present, None);
    reply(&mut app, old, Ok(&[true, true, true]));
    assert_eq!(app.ui.download.batch.as_ref().unwrap().present, None);
    reply(&mut app, token, Ok(&[false, false, true]));
    assert_eq!(app.ui.download.batch.as_ref().unwrap().to_download(), 2);
  }

  #[test]
  fn an_unusable_answer_downloads_everything() {
    let answers: [Result<&[bool], &str>; 3] = [Err("HTTP 500"), Ok(&[]), Ok(&[true])];
    for present in answers {
      let mut app = app();
      open_abc(&mut app);
      answer(&mut app, present);
      let (seen, toast) = run_all(&mut app);
      assert_eq!(seen, ["a", "b", "c"]);
      assert_eq!(toast, "Downloaded 3 tracks");
    }
  }

  #[test]
  fn a_cancelled_batch_still_counts_the_titles_left_out() {
    let mut app = app();
    open_abc(&mut app);
    answer(&mut app, Ok(&[true, false, false]));
    send(&mut app, DownloadMessage::Start);
    send(&mut app, DownloadMessage::Cancel);
    let effects = finish(&mut app, Ok("b.mp3".to_string()));
    assert_eq!(
      toast_of(&effects).map(|(text, _)| text),
      Some("Downloaded 1/2 (0 failed), 1 already here")
    );
  }

  #[test]
  fn a_running_batch_is_not_checked_again() {
    let mut app = app();
    open_abc(&mut app);
    answer(&mut app, Ok(&[true, false, false]));
    send(&mut app, DownloadMessage::Start);
    let effects = send(&mut app, DownloadMessage::Format("flac".to_string()));
    assert!(check_of(&effects).is_none());
    send(&mut app, DownloadMessage::Again(true));
    assert!(!app.ui.download.batch.as_ref().unwrap().again);
  }

  #[test]
  fn a_single_title_already_there_is_said_and_checked_for_each_format() {
    let mut app = app();
    let (token, body) = check_of(&send(&mut app, DownloadMessage::Open(track()))).unwrap();
    assert_eq!(
      body["tracks"],
      serde_json::json!([{ "title": "T", "artist": "A" }])
    );
    reply(&mut app, token, Ok(&[true]));
    assert!(app.ui.download.already);
    assert!(!runs(&send(&mut app, DownloadMessage::Start)).is_empty());
    let effects = send(&mut app, DownloadMessage::Format("flac".to_string()));
    assert!(check_of(&effects).is_some());
    assert!(!app.ui.download.already);
    reply(&mut app, token, Ok(&[true]));
    assert!(!app.ui.download.already, "answer of another format");
  }

  #[test]
  fn a_local_title_is_not_checked_and_drops_the_pending_answer() {
    let mut app = app();
    let (token, _) = check_of(&send(&mut app, DownloadMessage::Open(track()))).unwrap();
    let local = Track {
      platform: Some("local".to_string()),
      path: Some("D:/a.mp3".to_string()),
      ..*track()
    };
    let effects = send(&mut app, DownloadMessage::Open(Box::new(local)));
    assert!(check_of(&effects).is_none());
    reply(&mut app, token, Ok(&[true]));
    assert!(!app.ui.download.already);
  }

  #[test]
  fn the_downloads_folder_can_be_opened() {
    let mut app = app();
    assert_eq!(
      send(&mut app, DownloadMessage::OpenFolder),
      [Effect::OpenDownloadsFolder]
    );
  }

  fn remote(ids: &[&str]) -> Vec<Track> {
    ids.iter().map(|id| named(id, None)).collect()
  }

  fn runs(effects: &[Effect]) -> Vec<&DownloadJob> {
    effects
      .iter()
      .filter_map(|effect| match effect {
        Effect::RunDownload(job) => Some(&**job),
        _ => None,
      })
      .collect()
  }

  fn toast_of(effects: &[Effect]) -> Option<(&str, crate::widgets::toast::ToastKind)> {
    effects.iter().find_map(|effect| match effect {
      Effect::Toast(text, kind) => Some((text.as_str(), *kind)),
      _ => None,
    })
  }

  /// Finishes the current track and returns the effects that follow.
  fn finish(app: &mut App, result: Result<String, String>) -> Vec<Effect> {
    let token = app.ui.download.token;
    send(app, DownloadMessage::Finished(token, result))
  }

  #[test]
  fn the_local_titles_are_left_out_of_the_batch() {
    let mut app = app();
    let mut tracks = remote(&["a", "b"]);
    tracks.insert(1, named("c", Some("local")));
    open_all(&mut app, tracks);
    let batch = app.ui.download.batch.as_ref().unwrap();
    let ids: Vec<_> = batch.tracks.iter().map(|t| t.id.as_deref()).collect();
    assert_eq!(ids, [Some("a"), Some("b")]);
    assert_eq!(app.ui.modal, Some(Modal::Download));
  }

  #[test]
  fn download_all_of_the_favorites_skips_local_titles() {
    let mut app = app();
    let mut tracks = remote(&["a", "b"]);
    tracks.insert(1, named("c", Some("local")));
    app.data.favorites = tracks;
    download_all(&mut app, ListRef::Liked);
    let batch = app.ui.download.batch.as_ref().unwrap();
    let ids: Vec<_> = batch.tracks.iter().map(|t| t.id.as_deref()).collect();
    assert_eq!(ids, [Some("a"), Some("b")]);
    assert_eq!(batch.name, "Liked songs");
    assert_eq!(app.ui.modal, Some(Modal::Download));
  }

  #[test]
  fn download_all_of_local_only_favorites_shows_a_toast() {
    let mut app = app();
    app.data.favorites = vec![named("c", Some("local"))];
    let effects = download_all(&mut app, ListRef::Liked);
    assert_eq!(
      toast_of(&effects).map(|(text, _)| text),
      Some("No remote tracks to download in liked songs")
    );
    assert!(app.ui.download.batch.is_none());
  }

  #[test]
  fn a_playlist_without_a_remote_title_only_shows_the_toast_of_riff() {
    let mut app = app();
    let effects = open_all(&mut app, vec![named("c", Some("local"))]);
    assert_eq!(
      effects,
      [Effect::Toast(
        "No remote tracks to download in this playlist".to_string(),
        crate::widgets::toast::ToastKind::Info
      )]
    );
    assert_eq!(app.ui.modal, None);
    assert!(app.ui.download.batch.is_none());
  }

  #[test]
  fn the_batch_downloads_one_title_at_a_time_in_order() {
    let mut app = app();
    open_all(&mut app, remote(&["a", "b", "c"]));
    assert_eq!(app.ui.download.state, DownloadState::Idle);
    let mut seen = Vec::new();
    let mut effects = send(&mut app, DownloadMessage::Start);
    loop {
      let jobs = runs(&effects);
      assert_eq!(jobs.len(), 1, "never two downloads at the same time");
      assert_eq!(app.ui.download.state, DownloadState::Running);
      seen.push(jobs[0].track.id.clone().unwrap());
      assert!(send(&mut app, DownloadMessage::Start).is_empty());
      effects = finish(&mut app, Ok("x.mp3".to_string()));
      if runs(&effects).is_empty() {
        break;
      }
    }
    assert_eq!(seen, ["a", "b", "c"]);
    assert_eq!(app.ui.download.state, DownloadState::Idle);
  }

  #[test]
  fn a_failure_does_not_stop_the_batch() {
    let mut app = app();
    open_all(&mut app, remote(&["a", "b", "c"]));
    send(&mut app, DownloadMessage::Start);
    let effects = finish(&mut app, Err("network".to_string()));
    assert_eq!(runs(&effects)[0].track.id.as_deref(), Some("b"));
    let effects = finish(&mut app, Ok("b.mp3".to_string()));
    assert_eq!(runs(&effects)[0].track.id.as_deref(), Some("c"));
  }

  #[test]
  fn cancel_stops_after_the_current_title_without_aborting_it() {
    let mut app = app();
    open_all(&mut app, remote(&["a", "b", "c"]));
    send(&mut app, DownloadMessage::Start);
    assert!(send(&mut app, DownloadMessage::Cancel).is_empty());
    assert_eq!(app.ui.download.state, DownloadState::Running);
    let effects = finish(&mut app, Ok("a.mp3".to_string()));
    assert!(runs(&effects).is_empty());
    assert_eq!(
      toast_of(&effects),
      Some((
        "Downloaded 1/3 (0 failed)",
        crate::widgets::toast::ToastKind::Info
      ))
    );
    assert!(app.ui.download.batch.is_none());
    assert_eq!(app.ui.modal, None);
  }

  #[test]
  fn the_final_message_counts_the_titles_and_the_failures() {
    use crate::widgets::toast::ToastKind;
    let mut app = app();
    open_all(&mut app, remote(&["a", "b", "c"]));
    send(&mut app, DownloadMessage::Start);
    finish(&mut app, Ok("a.mp3".to_string()));
    finish(&mut app, Err("network".to_string()));
    let effects = finish(&mut app, Ok("c.mp3".to_string()));
    assert_eq!(
      toast_of(&effects),
      Some(("Downloaded 2/3 (1 failed)", ToastKind::Error))
    );
    assert_eq!(app.ui.modal, None);
    open_all(&mut app, remote(&["a", "b"]));
    send(&mut app, DownloadMessage::Start);
    finish(&mut app, Ok("a.mp3".to_string()));
    let effects = finish(&mut app, Ok("b.mp3".to_string()));
    assert_eq!(
      toast_of(&effects),
      Some(("Downloaded 2 tracks", ToastKind::Success))
    );
  }

  #[test]
  fn the_batch_mode_has_no_trim_and_no_effects() {
    let mut app = app();
    let first = named("a", None);
    app.data.track_trims.insert(
      first.canonical_id(&app.data.platform),
      serde_json::json!({ "start": 5.0, "end": 50.0 }),
    );
    app.settings.download_format = "opus".to_string();
    app.ui.download.with_effects = true;
    open_all(&mut app, vec![first, named("b", None)]);
    send(&mut app, DownloadMessage::Quality("4".to_string()));
    assert!(send(&mut app, DownloadMessage::Tab(DownloadTab::Trim)).is_empty());
    assert_eq!(app.ui.download.tab, DownloadTab::File);
    let effects = send(&mut app, DownloadMessage::Start);
    let job = runs(&effects)[0];
    assert_eq!(job.plan, DownloadPlan::Remote);
    assert_eq!(job.trim, None);
    assert_eq!((job.format.as_str(), job.quality.as_str()), ("opus", "4"));
  }

  #[test]
  fn the_progress_shows_the_rank_of_the_running_title() {
    let mut app = app();
    assert_eq!(app.batch_progress(), None);
    open_all(&mut app, remote(&["a", "b"]));
    send(&mut app, DownloadMessage::Start);
    assert_eq!(app.batch_progress().as_deref(), Some("Downloading 1/2"));
    finish(&mut app, Ok("a.mp3".to_string()));
    assert_eq!(app.batch_progress().as_deref(), Some("Downloading 2/2"));
  }

  #[test]
  fn a_single_download_cannot_start_over_a_running_batch() {
    let mut app = app();
    open_all(&mut app, remote(&["a", "b"]));
    send(&mut app, DownloadMessage::Start);
    assert!(send(&mut app, DownloadMessage::Open(track())).is_empty());
    assert!(app.ui.download.batch.is_some());
    assert!(open_all(&mut app, remote(&["z"])).is_empty());
  }

  #[test]
  fn opening_a_single_download_forgets_an_unstarted_batch() {
    let mut app = app();
    open_all(&mut app, remote(&["a"]));
    send(&mut app, DownloadMessage::Open(track()));
    assert!(app.ui.download.batch.is_none());
  }
}
