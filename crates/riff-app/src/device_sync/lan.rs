use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::net::UdpSocket;

const PORT: u16 = 39462;
const QUERY: &str = "corrode-music-discover/1:";
const REPLY: &str = "corrode-music-device/1:";

fn instance() -> &'static str {
  static INSTANCE: OnceLock<String> = OnceLock::new();
  INSTANCE.get_or_init(|| {
    let mut bytes = [0; 16];
    if getrandom::fill(&mut bytes).is_err() {
      return format!("{:032x}", std::process::id());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  })
}

fn local(address: std::net::IpAddr) -> bool {
  matches!(address, std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() || ip.is_loopback())
}

pub async fn announce() {
  let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)).await else {
    return;
  };
  let name = super::service::device_name();
  let mut buffer = [0; 512];
  while let Ok((size, from)) = socket.recv_from(&mut buffer).await {
    let Some(token) = std::str::from_utf8(&buffer[..size])
      .ok()
      .and_then(|value| value.strip_prefix(QUERY))
    else {
      continue;
    };
    if local(from.ip())
      && token != instance()
      && token.len() == 32
      && token.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
      let response = format!("{REPLY}{token}:{name}");
      let _ = socket.send_to(response.as_bytes(), from).await;
    }
  }
}

pub async fn scan() -> Result<Vec<(String, std::net::IpAddr)>, String> {
  let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
    .await
    .map_err(|error| error.to_string())?;
  socket
    .set_broadcast(true)
    .map_err(|error| error.to_string())?;
  socket
    .send_to(
      format!("{QUERY}{}", instance()).as_bytes(),
      (Ipv4Addr::BROADCAST, PORT),
    )
    .await
    .map_err(|error| error.to_string())?;

  let prefix = format!("{REPLY}{}:", instance());
  let mut found = BTreeSet::new();
  let mut buffer = [0; 512];
  let deadline = tokio::time::Instant::now() + Duration::from_millis(850);
  while let Ok(Ok((size, from))) =
    tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await
  {
    if !local(from.ip()) || from.port() != PORT {
      continue;
    }
    let Some(name) = std::str::from_utf8(&buffer[..size])
      .ok()
      .and_then(|value| value.strip_prefix(&prefix))
    else {
      continue;
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    if !name.trim().is_empty() {
      found.insert((name, from.ip()));
    }
    if found.len() >= 32 {
      break;
    }
  }
  Ok(found.into_iter().collect())
}
