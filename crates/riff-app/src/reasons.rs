//! What the menu of a proposed song asks and answers, "Why this song?", "Not now" and "Less like this", and what
//! "Your listening" tells of what Riff keeps of it all.

use crate::app::{App, Effect};
use crate::daily_mixes::mix_without;
use crate::now_row::{NowTaken, Reason};
use crate::player::Asked;
use crate::refusals::Refusal;
use crate::screens::Screen;
use crate::song_mixes::{FROM_ACCOUNT, FROM_LIBRARY, work_of};
use crate::taste::{FOR_YOU, HABITS, MIXES, NEXT, NOW, Row, Songs, Wanted, song_id};
use crate::ui::ListId;
use crate::undo::Undo;
use crate::user_data::{DailyMixes, SongMixes, Track};
use crate::widgets::dialog::Dialog;
use riff_taste::{Origin, Routine, Signal, SongId, Usage, Why};

/// Listens under which the hours say nothing.
const HOURS_MIN: u32 = 30;
/// Songs of each list of "Your listening".
const HABITS_SHOWN: usize = 8;
const SET_ASIDE_SHOWN: usize = 50;
/// Days within which a song was heard "these last days".
const LAST_DAYS_MS: i64 = 14 * 24 * 60 * 60 * 1000;

/// What Riff has learned, as "Your listening" shows it.
#[derive(Debug, Clone, Default)]
pub struct Learned {
  /// Listens of each hour of the day; `None` while too few to tell anything.
  pub hours: Option<[u32; 24]>,
  pub habits: Vec<(Track, Routine)>,
  pub set_aside: Vec<SetAside>,
}

/// A song turned away, and what was said of it.
#[derive(Debug, Clone)]
pub struct SetAside {
  pub id: SongId,
  pub track: Track,
  pub said: Vec<Refusal>,
}

/// What a refusal took off the screen and out of the queue, for [`App::give_back`].
#[derive(Debug, Clone)]
pub struct Taken {
  id: SongId,
  refusal: Refusal,
  now: NowTaken,
  /// The row as it was, and what it held just after.
  songs: Option<(Box<SongMixes>, Vec<String>)>,
  mixes: Option<(DailyMixes, Vec<Vec<String>>)>,
  album: Option<(Vec<Track>, Vec<String>)>,
  queue: Option<QueueTaken>,
}

#[derive(Debug, Clone)]
struct QueueTaken {
  places: Vec<(usize, Track, Asked)>,
  after: Vec<String>,
}

fn ids(tracks: &[Track], platform: &str) -> Vec<String> {
  let ids = tracks.iter().map(|track| track.canonical_id(platform));
  ids.collect()
}

fn mix_ids(mixes: &DailyMixes, platform: &str) -> Vec<Vec<String>> {
  let each = mixes.mixes.iter().map(|mix| ids(&mix.tracks, platform));
  each.collect()
}

/// Where a place of the queue with this origin was proposed, `None` if Riff did not fill it.
const fn proposed(origin: Origin) -> Option<Row> {
  match origin {
    Origin::Now => Some(NOW),
    Origin::ForYou => Some(FOR_YOU),
    Origin::Mix => Some(MIXES),
    Origin::Autoplay => Some(NEXT),
    _ => None,
  }
}

const fn sentence(reason: Reason) -> &'static str {
  match reason {
    Reason::Morning => "You often play it in the morning.",
    Reason::Afternoon => "You often play it in the afternoon.",
    Reason::Evening => "You often play it in the evening.",
    Reason::Night => "You often play it at night.",
    Reason::MorningKind => "It is the kind of song you play in the morning.",
    Reason::AfternoonKind => "It is the kind of song you play in the afternoon.",
    Reason::EveningKind => "It is the kind of song you play in the evening.",
    Reason::NightKind => "It is the kind of song you play at night.",
    Reason::Weekend => "It is one of your weekend songs.",
    Reason::Weekdays => "It is one of your weekday songs.",
    Reason::Repeat => "You have been playing it, or its artist, a lot these days.",
    Reason::Daily => "You have played it on many days lately.",
    Reason::Recent => "You have heard it these last days.",
    Reason::LeftAside => "You played it a lot, and less lately.",
    Reason::Due => "Going by how often you play it, it is time to hear it again.",
    Reason::Liked => "You liked it.",
    Reason::Good => "It suits this moment, going by what you listen to.",
  }
}

const SAME_KIND: &str = "It goes with the other songs of this mix, which you listen to together.";
const ACCOUNT: &str = "YouTube Music proposes it to your account.";
const GENERAL: &str = "Riff proposed it from what it knows of your taste.";

