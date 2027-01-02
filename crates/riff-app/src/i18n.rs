//! Translations: built-in dictionary, core cache, then the English string.

use riff_core::discovery::format_thousands;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Translation cache subfolder in the data folder.
pub const CACHE_DIR: &str = "i18n";

/// Strings shown by the shell, sent to `/api/i18n-batch` if network translation is enabled.
pub const UI_KEYS: &[&str] = &[
  "General",
  "Appearance",
  "Home and sidebar",
  "Images",
  "Playback bar",
  "Progress bar",
  "A plain line, or a wave that moves with the music",
  "Straight",
  "Wavy",
  "Cover",
  "A still square, or a turning shape with a ring",
  "Normal",
  "Animated",
  "Visualizer",
  "In the playback bar: small on the right, or wide behind it",
  "Small",
  "Wide",
  "Drag to reorder the sidebar and the home page, and show or hide its sections",
  "Background image",
  "Background blur",
  "Disables visualizers and blur effects, limits animations to 30 FPS",
  "Jam servers",
  "Where jams connect: leave empty for the default relays and code server.",
  "Playlists (JSON)",
  "Save all playlists to a JSON file, or restore them from one",
  "Playlists from Spotify, YouTube, SoundCloud, Deezer, Apple Music and Yandex.",
  "Show",
  "Hide",
  "Choosing a language other than English, French, Russian or Ukrainian sends interface texts to Google, or to DeepL if a key is set.",
  "Choosing a language sends lyrics to Google, or to DeepL if a key is set, and interface texts if the interface is not in English, French, Russian or Ukrainian.",
  "Edit",
  "Configure",
  "No blocked artists or tracks",
  "Displays [E] badge next to tracks with explicit content",
  "Performance mode",
  "Reduce motion",
  "Replace spring animations with simple fades",
  "Blocked items are hidden from recommendations and auto-skipped",
  "All these tracks are blocked",
  "How the active line moves",
  "YouTube",
  "YouTube Music",
  "SoundCloud",
  "Apple Music",
  "Deezer",
  "Yandex Music",
  "Sync",
  "Word",
  "Line",
  "No lyrics",
  "Loading...",
  "Cancel",
  "Save",
  "Recording",
  "Restart",
  "Save and exit",
  "lines synced",
  "Tap a line or press Space on beat",
  "Add lyrics first using the edit button, then sync them",
  "Click or tap each line when you hear it",
  "Sync restarted",
  "Synced lyrics saved",
  "Lyrics saved successfully",
  "Lyrics removed",
  "Home",
  "Search",
  "Search tracks, artists, or albums...",
  "Liked songs",
  "Albums",
  "All",
  "Songs",
  "Artists",
  "My files",
  "History",
  "Playlists",
  "Settings",
  "About",
  "Accent color",
  "Account",
  "Add a description...",
  "Add files",
  "Add folder",
  "Riff keeps {count} local files at most: some files were left out",
  "New files in this folder will appear at each launch",
  "Your folders are up to date",
  "Folders",
  "Stop following “{folder}”",
  "Reading your files…",
  "Add to playlist",
  "Added to queue",
  "Playing next",
  "Advanced",
  "Artist",
  "Auto (album)",
  "Autoplay similar tracks",
  "Bio",
  "Blocked artists & tracks",
  "Brightness",
  "Classic",
  "Clear",
  "Clear search",
  "Clear history",
  "Close",
  "Couldn't load recommendations",
  "Create",
  "Create playlist",
  "Crossfade",
  "Customize sidebar & home layout",
  "Dark",
  "Delete",
  "Delete playlist",
  "Dislike",
  "Do you like these tracks?",
  "Export as JSON",
  "Exported 1 playlist",
  "Expressive",
  "Favorite artists",
  "For you",
  "Daily Mixes",
  "Morning mix",
  "Afternoon mix",
  "Evening mix",
  "Night mix",
  "On repeat",
  "Rediscover",
  "no lyrics",
  "Because you listened to {artist}",
  "Because you like {artist}",
  "Pick 3 artists you like",
  "Riff fills “For you” with their radios and artists like them.",
  "Search for an artist",
  "Create my mixes",
  "No artist found",
  "Interface font",
  "Custom color",
  "Move up",
  "Move down",
  "Restart Riff to apply",
  "System",
  "Playback",
  "Best quality",
  "Home sections",
  "Integrations",
  "Intensity",
  "Interface language",
  "Jump back in",
  "Right now",
  "Often in the morning",
  "Often in the afternoon",
  "Often in the evening",
  "Often at night",
  "What you play in the morning",
  "What you play in the afternoon",
  "What you play in the evening",
  "What you play at night",
  "Your weekend songs",
  "Your weekday songs",
  "On repeat these days",
  "Almost every day",
  "Heard these last days",
  "Loved, left aside lately",
  "Time to hear them again",
  "From your liked songs",
  "Light",
  "Like",
  "Data saver",
  "Native themes",
  "Neutral",
  "Nickname",
  "No liked songs yet. Use the heart on a track to like it",
  "No local tracks in library yet.",
  "No native theme found.",
  "No playlists yet",
  "No recently played tracks.",
  "No saved albums yet",
  "No saved albums yet. Save albums from the album view.",
  "Your library is empty. Add some music to get started",
  "No settings found.",
  "No tracks found for this artist.",
  "Palette style",
  "Play",
  "Playback queue",
  "Playing For you",
  "Playlist",
  "Playlist deleted",
  "Manual order replaced",
  "Playlist name",
  "Playlist title",
  "Plugins",
  "Plugins are not available in this version.",
  "Popular Songs",
  "Singles & EPs",
  "Fans might also like",
  "From your library",
  "Try again",
  "Loading more tracks",
  "Queue is empty. Play a track to start.",
  "Radio",
  "Refresh",
  "Remove",
  "Removed from Local Files",
  "Choose another version",
  "Automatic",
  "Current choice",
  "No versions found",
  "Not found on YouTube Music: {title}",
  "YouTube plays this track to signed-in users only: {title}",
  "No longer available on YouTube: {title}",
  "YouTube refuses this connection for now. Try again later or on another network.",
  "Reset order",
  "Riff",
  "Listen to a few songs first: For you learns from them.",
  "Never played from your library",
  "More to discover",
  "Search liked songs...",
  "Search history",
  "Check the spelling",
  "Search on SoundCloud",
  "Search on YouTube Music",
  "Recent searches",
  "Search in playlist...",
  "Search my files...",
  "Search settings…",
  "Searching...",
  "Select all",
  "Share link copied to clipboard!",
  "Show explicit tag [E] on tracks",
  "Sidebar & home layout reset to default",
  "Sidebar navigation",
  "Song quality",
  "Storage",
  "Theme",
  "Theme mode",
  "This playlist is empty",
  "Tonal spot",
  "Tracks",
  "Trending now",
  "UI scale",
  "Also with Ctrl and +, − or the mouse wheel. Ctrl + 0 goes back to the default size.",
  "Larger interface",
  "Smaller interface",
  "Default size",
  "Vibrant",
  "Volume normalization",
  "YouTube Music is unavailable",
  "about",
  "account",
  "advanced",
  "auto",
  "banners",
  "custom-themes",
  "dark",
  "integrations",
  "interface",
  "light",
  "plugins",
  "storage",
  "theme",
  "tracks",
  "10-band Equalizer",
  "Audio",
  "Audio FX",
  "Audio output device",
  "Audio settings",
  "Sound",
  "Audio settings reset",
  "Last.fm API secret could not be saved securely; enter it again after restarting Riff.",
  "Last.fm login could not be saved securely; reconnect after restarting Riff.",
  "Bass Depth",
  "Default device",
  "Distortion",
  "Echo",
  "Enhancement Engine",
  "Enhancer",
  "Equalizer",
  "fyro1.1 (Dynamic Depth)",
  "glyphs-7B (High-End Upscaler)",
  "High Quality",
  "High-End Air",
  "hqmusic-3 (Harmonic Restorer)",
  "Every track plays at the same loudness",
  "Flat",
  "Bass",
  "Vocal",
  "Crisp",
  "Night",
  "Muffled",
  "Rain",
  "Vinyl",
  "Original",
  "Sped up",
  "Bathroom",
  "Keep for this track",
  "This track",
  "All tracks",
  "Normalize volume",
  "Party bathroom",
  "Pitch",
  "Reset audio settings",
  "Reverb",
  "Speed",
  "Speed (pitch)",
  "Vocal Clarity",
  "Volume gain",
  "Output",
  "Preset name...",
  "Presets",
  "Reset",
  "Save preset",
  "Discord RPC",
  "Reconnect",
  "Discord status",
  "Show when paused",
  "Track",
  "Track - Artist",
  "Paused",
  "Anyone who sees your profile can read the line being sung.",
  "Release notifications",
  "Your library",
  "YouTube suggestions",
  "Also suggest from YouTube while typing? Your typing is sent to Google, without an account.",
  "Allow",
  "No thanks",
  "Open the whole playlist",
  "This link could not be opened",
  "This list belongs to an account, Riff cannot open it",
  "Your typing in the search bar is sent to Google, without an account.",
  "Looks for new releases of followed artists on MusicBrainz at launch, then every 6 hours. Sends the artist names and your IP address.",
  "New releases",
  "Dismiss all",
  "1 new release from artists you follow",
  "Check for updates",
  "Checking…",
  "You are up to date.",
  "No public release found.",
  "Version available:",
  "Open release page",
  "Support Riff",
  "Donate on Ko-fi",
  "Download and install",
  "Downloading…",
  "Verifying…",
  "Installing: Riff closes and restarts.",
  "Update failed:",
  "Update check failed:",
  "Temporary web and partial data",
  "yt-dlp and ffmpeg",
  "Download failed",
  "Export Riff account (.rfacc)",
  "Backup full library, playlists, settings and history",
  "Import Riff account (.rfacc)",
  "Restore entire account from encrypted binary backup",
  "Sign in",
  "Sign out",
  "Everything Riff loads goes through it, except Jams and a few images. It replaces the proxy of your PC",
  "No proxies configured",
  "System proxy in use: {proxy}",
  "The proxy asks for a user name and a password",
  "The proxy does not answer",
  "The proxy address cannot be read",
  "Your proxy does not answer. Riff stays offline until it does.",
  "Riff cannot read this proxy address",
  "Riff goes through {proxy}",
  "{proxy} does not answer: Riff stays offline until it does",
  "Your PC uses an automatic proxy script (PAC). Riff cannot read it: ask for a fixed proxy address and set it in Windows.",
  "Audio bitrate and streaming format selection",
  "Minimize to tray on close",
  "Keep running in background when window is closed",
  "Legacy media key capture (Windows)",
  "Leave off to use the Windows media overlay and lock screen controls. Turning this on takes media keys away from the overlay",
  "Fetch synced and plain lyrics from network providers",
  "Highlight individual words in synchronized lyrics",
  "When the queue ends, keep playing more from the same artists, then your wave",
  "Global shortcuts",
  "Logs",
  "Open logs folder",
  "Riff closed unexpectedly last time",
  "The crash report stays on this PC. Nothing is sent.",
  "Open report",
  "Open last crash report",
  "Crash report not found",
  "Sound stopped working. Restart Riff.",
  "Version",
  "Profile avatar",
  "Click your avatar above to pick a custom photo or reset to default",
  "Save your profile, playlists, liked songs, history, and settings to a file",
  "Restore your entire Riff account from a .rfacc backup file",
  "Connected services",
  "Manage your accounts, import playlists and stream from linked platforms",
  "Reset avatar",
  "Manage integrations",
  "Native themes are JSON files. Add opens the theme editor.",
  "Only add plugins you trust.",
  "Plugins are Rhai scripts in the plugins folder. They only get the permissions you approve; delete a file and the plugin is gone.",
  "Open folder",
  "Reload list",
  "No plugins. Put .rhai files into the plugins folder or click Add.",
  "No themes yet. Click Add to create one.",
  "Old CSS theme of Riff: not importable.",
  "by",
  "Show/Hide",
  "Play/Pause",
  "Start with Windows",
  "Quit",
  "already used by another program",
  "Not available on this system.",
  "Not installed",
  "Nothing playing",
  "Compact window",
  "Create shortcuts",
  "Reinstall shortcuts",
  "Speed & Pitch",
  "Sleep",
  "Sleep timer",
  "Sleep timer: end of track",
  "Off",
  "min",
  "End of track",
  "Turn off",
  "Fades out and pauses when the timer runs out.",
  "Open audio settings",
  "Installed",
  "Apply current audio effects (Preset/High Quality)",
  "Audio format",
  "Bitrate quality",
  "Could not read the audio",
  "Download file",
  "Download track",
  "Copy share link",
  "download & options",
  "Compact mini player",
  "Lyrics",
  "Downloading...",
  "Drag the handles. The selection is also used by the download.",
  "Duration",
  "End",
  "Play selection",
  "Save trim",
  "Saved:",
  "Start",
  "Trim best part",
  "Add",
  "At most one check per day, contacts github.com.",
  "Cached audio and thumbnails will be downloaded again when needed.",
  "Change",
  "Change and move my data",
  "Change without moving",
  "Clear cache",
  "Client ID of your Spotify application. Allowed address: http://127.0.0.1/api/spotify-callback",
  "Connect in browser",
  "Connected",
  "Connected account",
  "Copy diagnostics",
  "Diagnostics",
  "Download folder",
  "Export",
  "Import",
  "Import Riff account",
  "Import from Google Takeout",
  "Import from Google Takeout?",
  "Import into",
  "Import library",
  "Importing an account will replace your current data.",
  "In-app proxy (YouTube / SoundCloud bypass)",
  "Last.fm Scrobbling",
  "Log in",
  "Log out",
  "Manage",
  "Music folder",
  "New playlist",
  "Open logs",
  "Please wait...",
  "Restart Riff to use the new folder.",
  "Scrobble what I listen to",
  "Signed in",
  "Spotify",
  "Send your ratings to YouTube Music, read your liked songs, Song mixes and history. Off by default.",
  "Sign in to YouTube",
  "Not connected",
  "Sync now",
  crate::ytm_sync::SENT,
  crate::ytm_sync::READ,
  crate::ytm_sync::TAKEOUT_HINT,
  crate::ytm_sync::RISK_TITLE,
  crate::ytm_sync::RISK_BODY,
  crate::ytm_sync::RISK_ACCEPT,
  crate::ytm_sync::DAILY,
  crate::ytm_sync::DAILY_HINT,
  "From YouTube Music",
  "YouTube stopped Riff twice: your account is no longer read by itself. You can switch it back on in Settings, Integrations, YouTube Account.",
  "Get WebView2",
  "Test",
  "Update yt-dlp automatically",
  "Use a proxy",
  "YouTube Account",
  "Your Last.fm API key and secret. The secret goes in the system vault.",
  // Lyrics, visualizers and backgrounds.
  "Lyrics translation",
  "Mesh gradient",
  "Animation speed",
  "Blur",
  "Choose file",
  "Lyrics animation",
  "Lyrics: {name}",
  "Mini lyrics window",
  "Mini lyrics always on top",
  "Online lyrics lookup",
  "Karaoke word highlighting",
  "Unsupported file: choose a PNG or JPEG image.",
  "Compact",
  "Ease in-out (Cubic)",
  "Smooth (Quad)",
  "Gentle (Sine)",
  "Ease out (Quart)",
  "Soft ease out",
  "Snappy (Expo)",
  "Linear",
  "Gradient",
  "Download",
  "Download all",
  "Download playlist",
  "Downloading",
  "Downloaded",
  "failed",
  "No remote tracks to download in this playlist",
  "Playlist link",
  "Export files",
  "Choose files",
  "No files selected",
  "Spotify → Account → Privacy → Download your data. When the archive arrives, pick Playlist1.json and YourLibrary.json here. No login needed.",
  "Go to privacy.apple.com > Request a copy of your data > Apple Music activity, unzip the archive, then pick the playlist/library files here. No login needed.",
  "Select at least Liked songs or Playlists",
  "No tracks found in the selected files",
  "No tracks selected or found to import",
  "No tracks found in selected files",
  "File too large (20 MB max)",
  "Found",
  "liked songs",
  "liked tracks",
  "playlists",
  "and",
  "Customize lyrics",
  "Toggle album cover",
  "Font",
  "Default",
  "SF Pro",
  "Serif",
  "Rounded",
  "Mono",
  "Condensed",
  "Alignment",
  "Align left",
  "Align center",
  "Align right",
  "Size",
  "Weight",
  "Line spacing",
  "Animation",
  "Smooth",
  "Slide",
  "Fade",
  "Pop",
  "None",
  "No-lyrics visualizer",
  "Nothing queued next",
  "Could not save the setting.",
  "Import your music from Spotify, YouTube Music, SoundCloud, Apple & Yandex Music!",
  "Transfer your playlists and liked songs in a few clicks in Settings → Integrations",
  "Open Integrations",
  "Import your Riff data",
  "Riff data was found on this computer. Import it into this app, or start with a clean slate.",
  "Nothing is written until you choose. Your Riff data is never modified.",
  "Start fresh",
  "Import from Riff",
  "Local files",
  "Importing...",
  "Import report",
  "Imported",
  "Invalid value, default kept",
  "No native equivalent",
  "Unknown keys",
  "Secrets",
  "Stored in the system vault",
  "Not imported, enter it again",
  "The native font is fixed at build time",
  "The native interface has no global text scale",
  "Corner radii are set per widget",
  "The native window is opaque",
  "Blurring what is behind a panel is not available",
  "Icons are Unicode characters",
  "No SVG rendering for the home button icon",
  "The native progress bar has no wavy shape",
  "The native progress bar has no knob",
  "The native progress bar has no canvas background",
  "Cursors are set per widget, not globally",
  "The Advanced section is always visible natively",
  "There is a single collapsible sidebar natively",
  "Custom CSS is not supported natively (deliberate difference)",
  "Shaped covers in Now Playing and Karaoke are not ported",
  "The native home shows every section, without panes",
  "No CSS effects to clip natively",
  "CSS page decoration has no native equivalent",
  "CSS ambient light has no native equivalent",
  "Extracting the cover colors for the mesh is not ported",
  "Visual effects are forced off in Riff and absent from the product",
  "Tip counter of the web interface",
  "Cleared by Riff at every launch",
  "Cache replaced by an in-memory cache",
  "Riff internal migration marker",
  "Dead key, removed by Riff at launch",
  "Translation cache, rebuilt natively",
  "Cache, rebuilt on demand",
  "No link to share for this track",
  "New plugin",
  "Import plugin",
  "Open plugins folder",
  "No plugin found.",
  "No permission",
  "Error",
  "Changed since you enabled it. Check its permissions, then enable it again.",
  "This plugin has just changed. Check its permissions, then enable it again.",
  "JavaScript plugin from Riff, incompatible. See docs/plugins/PORTING.md to port it to Rhai.",
  "queue: read and add to the play queue",
  "library: read liked songs and history",
  "search: search and get recommendations through Riff",
  "shuffle: choose the next track in shuffle",
  "notify: show notifications",
  "Plugins run in a sandbox: no file, network or system access, only the permissions listed below.",
  "Offline: no internet connection",
  "Failed to load search results",
  "Error while fetching tracks. Please report this to GitHub WITH logs / diagnostics.",
  "Copy error & diagnostics",
  "Shuffle",
  "No remote tracks to download in liked songs",
  "Pause",
  "Turn on shuffle",
  "Turn off shuffle",
  "Turn on repeat",
  "Turn off repeat",
  "Mute",
  "Unmute",
  "Unlike",
  "Remove dislike",
  "Previous",
  "Next",
  "Back",
  "Maximize",
  "Restore",
  "Minimize",
  "Save album",
  "Create an image",
  "Without lyrics",
  "Copy image",
  "Save image",
  "Image copied to clipboard!",
  "Image saved",
  "Could not create the image: no usable graphics device",
  "Could not create the image: it took too long",
  "Could not create the image",
  "Could not copy the image: the clipboard is busy",
  "Could not copy the image",
  "Could not save the image",
  "Remove album",
  "Remove from queue",
  "Share link",
  "Unblock artist",
  "Unblock track",
  "Always on top",
  "Toggle cover",
  "Lower the vocals",
  "Restore the vocals",
  "This track is in mono: its vocals cannot be lowered",
  "Change cover",
  "Reset cover",
  "Jam",
  "Jam: listen together",
  "Expand player",
  "Collapse player",
  "Jam: {count} participants",
  "Listen to the same music with friends. Everyone can add tracks, pause and skip.",
  "Your name",
  "Start a Jam",
  "Join a Jam",
  "Paste an invite code",
  "Paste",
  "Join",
  "Join this Jam?",
  "Code {code}. The other participants will see your name, {name}, and may see your IP address.",
  "Leave the current Jam first",
  "Starting the Jam…",
  "Connecting…",
  "Reconnecting ({n}/3)…",
  "Reconnecting to the Jam…",
  "Invite code",
  "Copy",
  "Code copied",
  "Copy link",
  "Link copied",
  "Show a \"Join the Jam\" button on Discord",
  "Anyone who sees your Discord status can join.",
  "Lyrics translation failed",
  "Share this code with your friends. The connection is direct when possible, otherwise through an encrypted relay.",
  "Windows may ask you to allow Riff on the network the first time.",
  "Participants",
  "(host)",
  "Jam hosted by {name}",
  "End Jam",
  "Leave Jam",
  "Added by {name}",
  "Added by you",
  "Play next",
  "{name} joined the Jam",
  "{name} left the Jam",
  "{name} paused",
  "{name} resumed playback",
  "{name} added {title}",
  "{name} added {count} tracks",
  "{name} couldn't play this track",
  "Couldn't play this track, waiting for the next one",
  "You joined {name}'s Jam",
  "The host ended the Jam",
  "The Jam ended because everyone else left",
  "Connection to the Jam was lost",
  "Invalid invite code",
  "Wrong or expired invite code",
  "Code not found or the Jam ended",
  "Code expired, or check your system clock",
  "Jam code compromised, a new code was generated",
  "This Jam is full",
  "This Jam uses another version of Riff",
  "Could not start the Jam",
  "Relay unreachable: only direct connections will work",
  "Local files can't be played in a Jam",
  "{count} local files skipped",
  "{count} tracks over the limit were skipped",
  "The Jam queue is full",
  "Not available during a Jam",
  "Effects are shared in the Jam",
  "Set by {name}",
  "Only for you",
  "Jam relay URL",
  "Leave empty to use the default encrypted relays",
  "Jam rendezvous URL",
  "Leave empty to use the default server that resolves Jam codes",
  "Invalid relay URL, using the default relays",
  "Invalid rendezvous URL, short codes are unavailable",
  "Riff can't save your changes until it restarts",
  "Sync Windows wallpaper",
  "Syncs the Windows desktop wallpaper with the album art of the song playing",
  "Monitors",
  "Primary monitor only",
  "One render per monitor (span)",
  "Blur reference width",
  "Album colour mix",
  "Glow size",
  "Dithering",
  "Gradient resolution",
  "Full resolution",
  "Frame rate",
  "Easing",
  "Centred on the change",
  "Ends on the change",
  "Starts on the change",
  "Skip when the desktop is hidden",
  "Pre-render the next song",
  "Pre-render as soon as the next song is known",
  "Cache renders on disk",
  "Force the Windows wallpaper style",
  "Restore the previous wallpaper when disabled",
  "Match app background",
  "Discovery mode",
  "Your YouTube session can't be read on this PC. Sign in again.",
  "Start radio",
  "Radio: {title}",
  "Radio unavailable",
  "Backups",
  "Riff keeps a copy of your library every day",
  "No backup yet",
  "Today, {time}",
  "Yesterday, {time}",
  "1 liked song",
  "{count} liked songs",
  "1 playlist",
  "{count} playlists",
  "Before an import",
  "Before a restore",
  "Before an update",
  "Restore this backup?",
  "Your library and settings are replaced with this copy. A copy of the current state is kept first.",
  "Backup restored",
  "This backup can't be read",
  "This backup was made by a newer version of Riff",
  "Couldn't restore this backup",
  "Your listening",
  "This month",
  "Last month",
  "This year",
  "All time",
  "Minutes",
  "Minutes (estimated)",
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
  "Plays",
  "About {n}",
  "Top tracks",
  "Top artists",
  "1 play",
  "{count} plays",
  "Nothing yet this month. Play something and it shows up here.",
  "Nothing was counted last month.",
  "Nothing yet this year. Play something and it shows up here.",
  "Nothing yet. Play something and it shows up here.",
  "Clear your listening?",
  "Your listening figures and journal, what Riff has learned and the songs you turned away are erased. Your history stays. Backups keep the old state for up to five weeks.",
  "The download failed. Check your connection.",
  "The downloaded file is damaged (checksum mismatch).",
  "Riff could not write in its tools folder. An antivirus may be blocking it.",
  "The archive could not be unpacked.",
  "MB",
  "Tools for downloads",
  "Install tools",
  "To download, Riff needs {tool}",
  "To download, Riff needs:",
  "This track needs {tool}",
  "To import this playlist, Riff needs {tool}",
  "Riff installed {tool}, but it is no longer there",
  "{tool} does not start",
  "An antivirus may have removed or blocked it",
  "Install ffmpeg with Homebrew, in a terminal:",
  "Install",
  "Retry",
  "Missing",
  "Removed",
  "Does not start",
  "Add to queue",
  "Block artist",
  "More options",
  "Playing {count} tracks next",
  "{count} tracks added to queue",
  "No tracks to show",
  "Failed to load album tracks",
  "Videos",
  "Top result",
  "More songs",
  "No results for “{query}”",
  "Song",
  "Video",
  "Album",
  "Single",
  "EP",
  "{n} listeners",
  "Add override",
  "Close panel",
  "Close without saving",
  "Column",
  "Contrast OK: all 13 text pairs reach 4.5:1.",
  "Default output",
  "Edit as text",
  "Find",
  "Keep editing",
  "Match case",
  "Name",
  "New theme",
  "Next up",
  "No track playing",
  "Overrides",
  "Replace",
  "Replace all",
  "Replace with",
  "Role",
  "Select a track to listen",
  "Source color",
  "Toggle line mode",
  "Unsaved changes. Close anyway?",
  "Untitled",
  "Unknown artist",
  "Unknown Artist",
  "Untitled track",
  "Network error: {reason}",
  "Rate limited by the release server, try again later",
  "Unexpected reply from the release server ({status})",
  "Unreadable reply from the release server",
  "This build has no update signing key, so no update can be trusted",
  "The release has no signature file for this installer",
  "The signature file is unreadable",
  "The signature does not match this installer, or was made by another key",
  "The signature was made for another file",
  "The release publishes no SHA-256 for this installer",
  "The SHA-256 of the installer differs from the published one",
  "Could not read the installer: {reason}",
  "Automatic installation is only available on Windows, open the release page instead",
  "Download failed: {reason}",
  "The download is larger than expected",
  "The download took too long",
  "The release has no file {name}",
  "Update refused, nothing was run: {reason}",
  "Could not write the installer: {reason}",
  "Could not start the installer: {reason}",
  "Invalid JSON: {reason}",
  "{field}: \"{value}\" is not a #RRGGBB color.",
  "Unknown M3 role: {role}",
  "Contrast too low: {pair} is {ratio}:1, it needs at least {required}:1. Change one of these two colors.",
  "Invalid theme identifier: {name}",
  "Theme file too large: {size} bytes (maximum {max})",
  "Could not read the theme: {reason}",
  "Symbolic link rejected",
  "File too large for the editor: {size} bytes (maximum {max})",
  "File too large: {size} bytes (maximum {max})",
  "File error: {reason}",
  "No free name left for the theme {name}",
  "Invalid plugin file name: {reason}",
  "Move to folder",
  "Remove from folder",
  "Rename folder",
  "Delete folder",
  "Folder deleted",
  "New folder",
  "Untitled folder",
  "Folder name",
  "lines",
  "Follow",
  "Following",
  "Show all",
  "View page",
  "Show less",
  "Manual order",
  "Date added",
  "Remove from playlist",
  "Remove from Riff",
  "Block track",
  "Edit lyrics",
  "Sync lyrics",
  "Translate lyrics",
  "Fullscreen karaoke",
  "Import from Spotify",
  "Import from Apple Music",
  "Import from a link",
  "Import from Yandex Music",
  "Spotify playlist link",
  "Apple Music playlist or album link",
  "Deezer, SoundCloud, YouTube or YouTube Music link",
  "Yandex Music playlist or album link",
  "Studio",
  "High quality",
  "Standard",
  "Gray",
  "Soft",
  "Vivid",
  "Bright",
  "Full",
  "Large",
  "Speed up (orig pitch)",
  "Speed up",
  "Slowed + reverb",
  "Slowed",
  "Slowed + reverb + rain",
  "Custom",
  "BETA",
  "User",
  "Client ID",
  "API key",
  "API secret",
  "Local Album",
  "Untitled album",
  "untitled",
  "Failed to load album: {error}",
  "{label}: {value}",
  "1 track",
  "{count} tracks",
  "Save playlist",
  "Playlist saved",
  "Link copied, without 1 track that is not on YouTube",
  "Link copied, without {count} tracks that are not on YouTube",
  "No track of this playlist can go in a link",
  "A link holds 150 tracks at most. Use “Export as JSON” for this playlist.",
  "This playlist could not be loaded",
  "1 track could not be loaded",
  "{count} tracks could not be loaded",
  "1 already here",
  "{count} already here",
  "1 to download",
  "{count} to download",
  "Download again the ones already here",
  "All these tracks are already here.",
  "Already in your downloads",
  "1 song",
  "{count} songs",
  "1 file",
  "{count} files",
  "1 selected",
  "{count} selected",
  "1 track selected",
  "{count} tracks selected",
  "{shown} of {total} tracks",
  "{count} hr",
  "{count} min",
  "{count} sec",
  "{likes} liked tracks, {lists} playlists",
  "{count} new releases from artists you follow",
  "Following {name}",
  "Unfollowed {name}",
  "Blocked artist \"{name}\"",
  "Unblocked artist \"{name}\"",
  "Added 1 track to liked songs",
  "Added {count} tracks to liked songs",
  "Added 1 track",
  "Added {count} tracks",
  "Removed 1 track",
  "Removed {count} tracks",
  "Undo",
  "Queue refreshed",
  "No other songs found, the queue stays as it is",
  "Added to \"{name}\"",
  "Added {count} tracks to \"{name}\"",
  "No audio output device",
  "Blocked track",
  "Unblocked track",
  "Copied error & diagnostics to clipboard",
  "Glad you like this mix!",
  "Thanks, we will play this less",
  "Track trim saved",
  "Download complete",
  "No download folder chosen: nothing was downloaded",
  "Playlists imported",
  "Playlist imported",
  "Diagnostics copied",
  "Account exported successfully",
  "Account imported",
  "Account export failed",
  "Export failed",
  "This file is too large (64 MB at most).",
  "Some lines could not be translated",
  "Not found",
  "Saved",
  "This file is nested too deep",
  "No playlists found in this file",
  "Failed to read account file",
  "Failed to import playlist",
  "Failed to get auth token",
  "Last.fm authorization timed out",
  "Proxy works",
  "Proxy test failed",
  "Import failed",
  "This instance has its own data folder",
  "Could not save the new folder",
  "Choose a folder outside the current music folder",
  "That folder is not writable",
  "Restart Riff before moving its data",
  "Finish signing in, in the window that just opened. Links to other sites open in your browser.",
  "Sign-in cancelled.",
  "Reading your liked songs...",
  "Reading the file and looking up its songs...",
  "Deleting the session...",
  "The YouTube session could not be deleted from this PC. Riff will try again at the next launch.",
  "Riff forgot this session. To end it at Google too: Google Account, Security, Your devices.",
  "Riff no longer uses YouTube cookies: the saved session was deleted. Connect again in Settings, Integrations, YouTube Account.",
  "Your YouTube session has ended. Sign in again in Settings, Integrations, YouTube Account.",
  "Your YouTube session has ended. Sign in again.",
  "YouTube did not get your last rating. It is kept in Riff only.",
  "No liked songs on YouTube Music yet.",
  "No song of this file could be found on YouTube Music.",
  "Microsoft Edge WebView2 Runtime is missing. Install it from Microsoft, or import a Google Takeout file.",
  "Update Microsoft Edge WebView2 Runtime, then try again.",
  "The account is used by the main Riff window.",
  "YouTube Music could not open. Your antivirus may be blocking Microsoft Edge WebView2.",
  "YouTube asks you a question first. Sign in again to answer it.",
  "Google refused this sign-in. You can import a Google Takeout file instead.",
  "YouTube refused the request. Riff waits an hour before the next one.",
  "YouTube Music did not answer. Try again later.",
  "YouTube Music changed. An update of Riff is needed.",
  "Too many requests are waiting.",
  "1 song was unliked on YouTube.",
  "{count} songs were unliked on YouTube.",
  "Remove 1 song",
  "Remove {count} songs",
  "Last synced {when}",
  "Last synced {when} · 1 song",
  "Last synced {when} · {count} songs",
  "Read {count} liked songs. Very large libraries are only added to, never trimmed.",
  "Added 1 song from YouTube Music to your liked songs.",
  "Added {count} songs from YouTube Music to your liked songs.",
  "Removed 1 song from your liked songs.",
  "Removed {count} songs from your liked songs.",
  "Riff adds 1 song to your liked songs. Nothing is sent to YouTube.",
  "Riff adds {count} songs to your liked songs. Nothing is sent to YouTube.",
  "Riff adds 1 song to your history. Nothing is sent to YouTube.",
  "Riff adds {count} songs to your history. Nothing is sent to YouTube.",
  "Some songs of the file could not be looked up.",
  "Imported 1 song from Google Takeout.",
  "Imported {count} songs from Google Takeout.",
  "socks5://127.0.0.1:10808 or http://user:pass@ip:port",
  "{n} monthly listeners",
  "Immersive",
  "Background brightness",
  "Panel opacity",
  "Glass buttons",
  "{app} draws over the Windows wallpaper: the changes stay hidden behind it.",
  "Explore",
  "Mood",
  "Trending",
  "Charts",
  "Moods & moments",
  "Genres",
  "New albums",
  "Popular artists",
  "YouTube Music request failed",
  "This album link leads nowhere",
  "This track link leads nowhere",
  "The service of this link did not answer. Try again later.",
  "This album is not on YouTube Music",
  "Page not found",
  "Worldwide",
  "United Arab Emirates",
  "Argentina",
  "Austria",
  "Australia",
  "Belgium",
  "Bolivia",
  "Brazil",
  "Canada",
  "Switzerland",
  "Chile",
  "Colombia",
  "Costa Rica",
  "Czechia",
  "Germany",
  "Denmark",
  "Dominican Republic",
  "Ecuador",
  "Estonia",
  "Egypt",
  "Spain",
  "Finland",
  "France",
  "United Kingdom",
  "Guatemala",
  "Hong Kong",
  "Honduras",
  "Hungary",
  "Indonesia",
  "Ireland",
  "Israel",
  "India",
  "Iceland",
  "Italy",
  "Japan",
  "Kenya",
  "South Korea",
  "Luxembourg",
  "Mexico",
  "Malaysia",
  "Nigeria",
  "Nicaragua",
  "Netherlands",
  "Norway",
  "New Zealand",
  "Panama",
  "Peru",
  "Philippines",
  "Poland",
  "Portugal",
  "Paraguay",
  "Romania",
  "Serbia",
  "Russia",
  "Saudi Arabia",
  "Sweden",
  "Singapore",
  "El Salvador",
  "Thailand",
  "Turkey",
  "Taiwan",
  "Tanzania",
  "Ukraine",
  "Uganda",
  "United States",
  "Uruguay",
  "Vietnam",
  "South Africa",
  "Zimbabwe",
  "Riff follows {count} folders at most. This one is read once.",
  "Remove {name}?",
  "They cannot come back into this Jam, unless they restart Riff.",
  "Remove {name} from this Jam",
  "The host removed you from this Jam",
  "Vocal removal",
  "Offline music",
  "Remove the saved music of \"{name}\"?",
  "YouTube refuses this connection",
  "no connection",
  "the disk is full",
  "the disk cannot be written",
  "5 GB limit reached",
  "Saving paused: {reason}",
  "Skipped, not saved: {title}",
  "Available offline",
  "Saving {done} of {total}",
  "{saved} of {total} saved",
  "Not found on YouTube Music",
  "No longer available on YouTube",
  "YouTube plays this track to signed-in users only",
  "This track cannot be saved",
  "This track is too long to be saved",
  "the offline index cannot be written",
  "Playlists kept on this computer to play without a network",
  "Remove all offline music? Your playlists and liked tracks stay in your library.",
  "Remove all",
  "Keyboard shortcuts",
  "See all shortcuts",
  "Navigation",
  "Everywhere on the computer",
  "Forward 5 seconds",
  "Back 5 seconds",
  "Volume up",
  "Volume down",
  "Repeat",
  "Karaoke view",
  "Next or previous control",
  "Close or go back",
  "Space",
  "Shift + →",
  "Shift + ←",
  "Esc",
  "Tab / Shift + Tab",
  "Ctrl + Shift + Space",
  "Ctrl + Alt + Shift + →",
  "Ctrl + Alt + Shift + ←",
  "Ctrl + Alt + Shift + ↑",
  "Ctrl + Alt + Shift + ↓",
  "Lists",
  "Move up or down",
  "Move one page",
  "First or last row",
  "Play the row",
  "Open the row menu",
  "Remove from the list",
  "Undo a removal",
  "Page Up / Page Down",
  "Home / End",
  "Enter",
  "Menu / Shift + F10",
  "Del",
  "⌫ / Del",
  "Smart playlist",
  "Edit rules",
  "Convert to a normal playlist",
  "Playlist converted",
  "No track matches these rules yet.",
  "These rules come from a newer version of Riff.",
  "Tracks must match",
  "all rules",
  "at least one rule",
  "Add a rule",
  "Order",
  "At most",
  "days",
  "times",
  "minutes",
  "1 track matches",
  "{count} tracks match",
  "Rule from a newer version",
  "Liked but rarely played",
  "Not played for 6 months",
  "Liked",
  "Not liked",
  "Artist contains",
  "Artist does not contain",
  "Added in the last",
  "Added longer ago than",
  "Played more than",
  "Played fewer than",
  "Played in the last",
  "Not played in the last",
  "Longer than",
  "Shorter than",
  "Recently added",
  "Added first",
  "Most played",
  "Recently played",
  "Not played for the longest",
  "Title",
  "Riff could not open its window",
  "No usable graphics card was found. Update the graphics driver of this PC, then start Riff again.",
  "Riff stopped while starting.",
  "Log: {path}",
  "Blind test",
  "Extract {n} of {total}",
  "Score: {n}",
  "Stop",
  "Loading the next extract…",
  "Answer with a click or with keys 1 to 4",
  "Right!",
  "Wrong answer",
  "Time's up",
  "+{n} points",
  "{n} of {total} right",
  "Play again",
  "Not available during a blind test",
  "This playlist needs at least 4 different artists",
  "This playlist needs at least 4 playable tracks",
  "The extracts could not be played: blind test over",
  "Answer in a blind test",
  "{name}'s Jam",
  "{name} has an older version of Riff: they hear the extracts but can't answer",
  "Waiting for the others…",
  "{n} answered",
  "Ranking",
  "Where did you mostly listen?",
  "This computer",
  "My phone",
  "Both",
  "Listening history",
  "1 listen from {first} to {last}",
  "{count} listens from {first} to {last}",
  "Imported 1 listen.",
  "Read my listening history",
  "Riff learns your habits from it. It stays on this computer.",
  "Page {page} of {pages}",
  "Read on {date}. New listens are read once a day.",
  "Your Last.fm history is hidden. Log out and connect again.",
  "Your Last.fm session ended. Log out and connect again.",
  "Last.fm could not be read. Try again later.",
  "Last.fm stopped answering. Click again to go on from where it stopped.",
  "Imported {count} listens.",
  "Too many listens (1,000,000 at most)",
  "Riff could not write your listening history. It was left as it was.",
  "Your listening history is still being read. Try again in a moment.",
  "For your listening history, ask on the same Privacy page for “Account data” (the last year) or “Extended streaming history” (every listen), then pick those .json files too. Nothing is sent.",
  "Why this song?",
  "Not now",
  "Less like this",
  "You often play it in the morning.",
  "You often play it in the afternoon.",
  "You often play it in the evening.",
  "You often play it at night.",
  "It is the kind of song you play in the morning.",
  "It is the kind of song you play in the afternoon.",
  "It is the kind of song you play in the evening.",
  "It is the kind of song you play at night.",
  "It is one of your weekend songs.",
  "It is one of your weekday songs.",
  "You have been playing it, or its artist, a lot these days.",
  "You have played it on many days lately.",
  "You have heard it these last days.",
  "You played it a lot, and less lately.",
  "Going by how often you play it, it is time to hear it again.",
  "You liked it.",
  "It suits this moment, going by what you listen to.",
  "It goes with the other songs of this mix, which you listen to together.",
  "YouTube Music proposes it to your account.",
  "Mix",
  "Riff proposed it from what it knows of your taste.",
  "It is among your songs, and you have never played it.",
  "It is listed next to “{title}” by {artist}.",
  "It is close to {artist}.",
  "Listened to once, on {date}.",
  "Listened to {count} times, last on {date}.",
  "Not proposed at this time of day for 30 days",
  "Less like this for 30 days",
  "What Riff has learned",
  "Your hours",
  "Your habits",
  "Set aside",
  "Propose again",
  "Nothing yet: it takes a few days of listening.",
  "You listen most in the morning.",
  "You listen most in the afternoon.",
  "You listen most in the evening.",
  "You listen most at night.",
  "At weekends",
  "On weekdays",
  "Several days a week",
  "Not in the morning",
  "Not in the afternoon",
  "Not in the evening",
  "Not at night",
];

