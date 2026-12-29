use super::*;

fn id(n: usize) -> SongId {
  SongId::new(&format!("ytmusic:video{n:06}"))
}

#[test]
fn a_refusal_holds_thirty_days_in_its_part_of_the_day() {
  let mut refusals = Refusals::default();
  refusals.say(&id(1), Refusal::NotNow(Slot::Morning), 100);
  refusals.say(&id(1), Refusal::NotNow(Slot::Night), 110);
  refusals.say(&id(2), Refusal::Less, 100);
  assert!(refusals.hold(&id(1), Slot::Morning, 129));
  assert!(!refusals.hold(&id(1), Slot::Morning, 130));
  assert!(refusals.hold(&id(1), Slot::Night, 130));
  assert!(!refusals.hold(&id(1), Slot::Evening, 110));
  assert!(refusals.hold(&id(2), Slot::Evening, 129));
  assert_eq!(refusals.less(129).collect::<Vec<_>>(), [&id(2)]);
  assert_eq!(refusals.less(130).count(), 0);
  assert_eq!(refusals.held(Slot::Afternoon, 120).count(), 1);
  // Said by a clock ahead: not held for longer than said, and dropped once it is far.
  assert!(!refusals.hold(&id(2), Slot::Evening, 99));
  refusals.take_back(&id(1), Refusal::NotNow(Slot::Morning));
  assert!(refusals.hold(&id(1), Slot::Night, 112) && !refusals.hold(&id(1), Slot::Morning, 112));
  refusals.take_back(&id(1), Refusal::NotNow(Slot::Night));
  assert_eq!(refusals.0.len(), 1);
}

#[test]
fn the_oldest_songs_make_room() {
  let mut refusals = Refusals::default();
  for n in 0..MAX_SONGS + 5 {
    refusals.say(&id(n), Refusal::Less, n as i64 / 1000);
  }
  assert_eq!(refusals.0.len(), MAX_SONGS);
  assert!(refusals.0.contains_key(&id(MAX_SONGS + 4)));
  assert_eq!(
    (0..5).filter(|&n| refusals.0.contains_key(&id(n))).count(),
    0
  );
}

#[test]
fn a_damaged_file_loses_only_what_is_unreadable() {
  let mut refusals = Refusals::default();
  refusals.say(&id(1), Refusal::NotNow(Slot::Evening), 100);
  refusals.say(&id(2), Refusal::Less, 101);
  let mut file = refusals.to_json();
  assert_eq!(Refusals::from_json(Some(&file)), refusals);
  file["a"] = json!(7);
  file["b"] = json!(["x", null, 1e300, 4.5, []]);
  file["c"] = json!([]);
  file["d"] = json!([1, 2, 3, 4, i64::MIN]);
  file[""] = json!([100, 100, 100, 100, 100]);
  file["long".repeat(400)] = json!([100, 100, 100, 100, 100]);
  file["e"] = json!([null, null, null, null, 90, 91, 92]);
  let read = Refusals::from_json(Some(&file));
  assert_eq!(read.0.len(), 3);
  assert!(read.hold(&SongId::new("e"), Slot::Night, 95));
  assert!(Refusals::from_json(Some(&json!("text"))).is_empty());
  assert!(Refusals::from_json(None).is_empty());
  // One day alone far ahead must not drop the others for ever, nor hold.
  file["f"] = json!([null, null, null, null, i64::MAX]);
  assert!(!Refusals::from_json(Some(&file)).hold(&SongId::new("f"), Slot::Night, 100));
}
