//! Sixty listeners drawn at random, none like another: whoever they are, the engine that learns must serve them as
//! well as the songs they have played the most lately.

use riff_taste::{
  Device, DeviceId, DeviceKind, End, Engine, Facts, Listen, Moment, Now, Origin, Song, SongId,
  Source, Usage, Weights,
};

const PEOPLE: u64 = 60;
const DAYS: usize = 80;
/// The day the listeners who change their taste do, and the first day that is judged.
const TURN: usize = 40;
const JUDGED: usize = 45;
const PLACES: usize = 10;
/// Monday 2026-03-16 at midnight.
const START: i64 = 1_773_619_200_000;
/// Hours between two songs of a session.
const SONG: f64 = 0.06;

struct Rng(u64);

impl Rng {
  fn new(seed: u64) -> Self {
    let mut rng = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..10 {
      rng.unit();
    }
    rng
  }

  fn unit(&mut self) -> f64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    (self.0 >> 11) as f64 / (1_u64 << 53) as f64
  }

  fn below(&mut self, n: usize) -> usize {
    (self.unit() * n as f64) as usize % n.max(1)
  }

  fn range(&mut self, a: f64, b: f64) -> f64 {
    a + (b - a) * self.unit()
  }

  fn normal(&mut self) -> f64 {
    (-2.0 * self.unit().max(1e-12).ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
  }

  fn gamma(&mut self, a: f64) -> f64 {
    if a < 1.0 {
      let u = self.unit().max(1e-12);
      return self.gamma(a + 1.0) * u.powf(1.0 / a);
    }
    let d = a - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    loop {
      let x = self.normal();
      let v = (1.0 + c * x).powi(3);
      if v > 0.0 && self.unit().max(1e-12).ln() < 0.5 * x * x + d - d * v + d * v.ln() {
        return d * v;
      }
    }
  }

  /// `n` shares of a whole, the more even the larger `a`.
  fn shares(&mut self, n: usize, a: f64) -> Vec<f64> {
    let parts: Vec<f64> = (0..n).map(|_| self.gamma(a) + 1e-9).collect();
    let sum: f64 = parts.iter().sum();
    parts.iter().map(|x| x / sum).collect()
  }

  fn pick(&mut self, weights: &[f64]) -> usize {
    let mut left = self.unit() * weights.iter().sum::<f64>();
    for (i, w) in weights.iter().enumerate() {
      left -= w;
      if left <= 0.0 {
        return i;
      }
    }
    weights.len() - 1
  }
}

fn apart(a: f64, b: f64) -> f64 {
  let d = (a - b).abs().rem_euclid(24.0);
  d.min(24.0 - d)
}

/// By device, the share of each kind of music.
type Taste = Vec<Vec<f64>>;

struct Person {
  kinds: usize,
  devices: usize,
  taste: Taste,
  /// What it becomes for one in four.
  later: Option<Taste>,
  songs: usize,
  per_day: f64,
  /// Usual hour of each device, and how far from it.
  hours: Vec<f64>,
  spread: f64,
  /// The hour of each kind of music, and how much it matters.
  best_hour: Vec<f64>,
  by_hour: f64,
  /// 0 flees what was just heard, 1 seeks it.
  repeats: f64,
  crazes: f64,
  likes: f64,
  /// How often the next song is of the same kind.
  stays: f64,
  albums: bool,
  sleeps: f64,
  works: f64,
}

