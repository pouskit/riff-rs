# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versioning: [SemVer](https://semver.org/). Single source of truth for version: `[workspace.package].version`.

## [Unreleased]

### Added
- **Sort playlists and liked songs** by title, artist, album or duration, on top of the manual order and the date added; a second click reverses the order. Dragging a song in a sorted list makes what is shown the manual order, with "Undo".
- **Support Riff** (Settings, About): "Donate on Ko-fi" opens the page in your browser. Nothing is sent before the click.
- **New version announced on the home:** Riff asks GitHub for the latest release once per launch and shows a closable notice when there is a newer one, with "Install" on Windows and the release page elsewhere. Nothing is downloaded or installed without a click.
- **Right now:** the first row of the home shows 24 songs you know, in columns of four with the reason of each, chosen on your computer for the time of day. It changes when you come back to it after an hour, or at once with "Refresh"; it can be moved or hidden like the other home sections.
- **Mixes drawn here:** the "Daily Mixes" row opens on three cards, the mix of the time of day ("Morning mix" and so on), "On repeat" and "Rediscover", then one mix per kind of music you listen to, six at most, named after its artists. None holds a song "Right now" shows. They are drawn on your computer, without any request, and also work without network.
- **Why this song?** in the menu of a song Riff proposes, with "Not now" (not at this time of day) and "Less like this", for 30 days, with "Undo". "Your listening" shows what Riff has learned: your hours, your habits, and the songs you turned away, each with "Propose again".
- **Listening log:** Riff now notes each listen with its time on your computer (`listen-log.json`, 36 months kept), for the recommendations to come. Never sent; "Clear history" empties it. See `docs/PRIVACY.md`.
- **Past listens:** the history of a Google Takeout file, and now the listening history of Spotify ("Import from Spotify", "Export files"), enter your listening log with the date and hour of each listen, once even if you import the file twice. Riff asks where you mostly listened when the file does not say. These files are read on your computer and nothing of them is sent, whatever the number of titles (a Takeout file of fewer than 20 titles still asks YouTube Music for their names); their IP address and user name are never copied.
- **Last.fm history:** "Read my listening history" (Settings, Integrations, Last.fm, account connected) adds every listen of the account to your listening log, then reads the new ones once a day. What Riff sent itself, or what a Spotify or Takeout file already told, counts once. A read cut short goes on from where it stopped. "Log out" takes these listens out again. Riff sends your user name, your session and the dates asked, and nothing of what it knows.
- **Taskbar buttons (Windows):** hovering the icon of Riff in the taskbar shows previous, play or pause, and next under the preview.
- **Blind test:** "Blind test" on a playlist or on the liked tracks plays 10 extracts of 10 seconds with four answers each, and counts a score. Until the reveal, the bar, Discord, the media controls and the plugins only see "Blind test"; history and statistics are left as they were, and the queue comes back at the end. In a Jam, the host leads: everyone hears the same extract, answers on their own screen and is ranked; a guest with an older Riff hears the extracts but cannot answer.
- **Karaoke:** "Vocal removal" in the lyrics style panel sets how much of the voice is taken away, from 30 to 100 % (90 by default).
- **Terminal commands:** `riff-app play`, `pause`, `toggle`, `next`, `prev`, `volume` and `status [--json]` control the running Riff, for scripts and macro keys; `riff-app --help` lists them.
- **Jam:** the host can remove a guest ("Remove" in the Jam panel); they cannot come back into this Jam unless they restart Riff.
- **Track links:** a Deezer or Spotify track link pasted in the search field plays the same song from YouTube Music, or says it was not found. Never another song.
- **ALAC and AIFF:** Apple Lossless (M4A) and AIFF files are played and added to the library.
- **Available offline:** a button on a playlist and on the liked tracks saves their music and covers on this computer, one track at a time (about 100 tracks in half an hour, so that YouTube does not refuse the connection), then plays them without any network. Each row says whether its track is saved, waiting or impossible, with the reason. Tracks added later follow on their own. 5 GB at most; Settings, Storage, "Offline music" shows the size and removes everything, "Clear cache" leaves it alone.
- **Lists on the keyboard:** in every list of tracks, the arrows, Page Up, Page Down, Home and End move a ring and the page follows, Enter plays, Shift+F10 opens the menu and Delete removes, with "Undo" by click or Ctrl+Z (Cmd+Z on macOS). A list is now a single stop of Tab. The down arrow goes from the search field to the results.
- **Keyboard shortcuts window:** `?`, or "See all shortcuts" in Settings, shows every shortcut of Riff.
- **Playlist folders:** in the sidebar, playlists can be filed in folders that open and close. Drag a playlist onto a folder, or use "Move to folder" in its menu, where a new folder is created too. Deleting a folder puts its playlists back at the root, with "Undo". A folder only holds a reference: the playlists themselves, their exports and backups do not change.
- **Followed music folders:** a folder added with "Add folder" (or dropped on the window) is read again at each launch, so new files show up in "My files" on their own; "Folders" there has "Refresh" and "Stop following". Files that cannot be found (unplugged drive, silent network share) are greyed, never removed, and a track you removed stays removed unless you add it again. A library holds 20,000 local files at most, and says when files are left out; folders are read 16 levels deep.
- **First artists:** instead of an empty home, a new listener picks up to three artists ("Pick 3 artists you like") and "For you" is filled at once from their YouTube Music radios, in columns headed "Because you like …". These artists stay seeds until 30 listens are counted. The search is asked only on Enter or on its button, without any account; the card can be closed for good.
- **Playlist links:** "Copy link" in the menu of a playlist gives a link that carries its name and up to 150 YouTube tracks, without any server. Clicking it opens a web page, then Riff on the list, with "Play" and "Save playlist"; it can also be pasted in the search field. Nothing is saved or played before you click. Links open Riff on Windows.
- **Lyrics in the Discord status:** a new "Lyrics" choice of "Discord status" (Settings, Integrations, off by default) shows the line being sung in place of the artist, for synced lyrics. The line changes every 5 seconds at most, as Discord takes few updates: a line that ends sooner is skipped.
- **Share card:** "Create an image" (lyrics panel, track menu, "Your listening" page) makes a 1600 x 900 picture of a track, with its cover and up to four lyric lines you pick, or of your listening figures. "Copy image" puts it in the clipboard, "Save image" writes a PNG. It is drawn on your machine at the same size whatever the window.
- **Lower the vocals (karaoke):** a microphone button in the full-screen view takes down what is mixed in the middle of the stereo image, most often the voice, by about 12 dB on a real song; bass, treble and what plays on the left or right stay. Other instruments in the middle go down with it, and a mono track is left as it is, with a message. Off again at the next track and when the view closes; never saved, exported or shared in a Jam.
- **Album links:** a Deezer or Spotify album link pasted in the search field opens the page of the same album on YouTube Music, with "Play" and "Save". Only the same title by the same artist is opened; otherwise the page says so.
- **Jam invite links:** the host copies a link next to the code. Clicking it opens a web page, then Riff, which asks "Join this Jam?" and connects only on "Join"; without Riff, the page offers to install it. A link can also be pasted in the code field. A switch, off at each new jam, shows a "Join the Jam" button on Discord. Links open Riff on Windows.
- **Gapless playback:** the next track of the queue now starts at the last sample of the current one, so an album plays through from one end to the other. The silence encoders leave at the ends of a track is cut; a local AAC file (M4A) made by some encoders can still hold a pause of about 30 ms. Without crossfade, repeat, "End of track" timer or another sound for the next track; a guest of a Jam follows the host as before.
- **Undo a removal:** removing tracks from a playlist, deleting a playlist or removing local files shows "Undo" for 8 seconds, by click or with the keyboard. What comes back takes its place again, and the files Riff keeps for local tracks are erased only once the 8 seconds are over.
- **Download only what is missing:** "Download all" says how many tracks are already in the downloads folder in the chosen format and leaves them out, unless "Download again the ones already here" is on. The window of a single track says when it is already there and opens the folder.
- **Explore page:** the songs and playlists charting in your country (or any of 68 others), moods and genres with their playlists, new albums, EPs and singles, and popular artists, from YouTube Music without any account. It is asked when the page opens and kept 12 hours. The "Riff" card of the sidebar gives way to "Home" and "Explore", and "Radio" moves to the "For you" header of the home page.
- **Slowed, nightcore and rain per track:** in the expanded player and in the Audio window, one click changes the current track and only it; the pin keeps that sound for the next time it plays, and the next track gets the general sound back. A track with another sound starts without crossfade. In a Jam the pills set the shared sound and nothing is kept per track.
- **Rain and vinyl ambiences** (Audio FX), computed by Riff, without any file, and included in downloads "with effects". Presets "Slowed" and "Slowed + reverb + rain". In a Jam they stay local.
- **Complete French interface:** every text of the interface, counts and dates included, is translated without any online service. A test refuses a new text without its French.
- **Immersive theme mode** (Settings, Appearance, off by default): the whole window takes the colors of the cover playing, with a one-second fade between tracks. Brightness, blur, color mix and panel opacity can be set. Made by Farine.
- **Glass buttons** (immersive mode, on by default): the secondary buttons let the background through. "Glass buttons" in the settings of the mode turns it off.
- **Local crash report:** when Riff panics, a report is written in the `logs` folder (version, system, thread, message, stack, last lines of the log, secrets and home folder masked). The 5 most recent are kept. The next launch says Riff closed unexpectedly and offers to open it, as does Settings, About. Nothing is sent.
- A crash of the audio engine is now told ("Sound stopped working. Restart Riff.") instead of leaving Riff silent; a crash of the audio renderer reopens the output, five times in a row at most.
- **YouTube Music account (Windows, off by default):** likes and dislikes made in Riff are sent to the account, one click at a time; "Sync now" reads the liked songs; refreshing the home page opens "For you" on what YouTube Music proposes, sorted on your computer and completed by Riff, and reads the history of the account once a day at most, so that what you play on your phone counts too. "Read my account once a day" does the same without a click; it is switched on when you accept the warning and sign in, off for an account connected before, and stops at the first sign of Google. "Sign out" takes out all that came from the account but your likes. YouTube Music runs out of sight in WebView2, only when needed. YouTube's terms forbid this kind of access and Google could suspend the account: Riff says so before the sign-in.
- **Google Takeout import:** listening history (`watch-history.json`) and playlist CSV files, without any account (Settings, Integrations, "YouTube Account").
- **For you:** a home row of up to 24 new songs without any account, drawn once a day on your computer from what you listen to and the songs listed around it, without any request. "Refresh" answers at once; with only files of your own it works without network. Columns say why ("Because you listened to …", "Never played from your library", "More to discover"), and "Discovery mode" keeps the artists you never heard nor liked. "Radio" plays the row, then goes on without end. Only a new listener still gets the radios of the artists picked on the home card. Listens and early skips are counted locally in `listen-stats.json`.
- Right click on a song of "For you" opens the track menu, with "Block track" and "Block artist".
- Without any network connection, the online home rows are hidden; a failed refresh keeps the mixes on screen.
- Recommendations never hold a liked song nor a cover of one, and no longer fall back on a chart or on generic searches.
- **Release notifications:** optional (Settings, Advanced, off by default). Checks MusicBrainz for new releases of followed artists at launch then every 6 hours, shows them in a "New releases" section on the home page, with a toast. Sends the followed artist names and your IP address to `musicbrainz.org`; details in `docs/PRIVACY.md` and `docs/SERVICES.md`.
- **Choose another version** (track menu): lists the results found for an online track; the chosen one is kept for this track, for playback, download and sharing. "Automatic" goes back to the usual search.
- **Search bar:** your own titles, artists, playlists and albums from the first letter, a pasted YouTube, Spotify, Apple Music, Deezer, SoundCloud or Yandex link that opens by itself, arrow keys, and YouTube suggestions if you accept them (your typing is then sent to Google, see `docs/PRIVACY.md`).