impl App {
  /// The row a song was proposed in, `None` for one Riff did not propose: only the former has the three entries of
  /// a proposed song. `list`: where the menu was opened, `None` on the song that plays.
  pub(crate) fn proposed_by(&self, list: Option<(ListId, usize)>) -> Option<Row> {
    if !self.settings.home_wave || self.jam.is_some() || self.blind_active() {
      return None;
    }
    match list {
      Some((ListId::Now, _)) => Some(NOW),
      Some((ListId::SongMixes, _)) => Some(FOR_YOU),
      Some((ListId::Album, _)) => self.ui.album.is_mix().then_some(MIXES),
      Some((ListId::Queue, at)) => {
        let mut place = self.player.asked_places(at, at.saturating_add(1));
        proposed(place.next()?.origin)
      }
      None => proposed(self.player.asked.origin),
      Some(_) => None,
    }
  }

  /// "Why this song?": only what the engine said, and what the figures know.
  pub(crate) fn why_dialog(&self, track: &Track, row: Row) -> Dialog {
    let key = track.canonical_id(&self.data.platform);
    let stat = self.stats.tracks.get(&key).filter(|stat| stat.plays > 0);
    let mut body = self.why_phrase(track, row);
    if let Some(stat) = stat
      && let Some(date) = self.date_of(stat.last)
    {
      let line = if stat.plays == 1 {
        self.i18n.t("Listened to once, on {date}.")
      } else {
        let line = self.i18n.t("Listened to {count} times, last on {date}.");
        line.replace("{count}", &self.i18n.number(stat.plays))
      };
      body = format!("{body}\n\n{}", line.replace("{date}", &date));
    }
    Dialog {
      title: self.i18n.t("Why this song?"),
      body,
      cancel: self.i18n.t("Close"),
      confirm: None,
    }
  }

  fn date_of(&self, ms: i64) -> Option<String> {
    let days = (ms > 0).then(|| self.clock.moment_at(ms).day(0))?;
    let since = jiff::Span::new().try_days(days).ok()?;
    let date = jiff::civil::date(1970, 1, 1).checked_add(since).ok()?;
    Some(date.to_string())
  }

  fn why_phrase(&self, track: &Track, row: Row) -> String {
    let id = song_id(track, &self.data.platform);
    let key = track.canonical_id(&self.data.platform);
    let stat = self.stats.tracks.get(&key).filter(|stat| stat.plays > 0);
    // What the figures or the likes contradict is not said.
    let by_reason = |reason| {
      let recent = |last: i64| self.clock.ms().saturating_sub(last) < LAST_DAYS_MS;
      // "Rediscover" also holds likes hardly played.
      let liked = row == MIXES
        && reason == Reason::LeftAside
        && self.data.is_favorite(track)
        && stat.is_none_or(|stat| stat.plays < 5);
      let reason = if liked { Reason::Liked } else { reason };
      let held = match reason {
        Reason::Recent => stat.is_none_or(|stat| recent(stat.last)),
        Reason::Liked => self.data.is_favorite(track),
        _ => true,
      };
      self.i18n.t(if held { sentence(reason) } else { GENERAL })
    };
    let library = || {
      let said = "It is among your songs, and you have never played it.";
      self.i18n.t(if stat.is_none() { said } else { GENERAL })
    };
    if row == NOW
      && let Some(reason) = self.ui.home.now.list.reason_of(&id)
    {
      return by_reason(reason);
    }
    match self.taste_why(row, &id) {
      Some((Why::Signal(Signal::WorldDevice), _)) if row == MIXES => self.i18n.t(SAME_KIND),
      Some((why @ Why::Signal(_), at)) => {
        by_reason(Reason::of(&why, at.hour(), self.day_off_at(at)))
      }
      Some((Why::Beside(source), _)) => self.song_named(&source).map_or_else(
        || self.i18n.t(GENERAL),
        |(title, artist)| {
          let line = self.i18n.t("It is listed next to “{title}” by {artist}.");
          line.replace("{artist}", &artist).replace("{title}", &title)
        },
      ),
      Some((Why::Library, _)) => library(),
      Some((Why::Guest, _)) => self.i18n.t(ACCOUNT),
      // The answer is gone, after a restart: the row "For you" kept the artist.
      None => {
        let because = self.data.song_mixes.as_ref().filter(|_| row == FOR_YOU);
        let because = because.and_then(|mixes| mixes.because.get(track.id.as_deref()?));
        match because.map(String::as_str) {
          Some(FROM_LIBRARY) => library(),
          Some(FROM_ACCOUNT) => self.i18n.t(ACCOUNT),
          Some(artist) if !self.data.is_artist_blocked(artist) => {
            let line = self.i18n.t("It is close to {artist}.");
            line.replace("{artist}", artist)
          }
          _ => self.i18n.t(GENERAL),
        }
      }
    }
  }