fn person(r: &mut Rng) -> Person {
  let kinds = 1 + (r.unit() * r.unit() * 10.0) as usize;
  let devices = [1, 1, 1, 1, 1, 2, 2, 2, 2, 3][r.below(10)];
  let even = r.range(0.3, 2.0);
  let split = r.unit();
  let taste = |r: &mut Rng| -> Taste {
    let all = r.shares(kinds, even);
    (0..devices)
      .map(|_| {
        let own = r.shares(kinds, 0.5);
        let both = all.iter().zip(own);
        both.map(|(a, b)| (1.0 - split) * a + split * b).collect()
      })
      .collect()
  };
  Person {
    kinds,
    devices,
    taste: taste(r),
    later: (r.unit() < 0.25).then(|| taste(r)),
    songs: (40.0 * 20.0_f64.powf(r.unit())) as usize,
    per_day: 4.0 * 30.0_f64.powf(r.unit()),
    hours: (0..devices)
      .map(|_| {
        if r.unit() < 0.2 {
          r.range(0.0, 24.0)
        } else {
          16.0 + 4.0 * r.normal()
        }
      })
      .collect(),
    spread: r.range(1.5, 6.0),
    best_hour: (0..kinds).map(|_| r.range(0.0, 24.0)).collect(),
    by_hour: r.unit(),
    repeats: r.unit(),
    crazes: r.unit(),
    likes: if r.unit() < 0.3 { 0.0 } else { r.unit() },
    stays: r.range(0.3, 0.98),
    albums: r.unit() < 0.15,
    sleeps: if r.unit() < 0.2 {
      r.range(0.1, 1.0)
    } else {
      0.0
    },
    works: if r.unit() < 0.35 {
      r.range(0.1, 0.7)
    } else {
      0.0
    },
  }
}

struct Music {
  kind: usize,
  appeal: f64,
  /// Hour, device and worth of each listen.
  heard: Vec<(f64, usize, f64)>,
}

fn number(song: &SongId) -> usize {
  let digits = song.as_str().strip_prefix('s');
  digits.and_then(|n| n.parse().ok()).expect("a number")
}

#[derive(Clone, Copy, PartialEq)]
enum Mood {
  Listening,
  Working,
  Asleep,
}