const ENGLISH: &str = "en";
const FR: &str = include_str!("../i18n/fr.json");
const RU: &str = include_str!("../i18n/ru.json");
const UK: &str = include_str!("../i18n/uk.json");

/// Titles and artists the data holds in place of a missing one. Compared raw, translated on screen only. Not
/// "Untitled": real songs carry that title, and they keep it.
const PLACEHOLDERS: [&str; 5] = [
  "Unknown artist",
  "Unknown Artist",
  "Untitled track",
  "Untitled album",
  "untitled",
];

/// Dictionaries of one language. The keys are the English strings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I18n {
  lang: String,
  builtin: HashMap<String, String>,
  cache: HashMap<String, String>,
}

impl I18n {
  /// Loads the language: built-in dictionary and cache `<cache_dir>/<lang>.json`, missing or corrupted without error.
  #[must_use]
  pub fn load(lang: &str, cache_dir: &Path) -> Self {
    let builtin = match lang {
      "fr" => parse_builtin(FR),
      "ru" => parse_builtin(RU),
      "uk" => parse_builtin(UK),
      _ => HashMap::new(),
    };
    Self {
      lang: lang.to_string(),
      builtin,
      cache: read_cache(lang, cache_dir),
    }
  }

  /// Langue active.
  #[must_use]
  pub fn lang(&self) -> &str {
    &self.lang
  }

