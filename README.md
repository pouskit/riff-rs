# Corrode music

[![MIT License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

**Desktop music player, 100% Rust, lightweight, fast, and telemetry-free.**

Corrode music brings YouTube, YouTube Music, SoundCloud, and your local files together in a single native application: [iced](https://github.com/iced-rs/iced) UI, Rust audio engine, no embedded browser, no JavaScript.

## Highlights
- **Lightweight.** Around 110 MB of RAM at idle, 350 ms startup, 13.5 MB installer ([benchmarks](docs/BENCHMARKS.md)).
- **One player for everything.** Search and play from YouTube, YouTube Music, SoundCloud, and local files, freely mixed in the same playlist.
- **Jam.** Shared listening over the Internet with up to 7 friends: shared queue, synchronized play, pause, and seek, end-to-end encrypted direct connection (`iroh`), copyable invite code.
- **Audio.** 10-band equalizer, reverb, distortion, compressor, normalization, crossfade.
- **Lyrics.** Synchronized (lrclib, Genius, Kugou, NetEase, Musixmatch), karaoke mode, right-to-left text, optional translation.
- **Privacy-respecting.** Zero telemetry, tracking parameters stripped from URLs, secrets stored in the system keyring ([details](docs/PRIVACY.md)).

## Features
- Library, favorites, blocked tracks, history, playback queue, offline downloads, sleep timer.
- Resume on startup: queue, current track, and position restored.
- Playlist import from Spotify, Apple Music, Yandex Music, Deezer, SoundCloud, YouTube, and export files.
- Visualizers, blurred cover background, per-track banners and covers, themes and theme editor, compact window.
- Customizable Discord Rich Presence, Last.fm scrobbling, system media controls, system tray, global hotkeys, launch with Windows.
- Plugins in [Rhai](https://rhai.rs), sandboxed with no filesystem or network access ([API](docs/plugins/README.md)).
- Interface in English, French, Russian, and Ukrainian.
- `corrode-music lyrics` command: outputs the current lyrics line in a terminal.

## Installation
Published installers are available under Releases on this repository's GitHub page.

| OS | Package | Status |
|---|---|---|
| Windows 10/11 x64 | `corrode-music_<version>_x64-setup.exe` | Supported |
| Linux x64 | AppImage | Experimental (never tested on screen) |
| macOS | dmg | Experimental (never tested on screen) |

Packages are not signed with a code-signing certificate. Verify the SHA-256 checksum before running them and compare it against the release's `SHA256SUMS` file:

- Windows (PowerShell): `Get-FileHash .\<file> -Algorithm SHA256`
- macOS: `shasum -a 256 <file>`
- Linux: `sha256sum <file>`

Windows will then display "Windows protected your PC": click "More info", then "Run anyway". On macOS, allow opening in System Settings, Privacy & Security.

**Updates.** Corrode music only contacts GitHub when you click ("About", can be disabled). On Windows, installing an update verifies its minisign signature and SHA-256 before launching it; an unsigned file is rejected.

## Device sync

Open **Settings → Sync** on both devices. Create an invitation on one device, then enter its short code on the other. You can also copy the full invitation or use **Open pairing QR image** with a screenshot of the QR code. The invitation expires after 90 seconds.

Linked devices exchange library changes automatically while both copies of Corrode music are open. You can independently control playlists, favorites, history, listening counts, and now-playing data, and optionally share theme colors and mode. Use **Continue from <device>** in Sync to start that device’s track at its last reported position.

Sync uses direct encrypted connections and a public address discovery service. A firewall or network that prevents a direct connection can stop syncing across networks. Sync copies supported track metadata. Local audio files and custom theme files stay on their original device.

## Building from source
Prerequisites: Rust 1.97 or newer.

```
cargo build --release -p riff-app
```

The binary is `target/release/corrode-music` (`corrode-music.exe` on Windows). On Linux (Debian, Ubuntu): `pkg-config libasound2-dev libdbus-1-dev libwayland-dev libxkbcommon-dev`.

Checks:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo deny --workspace --locked check
```

Architecture: `riff-app` (iced UI), `riff-audio` (`symphonia` decoding, `cpal` output, DSP effects), `riff-core` (services, library, networking), `riff-plugins` (Rhai engine).

## Data
New profiles use `%LOCALAPPDATA%\Corrode music` (Windows), `~/Library/Application Support/Corrode music` (macOS), or `~/.local/share/corrode-music` and `~/.config/corrode-music` (Linux). Corrode music uses a separate profile from native Riff. The `RIFF_DATA_DIR` environment variable overrides the data directory. On first launch, Corrode music offers to import data from an existing Riff (Electron) installation, read-only.

## Next steps
- Fix navigation in settings and add direct playback from home cards.
- Improve auto-queue: less repetition from the current album or favorites, discovery mode for similar tracks outside favorites.
- Release notifications for followed artists.
- YouTube Music account sign-in: synchronized favorites and home suggestions (depending on available APIs).
- Full security and performance audits.
- On-screen validation on Linux and macOS.

Detailed tracking: [CHANGELOG](CHANGELOG.md).

## Known limitations
- No accessibility tree (iced 0.14.0 limitation): a screen reader cannot use the application.
- Encrypted SoundCloud streams (FairPlay) cannot be played.
- Riff (Electron) JavaScript plugins are incompatible: they must be rewritten in Rhai ([guide](docs/plugins/PORTING.md)).
- Russian and Ukrainian translations have not been reviewed by a native speaker.
- Kugou and NetEase are queried over plaintext `http://`.

## License
MIT. Corrode music is derived from [Riff](https://github.com/rootscripts/riff) (Electron, MIT): Copyright (c) 2026 rootscripts and Copyright (c) 2026 Pouskit. See [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md). The license covers this code, not the terms of service of third-party services ([docs/SERVICES.md](docs/SERVICES.md)).
