//! Silence encoders leave at the ends of a track, cut by level where the container gives no count.

use std::time::Duration;

/// Level under which a sample counts as silence.
pub(crate) const SILENCE: f32 = 0.001;
/// Longest cut at each end: a silence that belongs to the work loses no more.
const MAX_CUT: Duration = Duration::from_millis(60);

/// Holds back the quiet end of a stream of stereo blocks, and cuts its quiet beginning.
pub(crate) struct Edges {
  /// Samples the end may lose.
  limit: usize,
  /// Samples the beginning may still lose.
  head: usize,
  held: Vec<f32>,
}

fn quiet(frame: &[f32; 2]) -> bool {
  frame.iter().all(|sample| sample.abs() < SILENCE)
}

impl Edges {
  pub(crate) fn new(sample_rate: u32, cut_head: bool, cut_end: bool) -> Self {
    let longest = (MAX_CUT.as_secs_f64() * f64::from(sample_rate)) as usize * 2;
    Self {
      limit: if cut_end { longest } else { 0 },
      head: if cut_head { longest } else { 0 },
      held: Vec::new(),
    }
  }

  /// Turns the next decoded block into what can be played. Returns the frames cut before it and those held back
  /// earlier that now come first.
  pub(crate) fn pass(&mut self, block: &mut Vec<f32>) -> (usize, usize) {
    let mut cut = 0;
    if self.head > 0 {
      let frames = block.as_chunks::<2>().0;
      cut = frames
        .iter()
        .take(self.head / 2)
        .take_while(|frame| quiet(frame))
        .count();
      self.head = if cut == frames.len() {
        self.head - cut * 2
      } else {
        0
      };
      block.drain(..cut * 2);
    }
    let before = self.held.len() / 2;
    block.splice(0..0, self.held.drain(..));
    let trailing = block
      .as_chunks::<2>()
      .0
      .iter()
      .rev()
      .take_while(|frame| quiet(frame))
      .count();
    let keep = (trailing * 2).min(self.limit);
    self.held.extend(block.drain(block.len() - keep..));
    (cut, before)
  }

  /// After a seek: what was held belongs to another place.
  pub(crate) fn reset(&mut self) {
    self.head = 0;
    self.held.clear();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// 60 ms at 1 kHz are 60 frames.
  const RATE: u32 = 1_000;

  fn frames(values: &[(usize, f32)]) -> Vec<f32> {
    values
      .iter()
      .flat_map(|&(count, value)| std::iter::repeat_n(value, count * 2))
      .collect()
  }

  #[test]
  fn the_quiet_beginning_loses_at_most_the_limit_across_blocks() {
    let mut edges = Edges::new(RATE, true, false);
    let mut block = frames(&[(40, 0.0)]);
    assert_eq!(edges.pass(&mut block), (40, 0));
    assert!(block.is_empty());
    let mut block = frames(&[(40, 0.0), (10, 0.5)]);
    assert_eq!(edges.pass(&mut block), (20, 0));
    assert_eq!(block, frames(&[(20, 0.0), (10, 0.5)]));
  }

  #[test]
  fn a_quiet_passage_is_given_back_when_the_sound_returns() {
    let mut edges = Edges::new(RATE, false, true);
    let mut block = frames(&[(10, 0.5), (100, 0.0)]);
    assert_eq!(edges.pass(&mut block), (0, 0));
    assert_eq!(block, frames(&[(10, 0.5), (40, 0.0)]));
    let mut block = frames(&[(5, 0.5)]);
    assert_eq!(edges.pass(&mut block), (0, 60));
    assert_eq!(block, frames(&[(60, 0.0), (5, 0.5)]));
  }

  #[test]
  fn nothing_is_cut_where_the_container_counts() {
    let mut edges = Edges::new(RATE, false, false);
    let mut block = frames(&[(10, 0.0)]);
    assert_eq!(edges.pass(&mut block), (0, 0));
    assert_eq!(block.len(), 20);
  }
}