  /// Translates an English string. Missing from the active language: English.
  #[must_use]
  pub fn t(&self, key: &str) -> String {
    self.translated(key).unwrap_or(key).to_string()
  }

  /// A title or an artist as shown: a placeholder is translated, a real name is kept.
  #[must_use]
  pub fn name<'a>(&'a self, name: &'a str) -> &'a str {
    if PLACEHOLDERS.contains(&name) {
      self.translated(name).unwrap_or(name)
    } else {
      name
    }
  }

  fn translated(&self, key: &str) -> Option<&str> {
    self
      .builtin
      .get(key)
      .or_else(|| self.cache.get(key))
      .map(String::as_str)
  }

  /// `one` or `many` according to `count`, which fills `{count}`.
  #[must_use]
  pub fn count(&self, count: usize, one: &str, many: &str) -> String {
    self
      .t(if count == 1 { one } else { many })
      .replace("{count}", &count.to_string())
  }

  /// Digits grouped by thousands: no-break space in French, Russian and Ukrainian, comma otherwise.
  #[must_use]
  pub fn number(&self, value: u64) -> String {
    let grouped = format_thousands(value);
    if matches!(self.lang.as_str(), "fr" | "ru" | "uk") {
      grouped.replace(',', "\u{a0}")
    } else {
      grouped
    }
  }

