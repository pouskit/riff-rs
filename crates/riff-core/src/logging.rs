//! Application log. Every message is masked before being written.

use crate::paths::{log_dir, log_path};
use regex::Regex;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const TS_FORMAT: &str = "%Y-%m-%dT%H:%M:%S%.3fZ";

pub const LOG_MAX_BYTES: u64 = 1024 * 1024;

/// Replaces the value of sensitive headers and parameters with `***`, in a URL, a JSON body or a form.
#[must_use]
pub fn redact(message: &str) -> String {
  static HEADERS: OnceLock<Regex> = OnceLock::new();
  static FIELDS: OnceLock<Regex> = OnceLock::new();
  static NETSCAPE: OnceLock<Regex> = OnceLock::new();
  static SHARE: OnceLock<Regex> = OnceLock::new();
  // A header value runs to the end of the line or JSON string: `Bearer x`, `SID=a; HSID=b`.
  // `Debug` output is covered too: escaped quotes (`\"`), `Some("x")`, `String("x")`, a literal `\n` before the name.
  let headers = HEADERS.get_or_init(|| {
    Regex::new(r#"(?i)(\b|\\[rnt])(authorization|cookie)((?:\\*["'])?\s*(?:[:=]|%3D)\s*(?:(?:Some|String)\(\s*)*(?:\\*["'])?)[^"\r\n]+"#)
      .expect("regex")
  });
  // Any name ending in token, secret or API key, plus `code`, `sk`, `password`, `api_sig`, `deeplKey`.
  // `%3F`, `%26`, `%3D`: encoded `?`, `&`, `=`, when a URL is itself passed as a parameter.
  let fields = FIELDS.get_or_init(|| {
    Regex::new(r#"(?i)(\b|%3F|%26|\\[rnt])([\w-]*(?:token|secret|api_?key)|deepl_?key|code|sk|password|api_sig)((?:\\*["'])?\s*(?:[:=]|%3D)\s*(?:(?:Some|String)\(\s*)*(?:\\*["'])?)[^&\s"',;})]+"#)
      .expect("regex")
  });
  // A `cookies.txt` line (domain, flag, path, secure, expiry, name, then the value): the value is masked.
  // The separator is a tab, or the `\t` that `Debug` writes for it.
  let netscape = NETSCAPE.get_or_init(|| {
    Regex::new(
      r"(?i)((?:#HttpOnly_)?[^\s]*?(?:\t|\\+t)(?:TRUE|FALSE)(?:\t|\\+t)[^\t\r\n]*?(?:\t|\\+t)(?:TRUE|FALSE)(?:\t|\\+t)-?\d+(?:\t|\\+t)[^\t\r\n]*?(?:\t|\\+t))[^\r\n]+",
    )
    .expect("regex")
  });
  let share =
    SHARE.get_or_init(|| Regex::new(r"(?i)(soundcloud\.[^\s]*/s-)[\w-]+").expect("regex"));
  let masked = netscape.replace_all(message, "$1***");
  let masked = headers.replace_all(&masked, "$1$2$3***");
  // Share token of a private SoundCloud link, which may be typed without a scheme.
  let masked = share.replace_all(&masked, "$1***");
  fields.replace_all(&masked, "$1$2$3***").into_owned()
}

/// Reduces any URL in the text (`https://`, `socks5://`...) to `scheme://host/…`: no credentials, path or parameters.
#[must_use]
pub fn redact_urls(message: &str) -> String {
  static URLS: OnceLock<Regex> = OnceLock::new();
  let urls =
    URLS.get_or_init(|| Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]*)://([^\s"<>]*)"#).expect("regex"));
  urls
    .replace_all(message, |caps: &regex::Captures| {
      let (url, closing) = split_closing_punctuation(&caps[2]);
      let authority = url.split(['/', '?', '#']).next().unwrap_or(url);
      // What precedes `@` is a credential: never written.
      let host = authority.rsplit('@').next().unwrap_or(authority);
      format!("{}://{host}/…{closing}", caps[1].to_ascii_lowercase())
    })
    .into_owned()
}

/// Splits off the punctuation that closes the sentence around a URL. A bracket opened inside the URL stays in it.
fn split_closing_punctuation(url: &str) -> (&str, &str) {
  // Counted once: a hostile URL may end with thousands of brackets.
  let unmatched = |close: char, open: char| {
    let opened = url.matches(open).count();
    url.matches(close).count().saturating_sub(opened)
  };
  let (mut round, mut square) = (unmatched(')', '('), unmatched(']', '['));
  let end = url
    .char_indices()
    .rev()
    .find(|&(_, last)| match last {
      ')' if round > 0 => {
        round -= 1;
        false
      }
      ']' if square > 0 => {
        square -= 1;
        false
      }
      '\'' | '.' | ',' | ';' | ':' | '!' | '}' => false,
      _ => true,
    })
    .map_or(0, |(at, last)| at + last.len_utf8());
  url.split_at(end)
}

pub fn log_entry(level: &str, message: &str) {
  let dir = log_dir();
  if fs::create_dir_all(&dir).is_err() {
    return;
  }
  let path = log_path();
  if let Ok(meta) = fs::metadata(&path)
    && meta.len() > LOG_MAX_BYTES
  {
    let rotated = dir.join("riff.log.1");
    let _ = fs::rename(&path, rotated);
  }
  append_entry(&path, level, message);
}

fn append_entry(path: &Path, level: &str, message: &str) {
  let ts = jiff::Timestamp::now().strftime(TS_FORMAT);
  let clean = redact(&redact_urls(message));
  let clipped: String = clean.chars().take(800).collect();
  if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
    // A single `write_all`: `writeln!` writes piece by piece, and the lines of two threads mix.
    let _ = file.write_all(format!("{ts} [{level}] {clipped}\n").as_bytes());
  }
}

