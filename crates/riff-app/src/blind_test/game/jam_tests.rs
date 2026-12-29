//! Games in a jam: a host and two guests, one of them an older Riff, as `App`s. What the host sends goes
//! through the wire encoding before a guest reads it.

use super::super::UNAVAILABLE;
use super::super::tests::{
  app_with, blind, heard, listening, loaded, position, prepared, resolved, resolved_track,
  right_place, sound, start, track,
};
use super::*;
use crate::app::Message;
use crate::blind_test::BlindMessage;
use crate::jam::protocol::{
  self, BlindScore, ClientMsg, HostMsg, Op, Participant, PlaybackState, QueueState,
};
use crate::jam::{
  EndCause, JamEvent, JamMessage, MAX_NAME_CHARS, MAX_PARTICIPANTS, MAX_TEXT_CHARS,
};
use crate::screens::Screen;
use std::time::Instant;

const OLDER: &str = "Old has an older version of Riff: they hear the extracts but can't answer";

fn event(app: &mut App, event: JamEvent) -> Vec<Effect> {
  app.update(Message::Jam(JamMessage::Event(1, Box::new(event))))
}

fn participants() -> Vec<Participant> {
  [(0, "Lea", true), (1, "Ana", true), (2, "Old", false)]
    .map(|(id, name, blind)| Participant {
      id,
      name: name.to_string(),
      host: id == 0,
      blind,
    })
    .to_vec()
}

fn hosting(mut app: App) -> App {
  app.update(Message::Jam(JamMessage::Start));
  event(&mut app, JamEvent::Participants(participants()));
  event(
    &mut app,
    JamEvent::Hosting {
      ticket: "riffjam-test".to_string(),
    },
  );
  app
}

fn host() -> (App, Vec<Effect>) {
  let mut app = hosting(app_with((0..6).map(track).collect()));
  let effects = start(&mut app);
  (app, effects)
}

/// The last playback state among `effects`.
fn state_of(effects: &[Effect]) -> Option<PlaybackState> {
  effects.iter().rev().find_map(|effect| match effect {
    Effect::JamSend(JamOut::Playback { state, .. }) => Some((**state).clone()),
    _ => None,
  })
}

fn blinds(effects: &[Effect]) -> Vec<&BlindWire> {
  effects
    .iter()
    .filter_map(|effect| match effect {
      Effect::JamSend(JamOut::Blind(message)) => Some(message),
      _ => None,
    })
    .collect()
}

fn over_the_wire(message: &HostMsg) -> HostMsg {
  protocol::decode(&protocol::encode(message).unwrap()).unwrap()
}

/// The host's messages, as the guest reads them, in the order sent.
fn relay(guest: &mut App, from_host: &[Effect]) -> Vec<Effect> {
  let mut effects = Vec::new();
  for effect in from_host {
    let received = match effect {
      Effect::JamSend(JamOut::Blind(message)) => {
        match over_the_wire(&HostMsg::Blind(message.clone())) {
          HostMsg::Blind(message) => JamEvent::Blind(message),
          other => panic!("{other:?}"),
        }
      }
      Effect::JamSend(JamOut::Playback { state, .. }) => {
        match over_the_wire(&HostMsg::Playback((**state).clone())) {
          HostMsg::Playback(state) => JamEvent::Playback {
            state,
            anchor: Instant::now(),
          },
          other => panic!("{other:?}"),
        }
      }
      _ => continue,
    };
    effects.extend(event(guest, received));
  }
  effects
}

fn joined(playback: PlaybackState) -> App {
  let mut app = listening(0);
  app.ui.jam_panel.code = "riffjam-test".to_string();
  app.update(Message::Jam(JamMessage::Join));
  event(
    &mut app,
    JamEvent::Joined {
      you: 1,
      participants: participants(),
      queue: QueueState::default(),
      playback,
      anchor: Instant::now(),
    },
  );
  app
}

fn answer(app: &mut App, place: usize) -> Vec<Effect> {
  app.update(Message::BlindTest(BlindMessage::Answer(place)))
}

fn from_guest(host: &mut App, n: u32, choice: u32, ms: u64) -> Vec<Effect> {
  event(
    host,
    JamEvent::GuestAnswer {
      from: 1,
      n,
      choice,
      ms,
    },
  )
}

fn game(app: &App) -> &BlindTest {
  app.blind.as_deref().unwrap()
}