### Changed
- **Sidebar:** "History" and "My files" are under "Explore", in the same order with the bar open or collapsed; "+" next to "Playlists" makes a new one; "Settings" has its name at the bottom. The audio presets are in the playback bar only.
- **Playlist page:** "Delete playlist" is the last line of the "…" menu, with "Undo" instead of a question.
- **Search:** a search without results says it in large, offers the other platform and your recent searches; durations missing from a reply are filled from what Riff already has; the field is empty outside the results and filled again on the way back. Durations past an hour read `1:44:20` everywhere.
- **Lyrics:** the line to come reads clearly (3:1 contrast at least) in the panel, the full-screen view and the compact window; the others keep their fade.
- **History and My files** have a page title, and the covers of "Jump back in" are rounded like their card.
- **Liking** has one word: "Like", "Unlike" and "Liked songs" everywhere, instead of "favorites" in places.
- **Downloads** go to a `Riff` folder in the Music folder of the system instead of `D:\Downloads`. A folder you chose stays, and so does the former one when it already holds titles downloaded by Riff. When the Music folder cannot be written, the first download asks for a folder.
- **Volume without effect:** a sound that no setting raises now leaves Riff as it is in the file. The output limiter ran all the time and added 1.14 dB: everything is a little quieter than before. It still comes in as soon as an effect, the equalizer, the rain or a positive gain would saturate.
- **SoundCloud:** the AAC stream at 160 kbit/s is preferred over the MP3 at 128 kbit/s; the MP3 stays the fallback, and what a shared link uses.
- **Audio quality:** two choices, "Data saver" and "Best quality" (the default). "Medium" and "High" played the same stream.
- **Less memory:** in the notification area, Riff closes its window for good after 5 seconds and takes about 35 MB instead of 160; music and media keys go on, and the window comes back where it was, scroll positions included. Window open, the covers of the lists and cards stay on the graphics card only, cut to the size they are drawn at. (Windows for the notification area.)
- **Expanded player:** title, artist, heart and "Dislike" are under the cover, over the colors of the cover; on the right, "Next up", "Lyrics", "Sound" and "Jam" are tabs, and no button closes the view any more. The effects of the track and their pin are in "Sound"; an effect in use shows as one pill under the title.
- **Size of the interface:** `Ctrl` and `+`, `-` or the mouse wheel change it, `Ctrl` + `0` goes back to the default, up to 150 %. On a screen wider than 2200 px, a first launch starts at 120 %.
- **Home and Explore** are written larger, like the lists: 22, 16 and 14 px, with wider columns of songs.
- **Settings pages:** "Appearance" is split into "General", "Appearance" and "Home and sidebar". Every page and "Account" stay in sight on the left, lists of choices stand on the right of their name, and the search finds everyday words ("zoom", "text", "timer"). "Check for updates" is always there; its switch and the "Compact window" row are gone (the title bar has that button).
- **Logo:** only at the top of the window. "Home" has a house, an account without a photo a silhouette.
- **One right column:** "Next up", "Lyrics" and "Jam" are three tabs of the same column. A button changes what it shows, or closes it; the Jam card no longer opens over the page. The cover only stays with the lyrics, so "Next up" shows more tracks, with larger covers and names.
- **"Refresh" in "Next up"** takes the place of "Clear": the songs Riff chose (radio, "For you", "Right now", mixes, what follows a list) make way for others, and a shuffled list is drawn again. The current song and those you added stay, "Undo" gives the queue back, and nothing changes if nothing new is found. Not for a list played in its order, nor in a Jam.
- **"Next up"** opens on the song that plays, with what came before dimmed above it, and follows it from song to song. It stays where you scrolled it, and under the pointer after a click.
- **Full speed of the screen:** the animations follow the refresh rate of the screen, up to 240 Hz, when the window is maximized and in the expanded player and the full-screen lyrics. In a window they stay at 60 Hz; a computer that cannot keep up gets half the rate.
- **Progress bar:** it glides between two positions of the sound instead of moving by steps.
- **Album page:** the cover and the back button stay in place while the songs scroll; in a narrow window, only the back button does.
- **Covers of proposed songs:** "Right now", "For you", the mixes and "Next up" now load the covers on screen, instead of showing only those already on your computer. YouTube's image servers can then tell which songs Riff proposes; see `docs/PRIVACY.md`.
- **Page of a mix:** its rows show their covers, like "Liked songs".
- **Sound window:** it takes the place of the right column when it opens, and gives it back when it closes. Its buttons are in the playback bar and in the sidebar.
- **Playback bar:** the heart and "Dislike" stand beside the title; "Jam", "Next up", "Lyrics" and "Sound" are on the right, down to the narrowest window. A right click anywhere on the bar opens the menu of the track, now without what the bar already does (like, play next, add to queue).
- **Style of the playback bar** (Settings, Appearance): the progress bar is a plain line, or the moving wave of before; the cover is a still square, or the turning shape of before. The plain ones are the default, and ask for no animation while the music plays.
- **Rows of cards** (home, Explore, search, artist pages, my files): an arrow on each side that has more turns a page, with the mouse or the keyboard.
- **"Right now":** a column has a title only when it has something to say; "Good for right now" is gone.
- **Immersive and Auto themes:** with another cover, every color fades in one second with the background, instead of the buttons changing at once.
- **Search results:** the best result takes the width of the page, with "Play" and "Radio" or "View page", and every song stands in one list under it. "Show all" opens the tab of a section.
- **Next track at once:** "Next", and each extract of a blind test but the first, start almost without a wait: Riff opens the following track ahead, once you have heard 5 seconds of the current one (about 0.5 MB).
- **Artist pages:** a discography opened with "Show all" is kept, like the artist page, instead of being asked again.
- **Daily Mixes** have their own home row.
- A song without a radio now gets the radio of its artist. The Deezer recommendation engine is gone: Deezer no longer receives anything for recommendations or radio. Plugins keep `vibe`, answered on your computer without any request: from the tracks the plugin gives, or, with the `library` permission, from the songs already listed around them.
- **Russian and Ukrainian** are complete: choosing one of them no longer sends any interface text to Google or DeepL. No native speaker has reviewed them yet.
- **Equalizer:** the ten sliders are visible in full, with five ready curves (Flat, Bass, Vocal, Crisp, Night). The Lows, Mids and Highs sliders are gone, their values are carried over to the ten bands.
- **"Trending now"** is the chart of your country on YouTube Music, with its YouTube videos, instead of the iTunes or Deezer chart. Your country and the interface language are sent for it, see `docs/PRIVACY.md`.
- YouTube Music pages are downloaded compressed.
- **Normalize volume:** each track now plays at one fixed level, set before its first sound, instead of a gain adjusted while it plays. The level comes from YouTube, or is measured during the first listen and applied from the next one. On for new profiles.
- **Half as many settings, on 9 pages instead of 14:** Appearance (interface, theme, sidebar and home order, theme files), Playback (with the former Tracks page), Lyrics, Integrations, Storage, Advanced, Plugins, Account and About. A saved page opens the one that absorbed it, and the search also knows the names of the merged settings. A removed setting stays in the settings file and has no effect; importing from Riff ignores its key, and the account export no longer writes it.
- The visualizer of the playback bar is one choice: off, small or wide. Each home section has its own switch in the order list, and a hidden one sends no request. The Discord services, the playlist import services and both jam servers are each grouped, the last two behind a "Show" button.
- **Lyrics translation** is one choice, "Off" or a language. Choosing a language, or an interface language other than English or French, is the consent to send texts to Google or DeepL; the text saying so is under both choices. An update never gives it: a profile with the translation off still sends nothing.
- **Artist and album pages** come from YouTube Music: popular songs, albums, singles and EPs, videos, playlists and related artists. Their tracks are YouTube videos, no longer searched by name before they play. "Show all" lists the songs or the whole discography, long albums and playlists load entirely, and the radio of an artist is YouTube Music's. An album saved earlier opens as before. An artist not found, or without network, shows the tracks of your library. Under 760 px, the card of an album goes above its tracks.
- **One right column:** the cover, then "Next up" or the lyrics, always in the same place; the chosen view is kept from one launch to the next, and there is no column without a track. "Next up" shows the whole rest of the queue, with drag to reorder, removal and a mark on tracks added by hand; the expanded player has the same list.
- **Laptop screens:** the track title and the volume stay in the playback bar, and the buttons that no longer fit move into a "..." menu. Under 1200 px wide, the right panel is closed and its button opens it over the page. The window can be shorter on a small screen, the import and "Riff" cards adapt, and a menu taller than the window scrolls. In immersive mode, the import card is translucent.
- **Lyrics:** faster and more accurate. lrclib is asked first and the version with the closest duration is picked; YouTube Music answers, by video, when lrclib has no synced lyrics or is slow; Genius only for the same title and artist. The source is named under the last line. Word-by-word timing from NetEase now goes over `https://` and only with online lyrics on.
- **Shuffle:** every track of the queue plays once before any of them comes back, and it follows your habits: what suits the time of day comes earlier, what you skip comes later. In a Jam it stays plain chance.
- **Plugin API:** error messages returned to Rhai scripts and plugin lifecycle reasons are now in English, for example `permission denied: <permission> (<function>)` (was `permission refusée : …`), `timed out` (was `délai dépassé`), `HTTP <status>` (was `réponse <status>`), `<n> consecutive failures, last: <message>`. Plugins that match the old French texts must be updated. Reasons already saved for disabled plugins stay in French until the plugin is re-enabled.
- Error messages shown as is in the interface (audio output, decoding, file import, theme files, plugin files, code editor) are now in English in every interface language.
- Code comments, logs, and internal messages are now in English. `docs/plugins/PORTAGE.md` is renamed `docs/plugins/PORTING.md`.
- **After a list:** what follows is now chosen on your computer, from what you listen to and new songs beside it, and the endless "For you" radio works without network. After three of its songs skipped in a row, it changes genre. The radio of a song moves up the artists you listened to lately.

