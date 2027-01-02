//! Encrypted and authenticated transport for the window stream.
//!
//! The TCP connection carries Noise protocol messages (`Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s`)
//! with a 32-bit big-endian length prefix per ciphertext. Both sides know the pairing code, so
//! the pre-shared key authenticates the handshake and every later frame is encrypted. There are
//! no long-term keys and no forward secrecy beyond the ephemeral handshake keys.
//!
//! With [`Encryption::Off`] the same Noise handshake still runs (so the pairing code is verified
//! and both PCs derive the same confirmation code), but session frames are then sent as
//! plaintext. The mode travels as the one-byte handshake payload; an empty payload from older
//! versions means [`Encryption::On`].

use crate::pairing::{confirmation_code_from_hash, pairing_psk};
use snow::{Builder, HandshakeState, TransportState};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Largest Noise message, including the 16-byte authentication tag.
pub const MAX_NOISE_MESSAGE: usize = 65_535;
/// How long the streaming read waits for bytes before returning "no message yet".
pub const STREAM_READ_TIMEOUT: Duration = Duration::from_millis(1);
/// How long a blocking write may take before the peer is considered gone.
pub const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for one direction of the handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const NOISE_PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const TAG_LEN: usize = 16;
/// Size of the reused receive scratch buffer.
const READ_SCRATCH_LEN: usize = 16 * 1024;
/// Largest plaintext message in either mode.
const MAX_PLAINTEXT_LEN: usize = MAX_NOISE_MESSAGE - TAG_LEN;
const MODE_ENCRYPTED: u8 = 1;
const MODE_PLAIN: u8 = 2;

/// Transport protection chosen for one connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Encryption {
    /// Every frame is encrypted and authenticated (the default).
    #[default]
    On,
    /// Session frames are sent as plaintext after the Noise handshake. The handshake still
    /// verifies the pairing code and gives both PCs the same confirmation code, but anyone on
    /// the network path can read and change the session data.
    Off,
}

impl From<bool> for Encryption {
    fn from(encrypted: bool) -> Self {
        if encrypted {
            Encryption::On
        } else {
            Encryption::Off
        }
    }
}

impl Encryption {
    fn byte(self) -> u8 {
        match self {
            Encryption::On => MODE_ENCRYPTED,
            Encryption::Off => MODE_PLAIN,
        }
    }
}

fn mode_from_payload(payload: &[u8]) -> Result<Encryption, SecureError> {
    match payload {
        // Older RustUnion versions send no payload and always encrypt.
        [] | [MODE_ENCRYPTED] => Ok(Encryption::On),
        [MODE_PLAIN] => Ok(Encryption::Off),
        _ => Err(SecureError::EncryptionMismatch(
            "the other PC sent an unknown encryption mode (newer or incompatible RustUnion). \
             Use the same RustUnion version and encryption setting on both PCs."
                .into(),
        )),
    }
}

fn mismatch(local: Encryption, remote: Encryption) -> SecureError {
    let detail = match (local, remote) {
        (Encryption::On, Encryption::Off) => {
            "this PC has encryption on and the other PC has it off"
        }
        (Encryption::Off, Encryption::On) => {
            "this PC has encryption off and the other PC has it on (older RustUnion versions always encrypt)"
        }
        _ => "the two PCs use different encryption settings",
    };
    SecureError::EncryptionMismatch(format!(
        "encryption settings do not match: {detail}. Use the same setting on both PCs."
    ))
}

/// Errors from the encrypted transport.
#[derive(Debug, Error)]
pub enum SecureError {
    /// The TCP connection failed or was closed unexpectedly.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// The Noise implementation reported an error.
    #[error("Noise error: {0}")]
    Noise(String),
    /// The Noise handshake failed (normally a wrong pairing code).
    #[error("handshake failed: {0}")]
    Handshake(String),
    /// One PC has encryption on and the other has it off.
    #[error("{0}")]
    EncryptionMismatch(String),
    /// One plaintext message does not fit a single Noise message.
    #[error("message is too large for one Noise message ({0} bytes)")]
    MessageTooLarge(usize),
    /// The peer closed the TCP connection.
    #[error("peer closed the connection")]
    PeerClosed,
    /// A frame header or payload was invalid.
    #[error("invalid frame: {0}")]
    InvalidData(String),
}

