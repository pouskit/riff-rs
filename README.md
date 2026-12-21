# Corrode music

<img src="crates/riff-app/assets/icons/corrode-logo.svg" alt="Corrode music logo" width="96">

[![MIT License](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Corrode music is a native Rust desktop player for YouTube, YouTube Music, SoundCloud, and local files. It is a fork of [riff-rs](https://github.com/pouskit/riff-rs), with an orange theme, local profiles, and device-to-device playback control.

## Highlights
- **One player for everything.** Search and play from YouTube, YouTube Music, SoundCloud, and local files, freely mixed in the same playlist.
- **Local profiles.** Keep libraries and linked devices separate. Choose a profile at startup or remember your choice.
- **Device sync and playback control.** Pair devices by code or QR image, sync library changes, and hand playback off to a linked device.
- **Jam.** Invite friends to a shared queue with synchronized playback, pause, and seeking.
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
When a version is published, its downloads appear under **Releases → Assets** on this repository’s GitHub page.

| OS | Package | Status |
|---|---|---|
| Windows 10/11 x64 | NSIS installer or portable `corrode-music.exe` | Primary platform |
| Linux x64 | AppImage or portable archive when attached | Experimental |
| macOS x64 and arm64 | DMG or ZIP | Experimental |

Packages are not signed with a code-signing certificate. Verify the SHA-256 checksum before running them and compare it against the release's `SHA256SUMS` file:

- Windows (PowerShell): `Get-FileHash .\<file> -Algorithm SHA256`
- macOS: `shasum -a 256 <file>`
- Linux: `sha256sum <file>`

**Updates.** Windows in-app installation requires a signed installer. Portable releases are downloaded manually from GitHub. See the [release guide](docs/RELEASING.md) for both options.

## Device sync

Open **Settings → Sync** on both devices. Create an invitation on one device, then enter its short code on the other. You can also copy the full invitation or use **Open pairing QR image** with a screenshot of the QR code. The invitation expires after 90 seconds.

Linked devices exchange library changes automatically while both copies of Corrode music are open. You can independently control playlists, favorites, history, listening counts, and now-playing data, and optionally share theme colors and mode. Use **Continue from <device>** in Sync to start that device’s track at its last reported position.

Use **Devices** at the bottom right to send your current stream to another linked device. Both devices can control playback and adjust shared sound effects. Use **Settings → Sync → Allow simultaneous playback** to let linked devices play independently. An unlinked device on the local network can request playback control with the other user’s approval.

Sync, linked-device control, and Jam can work across networks. Iroh uses a direct encrypted connection when possible and a public relay when needed. Local audio files and custom theme files stay on their original device. See the [privacy notes](docs/PRIVACY.md).

## Building from source
Prerequisites: Rust 1.97 or newer.

```sh
cargo build --release --locked -p riff-app --bin corrode-music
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

## Maintainers

See the [GitHub release guide](docs/RELEASING.md) to push the fork, publish a portable build, or let GitHub Actions package installers. Changes are tracked in the [changelog](CHANGELOG.md).

## Known limitations
- No accessibility tree (iced 0.14.0 limitation): a screen reader cannot use the application.
- Encrypted SoundCloud streams (FairPlay) cannot be played.
- Riff (Electron) JavaScript plugins are incompatible: they must be rewritten in Rhai ([guide](docs/plugins/PORTING.md)).
- Russian and Ukrainian translations have not been reviewed by a native speaker.
- Kugou and NetEase are queried over plaintext `http://`.

## License
MIT. Corrode music is derived from [Riff](https://github.com/rootscripts/riff) (Electron, MIT): Copyright (c) 2026 rootscripts and Copyright (c) 2026 Pouskit. See [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md). The license covers this code, not the terms of service of third-party services ([docs/SERVICES.md](docs/SERVICES.md)).