### Removed
- **Pinned songs, renamed songs, banners:** pinning a song to the top of a list or to the sidebar, renaming it, and the "Customize cover & banner" window are gone. Nothing is erased from your files: a renamed song keeps its name, a cover already chosen stays, and the old pins and banners are kept without being shown.
- **Settings, with the value everyone now gets:**
  - Window: hidden title bar (off), search position (middle), regular YouTube search (off; a saved "youtube" platform goes back to YouTube Music, tracks already in the library play as before), hidden or compact engine buttons (off), play button background (on), home layout (rows), multiple instances (off), desktop and menu shortcut button.
  - Theme: hue (the accent swatches and hex field stay), tinted background (off), highlight buttons (on), mesh gradient and its settings (off).
  - Visualizer: opacity 22 %, sensitivity 100 %, smoothness 55 %, not connected; in full screen, shown with lyrics at 85 % over a 22 px background blur.
  - Banners: banner of the current track, global banner image, fit (zoom), blur 3 px, opacity and fade 100 %, background image opacity 100 %, blurred cover background (off).
  - Playback and lists: smooth preset transitions (on), "Save sound settings" (the sound is always kept), classic rounded rows (off), Albums and My files tabs (always shown; Albums was hidden by default), artists and albums in search (always shown), like every track of a saved album (off). Discovery mode is now only the button of "For you" on the home page, and has no effect while that section is hidden.
  - Lyrics: auto-scroll (on), speed 1x, word source (automatic), word style (gradient), gradient softness 2 %, auto-translate (off).
  - Discord: time (progress bar), cover (on), album on hover (on).