fn noise_error(error: snow::Error) -> SecureError {
    SecureError::Noise(error.to_string())
}

fn handshake_state(psk: &[u8; 32], initiator: bool) -> Result<HandshakeState, SecureError> {
    let params = NOISE_PATTERN
        .parse()
        .map_err(|e: snow::Error| SecureError::Noise(e.to_string()))?;
    let builder = Builder::new(params).psk(0, psk).map_err(noise_error)?;
    if initiator {
        builder.build_initiator().map_err(noise_error)
    } else {
        builder.build_responder().map_err(noise_error)
    }
}

fn configure_handshake(stream: &TcpStream) -> Result<(), SecureError> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    Ok(())
}

fn remaining(deadline: Instant) -> Result<Duration, SecureError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| SecureError::Handshake("handshake timed out".into()))
}

fn write_all_deadline(
    stream: &mut TcpStream,
    data: &[u8],
    deadline: Instant,
) -> Result<(), SecureError> {
    let mut written = 0;
    while written < data.len() {
        let left = remaining(deadline)?;
        stream.set_write_timeout(Some(left))?;
        match stream.write(&data[written..]) {
            Ok(0) => return Err(SecureError::PeerClosed),
            Ok(n) => written += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                return Err(SecureError::Handshake("handshake timed out".into()));
            }
            Err(e) => return Err(SecureError::Io(e)),
        }
    }
    Ok(())
}

fn read_exact_deadline(
    stream: &mut TcpStream,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<(), SecureError> {
    let mut filled = 0;
    while filled < buf.len() {
        let left = remaining(deadline)?;
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(SecureError::PeerClosed),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                return Err(SecureError::Handshake("handshake timed out".into()));
            }
            Err(e) => return Err(SecureError::Io(e)),
        }
    }
    Ok(())
}

fn write_raw(stream: &mut TcpStream, payload: &[u8], deadline: Instant) -> Result<(), SecureError> {
    let len = u32::try_from(payload.len())
        .map_err(|_| SecureError::InvalidData("handshake message is too long".into()))?;
    write_all_deadline(stream, &len.to_be_bytes(), deadline)?;
    write_all_deadline(stream, payload, deadline)?;
    stream.flush()?;
    Ok(())
}

fn read_raw(stream: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>, SecureError> {
    let mut header = [0u8; 4];
    read_exact_deadline(stream, &mut header, deadline)?;
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > MAX_NOISE_MESSAGE {
        return Err(SecureError::InvalidData(format!(
            "handshake frame length {len} is out of range"
        )));
    }
    let mut payload = vec![0u8; len];
    read_exact_deadline(stream, &mut payload, deadline)?;
    Ok(payload)
}

fn handshake_io(context: &str, error: SecureError) -> SecureError {
    match error {
        SecureError::PeerClosed => SecureError::Handshake(format!(
            "{context}: connection closed (wrong pairing code?)"
        )),
        SecureError::Handshake(reason) => SecureError::Handshake(format!("{context}: {reason}")),
        other => SecureError::Handshake(format!("{context}: {other}")),
    }
}

fn finish_stream(
    stream: TcpStream,
    transport: Option<TransportState>,
    pairing: bool,
    confirmation_code: String,
) -> Result<SecureConnection, SecureError> {
    stream.set_read_timeout(Some(STREAM_READ_TIMEOUT))?;
    stream.set_write_timeout(Some(STREAM_WRITE_TIMEOUT))?;
    Ok(SecureConnection {
        stream,
        transport,
        read_buf: Vec::new(),
        read_scratch: vec![0u8; READ_SCRATCH_LEN].into_boxed_slice(),
        send_buf: Vec::new(),
        pairing,
        confirmation_code,
    })
}

/// Takes the handshake hash and code before the handshake becomes a transport state.
/// The transport state is dropped when the session frames are sent as plaintext.
fn finish_handshake(
    stream: TcpStream,
    handshake: HandshakeState,
    pairing: bool,
    encryption: Encryption,
) -> Result<SecureConnection, SecureError> {
    if !handshake.is_handshake_finished() {
        return Err(SecureError::Handshake(
            "handshake did not finish after two messages".into(),
        ));
    }
    let confirmation_code = confirmation_code_from_hash(handshake.get_handshake_hash());
    let transport = if encryption == Encryption::On {
        Some(handshake.into_transport_mode().map_err(noise_error)?)
    } else {
        None
    };
    finish_stream(stream, transport, pairing, confirmation_code)
}

/// One side of an authenticated stream connection; frames are encrypted unless the
/// connection was opened with [`Encryption::Off`].
pub struct SecureConnection {
    stream: TcpStream,
    /// `None` means plaintext frames (encryption off).
    transport: Option<TransportState>,
    read_buf: Vec<u8>,
    /// Reused receive buffer, so `poll_recv` does not zero a fresh 16 KB block on every call.
    read_scratch: Box<[u8]>,
    /// Reused contiguous `[length][ciphertext or plaintext]` frame for one TCP write.
    send_buf: Vec<u8>,
    pairing: bool,
    confirmation_code: String,
}

impl std::fmt::Debug for SecureConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureConnection")
            .field("peer", &self.stream.peer_addr().ok())
            .finish_non_exhaustive()
    }
}

