use super::*;
use std::sync::{Arc, Mutex};

/// What the simulated page did, in order, with the simulated time.
#[derive(Default)]
struct Log {
  events: Vec<(u64, String)>,
  answers: VecDeque<Result<Value, PageError>>,
  open_error: Option<PageError>,
}

#[derive(Clone)]
struct Fake {
  log: Arc<Mutex<Log>>,
  start: Instant,
}

struct FakePage(Fake);

impl Fake {
  fn new() -> Self {
    Self {
      log: Arc::default(),
      start: Instant::now(),
    }
  }

  fn note(&self, text: impl Into<String>) {
    let at = self.start.elapsed().as_secs();
    self.log.lock().unwrap().events.push((at, text.into()));
  }

  fn answers(self, answers: impl IntoIterator<Item = Result<Value, PageError>>) -> Self {
    self.log.lock().unwrap().answers.extend(answers);
    self
  }

  fn names(&self) -> Vec<String> {
    let log = self.log.lock().unwrap();
    log.events.iter().map(|(_, text)| text.clone()).collect()
  }

  fn count(&self, name: &str) -> usize {
    self.names().iter().filter(|text| *text == name).count()
  }
}

impl Opener for Fake {
  type Page = FakePage;
  async fn open(&self) -> Result<FakePage, PageError> {
    self.note("open");
    match self.log.lock().unwrap().open_error.clone() {
      Some(error) => Err(error),
      None => Ok(FakePage(self.clone())),
    }
  }
}

impl Page for FakePage {
  async fn ask(&mut self, request: &Request) -> Result<Value, PageError> {
    let what = match request {
      Request::Rate(video, _) => format!("{} {video}", request.path()),
      Request::LikedNext(token) => format!("next {token}"),
      other => format!("{} {}", other.path(), other.body()["browseId"]),
    };
    self.0.note(what);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let answer = self.0.log.lock().unwrap().answers.pop_front();
    answer.unwrap_or_else(|| Ok(json!({})))
  }

  fn account(&self) -> &str {
    "fingerprint"
  }
}

impl Drop for FakePage {
  fn drop(&mut self) {
    self.0.note("close");
  }
}

fn row(id: &str) -> Value {
  json!({ "musicResponsiveListItemRenderer": {
    "playlistItemData": { "videoId": id },
    "flexColumns": [
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "T" }] } } },
      { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "A" }] } } }
    ]
  } })
}

fn more(token: &str) -> Value {
  json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } })
}

fn liked(rows: &[Value]) -> Value {
  json!({ "contents": { "twoColumnBrowseResultsRenderer": { "secondaryContents": { "sectionListRenderer": {
    "contents": [{ "musicPlaylistShelfRenderer": { "contents": rows } }] } } } } })
}

fn next(rows: &[Value]) -> Value {
  json!({ "onResponseReceivedActions": [{ "appendContinuationItemsAction": { "continuationItems": rows } }] })
}

#[test]
fn the_writes_are_absolute_and_never_a_toggle() {
  let path = |verb| Request::Rate("v".into(), verb).path();
  assert_eq!(path(Verb::Like), "/like/like");
  assert_eq!(path(Verb::Dislike), "/like/dislike");
  assert_eq!(path(Verb::Clear), "/like/removelike");
}

#[tokio::test(start_paused = true)]
async fn nothing_opens_at_rest_and_the_page_closes_after_the_last_click() {
  let fake = Fake::new();
  let worker = AccountWorker::start(fake.clone());
  tokio::time::sleep(Duration::from_secs(3600)).await;
  assert!(fake.names().is_empty());

  assert_eq!(worker.rate("a".into(), Verb::Like).await, Ok(()));
  tokio::time::sleep(Duration::from_secs(10)).await;
  assert_eq!(worker.rate("b".into(), Verb::Dislike).await, Ok(()));
  assert_eq!(fake.count("open"), 1, "same page for the next click");
  tokio::time::sleep(Duration::from_secs(20)).await;
  assert_eq!(
    fake.names(),
    ["open", "/like/like a", "/like/dislike b", "close"]
  );
}

