//! LAN discovery for RustUnion services: lets the app and the command line find PCs that share
//! a mouse and keyboard (desk mode) or a screen (streaming host) without typing an IP address.
//!
//! Protocol: a client broadcasts the request datagram `RUSTUNION-DISCOVER 1` to the fixed UDP
//! discovery port of each service it looks for ([`STREAM_DISCOVERY_PORT`] = 4252 for a streaming
//! host, [`DESK_DISCOVERY_PORT`] = 4260 for desk mode). A service that listens on a LAN address
//! answers with one unicast datagram: `RUSTUNION-HERE 1`, a service kind byte, the TCP port of
//! the service (big endian), the length of the computer name, the UTF-8 name, and for desk mode
//! one byte with the edge where the other PC sits. Replies come from the IP address the PC uses
//! on the local network; the client takes the IP from the datagram source. Anything malformed,
//! truncated, too long or with trailing bytes is ignored.
//!
//! Discovery is unauthenticated by design, like the discovery in DeskUnion and Synergy: a reply
//! carries only the computer name, the service kind, its TCP port and (for desk mode) the edge.
//! It never carries the pairing code, and every real connection still goes through the Noise
//! handshake with the pairing code. Anyone on the local network can send a request or a false
//! reply, so a found address is a convenience, not proof of identity.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::desk::{Edge, MAX_NAME_LEN};

/// Fixed UDP port on which a streaming host (`host`, TCP 4252 by default) answers discovery.
pub const STREAM_DISCOVERY_PORT: u16 = 4252;

/// Fixed UDP port on which desk sharing (`desk share`, TCP 4260 by default) answers discovery.
pub const DESK_DISCOVERY_PORT: u16 = 4260;

/// How long [`discover`] waits for replies when the caller has no other wish.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_millis(1500);

/// The discovery request datagram. Anything else is ignored by responders.
const REQUEST: &[u8] = b"RUSTUNION-DISCOVER 1";

/// Start of every discovery reply datagram.
const REPLY_MAGIC: &[u8] = b"RUSTUNION-HERE 1";

/// Largest datagram this module reads or sends (a reply with a 64-byte name is 85 bytes).
const MAX_DATAGRAM: usize = 256;

/// Which RustUnion service a discovery entry describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ServiceKind {
    /// A streaming host (`host`; the viewer connects to it).
    Stream,
    /// Desk mode (`desk share`: shared mouse, keyboard, clipboard and handed-off windows).
    Desk,
}

impl ServiceKind {
    /// The fixed UDP port this service answers discovery on.
    pub fn discovery_port(self) -> u16 {
        match self {
            ServiceKind::Stream => STREAM_DISCOVERY_PORT,
            ServiceKind::Desk => DESK_DISCOVERY_PORT,
        }
    }

    /// Short description used in messages.
    pub fn label(self) -> &'static str {
        match self {
            ServiceKind::Stream => "remote desktop host",
            ServiceKind::Desk => "desk sharing",
        }
    }

    fn byte(self) -> u8 {
        match self {
            ServiceKind::Stream => 1,
            ServiceKind::Desk => 2,
        }
    }

    fn from_byte(value: u8) -> Option<Self> {
        match value {
            1 => Some(ServiceKind::Stream),
            2 => Some(ServiceKind::Desk),
            _ => None,
        }
    }
}

/// The service a PC advertises or a discovery reply describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    /// Streaming host (`host`).
    Stream,
    /// Desk sharing, with the edge of the sharing PC where the other PC sits.
    Desk {
        /// Screen edge of the sharing PC where the other PC sits.
        edge: Edge,
    },
}

impl Service {
    /// The kind of service this is.
    pub fn kind(self) -> ServiceKind {
        match self {
            Service::Stream => ServiceKind::Stream,
            Service::Desk { .. } => ServiceKind::Desk,
        }
    }
}