fn line(app: &App, id: u32) -> &BlindScore {
  game(app).scores.iter().find(|line| line.id == id).unwrap()
}

/// The extract sounds on the host, and the guest follows.
fn everyone_hears(host: &mut App, guest: &mut App) {
  let effects = sound(host);
  relay(guest, &effects);
  loaded(guest);
  let start = game(guest).start.as_secs_f64();
  position(guest, start + 0.2);
}

#[test]
fn a_game_of_a_jam_from_the_first_extract_to_the_ranking() {
  let mut guest = joined(PlaybackState::default());
  let (mut host, effects) = host();
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::Toast(text, _) if text == OLDER)),
    "{effects:?}"
  );
  let round = effects.iter().position(|effect| {
    matches!(
      effect,
      Effect::JamSend(JamOut::Blind(BlindWire::Round { .. }))
    )
  });
  let state = effects
    .iter()
    .position(|effect| matches!(effect, Effect::JamSend(JamOut::Playback { .. })));
  assert!(round.unwrap() < state.unwrap(), "the round goes first");
  let sent = state_of(&effects).unwrap().current.unwrap();
  assert_eq!(sent.track.title.as_deref(), Some("Blind test"));
  assert_eq!(sent.track.artist.as_deref(), Some("Extract 1 of 6"));
  assert_eq!(sent.track.video, sent.track.id);
  assert!(sent.track.id.as_deref().unwrap().starts_with("video"));
  assert_eq!((sent.track.duration, sent.track.thumbnail), (None, None));

  let history = guest.data.history.clone();
  let theirs = relay(&mut guest, &effects);
  assert_eq!(guest.screen, Screen::BlindTest);
  let current = guest.player.current.clone().unwrap();
  assert_eq!(current.id.as_deref(), Some("blind_1"));
  let resolved_one = theirs.iter().find_map(|effect| match effect {
    Effect::ResolveTrack { track, .. } => Some(track),
    _ => None,
  });
  let resolved_one = resolved_one.unwrap();
  assert_eq!(resolved_one.id, sent.track.id);
  assert!(resolved_one.title.is_none() && resolved_one.artist.is_none());
  assert_eq!(game(&guest).choices, game(&host).choices);
  assert_eq!(guest.data.history, history);

  everyone_hears(&mut host, &mut guest);
  assert_eq!(game(&guest).phase, Phase::Playing);
  heard(&mut host, 2.0);
  let place = right_place(&host);
  let said = answer(&mut guest, place);
  assert_eq!(
    said,
    vec![Effect::JamSend(JamOut::Answer {
      n: 1,
      choice: place as u32,
      ms: 0,
    })]
  );
  assert_eq!(game(&guest).revealed(), None);
  let effects = from_guest(&mut host, 1, place as u32, 5_000);
  assert_eq!(blinds(&effects), [&BlindWire::Answered { ids: vec![1] }]);
  assert_eq!(
    game(&host).phase,
    Phase::Playing,
    "the host has not answered"
  );
  relay(&mut guest, &effects);
  assert_eq!(game(&guest).answered, [1]);

  // Everyone who can answer has: the older Riff is not waited for.
  let effects = answer(&mut host, place);
  assert_eq!(game(&host).phase, Phase::Reveal);
  assert_eq!((line(&host, 0).score, line(&host, 1).score), (900, 750));
  assert_eq!(line(&host, 0).name, "Lea");
  assert!(game(&host).scores.iter().all(|line| line.id != 2));
  relay(&mut guest, &effects);
  assert_eq!(game(&guest).phase, Phase::Reveal);
  assert_eq!(game(&guest).revealed(), Some(place));
  assert_eq!((game(&guest).score, game(&guest).gained), (750, 750));
  let cover = game(&guest).cover.clone().unwrap();
  assert!(cover.starts_with("https://i.ytimg.com/vi/video"), "{cover}");

  let effects = heard(&mut host, 6.0);
  assert_eq!(game(&host).round, 1);
  relay(&mut guest, &effects);
  assert_eq!(game(&guest).round, 1);
  assert_eq!(
    guest.player.current.as_ref().unwrap().id.as_deref(),
    Some("blind_2")
  );
  assert_eq!(game(&guest).phase, Phase::Preparing);
  everyone_hears(&mut host, &mut guest);
  assert_eq!(game(&guest).phase, Phase::Playing);

  let effects = host.update(Message::BlindTest(BlindMessage::Stop));
  assert!(matches!(blinds(&effects)[..], [BlindWire::End { .. }]));
  relay(&mut guest, &effects);
  assert_eq!(game(&guest).phase, Phase::Finished);
  assert_eq!(game(&guest).score, 750);
  assert_eq!(game(&guest).scores.len(), 2);
  assert_eq!(guest.data.history, history);
}