- **Artist pages from Deezer, iTunes, Last.fm and Wikipedia:** Wikipedia is no longer contacted, and Last.fm only serves scrobbling.
- The floating "Now playing and queue" panel, the "Queue" page and its sidebar tab, replaced by "Next up" in the right column. "Recently played" stays in History; the multiple selection of the queue is gone.
- **Lyrics sources:** Musixmatch, Kugou and NetEase line lyrics, and the "Lyrics source" setting.
- **YouTube cookies:** Riff no longer reads, stores or sends any, for playback and `yt-dlp` included. The `cookies.txt` and Firefox imports are gone, and the `yt-cookies.txt` of an earlier version is deleted at launch. Tracks that YouTube keeps for signed-in users (age limit, private, members only) no longer play.
- **Google sign-in:** the YouTube Data API connection (Settings, Integrations, "Google and YouTube") and its library import are gone, along with the hosts `accounts.google.com`, `www.googleapis.com` and `oauth2.googleapis.com`. The `googleClientId` config key and `RIFF_GOOGLE_CLIENT_ID` are no longer read. At launch, Riff deletes the leftover `google-auth` keyring entry. Nothing is sent to Google for this: if you had connected it, remove Riff from your Google Account third-party access.

### Fixed
- **"Next up"** no longer loses the songs before the one you click or skip to.
- **Sync Windows wallpaper:** when Explorer does not take the new image, Riff asks it directly. A program that draws over the desktop, such as Wallpaper Engine, is named in the settings of the option.
- **Covers** of songs imported from YouTube and of "For you" are sharp in the large views, and one that could not be loaded is asked again by itself, after 5 seconds the first time.
- **Full-screen lyrics:** nothing overlaps in a small window, and the cover no longer jumps when the song changes.
- **"Create an image":** a sharper cover, on a background that matches it.
- The heart of the album page is in line with the buttons beside it.
- **Available offline** keeps SoundCloud tracks served in segments, which is nearly all of them: the segments are joined into one `.m4a`.
- In the compact window, the words still to sing read clearly over a bright cover with the immersive theme.
- The name of the audio output is readable in the full-screen view with a light theme.
- Cutting a song works when the downloads folder takes no file: its waveform is made in the data folder of Riff.
- **Banner of an artist page:** loaded at 1920 px instead of 560, so it is no longer blurred.
- **Covers in the expanded player** are sharp: Riff asks for the largest image there is (`maxresdefault.jpg` on YouTube, 1400 px on YouTube Music), then for the next ones. Small covers of videos are sharper too.
- **Covers from YouTube videos** no longer show black bars above and below, or on both sides. Square covers are left as they are.
- With an interface size other than the default, the window comes back where it was closed instead of closer to the corner of the screen.
- **Listening figures after a Jam:** the first track played after leaving a Jam as a guest is counted; it was taken for the last track of the Jam. A track masked by a blind test is never counted, even when the next one is late.
- **Windows without the Visual C++ runtime:** Riff starts. It asked for `VCRUNTIME140.dll`, which a fresh Windows does not have; the runtime is now part of the executable.
- **Unplugged screen (Windows):** a window, or the mini lyrics, left on a screen that is no longer there opens on the main one, instead of out of reach.
- **Launch with a sleeping network drive:** the window opens at once when the last track played is on a network share that does not answer. It could take some 20 seconds.
- **Saving on Windows:** a file read at that moment by an antivirus or a backup is written a little later, instead of not at all.
- **Open folder (Windows):** a folder whose name holds a comma opens, instead of another one.
- **Download window:** the cover of the track always shows. It stayed empty when nothing else on the page used it.
- **Storage settings:** a long folder path goes on to the next line, instead of running under the buttons.
- **Play button:** pressing Play on a track that is no longer loaded (YouTube refused it, a blind test in a Jam just ended) plays it with the bar in the right state. Until then the sound started while Riff said "paused", so it could not be paused and the guests of a Jam stayed silent. After a blind test in a Jam, the track also resumes where it was.
- **Downloads:** the file carries the title and the artist shown by Riff. A remix had the name of its YouTube channel as artist.
- **Next at the end of the queue:** when no radio follows, the sound stops with the bar, instead of playing on while Riff said "paused".
- **Without network:** a track that is not saved says "Offline" within ten seconds, instead of loading for more than a minute; in an offline playlist it is skipped at once.
- **Covers:** one cover that fails or takes more than 6 seconds no longer hides those of the same server for 10 minutes. On YouTube Music, that was nearly every cover, banner and artist picture.
- **Lyrics translation:** Google refused every request of Riff, and the lines silently stayed in their language.
- **Discord on macOS:** the activity shows. Riff looked for Discord in a folder it never uses there. The name of the Discord account is no longer written in the log.
- **Vinyl:** its crackles are clearly heard.
- **Lower the vocals:** they leave and come back over half a second instead of at once, what is left no longer leans to one side on a record that is slightly louder there, and a tab at the top of the full-screen view tells that its settings are there.
- **Lyrics in the Discord status:** the line sent is the one about to be sung, 2 seconds ahead, to make up for the time Discord takes to show it. Still one every 5 seconds at most.
- **Joining a Jam:** a guest starts at the position of the host at once. Until then, the guest was late for a few seconds, by the time since the last message of the host, then jumped.
- **Jam panel:** the name field shows the name the others will see, instead of staying empty.
- **Audio window in a Jam:** "Only for you" has its own line under "Volume gain", it was cut in French.
- **Company proxy:** behind a proxy set on the PC, search, playback, covers and downloads all go through it, including one known by a private name or written per protocol in Windows. Settings shows the proxy in use, or says that an automatic proxy script (PAC) cannot be read.
- **Proxy typed in Riff:** once Riff is restarted, it now serves the whole app (search, playback, downloads, updates, account page), not `yt-dlp` alone, and comes before the proxy of the PC; its password no longer shows in the arguments of `yt-dlp`. A Jam and the images outside the known cover hosts still go direct. A proxy that does not answer, or an address Riff cannot read, leaves Riff offline and is said; "Test" no longer needs `yt-dlp`.
- **Chosen version:** the version picked with "Choose another version" is remembered for the track even once it is in no list and has left the history; in a Jam, a track plays the version of who added it.
- **Local files:** their duration is read from the file header (MP3, FLAC, M4A, WAV, Ogg, Opus) and shown in "My files"; files of followed folders added before are read once more. An unknown duration is left blank.
- **Expanded player:** the mouse wheel scrolls the sound pills of the track when they do not all fit.
- **Home titles:** the titles of "Jump back in" and "Trending now" open the track menu on right click (or Shift+F10), like the others.
- **Followed folders:** adding a folder past the 50 Riff follows now says so, instead of reading it once in silence.
- **Crossfade without a dip:** the two tracks now keep a constant level from one end of the fade to the other, even when the next one is slow to open, and both go through the equalizer, the effects and the limiter. Choosing a track during a long crossfade no longer leaves the old one sounding underneath.
- Lyrics search no longer damages names: accented and Japanese letters stay, and "feat", "hd" or "4k" are only removed as whole words. Lyrics of a longer or shorter version no longer come with shifted times.
- A network cut no longer leaves a track without lyrics until the next launch.
- A track that cannot be found no longer plays, nor downloads, another song instead: search results of YouTube, SoundCloud and `yt-dlp` are checked against the title, the artist and the length. Not found: Riff says so and goes on to the next track, three in a row at most.
- Opus and WebM files play: a track downloaded in Opus, or kept by the old Riff in its cache, could not be read, and the online version was not tried either. Opus files can also be added to the library.
- Title, artist, album and cover of imported M4A, Ogg and Opus files are read, instead of the file name only.
- M4A files: jumping back once the end of the track was already read no longer leaves silence.
- A file that crashes the decoder is reported like an unreadable one, instead of a silent track.
- A download or an export never replaces a file of the download folder any more, its own original included: it is named "Artist - Title (2)". A failed export no longer deletes an earlier file of the same name, and a failed download no longer removes the one of a longer title that starts the same. What an interrupted download left in `.tmp` is removed.
- Downloads with a `%` in the title or in the folder, or with a very long title or artist, no longer fail or get another name.
- Files from someone else can no longer crash Riff or fill the memory: account files, Apple Music CSV, lyrics, track and trim times, WAV without a sample rate.
- An imported file can no longer make the library unreadable at the next launch (values nested too deep), open a network share, fill the memory, or give settings that cannot be read again. An audio of more than 3 hours is refused by the effects of a download instead of closing Riff.
- A plugin can no longer crash Riff with deeply nested values, hold the interface with endless requests, grow the queue without end or forge log lines. Limits: `docs/plugins/README.md`.
- Plugins: one that was just disabled no longer starts again, a file replaced on disk stops the old code, and only the permissions shown at the time of the click can be accepted. Two Riff open at the same time no longer undo each other's choices.
- Opening an album of an artist page could show an album of another artist that has the same number at iTunes.
- A network failure is no longer remembered as "no album", "no such artist" or an empty artist page.
- Spotify import: up to 20,000 liked tracks instead of 5,000, and what was left out is said.
- Lyrics translation: lines without an answer and a click that fails are said, also with automatic translation.
- Windows installer: an update no longer stops because Riff runs in another Windows account, Riff comes back if the installation gives up, and uninstalling removes "Start with Windows".
- Jam: a guest can no longer make the host change tracks or resend the queue without end.
- Diagnostics also hide the short form of the home folder (`C:\Users\JANEDO~1`). Two Riff no longer lose the log of each other.
- Jam: a refused peer that does not read no longer keeps a place, and a reconnection never moves to another host.
- Interface languages translated online: a text with a URL no longer shifts the translations of the next ones; dictionaries already shifted are fetched again.
- An update installer stays locked between its verification and its launch.