/// What a running service tells other PCs about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advertised {
    /// Computer name shown to the other PC (1 to [`MAX_NAME_LEN`] bytes, no control characters).
    pub name: String,
    /// Which service answers.
    pub service: Service,
    /// TCP port the service listens on (4252 for a default host, 4260 for default desk mode).
    pub tcp_port: u16,
}

/// A RustUnion service found on the local network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Computer name the service reported.
    pub name: String,
    /// Source address of the reply: the PC's address on the local network.
    pub ip: Ipv4Addr,
    /// The service that answered.
    pub service: Service,
    /// TCP port of the service.
    pub tcp_port: u16,
}

impl Found {
    /// The kind of service this is.
    pub fn kind(&self) -> ServiceKind {
        self.service.kind()
    }

    /// Address to pass to `view` or `desk connect`, as `IP:PORT`.
    pub fn address(&self) -> String {
        format!("{}:{}", self.ip, self.tcp_port)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME_LEN && !name.chars().any(char::is_control)
}

fn encode_reply(advertised: &Advertised) -> Result<Vec<u8>, String> {
    if !valid_name(&advertised.name) {
        return Err("the PC name is empty, too long or contains control characters".into());
    }
    if advertised.tcp_port == 0 {
        return Err("the TCP port 0 cannot be advertised".into());
    }
    let name_len =
        u8::try_from(advertised.name.len()).map_err(|_| "the PC name is too long".to_owned())?;
    let mut out = Vec::with_capacity(REPLY_MAGIC.len() + 5 + advertised.name.len());
    out.extend_from_slice(REPLY_MAGIC);
    out.push(advertised.service.kind().byte());
    out.extend_from_slice(&advertised.tcp_port.to_be_bytes());
    out.push(name_len);
    out.extend_from_slice(advertised.name.as_bytes());
    if let Service::Desk { edge } = advertised.service {
        out.push(edge.to_byte());
    }
    Ok(out)
}

fn decode_reply(bytes: &[u8]) -> Option<Found> {
    let rest = bytes.strip_prefix(REPLY_MAGIC)?;
    let (&kind_byte, rest) = rest.split_first()?;
    let kind = ServiceKind::from_byte(kind_byte)?;
    let (&port_hi, rest) = rest.split_first()?;
    let (&port_lo, rest) = rest.split_first()?;
    let tcp_port = u16::from_be_bytes([port_hi, port_lo]);
    if tcp_port == 0 {
        return None;
    }
    let (&name_len, rest) = rest.split_first()?;
    let name_len = usize::from(name_len);
    if name_len == 0 || rest.len() < name_len {
        return None;
    }
    let (name_bytes, rest) = rest.split_at(name_len);
    let name = std::str::from_utf8(name_bytes).ok()?;
    if !valid_name(name) {
        return None;
    }
    let service = match kind {
        ServiceKind::Stream => {
            if !rest.is_empty() {
                return None;
            }
            Service::Stream
        }
        ServiceKind::Desk => {
            let (&edge_byte, rest) = rest.split_first()?;
            if !rest.is_empty() {
                return None;
            }
            Service::Desk {
                edge: Edge::from_byte(edge_byte).ok()?,
            }
        }
    };
    Some(Found {
        name: name.to_owned(),
        ip: Ipv4Addr::UNSPECIFIED,
        service,
        tcp_port,
    })
}

/// Answers discovery requests for one running service until it is dropped.
///
/// The responder listens on all IPv4 interfaces on the service's fixed UDP port. Dropping it
/// stops the thread and closes the port.
pub struct Responder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Responder {
    /// Start answering on the standard UDP discovery port of `advertised.service`.
    ///
    /// Only call this for a service that accepts LAN connections; a loopback-only service must
    /// not be advertised.
    pub fn start(advertised: Advertised) -> Result<Self, String> {
        let udp_port = advertised.service.kind().discovery_port();
        Self::start_on(advertised, udp_port)
    }