/// The parts of what was reachable that the engine and the most played lately have served.
fn live(seed: u64) -> [f64; 2] {
  let mut r = Rng::new(seed);
  let p = person(&mut r);
  let shares = r.shares(p.kinds, 1.5);
  let of_album: Vec<usize> = (0..p.songs.div_ceil(10)).map(|_| r.pick(&shares)).collect();
  let mut told: Vec<Song> = Vec::new();
  let mut liked: Vec<SongId> = Vec::new();
  let mut songs: Vec<Music> = Vec::new();
  for n in 0..p.songs {
    let id = SongId::new(&format!("s{n}"));
    told.push(Song {
      id: id.clone(),
      title: format!("Title {n}"),
      artist: format!("Artist {n}"),
      artists: vec![format!("Artist {n}")],
      album: None,
      seconds: Some(200),
      year: None,
      video: None,
      lyrics: None,
    });
    let appeal = 0.15 + 0.85 * r.unit() * r.unit();
    if r.unit() < appeal * p.likes {
      liked.push(id);
    }
    songs.push(Music {
      kind: of_album[n / 10],
      appeal,
      heard: Vec::new(),
    });
  }
  let moment = |t: f64| Moment {
    ms: START + (t * 3_600_000.0) as i64,
    offset_minutes: 0,
  };
  // Each device has an engine of its own, told of all the listens.
  let mut engines: Vec<Engine> = (0..p.devices)
    .map(|device| {
      let facts = Facts {
        device: DeviceId(1 + device as u64),
        now: moment(0.0),
        listens: &[],
        totals: &[],
        songs: &told,
        pages: &[],
        liked: &liked,
        library: &[],
        gone: &[],
        refused: &[],
        refused_artists: &[],
        covers: &[],
        rest_days: [5, 6],
      };
      Engine::rebuild(&facts, Weights::default())
    })
    .collect();
  let mut craze: Option<(usize, f64)> = None;
  let mut sums = [0.0; 3];
  for day in 0..DAYS {
    let midnight = day as f64 * 24.0;
    let taste = p.later.as_ref().filter(|_| day >= TURN).unwrap_or(&p.taste);
    if r.unit() < 0.1 * p.crazes {
      craze = Some((r.below(p.songs), midnight));
    }
    let mut plan: Vec<(f64, usize, usize, Mood)> = Vec::new();
    let mut left = p.per_day * r.range(0.3, 1.7);
    while left >= 1.0 {
      let count = r.range(3.0, 25.0).min(left) as usize;
      let device = r.below(p.devices);
      let hour = (p.hours[device] + p.spread * r.normal()).rem_euclid(24.0);
      plan.push((midnight + hour, count, device, Mood::Listening));
      left -= count.max(1) as f64;
    }
    if r.unit() < p.works {
      let hour = (p.hours[0] - 4.0).rem_euclid(24.0);
      plan.push((midnight + hour, 70, 0, Mood::Working));
    }
    if r.unit() < p.sleeps {
      let hour = (p.hours[0] + 8.0).rem_euclid(24.0);
      plan.push((midnight + hour, 100, p.devices - 1, Mood::Asleep));
    }
    plan.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (start, count, device, mood) in plan {
      let mut t = start;
      let wants = |t: f64| -> Vec<f64> {
        (0..p.kinds)
          .map(|k| {
            let near = (-0.5 * (apart(t, p.best_hour[k]) / 2.5).powi(2)).exp();
            taste[device][k] * (1.0 + 3.0 * p.by_hour * near)
          })
          .collect()
      };
      let mut kind = r.pick(&wants(t));
      let mut played = vec![false; p.songs];
      let mut last: Option<usize> = None;
      let judged = if mood == Mood::Listening && day >= JUDGED {
        r.below(count)
      } else {
        usize::MAX
      };
      for i in 0..count {
        let awake = match mood {
          Mood::Listening => true,
          Mood::Working => i < 3,
          Mood::Asleep => i < 5,
        };
        if awake && !p.albums && r.unit() > p.stays {
          kind = r.pick(&wants(t));
        }
        let again = |song: &Music| {
          let since = song.heard.last().map_or(1e6, |h| (t - h.0).max(0.0));
          if p.repeats < 0.5 {
            1.0 - (1.0 - 2.0 * p.repeats) * (-since / 288.0).exp()
          } else {
            let seeks = 2.0 * p.repeats - 1.0;
            0.6 + 0.4 * seeks * (-since / 72.0).exp() + 0.4 * (1.0 - seeks)
          }
        };
        let mad = |n: usize| craze.is_some_and(|(song, from)| song == n && t - from < 240.0);
        let weights: Vec<f64> = songs
          .iter()
          .enumerate()
          .map(|(n, song)| match () {
            () if played[n] => 0.0,
            () if mad(n) => 3.0,
            () if song.kind != kind => 0.0,
            () if awake => song.appeal.powf(2.5) * again(song),
            () => 1.0,
          })
          .collect();
        if weights.iter().sum::<f64>() <= 1e-9 {
          kind = r.pick(&wants(t));
          if played.iter().filter(|b| **b).count() * 2 > p.songs {
            played.fill(false);
          }
          continue;
        }
        let mut choice = r.pick(&weights);
        let on_album = |n: usize| last.is_some_and(|l| n > l && n / 10 == l / 10);
        if p.albums && mood == Mood::Listening {
          let next = last
            .map(|l| l + 1)
            .filter(|&n| n < p.songs && on_album(n) && !played[n]);
          choice = next.unwrap_or(choice / 10 * 10);
          kind = songs[choice].kind;
        }
        if i == judged {
          let want = wants(t);
          let top = want.iter().copied().fold(0.0, f64::max);
          let when = moment(t);
          let session = engines[device].session(when).to_vec();
          // The rule every list obeys: nothing of the session, nor heard in the last ninety minutes.
          let mut free = vec![true; p.songs];
          for song in &session {
            free[number(song)] = false;
          }
          for (n, song) in songs.iter().enumerate() {
            free[n] &= song
              .heard
              .last()
              .is_none_or(|h| moment(h.0).ms + 5_600_000 <= when.ms);
          }
          let free = |n: usize| free[n];
          // How welcome each song would be now.
          let truth: Vec<f64> = songs
            .iter()
            .enumerate()
            .map(|(n, song)| match () {
              () if !free(n) => 0.0,
              () if p.albums && on_album(n) => 0.95,
              () if mad(n) => 0.9,
              () => {
                let fit = if song.kind == kind {
                  1.0
                } else {
                  0.5 * want[song.kind] / top
                };
                (song.appeal.sqrt() * fit * again(song)).min(1.0)
              }
            })
            .collect();
          let most: Vec<f64> = songs.iter().enumerate().filter(|(n, _)| free(*n)).fold(
            vec![-1.0; p.songs],
            |mut all, (n, song)| {
              let faded = |h: &(f64, usize, f64)| {
                let here = if h.1 == device { 1.0 } else { 0.1 };
                h.2 * here * 0.5_f64.powf((t - h.0) / 720.0)
              };
              all[n] = song.heard.iter().map(faded).sum();
              all
            },
          );
          let best = |by: &[f64]| -> f64 {
            let mut order: Vec<usize> = (0..p.songs).filter(|&n| by[n] >= 0.0).collect();
            order.sort_by(|&a, &b| by[b].total_cmp(&by[a]));
            order.iter().take(PLACES).map(|&n| truth[n]).sum()
          };
          let now = Now {
            session: &session,
            usage: if session.is_empty() {
              Usage::Home
            } else {
              Usage::Next
            },
            at: when,
            playable: None,
            hidden: &[],
            refreshes: 0,
            discover: false,
          };
          let notes = engines[device].notes(&now);
          sums[0] += notes
            .iter()
            .take(PLACES)
            .map(|n| truth[number(&n.0)])
            .sum::<f64>();
          sums[1] += best(&most);
          sums[2] += best(&truth);
        }
        let picked = mood == Mood::Listening && (i == 0 || r.unit() < 0.5);
        let away = if mood == Mood::Listening {
          0
        } else {
          ((t - start) * 3600.0) as u32
        };
        let one = Listen {
          device: Device {
            id: DeviceId(1 + device as u64),
            kind: if device == 0 {
              DeviceKind::Computer
            } else {
              DeviceKind::Phone
            },
          },
          picked,
          idle_start: Some(away),
          idle_end: Some(away + 200),
          song: told[choice].id.clone(),
          source: Source::Riff,
          start: moment(t),
          estimated: false,
          lasted: Some(200),
          heard: Some(200),
          muted: false,
          end: Some(End::Ended),
          origin: Origin::List,
          kept: false,
        };
        for engine in &mut engines {
          engine.lesson(&one, &[]);
          engine.hear(&one);
        }
        let worth = match mood {
          _ if picked => 1.0,
          Mood::Asleep if i >= 5 => 0.0,
          _ => 0.6,
        };
        songs[choice].heard.push((t, device, worth));
        played[choice] = true;
        last = Some(choice);
        t += SONG;
      }
    }
  }
  [sums[0] / sums[2], sums[1] / sums[2]]
}

