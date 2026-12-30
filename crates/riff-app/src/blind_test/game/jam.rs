//! The game of a jam. The host leads it and counts the points; a guest follows its messages.

use super::{BlindTest, Choice, EXTRACT, Outcome, Phase, is_masked, points, video_source};
use crate::app::{App, Effect};
use crate::jam::protocol::{
  BLIND_ANSWERS, BlindChoice, BlindScore, BlindWire, Extract, MAX_EXTRACTS, WireTrack,
};
use crate::jam::state::Phase as JamPhase;
use crate::jam::{JamOut, MAX_PARTICIPANTS};
use crate::stream::video_of;
use crate::update::{prefetch_effect, toast_effect};
use crate::user_data::Track;
use std::time::Duration;

impl App {
  /// The host of a jam that is ready: the only one who starts a game in it.
  pub(super) fn jam_hosting(&self) -> bool {
    self
      .jam
      .as_ref()
      .is_some_and(|jam| !jam.is_guest() && jam.phase == JamPhase::Live)
  }

  /// Who can answer, the host first. Empty outside a hosted jam.
  pub(super) fn blind_players(&self) -> Vec<(u32, String)> {
    let Some(jam) = self.jam.as_ref().filter(|jam| !jam.is_guest()) else {
      return Vec::new();
    };
    jam
      .participants
      .iter()
      .filter(|one| one.host || one.blind)
      .map(|one| (one.id, one.name.clone()))
      .collect()
  }

  /// Tells the host who cannot answer.
  pub(super) fn blind_older_guests(&self) -> Vec<Effect> {
    let Some(jam) = self.jam.as_ref() else {
      return Vec::new();
    };
    jam
      .participants
      .iter()
      .filter(|one| !one.host && !one.blind)
      .map(|one| {
        toast_effect(
          &self
            .i18n
            .t("{name} has an older version of Riff: they hear the extracts but can't answer")
            .replace("{name}", &one.name),
        )
      })
      .collect()
  }

  fn blind_send(message: BlindWire) -> Effect {
    Effect::JamSend(JamOut::Blind(message))
  }

  /// Host: the four answers of the extract about to sound, once.
  pub(super) fn blind_announce(&mut self) -> Option<Effect> {
    if !self.jam_hosting() {
      return None;
    }
    let game = self.blind.as_mut()?;
    if game.announced {
      return None;
    }
    game.announced = true;
    Some(Self::blind_send(BlindWire::Round {
      n: game.round as u32 + 1,
      total: game.total() as u32,
      start_ms: u64::try_from(game.start.as_millis()).unwrap_or(0),
      choices: game
        .choices
        .iter()
        .map(|choice| BlindChoice {
          title: choice.title.clone(),
          artist: choice.artist.clone(),
        })
        .collect(),
    }))
  }

  /// Host: one answer per player and extract, the first.
  pub(super) fn blind_record(&mut self, from: u32, choice: usize, after: Duration) -> Vec<Effect> {
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    if game.answers.contains_key(&from) {
      return Vec::new();
    }
    game.answers.insert(from, (choice, after.min(EXTRACT)));
    game.answered.push(from);
    let mut effects = vec![Self::blind_send(BlindWire::Answered {
      ids: game.answered.clone(),
    })];
    effects.extend(self.blind_check_answered());
    effects
  }

  /// Host: the answer is shown as soon as everyone still there has given theirs.
  pub(crate) fn blind_check_answered(&mut self) -> Vec<Effect> {
    let players = self.blind_players();
    let due = self.blind.as_ref().is_some_and(|game| {
      !game.guest
        && matches!(game.phase, Phase::Preparing | Phase::Playing)
        && !players.is_empty()
        && players.iter().all(|(id, _)| game.answers.contains_key(id))
    });
    if due {
      self.blind_reveal(self.playback.position)
    } else {
      Vec::new()
    }
  }

  /// Host: an answer from the network. Another extract, an unknown place or a stranger: ignored.
  pub(crate) fn blind_answer_from(
    &mut self,
    from: u32,
    n: u32,
    choice: u32,
    ms: u64,
  ) -> Vec<Effect> {
    let known = self.blind_players().iter().any(|(id, _)| *id == from);
    let choice = choice as usize;
    let expected = self.blind.as_ref().is_some_and(|game| {
      !game.guest
        && game.announced
        && matches!(game.phase, Phase::Preparing | Phase::Playing)
        && u32::try_from(game.round + 1) == Ok(n)
        && choice < game.choices.len()
    });
    if !known || !expected {
      return Vec::new();
    }
    self.blind_record(from, choice, Duration::from_millis(ms))
  }