#[tokio::test(start_paused = true)]
async fn quick_clicks_on_a_song_send_the_last_state_only() {
  let fake = Fake::new();
  let worker = AccountWorker::start(fake.clone());
  let first = worker.rate("a".into(), Verb::Like);
  let other = worker.rate("b".into(), Verb::Like);
  let second = worker.rate("a".into(), Verb::Clear);
  assert_eq!(first.await, Err(PageError::Superseded));
  assert_eq!(other.await, Ok(()));
  assert_eq!(second.await, Ok(()));
  assert_eq!(fake.names(), ["open", "/like/like b", "/like/removelike a"]);
  let log = fake.log.lock().unwrap();
  let (at, then) = (log.events[1].0, log.events[2].0);
  assert!(then > at, "a gap separates two requests");
}

#[tokio::test(start_paused = true)]
async fn a_failure_drops_the_waiting_clicks_and_is_never_retried() {
  let fake = Fake::new().answers([Err(PageError::Http(500))]);
  let worker = AccountWorker::start(fake.clone());
  let clicks: Vec<_> = ["a", "b", "c"]
    .map(|id| worker.rate(id.into(), Verb::Like))
    .into();
  for click in clicks {
    assert_eq!(click.await, Err(PageError::Http(500)));
  }
  tokio::time::sleep(Duration::from_secs(7200)).await;
  assert_eq!(fake.names(), ["open", "/like/like a", "close"]);
  assert_eq!(
    worker.rate("d".into(), Verb::Like).await,
    Ok(()),
    "a new click works"
  );
}

