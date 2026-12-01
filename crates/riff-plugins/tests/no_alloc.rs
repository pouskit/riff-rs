//! With no active plugin, an event costs neither allocation nor thread (counting allocator from
//! `crates/riff-audio/tests/no_alloc.rs`).

use riff_plugins::{PluginEvent, PluginHost, threads_spawned};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// Thread-local flag and counter: tests run in parallel in the same process,
// a global counter would mix the allocations (and the reset) of one test with those of another.
thread_local! {
  static COUNTING: Cell<bool> = const { Cell::new(false) };
  static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

impl CountingAllocator {
  fn record() {
    // `try_with`: thread-local storage may already be destroyed while the thread ends.
    let _ = COUNTING.try_with(|flag| {
      if flag.get() {
        let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
      }
    });
  }
}

// SAFETY: delegates to `System` without changing the parameters; the counter does not touch memory.
unsafe impl GlobalAlloc for CountingAllocator {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    Self::record();
    // SAFETY: same preconditions as the caller.
    unsafe { System.alloc(layout) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    Self::record();
    // SAFETY: same preconditions as the caller.
    unsafe { System.dealloc(ptr, layout) }
  }

  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    Self::record();
    // SAFETY: same preconditions as the caller.
    unsafe { System.alloc_zeroed(layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    Self::record();
    // SAFETY: same preconditions as the caller.
    unsafe { System.realloc(ptr, layout, new_size) }
  }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count_allocations(work: impl FnOnce()) -> usize {
  ALLOCATIONS.with(|count| count.set(0));
  COUNTING.with(|flag| flag.set(true));
  work();
  COUNTING.with(|flag| flag.set(false));
  ALLOCATIONS.with(Cell::get)
}

#[test]
fn counter_detects_an_allocation() {
  let count = count_allocations(|| drop(std::hint::black_box(vec![0u8; 64])));
  assert!(count > 0, "the counter must see an allocation");
}

#[test]
fn events_without_an_active_plugin_allocate_nothing_and_spawn_no_thread() {
  let threads_before = threads_spawned();
  let (host, _incoming) = PluginHost::new(std::env::temp_dir());
  let play = PluginEvent::Play;
  let pause = PluginEvent::Pause;
  let ready = PluginEvent::Ready;
  let count = count_allocations(|| {
    for _ in 0..10_000 {
      if host.is_active() {
        unreachable!("no plugin");
      }
      host.dispatch(&play);
      host.dispatch(&pause);
      host.dispatch(&ready);
      assert!(!host.picks());
    }
  });
  assert_eq!(count, 0, "allocations with no active plugin");
  assert_eq!(
    threads_spawned(),
    threads_before,
    "thread created with no plugin"
  );
}
