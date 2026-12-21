//! Authenticated QUIC for linked devices, with a relay when direct paths fail.

use super::service::{NowPlaying, PlaybackCommand, RemoteControl};
use crate::jam::code::{Invite, JamCode};
use crate::jam::rendezvous::{self, RelayClient};
use crate::jam::transport::Room;
use iroh::address_lookup::{N0_DNS_PKARR_RELAY_PROD, PkarrRelayClient};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use iroh_tickets::Ticket;
use iroh_tickets::endpoint::EndpointTicket;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

const ALPN: &[u8] = b"corrode-music/device-sync/1";
const MAX_PACKET: usize = 8 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
const INVITE_PREFIX: &str = "corrode-sync:";

#[derive(Clone, Debug)]
pub struct Pairing {
  pub addr: EndpointAddr,
  pub token: Room,
}

impl Pairing {
  pub fn encode(&self) -> String {
    let ticket = EndpointTicket::new(self.addr.clone()).encode_string();
    format!("{INVITE_PREFIX}{}:{ticket}", self.token.to_hex())
  }

  pub fn decode(code: &str) -> Option<Self> {
    let (token, ticket) = code.trim().strip_prefix(INVITE_PREFIX)?.split_once(':')?;
    let token = Room::from_hex(token)?;
    let addr = ticket
      .parse::<EndpointTicket>()
      .ok()?
      .endpoint_addr()
      .clone();
    Some(Self { addr, token })
  }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Request {
  Pair {
    token: String,
    name: String,
    addr: EndpointAddr,
  },
  Sync {
    data: Value,
  },
  Control {
    command: PlaybackCommand,
  },
  LanOffer {
    name: String,
    token: String,
    position: Option<NowPlaying>,
  },
  LanDecision,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Response {
  Paired {
    name: String,
    #[serde(default)]
    profile: Option<String>,
  },
  Sync {
    data: Value,
  },
  Controlled {
    position: Option<NowPlaying>,
  },
  ControlState {
    state: Option<RemoteControl>,
  },
  Refused,
  Pending,
}

pub async fn bind(identity: [u8; 32]) -> Result<Endpoint, String> {
  let builder = || {
    Endpoint::builder(presets::N0)
      .addr_filter(iroh::address_lookup::AddrFilter::relay_only())
      .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
      .secret_key(SecretKey::from_bytes(&identity))
      .alpns(vec![ALPN.to_vec()])
  };
  // Keep the address in a saved invitation useful across restarts on the same LAN,
  // including when the public address lookup service is temporarily unavailable.
  let port = 40_000 + u16::from_be_bytes([identity[0], identity[1]]) % 20_000;
  let direct = builder()
    .clear_ip_transports()
    .bind_addr(std::net::SocketAddrV4::new(
      std::net::Ipv4Addr::UNSPECIFIED,
      port,
    ))
    .map_err(|error| error.to_string())?;
  if let Ok(endpoint) = direct.bind().await {
    return Ok(endpoint);
  }
  builder().bind().await.map_err(|error| error.to_string())
}

fn discovery(endpoint: &Endpoint) -> Result<RelayClient, String> {
  let url = N0_DNS_PKARR_RELAY_PROD
    .parse()
    .map_err(|_| "Invalid discovery address".to_string())?;
  Ok(RelayClient::Pkarr(PkarrRelayClient::new(
    url,
    endpoint.tls_config().clone(),
    endpoint
      .dns_resolver()
      .map_err(|error| error.to_string())?
      .clone(),
  )))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  #[ignore = "requires access to the public Iroh relay"]
  async fn sync_exchanges_an_authenticated_packet_over_the_public_relay() {
    let bind = || {
      Endpoint::builder(presets::N0)
        .clear_ip_transports()
        .clear_address_lookup()
        .alpns(vec![ALPN.to_vec()])
        .bind()
    };
    let (host, guest) = tokio::join!(bind(), bind());
    let (host, guest) = (host.unwrap(), guest.unwrap());
    tokio::time::timeout(Duration::from_secs(15), host.online())
      .await
      .expect("public relay unavailable");
    let address = host.addr();
    assert!(address.ip_addrs().next().is_none());
    assert!(address.relay_urls().next().is_some());
    let expected = guest.id();
    let server = tokio::spawn(async move {
      let connection = host.accept().await.unwrap().await.unwrap();
      serve(connection, async |peer, request| {
        assert_eq!(peer, expected);
        assert!(matches!(request, Request::Sync { .. }));
        Response::Sync {
          data: Value::Bool(true),
        }
      })
      .await
      .unwrap();
    });
    let response = exchange(&guest, address, Request::Sync { data: Value::Null })
      .await
      .unwrap();
    assert!(matches!(
      response,
      Response::Sync {
        data: Value::Bool(true)
      }
    ));
    server.await.unwrap();
    guest.close().await;
  }

  #[tokio::test]
  async fn a_direct_connection_authenticates_the_remote_device() {
    async fn local_endpoint() -> Endpoint {
      Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap()
    }

    let host = local_endpoint().await;
    let peer = local_endpoint().await;
    let expected = peer.id();
    let pairing = Pairing {
      addr: host.addr(),
      token: Room::random().unwrap(),
    };
    let decoded = Pairing::decode(&pairing.encode()).unwrap();
    assert_eq!(decoded.addr, pairing.addr);
    assert!(decoded.token.ct_eq(&pairing.token));
    let address = host.addr();
    let accept = tokio::spawn(async move {
      let connection = host.accept().await.unwrap().await.unwrap();
      serve(connection, async |id, request| {
        assert_eq!(id, expected);
        assert!(matches!(request, Request::Sync { .. }));
        Response::Refused
      })
      .await
      .unwrap();
    });
    let response = exchange(&peer, address, Request::Sync { data: Value::Null })
      .await
      .unwrap();
    assert!(matches!(response, Response::Refused));
    accept.await.unwrap();
  }
}

pub async fn publish(endpoint: &Endpoint, pairing: &Pairing) -> Result<String, String> {
  let invite = Invite {
    room: pairing.token,
    addr: pairing.addr.clone(),
  };
  let published = tokio::time::timeout(
    TIMEOUT,
    rendezvous::claim(&discovery(endpoint)?, &invite, || JamCode::random().ok()),
  )
  .await
  .map_err(|_| "Pairing discovery timed out".to_string())?
  .map_err(|error| error.to_string())?;
  Ok(published.code.display())
}

pub async fn lookup(endpoint: &Endpoint, code: &str) -> Result<Pairing, String> {
  if let Some(pairing) = Pairing::decode(code) {
    return Ok(pairing);
  }
  let code = JamCode::parse(code).ok_or_else(|| "Invalid pairing code".to_string())?;
  let Invite { room, addr } =
    tokio::time::timeout(TIMEOUT, rendezvous::lookup(&discovery(endpoint)?, &code))
      .await
      .map_err(|_| "Pairing lookup timed out".to_string())?
      .map_err(|error| error.to_string())?;
  Ok(Pairing { addr, token: room })
}

pub async fn exchange(
  endpoint: &Endpoint,
  peer: EndpointAddr,
  request: Request,
) -> Result<Response, String> {
  tokio::time::timeout(TIMEOUT, async {
    let connection = crate::jam::iroh::connect_with_discovery(endpoint, peer, ALPN)
      .await
      .map_err(|e| e.to_string())?;
    let (mut send, mut receive) = connection.open_bi().await.map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PACKET {
      return Err("Sync packet exceeds the size limit".to_string());
    }
    send.write_all(&bytes).await.map_err(|e| e.to_string())?;
    send.finish().map_err(|e| e.to_string())?;
    let reply = receive
      .read_to_end(MAX_PACKET)
      .await
      .map_err(|e| e.to_string())?;
    serde_json::from_slice(&reply).map_err(|e| e.to_string())
  })
  .await
  .map_err(|_| "Device is offline or unreachable".to_string())?
}

pub async fn serve(
  connection: Connection,
  handle: impl AsyncFnOnce(EndpointId, Request) -> Response,
) -> Result<(), String> {
  tokio::time::timeout(TIMEOUT, async {
    let (mut send, mut receive) = connection.accept_bi().await.map_err(|e| e.to_string())?;
    let bytes = receive
      .read_to_end(MAX_PACKET)
      .await
      .map_err(|e| e.to_string())?;
    let request = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let response = handle(connection.remote_id(), request).await;
    let reply = serde_json::to_vec(&response).map_err(|e| e.to_string())?;
    if reply.len() > MAX_PACKET {
      return Err("Sync packet exceeds the size limit".to_string());
    }
    send.write_all(&reply).await.map_err(|e| e.to_string())?;
    send.finish().map_err(|e| e.to_string())?;
    send.stopped().await.map_err(|e| e.to_string())?;
    Ok(())
  })
  .await
  .map_err(|_| "Device sync timed out".to_string())?
}