  /// "Not now" and "Less like this": the song leaves what Riff proposes at once, the one that plays goes on, and a
  /// toast offers to take it all back.
  pub(crate) fn refuse_song(&mut self, track: &Track, refusal: Refusal) -> Vec<Effect> {
    if !self.settings.home_wave {
      return Vec::new();
    }
    let platform = self.data.platform.clone();
    let id = song_id(track, &platform);
    let mut effects: Vec<Effect> = self.taste_refuse(&id, refusal).into_iter().collect();
    // Rows move: the selection and the menu name them by their place.
    self.clear_selection();
    self.close_menu();
    // Without a title and an artist, two songs may share a name and nothing else.
    let named = !track.title_text().is_empty()
      && track.artist.as_deref().is_some_and(|artist| {
        !artist.trim().is_empty() && !artist.eq_ignore_ascii_case("unknown artist")
      });
    let (same, work, on) = (id.clone(), work_of(track), platform.clone());
    // A file and a video of one song go together.
    let gone = move |other: &Track| song_id(other, &on) == same || named && work_of(other) == work;

    let now = self.now_without(&gone);
    let songs = self.data.song_mixes.as_mut();
    let songs = songs.filter(|row| row.tracks.iter().any(&gone)).map(|row| {
      let before = Box::new(row.clone());
      row.tracks.retain(|track| !gone(track));
      row.trim();
      (before, ids(&row.tracks, &platform))
    });
    let mixes = self.data.daily_mixes.as_mut();
    let mixes = mixes
      .filter(|all| all.mixes.iter().any(|mix| mix.tracks.iter().any(&gone)))
      .map(|all| {
        let before = all.clone();
        for mix in &mut all.mixes {
          mix_without(mix, &gone);
        }
        all.mixes.retain(|mix| !mix.tracks.is_empty());
        (before, mix_ids(all, &platform))
      });
    // Those that wait for the next visit were drawn before the refusal.
    let waiting = self.every_mixes().flat_map(|all| &mut all.mixes);
    waiting.for_each(|mix| mix_without(mix, &gone));
    let album = &mut self.ui.album;
    let album = (album.is_mix() && album.tracks.iter().any(&gone)).then(|| {
      let before = album.tracks.clone();
      album.tracks.retain(|track| !gone(track));
      (before, ids(&album.tracks, &platform))
    });
    if let Some(found) = &mut self.ui.autoplay_found {
      found.tracks.retain(|track| !gone(track));
    }
    // Nothing left of it: asked again at the end of the list.
    self
      .ui
      .autoplay_found
      .take_if(|found| found.tracks.is_empty());
    let queue = self.take_from_queue(&gone);

    let message = self.i18n.t(match refusal {
      Refusal::NotNow(_) => "Not proposed at this time of day for 30 days",
      Refusal::Less => "Less like this for 30 days",
    });
    if songs.is_some() || mixes.is_some() {
      effects.push(self.data_changed());
    }
    let taken = Taken {
      id,
      refusal,
      now,
      songs,
      mixes,
      album,
      queue,
    };
    effects.extend(self.offer_undo(Undo::Refusal(Box::new(taken)), &message));
    effects
  }

  /// The places to come that Riff filled and that hold the song.
  fn take_from_queue(&mut self, gone: &impl Fn(&Track) -> bool) -> Option<QueueTaken> {
    if self.jam.is_some() || self.blind_active() {
      return None;
    }
    let player = &self.player;
    let next = player.index.map_or(0, |index| index.saturating_add(1));
    let start = next.saturating_add(player.pending_manual());
    let waiting = player.queue.get(start..)?.iter();
    let places: Vec<(usize, Track, Asked)> = (start..)
      .zip(waiting.zip(player.asked_places(start, player.queue.len())))
      .filter(|(_, (track, asked))| proposed(asked.origin).is_some() && gone(track))
      .map(|(at, (track, asked))| (at, track.clone(), asked))
      .collect();
    if places.is_empty() {
      return None;
    }
    let indices: Vec<usize> = places.iter().map(|place| place.0).collect();
    self.player.remove_from_queue(&indices);
    Some(QueueTaken {
      places,
      after: ids(&self.player.queue, &self.data.platform),
    })
  }