/// Log file of the application (`tracing`): past [`LOG_MAX_BYTES`], it becomes `<name>.1` and starts again.
#[derive(Debug)]
pub struct RotatingLog {
  path: PathBuf,
  file: fs::File,
  written: u64,
  max: u64,
}

impl RotatingLog {
  /// # Errors
  /// The file cannot be opened.
  pub fn open(path: &Path) -> io::Result<Self> {
    Self::with_limit(path, LOG_MAX_BYTES)
  }

  fn with_limit(path: &Path, max: u64) -> io::Result<Self> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let written = file.metadata()?.len();
    Ok(Self {
      path: path.to_path_buf(),
      file,
      written,
      max,
    })
  }

  /// A failed rename (file held by another process) keeps the current file for another round. Another Riff may have
  /// rotated already: its new file is joined, not pushed over the old one.
  fn rotate(&mut self) {
    self.written = 0;
    let full = fs::metadata(&self.path).is_ok_and(|meta| meta.len() >= self.max);
    let mut old = self.path.clone().into_os_string();
    old.push(".1");
    if (!full || fs::rename(&self.path, old).is_ok())
      && let Ok(file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&self.path)
    {
      self.written = file.metadata().map_or(0, |meta| meta.len());
      self.file = file;
    }
  }
}

impl Write for RotatingLog {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    if self.written >= self.max {
      self.rotate();
    }
    // `tracing` writes one event at a time. Masked here: no call and no dependency can forget it.
    let line = redact(&redact_urls(&String::from_utf8_lossy(bytes)));
    self.file.write_all(line.as_bytes())?;
    self.written += line.len() as u64;
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    self.file.flush()
  }
}

pub fn tail_log(lines: usize) -> Vec<String> {
  let Ok(content) = fs::read_to_string(log_path()) else {
    return Vec::new();
  };
  let all: Vec<String> = content
    .lines()
    .filter(|l| !l.is_empty())
    .map(String::from)
    .collect();
  let start = all.len().saturating_sub(lines);
  all[start..].to_vec()
}

#[cfg(test)]
mod tests {
  use super::*;

  const SECRET: &str = "SENTINELLE123";

  #[test]
  fn timestamp_is_utc_iso_with_milliseconds() {
    let ts = jiff::Timestamp::new(1_795_000_000, 789_999_999).unwrap();
    assert_eq!(
      ts.strftime(TS_FORMAT).to_string(),
      "2026-11-18T11:06:40.789Z"
    );
  }

  #[test]
  fn every_sensitive_field_is_masked_in_every_form() {
    let keys = [
      "access_token",
      "refresh_token",
      "api_key",
      "client_secret",
      "code",
      "token",
      "apiKey",
      "deeplKey",
      "apiSecret",
      "refreshToken",
      "sk",
      "password",
      "api_sig",
      "secret_token",
      "id_token",
    ];
    for key in keys {
      for message in [
        format!("https://h.example/p?a=1&{key}={SECRET}&b=2"),
        format!("https://h.example/p?{key}={SECRET}"),
        format!("{key}={SECRET}"),
        format!("{{\"{key}\":\"{SECRET}\",\"x\":1}}"),
        format!("{{\"{key}\": \"{SECRET}\"}}"),
        format!("{key}: {SECRET}"),
        format!("url=https%3A%2F%2Fh.example%2F%3F{key}%3D{SECRET}"),
      ] {
        let out = redact(&message);
        assert!(!out.contains(SECRET), "fuite : {message} -> {out}");
      }
    }
  }