  /// Host, at the reveal: counts every player and sends the ranking.
  pub(super) fn blind_rank(&mut self, players: Vec<(u32, String)>) -> Vec<Effect> {
    let next = self.blind_next_video();
    let cover = self.blind_wire_cover();
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    for line in &mut game.scores {
      line.gained = 0;
    }
    for (id, name) in &players {
      let (id, name) = (*id, name.clone());
      let gained = game.answers.get(&id).map_or(0, |&(choice, after)| {
        points(Some(choice) == game.right, after)
      });
      match game.scores.iter_mut().find(|line| line.id == id) {
        Some(line) => {
          line.score = line.score.saturating_add(gained);
          line.gained = gained;
        }
        None => game.scores.push(BlindScore {
          id,
          name,
          score: gained,
          gained,
        }),
      }
    }
    game
      .scores
      .sort_by(|a, b| b.score.cmp(&a.score).then(a.id.cmp(&b.id)));
    // Guests who left make room for those who are there.
    while game.scores.len() > MAX_PARTICIPANTS {
      let gone = game
        .scores
        .iter()
        .rposition(|line| players.iter().all(|(id, _)| *id != line.id));
      let Some(gone) = gone else {
        game.scores.truncate(MAX_PARTICIPANTS);
        break;
      };
      game.scores.remove(gone);
    }
    let Some(correct) = game.right else {
      return Vec::new();
    };
    vec![Self::blind_send(BlindWire::Reveal {
      n: game.round as u32 + 1,
      correct: correct as u32,
      cover,
      scores: game.scores.clone(),
      next,
    })]
  }

  /// Video of the extract after this one, once known.
  fn blind_next_video(&self) -> Option<String> {
    let game = self.blind.as_ref()?;
    let index = *game.plan.get(game.round + 1)?;
    match game.sources.get(&index) {
      Some(super::Source::Ready(source)) => source.id.clone(),
      Some(_) => None,
      None => video_of(game.track(index)?, &self.data.platform),
    }
  }

