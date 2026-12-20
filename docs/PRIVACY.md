# Privacy

This document describes what Corrode music stores on your machine and what leaves it. The list of contacted services, along with their hosts, is in [SERVICES.md](SERVICES.md).

## Principles
- **Zero telemetry.** No usage statistics, no crash reports, and no installation IDs are sent. Common telemetry crates are banned in `deny.toml`, and a test (`no_telemetry`) fails if the banlist is weakened or if any of them appears in `Cargo.lock`.
- **No startup connection to a Corrode music server**: there isn't one. Network requests originate from your actions (search, playback, import, lyrics) and the settings you enable.
- Up to three requests are sent without a click: the `yt-dlp` update check (see "Tools and updates"), loading brand icons (table below), and, only if you enable "Release notifications", the release check of the artists you follow.

## What is sent, to whom, and when
| Action | Data sent | Recipient |
|---|---|---|
| Search, playing a track, cover art, biography | Search query, track title or artist, track ID; an image host sees your IP address | YouTube, Deezer, iTunes, SoundCloud, Last.fm, Wikipedia |
| Online lyrics | Track title and artist (plus duration for Kugou) | lrclib, Genius, Kugou, NetEase, Musixmatch |
| Playlist import | The playlist URL | Spotify, Apple Music, Yandex Music, Deezer, SoundCloud, YouTube |
| Connected account, if you sign in | Account token; library (Spotify), scrobbles (Last.fm, if enabled), your YouTube session cookies with each request for your liked songs (YouTube Music, if "Sync liked songs" is on: at launch unless one succeeded less than 30 minutes ago, when you sign in, when you turn the setting on, on "Sync now", and every 6 hours while Corrode music runs) and for playback | Spotify, Last.fm, `www.youtube.com` |
| YouTube sign-in window (Windows), on your click | The sign-in page itself, loaded by Microsoft Edge WebView2 in an InPrivate window. The WebView2 runtime also contacts Microsoft on its own (`config.edge.skype.com`, `ecs.nel.measure.office.net`), outside Corrode music's host filter | YouTube, Google, Microsoft |
| Translation, if you enable it | Lyrics and UI text | Google, or DeepL if an API key is provided |
| UI brand icons | Brand name only (result cached on disk) | `cdn.simpleicons.org` |
| Downloading `yt-dlp` and ffmpeg, on your click | No personal data, one download request | GitHub |
| Release notifications, if you enable them (off by default) | Names of the artists you follow (to find them), then their MusicBrainz IDs; your IP address and a `riff-rs/<version> ( https://github.com/pouskit/riff-rs )` User-Agent. No account, cookie, or token. MusicBrainz can infer the list of artists you follow | `musicbrainz.org` (MetaBrainz Foundation) |
| Update check, on your click | A GET request with no body, no token, no version, and no identifier | `api.github.com` |
| Discord Rich Presence, if Discord is running | Track title, artist, album ("Album on cover hover" setting), paused state ("Show when paused" setting), elapsed/duration timestamps, remote thumbnail URL (`http` or `https`); never the audio stream URL or a local path | Your local Discord client (named pipe, no network) |
| Jam, only during a jam you host or join | Queue tracks (ID, title, artist, album, duration, platform, thumbnail URLs). Thumbnails received from a participant are kept only on the image CDNs listed in `COVER_HOSTS` (`allowlist.rs`); any other image host is dropped, so a participant cannot make you fetch from a host they control. Also sent: playback state, display name; end-to-end encrypted between participants | Other jam participants; an n0 relay (`*.relay.n0.iroh.link`) or your configured relay, only if direct connection fails |
| 6-character Jam code, only during a jam you host or join | Host address (public ID, relay, public IP addresses) and room token, encrypted with a key derived from the code; rendezvous public key derived from the code | The rendezvous server: `dns.iroh.link` (n0) or the one you configure ("Jam rendezvous URL") |

## Kugou and NetEase in plaintext
Lyrics from Kugou and NetEase are requested over unencrypted `http://`, just like in the original Riff: anyone observing your network traffic (ISP, public network) can read the track title and artist being queried. They are only contacted when online lyrics lookup is enabled.

## Translation
Disabled by default. Once enabled (Settings, Interface, Translation), lyrics and UI strings are sent to Google, or to DeepL if an API key is provided. As long as you do not enable it, no text is sent to these services.

## Jam
No connections are made unless you start or join a jam. The invite code is a 6-character code (for example `K7Q-M2X`, 30 random bits). It is never transmitted over the network: Corrode music derives two keys from it (Argon2id, 64 MiB): a signing key, whose public part serves as the rendezvous address, and an encryption key. Every 60 s for the duration of the jam, the host publishes a signed packet to n0's rendezvous server (`dns.iroh.link`, pkarr protocol): the session's public ID, relay address, your public IP addresses, and a room token, encrypted (AES-256-GCM) with the key derived from the code. The guest derives the same keys, fetches the packet, and decrypts it. When the jam ends, the host publishes an empty packet that revokes the code. The rendezvous server sees the host's and guests' IP addresses, timestamps, the rendezvous public key, and encrypted payload unreadable without the code. Anyone with the code can join while the jam is active, and can also publish to the same key: the host detects this on the next republish, warns, and rotates the code. A 30-bit code cannot withstand online brute-force search, and the host does not approve individual guests: only share the code with people you trust. A new code is generated for each jam. Settings, Advanced, "Jam rendezvous URL" replaces n0's server with your own (host and guests must use the same one); it is independent of "Jam relay URL". If the rendezvous server is unreachable, the host keeps the legacy long invite code (`riffjam…`), which embeds the address in plaintext and does not use any rendezvous server; it remains accepted as input. On a direct connection, participants see your IP address. Through a relay, the relay sees IP addresses, timestamps, and traffic volume, not the contents (end-to-end encrypted). Only during a jam, Corrode music asks your local router for a temporary port forwarding rule (UPnP, NAT-PMP, PCP) to assist direct connections; it is removed when the jam ends, and no other service is contacted for it. n0's public relays are advertised for development and hobby use, with no service guarantee. Settings, Advanced, "Jam relay URL" replaces those relays with your own. Local file paths are never sent: local files are rejected in a jam. When the jam ends, the session ID is discarded.