impl SecureConnection {
    /// Dials a host with the known pairing-code key, runs the initiator half of the Noise
    /// handshake and switches to streaming I/O timeouts. Frames are encrypted.
    pub fn connect(stream: TcpStream, psk: &[u8; 32]) -> Result<Self, SecureError> {
        Self::connect_with(stream, psk, Encryption::On)
    }

    /// Like [`connect`](Self::connect), with an explicit encryption mode. Both PCs must use
    /// the same mode; otherwise the handshake fails with [`SecureError::EncryptionMismatch`].
    pub fn connect_with(
        stream: TcpStream,
        psk: &[u8; 32],
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        Self::connect_inner(stream, psk, false, encryption)
    }

    /// Dials a host for first contact without a pairing code. The host must approve the
    /// connection, and both PCs show the same confirmation code for the user to compare.
    /// Frames are encrypted.
    pub fn connect_pairing(stream: TcpStream) -> Result<Self, SecureError> {
        Self::connect_inner(stream, &pairing_psk(), true, Encryption::On)
    }

    /// Like [`connect_pairing`](Self::connect_pairing), with an explicit encryption mode.
    pub fn connect_pairing_with(
        stream: TcpStream,
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        Self::connect_inner(stream, &pairing_psk(), true, encryption)
    }

    fn connect_inner(
        mut stream: TcpStream,
        psk: &[u8; 32],
        pairing: bool,
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        configure_handshake(&stream)?;
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let mut handshake = handshake_state(psk, true)?;
        let mut out = vec![0u8; MAX_NOISE_MESSAGE];
        let mode = [encryption.byte()];
        let written = handshake
            .write_message(&mode, &mut out)
            .map_err(noise_error)?;
        write_raw(&mut stream, &out[..written], deadline)
            .map_err(|e| handshake_io("send handshake", e))?;
        let reply =
            read_raw(&mut stream, deadline).map_err(|e| handshake_io("read handshake reply", e))?;
        let mut payload = vec![0u8; MAX_PLAINTEXT_LEN];
        let read = handshake.read_message(&reply, &mut payload).map_err(|e| {
            SecureError::Handshake(format!(
                "could not verify the host (wrong pairing code?): {e}"
            ))
        })?;
        let remote = mode_from_payload(&payload[..read])?;
        if remote != encryption {
            return Err(mismatch(encryption, remote));
        }
        finish_handshake(stream, handshake, pairing, encryption)
    }

    /// Accepts the responder half of the Noise handshake when the client knows the host's
    /// pairing code. Frames are encrypted.
    pub fn accept(stream: TcpStream, psk: &[u8; 32]) -> Result<Self, SecureError> {
        Self::accept_with(stream, psk, Encryption::On)
    }

    /// Like [`accept`](Self::accept), with an explicit encryption mode.
    pub fn accept_with(
        stream: TcpStream,
        psk: &[u8; 32],
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        Self::accept_inner(stream, psk, false, encryption)
    }