### Security and privacy
- The exported account (`.rfacc`) no longer contains the proxy address, which may hold a password, nor the paths of the background, banner and avatar.
- With a DeepL key, lyrics and interface texts are never sent to Google, even when DeepL fails or the system vault cannot be read; the failure is said, unless translation is automatic.
- Logs reduce every URL to its host, and the diagnostics to copy hide the home folder. `riff-app.log` is limited to 1 MB, plus the previous one.
- Jam: names lose invisible characters, a guest no longer trusts the texts sent by the host, a rendezvous packet dated in the future is refused.
- Windows: another account of the PC can no longer take the place of the running Riff to receive the names of the files you open.
- `docs/PRIVACY.md` lists the requests of the home page at launch and those of an update.
- From 1.1.0, release files carry a provenance attestation, checked with `gh attestation verify`.
- Windows: the uninstaller offers "Delete my YouTube session", never ticked in advance.

## [1.0.0] - 2026-11-26

First public release.

### Added
- Native Rust application (iced 0.14.0): port of Riff 44.1.1, without Electron or an embedded browser.
- Rust audio engine (`symphonia` decoding, `cpal` output): 10-band equalizer, reverb, distortion, compressor, normalization.
- Search and playback for YouTube, YouTube Music, SoundCloud; covers, artists, and albums via Deezer, iTunes, Last.fm, Wikipedia.
- SoundCloud HLS playback (unencrypted AAC fMP4): segments streamed on demand, accurate duration and seeking, YouTube and SoundCloud tracks mixed in the same playlist.
- Synchronized lyrics (lrclib, Genius, Kugou, NetEase, Musixmatch), karaoke, right-to-left text, optional translation (Google, DeepL).
- Visualizers, blurred cover background, per-track banners and covers, compact window, sleep timer, themes and theme editor.
- Playlist import from Spotify, Apple Music, Yandex Music, Deezer, SoundCloud, YouTube, and export files; first-launch import screen and report (original Riff data read in read-only mode).
- Jam: shared listening over the Internet with up to 7 friends (playback bar button, invite code, end-to-end encrypted `iroh` transport). Shared queue mixing YouTube and SoundCloud, synchronized play, pause, seek, and additions, "Added by" label in the queue, automatic reconnection, "Jam relay URL" setting. No connection outside a jam; details in `docs/PRIVACY.md` and `docs/SERVICES.md`. Interface in English, French, Russian, and Ukrainian.
- Discord Rich Presence, Last.fm scrobbling, system media session, system tray, global hotkeys, single instance.
- Rhai plugins (sandboxed with no filesystem or network access, declared permissions): documentation and `hello.rhai` and `better-shuffle.rhai` examples in `docs/plugins/`.
- `riff-app lyrics` command.
- On-demand update check (button in "About", can be disabled).
- Signed updates (Windows): "Download and install" downloads the installer on click, verifies its minisign signature (embedded public key) and published SHA-256, then runs it silently; missing or invalid signature = rejected. Maintainer procedure: `docs/RELEASING.md`.
- On-demand download of `yt-dlp` and ffmpeg, with SHA-256 verification.
- Documentation: README, LICENSE, NOTICE, `docs/PRIVACY.md`, `docs/SERVICES.md`, `docs/BENCHMARKS.md`.
- GitHub Actions CI (formatting, Clippy, tests on Windows, Linux, and macOS, `cargo deny`, `cargo audit`, no telemetry).