  /// Short number with one decimal at most: `12K`, `1.2M`; in French `12 k`, `1,2 M`.
  #[must_use]
  pub fn compact(&self, value: f64) -> String {
    let french = self.lang == "fr";
    let (scaled, suffix) = if value >= 1e12 {
      (value / 1e12, if french { "\u{a0}Bn" } else { "T" })
    } else if value >= 1e9 {
      (value / 1e9, if french { "\u{a0}Md" } else { "B" })
    } else if value >= 1e6 {
      (value / 1e6, if french { "\u{a0}M" } else { "M" })
    } else if value >= 1e3 {
      (value / 1e3, if french { "\u{a0}k" } else { "K" })
    } else {
      (value, "")
    };
    let rounded = (scaled * 10.0).round() / 10.0;
    let digits = if rounded.fract() == 0.0 {
      format!("{rounded:.0}")
    } else {
      format!("{rounded:.1}")
    };
    let digits = if french {
      digits.replace('.', ",")
    } else {
      digits
    };
    format!("{digits}{suffix}")
  }

  /// Keys without translation in the active language.
  #[must_use]
  pub fn missing<'a>(&self, keys: &[&'a str]) -> Vec<&'a str> {
    if self.lang == ENGLISH {
      return Vec::new();
    }
    keys
      .iter()
      .copied()
      .filter(|key| self.translated(key).is_none())
      .collect()
  }
}

