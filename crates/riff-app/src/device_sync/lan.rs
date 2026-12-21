use super::service::{Peer, Service};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::net::UdpSocket;

const PORT: u16 = 39462;
const QUERY: &str = "corrode-music-discover/1:";
const REPLY: &str = "corrode-music-device/1:";

pub(super) fn instance() -> &'static str {
  static INSTANCE: OnceLock<String> = OnceLock::new();
  INSTANCE.get_or_init(|| {
    let mut bytes = [0; 16];
    if getrandom::fill(&mut bytes).is_err() {
      return format!("{:032x}", std::process::id());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
  })
}

pub(super) fn local(address: std::net::IpAddr) -> bool {
  let ip = match address {
    std::net::IpAddr::V4(ip) => ip,
    std::net::IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
      Some(ip) => ip,
      None => return false,
    },
  };
  ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

pub async fn announce(service: Arc<Service>) {
  let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)).await else {
    return;
  };
  let name = super::service::device_name();
  let Ok((id, port)) = service.lan_endpoint().await else {
    return;
  };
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
      let response = format!("{REPLY}{token}:{id}:{port}:{}:{name}", instance());
      let _ = socket.send_to(response.as_bytes(), from).await;
    }
  }
}

#[derive(Clone, Debug)]
pub struct Nearby {
  pub peer: Peer,
  pub token: String,
}

pub async fn scan() -> Result<Vec<Nearby>, String> {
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
  let mut found = BTreeMap::new();
  let mut buffer = [0; 512];
  let deadline = tokio::time::Instant::now() + Duration::from_millis(850);
  while let Ok(Ok((size, from))) =
    tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await
  {
    if !local(from.ip()) || from.port() != PORT {
      continue;
    }
    let Some(payload) = std::str::from_utf8(&buffer[..size])
      .ok()
      .and_then(|value| value.strip_prefix(&prefix))
    else {
      continue;
    };
    let fields = payload.splitn(4, ':').collect::<Vec<_>>();
    let [id, port, token, name] = fields.as_slice() else {
      continue;
    };
    let (Ok(id), Ok(port)) = (id.parse::<iroh::EndpointId>(), port.parse::<u16>()) else {
      continue;
    };
    if port == 0 || token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
      continue;
    }
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    if !name.trim().is_empty() {
      let addr =
        iroh::EndpointAddr::new(id).with_ip_addr(std::net::SocketAddr::new(from.ip(), port));
      found.insert(
        id,
        Nearby {
          peer: Peer { name, addr },
          token: (*token).to_owned(),
        },
      );
    }
    if found.len() >= 32 {
      break;
    }
  }
  Ok(found.into_values().collect())
}