## Device sync

Device sync starts when you use **Settings → Sync** to create or accept an invitation, or when the app has linked devices to reconnect to. The public n0 discovery service helps devices find each other and receives their network addresses and endpoint identifiers. Pairing code lookup uses the existing encrypted rendezvous service. Library data goes over a direct encrypted connection to linked devices.

The sync profile stores the device identity, linked devices, and sync records in the Corrode music profile. Each enabled category can be shared with linked devices. This includes playlist and track metadata, history, play counts, current track and position, and optional theme colors and mode. Local audio paths, playback URLs with credentials, cookies, and custom theme files are excluded. Unlinking revokes further sync and leaves the library changes already received on each device.

## Secrets
- Spotify and Last.fm tokens, the DeepL key, and the Last.fm API secret are stored in the system keyring (Windows Credential Manager, macOS Keychain, Secret Service on Linux), never in a plaintext file or in the account export (`.rfacc`).
- If no keyring is available (Linux without Secret Service), Corrode music refuses to store them: the session lasts until the app closes and keys must be re-entered.
- Logs redact `Authorization` and `Cookie` headers as well as fields such as token, secret, API key, or password.

## What remains in plaintext on disk
These files are stored unencrypted in the data directory. New profiles use `%LOCALAPPDATA%\Corrode music` on Windows, `~/Library/Application Support/Corrode music` on macOS, and `$XDG_DATA_HOME/corrode-music` on Linux, with `config.json` in `$XDG_CONFIG_HOME/corrode-music`. Native Riff uses its own profile. On first launch, the app copies files from the older `Riff` folder if it contains Riff (native) data and leaves the source in place. It also reads the original Riff or Riff Tauri `storage.json` in place.
- `yt-cookies.txt`, if you connect YouTube: the cookies of your YouTube session, which give access to your YouTube account and possibly more of your Google account. It is not in the data directory: on Windows it lives in the default profile directory (or in `RIFF_DATA_DIR` if set), sealed with DPAPI for your Windows user on this PC, so it is never copied by a configured data directory (cloud, NAS, other disk), is unreadable by another Windows account or another PC, but readable by any program running as you. Outside Windows it is a clear file with mode 0600. It is never included in the account export. It is created in three ways, all on your explicit action: the "Sign in to YouTube" window (Microsoft Edge WebView2, InPrivate, no persistent profile), a `cookies.txt` file you pick, or reading Firefox cookies via yt-dlp (Chrome and Edge are not offered on Windows: their encryption blocks this read). While yt-dlp runs, a clear copy exists in the `tmp` folder next to it, then is deleted. Settings, Integrations, YouTube Account, "Sign out" deletes the file and the sign-in window data, but does not end the session at Google: for that, Google Account, Security, Your devices. A clear `yt-cookies.txt` left by an earlier version is sealed or removed at launch.
- Liked songs imported from YouTube Music are stored in your library like any favorite (`user-data.json`), with a marker of their origin, the list of ones you unliked in Corrode music, the list of ones removed on YouTube that wait for "Remove N songs" (video ids, emptied when you sign out), and a truncated fingerprint of the YouTube account (not reversible to the account). The sync is one way: nothing is sent to YouTube.
- The Last.fm API key (without its secret) in `config.json`.
- The proxy address in `native-settings.json`, including any password if it contains one.
- Your library, favorites, history, and settings (JSON files in the data directory), and downloaded tracks.

## Tools and updates
- `yt-dlp -U`: enabled by default (`ytdlpAutoUpdate`), at most one check every 24 h against GitHub, only if `yt-dlp` is the binary Corrode music installed in its `bin` directory. Can be disabled in Settings, Advanced.
- `yt-dlp` and ffmpeg are only downloaded if you click "Download" (Settings, "Required tools").
- Release notifications: disabled by default (Settings, Advanced, "Release notifications"). Once enabled, one check shortly after launch, then every 6 hours while Corrode music runs, only if you follow at least one artist. Enabling the setting starts a check immediately. A failed check is not retried for 1 hour.
- Application updates: checked on click only, never automatic, with no background download. The button can be hidden via the "Update check" setting.
- Plugins: a Rhai plugin has no network or filesystem access; its searches go through the same servers and checks as the application itself. Thumbnails of tracks a plugin adds are kept only on the listed image CDNs, and track links only on allowed service hosts.
- Imported playlist files and account files (`.rfacc`): covers are kept only on the listed image CDNs or in Corrode music's own cover folders. An account file never sets the proxy, background, banner, track art or avatar.