/// Network translation is sent only if the user enabled it and strings are missing.
#[must_use]
pub fn needs_network(config: &Value, i18n: &I18n, keys: &[&str]) -> bool {
  config.get("translationEnabled").and_then(Value::as_bool) == Some(true)
    && !i18n.missing(keys).is_empty()
}

fn parse_builtin(raw: &str) -> HashMap<String, String> {
  serde_json::from_str(raw).expect("built-in dictionary generated by scripts/extract-i18n.mjs")
}

fn read_cache(lang: &str, cache_dir: &Path) -> HashMap<String, String> {
  if lang.is_empty()
    || !lang
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
  {
    return HashMap::new();
  }
  let parsed = fs::read_to_string(cache_dir.join(format!("{lang}.json")))
    .ok()
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
  let Some(Value::Object(entries)) = parsed else {
    return HashMap::new();
  };
  entries
    .into_iter()
    .filter_map(|(key, value)| Some((key, value.as_str()?.to_string())))
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use serde::Deserializer as _;
  use serde::de::{IgnoredAny, MapAccess, Visitor};
  use serde_json::json;

  fn empty_cache() -> std::path::PathBuf {
    std::env::temp_dir().join("riff-app-i18n-absent")
  }

  fn cache_with(lang: &str, content: &str) -> TempDir {
    let dir = TempDir::new("app-i18n");
    std::fs::write(dir.join(format!("{lang}.json")), content).unwrap();
    dir
  }

  #[test]
  fn known_key_is_translated_in_russian() {
    let i18n = I18n::load("ru", &empty_cache());
    assert_eq!(i18n.t("Search settings..."), "Поиск настроек...");
    assert_eq!(i18n.lang(), "ru");
  }

  #[test]
  fn known_key_is_translated_in_ukrainian() {
    let i18n = I18n::load("uk", &empty_cache());
    assert_ne!(i18n.t("Search settings..."), "Search settings...");
  }

  #[test]
  fn unknown_key_gives_the_english_string() {
    let i18n = I18n::load("ru", &empty_cache());
    assert_eq!(i18n.t("Not in the dictionary"), "Not in the dictionary");
  }

  #[test]
  fn english_gives_the_key() {
    let i18n = I18n::load("en", &empty_cache());
    assert_eq!(i18n.t("Search settings..."), "Search settings...");
  }

  #[test]
  fn missing_cache_file_is_not_an_error() {
    let i18n = I18n::load("de", &empty_cache());
    assert_eq!(i18n.t("Settings"), "Settings");
  }

  #[test]
  fn the_cache_translates_another_language() {
    let i18n = I18n::load(
      "de",
      &cache_with("de", r#"{ "Settings": "Einstellungen", "Bad": 12 }"#),
    );
    assert_eq!(i18n.t("Settings"), "Einstellungen");
    assert_eq!(i18n.t("Bad"), "Bad");
  }

  #[test]
  fn the_builtin_dictionary_comes_before_the_cache() {
    let i18n = I18n::load(
      "ru",
      &cache_with(
        "ru",
        r#"{ "Search settings...": "du cache", "Extra": "Экстра" }"#,
      ),
    );
    assert_eq!(i18n.t("Search settings..."), "Поиск настроек...");
    assert_eq!(i18n.t("Extra"), "Экстра");
  }

  #[test]
  fn a_corrupt_cache_is_ignored() {
    let i18n = I18n::load("fr", &cache_with("fr", "{ pas du json"));
    assert_eq!(i18n.t("Absente"), "Absente");
  }

  #[test]
  fn a_language_cannot_leave_the_cache_folder() {
    let dir = cache_with("de", r#"{ "Settings": "Einstellungen" }"#);
    let child = dir.join("enfant");
    std::fs::create_dir_all(&child).unwrap();
    let i18n = I18n::load("../de", &child);
    assert_eq!(i18n.t("Settings"), "Settings");
  }

  #[test]
  fn missing_lists_the_keys_without_translation() {
    let i18n = I18n::load("ru", &empty_cache());
    assert_eq!(
      i18n.missing(&["Search settings...", "Absente"]),
      vec!["Absente"]
    );
    assert!(
      I18n::load("en", &empty_cache())
        .missing(&["Absente"])
        .is_empty()
    );
  }

  #[test]
  fn network_translation_needs_the_user_consent() {
    let i18n = I18n::load("ru", &empty_cache());
    assert!(!needs_network(&json!({}), &i18n, &["Absente"]));
    assert!(!needs_network(
      &json!({ "translationEnabled": false }),
      &i18n,
      &["Absente"]
    ));
    assert!(needs_network(
      &json!({ "translationEnabled": true }),
      &i18n,
      &["Absente"]
    ));
  }

  #[test]
  fn network_translation_does_not_run_without_missing_keys() {
    let enabled = json!({ "translationEnabled": true });
    assert!(!needs_network(
      &enabled,
      &I18n::load("en", &empty_cache()),
      &["Absente"]
    ));
    assert!(!needs_network(
      &enabled,
      &I18n::load("ru", &empty_cache()),
      &["Search settings..."]
    ));
  }

  #[test]
  fn plugin_and_search_error_labels_are_translated() {
    let keys = [
      "New plugin",
      "Import plugin",
      "Open plugins folder",
      "No plugin found.",
      "No permission",
      "Error",
      "Offline: no internet connection",
      "Failed to load search results",
      "Copy error & diagnostics",
    ];
    for lang in ["ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert_ne!(i18n.t(key), key, "{key} non traduit en {lang}");
      }
    }
  }

  #[test]
  fn blocking_labels_are_translated() {
    let keys = ["All these tracks are blocked", "Lyrics translation failed"];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} non traduit en {lang}"
        );
      }
    }
  }

  #[test]
  fn crash_labels_are_translated() {
    let keys = [
      "Riff closed unexpectedly last time",
      "The crash report stays on this PC. Nothing is sent.",
      "Open report",
      "Open last crash report",
      "Crash report not found",
      "Sound stopped working. Restart Riff.",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
  }

  #[test]
  fn placeholder_names_are_translated_and_real_ones_kept() {
    let french = I18n::load("fr", &empty_cache());
    for name in PLACEHOLDERS {
      assert!(UI_KEYS.contains(&name), "{name} missing from UI_KEYS");
      assert_ne!(french.name(name), name);
      assert_eq!(I18n::default().name(name), name);
    }
    for name in ["Muse", "Play", "Untitled", "unknown artist", ""] {
      assert_eq!(french.name(name), name);
    }
  }

  #[test]
  fn error_messages_are_translated_and_keep_their_cause() {
    use crate::code_editor::EditorError;
    use crate::system::update_install::{InstallError, VerifyError};
    use crate::system::updates::CheckError;
    use crate::theme::contrast::ContrastError;
    use crate::theme::file::ThemeError;

    let french = I18n::load("fr", &empty_cache());
    let cause = || "HTTP 503".to_string();
    let messages = |i18n: &I18n| {
      let check = [
        CheckError::Network(cause()),
        CheckError::RateLimited,
        CheckError::Status(503),
        CheckError::Malformed,
      ];
      let verify = [
        VerifyError::KeyNotConfigured,
        VerifyError::SignatureMissing,
        VerifyError::SignatureMalformed,
        VerifyError::SignatureRejected,
        VerifyError::SignatureWrongFile,
        VerifyError::ChecksumMissing,
        VerifyError::ChecksumMismatch,
        VerifyError::Io(cause()),
      ];
      let install = [
        InstallError::Unsupported,
        InstallError::Network(cause()),
        InstallError::TooLarge,
        InstallError::Timeout,
        InstallError::MissingAsset(cause()),
        InstallError::Verify(VerifyError::SignatureMissing),
        InstallError::Io(cause()),
        InstallError::Launch(cause()),
      ];
      let theme = [
        ThemeError::Json(cause()),
        ThemeError::BadColor {
          field: "source".into(),
          value: cause(),
        },
        ThemeError::UnknownRole(cause()),
        ThemeError::Contrast(ContrastError {
          pair: "on_primary/primary",
          ratio: 1.0,
        }),
        ThemeError::InvalidId(cause()),
        ThemeError::TooLarge(503),
        ThemeError::Unreadable(cause()),
      ];
      let editor = [
        EditorError::Symlink,
        EditorError::TooLargeToOpen(503),
        EditorError::TooLarge(503),
        EditorError::Io(cause()),
        EditorError::NoFreeName(cause()),
        EditorError::PluginName(cause()),
      ];
      let mut all: Vec<String> = check.iter().map(|error| error.message(i18n)).collect();
      all.extend(verify.iter().map(|error| error.message(i18n)));
      all.extend(install.iter().map(|error| error.message(i18n)));
      all.extend(theme.iter().map(|error| error.message(i18n)));
      all.extend(editor.iter().map(|error| error.message(i18n)));
      all
    };
    for (english, french) in messages(&I18n::default()).iter().zip(messages(&french)) {
      assert_ne!(*english, french);
      assert_eq!(english.contains("503"), french.contains("503"), "{french}");
      assert!(!french.contains('{'), "{french}");
    }
  }

  #[test]
  fn system_proxy_labels_are_translated() {
    let keys = [
      "System proxy in use: {proxy}",
      "Your PC uses an automatic proxy script (PAC). Riff cannot read it: ask for a fixed proxy address and set it in Windows.",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert_ne!(i18n.t(key), key, "{lang}");
        assert_eq!(i18n.t(key).contains("{proxy}"), key.contains("{proxy}"));
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
      }
    }
  }

  #[test]
  fn listening_labels_are_translated() {
    let keys = [
      "Your listening",
      "This month",
      "Last month",
      "This year",
      "All time",
      "Plays",
      "About {n}",
      "Top tracks",
      "Top artists",
      "1 play",
      "{count} plays",
      "Nothing yet this month. Play something and it shows up here.",
      "Nothing was counted last month.",
      "Nothing yet this year. Play something and it shows up here.",
      "Nothing yet. Play something and it shows up here.",
      "Clear your listening?",
      "Your listening figures and journal, what Riff has learned and the songs you turned away are erased. Your history stays. Backups keep the old state for up to five weeks.",
      "Clear",
      "Cancel",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
  }

  #[test]
  fn recommendation_labels_are_translated_in_russian_and_ukrainian() {
    let keys = [
      "Ranking",
      "Where did you mostly listen?",
      "This computer",
      "My phone",
      "Both",
      "Listening history",
      "1 listen from {first} to {last}",
      "{count} listens from {first} to {last}",
      "Imported 1 listen.",
      "Imported {count} listens.",
      "Too many listens (1,000,000 at most)",
      "Riff could not write your listening history. It was left as it was.",
      "Your listening history is still being read. Try again in a moment.",
      "For your listening history, ask on the same Privacy page for “Account data” (the last year) or “Extended streaming history” (every listen), then pick those .json files too. Nothing is sent.",
      "Listen to a few songs first: For you learns from them.",
      "Never played from your library",
      "More to discover",
      "Read my listening history",
      "Riff learns your habits from it. It stays on this computer.",
      "Page {page} of {pages}",
      "Read on {date}. New listens are read once a day.",
      "Your Last.fm history is hidden. Log out and connect again.",
      "Your Last.fm session ended. Log out and connect again.",
      "Last.fm could not be read. Try again later.",
      "Right now",
      "Often in the morning",
      "Often in the afternoon",
      "Often in the evening",
      "Often at night",
      "Your weekend songs",
      "Your weekday songs",
      "On repeat these days",
      "Almost every day",
      "Heard these last days",
      "Loved, left aside lately",
      "Time to hear them again",
      "From your liked songs",
      "Last.fm stopped answering. Click again to go on from where it stopped.",
      "What you play in the morning",
      "What you play in the afternoon",
      "What you play in the evening",
      "What you play at night",
      "Why this song?",
      "Not now",
      "Less like this",
      "You often play it in the morning.",
      "You often play it in the afternoon.",
      "You often play it in the evening.",
      "You often play it at night.",
      "It is the kind of song you play in the morning.",
      "It is the kind of song you play in the afternoon.",
      "It is the kind of song you play in the evening.",
      "It is the kind of song you play at night.",
      "It is one of your weekend songs.",
      "It is one of your weekday songs.",
      "You have been playing it, or its artist, a lot these days.",
      "You have played it on many days lately.",
      "You have heard it these last days.",
      "You played it a lot, and less lately.",
      "Going by how often you play it, it is time to hear it again.",
      "You liked it.",
      "It suits this moment, going by what you listen to.",
      "Riff proposed it from what it knows of your taste.",
      "It is among your songs, and you have never played it.",
      "It is listed next to “{title}” by {artist}.",
      "It is close to {artist}.",
      "Listened to once, on {date}.",
      "Listened to {count} times, last on {date}.",
      "Not proposed at this time of day for 30 days",
      "Less like this for 30 days",
      "What Riff has learned",
      "Your hours",
      "Your habits",
      "Set aside",
      "Propose again",
      "Nothing yet: it takes a few days of listening.",
      "You listen most in the morning.",
      "You listen most in the afternoon.",
      "You listen most in the evening.",
      "You listen most at night.",
      "At weekends",
      "On weekdays",
      "Several days a week",
      "Not in the morning",
      "Not in the afternoon",
      "Not in the evening",
      "Not at night",
      "Morning mix",
      "Afternoon mix",
      "Evening mix",
      "Night mix",
      "On repeat",
      "Rediscover",
      "no lyrics",
      "Send your ratings to YouTube Music, read your liked songs, Song mixes and history. Off by default.",
      "Read my account once a day",
      "A few minutes after the home page, Riff reads the home page and the history of your account. It stops at the first sign of Google.",
      "From YouTube Music",
      "YouTube stopped Riff twice: your account is no longer read by itself. You can switch it back on in Settings, Integrations, YouTube Account.",
      "Riff reads your liked songs on Sync now, Song mixes and your history when you refresh the home page.",
      "YouTube's terms forbid automated access. Google could suspend your whole Google account, not only YouTube Music. Use a secondary account if you can.\n\nRiff opens YouTube Music out of sight when you like or dislike a song, sync, or refresh the home page, then closes it. It also opens it by itself once a day at most, a few minutes after the home page, to read the home page and the history of the account; you can switch that off in Settings. Your likes and dislikes made in Riff are sent to this account.",
      "It goes with the other songs of this mix, which you listen to together.",
      "YouTube Music proposes it to your account.",
    ];
    for lang in ["ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
  }

  #[test]
  fn search_labels_are_translated() {
    let keys = [
      "All",
      "Songs",
      "Videos",
      "Albums",
      "Artists",
      "Playlists",
      "Top result",
      "More songs",
      "No results for “{query}”",
      "Song",
      "Video",
      "Artist",
      "Album",
      "Single",
      "EP",
      "Playlist",
      "Retry",
      "{n} listeners",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
        assert_eq!(
          key.contains("{query}"),
          i18n.t(key).contains("{query}"),
          "{key} in {lang}"
        );
      }
    }
  }

  #[test]
  fn radio_labels_are_translated() {
    let keys = ["Start radio", "Radio: {title}", "Radio unavailable"];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
    assert_eq!(
      I18n::load("fr", &empty_cache()).t("Radio: {title}"),
      "Radio : {title}"
    );
  }

  #[test]
  fn list_action_labels_are_translated() {
    let keys = [
      "Play",
      "Shuffle",
      "Radio",
      "Play next",
      "Add to queue",
      "Start radio",
      "Save album",
      "Remove album",
      "Download all",
      "Export as JSON",
      "Block artist",
      "Unblock artist",
      "More options",
      "Playing {count} tracks next",
      "{count} tracks added to queue",
      "No tracks to show",
      "Failed to load album tracks",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
  }

  #[test]
  fn youtube_refusal_labels_are_translated() {
    let keys = [
      "YouTube plays this track to signed-in users only: {title}",
      "No longer available on YouTube: {title}",
      "YouTube refuses this connection for now. Try again later or on another network.",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} untranslated in {lang}"
        );
      }
    }
  }

  #[test]
  fn jam_labels_are_translated() {
    let keys = [
      "Jam",
      "Jam: listen together",
      "Jam: {count} participants",
      "Start a Jam",
      "Join a Jam",
      "Paste an invite code",
      "Invite code",
      "Participants",
      "End Jam",
      "Leave Jam",
      "Added by {name}",
      "Play next",
      "{name} joined the Jam",
      "{name} added {count} tracks",
      "You joined {name}'s Jam",
      "The Jam ended because everyone else left",
      "Wrong or expired invite code",
      "Code not found or the Jam ended",
      "Code expired, or check your system clock",
      "Invalid relay URL, using the default relays",
      "Invalid rendezvous URL, short codes are unavailable",
      "Jam code compromised, a new code was generated",
      "Local files can't be played in a Jam",
      "Effects are shared in the Jam",
      "Set by {name}",
      "Only for you",
      "Jam relay URL",
      "Leave empty to use the default encrypted relays",
      "Jam rendezvous URL",
      "Leave empty to use the default server that resolves Jam codes",
      "Listen to the same music with friends. Everyone can add tracks, pause and skip.",
      "Your name",
      "Paste",
      "Join",
      "Starting the Jam…",
      "Connecting…",
      "Reconnecting ({n}/3)…",
      "Reconnecting to the Jam…",
      "Copy",
      "Code copied",
      "Share this code with your friends. The connection is direct when possible, otherwise through an encrypted relay.",
      "Windows may ask you to allow Riff on the network the first time.",
      "(host)",
      "Jam hosted by {name}",
      "Playing next",
      "{name} left the Jam",
      "{name} paused",
      "{name} resumed playback",
      "{name} added {title}",
      "{name} couldn't play this track",
      "Couldn't play this track, waiting for the next one",
      "The host ended the Jam",
      "Connection to the Jam was lost",
      "Invalid invite code",
      "This Jam is full",
      "This Jam uses another version of Riff",
      "Could not start the Jam",
      "Relay unreachable: only direct connections will work",
      "{count} local files skipped",
      "{count} tracks over the limit were skipped",
      "The Jam queue is full",
      "Join this Jam?",
      "Code {code}. The other participants will see your name, {name}, and may see your IP address.",
      "Leave the current Jam first",
      "Copy link",
      "Link copied",
      "Show a \"Join the Jam\" button on Discord",
      "Anyone who sees your Discord status can join.",
      "Not available during a Jam",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} non traduit en {lang}"
        );
      }
    }
  }

  #[test]
  fn discord_labels_are_translated() {
    let keys = [
      "Discord status",
      "Show when paused",
      "Track",
      "Track - Artist",
      "Paused",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} non traduit en {lang}"
        );
      }
    }
  }

  #[test]
  fn numbers_follow_the_language() {
    let english = I18n::load(ENGLISH, &empty_cache());
    assert_eq!(english.number(75_800_000), "75,800,000");
    assert_eq!(
      [950.0, 12_000.0, 1_200_000.0].map(|value| english.compact(value)),
      ["950", "12K", "1.2M"]
    );
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      assert_eq!(i18n.number(1_234_567), "1\u{a0}234\u{a0}567", "{lang}");
    }
    let french = I18n::load("fr", &empty_cache());
    assert_eq!(
      [950.0, 12_000.0, 1_200_000.0].map(|value| french.compact(value)),
      ["950", "12\u{a0}k", "1,2\u{a0}M"]
    );
  }

  #[test]
  fn counted_labels_have_a_singular_and_a_plural() {
    let french = I18n::load("fr", &empty_cache());
    assert_eq!(french.count(1, "1 track", "{count} tracks"), "1 titre");
    assert_eq!(french.count(2, "1 track", "{count} tracks"), "2 titres");
  }

  #[test]
  fn every_ui_key_is_translated_in_the_shipped_languages() {
    for lang in ["fr", "ru", "uk"] {
      let missing = I18n::load(lang, &empty_cache()).missing(UI_KEYS);
      assert!(missing.is_empty(), "missing from {lang}.json: {missing:#?}");
    }
  }

  #[test]
  fn liking_has_one_word_in_french() {
    let fr = I18n::load("fr", &empty_cache());
    let strays: Vec<(&String, &String)> = fr
      .builtin
      .iter()
      // Favorite artists are something else than liked songs.
      .filter(|(key, _)| *key != "Favorite artists")
      .filter(|(_, value)| {
        let value = value.to_lowercase().replace('\u{2019}', "'");
        ["favori", "favourite", "j'aime"]
          .iter()
          .any(|word| value.contains(word))
      })
      .collect();
    assert!(strays.is_empty(), "another word than aimer: {strays:#?}");
  }

  fn placeholders(text: &str) -> Vec<&str> {
    let mut names: Vec<&str> = text
      .split('{')
      .skip(1)
      .filter_map(|part| part.split_once('}').map(|(name, _)| name))
      .collect();
    names.sort_unstable();
    names
  }

  #[test]
  fn translations_keep_their_placeholders() {
    for lang in ["fr", "ru", "uk"] {
      for (key, value) in I18n::load(lang, &empty_cache()).builtin {
        assert_eq!(placeholders(&key), placeholders(&value), "{key} in {lang}");
      }
    }
  }

  #[test]
  fn ui_keys_have_no_duplicate() {
    let mut seen = std::collections::HashSet::new();
    let duplicates: Vec<&str> = UI_KEYS
      .iter()
      .copied()
      .filter(|key| !seen.insert(*key))
      .collect();
    assert!(
      duplicates.is_empty(),
      "duplicated in UI_KEYS: {duplicates:?}"
    );
  }

  /// Keys written twice in a JSON object: `serde_json` keeps the last value without a word.
  fn duplicate_keys(json: &str) -> Vec<String> {
    struct Keys;
    impl<'de> Visitor<'de> for Keys {
      type Value = Vec<String>;

      fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("an object")
      }

      fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen = std::collections::HashSet::new();
        let mut twice = Vec::new();
        while let Some((key, IgnoredAny)) = map.next_entry::<String, IgnoredAny>()? {
          if !seen.insert(key.clone()) {
            twice.push(key);
          }
        }
        Ok(twice)
      }
    }
    serde_json::Deserializer::from_str(json)
      .deserialize_map(Keys)
      .expect("a JSON object")
  }

  #[test]
  fn translation_files_have_no_duplicate_key() {
    assert_eq!(duplicate_keys(r#"{"é":"1","日":"2","é":"3"}"#), ["é"]);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("i18n");
    let mut read = 0;
    let mut duplicates = Vec::new();
    for entry in fs::read_dir(dir).expect("i18n folder") {
      let path = entry.expect("entry").path();
      if path.extension().is_some_and(|ext| ext == "json") {
        read += 1;
        let json = fs::read_to_string(&path).expect("translation file");
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        duplicates.extend(
          duplicate_keys(&json)
            .iter()
            .map(|key| format!("{name}: {key}")),
        );
      }
    }
    assert!(read >= 3, "translation files not found");
    assert!(duplicates.is_empty(), "duplicated keys: {duplicates:?}");
  }

  fn rust_sources(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
      let path = entry.unwrap().path();
      let name = path.to_string_lossy();
      if path.is_dir() {
        rust_sources(&path, found);
      } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
        found.push(path);
      }
    }
  }

  /// Source without its `#[cfg(test)]` items, relying on rustfmt indentation.
  fn without_test_items(source: &str) -> String {
    let mut kept = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
      let code = line.trim_start();
      if !code.starts_with("#[cfg(test)]") && !code.starts_with("#[cfg(all(test") {
        kept.push_str(line);
        kept.push('\n');
        continue;
      }
      let end = format!("{}}}", line.split_at(line.len() - code.len()).0);
      let mut opened = false;
      for line in lines.by_ref() {
        if opened {
          if line == end {
            break;
          }
        } else if line.ends_with('{') {
          opened = true;
        } else if line.ends_with([';', ',', '}']) {
          break;
        }
      }
    }
    kept
  }

  /// Value of a string literal, read from just after its opening quote.
  fn unescape(literal: &str) -> String {
    let mut text = String::new();
    let mut chars = literal.chars().peekable();
    while let Some(c) = chars.next() {
      match c {
        '"' => break,
        '\\' => match chars.next() {
          Some('n') => text.push('\n'),
          Some('u') => {
            let hex: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
            text.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
          }
          Some('\n') => while chars.next_if(|c| c.is_whitespace()).is_some() {},
          Some(escaped) => text.push(escaped),
          None => break,
        },
        c => text.push(c),
      }
    }
    text
  }

  /// Literals given directly to `t(...)` or to its local alias `t_(...)`.
  fn translated_literals(source: &str) -> Vec<String> {
    ["t(", "t_("]
      .iter()
      .flat_map(|call| {
        source
          .match_indices(call)
          .map(|(at, _)| source.split_at(at))
          .filter(|(before, _)| !before.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
          .filter_map(move |(_, from)| from.strip_prefix(call)?.trim_start().strip_prefix('"'))
          .map(unescape)
      })
      .collect()
  }

  #[test]
  fn every_translated_literal_is_a_ui_key() {
    assert_eq!(
      translated_literals("i18n.t(\n  \"a \\\"b\\\" \\u{2026}\\\n   c\"); format(\"d\")"),
      ["a \"b\" \u{2026}c"]
    );
    let mut files = Vec::new();
    rust_sources(
      &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
      &mut files,
    );
    let mut unknown: Vec<String> = files
      .iter()
      .flat_map(|path| {
        let source = without_test_items(&fs::read_to_string(path).unwrap());
        translated_literals(&source)
      })
      .filter(|key| !UI_KEYS.contains(&key.as_str()))
      .collect();
    unknown.sort_unstable();
    unknown.dedup();
    assert!(unknown.is_empty(), "missing from UI_KEYS: {unknown:#?}");
  }

  #[test]
  fn wallpaper_sync_labels_are_translated() {
    let keys = [
      "Sync Windows wallpaper",
      "Syncs the Windows desktop wallpaper with the album art of the song playing",
      "Monitors",
      "Primary monitor only",
      "One render per monitor (span)",
      "Blur",
      "Blur reference width",
      "Album colour mix",
      "Brightness",
      "Glow size",
      "Dithering",
      "Off",
      "Gradient resolution",
      "Full resolution",
      "Crossfade",
      "Duration",
      "Frame rate",
      "Easing",
      "Smooth",
      "Linear",
      "Alignment",
      "Centred on the change",
      "Ends on the change",
      "Starts on the change",
      "Skip when the desktop is hidden",
      "Pre-render the next song",
      "Pre-render as soon as the next song is known",
      "Cache renders on disk",
      "Force the Windows wallpaper style",
      "Restore the previous wallpaper when disabled",
      "Match app background",
      "Reset",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} missing from UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} non traduit en {lang}"
        );
      }
    }
  }

  #[test]
  fn immersive_labels_are_translated() {
    let keys = [
      "Immersive",
      "Configure",
      "Background brightness",
      "Blur",
      "Album colour mix",
      "Panel opacity",
      "Glass buttons",
      "Reset",
    ];
    for lang in ["fr", "ru", "uk"] {
      let i18n = I18n::load(lang, &empty_cache());
      for key in keys {
        assert!(UI_KEYS.contains(&key), "{key} absent de UI_KEYS");
        assert!(
          i18n.translated(key).is_some(),
          "{key} non traduit en {lang}"
        );
      }
    }
  }
}
