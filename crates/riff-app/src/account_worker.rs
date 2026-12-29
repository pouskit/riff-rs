//! Queue of the YouTube Music account requests: opens the hidden page on demand, sends one request at a time, closes
//! the page when nothing is left. Knows nothing about WebView2 (`system/ytm_page` implements [`Opener`]).
//!
//! Rules that protect the account: one write per click, absolute verbs only (never a toggle), a gap before every
//! request, nothing sent again after a failure, and no page opened at rest but the one of the day (`ytm_daily`).

use riff_core::services::ytm_account::{
  LikedList, LikedReader, RatedTrack, parse_history, parse_song_mixes,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

/// The page stays open this long after the last request, for the clicks that follow.
const LINGER: Duration = Duration::from_secs(15);
/// Longest life of a page, whatever is asked.
const MAX_OPEN: Duration = Duration::from_secs(5 * 60);
/// Least time between two requests; up to twice as long.
const GAP: Duration = Duration::from_secs(1);
/// Nothing is asked for this long after a refusal.
const REFUSED_PAUSE: Duration = Duration::from_secs(60 * 60);
const MAX_QUEUE: usize = 50;

/// Why the account did not answer. Never carries a URL, a video id or an account name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PageError {
  #[error("Microsoft Edge WebView2 Runtime is missing")]
  RuntimeMissing,
  #[error("Microsoft Edge WebView2 Runtime is too old")]
  RuntimeTooOld,
  #[error("WebView2 setting on this PC: {0}")]
  Environment(&'static str),
  #[error("the account belongs to the main Riff window")]
  SecondaryInstance,
  /// Win32 error code.
  #[error("window error {0:#010x}")]
  Window(u32),
  /// WebView2 failure: context and HRESULT.
  #[error("WebView2 error: {0}")]
  WebView(String),
  #[error("signed out")]
  SignedOut,
  /// YouTube asks the user something (cookie consent) before anything else.
  #[error("YouTube is waiting for an answer of the user")]
  Consent,
  #[error("Google refused the sign-in")]
  SignInRefused,
  #[error("YouTube refused the request")]
  Refused,
  #[error("HTTP status {0}")]
  Http(u16),
  /// The page no longer has what Riff relies on.
  #[error("YouTube Music changed")]
  Changed,
  #[error("no answer in time")]
  TimedOut,
  /// Stopped by Riff or by the user.
  #[error("closed")]
  Closed,
  #[error("too many requests waiting")]
  Busy,
  /// Another click on the same song replaced this one before it was sent.
  #[error("replaced by a later click")]
  Superseded,
}

/// Rating written on YouTube. Absolute: sending it twice changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
  Like,
  Dislike,
  Clear,
}

/// The only requests the page can make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
  Home,
  History,
  Liked,
  LikedNext(String),
  Rate(String, Verb),
}

impl Request {
  #[must_use]
  pub const fn path(&self) -> &'static str {
    match self {
      Self::Home | Self::History | Self::Liked | Self::LikedNext(_) => "/browse",
      Self::Rate(_, Verb::Like) => "/like/like",
      Self::Rate(_, Verb::Dislike) => "/like/dislike",
      Self::Rate(_, Verb::Clear) => "/like/removelike",
    }
  }

  #[must_use]
  pub fn body(&self) -> Value {
    match self {
      Self::Home => json!({ "browseId": "FEmusic_home" }),
      Self::History => json!({ "browseId": "FEmusic_history" }),
      Self::Liked => json!({ "browseId": "VLLM" }),
      Self::LikedNext(token) => json!({ "continuation": token }),
      Self::Rate(video, _) => json!({ "target": { "videoId": video } }),
    }
  }
}

/// An open page. Dropping it closes it.
pub trait Page: Send {
  fn ask(&mut self, request: &Request) -> impl Future<Output = Result<Value, PageError>> + Send;
  /// Fingerprint of the account, empty if unknown.
  fn account(&self) -> &str;
}

pub trait Opener: Send + Sync + 'static {
  type Page: Page;
  fn open(&self) -> impl Future<Output = Result<Self::Page, PageError>> + Send;
}

/// Liked songs of the account.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountLikes {
  pub list: LikedList,
  pub account: String,
}

/// What one opening of the page reads for the home.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Visit {
  /// "Song mixes" of the home page of the account.
  pub mixes: Vec<Value>,
  /// Shelves of the history, most recent first; `None`: not asked. An error here leaves the mixes usable.
  pub history: Option<Result<Vec<Vec<Value>>, PageError>>,
}

type Answer<T> = oneshot::Sender<Result<T, PageError>>;