  #[test]
  fn authorization_and_cookie_values_are_masked() {
    for message in [
      format!("Authorization: Bearer {SECRET}"),
      format!("authorization: DeepL-Auth-Key {SECRET}:fx"),
      format!("AUTHORIZATION={SECRET}"),
      format!("{{\"Authorization\":\"Bearer {SECRET}\"}}"),
      format!("Authorization: SAPISIDHASH 123_{SECRET}"),
      format!("Cookie: SID={SECRET}; HSID={SECRET}"),
    ] {
      let out = redact(&message);
      assert!(!out.contains(SECRET), "fuite : {message} -> {out}");
      assert!(out.contains("***"), "{out}");
    }
  }

  #[test]
  fn a_netscape_cookie_line_is_masked() {
    for message in [
      format!(".youtube.com\tTRUE\t/\tTRUE\t1893456000\tSID\t{SECRET}"),
      format!("#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\t__Secure-3PSID\t{SECRET}\n"),
      format!("bad jar: music.youtube.com\tFALSE\t/\tFALSE\t-1\tPREF\tf={SECRET}&tz=x\r\nnext"),
    ] {
      let out = redact(&message);
      assert!(!out.contains(SECRET), "leak: {message:?} -> {out:?}");
      assert!(out.contains("***"), "{out:?}");
    }
    assert_eq!(
      redact("music.youtube.com\tFALSE\t/\tFALSE\t0\tPREF\tv\r\nnext"),
      "music.youtube.com\tFALSE\t/\tFALSE\t0\tPREF\t***\r\nnext"
    );
  }

