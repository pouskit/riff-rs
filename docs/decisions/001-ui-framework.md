# Decision 001: UI framework (iced 0.14)

**Decision: CONDITIONAL GO for iced 0.14.0.**

Condition: re-run the IME composition test on a machine where a composition IME works, before completing the UI foundation. If composition fails in iced while working in a Windows text box, criterion `i` becomes a failure, which results in NO-GO under the test criteria.

Deviation from test criteria: their rule reserves CONDITIONAL GO for a failure among b, c, e, g, and does not cover an untestable criterion. No test failed, but part of `i` could not be measured: GO is therefore not demonstrated, and no failure justifies NO-GO. No threshold was modified.

## Machine
Ryzen 9 5900X (12 cores, 24 threads), Radeon RX 7800 XT (driver 32.0.32015.7029), 32 GB. Primary display 2560x1440 at 240 Hz, secondary 1920x1080. Windows scaling 100% (96 dpi, scale factor 1 reported by iced). Test window 1920x1080 on the primary display, always in the foreground for b, c, e. `--release` build without LTO.

Real-world conditions: Discord, Firefox, YouTube Music, VS Code open, and up to 3 `cargo`/`rustc` processes from other sessions during b, c, e (CPU load observed between 14% and 88%). Exact wgpu backend undetermined: both Vulkan and D3D12 libraries were loaded.

## Results
| # | Test | Measured value | GO threshold | Verdict |
|---|---|---|---|---|
| a | RTL | Joined Arabic, order and color highlighting identical to Edge 156, across 3 lines and a wrapped paragraph | Chromium comparison | GO, 2 workarounds |
| b | Viz 64 bars + waveform, 60 s | p50 4.18, p95 4.58, p99 4.81, max 9.14 ms; 0 dropped frames out of 14,395 | p95 <= 16.6 ms, 0 dropped | GO |
| c | Blur | Direct: p50 4.17, p95 4.55, max 18.26 ms. Precomputed: p95 4.51, max 10.27 ms, median compute 3.50 ms, max 3.69 ms | p95 <= 16.6 ms or compute <= 100 ms | GO |
| d | M3 colors | 3 covers, 78 `on-X/X` pairs, 0 failures, minimum contrast ratio 5.47 | >= 4.5:1 | GO |
| e | 50,000-item list, 2,400 px/s | p50 4.17, p95 4.80, max 6.60 ms, 0 dropped out of 14,400. RAM 148.7 MB vs. 128.1 empty, i.e., +20.6 MB | p95 <= 16.6 ms, <= 50 MB | GO |
| f | Idle RAM (50,000 list + direct blur + viz stopped), 5 launches | Min 145.9, **median 148.8**, max 150.0 MB, including `conhost` 1.6 MB | <= 158 MB | GO |
| g | Startup, 5 launches | 326, 329, **343**, 363, 382 ms (warm disk cache, cold startup not measured) | Median <= 500 ms | GO |
| h | Borderless window | 23 out of 23 steps: move, 8 resize handles, minimum size, maximize, double-click, Win+arrows, edge snap, minimize, close | Everything works or limitation documented | GO, 1 limitation |
| i | Input | Accents and dead keys, paste, copy, cut, emoji panel all work. IME composition untestable | Correct input | PARTIAL |
| j | Accessibility | Zero occurrences of `accesskit` in `Cargo.lock`: no accessibility tree (inferred from dependencies, screen reader not tried) | Informational | No |

Definitions, written prior to measurement: dropped frame = interval > 16.67 ms between two `RedrawRequested` events (vsync at 240 Hz, thus stricter than a 60 Hz display); 2 s warmup excluded; startup = second tick, hence an upper bound on first presented content. The only exceedance is on direct c (18.26 ms); that test does not require 0 dropped frames.

Harness validation: `scripts/measure.ps1` on `notepad.exe`: 54.6 / 54.7 / 54.8 MB, 1 process (the Windows 11 launcher exits, the orphaned child is properly tracked). When launched in the background by the tool, Notepad disappeared, cause unidentified: measurements were run in the foreground.

Screenshots: `prototypes/iced-spike/out/rtl-*.png` (a), `blur-*.png` (c), `palette.png` (d), plus `viz.png`, `list.png`, `idle.png`. Raw results in the same folder (`*-frames.csv`, `ram-*.csv`, `palette.csv`, `chrome-results.csv`, `input-results.csv`). Screenshots for h and i were deleted: captured on screen, they showed parts of the desktop at the edges.

## Test i, IME composition
Only fr-FR and en-GB installed, Microsoft Pinyin added temporarily (language list restored and verified each time). Scripted runs and a manual run by the user, `拼` icon selected: **the reference Windows text box receives `nihao` in Latin characters, just like iced**, with no candidate list. The conversion mode stays at 0 even when forced via `WM_IME_CONTROL`. Composition therefore does not work in any window on this installation: the test tells us nothing about iced.

Clues, not equivalent to a test (code inspection): `winit` handles `WM_IME_STARTCOMPOSITION` and `WM_IME_COMPOSITION`, `iced_winit` activates IME and displays preedit text, and `text_input` reports its cursor to the IME. The first scripted attempt typed nothing into the field, with no reference control or log: that result remains unexplained.

Another discrepancy: an emoji sent as two surrogate halves via `SendInput`/`VK_PACKET` is lost (15 units received out of 17), not tried on the reference control, cause undetermined. The rest of the same text (accents, Japanese, Arabic) arrives intact.

## Limitations and bugs found in iced 0.14.0
- `Span::background`: misplaced rectangles in RTL (`span_bounds` in `iced_graphics` assumes increasing x coordinates). Verified workaround: per-word tiles in a reversed `Row`. Riff's color highlighting (`.active-word`) works properly.
- `text::Alignment::Right` on a single RTL line: text rendered outside the window (`text::align` loses relayout). Verified workaround: default alignment and `container.align_right`.
- No Snap Layouts menu when hovering the maximize button: `winit` does not handle `HTMAXBUTTON` (code inspection, untested). Win+arrows and dragging to screen edges work. Possible workaround via window subclassing, untested.
- Riff's "gradient" lyrics mode (`background-clip: text`): untested.

## Risks
- Maintenance: active repository (last commit 2026-11-01, 516 open issues, 31,887 stars), but `iced` 0.14.0 dates from 2025-12-07 (`iced_widget` 0.14.2 from 2025-12-11). iced 0.14 uses wgpu 27; wgpu 30 is available.
- RAM: only 9 MB of headroom below the target, without `riff-core`, audio, or a real library. An empty window already costs 128 MB (font system, wgpu, driver): prioritize reducing this in the UI foundation.
- Missing accessibility: must be addressed if parity with Riff requires it.
- Measurements on a high-end machine at 240 Hz: no measurements on a modest machine.

## Adopted RAM target
Target unchanged: **158 MB** (50% of Electron's 317 MB). Prototype baseline measurement: 148.8 MB. The target is therefore unchanged.

## Incident during test h
An early version of `drive-chrome.ps1` mistook a hidden 16x16 window for the test window and sent real clicks, drags, and keystrokes to the user's windows without warning. A Firefox window was likely closed. Scripts hardened: window matched by PID, title, and size; click refused if the window under the cursor is not the target; keystroke refused without focus. After hardening, they halted on their own twice without sending anything elsewhere.