enum Job {
  Rate(String, Verb, Answer<()>),
  /// `true`: the history too.
  Visit(bool, Answer<Visit>),
  Likes(Answer<AccountLikes>),
}

impl Job {
  fn fail(self, error: PageError) {
    // The receiver may be gone: nobody waits for the answer any more.
    match self {
      Self::Rate(_, _, answer) => drop(answer.send(Err(error))),
      Self::Visit(_, answer) => drop(answer.send(Err(error))),
      Self::Likes(answer) => drop(answer.send(Err(error))),
    }
  }
}

/// Handle on the queue. Dropping it, or [`AccountWorker::stop`], closes the page at once.
#[derive(Debug)]
pub struct AccountWorker {
  jobs: mpsc::UnboundedSender<Job>,
  task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Job {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Job")
  }
}

impl Drop for AccountWorker {
  fn drop(&mut self) {
    self.task.abort();
  }
}

impl AccountWorker {
  /// Starts the queue on the current tokio runtime. Opens nothing.
  pub fn start(opener: impl Opener) -> Self {
    let (jobs, inbox) = mpsc::unbounded_channel();
    Self {
      jobs,
      task: tokio::spawn(run(opener, inbox)),
    }
  }

  /// Closes the page and waits until it is gone: its profile folder can then be deleted.
  pub async fn stop(mut self) {
    self.task.abort();
    let _ = (&mut self.task).await;
  }

  fn send<T, F>(&self, job: F) -> impl Future<Output = Result<T, PageError>> + Send + use<T, F>
  where
    T: Send + 'static,
    F: FnOnce(Answer<T>) -> Job,
  {
    let (answer, result) = oneshot::channel();
    let _ = self.jobs.send(job(answer));
    async move { result.await.unwrap_or(Err(PageError::Closed)) }
  }

  pub fn rate(
    &self,
    video: String,
    verb: Verb,
  ) -> impl Future<Output = Result<(), PageError>> + Send + use<> {
    self.send(move |answer| Job::Rate(video, verb, answer))
  }

  /// Reads the home page, then the history if asked, on the same page.
  pub fn visit(
    &self,
    history: bool,
  ) -> impl Future<Output = Result<Visit, PageError>> + Send + use<> {
    self.send(move |answer| Job::Visit(history, answer))
  }

  pub fn likes(&self) -> impl Future<Output = Result<AccountLikes, PageError>> + Send + use<> {
    self.send(Job::Likes)
  }
}

/// Failures after which another page would fail the same way.
#[derive(Default)]
struct Block {
  /// Until the queue is started again (new sign-in, new launch).
  latched: Option<PageError>,
  paused_until: Option<Instant>,
}

impl Block {
  fn record(&mut self, error: &PageError) {
    match error {
      PageError::SignedOut | PageError::Consent | PageError::Changed => {
        self.latched = Some(error.clone());
      }
      PageError::Refused => self.paused_until = Some(Instant::now() + REFUSED_PAUSE),
      _ => {}
    }
  }

  fn current(&self) -> Option<PageError> {
    self.latched.clone().or_else(|| {
      self
        .paused_until
        .filter(|until| Instant::now() < *until)
        .map(|_| PageError::Refused)
    })
  }
}

struct Session<P> {
  page: P,
  opened: Instant,
  asked: bool,
}

impl<P: Page> Session<P> {
  fn expired(&self) -> bool {
    self.opened.elapsed() >= MAX_OPEN
  }

  async fn ask(&mut self, request: &Request) -> Result<Value, PageError> {
    if std::mem::replace(&mut self.asked, true) {
      tokio::time::sleep(GAP + jitter()).await;
    }
    let doc = self.page.ask(request).await?;
    check(&doc)?;
    Ok(doc)
  }

  async fn likes(&mut self) -> Result<AccountLikes, PageError> {
    let mut reader = LikedReader::default();
    let mut request = Request::Liked;
    let ended = loop {
      let doc = self.ask(&request).await?;
      match reader.page(&doc).map_err(|_| PageError::Changed)? {
        None => break true,
        Some(_) if self.expired() => break false,
        Some(token) => request = Request::LikedNext(token),
      }
    };
    Ok(AccountLikes {
      list: reader.finish(ended),
      account: self.page.account().to_string(),
    })
  }
}

fn jitter() -> Duration {
  let mut byte = [0_u8; 1];
  let _ = getrandom::fill(&mut byte);
  GAP * u32::from(byte[0]) / 255
}