### Changed (intentional differences from Riff 44.1.1)
- JavaScript plugins are incompatible (replaced by Rhai); a `.js` file is listed as "incompatible" and never executed.
- Not ported: CSS themes and custom CSS (`riff_custom_css`), Monaco editor (replaced by a native code editor), welcome screen (replaced by the import screen), home carousel, video and GIF backgrounds, performance mode, wavy progress bar, automatic updates.
- Tracking parameters stripped from URLs (`clean_url`).
- "Share" copies the direct track URL instead of a `riff.hs.vc/share` link (which sent title, artist, and duration to Riff's server); a track without a public URL (local file) has no link, indicated by a toast.
- Translation disabled by default, with a warning about sending data to Google or DeepL.
- Application update check on click only, never in the background.
- Crossfade blocked when the "End of track" sleep timer is active.
- No cancellation for batch downloads; the "Downloaded N tracks" toast does not show the folder.
- Per-track cover and banner: PNG and JPEG only.
- Karaoke: 1.5 px blur not ported; fonts limited to those installed on the machine.
- File import without a progress bar.
- The Spotify banner is only hidden when a playlist exists; its button opens Settings, Integrations.
- Buttons use Unicode glyphs instead of Riff's icons.
- `riff-app lyrics` outputs the whole line, not word by word.
- Discord: "Show artist in Discord status" is replaced by activity settings (Settings, Integrations): "Discord status" (Riff, Artist, Track, Track - Artist, migrated from the previous toggle), "Discord time" (progress bar, elapsed time, hidden), "Discord cover", "Show when paused" (off by default, like Riff), "Album on cover hover". A track without a public cover shows the Riff icon hosted by Discord. Seeking updates the timestamp. Labels translated into `fr`, `ru`, and `uk`, the latter two unreviewed.
- Strings added outside Riff: "File too large (20 MB max)", "Could not save the setting.", and 47 strings for the import screen and report, translated into `ru` and `uk` without review.

### Known issues
- No accessibility tree (iced 0.14.0 limitation): a screen reader is unusable.
- Encrypted SoundCloud streams (FairPlay) cannot be played.
- Linux and macOS: built and tested in CI, never launched on screen.
- AMD driver: `DRIVER_WARMUP_FRAMES = 240` required on DX12 on the development machine; other GPUs not tested.
- Plugin editor: no line numbers or current line highlighting; opening capped at 128 KB.
- Plugins: `better-shuffle` search expansion never triggers; learning from skipped tracks (`skipSec`) is not ported.
- Kugou and NetEase are queried over plaintext `http://`.
- Packages will not be signed (neither Authenticode nor Developer ID): see the README.
- `ru` and `uk` translations unreviewed.

### Security
- Zero telemetry, verified by `deny.toml` and a test.
- Secrets (Spotify, Last.fm, Google tokens, DeepL key) stored in the system keyring.
- Network hosts restricted to a fixed allowlist; tool downloads verified by SHA-256.

[Unreleased]: https://github.com/pouskit/riff-rs/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/pouskit/riff-rs/releases/tag/v1.0.0
