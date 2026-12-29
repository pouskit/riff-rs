use super::*;

const LIKED: &str = "LIKE";
const NEUTRAL: &str = "INDIFFERENT";

fn id(n: usize) -> String {
  format!("vid{n:08}")
}

/// Row as YouTube Music sent it on 2026-12-22, reduced to what is read.
fn row(id: &str, status: &str) -> Value {
  let page = |kind: &str| {
    json!({ "browseEndpoint": { "browseEndpointContextSupportedConfigs": {
      "browseEndpointContextMusicConfig": { "pageType": kind } } } })
  };
  let column = |runs: Value| json!({ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": runs } } });
  json!({ "musicResponsiveListItemRenderer": {
    "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
      { "url": "https://i.ytimg.com/small", "width": 60, "height": 60 },
      { "url": "https://i.ytimg.com/large", "width": 120, "height": 120 } ] } } },
    "flexColumns": [
      column(json!([{ "text": format!("Title {id}") }])),
      column(json!([
        { "text": "First", "navigationEndpoint": page("MUSIC_PAGE_TYPE_ARTIST") }, { "text": " & " },
        { "text": "Second" }, { "text": " \u{2022} " }, { "text": "2.6B plays" } ])),
      column(json!([{ "text": "The Album", "navigationEndpoint": page("MUSIC_PAGE_TYPE_ALBUM") }])) ],
    "fixedColumns": [{ "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "3:55" }] } } }],
    "menu": { "menuRenderer": { "topLevelButtons": [{ "likeButtonRenderer": { "likeStatus": status } }] } },
    "playlistItemData": { "videoId": id }
  } })
}

fn rows(range: std::ops::Range<usize>, status: &str) -> Vec<Value> {
  range.map(|n| row(&id(n), status)).collect()
}

fn more(token: &str) -> Value {
  json!({ "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": token } } } })
}

fn tabbed(sections: Value) -> Value {
  json!({ "contents": { "singleColumnBrowseResultsRenderer": { "tabs": [
    { "tabRenderer": { "content": { "sectionListRenderer": { "contents": sections } } } } ] } } })
}

fn first(shelf: Value) -> Value {
  json!({ "contents": { "twoColumnBrowseResultsRenderer": { "secondaryContents": {
    "sectionListRenderer": { "contents": [{ "musicPlaylistShelfRenderer": shelf }] } } } } })
}

fn following(items: Vec<Value>) -> Value {
  json!({ "onResponseReceivedActions": [
    { "appendContinuationItemsAction": { "continuationItems": items } } ] })
}

fn ids(items: &[Value]) -> Vec<&str> {
  items
    .iter()
    .filter_map(|item| item["id"].as_str())
    .collect()
}

#[test]
fn a_row_gives_the_song_without_the_play_count() {
  let doc = tabbed(json!([{ "musicShelfRenderer": { "contents": [row(&id(1), "DISLIKE")] } }]));
  let songs = parse_history(&doc).unwrap();
  assert_eq!(songs[0][0].rating, Some(Rating::Disliked));
  assert_eq!(
    songs[0][0].track,
    json!({
      "id": id(1), "title": format!("Title {}", id(1)), "artist": "First & Second", "duration": 235,
      "thumbnail": "https://i.ytimg.com/large",
      "url": format!("https://www.youtube.com/watch?v={}", id(1)), "platform": "ytmusic", "album": "The Album"
    })
  );
}

#[test]
fn song_mixes_is_the_first_carousel_of_songs_whatever_its_title() {
  let cards = json!({ "musicCarouselShelfRenderer": { "contents": vec![json!({ "musicTwoRowItemRenderer": {} }); 10] } });
  let short = json!({ "musicCarouselShelfRenderer": { "contents": rows(50..55, NEUTRAL) } });
  let songs = json!({ "musicCarouselShelfRenderer": { "contents": rows(0..20, NEUTRAL) } });
  let other = json!({ "musicCarouselShelfRenderer": { "contents": rows(20..40, NEUTRAL) } });
  let mixes = parse_song_mixes(&tabbed(json!([cards, short, songs, other]))).unwrap();
  assert_eq!(mixes.len(), 20);
  assert_eq!(mixes[0].track["id"], id(0));
  assert_eq!(parse_song_mixes(&tabbed(json!([cards]))), Ok(Vec::new()));
}

#[test]
fn a_liked_list_is_complete_only_once_every_page_is_read() {
  let mut reader = LikedReader::default();
  let mut page = rows(0..3, LIKED);
  page.push(more("tok-1"));
  assert_eq!(
    reader.page(&first(json!({ "contents": page }))),
    Ok(Some("tok-1".to_string()))
  );
  // A song liked meanwhile shifts the pages: no duplicate.
  assert_eq!(reader.page(&following(rows(2..5, LIKED))), Ok(None));
  let list = reader.finish(true);
  assert!(list.complete);
  assert_eq!(ids(&list.items), (0..5).map(id).collect::<Vec<_>>());
}

#[test]
fn any_doubt_makes_the_liked_list_incomplete() {
  let read = |items: Vec<Value>, ended: bool| {
    let mut reader = LikedReader::default();
    reader.page(&first(json!({ "contents": items }))).unwrap();
    reader.finish(ended)
  };
  assert!(read(rows(0..2, LIKED), true).complete);
  assert!(!read(rows(0..2, LIKED), false).complete, "stopped early");
  for odd in [
    json!({ "musicResponsiveListItemRenderer": {} }),
    json!({ "somethingNew": {} }),
    json!(null),
    row(&id(9), NEUTRAL),
    row("not an id", LIKED),
    more("bad token \""),
  ] {
    let mut items = rows(0..2, LIKED);
    items.push(odd.clone());
    let list = read(items, true);
    assert!(!list.complete, "{odd}");
    assert_eq!(list.items.len(), 2, "{odd}");
  }
}