    /// Accepts a first-contact client that used [`pairing_psk`], or a client that already knows
    /// the host's pairing code (`host_psk`). The first handshake message is read once and tried
    /// with both keys. The caller must still ask its user to approve a `pairing()` connection.
    /// Frames are encrypted.
    pub fn accept_pairing(stream: TcpStream, host_psk: &[u8; 32]) -> Result<Self, SecureError> {
        Self::accept_pairing_with(stream, host_psk, Encryption::On)
    }

    /// Like [`accept_pairing`](Self::accept_pairing), with an explicit encryption mode.
    pub fn accept_pairing_with(
        stream: TcpStream,
        host_psk: &[u8; 32],
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        let (stream, message, deadline) = Self::begin_accept(stream)?;
        let mut payload = vec![0u8; MAX_PLAINTEXT_LEN];
        let mut pairing = false;
        let mut handshake = handshake_state(host_psk, false)?;
        let read = match handshake.read_message(&message, &mut payload) {
            Ok(read) => read,
            Err(_) => {
                handshake = handshake_state(&pairing_psk(), false)?;
                let read = handshake
                    .read_message(&message, &mut payload)
                    .map_err(|e| {
                        SecureError::Handshake(format!(
                            "wrong pairing code or incompatible peer: {e}"
                        ))
                    })?;
                pairing = true;
                read
            }
        };
        Self::finish_accept(
            stream,
            handshake,
            deadline,
            pairing,
            encryption,
            &payload[..read],
        )
    }

    fn accept_inner(
        stream: TcpStream,
        psk: &[u8; 32],
        pairing: bool,
        encryption: Encryption,
    ) -> Result<Self, SecureError> {
        let (stream, message, deadline) = Self::begin_accept(stream)?;
        let mut handshake = handshake_state(psk, false)?;
        let mut payload = vec![0u8; MAX_PLAINTEXT_LEN];
        let read = handshake
            .read_message(&message, &mut payload)
            .map_err(|e| {
                SecureError::Handshake(format!("wrong pairing code or incompatible peer: {e}"))
            })?;
        Self::finish_accept(
            stream,
            handshake,
            deadline,
            pairing,
            encryption,
            &payload[..read],
        )
    }

