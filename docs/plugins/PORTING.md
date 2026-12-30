# Porting a JavaScript Riff plugin to Rhai

JavaScript plugins from Riff do not work in this version: Riff no longer embeds a JavaScript engine or web page. In the original, a plugin ran via `new Function('Riff', 'plugin', code)` inside the app window, with full access to the DOM, `localStorage`, `fetch`, and the audio element, without permissions. A Rhai plugin declares its permissions and sees only the API described in [README.md](README.md).

## API mapping

| JavaScript (Riff) | Rhai | Note |
|---|---|---|
| header `@name`, `@author`, `@version`, `@description` | identical, in `//` comments | add `@permissions` |
| `Riff.on('ready', fn)` | `fn on_ready()` | named function, no callback |
| `Riff.on('play', fn)` | `fn on_play()` | |
| `Riff.on('pause', fn)` | `fn on_pause()` | |
| `Riff.on('trackchange', fn)` | `fn on_trackchange(track)` | |
| returned object `{ stop() {...} }` | `fn stop()` | |
| `Riff.toast(message, type)` | `notify(message, type)` | `notify` permission, 5 per 10 s |
| `Riff.getTrack()` | `track()` | |
| `Riff.isPlaying()` | `is_playing()` | |
| `Riff.sameTrack(a, b)` | `same_track(a, b)` | |
| `Riff.shuffle.setProvider(fn)` | `fn shuffle_pick(ctx)` | `shuffle` permission; return `()` instead of `null` |
| `Riff.shuffle.isOn()` | `shuffle_on()` | `shuffle` permission |
| `Riff.queue.get()` | `queue()` | `queue` permission |
| `Riff.queue.getIndex()` | `queue_index()` | `queue` permission |
| `Riff.queue.getContext()` | `queue_context()` | `"queue"`, `"radio"`, or `"wave"`: queue origin (search, playlist) is unknown |
| `Riff.queue.append(tracks)` | `queue_append(tracks)` | `queue` permission, 50 tracks per call |
| `Riff.library.favorites()` | `favorites()` | `library` permission |
| `Riff.library.history()` | `history()` | `library` permission |
| `await Riff.api.search(q, { limit, platform, signal })` | `search(q, #{ limit, platform })` | `search` permission; blocking call (at most 10 s), no `signal` |
| `await Riff.api.vibe(body)` | `vibe(body)` | `search` permission; answered on this computer from the tracks of the body (with `library`, from their neighbours) |
| `Riff.storage.get(key, default)` / `set(key, value)` | `this.key` | state saved automatically; `_…` keys not saved |
| `Math.random()` | `random()` | |
| `console.log(...)` | `log(message)` | |
| `Riff.audio()` | none | no audio element: the audio engine is native |
| `Riff.query(selector)` | none | no DOM |
| `Riff.addStyle(css)`, `style[data-plugin]` | none | no CSS: native themes (Settings, Custom themes) replace them |
| `fetch`, `localStorage`, `setTimeout`, `Promise` | none | no direct network, no timers; state lives in `this` |
| Custom CSS `riff_custom_css`, `riff_custom_css_backup` | not ported | replaced by native themes |

## Writing differences
- **No registered callbacks**: Rhai closures do not share state the way JavaScript closures do. Riff calls functions by name.
- **No async**: `search` and `vibe` block until their response arrives. The plugin's time budget does not count this wait. Unlike in the original Riff, `vibe` makes no request: give it the tracks to start from in `seeds` (see the README). Fire-and-forget network work in JavaScript is done in a subsequent event (see Better Shuffle).
- **No mutable globals**: state lives in `this`. A helper function that needs to mutate it is called as `this.helper(...)`.
- **Values**: `null`/`undefined` become `()`. An array or map passed to a function is copied; to mutate it in place, call the function as a method (`array.swap(i, j)`, where `this` refers to the array).
- **Syntax**: `let`, `fn`, `if`/`else` without required parentheses, maps `#{ key: value }`, interpolated strings in backticks `` `track: ${t.title}` ``, `for x in array`, `for i in 0..n`.

## Example: Better Shuffle
`better-shuffle.js` (317 lines) becomes [`examples/better-shuffle.rhai`](examples/better-shuffle.rhai). Same modes (`classic`, `spotify`, `smart`) and same settings (`artistsToExpand` 4, `perArtist` 10, `maxExpand` 50, `smartEvery` 3, `smartBatch` 10). Differences:
- the mode is selected in the file's `default_mode()` function (right-clicking the shuffle button required the DOM); editing the file requires re-enabling the plugin;
- learning from tracks skipped before 30 s (`skipSec`) is not ported: it read the audio element's position; `taste` is still read and saved, and favorites count toward the `smart` mode score;
- search expansion only triggers if `ctx.context == "search"`, which native Riff does not report yet (`queue_context()` only knows `queue`, `radio`, `wave`);
- search and recommendations, launched fire-and-forget in JavaScript, run on the track change following session creation;
- visual badges on the shuffle button (`addStyle`) are not ported.