  /// Cover of the right answer as sent to the others: an image of a music service, never a path of this computer.
  fn blind_wire_cover(&self) -> Option<String> {
    let game = self.blind.as_ref()?;
    let index = game.candidate()?;
    let video = match game.sources.get(&index) {
      Some(super::Source::Ready(source)) => source.id.clone(),
      _ => video_of(game.track(index)?, &self.data.platform),
    };
    game
      .track(index)?
      .thumb_url()
      .and_then(|url| crate::images::peer_cover(&url))
      .or_else(|| video.map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")))
  }

  /// Host: the message that ends the game for the guests.
  pub(super) fn blind_end(&self) -> Option<Effect> {
    let game = self.blind.as_ref().filter(|_| self.blind_active())?;
    (!game.guest && self.jam_hosting()).then(|| {
      Self::blind_send(BlindWire::End {
        scores: game.scores.clone(),
      })
    })
  }

  /// Host: the extract as the playback state carries it: the video, and the masked names.
  pub(crate) fn blind_wire(&self) -> Option<(WireTrack, Extract)> {
    let game = self.blind.as_ref().filter(|_| self.blind_active())?;
    let current = self.player.current.as_ref().filter(|t| is_masked(t))?;
    let video = self.blind_source(current)?.0.id?;
    let track = WireTrack {
      platform: "ytmusic".to_string(),
      id: Some(video.clone()),
      url: Some(format!("https://www.youtube.com/watch?v={video}")),
      title: current.title.clone(),
      artist: current.artist.clone(),
      video: Some(video),
      ..WireTrack::default()
    };
    let extract = Extract {
      n: game.round as u32 + 1,
      total: game.total() as u32,
    };
    Some((track, extract))
  }

  /// Host: the video of the extract is still being searched for, so the guests are told nothing yet.
  pub(crate) fn blind_holds_state(&self) -> bool {
    self.blind_active() && !self.jam_is_guest() && self.blind_wire().is_none()
  }

  /// Guest: the game this app follows, made on the first message about it.
  fn blind_guest_game(&mut self, extract: Extract) -> Vec<Effect> {
    let followed = self.blind_active() && self.blind.as_ref().is_some_and(|game| game.guest);
    if followed {
      return Vec::new();
    }
    let name = self.jam.as_ref().map_or_else(String::new, |jam| {
      self
        .i18n
        .t("{name}'s Jam")
        .replace("{name}", &jam.host_name())
    });
    let id = self.next_unique();
    let mut game = BlindTest::new(id, None, name);
    game.guest = true;
    game.round = extract.n.saturating_sub(1) as usize;
    game.announced_total = extract.total as usize;
    self.blind = Some(Box::new(game));
    self.update_blind(super::BlindMessage::Show)
  }

  /// Guest: the host plays `track` as a hidden extract. Gives the masked track that takes its place.
  pub(crate) fn blind_follow(&mut self, track: &Track, extract: Extract) -> (Track, Vec<Effect>) {
    let effects = self.blind_guest_game(extract);
    let source = video_of(track, &self.data.platform)
      .map_or_else(|| super::nameless(track), |video| video_source(&video));
    let (n, total) = (extract.n as usize, extract.total as usize);
    if let Some(game) = self.blind.as_mut() {
      if game.round + 1 != n {
        game.clear_extract();
        game.choices.clear();
        game.round = n.saturating_sub(1);
      }
      game.announced_total = total;
      game.given = Some(source);
      game.given_round = Some(game.round);
    }
    (self.blind_mask(n, total), effects)
  }

  /// Guest: a message of the game, already sanitized.
  pub(crate) fn blind_received(&mut self, message: BlindWire) -> Vec<Effect> {
    match message {
      BlindWire::Round {
        n,
        total,
        start_ms,
        choices,
      } => {
        let effects = self.blind_guest_game(Extract { n, total });
        let Some(game) = self.blind.as_mut() else {
          return effects;
        };
        let choices: Vec<Choice> = choices
          .into_iter()
          .take(BLIND_ANSWERS)
          .map(|choice| Choice {
            title: choice.title,
            artist: choice.artist,
          })
          .collect();
        // Another extract, or the same number with a spare track.
        let other =
          game.round + 1 != n as usize || (!game.choices.is_empty() && game.choices != choices);
        if other {
          game.clear_extract();
          game.given_round = None;
          game.round = n.saturating_sub(1) as usize;
        }
        game.announced_total = total as usize;
        game.choices = choices;
        game.start = Duration::from_millis(start_ms);
        effects
      }
      BlindWire::Answered { ids } => {
        if let Some(game) = self.blind.as_mut().filter(|game| game.guest) {
          game.answered = ids;
        }
        Vec::new()
      }
      BlindWire::Reveal {
        n,
        correct,
        cover,
        scores,
        next,
      } => {
        let me = self.jam.as_ref().map_or(0, |jam| jam.me);
        let position = self.playback.position;
        let Some(game) = self.blind.as_mut().filter(|game| {
          game.guest
            && game.round + 1 == n as usize
            && matches!(game.phase, Phase::Preparing | Phase::Playing)
        }) else {
          return Vec::new();
        };
        game.phase = Phase::Reveal;
        game.reveal_from = position;
        game.right = Some(correct as usize);
        game.cover = cover;
        game.scores = scores;
        let mine = game.scores.iter().find(|line| line.id == me);
        game.gained = mine.map_or(0, |line| line.gained);
        game.score = mine.map_or(game.score, |line| line.score);
        if let Some(answer) = game.choices.get(correct as usize)
          // A host that reveals without end does not fill the memory.
          && game.outcomes.len() < MAX_EXTRACTS as usize
        {
          game.outcomes.push(Outcome {
            answer: answer.clone(),
            right: game.picked == Some(correct as usize),
            gained: game.gained,
          });
        }
        next
          .map(|video| {
            let quality = &self.data.audio_quality;
            prefetch_effect(&video_source(&video), &self.data.platform, quality)
          })
          .into_iter()
          .collect()
      }
      BlindWire::End { scores } => {
        let me = self.jam.as_ref().map_or(0, |jam| jam.me);
        if let Some(game) = self.blind.as_mut().filter(|game| game.guest) {
          game.phase = Phase::Finished;
          if let Some(mine) = scores.iter().find(|line| line.id == me) {
            game.score = mine.score;
          }
          game.scores = scores;
        }
        Vec::new()
      }
      BlindWire::Unknown => Vec::new(),
    }
  }
}

#[cfg(test)]
#[path = "jam_tests.rs"]
mod tests;