#[tokio::test(start_paused = true)]
async fn a_refusal_pauses_everything_for_an_hour() {
  let panel = json!({ "actions": [{ "showEngagementPanelEndpoint": {} }] });
  let fake = Fake::new().answers([Ok(panel)]);
  let worker = AccountWorker::start(fake.clone());
  assert_eq!(
    worker.rate("a".into(), Verb::Like).await,
    Err(PageError::Refused)
  );
  tokio::time::sleep(Duration::from_secs(3500)).await;
  assert_eq!(worker.likes().await, Err(PageError::Refused));
  assert_eq!(fake.count("open"), 1);
  tokio::time::sleep(Duration::from_secs(200)).await;
  assert_eq!(worker.rate("a".into(), Verb::Like).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_lost_session_is_not_asked_again() {
  let out = json!({ "responseContext": { "serviceTrackingParams": [
    { "params": [{ "key": "x", "value": "0" }, { "key": "logged_in", "value": "0" }] } ] } });
  let fake = Fake::new().answers([Ok(out)]);
  let worker = AccountWorker::start(fake.clone());
  for _ in 0..3 {
    assert_eq!(worker.visit(true).await, Err(PageError::SignedOut));
    tokio::time::sleep(Duration::from_secs(7200)).await;
  }
  assert_eq!(fake.count("open"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_page_that_cannot_open_answers_every_click() {
  let fake = Fake::new();
  fake.log.lock().unwrap().open_error = Some(PageError::RuntimeMissing);
  let worker = AccountWorker::start(fake.clone());
  let (a, b) = (worker.likes(), worker.rate("a".into(), Verb::Like));
  assert_eq!(a.await, Err(PageError::RuntimeMissing));
  assert_eq!(b.await, Err(PageError::RuntimeMissing));
  assert_eq!(fake.names(), ["open"]);
}

#[tokio::test(start_paused = true)]
async fn the_liked_list_is_read_to_its_end() {
  let (a, b) = ("aaaaaaaaaaa", "bbbbbbbbbbb");
  let fake = Fake::new().answers([Ok(liked(&[row(a), more("t1")])), Ok(next(&[row(b)]))]);
  let worker = AccountWorker::start(fake.clone());
  let likes = worker.likes().await.unwrap();
  assert_eq!(likes.account, "fingerprint");
  assert!(likes.list.complete);
  assert_eq!(likes.list.items.len(), 2);
  assert_eq!(fake.names()[1..], ["/browse \"VLLM\"", "next t1"]);

  let broken = Fake::new().answers([Ok(liked(&[row(a), more("t1")])), Ok(json!({}))]);
  let worker = AccountWorker::start(broken);
  assert_eq!(
    worker.likes().await,
    Err(PageError::Changed),
    "nothing partial"
  );
}

#[tokio::test(start_paused = true)]
async fn an_endless_list_stops_with_the_page_and_is_not_complete() {
  let fake = Fake::new();
  let pages = (1..200).map(|n| Ok(next(&[row(&format!("{n:011}")), more(&format!("t{n}"))])));
  let fake = fake.answers(std::iter::once(Ok(liked(&[more("t0")]))).chain(pages));
  let worker = AccountWorker::start(fake.clone());
  let likes = worker.likes().await.unwrap();
  assert!(!likes.list.complete);
  assert!(fake.start.elapsed() < MAX_OPEN + Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn stopping_closes_the_page_in_the_middle_of_a_request() {
  let fake = Fake::new();
  let worker = AccountWorker::start(fake.clone());
  let click = worker.rate("a".into(), Verb::Like);
  tokio::time::sleep(Duration::from_millis(100)).await;
  worker.stop().await;
  assert_eq!(fake.names(), ["open", "/like/like a", "close"]);
  assert_eq!(click.await, Err(PageError::Closed));
}

fn home() -> Value {
  let rows: Vec<Value> = (0..8).map(|n| row(&format!("mix{n:08}"))).collect();
  json!({ "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [{ "musicCarouselShelfRenderer": { "contents": rows } }] } } } }] } } })
}

fn history_page(ids: &[&str]) -> Value {
  let rows: Vec<Value> = ids.iter().map(|id| row(id)).collect();
  json!({ "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [{ "tabRenderer": { "content": {
    "sectionListRenderer": { "contents": [{ "musicShelfRenderer": { "contents": rows } }] } } } }] } } })
}

const HOME: &str = "/browse \"FEmusic_home\"";
const HISTORY: &str = "/browse \"FEmusic_history\"";

#[tokio::test(start_paused = true)]
async fn a_visit_asks_the_home_then_the_history_with_a_gap_and_nothing_else() {
  let fake = Fake::new().answers([Ok(home()), Ok(history_page(&["hist0000001"]))]);
  let worker = AccountWorker::start(fake.clone());
  let visit = worker.visit(true).await.unwrap();
  assert_eq!(visit.mixes.len(), 8);
  let history = visit.history.unwrap().unwrap();
  assert_eq!(history[0][0]["id"], "hist0000001");
  tokio::time::sleep(Duration::from_secs(60)).await;
  assert_eq!(fake.names(), ["open", HOME, HISTORY, "close"]);
  let log = fake.log.lock().unwrap();
  assert!(log.events[2].0 > log.events[1].0, "{:?}", log.events);
}

#[tokio::test(start_paused = true)]
async fn a_visit_without_history_asks_the_home_alone() {
  let fake = Fake::new().answers([Ok(home())]);
  let worker = AccountWorker::start(fake.clone());
  assert_eq!(worker.visit(false).await.unwrap().history, None);
  tokio::time::sleep(Duration::from_secs(60)).await;
  assert_eq!(fake.names(), ["open", HOME, "close"]);
}

#[tokio::test(start_paused = true)]
async fn a_history_that_fails_keeps_the_mixes_and_ends_the_page_without_a_retry() {
  let panel = json!({ "actions": [{ "showEngagementPanelEndpoint": {} }] });
  let fake = Fake::new().answers([Ok(home()), Ok(panel)]);
  let worker = AccountWorker::start(fake.clone());
  let visit = worker.visit(true).await.unwrap();
  assert_eq!(visit.mixes.len(), 8);
  assert_eq!(visit.history, Some(Err(PageError::Refused)));
  tokio::time::sleep(Duration::from_secs(10)).await;
  assert_eq!(fake.names(), ["open", HOME, HISTORY, "close"]);
  assert_eq!(worker.visit(true).await, Err(PageError::Refused), "paused");
  assert_eq!(fake.count("open"), 1);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_history_page_locks_nothing() {
  let fake = Fake::new().answers([Ok(home()), Ok(json!({ "contents": {} })), Ok(home())]);
  let worker = AccountWorker::start(fake.clone());
  let visit = worker.visit(true).await.unwrap();
  assert_eq!(visit.history, Some(Err(PageError::Changed)));
  assert_eq!(worker.visit(false).await.unwrap().mixes.len(), 8);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_home_page_asks_no_history() {
  let fake = Fake::new().answers([Ok(json!({ "contents": {} }))]);
  let worker = AccountWorker::start(fake.clone());
  assert_eq!(worker.visit(true).await, Err(PageError::Changed));
  tokio::time::sleep(Duration::from_secs(10)).await;
  assert_eq!(fake.names(), ["open", HOME, "close"]);
}