#[test]
fn hostile_answers_change_nothing() {
  let (mut host, _) = host();
  sound(&mut host);
  heard(&mut host, 1.0);
  let right = right_place(&host) as u32;
  let wrong = (right + 1) % 4;
  for (n, choice) in [
    (2, right),
    (0, right),
    (u32::MAX, right),
    (1, 9),
    (1, u32::MAX),
  ] {
    assert!(
      from_guest(&mut host, n, choice, 0).is_empty(),
      "{n} {choice}"
    );
  }
  // A stranger, and the older Riff which cannot answer.
  for from in [2, 7, 0] {
    let effects = event(
      &mut host,
      JamEvent::GuestAnswer {
        from: if from == 0 { u32::MAX } else { from },
        n: 1,
        choice: right,
        ms: 0,
      },
    );
    assert!(effects.is_empty(), "{effects:?}");
  }
  assert!(game(&host).answered.is_empty());
  from_guest(&mut host, 1, right, u64::MAX);
  assert!(
    from_guest(&mut host, 1, wrong, 0).is_empty(),
    "the first one counts"
  );
  answer(&mut host, wrong as usize);
  assert_eq!(game(&host).phase, Phase::Reveal);
  // The slowest a right answer can be.
  assert_eq!((line(&host, 1).score, line(&host, 0).score), (500, 0));
  assert!(from_guest(&mut host, 1, right, 0).is_empty(), "revealed");
}

#[test]
fn a_silent_player_is_waited_for_one_second_past_the_extract() {
  let (mut host, _) = host();
  sound(&mut host);
  answer(&mut host, 0);
  heard(&mut host, 10.5);
  assert_eq!(game(&host).phase, Phase::Playing);
  heard(&mut host, 11.0);
  assert_eq!(game(&host).phase, Phase::Reveal);
  assert_eq!(line(&host, 1).score, 0);
}

#[test]
fn a_player_who_leaves_is_no_longer_waited_for() {
  let (mut host, _) = host();
  sound(&mut host);
  answer(&mut host, 0);
  let mut left = participants();
  left.remove(1);
  let effects = event(&mut host, JamEvent::Participants(left));
  assert_eq!(game(&host).phase, Phase::Reveal);
  assert!(matches!(blinds(&effects)[..], [BlindWire::Reveal { .. }]));
}

#[test]
fn a_guest_who_arrives_mid_game_never_has_the_track_unmasked() {
  let (mut host, mut effects) = host();
  effects.extend(sound(&mut host));
  let playback = state_of(&effects).unwrap();
  // The welcome comes before the stored messages of the game.
  let mut guest = joined(playback);
  let current = guest.player.current.clone().unwrap();
  assert_eq!(current.id.as_deref(), Some("blind_1"));
  // Only what the guest played before joining.
  assert_eq!(guest.data.history.len(), 1);
  assert_eq!(guest.data.history[0].title.as_deref(), Some("Before"));
  assert!(game(&guest).choices.is_empty());
  relay(&mut guest, &effects[..]);
  assert_eq!(game(&guest).choices, game(&host).choices);
  assert_eq!(game(&guest).total(), 6);
  loaded(&mut guest);
  let start = game(&guest).start.as_secs_f64();
  position(&mut guest, start + 4.0);
  position(&mut guest, start + 6.0);
  let said = answer(&mut guest, 0);
  assert!(
    matches!(
      said[..],
      [Effect::JamSend(JamOut::Answer { ms: 2_000, .. })]
    ),
    "timed from the first sound they heard: {said:?}"
  );
}