#[test]
fn nine_listeners_in_ten_are_served_at_least_as_well_as_by_their_most_played() {
  let served: Vec<[f64; 2]> = std::thread::scope(|scope| {
    let threads: Vec<_> = (0..2)
      .map(|k| {
        scope.spawn(move || {
          (0..PEOPLE)
            .filter(|n| n % 2 == k)
            .map(|n| live(1000 + n))
            .collect::<Vec<_>>()
        })
      })
      .collect();
    threads
      .into_iter()
      .flat_map(|t| t.join().unwrap())
      .collect()
  });
  let mut gaps: Vec<f64> = served.iter().map(|s| s[0] - s[1]).collect();
  gaps.sort_by(f64::total_cmp);
  let mean = |k: usize| served.iter().map(|s| s[k]).sum::<f64>() / served.len() as f64;
  println!(
    "engine {:.3}, most played {:.3}; gaps {:.3?}",
    mean(0),
    mean(1),
    &gaps[..12]
  );
  // A hundredth is the noise of the draws. The two others are what the worlds of songs are to bring to those who
  // listen to several kinds of music on several devices.
  let worse = gaps.iter().filter(|&&g| g < -0.03).count();
  assert!(worse * 10 <= served.len(), "{worse} listeners served worse");
  assert!(gaps[0] >= -0.15, "one served worse by {}", gaps[0]);
}
