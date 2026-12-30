//! Hosts allowed for the `Service` profile. Patterns: exact name, or `*.domain` (subdomains only, not the bare domain).

const SERVICE_HOSTS: &[&str] = &[
  // YouTube: innertube search and playback, playlists, fallback pages.
  "www.youtube.com",
  "youtube.com",
  "m.youtube.com",
  "music.youtube.com",
  // YouTube short link, resolved during an import.
  "youtu.be",
  // YouTube audio streams (audio-proxy, stream check).
  "*.googlevideo.com",
  // YouTube thumbnails (`i.ytimg.com`, `i9.ytimg.com`...); also reachable by `PublicImage`.
  "*.ytimg.com",
  // Deezer: search, artists, albums, playlist import.
  "api.deezer.com",
  // Deezer pages: target of short links and imports.
  "deezer.com",
  "www.deezer.com",
  // Deezer short link, resolved during an import.
  "link.deezer.com",
  // Deezer covers (`cdn-images.dzcdn.net`, `e-cdns-images.dzcdn.net`); also reachable by `PublicImage`.
  "*.dzcdn.net",
  // iTunes: search, charts, cover and album fallback.
  "itunes.apple.com",
  // Apple Music: playlist import.
  "music.apple.com",
  // iTunes covers (`is1-ssl.mzstatic.com`...); also reachable by `PublicImage`.
  "*.mzstatic.com",
  // SoundCloud: public pages, client_id, API, import, stream resolution.
  "soundcloud.com",
  "www.soundcloud.com",
  "m.soundcloud.com",
  "api.soundcloud.com",
  "api-v2.soundcloud.com",
  // SoundCloud short link, resolved during an import.
  "on.soundcloud.com",
  "soundcloud.app.goo.gl",
  // SoundCloud: audio streams (`playback.media-streaming.soundcloud.cloud`, observed on 2026-11-02).
  "*.soundcloud.cloud",
  // SoundCloud: scripts (`a-v2`) and media CDN.
  "*.sndcdn.com",
  // Spotify : API officielle (connexion utilisateur).
  "api.spotify.com",
  // Spotify: OAuth token and authorization page.
  "accounts.spotify.com",
  // Spotify: embedded page for public imports and linked albums.
  "open.spotify.com",
  // Spotify: Pathfinder API for public imports.
  "api-partner.spotify.com",
  // Last.fm : API (biographie, auditeurs, scrobble).
  "ws.audioscrobbler.com",
  // Last.fm: authorization page.
  "www.last.fm",
  "last.fm",
  // Paroles.
  "lrclib.net",
  "genius.com",
  "music.163.com",
  // Yandex Music: playlist import.
  "api.music.yandex.net",
  // Translation, only if the user enables it. Receives the lyrics and texts to translate.
  "translate.googleapis.com",
  "api.deepl.com",
  "api-free.deepl.com",
  // UI brand icons, cached on disk. Receives only the brand name.
  "cdn.simpleicons.org",
  // yt-dlp and ffmpeg download (see `TOOL_ORIGINS`).
  "github.com",
  "objects.githubusercontent.com",
  "release-assets.githubusercontent.com",
  // riff-rs update check, on request. Not used to open URLs (`os::is_allowed_external_url`).
  "api.github.com",
  // MusicBrainz: new-release check for followed artists, only if the user enables it. Receives artist names, then ids.
  "musicbrainz.org",
];

// `release-assets`: actual target of GitHub releases, observed on 2026-11-02 for yt-dlp.
const TOOL_ORIGINS: &[&str] = &[
  "github.com",
  "objects.githubusercontent.com",
  "release-assets.githubusercontent.com",
];

/// Image CDNs accepted for covers received from a jam participant, a plugin or an imported file.
/// The first four are also reachable by `PublicImage`; the Google hosts serve YouTube Music art.
pub const COVER_HOSTS: &[&str] = &[
  "*.ytimg.com",
  "*.dzcdn.net",
  "*.mzstatic.com",
  "*.sndcdn.com",
  "lh3.googleusercontent.com",
  "yt3.googleusercontent.com",
];

fn matches(pattern: &str, host: &str) -> bool {
  match pattern.strip_prefix("*.") {
    Some(domain) => host
      .strip_suffix(domain)
      .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
    None => pattern == host,
  }
}

fn listed(patterns: &[&str], host: &str) -> bool {
  let host = host.trim_end_matches('.').to_ascii_lowercase();
  patterns.iter().any(|p| matches(p, &host))
}

/// True if `host` is in the `Service` profile list.
#[must_use]
pub fn is_allowed(host: &str) -> bool {
  listed(SERVICE_HOSTS, host)
}

/// True if `host` is an image CDN of `COVER_HOSTS`.
#[must_use]
pub fn is_cover_host(host: &str) -> bool {
  listed(COVER_HOSTS, host)
}