    fn start_on(advertised: Advertised, udp_port: u16) -> Result<Self, String> {
        let reply = encode_reply(&advertised)?;
        let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, udp_port)))
            .map_err(|e| format!("could not listen for discovery on UDP {udp_port}: {e}"))?;
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .map_err(|e| format!("could not set the discovery timeout: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("rustunion-discovery".into())
            .spawn(move || {
                let mut buf = [0u8; MAX_DATAGRAM];
                while !thread_stop.load(Ordering::Acquire) {
                    match socket.recv_from(&mut buf) {
                        Ok((len, from)) => {
                            if &buf[..len] == REQUEST {
                                let _ = socket.send_to(&reply, from);
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::WouldBlock
                                    | ErrorKind::TimedOut
                                    | ErrorKind::Interrupted
                                    | ErrorKind::ConnectionReset
                            ) => {}
                        Err(_) => thread::sleep(Duration::from_millis(100)),
                    }
                }
            })
            .map_err(|e| format!("could not start the discovery responder: {e}"))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The Windows computer name, cleaned for discovery and display: control characters removed,
/// trimmed, at most [`MAX_NAME_LEN`] bytes, `"Windows PC"` when nothing is left.
pub fn computer_name() -> String {
    clean_name(&std::env::var("COMPUTERNAME").unwrap_or_default())
}

fn clean_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return "Windows PC".to_owned();
    }
    let mut end = cleaned.len().min(MAX_NAME_LEN);
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    let cleaned = cleaned[..end].trim_end();
    if cleaned.is_empty() {
        "Windows PC".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// The IPv4 address this PC uses for its default route, used to list other PCs before this one.
/// A UDP connect only asks the routing table; it sends no packets.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    for target in ["192.0.2.1:9", "8.8.8.8:80"] {
        let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if socket.connect(target).is_err() {
            continue;
        }
        if let Ok(addr) = socket.local_addr()
            && let IpAddr::V4(ip) = addr.ip()
            && !ip.is_unspecified()
            && !ip.is_loopback()
        {
            return Some(ip);
        }
    }
    None
}

/// Search the local network for RustUnion services of the given kinds and return every reply
/// that arrives within `timeout`. Results from this PC come last (see [`sort_found`]).
///
/// The request is sent as a limited broadcast (255.255.255.255) to each kind's discovery port,
/// so all PCs on the same broadcast domain (normally one home or office LAN) are asked. Nothing
/// is sent to the internet. A socket error (for example no network) returns an empty list.
pub fn discover(kinds: &[ServiceKind], timeout: Duration) -> Vec<Found> {
    let requests: Vec<(Ipv4Addr, u16)> = kinds
        .iter()
        .map(|kind| (Ipv4Addr::BROADCAST, kind.discovery_port()))
        .collect();
    probe(&requests, kinds, timeout)
}

fn probe(requests: &[(Ipv4Addr, u16)], allowed: &[ServiceKind], timeout: Duration) -> Vec<Found> {
    if requests.is_empty() {
        return Vec::new();
    }
    let Ok(socket) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))) else {
        return Vec::new();
    };
    let _ = socket.set_broadcast(true);
    for &(target, port) in requests {
        let _ = socket.send_to(REQUEST, SocketAddr::from((target, port)));
    }
    let started = Instant::now();
    let mut found: Vec<Found> = Vec::new();
    let mut buf = [0u8; MAX_DATAGRAM];
    while let Some(remaining) = timeout.checked_sub(started.elapsed()) {
        if remaining.is_zero() {
            break;
        }
        let _ = socket.set_read_timeout(Some(remaining.min(Duration::from_millis(200))));
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                let IpAddr::V4(ip) = from.ip() else {
                    continue;
                };
                let Some(mut entry) = decode_reply(&buf[..len]) else {
                    continue;
                };
                if !allowed.contains(&entry.kind()) {
                    continue;
                }
                entry.ip = ip;
                // One entry per PC and service: a repeated reply replaces the earlier one.
                if let Some(existing) = found
                    .iter_mut()
                    .find(|f| f.ip == ip && f.kind() == entry.kind())
                {
                    *existing = entry;
                } else {
                    found.push(entry);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock
                        | ErrorKind::TimedOut
                        | ErrorKind::Interrupted
                        | ErrorKind::ConnectionReset
                ) => {}
            Err(_) => break,
        }
    }
    sort_found(&mut found, local_ipv4());
    found
}

