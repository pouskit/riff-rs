//! Memory left empty by a burst of decoding, given back to the system.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Quiet time after which a burst is over: the covers of a page come well within it.
const QUIET: Duration = Duration::from_secs(4);

/// Bursts so far, and whether someone waits for the end of this one.
struct Bursts {
  count: AtomicU64,
  awaited: AtomicBool,
}

static BURSTS: Bursts = Bursts::new();

impl Bursts {
  const fn new() -> Self {
    Self {
      count: AtomicU64::new(0),
      awaited: AtomicBool::new(false),
    }
  }

  /// Notes a step of a burst. True for the caller that has to wait for its end.
  fn note(&self) -> bool {
    self.count.fetch_add(1, Ordering::SeqCst);
    !self.awaited.swap(true, Ordering::SeqCst)
  }

  /// Ends once nothing has been noted for [`QUIET`].
  async fn end(&self) {
    loop {
      let seen = self.count.load(Ordering::SeqCst);
      tokio::time::sleep(QUIET).await;
      if self.count.load(Ordering::SeqCst) == seen {
        break;
      }
    }
    self.awaited.store(false, Ordering::SeqCst);
  }
}

/// Something that leaves holes in the heap was done: they are given back once it has stopped. Windows keeps them
/// otherwise, over 20 MB after a few pages of covers. Inside the async runtime.
pub fn give_back_after_burst() {
  if cfg!(windows) && BURSTS.note() {
    tokio::spawn(async {
      BURSTS.end().await;
      let _ = tokio::task::spawn_blocking(give_back).await;
    });
  }
}

fn give_back() {
  #[cfg(windows)]
  {
    use windows::Win32::System::Memory::{
      GetProcessHeap, HEAP_FLAGS, HeapCompact, HeapOptimizeResources, HeapSetInformation,
    };
    let started = std::time::Instant::now();
    // `HEAP_OPTIMIZE_RESOURCES_INFORMATION`: version 1, no flag.
    let information = [1u32, 0];
    // SAFETY: the structure lives during the call. Without a heap: the caches of all those that allow it.
    let _ = unsafe {
      HeapSetInformation(
        None,
        HeapOptimizeResources,
        Some(information.as_ptr().cast()),
        size_of_val(&information),
      )
    };
    // SAFETY: the heap of the process always exists and is serialized: other threads wait during the call.
    if let Ok(heap) = unsafe { GetProcessHeap() } {
      // SAFETY: same heap, no pointer passed; the blocks in use do not move.
      unsafe { HeapCompact(heap, HEAP_FLAGS(0)) };
    }
    tracing::debug!(elapsed = ?started.elapsed(), "empty heap given back");
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test(start_paused = true)]
  async fn a_burst_is_waited_for_once_and_until_it_stops() {
    let bursts = Bursts::new();
    let start = tokio::time::Instant::now();
    assert!(bursts.note());
    let more = async {
      for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!bursts.note(), "already waited for");
      }
    };
    tokio::join!(bursts.end(), more);
    let waited = start.elapsed();
    assert!(
      waited >= Duration::from_secs(5) + QUIET && waited <= Duration::from_secs(5) + 2 * QUIET
    );
    assert!(bursts.note(), "the next burst");
  }
}
