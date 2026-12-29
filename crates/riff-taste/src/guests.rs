//! Songs another service proposes, sorted here: where it put them, how much their artist was heard, and what their
//! world takes of this device at this hour. The same gate and the same caps as the other lists, and no place filled
//! past them: what does not fit is left to the reserve.

use crate::card::NONE;
use crate::engine::Engine;
use crate::facts::{Now, Pick, Why};
use crate::list::{Caps, Gate, Ranked, Taken};
use crate::song::SongId;
use std::collections::BTreeSet;

/// Proposals looked at.
const OFFERED: usize = 200;
/// Rank a proposal is damped by: the tenth is worth half of the first.
const DAMPING: f64 = 8.0;

impl Engine {
  /// The songs of `offered`, the first proposed first, for `places` places, best first. One the engine does not know
  /// is left out.
  #[must_use]
  pub fn guests(&self, now: &Now, offered: &[SongId], places: usize) -> Vec<Pick> {
    let view = self.view(now.at);
    let at = self.moment(&view, now.at);
    let gate = Gate::new(&self.table, &view, now).of_new();
    let mut seen = BTreeSet::new();
    let mut ranked = Vec::new();
    for (rank, id) in offered.iter().take(OFFERED).enumerate() {
      let Some(group) = self.table.group_of(id) else {
        continue;
      };
      if !seen.insert(group) {
        continue;
      }
      // The video proposed, else another version of the song.
      let found = gate
        .pass(group, |info| info.id == *id)
        .or_else(|| gate.pass(group, |_| true));
      let (Some(song), Some(of)) = (found, self.table.groups.get(group as usize)) else {
        continue;
      };
      let world = self.worlds.of_new(group, of.artist);
      let month = view
        .artists
        .get(of.artist as usize)
        .filter(|_| of.artist != NONE)
        .map_or(0.0, |artist| artist.month * at.decay[1]);
      let score =
        (1.0 + month).sqrt() * (1.0 + self.worlds.share(world, &at)) / (rank as f64 + DAMPING);
      ranked.push((
        Ranked {
          score,
          tie: rank as u32,
          song,
          group,
          artist: of.artist,
        },
        world,
      ));
    }
    ranked.sort_by(|a, b| b.0.score.total_cmp(&a.0.score).then(a.0.tie.cmp(&b.0.tie)));
    let caps = Caps {
      view: &view,
      worlds: &self.worlds,
      current: None,
      places,
      at: &at,
    };
    let mut taken = Taken::default();
    ranked
      .into_iter()
      .filter_map(|(one, world)| {
        if taken.total() == places || taken.artist_full(&caps, &one) {
          return None;
        }
        if !taken.add_within(&caps, &one, world) {
          return None;
        }
        Some(Pick {
          song: self.table.songs.get(one.song as usize)?.id.clone(),
          world,
          why: Why::Guest,
        })
      })
      .collect()
  }
}