/// Sort discovery results for display: PCs other than `local` first, then by name, IP address
/// and kind, so `[0]` is the most likely target when one PC shares and another one asks.
pub fn sort_found(found: &mut [Found], local: Option<Ipv4Addr>) {
    found.sort_by_cached_key(|item| {
        let is_local = local == Some(item.ip) || item.ip.is_loopback();
        (
            is_local,
            item.name.to_lowercase(),
            item.ip,
            item.kind() == ServiceKind::Desk,
            item.tcp_port,
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advertised(name: &str, service: Service, tcp_port: u16) -> Advertised {
        Advertised {
            name: name.to_owned(),
            service,
            tcp_port,
        }
    }

    fn free_udp_port() -> u16 {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        socket.local_addr().expect("address").port()
    }

    fn reply_bytes(advertised: &Advertised) -> Vec<u8> {
        encode_reply(advertised).expect("encode reply")
    }

    #[test]
    fn replies_round_trip_for_both_services() {
        for (advertised, expected) in [
            (
                advertised("Stue-PC", Service::Stream, 4252),
                advertised("Stue-PC", Service::Stream, 4252),
            ),
            (
                advertised("cronner-pc", Service::Desk { edge: Edge::Right }, 4260),
                advertised("cronner-pc", Service::Desk { edge: Edge::Right }, 4260),
            ),
            (
                advertised("æøå", Service::Desk { edge: Edge::Top }, 5000),
                advertised("æøå", Service::Desk { edge: Edge::Top }, 5000),
            ),
            (
                advertised(&"n".repeat(MAX_NAME_LEN), Service::Stream, 65535),
                advertised(&"n".repeat(MAX_NAME_LEN), Service::Stream, 65535),
            ),
        ] {
            let bytes = reply_bytes(&advertised);
            assert!(bytes.len() <= MAX_DATAGRAM);
            let mut decoded = decode_reply(&bytes).expect("decode");
            decoded.ip = Ipv4Addr::UNSPECIFIED;
            assert_eq!(
                Advertised {
                    name: decoded.name,
                    service: decoded.service,
                    tcp_port: decoded.tcp_port,
                },
                expected
            );
        }
    }

    #[test]
    fn invalid_advertisements_are_rejected() {
        assert!(encode_reply(&advertised("", Service::Stream, 4252)).is_err());
        assert!(encode_reply(&advertised("a\nb", Service::Stream, 4252)).is_err());
        assert!(
            encode_reply(&advertised(
                &"n".repeat(MAX_NAME_LEN + 1),
                Service::Stream,
                4252
            ))
            .is_err()
        );
        assert!(encode_reply(&advertised("pc", Service::Stream, 0)).is_err());
    }

    #[test]
    fn malformed_replies_are_ignored() {
        let good = reply_bytes(&advertised("PC", Service::Desk { edge: Edge::Left }, 4260));
        assert!(decode_reply(&good).is_some());
        // Wrong magic, or no magic at all.
        let mut wrong_magic = good.clone();
        wrong_magic[0] = b'X';
        assert!(decode_reply(&wrong_magic).is_none());
        assert!(decode_reply(REQUEST).is_none());
        assert!(decode_reply(&[]).is_none());
        // Unknown service kind.
        let mut bad_kind = good.clone();
        bad_kind[REPLY_MAGIC.len()] = 9;
        assert!(decode_reply(&bad_kind).is_none());
        // Port 0.
        let mut zero_port = good.clone();
        zero_port[REPLY_MAGIC.len() + 1] = 0;
        zero_port[REPLY_MAGIC.len() + 2] = 0;
        assert!(decode_reply(&zero_port).is_none());
        // Every truncated prefix is ignored; trailing bytes are rejected.
        for len in 0..good.len() {
            assert!(
                decode_reply(&good[..len]).is_none(),
                "prefix of {len} bytes"
            );
        }
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(decode_reply(&trailing).is_none());
        // Stream replies carry no edge byte.
        let stream = reply_bytes(&advertised("PC", Service::Stream, 4252));
        assert!(decode_reply(&stream).is_some());
        let mut stream_trailing = stream.clone();
        stream_trailing.push(0);
        assert!(decode_reply(&stream_trailing).is_none());
        // Empty name, names too long for the buffer, control characters and invalid UTF-8.
        let mut empty_name = good.clone();
        empty_name[REPLY_MAGIC.len() + 3] = 0;
        empty_name.truncate(REPLY_MAGIC.len() + 4);
        assert!(decode_reply(&empty_name).is_none());
        let mut too_long = good.clone();
        too_long[REPLY_MAGIC.len() + 3] = 65;
        assert!(decode_reply(&too_long).is_none());
        let bad_utf8 = [REPLY_MAGIC, &[1, 0x10, 0x94, 2, 0xFF, 0xFE]].concat();
        assert!(decode_reply(&bad_utf8).is_none());
        let control = [REPLY_MAGIC, &[1, 0x10, 0x94, 2, b'a', b'\n']].concat();
        assert!(decode_reply(&control).is_none());
        // Unknown desk edge.
        let mut bad_edge = good.clone();
        *bad_edge.last_mut().unwrap() = 7;
        assert!(decode_reply(&bad_edge).is_none());
    }

    #[test]
    fn responder_answers_on_loopback_and_stops_when_dropped() {
        let port = free_udp_port();
        let responder = Responder::start_on(
            advertised("Test-PC", Service::Desk { edge: Edge::Left }, 5001),
            port,
        )
        .expect("start responder");
        let found = probe(
            &[(Ipv4Addr::LOCALHOST, port)],
            &[ServiceKind::Desk],
            Duration::from_millis(300),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Test-PC");
        assert_eq!(found[0].ip, Ipv4Addr::LOCALHOST);
        assert_eq!(found[0].service, Service::Desk { edge: Edge::Left });
        assert_eq!(found[0].tcp_port, 5001);
        assert_eq!(found[0].address(), "127.0.0.1:5001");
        assert_eq!(found[0].kind(), ServiceKind::Desk);

        // A search for the other service does not accept a desk reply.
        let wrong_kind = probe(
            &[(Ipv4Addr::LOCALHOST, port)],
            &[ServiceKind::Stream],
            Duration::from_millis(200),
        );
        assert!(wrong_kind.is_empty());

        // Non-request datagrams get no answer.
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("client");
        client
            .set_read_timeout(Some(Duration::from_millis(250)))
            .expect("timeout");
        for wrong in [
            &b""[..],
            b"hello",
            b"RUSTUNION-DISCOVER 2",
            b"RUSTUNION-HERE 1",
        ] {
            client
                .send_to(wrong, (Ipv4Addr::LOCALHOST, port))
                .expect("send");
        }
        // Then a real request is answered: no reply to the wrong datagrams was queued.
        let mut buf = [0u8; MAX_DATAGRAM];
        client
            .send_to(REQUEST, (Ipv4Addr::LOCALHOST, port))
            .expect("send request");
        let (len, from) = client.recv_from(&mut buf).expect("reply");
        assert_eq!(from.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        let mut decoded = decode_reply(&buf[..len]).expect("decode reply");
        decoded.ip = Ipv4Addr::UNSPECIFIED;
        assert_eq!(decoded.name, "Test-PC");

        // Dropping the responder closes its port, so nothing answers any more.
        drop(responder);
        assert!(
            probe(
                &[(Ipv4Addr::LOCALHOST, port)],
                &[ServiceKind::Desk],
                Duration::from_millis(250),
            )
            .is_empty()
        );
    }

    #[test]
    fn one_search_finds_several_services() {
        let desk_port = free_udp_port();
        let stream_port = free_udp_port();
        let _desk = Responder::start_on(
            advertised("Desk-PC", Service::Desk { edge: Edge::Bottom }, 4260),
            desk_port,
        )
        .expect("desk responder");
        let _stream =
            Responder::start_on(advertised("Stream-PC", Service::Stream, 4252), stream_port)
                .expect("stream responder");
        let found = probe(
            &[
                (Ipv4Addr::LOCALHOST, desk_port),
                (Ipv4Addr::LOCALHOST, stream_port),
            ],
            &[ServiceKind::Stream, ServiceKind::Desk],
            Duration::from_millis(350),
        );
        assert_eq!(found.len(), 2);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"Desk-PC"), "{names:?}");
        assert!(names.contains(&"Stream-PC"), "{names:?}");
        // A single kind returns only that kind.
        let only_desk = probe(
            &[
                (Ipv4Addr::LOCALHOST, desk_port),
                (Ipv4Addr::LOCALHOST, stream_port),
            ],
            &[ServiceKind::Desk],
            Duration::from_millis(300),
        );
        assert_eq!(only_desk.len(), 1);
        assert_eq!(only_desk[0].name, "Desk-PC");
    }

    #[test]
    fn search_without_responders_is_empty() {
        let port = free_udp_port();
        assert!(
            probe(
                &[(Ipv4Addr::LOCALHOST, port)],
                &[ServiceKind::Desk, ServiceKind::Stream],
                Duration::from_millis(200),
            )
            .is_empty()
        );
    }

    fn found(name: &str, ip: Ipv4Addr, kind: ServiceKind, tcp_port: u16) -> Found {
        Found {
            name: name.to_owned(),
            ip,
            service: match kind {
                ServiceKind::Stream => Service::Stream,
                ServiceKind::Desk => Service::Desk { edge: Edge::Right },
            },
            tcp_port,
        }
    }

    #[test]
    fn sort_puts_other_pcs_before_this_pc() {
        let local = Ipv4Addr::new(192, 168, 1, 5);
        let mut list = vec![
            found("zeta", local, ServiceKind::Stream, 4252),
            found(
                "beta",
                Ipv4Addr::new(192, 168, 1, 20),
                ServiceKind::Desk,
                4260,
            ),
            found(
                "alpha",
                Ipv4Addr::new(192, 168, 1, 9),
                ServiceKind::Stream,
                4252,
            ),
            found("loop", Ipv4Addr::LOCALHOST, ServiceKind::Desk, 4260),
            found(
                "Alpha",
                Ipv4Addr::new(192, 168, 1, 30),
                ServiceKind::Stream,
                4252,
            ),
        ];
        sort_found(&mut list, Some(local));
        let order: Vec<&str> = list.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(order, ["alpha", "Alpha", "beta", "loop", "zeta"]);
        // Without a known local address, loopback entries still sort last.
        sort_found(&mut list, None);
        assert_eq!(list.last().unwrap().name, "loop");
    }

    #[test]
    fn computer_names_are_cleaned() {
        assert_eq!(clean_name("  cronner-pc \r\n"), "cronner-pc");
        assert_eq!(clean_name("\u{7}\t"), "Windows PC");
        assert_eq!(clean_name(""), "Windows PC");
        let long = "æ".repeat(MAX_NAME_LEN);
        let cleaned = clean_name(&long);
        assert!(cleaned.len() <= MAX_NAME_LEN);
        assert!(cleaned.chars().all(|c| c == 'æ'));
        assert!(!cleaned.is_empty());
    }
}