#[test]
fn during_a_game_the_host_refuses_guests_who_move_the_extract() {
  let (mut host, _) = host();
  sound(&mut host);
  let current = host.player.current.clone();
  for (id, op) in [
    (1, Op::Next { from: None }),
    (2, Op::Prev { from: None }),
    (3, Op::Seek { pos_ms: 0 }),
    (4, Op::PlayNow { tracks: Vec::new() }),
    (5, Op::PlayEntry { uid: 1 }),
  ] {
    let effects = event(&mut host, JamEvent::GuestOp { from: 1, id, op });
    assert!(
      matches!(effects[..], [Effect::JamSend(JamOut::Reject { to: 1, .. })]),
      "{effects:?}"
    );
  }
  assert_eq!(host.player.current, current);
  // Pause works, and the queue stays editable.
  event(
    &mut host,
    JamEvent::GuestOp {
      from: 1,
      id: 6,
      op: Op::Pause,
    },
  );
  assert!(!host.playback.is_playing && host.blind_active());
  event(
    &mut host,
    JamEvent::GuestOp {
      from: 1,
      id: 7,
      op: Op::Clear,
    },
  );
  assert!(host.player.queue.is_empty() && host.blind_active());
}

#[test]
fn a_guest_asks_for_nothing_the_host_would_refuse() {
  let (mut host, effects) = host();
  let mut guest = joined(PlaybackState::default());
  relay(&mut guest, &effects);
  everyone_hears(&mut host, &mut guest);
  for message in [
    crate::ui::PlayerMessage::Next,
    crate::ui::PlayerMessage::Prev,
    crate::ui::PlayerMessage::SeekBy(5.0),
  ] {
    let effects = guest.update(Message::Player(message));
    assert!(
      matches!(&effects[..], [Effect::Toast(text, _)] if text == UNAVAILABLE),
      "{effects:?}"
    );
  }
  // Nor do they start a game of their own.
  let effects = start(&mut guest);
  assert!(game(&guest).guest, "{effects:?}");
}

#[test]
fn the_host_plays_on_where_it_was_after_the_game() {
  let mut host = hosting(listening(6));
  start(&mut host);
  sound(&mut host);
  blind(&mut host, BlindMessage::Stop);
  let at = host.playback.position;
  assert_eq!(at, Duration::from_secs(42));
  let effects = host.update(Message::Player(crate::ui::PlayerMessage::TogglePlay));
  assert_eq!(resolved_track(&effects).unwrap().1, at);
  sound(&mut host);
  assert!(host.playback.is_playing);
}

#[test]
fn the_end_of_the_jam_ends_the_game_on_both_sides() {
  let mut host = hosting(listening(6));
  let mut guest = joined(PlaybackState::default());
  let before = host.player.current.clone();
  let effects = start(&mut host);
  relay(&mut guest, &effects);
  sound(&mut host);
  host.update(Message::Jam(JamMessage::Leave));
  event(&mut host, JamEvent::Ended(EndCause::Stopped));
  assert!(!host.blind_active());
  assert_eq!(host.player.current, before);
  event(&mut guest, JamEvent::Ended(EndCause::HostEnded));
  assert!(!guest.blind_active());
  // The queue and the track from before the jam.
  let own = guest.player.current.as_ref().unwrap();
  assert_eq!(own.title.as_deref(), Some("Before"));
  assert!(guest.player.play_history.iter().all(|t| !is_masked(t)));
}

#[test]
fn the_guests_hear_of_an_extract_once_its_video_is_known() {
  let tracks = (0..6)
    .map(|n| Track {
      id: None,
      ..track(n)
    })
    .collect();
  let mut host = hosting(app_with(tracks));
  let effects = start(&mut host);
  assert!(blinds(&effects).is_empty() && state_of(&effects).is_none());
  let (game_id, index) = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::BlindLookup { game, index, .. } => Some((*game, *index)),
      _ => None,
    })
    .unwrap();
  let effects = host.update(Message::BlindTest(BlindMessage::Found {
    game: game_id,
    index,
    video: Some("abcdefghijk".to_string()),
  }));
  assert!(matches!(
    blinds(&effects)[..],
    [BlindWire::Round { n: 1, .. }]
  ));
  assert_eq!(
    state_of(&effects)
      .unwrap()
      .current
      .unwrap()
      .track
      .id
      .as_deref(),
    Some("abcdefghijk")
  );
  resolved(&mut host, Ok(()));
}

#[test]
fn local_files_are_never_part_of_the_game_of_a_jam() {
  let tracks = (0..8)
    .map(|n| {
      let mut track = track(n);
      if n < 4 {
        track.platform = Some("local".to_string());
        track.path = Some(format!("/music/{n}.mp3"));
      }
      track
    })
    .collect();
  let mut host = hosting(app_with(tracks));
  let effects = start(&mut host);
  assert_eq!(game(&host).total(), 4);
  let sent = state_of(&effects).unwrap().current.unwrap();
  assert_eq!(
    sent.track.url.map(|url| url.starts_with("https://")),
    Some(true)
  );
}