  #[test]
  fn secrets_formatted_with_debug_are_masked() {
    for message in [
      format!(r#""{{\"access_token\":\"{SECRET}\"}}""#),
      format!(r#"{{\\\"refresh_token\\\":\\\"{SECRET}\\\"}}"#),
      format!(r#"{{\"Authorization\":\"Bearer {SECRET}\"}}"#),
      format!(r#"access_token: Some("{SECRET}")"#),
      format!(r#""token": String("{SECRET}")"#),
      format!(r#"authorization: Some("Bearer {SECRET}")"#),
      format!(r#"password: Some(String(\"{SECRET}\"))"#),
      format!(r#"body: "a\r\nCookie: SID={SECRET}\r\n""#),
      format!(r#"body: "a\npassword={SECRET}""#),
      format!(r#""bad jar: .youtube.com\tTRUE\t/\tTRUE\t1893456000\tSID\t{SECRET}""#),
      format!(r#"#HttpOnly_.youtube.com\\tTRUE\\t/\\tTRUE\\t0\\tSID\\t{SECRET}"#),
    ] {
      let out = redact(&message);
      assert!(!out.contains(SECRET), "leak: {message} -> {out}");
      assert!(out.contains("***"), "{out}");
    }
  }

  /// A server can answer with such a URL: the time must stay proportional to its length.
  #[test]
  fn a_url_ending_with_many_brackets_is_reduced_quickly() {
    let closing = ")".repeat(20_000);
    let started = std::time::Instant::now();
    let out = redact_urls(&format!("https://h/p?sig=X{closing}"));
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(out, format!("https://h/…{closing}"));
  }

  #[test]
  fn a_url_with_punctuation_is_reduced_whole() {
    for (message, expected) in [
      ("https://h/it's?sig=X", "https://h/…"),
      ("GET https://h/a(b)c?sig=X failed", "GET https://h/… failed"),
      ("'https://h/a[0]?sig=X'.", "'https://h/…'."),
      ("(see https://h/p?sig=X), then", "(see https://h/…), then"),
      ("http://[::1]:80/p?sig=X", "http://[::1]:80/…"),
      ("[http://[::1]]", "[http://[::1]/…]"),
      ("https://u:p'w)@h/x", "https://h/…"),
    ] {
      assert_eq!(redact_urls(message), expected, "{message}");
    }
  }

  #[test]
  fn lines_of_concurrent_threads_are_never_mixed() {
    let dir = crate::test_temp::TempDir::new("concurrent-log");
    let path = dir.join("riff.log");
    let padding = "x".repeat(200);
    std::thread::scope(|scope| {
      for thread in 0..8 {
        let (path, padding) = (&path, &padding);
        scope.spawn(move || {
          for line in 0..200 {
            append_entry(path, "TEST", &format!("{thread}-{line} {padding}"));
          }
        });
      }
    });
    let text = fs::read_to_string(&path).unwrap();
    let mut seen: Vec<&str> = text
      .lines()
      .map(|line| {
        let entry = line
          .split_once("Z [TEST] ")
          .and_then(|(_, message)| message.strip_suffix(padding.as_str()));
        entry.unwrap_or_else(|| panic!("torn line: {line:?}"))
      })
      .collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 1600);
  }

  #[test]
  fn ordinary_messages_are_unchanged() {
    for message in [
      "server.rs listening on 127.0.0.1:38472",
      "yt-dlp exited with code 1",
      "https://api.deezer.com/search?q=daft&limit=1",
      "Tool download failed: ffmpeg: HTTP 404",
      "error_code=5",
      "task: done",
    ] {
      assert_eq!(redact(message), message);
    }
  }

  #[test]
  fn urls_are_reduced_to_scheme_and_host() {
    assert_eq!(
      redact_urls("GET https://rr3---sn-x.googlevideo.com/videoplayback?ip=1.2.3.4&sig=abc a"),
      "GET https://rr3---sn-x.googlevideo.com/… a"
    );
    assert_eq!(
      redact_urls("(http://user:pw@h.example:8080/p#f) and HTTPS://H.example"),
      "(http://h.example:8080/…) and https://H.example/…"
    );
    assert_eq!(redact_urls("response 403, no URL"), "response 403, no URL");
  }

  #[test]
  fn fields_around_a_secret_are_kept() {
    assert_eq!(
      redact("https://h.example/p?a=1&token=abc&b=2"),
      "https://h.example/p?a=1&token=***&b=2"
    );
  }

  #[test]
  fn a_private_soundcloud_link_loses_its_token_with_or_without_a_scheme() {
    for link in [
      "https://soundcloud.com/a/sets/b/s-AbC123?x=1",
      "soundcloud.com/a/b/s-AbC123",
      "on.soundcloud.com/s-AbC123",
    ] {
      let out = redact(&format!("import failed: {link}: gone"));
      assert!(!out.contains("AbC123"), "{out}");
    }
    assert_eq!(redact("soundcloud.com/a/news-b"), "soundcloud.com/a/news-b");
  }

  #[test]
  fn the_credentials_of_any_proxy_are_hidden() {
    assert_eq!(
      redact_urls("proxy socks5h://user:pw@h.example:1080 refused"),
      "proxy socks5h://h.example:1080/… refused"
    );
  }

  #[test]
  fn the_application_log_is_masked_whatever_the_call() {
    let dir = crate::test_temp::TempDir::new("masked-log");
    let path = dir.join("app.log");
    let mut log = RotatingLog::open(&path).unwrap();
    let line = format!("INFO relay https://u:{SECRET}@h.example/{SECRET}?a=1 token={SECRET}\n");
    log.write_all(line.as_bytes()).unwrap();
    drop(log);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.starts_with("INFO relay https://h.example/…") && text.ends_with('\n'));
  }

  #[test]
  fn two_processes_do_not_push_out_the_log_of_each_other() {
    let dir = crate::test_temp::TempDir::new("rotating-two");
    let path = dir.join("app.log");
    let mut first = RotatingLog::with_limit(&path, 100).unwrap();
    let mut second = RotatingLog::with_limit(&path, 100).unwrap();
    first.write_all(&[b'a'; 60]).unwrap();
    second.write_all(&[b'b'; 100]).unwrap();
    first.write_all(&[b'a'; 60]).unwrap();
    // `first` rotates and starts a new file, then `second`, whose own count is full too, joins it.
    first.write_all(b"new1").unwrap();
    second.write_all(b"new2").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new1new2");
    assert_eq!(fs::read(dir.join("app.log.1")).unwrap().len(), 220);
  }

  #[test]
  fn the_application_log_rotates_during_a_session() {
    let dir = crate::test_temp::TempDir::new("rotating-log");
    let path = dir.join("app.log");
    fs::write(&path, vec![b'o'; 100]).unwrap();
    let mut log = RotatingLog::with_limit(&path, 100).unwrap();
    for _ in 0..25 {
      log.write_all(&[b'n'; 10]).unwrap();
    }
    drop(log);
    assert_eq!(fs::read(&path).unwrap(), vec![b'n'; 50]);
    assert_eq!(fs::read(dir.join("app.log.1")).unwrap(), vec![b'n'; 100]);
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2);
  }
}