    fn begin_accept(stream: TcpStream) -> Result<(TcpStream, Vec<u8>, Instant), SecureError> {
        configure_handshake(&stream)?;
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let mut stream = stream;
        let message =
            read_raw(&mut stream, deadline).map_err(|e| handshake_io("read handshake", e))?;
        Ok((stream, message, deadline))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_accept(
        mut stream: TcpStream,
        mut handshake: HandshakeState,
        deadline: Instant,
        pairing: bool,
        encryption: Encryption,
        remote_payload: &[u8],
    ) -> Result<Self, SecureError> {
        let mut out = vec![0u8; MAX_NOISE_MESSAGE];
        let mode = [encryption.byte()];
        let written = handshake
            .write_message(&mode, &mut out)
            .map_err(noise_error)?;
        // The reply is sent before a mode mismatch is reported, so the client can show the
        // same clear error instead of "connection closed".
        write_raw(&mut stream, &out[..written], deadline)
            .map_err(|e| handshake_io("send handshake reply", e))?;
        let remote = mode_from_payload(remote_payload)?;
        if remote != encryption {
            return Err(mismatch(encryption, remote));
        }
        finish_handshake(stream, handshake, pairing, encryption)
    }

    /// True when frames are encrypted; false when the connection was opened with
    /// [`Encryption::Off`].
    pub fn encrypted(&self) -> bool {
        self.transport.is_some()
    }

    /// Prints the log line for an established connection, the same in every mode and side.
    pub fn log_established(&self, peer: impl std::fmt::Display) {
        if self.encrypted() {
            println!("Encrypted channel established with {peer}");
        } else {
            println!("Unencrypted channel established with {peer} (encryption is off)");
        }
    }

    /// True when the client connected for first contact with [`pairing_psk`] instead of a known
    /// pairing code. The host must not accept such a connection without its user's approval.
    pub fn pairing(&self) -> bool {
        self.pairing
    }

    /// Six-digit code derived from the handshake hash. Both PCs show the same code while the
    /// user on the host approves the connection; the client verifies the host's approval
    /// message against it.
    pub fn confirmation_code(&self) -> &str {
        &self.confirmation_code
    }

    /// Sends one message. Frames are encrypted and authenticated unless the connection was
    /// opened with [`Encryption::Off`], in which case the plaintext bytes go on the wire.
    /// Blocks for at most the write timeout.
    pub fn send(&mut self, plaintext: &[u8]) -> Result<(), SecureError> {
        if plaintext.len() > MAX_PLAINTEXT_LEN {
            return Err(SecureError::MessageTooLarge(plaintext.len()));
        }
        self.send_buf.clear();
        self.send_buf.extend_from_slice(&[0u8; 4]);
        if let Some(transport) = &mut self.transport {
            let max_len = plaintext.len() + TAG_LEN;
            self.send_buf.resize(4 + max_len, 0);
            let written = transport
                .write_message(plaintext, &mut self.send_buf[4..])
                .map_err(noise_error)?;
            self.send_buf.truncate(4 + written);
            let len = u32::try_from(written).map_err(|_| SecureError::MessageTooLarge(written))?;
            self.send_buf[..4].copy_from_slice(&len.to_be_bytes());
        } else {
            let len = u32::try_from(plaintext.len())
                .map_err(|_| SecureError::MessageTooLarge(plaintext.len()))?;
            self.send_buf[..4].copy_from_slice(&len.to_be_bytes());
            self.send_buf.extend_from_slice(plaintext);
        }
        // One write for length and payload avoids a small header packet per message with
        // TCP_NODELAY.
        self.stream.write_all(&self.send_buf)?;
        Ok(())
    }

    /// Reads and decrypts the next available message (or reads it as plaintext when
    /// encryption is off).
    ///
    /// Returns `Ok(None)` when no complete message has arrived within
    /// [`STREAM_READ_TIMEOUT`]. A partially received TCP frame is kept for the next call.
    pub fn poll_recv(&mut self) -> Result<Option<Vec<u8>>, SecureError> {
        loop {
            if self.read_buf.len() >= 4 {
                let len = u32::from_be_bytes([
                    self.read_buf[0],
                    self.read_buf[1],
                    self.read_buf[2],
                    self.read_buf[3],
                ]) as usize;
                let encrypted = self.transport.is_some();
                let valid = if encrypted {
                    (TAG_LEN..=MAX_NOISE_MESSAGE).contains(&len)
                } else {
                    len <= MAX_PLAINTEXT_LEN
                };
                if !valid {
                    let kind = if encrypted {
                        "encrypted"
                    } else {
                        "unencrypted"
                    };
                    return Err(SecureError::InvalidData(format!(
                        "{kind} frame length {len} is out of range"
                    )));
                }
                let frame_end = 4 + len;
                if self.read_buf.len() >= frame_end {
                    if let Some(transport) = &mut self.transport {
                        let mut plaintext = vec![0u8; len - TAG_LEN];
                        // Decrypt straight from the receive buffer; no ciphertext copy.
                        let written = transport
                            .read_message(&self.read_buf[4..frame_end], &mut plaintext)
                            .map_err(|e| SecureError::Noise(format!("decrypt: {e}")))?;
                        self.read_buf.drain(..frame_end);
                        plaintext.truncate(written);
                        return Ok(Some(plaintext));
                    }
                    let frame: Vec<u8> = self.read_buf[4..frame_end].to_vec();
                    self.read_buf.drain(..frame_end);
                    return Ok(Some(frame));
                }
            }
            match self.stream.read(&mut self.read_scratch) {
                Ok(0) => return Err(SecureError::PeerClosed),
                Ok(n) => {
                    // Append and loop back: the next iteration parses a complete frame
                    // before anything else, even when this read coalesced several frames.
                    self.read_buf.extend_from_slice(&self.read_scratch[..n]);
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    return Ok(None);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(SecureError::PeerClosed);
                }
                Err(e) => return Err(SecureError::Io(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::psk_from_code;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    const CODE_A: &str = "ABCD-EFGH-IJKL-MNOP-QRST-UVWX";
    const CODE_B: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";

    fn recv_until(conn: &mut SecureConnection, count: usize, timeout: Duration) -> Vec<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        while out.len() < count && Instant::now() < deadline {
            if let Some(message) = conn.poll_recv().expect("recv succeeds") {
                out.push(message);
            }
        }
        out
    }

    #[test]
    fn handshake_and_encrypted_roundtrip() {
        let server_psk = psk_from_code(CODE_A).unwrap();
        let client_psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let (ready_tx, ready_rx) = mpsc::channel();
        let server = thread::spawn(move || -> Result<Vec<Vec<u8>>, SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn = SecureConnection::accept(stream, &server_psk)?;
            ready_tx.send(()).unwrap();
            let got = recv_until(&mut conn, 2, Duration::from_secs(5));
            conn.send(b"pong").unwrap();
            Ok(got)
        });

        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect(stream, &client_psk).unwrap();
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        client.send(b"ping").unwrap();
        let big = vec![7u8; 60_000];
        client.send(&big).unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"pong".to_vec()]);

        let got = server.join().unwrap().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], b"ping");
        assert_eq!(got[1], big);
    }