/// Refusals and lost sessions that come with a status 200.
fn check(doc: &Value) -> Result<(), PageError> {
  let signed_out = doc
    .pointer("/responseContext/serviceTrackingParams")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
    .filter_map(|service| service.get("params")?.as_array())
    .flatten()
    .any(|param| param["key"] == "logged_in" && param["value"] == "0");
  if signed_out {
    return Err(PageError::SignedOut);
  }
  let refused = doc
    .get("actions")
    .and_then(Value::as_array)
    .is_some_and(|actions| {
      actions
        .iter()
        .any(|action| action.get("showEngagementPanelEndpoint").is_some())
    });
  if refused {
    return Err(PageError::Refused);
  }
  Ok(())
}

fn enqueue(queue: &mut VecDeque<Job>, job: Job) {
  if let Job::Rate(video, ..) = &job
    && let Some(index) = queue
      .iter()
      .position(|waiting| matches!(waiting, Job::Rate(other, ..) if other == video))
    && let Some(old) = queue.remove(index)
  {
    old.fail(PageError::Superseded);
  }
  if queue.len() >= MAX_QUEUE {
    job.fail(PageError::Busy);
  } else {
    queue.push_back(job);
  }
}

async fn run<O: Opener>(opener: O, mut inbox: mpsc::UnboundedReceiver<Job>) {
  let mut queue = VecDeque::new();
  let mut session: Option<Session<O::Page>> = None;
  let mut block = Block::default();
  loop {
    if queue.is_empty() {
      let next = if session.is_some() {
        match tokio::time::timeout(LINGER, inbox.recv()).await {
          Ok(next) => next,
          Err(_) => {
            session = None;
            continue;
          }
        }
      } else {
        inbox.recv().await
      };
      let Some(job) = next else { return };
      enqueue(&mut queue, job);
    }
    while let Ok(job) = inbox.try_recv() {
      enqueue(&mut queue, job);
    }
    let Some(job) = queue.pop_front() else {
      continue;
    };
    if let Some(error) = block.current() {
      job.fail(error);
      continue;
    }
    if session.as_ref().is_some_and(Session::expired) {
      session = None;
    }
    if let Err(error) = serve(&opener, &mut session, job).await {
      tracing::info!(%error, "YouTube Music account request failed");
      block.record(&error);
      session = None;
      // The clicks made meanwhile are not sent on a page that just failed.
      while let Ok(job) = inbox.try_recv() {
        enqueue(&mut queue, job);
      }
      for job in queue.drain(..) {
        job.fail(error.clone());
      }
    }
  }
}

fn tracks_of(songs: Vec<RatedTrack>) -> Vec<Value> {
  songs.into_iter().map(|song| song.track).collect()
}

/// Runs one job and answers it. The error is returned too: it ends the page.
async fn serve<O: Opener>(
  opener: &O,
  session: &mut Option<Session<O::Page>>,
  job: Job,
) -> Result<(), PageError> {
  let session = match session {
    Some(session) => session,
    None => match opener.open().await {
      Ok(page) => session.insert(Session {
        page,
        opened: Instant::now(),
        asked: false,
      }),
      Err(error) => {
        job.fail(error.clone());
        return Err(error);
      }
    },
  };
  fn reply<T>(answer: Answer<T>, result: Result<T, PageError>) -> Result<(), PageError> {
    let ended = result.as_ref().map(|_| ()).map_err(Clone::clone);
    let _ = answer.send(result);
    ended
  }
  match job {
    Job::Rate(video, verb, answer) => {
      let result = session.ask(&Request::Rate(video, verb)).await;
      reply(answer, result.map(|_| ()))
    }
    Job::Visit(history, answer) => {
      let home = session.ask(&Request::Home).await.and_then(|doc| {
        parse_song_mixes(&doc)
          .map(tracks_of)
          .map_err(|_| PageError::Changed)
      });
      let mixes = match home {
        Ok(mixes) => mixes,
        Err(error) => return reply(answer, Err(error)),
      };
      let mut ended = Ok(());
      let history = if history {
        Some(match session.ask(&Request::History).await {
          // A history page Riff does not know says nothing of the account: the mixes are enough.
          Ok(doc) => parse_history(&doc)
            .map(|shelves| shelves.into_iter().map(tracks_of).collect())
            .map_err(|_| PageError::Changed),
          Err(error) => {
            ended = Err(error.clone());
            Err(error)
          }
        })
      } else {
        None
      };
      let _ = answer.send(Ok(Visit { mixes, history }));
      ended
    }
    Job::Likes(answer) => {
      let result = session.likes().await;
      reply(answer, result)
    }
  }
}

#[cfg(test)]
#[path = "account_worker_tests.rs"]
mod tests;
