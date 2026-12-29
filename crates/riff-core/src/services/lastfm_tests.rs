use super::*;
use std::cell::Cell;

const NOW: i64 = 1_790_000_000;

fn row(artist: &str, title: &str, uts: Value) -> Value {
  json!({ "artist": { "#text": artist, "mbid": "" }, "name": title, "date": { "uts": uts, "#text": "x" } })
}

fn body(tracks: Value, pages: Value) -> Value {
  json!({ "recenttracks": { "track": tracks, "@attr": { "totalPages": pages, "total": "7", "page": "1" } } })
}

fn listens(tracks: Value) -> Vec<Scrobble> {
  recent_page(&body(tracks, json!("1")), NOW)
    .expect("a page")
    .listens
}

#[test]
fn a_page_is_read_newest_first() {
  let page = recent_page(
    &body(
      json!([
        row("Nova", "Aube", json!("1790000000")),
        row(" Lune ", " Brume ", json!(1_789_999_000))
      ]),
      json!("3"),
    ),
    NOW,
  )
  .expect("a page");
  assert_eq!((page.pages, page.total), (3, 7));
  assert_eq!(
    page.listens,
    [
      Scrobble {
        artist: "Nova".to_string(),
        title: "Aube".to_string(),
        at: NOW
      },
      Scrobble {
        artist: "Lune".to_string(),
        title: "Brume".to_string(),
        at: 1_789_999_000
      },
    ]
  );
}

#[test]
fn a_lone_track_is_an_object() {
  assert_eq!(listens(row("Nova", "Aube", json!("1"))).len(), 1);
}

#[test]
fn the_extended_shape_of_the_artist_is_read_too() {
  let tracks = json!([{ "artist": { "name": "Nova" }, "name": "Aube", "date": { "uts": "5" } }]);
  assert_eq!(listens(tracks)[0].artist, "Nova");
}

#[test]
fn rows_without_a_usable_date_or_name_are_left_out() {
  let mut playing = row("Nova", "Now", json!("5"));
  playing["@attr"] = json!({ "nowplaying": "true" });
  let tracks = json!([
    playing,
    { "artist": { "#text": "Nova" }, "name": "No date" },
    row("Nova", "Null", Value::Null),
    row("Nova", "Zero", json!("0")),
    row("Nova", "Negative", json!(-4)),
    row("Nova", "Words", json!("yesterday")),
    row("Nova", "Tomorrow", json!(NOW + 86_401)),
    row("Nova", "Soon", json!(NOW + 86_400)),
    row("", "Nobody", json!("5")),
    row("Nova", "   ", json!("5")),
    { "artist": 4, "name": "Odd", "date": { "uts": "5" } },
    "junk",
    null
  ]);
  let titles: Vec<String> = listens(tracks).into_iter().map(|one| one.title).collect();
  assert_eq!(titles, ["Soon"]);
}

#[test]
fn huge_texts_are_cut_and_extra_rows_dropped() {
  let long = "é".repeat(100_000);
  let read = listens(json!([row(&long, &long, json!("5"))]));
  assert_eq!(read[0].artist.chars().count(), 300);
  assert_eq!(read[0].title.chars().count(), 300);
  let mut playing = row("Nova", "Now", json!("5"));
  playing["@attr"] = json!({ "nowplaying": "true" });
  let mut many = vec![playing];
  many.extend((1..=500).map(|n| row("Nova", &format!("t{n}"), json!(n))));
  let read = listens(Value::Array(many));
  assert_eq!(read.len(), 200);
  assert_eq!(read[199].title, "t200");
}

#[test]
fn the_number_of_pages_is_a_number_or_the_page_is_refused() {
  let pages = |value: Value| recent_page(&body(json!([]), value), NOW).map(|page| page.pages);
  assert_eq!(pages(json!("0")), Some(0));
  assert_eq!(pages(json!(12)), Some(12));
  assert_eq!(pages(json!("4000000000000")), Some(4_000_000_000_000));
  for absurd in [
    json!(-1),
    json!("-1"),
    json!("many"),
    json!(1e30),
    json!("99999999999999999999999"),
    Value::Null,
    json!([1]),
  ] {
    assert_eq!(pages(absurd.clone()), None, "{absurd}");
  }
  for other in [
    json!({}),
    json!([]),
    json!("x"),
    json!({ "recenttracks": 3 }),
  ] {
    assert_eq!(recent_page(&other, NOW), None, "{other}");
  }
}

#[test]
fn a_refusal_keeps_its_code_and_says_if_it_passes() {
  let read = |status: u16, body: &str| {
    answer(status, body.as_bytes(), NOW)
      .err()
      .map(|no| (no.code, no.passing))
  };
  for code in [8, 11, 16, 29] {
    let body = format!(r#"{{"error":{code},"message":"m"}}"#);
    assert_eq!(read(200, &body), Some((code, true)));
  }
  assert_eq!(read(403, r#"{"error":17}"#), Some((17, false)));
  assert_eq!(read(200, r#"{"error":"6"}"#), Some((6, false)));
  for status in [429, 500, 502, 503, 504] {
    assert_eq!(read(status, "<html>"), Some((0, true)), "{status}");
  }
  assert_eq!(read(404, "<html>"), Some((0, false)));
  assert_eq!(read(200, "<html>"), Some((0, false)));
  assert_eq!(read(200, "{}"), Some((0, false)));
}

const PASSING: Refused = Refused {
  code: 29,
  passing: true,
};

async fn asked(answers: &[Result<u8, Refused>]) -> (Result<u8, Refused>, usize, Duration) {
  let calls = Cell::new(0);
  let waits = [5, 20, 60].map(Duration::from_secs);
  let start = tokio::time::Instant::now();
  let got = retried(&waits, || {
    let n = calls.get();
    calls.set(n + 1);
    let answer = answers.get(n).copied().unwrap_or(Ok(0));
    async move { answer }
  })
  .await;
  (got, calls.get(), start.elapsed())
}

#[tokio::test(start_paused = true)]
async fn a_passing_error_is_asked_again_three_times_at_most() {
  let (got, calls, waited) = asked(&[Err(PASSING), Ok(7)]).await;
  assert_eq!((got, calls), (Ok(7), 2));
  assert_eq!(waited.as_secs(), 5);
  let (got, calls, waited) = asked(&[Err(PASSING); 9]).await;
  assert_eq!((got, calls), (Err(PASSING), 4));
  assert_eq!(waited.as_secs(), 85);
  let lasting = Refused {
    code: 17,
    passing: false,
  };
  let (got, calls, _) = asked(&[Err(lasting), Ok(1)]).await;
  assert_eq!((got, calls), (Err(lasting), 1));
}