/// True if `host` is an accepted origin to download yt-dlp and ffmpeg.
#[must_use]
pub fn is_tool_origin(host: &str) -> bool {
  listed(TOOL_ORIGINS, host)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn listed_hosts_are_allowed_and_wildcards_match_subdomains_only() {
    assert!(is_allowed("api.deezer.com"));
    assert!(is_allowed("rr3---sn-abc.googlevideo.com"));
    assert!(!is_allowed("googlevideo.com"));
    assert!(!is_allowed("evilgooglevideo.com"));
    assert!(!is_allowed("googlevideo.com.evil.example"));
    assert!(!is_allowed("evil.example"));
  }

  #[test]
  fn google_oauth_hosts_are_refused() {
    for host in [
      "accounts.google.com",
      "oauth2.googleapis.com",
      "www.googleapis.com",
    ] {
      assert!(!is_allowed(host), "{host}");
    }
    assert!(is_allowed("translate.googleapis.com"));
  }

  #[test]
  fn real_stream_hosts_seen_in_production_are_listed() {
    assert!(is_allowed("rr4---sn-4g5e6nzl.googlevideo.com"));
    assert!(is_allowed("playback.media-streaming.soundcloud.cloud"));
    assert!(is_allowed("cf-hls-media.sndcdn.com"));
  }

  #[test]
  fn matching_ignores_case_and_the_trailing_dot() {
    assert!(is_allowed("API.Deezer.COM"));
    assert!(is_allowed("api.deezer.com."));
  }

  #[test]
  fn the_release_api_is_listed_for_the_update_check_only() {
    assert!(is_allowed("api.github.com"));
    assert!(!is_tool_origin("api.github.com"));
    assert!(!is_allowed("evil.api.github.com"));
  }

  #[test]
  fn musicbrainz_is_listed_without_its_subdomains() {
    assert!(is_allowed("musicbrainz.org"));
    assert!(!is_allowed("sub.musicbrainz.org"));
    assert!(!is_allowed("evilmusicbrainz.org"));
  }

  #[test]
  fn tool_origins_are_limited_to_github() {
    assert!(is_tool_origin("github.com"));
    assert!(is_tool_origin("objects.githubusercontent.com"));
    assert!(is_tool_origin("release-assets.githubusercontent.com"));
    assert!(!is_tool_origin("api.deezer.com"));
    assert!(!is_tool_origin("evil.githubusercontent.com"));
  }

  #[test]
  fn cover_hosts_are_image_cdns_only() {
    for host in [
      "evil.example",
      "ytimg.com",
      "api.deezer.com",
      "github.com",
      "x.googleusercontent.com",
    ] {
      assert!(!is_cover_host(host), "{host}");
    }
    for host in [
      "i.ytimg.com",
      "cdn-images.dzcdn.net",
      "is1-ssl.mzstatic.com",
      "i1.sndcdn.com",
      "lh3.googleusercontent.com",
      "yt3.googleusercontent.com",
    ] {
      assert!(is_cover_host(host), "{host}");
    }
  }

  /// Walks the core sources: every constant host in production code must be listed.
  #[test]
  fn every_host_written_in_the_core_sources_is_listed() {
    let re = regex::Regex::new(r"https?://([A-Za-z0-9.-]+)").expect("regex");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut missing = std::collections::BTreeSet::new();
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
      for entry in std::fs::read_dir(&dir).expect("source folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
          stack.push(path);
          continue;
        }
        if path.extension().is_none_or(|e| e != "rs") {
          continue;
        }
        let text = std::fs::read_to_string(&path).expect("source lisible");
        // Test code is always at the end of the file.
        let production = text.split("#[cfg(test)]").next().unwrap_or("");
        for line in production
          .lines()
          .filter(|l| !l.trim_start().starts_with("//"))
        {
          // Regex patterns write `a-v2\.sndcdn\.com`.
          let line = line.replace("\\.", ".");
          for caps in re.captures_iter(&line) {
            let host = &caps[1];
            // Loopback: inherited HTTP adapter (`local_base_url`), outside the `Service` profile.
            if host == "127.0.0.1" {
              continue;
            }
            // The donation page: opened in the browser, never requested by Riff, so it stays off the list.
            if host == "ko-fi.com" {
              assert!(!is_allowed(host));
              continue;
            }
            seen += 1;
            if !is_allowed(host) {
              missing.insert(format!("{host} ({})", path.display()));
            }
          }
        }
      }
    }
    assert!(
      seen > 30,
      "the walk found only {seen} URLs: wrong regex or folder"
    );
    assert!(
      missing.is_empty(),
      "hosts missing from the list: {missing:#?}"
    );
  }
}