#[test]
fn what_an_older_riff_says_is_still_read_and_it_can_still_read_the_host() {
  let hello = br#"{"v":2,"t":"hello","room":"00","name":"Old","app":"riff-rs/1"}"#;
  assert_eq!(
    protocol::decode::<ClientMsg>(hello).unwrap(),
    ClientMsg::Hello {
      room: "00".into(),
      name: "Old".into(),
      app: "riff-rs/1".into(),
      blind: false,
    }
  );
  let listed = br#"{"v":2,"t":"participants","list":[{"id":0,"name":"Old","host":true}]}"#;
  assert!(matches!(
    protocol::decode::<HostMsg>(listed).unwrap(),
    HostMsg::Participants { list } if !list[0].blind
  ));
  let current = br#"{"uid":1,"track":{"platform":"ytmusic","id":"abcdefghijk"}}"#;
  assert_eq!(
    serde_json::from_slice::<protocol::Current>(current)
      .unwrap()
      .blind,
    None
  );
  // A kind of message of a later version.
  let later = br#"{"v":2,"t":"blind","kind":"bonus","worth":3}"#;
  assert_eq!(
    protocol::decode::<HostMsg>(later).unwrap(),
    HostMsg::Blind(BlindWire::Unknown)
  );
}

#[test]
fn a_hostile_host_is_bounded_and_cleaned() {
  let choice = |title: &str| BlindChoice {
    title: title.to_string(),
    artist: "x\u{202E}\n".repeat(2000),
  };
  let round = |n, total, choices: Vec<BlindChoice>| BlindWire::Round {
    n,
    total,
    start_ms: u64::MAX,
    choices,
  };
  let four = || vec![choice("a"), choice("b"), choice("c"), choice("d")];
  for refused in [
    round(0, 10, four()),
    round(11, 10, four()),
    round(1, 51, four()),
    round(1, 10, four()[..3].to_vec()),
    round(
      1,
      10,
      vec![choice("\n"), choice("b"), choice("c"), choice("d")],
    ),
    BlindWire::Reveal {
      n: 1,
      correct: 4,
      cover: None,
      scores: Vec::new(),
      next: None,
    },
    BlindWire::Unknown,
  ] {
    assert_eq!(refused.clone().sanitized(), None, "{refused:?}");
  }
  let Some(BlindWire::Round {
    start_ms, choices, ..
  }) = round(1, 10, four()).sanitized()
  else {
    panic!("a sound round is kept");
  };
  assert!(start_ms <= 86_400_000);
  assert!(choices[0].artist.chars().count() <= MAX_TEXT_CHARS && !choices[0].artist.contains('\n'));
  let scores = vec![
    BlindScore {
      id: 1,
      name: "n\u{202E}".repeat(500),
      score: u32::MAX,
      gained: u32::MAX,
    };
    100
  ];
  let Some(BlindWire::Reveal {
    cover,
    scores,
    next,
    ..
  }) = (BlindWire::Reveal {
    n: 1,
    correct: 3,
    cover: Some("file:///etc/passwd".to_string()),
    scores,
    next: Some("../../x".to_string()),
  })
  .sanitized()
  else {
    panic!("kept");
  };
  assert_eq!((cover, next), (None, None));
  assert!(scores.len() == MAX_PARTICIPANTS && scores[0].name.chars().count() <= MAX_NAME_CHARS);
}

#[test]
fn a_guest_left_on_the_masked_track_hears_no_listen() {
  let (mut host, effects) = host();
  let mut guest = joined(state_of(&effects).unwrap());
  relay(&mut guest, &effects);
  everyone_hears(&mut host, &mut guest);
  let told = guest.told.clone();
  // The game is over, the track that follows it is late.
  let end = BlindWire::End { scores: Vec::new() };
  event(&mut guest, JamEvent::Blind(end));
  assert!(!guest.blind_active());
  for second in 100..=140 {
    position(&mut guest, f64::from(second));
  }
  assert_eq!(guest.told, told);
  assert!(guest.stats.tracks.is_empty());
}

#[test]
fn the_host_of_a_jam_prepares_the_next_extract() {
  let (mut app, _) = host();
  resolved(&mut app, Ok(()));
  assert!(prepared(&sound(&mut app)).is_some());
}
