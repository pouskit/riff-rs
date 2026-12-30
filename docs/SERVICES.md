# Third-party services

Riff has no servers of its own. It contacts the services below only in the cases described in [PRIVACY.md](PRIVACY.md). Allowed hosts are hardcoded (`crates/riff-core/src/net/allowlist.rs`): requests to any other host are rejected. Exceptions: cover images (`/api/image-proxy`) may come from any public host, private addresses refused, 10 MB max, for covers returned by these services or chosen by you; covers from jam participants, plugins and imported files are limited to the image CDNs of `COVER_HOSTS`. Jam connections (QUIC to other participants and to the relay, HTTPS to the rendezvous server) also bypass this filter; they are handled by the `iroh` crate, only during a jam.

**The MIT license covers the code in this repository, not the terms of service of these services: users remain responsible for their own usage.** Service and brand names belong to their respective owners; Riff is not affiliated with any of them. Several services (YouTube, SoundCloud, Spotify, NetEase) are queried via undocumented public interfaces or web-page endpoints: they may change or stop working without notice.

Behind a proxy, everything goes through it, except a Jam and the images outside the known cover hosts, which go direct. The proxy typed in Riff (Settings, Advanced) comes before that of the PC (environment variables, then the Windows or macOS settings); both are read at launch: restart Riff after a change. While the typed proxy does not answer, or if its address cannot be read, Riff stays offline instead of going direct.

## List