#[test]
fn an_empty_liked_list_is_never_complete() {
  let empty = json!({ "playlistId": "LM", "emptyState": { "messageRenderer": {} } });
  for shelf in [empty, json!({ "contents": [] })] {
    let mut reader = LikedReader::default();
    assert_eq!(reader.page(&first(shelf)), Ok(None));
    assert_eq!(reader.finish(true), LikedList::default());
  }
}

#[test]
fn repeated_tokens_and_endless_lists_stop() {
  let mut reader = LikedReader::default();
  reader
    .page(&first(
      json!({ "contents": [row(&id(0), LIKED), more("same")] }),
    ))
    .unwrap();
  assert_eq!(reader.page(&following(vec![more("same")])), Ok(None));
  assert!(!reader.finish(true).complete);

  let mut reader = LikedReader::default();
  let mut next = reader
    .page(&first(json!({ "contents": [more("t0")] })))
    .unwrap();
  let mut pages = 1;
  while next.is_some() {
    next = reader
      .page(&following(vec![
        row(&id(pages), LIKED),
        more(&format!("t{pages}")),
      ]))
      .unwrap();
    pages += 1;
  }
  assert_eq!(pages, MAX_LIKED_PAGES);
  assert!(!reader.finish(true).complete);
}

#[test]
fn a_list_that_youtube_may_have_cut_is_not_complete() {
  let read = |count: usize| {
    let mut reader = LikedReader::default();
    let pages = count.div_ceil(100);
    for page in 0..pages {
      let mut items = rows(page * 100..count.min((page + 1) * 100), LIKED);
      if page + 1 < pages {
        items.push(more(&format!("t{page}")));
      }
      let doc = if page == 0 {
        first(json!({ "contents": items }))
      } else {
        following(items)
      };
      reader.page(&doc).unwrap();
    }
    reader.finish(true)
  };
  assert!(read(COMPLETE_LIMIT - 1).complete);
  let cut = read(COMPLETE_LIMIT);
  assert!(!cut.complete);
  assert_eq!(cut.items.len(), COMPLETE_LIMIT);
}

#[test]
fn another_page_is_refused() {
  let mut deep = json!(1);
  for _ in 0..100 {
    deep = json!([deep]);
  }
  for doc in [
    json!(null),
    json!([]),
    json!({ "contents": 3 }),
    json!({ "error": { "code": 403 } }),
    deep,
  ] {
    assert_eq!(parse_song_mixes(&doc), Err(UnexpectedPage), "{doc}");
    assert_eq!(parse_history(&doc), Err(UnexpectedPage), "{doc}");
    assert_eq!(
      LikedReader::default().page(&doc),
      Err(UnexpectedPage),
      "{doc}"
    );
  }
  let mut reader = LikedReader::default();
  reader
    .page(&first(json!({ "contents": [more("t")] })))
    .unwrap();
  assert_eq!(reader.page(&json!({})), Err(UnexpectedPage));
}

fn shelf(rows: Vec<Value>) -> Value {
  json!({ "musicShelfRenderer": { "title": { "runs": [{ "text": "Hier" }] }, "contents": rows } })
}

fn history_ids(doc: &Value) -> Vec<Vec<String>> {
  parse_history(doc)
    .unwrap()
    .iter()
    .map(|songs| {
      songs
        .iter()
        .map(|song| song.track["id"].as_str().unwrap().to_string())
        .collect()
    })
    .collect()
}

#[test]
fn the_history_keeps_its_periods_and_lists_a_video_once_in_each() {
  let doc = tabbed(json!([
    shelf(vec![row(&id(1), LIKED), row(&id(2), NEUTRAL), row(&id(1), LIKED)]),
    { "musicDescriptionShelfRenderer": {} },
    shelf(Vec::new()),
    shelf(vec![row(&id(3), NEUTRAL), row(&id(1), LIKED)]),
    shelf(vec![row("not a video", NEUTRAL), row(&id(4), NEUTRAL)]),
  ]));
  assert_eq!(
    history_ids(&doc),
    [vec![id(1), id(2)], vec![id(3), id(1)], vec![id(4)]]
  );
  assert_eq!(history_ids(&tabbed(json!([]))), Vec::<Vec<String>>::new());
}

#[test]
fn a_hostile_history_stays_within_its_bounds() {
  let shelves: Vec<Value> = (0..100)
    .map(|n| shelf(vec![row(&id(n), NEUTRAL)]))
    .collect();
  assert_eq!(history_ids(&tabbed(Value::Array(shelves))).len(), 60);

  let long = tabbed(json!([
    shelf(rows(0..400, NEUTRAL)),
    shelf(rows(400..900, NEUTRAL))
  ]));
  let kept: usize = history_ids(&long).iter().map(Vec::len).sum();
  assert_eq!(kept, 500);

  let junk = vec![json!({ "messageRenderer": {} }); 1_000];
  let after = tabbed(json!([shelf(junk), shelf(vec![row(&id(1), NEUTRAL)])]));
  assert_eq!(
    history_ids(&after),
    Vec::<Vec<String>>::new(),
    "1000 rows looked at"
  );

  let broken = tabbed(json!([{ "musicShelfRenderer": { "contents": "no" } }, 4, null]));
  assert_eq!(history_ids(&broken), Vec::<Vec<String>>::new());
}