    #[test]
    fn coalesced_large_messages_are_all_received() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> Result<Vec<Vec<u8>>, SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn = SecureConnection::accept(stream, &psk)?;
            // Let the client fill the socket buffers before reading, so one read() returns
            // parts of several frames.
            thread::sleep(Duration::from_millis(100));
            Ok(recv_until(&mut conn, 5, Duration::from_secs(10)))
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect(stream, &psk).unwrap();
        let big = vec![9u8; 60_000];
        for _ in 0..4 {
            client.send(&big).unwrap();
        }
        client.send(b"tail").unwrap();
        let got = server.join().unwrap().unwrap();
        assert_eq!(got.len(), 5);
        for message in &got[..4] {
            assert_eq!(message, &big);
        }
        assert_eq!(got[4], b"tail");
    }

    #[test]
    fn poll_recv_returns_none_while_idle() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> Result<(), SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn = SecureConnection::accept(stream, &psk)?;
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(100) {
                assert!(conn.poll_recv()?.is_none());
            }
            conn.send(b"late").unwrap();
            Ok(())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect(stream, &psk).unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"late".to_vec()]);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn wrong_pairing_code_fails_handshake() {
        let server_psk = psk_from_code(CODE_A).unwrap();
        let client_psk = psk_from_code(CODE_B).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> bool {
            let (stream, _) = listener.accept().unwrap();
            SecureConnection::accept(stream, &server_psk).is_err()
        });
        let stream = TcpStream::connect(addr).unwrap();
        let client = SecureConnection::connect(stream, &client_psk);
        assert!(matches!(client, Err(SecureError::Handshake(_))));
        assert!(server.join().unwrap());
    }

    #[test]
    fn first_contact_pairing_uses_pairing_psk_and_same_confirmation_code() {
        let host_psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (code_tx, code_rx) = mpsc::channel();
        let server = thread::spawn(move || -> Result<(), SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn = SecureConnection::accept_pairing(stream, &host_psk)?;
            assert!(conn.pairing());
            code_tx.send(conn.confirmation_code().to_string()).unwrap();
            let got = recv_until(&mut conn, 1, Duration::from_secs(5));
            assert_eq!(got, vec![b"hi".to_vec()]);
            conn.send(b"ok")?;
            Ok(())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_pairing(stream).unwrap();
        assert!(client.pairing());
        let host_code = code_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(client.confirmation_code(), host_code);
        client.send(b"hi").unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"ok".to_vec()]);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn accept_pairing_still_accepts_a_known_pairing_code() {
        let host_psk = psk_from_code(CODE_A).unwrap();
        let client_psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (code_tx, code_rx) = mpsc::channel();
        let server = thread::spawn(move || -> Result<(), SecureError> {
            let (stream, _) = listener.accept()?;
            let conn = SecureConnection::accept_pairing(stream, &host_psk)?;
            assert!(!conn.pairing());
            code_tx.send(conn.confirmation_code().to_string()).unwrap();
            Ok(())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let client = SecureConnection::connect(stream, &client_psk).unwrap();
        assert!(!client.pairing());
        let host_code = code_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(client.confirmation_code(), host_code);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn accept_pairing_rejects_an_unknown_code() {
        let host_psk = psk_from_code(CODE_A).unwrap();
        let client_psk = psk_from_code(CODE_B).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> bool {
            let (stream, _) = listener.accept().unwrap();
            SecureConnection::accept_pairing(stream, &host_psk).is_err()
        });
        let stream = TcpStream::connect(addr).unwrap();
        let client = SecureConnection::connect(stream, &client_psk);
        assert!(matches!(client, Err(SecureError::Handshake(_))));
        assert!(server.join().unwrap());
    }

    #[test]
    fn rejects_oversized_plaintext() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut conn = SecureConnection::accept(stream, &psk).unwrap();
            let _ = conn.poll_recv();
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect(stream, &psk).unwrap();
        let too_big = vec![0u8; MAX_PLAINTEXT_LEN + 1];
        assert!(matches!(
            client.send(&too_big),
            Err(SecureError::MessageTooLarge(_))
        ));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn encryption_off_sends_plaintext_and_keeps_confirmation_code() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (code_tx, code_rx) = mpsc::channel();
        let server = thread::spawn(move || -> Result<Vec<Vec<u8>>, SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn = SecureConnection::accept_with(stream, &psk, Encryption::Off)?;
            assert!(!conn.encrypted());
            code_tx.send(conn.confirmation_code().to_string()).unwrap();
            let got = recv_until(&mut conn, 2, Duration::from_secs(5));
            conn.send(b"pong")?;
            Ok(got)
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_with(stream, &psk, Encryption::Off).unwrap();
        assert!(!client.encrypted());
        let host_code = code_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(client.confirmation_code(), host_code);
        client.send(b"ping").unwrap();
        let big = vec![7u8; MAX_PLAINTEXT_LEN];
        client.send(&big).unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"pong".to_vec()]);
        let got = server.join().unwrap().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], b"ping");
        assert_eq!(got[1], big);
    }

    #[test]
    fn encryption_off_plaintext_frame_carries_raw_bytes() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> Result<Vec<u8>, SecureError> {
            let (mut stream, _) = listener.accept()?;
            configure_handshake(&stream)?;
            let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
            let message = read_raw(&mut stream, deadline)?;
            let mut handshake = handshake_state(&psk, false)?;
            let mut payload = vec![0u8; MAX_PLAINTEXT_LEN];
            let read = handshake
                .read_message(&message, &mut payload)
                .map_err(noise_error)?;
            assert_eq!(&payload[..read], &[MODE_PLAIN]);
            let mut out = vec![0u8; MAX_NOISE_MESSAGE];
            let written = handshake
                .write_message(&[MODE_PLAIN], &mut out)
                .map_err(noise_error)?;
            write_raw(&mut stream, &out[..written], deadline)?;
            // Read the raw TCP frame without decrypting: length prefix plus plaintext.
            let mut header = [0u8; 4];
            read_exact_deadline(
                &mut stream,
                &mut header,
                Instant::now() + Duration::from_secs(5),
            )?;
            let len = u32::from_be_bytes(header) as usize;
            let mut body = vec![0u8; len];
            read_exact_deadline(
                &mut stream,
                &mut body,
                Instant::now() + Duration::from_secs(5),
            )?;
            Ok(body)
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_with(stream, &psk, Encryption::Off).unwrap();
        client.send(b"visible text").unwrap();
        let raw = server.join().unwrap().unwrap();
        assert_eq!(raw, b"visible text");
    }

    #[test]
    fn first_contact_pairing_works_with_encryption_off() {
        let host_psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (code_tx, code_rx) = mpsc::channel();
        let server = thread::spawn(move || -> Result<(), SecureError> {
            let (stream, _) = listener.accept()?;
            let mut conn =
                SecureConnection::accept_pairing_with(stream, &host_psk, Encryption::Off)?;
            assert!(conn.pairing());
            assert!(!conn.encrypted());
            code_tx.send(conn.confirmation_code().to_string()).unwrap();
            let got = recv_until(&mut conn, 1, Duration::from_secs(5));
            assert_eq!(got, vec![b"hi".to_vec()]);
            conn.send(b"ok")?;
            Ok(())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_pairing_with(stream, Encryption::Off).unwrap();
        assert!(client.pairing());
        let host_code = code_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(client.confirmation_code(), host_code);
        client.send(b"hi").unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"ok".to_vec()]);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn encryption_mismatch_fails_on_both_sides_with_clear_error() {
        for (server_mode, client_mode) in [
            (Encryption::On, Encryption::Off),
            (Encryption::Off, Encryption::On),
        ] {
            let psk = psk_from_code(CODE_A).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                SecureConnection::accept_with(stream, &psk, server_mode).map(|_| ())
            });
            let stream = TcpStream::connect(addr).unwrap();
            let client = SecureConnection::connect_with(stream, &psk, client_mode);
            let client_error = client.expect_err("mismatch must fail on the client");
            let server_error = server
                .join()
                .unwrap()
                .expect_err("mismatch must fail on the server");
            for error in [client_error, server_error] {
                assert!(
                    matches!(error, SecureError::EncryptionMismatch(_)),
                    "{error}"
                );
                assert!(
                    error
                        .to_string()
                        .contains("encryption settings do not match"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn mismatch_with_pairing_also_fails_on_both_sides() {
        let host_psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            SecureConnection::accept_pairing_with(stream, &host_psk, Encryption::On).map(|_| ())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let client = SecureConnection::connect_pairing_with(stream, Encryption::Off);
        assert!(matches!(client, Err(SecureError::EncryptionMismatch(_))));
        assert!(matches!(
            server.join().unwrap(),
            Err(SecureError::EncryptionMismatch(_))
        ));
    }

    #[test]
    fn old_peer_with_empty_handshake_payload_counts_as_encrypted() {
        // Simulates an older RustUnion: it sends an empty handshake payload and always
        // encrypts. A current encrypted peer must still connect to it.
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || -> Result<Vec<Vec<u8>>, SecureError> {
            let (mut stream, _) = listener.accept()?;
            configure_handshake(&stream)?;
            let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
            let message = read_raw(&mut stream, deadline)?;
            let mut handshake = handshake_state(&psk, false)?;
            let mut payload = vec![0u8; MAX_PLAINTEXT_LEN];
            handshake
                .read_message(&message, &mut payload)
                .map_err(|e| SecureError::Handshake(format!("wrong pairing code: {e}")))?;
            let mut out = vec![0u8; MAX_NOISE_MESSAGE];
            let written = handshake
                .write_message(&[], &mut out)
                .map_err(noise_error)?;
            write_raw(&mut stream, &out[..written], deadline)?;
            let confirmation = confirmation_code_from_hash(handshake.get_handshake_hash());
            let transport = handshake.into_transport_mode().map_err(noise_error)?;
            let mut conn = finish_stream(stream, Some(transport), false, confirmation)?;
            let got = recv_until(&mut conn, 1, Duration::from_secs(5));
            conn.send(b"pong")?;
            Ok(got)
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_with(stream, &psk, Encryption::On).unwrap();
        assert!(client.encrypted());
        client.send(b"ping").unwrap();
        let reply = recv_until(&mut client, 1, Duration::from_secs(5));
        assert_eq!(reply, vec![b"pong".to_vec()]);
        let got = server.join().unwrap().unwrap();
        assert_eq!(got, vec![b"ping".to_vec()]);
    }

    #[test]
    fn oversized_plaintext_is_rejected_with_encryption_off() {
        let psk = psk_from_code(CODE_A).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut conn = SecureConnection::accept_with(stream, &psk, Encryption::Off).unwrap();
            let _ = conn.poll_recv();
        });
        let stream = TcpStream::connect(addr).unwrap();
        let mut client = SecureConnection::connect_with(stream, &psk, Encryption::Off).unwrap();
        let too_big = vec![0u8; MAX_PLAINTEXT_LEN + 1];
        assert!(matches!(
            client.send(&too_big),
            Err(SecureError::MessageTooLarge(_))
        ));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn handshake_mode_payload_accepts_old_encrypted_plain_and_rejects_unknown() {
        assert_eq!(mode_from_payload(&[]).unwrap(), Encryption::On);
        assert_eq!(
            mode_from_payload(&[MODE_ENCRYPTED]).unwrap(),
            Encryption::On
        );
        assert_eq!(mode_from_payload(&[MODE_PLAIN]).unwrap(), Encryption::Off);
        for bad in [&[0u8][..], &[3u8][..], &[MODE_ENCRYPTED, MODE_PLAIN][..]] {
            assert!(matches!(
                mode_from_payload(bad),
                Err(SecureError::EncryptionMismatch(_))
            ));
        }
    }
}