### Without any account
| Service | Usage in Riff | Hosts |
|---|---|---|
| YouTube, YouTube Music | Search, artist pages and their biography, albums and playlists (anonymous requests to `music.youtube.com`, no cookies), the "Explore" page and "Trending now" (charts, moods and new albums, anonymous, with the country and the interface language), playback, playlists, thumbnails; the covers on screen of the songs Riff proposes; the songs listed around a title whose listen has just counted (anonymous, its video ID only, once per title every 90 days, off with home recommendations); track radio (anonymous request to `music.youtube.com`, no cookies; at the end of a list, in the endless "For you" and for "Refresh" in "Next up", only when the songs chosen on the computer run short and YouTube is streaming the playing track), including the artist page and radio of up to three artists picked on the home card, for the "For you" row of a new listener only (the row of everyone else is drawn on this computer); artists searched from that card; names of the songs of a Google Takeout playlist file (or of a history too short to be read without it) or of a pasted video link (anonymous too); suggestions for the text typed in the search bar, only once accepted (anonymous too); lyrics of the playing track when lrclib has no synced ones (anonymous too, by video ID). Riff itself never sends a cookie of your account. Reached over IPv4 or IPv6: YouTube may refuse one of the two, Riff then asks from the other | `www.youtube.com`, `youtube.com`, `m.youtube.com`, `music.youtube.com`, `youtu.be`, `*.googlevideo.com`, `*.ytimg.com` |
| Deezer | Cover art, playlist import, title and artist of a pasted album or track link. Search by name only when YouTube returns nothing (YouTube engine, finding a track to play or download, plugins): the YouTube Music and SoundCloud search screens do not ask it | `api.deezer.com`, `deezer.com`, `www.deezer.com`, `link.deezer.com`, `*.dzcdn.net` |
| iTunes, Apple Music | Cover art, playlist import. Search by name only when YouTube and Deezer return nothing, as above: the YouTube Music and SoundCloud search screens do not ask it | `itunes.apple.com`, `music.apple.com`, `*.mzstatic.com` |
| SoundCloud | Search, playback, import | `soundcloud.com`, `www.soundcloud.com`, `m.soundcloud.com`, `api.soundcloud.com`, `api-v2.soundcloud.com`, `on.soundcloud.com`, `soundcloud.app.goo.gl`, `*.soundcloud.cloud`, `*.sndcdn.com` |
| Spotify | Public playlist import, title and artist of a pasted album or track link (public embedded page). The files of your Spotify data (library, playlists, listening history) are read on your PC without any request; the IP address and user name they hold are never copied | `open.spotify.com`, `api-partner.spotify.com` |
| Yandex Music | Playlist import | `api.music.yandex.net` |
| lrclib | Lyrics | `lrclib.net` |
| Genius | Lyrics | `genius.com` |
| NetEase Cloud Music | Word-by-word lyrics timing only | `music.163.com` |
| Simple Icons | Brand icons, brand name only | `cdn.simpleicons.org` |
| GitHub | Downloading `yt-dlp` and ffmpeg, application update checks (once per launch and on click) and installs (on click) | `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `api.github.com` |

### With an account
| Service | Usage in Riff | Hosts |
|---|---|---|
| YouTube Music account, through Microsoft Edge WebView2 | Windows only, off by default. Ratings on click, liked songs on "Sync now", the song mixes and the history of the account on a refresh of "For you", and once a day without a click if the setting is on (two reads, no write, stopped at the first sign of Google), all sent by the YouTube Music page itself. The songs listed around the liked songs of the account are asked without it, the anonymous way of the YouTube row, twenty songs a day at most. **YouTube's terms forbid automated access: Google could suspend the whole Google account.** Riff says so before the sign-in. The page and the runtime make their own requests, not through Riff's host filter | `music.youtube.com` and what it loads, Google sign-in pages, `config.edge.skype.com`, `ecs.nel.measure.office.net` |
| Last.fm | Scrobbling (on by default once signed in); the listening history of the connected account (`user.getRecentTracks`), read on click then once a day, one request at a time | `ws.audioscrobbler.com`, `www.last.fm`, `last.fm` |
| Spotify | Sign-in, library import on your click, import of a playlist link while signed in, renewal of the access token | `accounts.spotify.com`, `api.spotify.com` |

### Other connections
Off until you turn them on or share a link, except Discord Rich Presence.

| Service | Usage in Riff | Hosts |
|---|---|---|
| Discord | Rich Presence, on by default, via the local Discord client (named pipe, no network); with the "Lyrics" status, the line being sung; during a jam you host, the invitation page with its code if you turn its button on | none |
| GitHub Pages | Page of a jam invitation link or of a shared playlist link, opened by the browser of whoever clicks it; Riff itself never requests it | `pouskit.github.io` |
| n0 (iroh relays) | Jam: encrypted relay when direct connection between participants fails, and public address discovery, only during a jam | `use1-1.relay.n0.iroh.link`, `usw1-1.relay.n0.iroh.link`, `euc1-1.relay.n0.iroh.link`, `aps1-1.relay.n0.iroh.link`, or the configured relay |
| n0 (pkarr rendezvous) | Jam: the 6-character code maps to a signed, encrypted packet (host address) published on this server and read by guests; the host republishes every 60 s and revokes it when the jam ends. It sees IP addresses, timestamps, a public key derived from the code, and encrypted contents. No service guarantee; the "Jam rendezvous URL" setting replaces it with a self-hosted pkarr server | `dns.iroh.link`, or the configured URL |
| Local router | Jam: temporary port forwarding request (UPnP, NAT-PMP, PCP) to assist direct connections, only during a jam, no traffic outside the LAN | none (LAN gateway) |
| Google | Translation (off by default) | `translate.googleapis.com` |
| DeepL | Translation, if you provide an API key (off by default) | `api.deepl.com`, `api-free.deepl.com` |
| MusicBrainz | New releases of followed artists, only if "Release notifications" is enabled (off by default); artist names and MusicBrainz IDs | `musicbrainz.org` |

"Available offline" (a playlist or the liked tracks) adds no service: it sends the requests playing those tracks would send, to the same hosts, and fetches the cover the app shows.

`yt-dlp` and ffmpeg also generate their own network traffic outside this list: `yt-dlp` contacts playback sites (YouTube, SoundCloud, etc.) to resolve and download streams. Riff only passes URLs accepted by its service filter; a redirect chosen by the target site is not filtered.

## Daily format check
Once a day (05:17 UTC), `.github/workflows/youtube.yml` checks on a GitHub machine, for the `pouskit/riff-rs` repository only, that YouTube Music still answers in the format Riff reads. When everything is read, it makes 8 anonymous requests to `music.youtube.com` (no cookies, no account, no secret) on fixed public subjects: a song search, an artist page, an album page, the world charts and their trending playlist, a track radio, and the lyrics of a song (2 requests). When something is not read, it waits 10 minutes and asks again for the search and for what was not read. The app sends nothing more because of it.

## Runtime-downloaded tools
`yt-dlp` and ffmpeg are not distributed with Riff, and playing music does not need them. Nothing is downloaded at launch. An action that needs a missing tool opens a window: a download (yt-dlp and ffmpeg), the trim waveform (both), importing a YouTube or SoundCloud link (yt-dlp), and, once per session, a track that cannot be played without yt-dlp. The tools are downloaded into the `bin` folder of the data directory when you click "Install" there, or "Download" in Settings, "Tools for downloads", and only those Riff does not already find (`RIFF_YTDLP` or `RIFF_FFMPEG` env var, data `bin` directory, executable directory, or `PATH`; on macOS also `/opt/homebrew/bin` and `/usr/local/bin`).

| Tool | Origin | File | Verification |
|---|---|---|---|
| `yt-dlp` | `https://github.com/yt-dlp/yt-dlp/releases/latest/download/` | `yt-dlp.exe` (Windows x64), `yt-dlp_arm64.exe`, `yt-dlp_x86.exe`, `yt-dlp_macos`, `yt-dlp_linux`, `yt-dlp_linux_aarch64` depending on OS | File SHA-256 compared against `SHA2-256SUMS` published at the same location |
| ffmpeg and ffprobe | `https://github.com/yt-dlp/FFmpeg-Builds/releases/latest/download/` | `ffmpeg-master-latest-win64-gpl-shared.zip`, `ffmpeg-master-latest-winarm64-gpl-shared.zip` (`ffmpeg.exe`, `ffprobe.exe` and the `.dll` files of its `bin` folder are kept), `ffmpeg-master-latest-linux64-gpl.tar.xz`, `ffmpeg-master-latest-linuxarm64-gpl.tar.xz` (GPL variant) | Archive SHA-256 compared against `checksums.sha256` published at the same location |