  /// A queue left as it was takes each song back at its place, another one at its end.
  fn put_in_queue(&mut self, taken: QueueTaken) {
    if self.jam.is_some() || self.blind_active() {
      return;
    }
    let unchanged = ids(&self.player.queue, &self.data.platform) == taken.after;
    // A queue emptied since wants nothing back.
    if !unchanged && self.player.queue.is_empty() {
      return;
    }
    let current = self.player.index;
    let len = self.player.queue.len();
    let mut asked: Vec<Asked> = self.player.asked_places(0, len).collect();
    let mut late = Vec::new();
    for (at, track, own) in taken.places {
      if unchanged && current.is_none_or(|index| at > index) && at <= asked.len() {
        self.player.insert_at(at, vec![track]);
        asked.insert(at, own);
      } else {
        late.push((track, own));
      }
    }
    self.player.restore_asked(asked);
    self.player.put_back(late);
  }

  /// "Undo" of a refusal: it is forgotten, and each row is as it was unless something replaced it since.
  pub(crate) fn give_back(&mut self, taken: Taken) -> Vec<Effect> {
    let effects = self.taste_forgive(&taken.id, taken.refusal);
    self.now_give_back(taken.now);
    let platform = &self.data.platform;
    if let Some((before, after)) = taken.songs
      && let Some(row) = &mut self.data.song_mixes
      && (row.day.as_ref(), row.refresh) == (before.day.as_ref(), before.refresh)
      && ids(&row.tracks, platform) == after
    {
      *row = *before;
    }
    if let Some((before, after)) = taken.mixes
      && let Some(all) = &mut self.data.daily_mixes
      && all.day == before.day
      && mix_ids(all, platform) == after
    {
      *all = before;
    }
    if let Some((before, after)) = taken.album
      && self.ui.album.is_mix()
      && ids(&self.ui.album.tracks, platform) == after
    {
      self.ui.album.tracks = before;
    }
    if let Some(queue) = taken.queue {
      self.put_in_queue(queue);
    }
    if self.screen == Screen::Listening {
      self.refresh_learned();
    }
    effects.into_iter().collect()
  }

  /// "Propose again" on "Your listening".
  pub(crate) fn propose_again(&mut self, id: &SongId) -> Vec<Effect> {
    let effects = self.taste_forget_refusals(id);
    self.refresh_learned();
    effects.into_iter().collect()
  }

  /// The page opens: the engine is asked for the habits.
  pub(crate) fn ask_habits(&mut self) {
    // More than shown: some may be blocked, turned away or gone.
    self.ask_taste(
      HABITS,
      Wanted {
        places: 2 * HABITS_SHOWN,
        usage: Usage::Home,
        songs: Songs::Habits,
        hidden: Vec::new(),
        discover: false,
        draw: 0,
      },
    );
  }

  /// What "Your listening" tells under its lists, computed here and never in `view`.
  pub(crate) fn refresh_learned(&mut self) {
    let mut hours = [0_u32; 24];
    let sure = self.journal.log.listens().iter();
    for listen in sure.filter(|listen| !listen.estimated) {
      if let Some(count) = hours.get_mut(usize::from(listen.start.hour())) {
        *count = count.saturating_add(1);
      }
    }
    let total = hours.iter().fold(0_u32, |all, &n| all.saturating_add(n));

    let said = self.taste_refusals();
    let refused: Vec<&SongId> = said.iter().map(|one| &one.0).collect();
    let set_aside = said
      .iter()
      .zip(self.tracks_of_songs(&refused))
      .filter_map(|((id, said), track)| {
        Some(SetAside {
          id: id.clone(),
          track: track?,
          said: said.clone(),
        })
      })
      .take(SET_ASIDE_SHOWN)
      .collect();

    let told = self.taste_habits();
    let songs: Vec<&SongId> = told.iter().map(|one| &one.0).collect();
    let habits = told
      .iter()
      .zip(self.tracks_of_songs(&songs))
      .filter(|((id, _), _)| !refused.contains(&id))
      .filter_map(|(&(_, routine), track)| Some((track?, routine)))
      .filter(|(track, _)| !self.data.is_blocked(track))
      .take(HABITS_SHOWN)
      .collect();

    self.ui.listening.learned = Learned {
      hours: (total >= HOURS_MIN).then_some(hours),
      habits,
      set_aside,
    };
  }
}

#[cfg(test)]
#[path = "reasons_tests.rs"]
mod tests;
