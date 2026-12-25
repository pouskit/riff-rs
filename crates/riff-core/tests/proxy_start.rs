//! The proxy of the process is fixed once, before the first client. Separate binary: it sets that choice.

use riff_core::net::Http;
use riff_core::net::system_proxy;
use riff_core::paths;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "support/temp.rs"]
mod temp;

/// A single test: order matters, and the environment is not shared with other threads.
#[tokio::test]
async fn the_proxy_typed_in_riff_is_fixed_before_the_first_client() {
  let root = temp::TempDir::new("proxy-start");
  std::fs::create_dir_all(root.join("data")).unwrap();
  // SAFETY: no other thread exists yet in this single-test binary.
  unsafe {
    std::env::set_var("RIFF_DATA_DIR", root.join("data"));
    std::env::set_var("LOCALAPPDATA", root.join("local"));
    std::env::set_var("XDG_CONFIG_HOME", root.join("xdg"));
    // macOS resolves the config folder from the home folder: never the real one.
    #[cfg(unix)]
    std::env::set_var("HOME", root.join("home"));
    // Should the typed proxy be lost, the requests still stay on this machine.
    std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:9");
    std::env::remove_var("RIFF_HTTP_FIXTURES");
  }
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let port = listener.local_addr().unwrap().port();
  let asked = tokio::spawn(async move {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).await.unwrap();
    let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
    String::from_utf8_lossy(&buf[..n]).into_owned()
  });

  system_proxy::start(Some(&format!("u:secret@127.0.0.1:{port}")));
  assert!(system_proxy::shared().own());
  let sent = Http::service().get("https://www.youtube.com/").send().await;
  assert!(sent.is_err());
  assert!(
    asked
      .await
      .unwrap()
      .starts_with("CONNECT www.youtube.com:443 ")
  );
  // Too late: the clients already hold the first one.
  system_proxy::start(None);
  assert!(system_proxy::shared().own());

  let log = std::fs::read_to_string(paths::log_path()).unwrap();
  let used = format!("proxy set in Riff in use: 127.0.0.1:{port}");
  assert!(log.contains(&used), "{log}");
  assert!(
    log
      .lines()
      .any(|line| line.contains("[WARN]") && line.contains("restart Riff")),
    "{log}"
  );
  assert!(!log.contains("secret"), "{log}");
}
