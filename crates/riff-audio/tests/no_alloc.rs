//! Processing a block must perform no allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use riff_audio::AudioSettings;
use riff_audio::analyser::SampleRing;
use riff_audio::dsp::eq::EqGains;
use riff_audio::dsp::hq::{HqEngine, HqSettings};
use riff_audio::dsp::waveshaper::Oversample;
use riff_audio::dsp::{Chain, ChainConfig};
use riff_audio::mixer::{Mixer, MixerCommand, MixerControls, voice_channel};
use riff_audio::output::render_guarded;

// Thread-local flag and counter: the tests run in parallel in the same process,
// a global counter would mix the allocations (and the reset) of one with those of another.
thread_local! {
  static COUNTING: Cell<bool> = const { Cell::new(false) };
  static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

impl CountingAllocator {
  fn record() {
    // `try_with`: the thread-local storage may already be destroyed while the thread ends.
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

fn all_on() -> AudioSettings {
  AudioSettings {
    reverb: 60.0,
    echo: 30.0,
    distortion: 50.0,
    muffled: 70.0,
    rain: 100.0,
    vinyl: 100.0,
    eq: EqGains {
      low: 2.0,
      mid: -1.0,
      high: 3.0,
      bands: [1.0; 10],
    },
    ..AudioSettings::default()
  }
}

#[test]
fn counter_detects_an_allocation() {
  let count = count_allocations(|| drop(std::hint::black_box(vec![0u8; 64])));
  assert!(count > 0, "the counter must see an allocation");
}

#[test]
fn processing_a_block_does_not_allocate() {
  let mut chain = Chain::new(ChainConfig {
    sample_rate: 48_000.0,
    hq_oversample: Oversample::X2,
    output_stage: true,
  });
  chain.set_analyser_tap(Some(Arc::new(SampleRing::new(4096))));
  chain.set_settings(&all_on());
  chain.set_hq(
    true,
    &HqSettings {
      engine: HqEngine::Glyphs7B,
      ..HqSettings::default()
    },
  );
  chain.set_volume(0.85, false);
  chain.set_ambience_gate(true);

  let mut left = vec![0.25f32; 512];
  let mut right = vec![0.25f32; 512];
  // Covers several blocks of the large convolution stage (1,024 samples).
  let count = count_allocations(|| {
    for _ in 0..64 {
      chain.process(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations in processing");
}

#[test]
fn changing_settings_in_the_callback_does_not_allocate() {
  let mut chain = Chain::new(ChainConfig {
    sample_rate: 48_000.0,
    hq_oversample: Oversample::X2,
    output_stage: true,
  });
  let mut left = vec![0.25f32; 128];
  let mut right = vec![0.25f32; 128];
  let settings = all_on();
  let hq = HqSettings {
    engine: HqEngine::Fyro11,
    bass: 10.0,
    vocal: 5.0,
    air: -5.0,
  };
  let count = count_allocations(|| {
    for step in 0..32 {
      let mut changed = settings;
      changed.distortion = step as f32;
      changed.muffled = step as f32 * 3.0;
      changed.rain = step as f32 * 3.0;
      changed.vinyl = 100.0 - step as f32 * 3.0;
      chain.set_ambience_gate(step % 8 < 4);
      chain.set_settings(&changed);
      chain.set_hq(step % 2 == 0, &hq);
      chain.set_volume(0.5, false);
      chain.fade_out(0.25);
      chain.fade_in(0.35);
      chain.begin_pause_fade();
      chain.end_pause_fade();
      chain.flush_effects();
      chain.process(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations in settings");
}

#[test]
fn lowering_the_vocals_does_not_allocate() {
  for rate in [48_000.0, 192_000.0] {
    let mut chain = Chain::new(ChainConfig {
      sample_rate: rate,
      hq_oversample: Oversample::X2,
      output_stage: true,
    });
    let mut left = vec![0.25f32; 480];
    let mut right = vec![-0.1f32; 480];
    let mut mono = left.clone();
    let mut same = left.clone();
    let count = count_allocations(|| {
      // Switching on, the fill and the fade, several windows, the fade out, then again on a mono input.
      chain.set_vocals_lowered(true);
      for _ in 0..100 {
        chain.process(&mut left, &mut right);
      }
      // The ramp of a new share.
      chain.set_vocal_cut(0.3);
      for _ in 0..20 {
        chain.process(&mut left, &mut right);
      }
      chain.set_vocals_lowered(false);
      for _ in 0..20 {
        chain.process(&mut left, &mut right);
      }
      chain.set_vocals_lowered(true);
      for _ in 0..100 {
        chain.process(&mut mono, &mut same);
      }
      chain.set_vocals_lowered(false);
    });
    assert_eq!(count, 0, "allocations in the vocal cut at {rate}");
  }
}

#[test]
fn mixer_render_with_commands_and_crossfade_does_not_allocate() {
  let chain = Chain::new(ChainConfig {
    sample_rate: 48_000.0,
    hq_oversample: Oversample::X2,
    output_stage: true,
  });
  let (mut commands, command_rx) = rtrb::RingBuffer::new(64);
  let (trash_tx, mut trash) = rtrb::RingBuffer::new(16);
  let controls = Arc::new(MixerControls::new(0.85, false));
  let mut mixer = Mixer::new(chain, command_rx, trash_tx, controls.clone(), 48_000.0);

  let mut voices = Vec::new();
  let mut producers = Vec::new();
  let mut shares = Vec::new();
  for gain_db in [-6.0, 6.0, 0.0] {
    let (mut producer, voice, shared) = voice_channel(24_000, 48_000);
    shared.set_gain_db(gain_db);
    shares.push(shared);
    for _ in 0..48_000 {
      assert!(producer.push(0.25f32).is_ok());
    }
    voices.push(voice);
    producers.push(producer);
  }
  let (Some(third), Some(second), Some(first)) = (voices.pop(), voices.pop(), voices.pop()) else {
    unreachable!("three voices created");
  };
  assert!(commands.push(MixerCommand::SetVoice(first)).is_ok());
  assert!(commands.push(MixerCommand::Settings(all_on())).is_ok());
  assert!(
    commands
      .push(MixerCommand::Crossfade {
        next: second,
        seconds: 0.5
      })
      .is_ok()
  );

  let mut left = vec![0.0f32; 480];
  let mut right = vec![0.0f32; 480];
  let count = count_allocations(|| {
    controls.set_volume(0.5, false);
    for step in 0..80 {
      if step == 10 {
        // Both sides of the crossfade ramp to another gain.
        for shared in &shares {
          shared.set_gain_db(-3.0);
        }
      }
      mixer.render(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations in rendering");

  // Voice replacement: the old one goes to the trash, with no deallocation in rendering.
  assert!(commands.push(MixerCommand::SetVoice(third)).is_ok());
  let count = count_allocations(|| mixer.render(&mut left, &mut right));
  assert_eq!(count, 0, "allocations on voice replacement");
  assert!(trash.pop().is_ok());
}

#[test]
fn mixer_render_through_every_command_seek_underrun_and_end_does_not_allocate() {
  let mut chain = Chain::new(ChainConfig {
    sample_rate: 48_000.0,
    hq_oversample: Oversample::X2,
    output_stage: true,
  });
  chain.set_analyser_tap(Some(Arc::new(SampleRing::new(4096))));
  let (mut commands, command_rx) = rtrb::RingBuffer::new(64);
  let (trash_tx, mut trash) = rtrb::RingBuffer::new(16);
  let controls = Arc::new(MixerControls::new(0.85, false));
  let mut mixer = Mixer::new(chain, command_rx, trash_tx, controls.clone(), 48_000.0);

  // Short voice: ends and drains during the measurement.
  let (mut producer, voice, shared) = voice_channel(6_000, 48_000);
  for _ in 0..(2 * 6_000) {
    assert!(producer.push(0.25f32).is_ok());
  }
  shared.mark_finished();
  assert!(commands.push(MixerCommand::SetVoice(voice)).is_ok());
  assert!(commands.push(MixerCommand::Settings(all_on())).is_ok());
  assert!(
    commands
      .push(MixerCommand::Hq {
        enabled: true,
        settings: HqSettings::default()
      })
      .is_ok()
  );
  assert!(commands.push(MixerCommand::FadeOut(0.2)).is_ok());
  assert!(commands.push(MixerCommand::FadeIn(0.2)).is_ok());
  assert!(commands.push(MixerCommand::BeginPauseFade).is_ok());
  assert!(commands.push(MixerCommand::Pause).is_ok());
  assert!(commands.push(MixerCommand::Resume).is_ok());
  assert!(commands.push(MixerCommand::FlushEffects).is_ok());
  assert!(commands.push(MixerCommand::Vocals(true)).is_ok());
  assert!(commands.push(MixerCommand::VocalCut(0.5)).is_ok());

  let mut left = vec![0.0f32; 480];
  let mut right = vec![0.0f32; 480];
  let count = count_allocations(|| {
    // Playback, voice end and underrun (empty buffer) after the end.
    for _ in 0..40 {
      mixer.render(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations in playback, end and underrun");
  assert!(shared.is_drained());

  // Seek: the callback drains the buffer then acknowledges, with no allocation.
  let generation = shared.request_seek();
  shared.mark_seek_decoded(generation);
  let count = count_allocations(|| {
    for _ in 0..4 {
      mixer.render(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations on seek");
  assert!(shared.seek_acknowledged(generation));

  // A mono voice with the vocals lowered: the flag is set from the callback.
  let (mut mono, voice, _mono_shared) = voice_channel(200_000, 48_000);
  for i in 0..200_000 {
    // A square wave of 1,000 Hz, the same on both sides.
    let value = if i % 48 < 24 { 0.25f32 } else { -0.25 };
    assert!(mono.push(value).is_ok() && mono.push(value).is_ok());
  }
  assert!(commands.push(MixerCommand::Vocals(true)).is_ok());
  assert!(commands.push(MixerCommand::SetVoice(voice)).is_ok());
  let mut flagged = false;
  let count = count_allocations(|| {
    for _ in 0..400 {
      mixer.render(&mut left, &mut right);
      flagged |= controls.take_vocals_mono();
    }
    assert!(commands.push(MixerCommand::Vocals(false)).is_ok());
    mixer.render(&mut left, &mut right);
  });
  assert_eq!(count, 0, "allocations on the mono flag");
  assert!(flagged);
  assert!(trash.pop().is_ok());

  // Voice removal: it goes to the trash, with no deallocation in rendering.
  assert!(commands.push(MixerCommand::ClearVoice).is_ok());
  controls.set_volume(0.0, true);
  let count = count_allocations(|| mixer.render(&mut left, &mut right));
  assert_eq!(count, 0, "allocations on voice removal");
  assert!(trash.pop().is_ok());
}

#[test]
fn the_waiting_voice_takes_over_without_allocating() {
  let chain = Chain::new(ChainConfig {
    sample_rate: 48_000.0,
    hq_oversample: Oversample::X2,
    output_stage: true,
  });
  let (mut commands, command_rx) = rtrb::RingBuffer::new(8);
  let (trash_tx, mut trash) = rtrb::RingBuffer::new(8);
  let controls = Arc::new(MixerControls::new(0.85, false));
  let mut mixer = Mixer::new(chain, command_rx, trash_tx, controls, 48_000.0);

  let (mut first, voice, ending) = voice_channel(700, 48_000);
  let (mut second, next, waiting) = voice_channel(4_800, 48_000);
  for _ in 0..1_400 {
    assert!(first.push(0.25f32).is_ok());
  }
  for _ in 0..9_600 {
    assert!(second.push(0.25f32).is_ok());
  }
  ending.mark_finished();
  waiting.wait_turn();
  assert!(commands.push(MixerCommand::SetVoice(voice)).is_ok());
  assert!(commands.push(MixerCommand::Queue(next)).is_ok());

  let mut left = vec![0.0f32; 480];
  let mut right = vec![0.0f32; 480];
  let count = count_allocations(|| {
    for _ in 0..4 {
      mixer.render(&mut left, &mut right);
    }
  });
  assert_eq!(count, 0, "allocations at the junction");
  assert!(waiting.has_started());
  assert!(trash.pop().is_ok());

  let (_third, dropped, _shared) = voice_channel(64, 48_000);
  assert!(commands.push(MixerCommand::Queue(dropped)).is_ok());
  assert!(commands.push(MixerCommand::DropQueued).is_ok());
  let count = count_allocations(|| mixer.render(&mut left, &mut right));
  assert_eq!(count, 0, "allocations on the removal of the waiting voice");
  assert!(trash.pop().is_ok());
}

#[test]
fn the_panic_guard_of_the_callback_does_not_allocate() {
  let mut output = vec![0.0f32; 960];
  let mut broken = false;
  let count = count_allocations(|| {
    for _ in 0..64 {
      render_guarded(
        &mut output,
        &mut broken,
        |output| output.fill(0.25),
        || unreachable!("no panic"),
      );
    }
  });
  assert_eq!(count, 0, "allocations in the guard");
  assert!(!broken);
}