- A file whose checksum does not match is deleted, nothing is installed, and the error is displayed.
- The checksum file comes from the same host as the binary: verification protects against a corrupted or truncated download, not a compromised GitHub release.
- No ffmpeg build for macOS: install ffmpeg yourself (`brew install ffmpeg`).
- After an install, a small file in `bin` (`.yt-dlp-installed`, `.ffmpeg-installed`) lists what was installed, so that Riff can say when a file was removed, by an antivirus for instance.
- At most once every 24 h, if `yt-dlp` is the one Riff installed, it is updated via `yt-dlp -U` (`ytdlpAutoUpdate` setting, enabled by default, can be disabled in Settings, Advanced). Integrity verification of that update is handled by `yt-dlp` itself: not audited here.

### Licenses recorded on 2026-11-22
- **yt-dlp**: Unlicense (public domain) for the repository code, [LICENSE](https://github.com/yt-dlp/yt-dlp/blob/master/LICENSE). Windows and macOS executables built with PyInstaller bundle code under other licenses and form a combined work under GPLv3+; the Unix `yt-dlp` executable bundles ISC and MIT code (["Licensing" section of the README](https://github.com/yt-dlp/yt-dlp#licensing), [THIRD_PARTY_LICENSES.txt](https://github.com/yt-dlp/yt-dlp/blob/master/THIRD_PARTY_LICENSES.txt)). The standalone executables Riff downloads are likely those built with PyInstaller, hence under GPLv3+: inferred, not verified file by file.
- **ffmpeg (`yt-dlp/FFmpeg-Builds`, GPL variant)**: built with `--enable-gpl --enable-version3` (`variants/defaults-gpl.sh`, license file `COPYING.GPLv3`), hence under GPL version 3 ([defaults-gpl.sh](https://github.com/yt-dlp/FFmpeg-Builds/blob/master/variants/defaults-gpl.sh), [FFmpeg legal](https://www.ffmpeg.org/legal.html)). The `FFmpeg-Builds` build scripts are under the MIT license, Copyright BtbN ([LICENSE](https://github.com/yt-dlp/FFmpeg-Builds/blob/master/LICENSE)). Riff downloads and launches them as separate programs: it does not link against or redistribute them.
