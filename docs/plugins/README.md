# Riff plugins (Rhai)

Plugins in this version of Riff are written in [Rhai](https://rhai.rs), a small embedded scripting language with syntax similar to Rust and JavaScript. **Riff JavaScript plugins are incompatible**: see [PORTING.md](PORTING.md) to rewrite them.

A plugin cannot do anything beyond what this page describes: no filesystem, network, process, or UI access. It only sees the API functions below, and only those for the permissions it declares.

## Installing, enabling, removing
- Plugins live in `<data directory>/plugins/`. Settings, **Plugins** category: *Import plugin* (copies a `.rhai` file after validation), *Open folder*, *New plugin*, *Edit*, enable toggle, delete cross.
- A plugin's permissions are displayed in the list **before** it is enabled. An imported plugin is never enabled automatically.
- Activation is bound to the exact file contents (SHA-256 hash). If the file changes (update, edit in the editor), the plugin stops and waits for re-activation after its permissions are reviewed again.
- On first launch, the `hello.rhai` example is copied into the folder, disabled.
- `.js` files in the folder are listed as "incompatible" and never executed.

## Plugin structure
A `.rhai` file of at most 1 MB, whose filename consists of ASCII letters and digits, `.`, `_`, `-`, and spaces (`^[A-Za-z0-9._ -]+\.rhai$`). It starts with a comment header:

```rhai
// @name Hello
// @author Me
// @version 1.0.0
// @description Notification on track change.
// @permissions notify
```

`@name` is required. `@permissions` lists comma-separated permissions from `queue`, `library`, `search`, `shuffle`, `notify`. Without `@permissions`: no permissions. An unknown permission makes the file invalid.

The plugin then defines functions **by name**; Riff calls them when needed:

| Function | Called | Budget |
|---|---|---|
| `on_ready()` | on activation | 500 ms |
| `on_play()`, `on_pause()` | when playback starts and pauses | 500 ms |
| `on_trackchange(track)` | on each new track (`track` is a map, or `()`) | 500 ms |
| `shuffle_pick(ctx)` | in shuffle mode, to pick the next track (`shuffle` permission) | 3 s |
| `stop()` | on deactivation | 500 ms |

A missing function is simply not called.

### State: `this`
Functions in a Rhai script cannot see global variables. The plugin's state is therefore the `this` map, available in all functions above and persisted across calls:

```rhai
fn on_play() {
  if this.plays == () { this.plays = 0; }
  this.plays += 1;
}
```

`this` is saved to `plugins/state/<file>.json` (at most 256 KB, atomic write) and loaded on the next activation. Keys starting with `_` stay in memory and are not saved (useful for a cache). A helper function can read and modify `this` if called as a method: `this.helper(x)`.

Statements placed outside functions are re-evaluated before every call: reserve them for constants, or put your settings in a function (`fn cfg() { #{ ... } }`).

## API
A permission-guarded function **does not exist** in the engine without that permission; calling it returns the error `permission denied: <permission>`.

| Function | Permission | Role |
|---|---|---|
| `track()` | none | current track (map) or `()` |
| `is_playing()` | none | whether playback is active |
| `same_track(a, b)` | none | same track (platform and ID, else URL, else title, artist, and duration) |
| `random()` | none | number from 0 (inclusive) to 1 (exclusive) |
| `log(message)` | none | line in Riff's log, with tokens redacted (at most 20 lines per 10 s) |
| `queue()` | `queue` | playback queue (at most 2,000 tracks) |
| `queue_index()` | `queue` | current track index in the queue, or `()` |
| `queue_context()` | `queue` | `"queue"`, `"radio"`, or `"wave"` |
| `queue_append(tracks)` | `queue` | appends tracks not already in the queue (50 per call), returns those added |
| `favorites()`, `history()` | `library` | liked tracks, history (read-only) |
| `search(q)`, `search(q, #{ limit, platform })` | `search` | search through Riff, `limit` from 1 to 30 (default 10) |
| `vibe(body)` | `search` | recommendations, answered on this computer without any request, 4 to 16 tracks (see below) |
| `shuffle_on()` | `shuffle` | whether shuffle is enabled |
| `notify(message)`, `notify(message, type)` | `notify` | notification (`info`, `success`, `warning`, `error`), 200 chars, 5 per 10 s; returns `false` if rejected |

A track is a map with only the fields `id`, `title`, `artist`, `album`, `duration`, `platform`, `url`, and `thumbnail` (`https://` URLs only). No local path, cookie, or account ID is passed. A track added via `queue_append` must have a `title` and either an `id` or a `url`.

`ctx` for `shuffle_pick`: `#{ queue, queue_index, context, current }`. The function returns a track from the queue, or `()` to let Riff pick randomly. Riff waits at most 3.5 s, then picks randomly; it also does so if the returned track is not in the queue.

`search` goes through Riff (same servers and checks as the app's search). `vibe` makes no request: Riff answers it on this computer. Together they are limited to 30 calls per minute; beyond that, they return an empty list. Waiting for a response (at most 10 s for `search`, 1 s for `vibe`) does not count against the plugin's time budget. One call of a plugin function can ask Riff at most 64 things (`track`, `queue`, `search`...); the next one is an error. A value nested more than 32 levels deep is not passed to Riff nor saved in the state, and `this` cannot hold a function: both empty the state and count as an error. `queue_append` adds nothing to a queue of 5,000 tracks or more.

`vibe(body)` reads `seeds`, `favorites` and `history` (lists of tracks, 200 each, a `title` and an `id` or a `url` needed), `avoid` (`ids`, `keys` and `artists`, 2,000 each) and `limit` (4 to 16, 10 by default). It starts from `seeds`, else `favorites`, else `history`.

- With `search` alone, it returns those starting tracks, in the order given, once per song, without what `avoid` lists. The answer depends on the body only: nothing of the listener is read.
- With `library` too, it returns songs YouTube Music lists around the starting tracks, among those Riff already holds (around tracks that were listened to or started a radio), the first of each, then the second of each. It leaves out everything the body gives, liked songs and their versions, blocked, disliked and turned away songs, titles that could not be played lately, and offline what cannot be played. With nothing left, or home recommendations off, the answer is the one without `library`.

Available language features: Rhai operators, strings, arrays, maps, loops, functions, and closures, math functions. Unavailable: `eval`, file `import`, `sleep`, `exit`, time, I/O. `print` and `debug` produce no output: use `log`.

## Limits and security
- Each plugin has its own Rhai engine and its own worker thread (no thread and zero cost with no active plugin). It never runs on the UI thread or the audio thread.
- Limits: time (table above), operations (40,000 per ms of budget), 32 call stack levels, expression depth 64 (32 inside a function), 256 KB strings, 10,000-element arrays and maps, 1,024 variables, 512 functions, no modules.
- A call exceeding its budget immediately disables the plugin; three consecutive errors do as well. The reason is displayed and persisted: the plugin remains disabled on the next launch.
- Deactivation aborts the running call, calls `stop()`, then destroys the engine: no restart of Riff is needed.
- A plugin's memory has no global cap (Rhai has none): it is bounded indirectly by the size limits above.
- A Rhai plugin shares Riff's process: its isolation relies on the API surface and these limits, not hardware separation.

## Editor
*Edit* or *New plugin* opens the code editor: syntax highlighting (Rust grammar, closest to Rhai), cursor line and column, search (`Ctrl+F`, next, previous, replace, replace all, case sensitivity), save (`Ctrl+S`) with syntax validation. A modified file shows `•`; closing without saving asks for confirmation. The editor opens files up to **128 KB**: beyond that, opening would block the UI for over 100 ms (measured: 77 ms at 128 KB, 616 ms at 1 MB, release build). A larger plugin still works, but must be edited in an external editor. No line-number gutter: cursor position is shown in the status bar.

## Examples
- [`examples/hello.rhai`](examples/hello.rhai): notification on each new track.
- [`examples/better-shuffle.rhai`](examples/better-shuffle.rhai): port of Better Shuffle (`classic`, `spotify`, `smart` modes).
