//! Desk mode: share one mouse and keyboard between two PCs (software KVM) and hand windows
//! from one PC to the other over the LAN.
//!
//! This module holds the platform-independent parts:
//!
//! - the small message format sent over the encrypted desk link (TCP with the existing pairing
//!   code and Noise handshake from [`crate::secure`]);
//! - the screen-edge geometry used to decide when the pointer crosses from one PC to the other,
//!   where to park it on the PC that owns the mouse, where it re-enters on the other PC and where
//!   a window is placed when it is handed over.
//!
//! The Windows low-level hooks, `SendInput` emulation and the session loops live in `desk_win`.
//!
//! The edge-crossing geometry and the hook flow follow DeskUnion (GPL-3.0-or-later), which is a
//! hard fork of lan-mouse: the pointer is parked in the middle of a display while the other PC
//! receives logical-pixel motion at an absolute position, and the cursor is warped slightly
//! inside the entry edge.

use std::time::Duration;

use crate::pairing::{MAX_DISPLAY_LEN, display_code, normalize_code};
use thiserror::Error;

/// Default TCP port for desk mode. The streaming host uses 4252, so both can run side by side.
pub const DESK_DEFAULT_PORT: u16 = 4260;

/// Version of the desk message format. Version 2 adds `Clipboard`; version 3 changes `Move`
/// to logical (96-DPI) pixels and absolute pointer positioning on the client; version 4 adds
/// `ApproveCode` and `ApprovalDenied` (the user on the sharing PC approves each connection);
/// version 5 adds `Paired`, sent after the sharing PC approves a connection that had no
/// pairing code; version 6 adds `Version` with the app version; version 7 adds `AudioFormat`
/// and `AudioChunk` (the sharing PC's system audio while the other PC controls it).
pub const DESK_PROTOCOL_VERSION: u16 = 7;

/// Maximum computer name length in bytes.
pub const MAX_NAME_LEN: usize = 64;

/// Maximum app version length in bytes.
pub const MAX_VERSION_LEN: usize = 32;

/// Maximum window title length in bytes.
pub const MAX_TITLE_LEN: usize = 256;

/// Maximum approval code length in bytes.
const MAX_APPROVAL_CODE_LEN: usize = 16;

/// Maximum size of one encoded desk message in bytes (all messages except `Clipboard`).
pub const MAX_DESK_MESSAGE: usize = 1024;

/// Maximum clipboard text size in UTF-8 bytes. Larger copies stay on the PC where they were
/// copied. 65 000 bytes (about 64 KiB) leaves room for the message header and the 16-byte
/// Noise tag inside one encrypted message (65 535 bytes).
pub const MAX_CLIPBOARD_LEN: usize = 65_000;

/// Maximum size of one encoded `Clipboard` message in bytes (tag, 4-byte length, text).
pub const MAX_CLIPBOARD_MESSAGE: usize = 1 + 4 + MAX_CLIPBOARD_LEN;

/// Largest audio payload in one `AudioChunk` message, in bytes (same limit as the stream
/// protocol's audio chunks).
pub const MAX_AUDIO_CHUNK: usize = 32_000;

/// Maximum size of one encoded `AudioChunk` message in bytes (tag, 4-byte length, data).
pub const MAX_AUDIO_MESSAGE: usize = 1 + 4 + MAX_AUDIO_CHUNK;

// One maximum-size clipboard or audio message plus the AEAD tag must fit in one Noise
// message, or `SecureConnection::send` would reject it and end the session.
const _: () = assert!(MAX_CLIPBOARD_MESSAGE + 16 <= crate::secure::MAX_NOISE_MESSAGE);
const _: () = assert!(MAX_AUDIO_MESSAGE + 16 <= crate::secure::MAX_NOISE_MESSAGE);

/// How far inside the entry edge the cursor is warped on the PC that receives control.
pub const WARP_INSET: i32 = 8;

/// How far inside the barrier edge the pointer must move after entering before touching the
/// edge again returns control to the sharing PC. This stops pointer motion that keeps going
/// toward the edge (for example upward after entering at the top) from bouncing straight back.
pub const CLIENT_ENTRY_CLEARANCE: i32 = WARP_INSET * 2;

/// How far inside the edge the cursor is placed when control returns to the PC with the mouse.
pub const RETURN_INSET: i32 = 2;

/// Time after control returns to the PC with the physical mouse in which a new barrier crossing
/// is ignored. This is the same handover grace as DeskUnion's `HANDOVER_GRACE`: the cursor is
/// placed just inside the edge on return, so pointer motion that still goes toward the edge
/// would otherwise cross straight back and bounce control between the two PCs.
pub const HANDOVER_GRACE: Duration = Duration::from_millis(300);

/// Whether `since_release` (the time since control last returned to this PC, or `None` when
/// control has not returned) is inside the handover grace.
pub fn in_handover_grace(since_release: Option<Duration>) -> bool {
    since_release.is_some_and(|elapsed| elapsed < HANDOVER_GRACE)
}

/// Margin in pixels between a handed-off window and the screen edge.
pub const WINDOW_MARGIN: i32 = 16;

/// Errors from decoding or validating desk messages and geometry input.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DeskError {
    /// The message bytes are not a valid desk message.
    #[error("malformed desk message: {0}")]
    Format(String),
    /// The peer speaks a different desk protocol version.
    #[error("unsupported desk protocol version {0}")]
    Version(u16),
}

impl DeskError {
    fn format(message: impl Into<String>) -> Self {
        DeskError::Format(message.into())
    }
}

/// Progress events reported by desk mode sessions (used by the CLI messages and the app UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeskEvent {
    /// The sharing PC is listening with this edge, address and pairing code.
    Listening {
        /// Local listen address as `ADDR:PORT`.
        address: String,
        /// Screen edge where the other PC sits.
        edge: Edge,
        /// Pairing code in display form.
        code: String,
    },
    /// The two PCs completed the pairing handshake.
    Connected {
        /// Computer name of the other PC.
        name: String,
        /// Address of the other PC as seen on the link.
        peer: String,
    },
    /// The sharing PC waits for its user to approve this connection and shows this code on both
    /// PCs.
    ApprovalCode {
        /// Short code in display form, for example `482 913`.
        code: String,
    },
    /// The client paired without a code and the sharing PC approved it; the pairing code is
    /// saved for the next connection.
    Paired {
        /// Pairing code in display form, for example `ABCD-EFGH-IJKL-MNOP`.
        code: String,
    },
    /// The user on the sharing PC declined this connection.
    ConnectionDenied,
    /// The pointer moved onto the other PC; it now receives mouse and keyboard input.
    ControlEntered,
    /// Control came back to the PC with the physical mouse and keyboard.
    ControlReturned,
    /// A dragged window was handed over to the other PC.
    WindowSent {
        /// Window title.
        title: String,
    },
    /// The other PC opened a handed-off window in a viewer window.
    WindowReceived {
        /// Window title.
        title: String,
    },
    /// A handed-off window came back (or its viewer closed).
    WindowReturned {
        /// Window title.
        title: String,
    },
    /// The desk link ended; the sharing PC waits for a new connection and the client may retry.
    Disconnected,
    /// A recoverable or fatal problem with a short user-facing description.
    Error(String),
    /// The session loop ended.
    Stopped,
}

/// A screen edge of the PC that owns the mouse and keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Edge {
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
}

impl Edge {
    /// Every edge, in crossing priority order.
    pub const ALL: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

    /// The edge on the opposite side.
    pub fn opposite(self) -> Edge {
        match self {
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        }
    }

    /// Lower-case name for logs, CLI values and the app UI.
    pub fn name(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }

    /// Parse the lower-case name used by [`Edge::name`].
    pub fn from_name(name: &str) -> Option<Edge> {
        match name {
            "left" => Some(Edge::Left),
            "right" => Some(Edge::Right),
            "top" => Some(Edge::Top),
            "bottom" => Some(Edge::Bottom),
            _ => None,
        }
    }

    pub(crate) fn to_byte(self) -> u8 {
        match self {
            Edge::Left => 0,
            Edge::Right => 1,
            Edge::Top => 2,
            Edge::Bottom => 3,
        }
    }

    pub(crate) fn from_byte(value: u8) -> Result<Edge, DeskError> {
        match value {
            0 => Ok(Edge::Left),
            1 => Ok(Edge::Right),
            2 => Ok(Edge::Top),
            3 => Ok(Edge::Bottom),
            other => Err(DeskError::format(format!("unknown edge {other}"))),
        }
    }
}

/// The edge of the other PC where the pointer enters when it leaves the sharing PC through
/// `server_edge`. Leaving through the top or bottom edge enters at the same edge of the other
/// PC; the left and right edges enter at the opposite edge. The same edge is the client's
/// barrier for returning.
pub fn entry_edge_for(server_edge: Edge) -> Edge {
    match server_edge {
        Edge::Top | Edge::Bottom => server_edge,
        other => other.opposite(),
    }
}

/// A mouse button forwarded over the desk link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeskButton {
    /// Left button.
    Left,
    /// Right button.
    Right,
    /// Middle (wheel) button.
    Middle,
    /// Back (X1) button.
    Back,
    /// Forward (X2) button.
    Forward,
}

impl DeskButton {
    fn to_byte(self) -> u8 {
        match self {
            DeskButton::Left => 1,
            DeskButton::Right => 2,
            DeskButton::Middle => 3,
            DeskButton::Back => 4,
            DeskButton::Forward => 5,
        }
    }

    fn from_byte(value: u8) -> Result<DeskButton, DeskError> {
        match value {
            1 => Ok(DeskButton::Left),
            2 => Ok(DeskButton::Right),
            3 => Ok(DeskButton::Middle),
            4 => Ok(DeskButton::Back),
            5 => Ok(DeskButton::Forward),
            other => Err(DeskError::format(format!("unknown button {other}"))),
        }
    }
}

/// One input event forwarded from the PC with the physical mouse and keyboard to the other PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskInput {
    /// Relative pointer motion in logical (96-DPI) pixels. The receiving PC applies it at its
    /// own DPI scale with absolute pointer positioning, so Windows mouse speed and pointer
    /// acceleration on the receiving PC are not applied a second time.
    Move {
        /// Horizontal distance in logical pixels.
        dx: i16,
        /// Vertical distance in logical pixels.
        dy: i16,
    },
    /// A mouse button changed state.
    Button {
        /// Which button.
        button: DeskButton,
        /// `true` when pressed, `false` when released.
        pressed: bool,
    },
    /// A wheel step. Positive vertical values scroll up, positive horizontal values scroll
    /// right.
    Wheel {
        /// Horizontal wheel delta.
        horizontal: i16,
        /// Vertical wheel delta.
        vertical: i16,
    },
    /// A keyboard key changed state.
    Key {
        /// Set 1 scan code; `0xE0` in the high byte marks an extended key.
        scancode: u16,
        /// `true` when pressed, `false` when released.
        pressed: bool,
    },
}

/// Message tags on the desk link.
const TAG_HELLO: u8 = 0;
const TAG_WELCOME: u8 = 1;
const TAG_ENTER: u8 = 2;
const TAG_LEAVE: u8 = 3;
const TAG_INPUT: u8 = 4;
const TAG_WINDOW_ENTER: u8 = 5;
const TAG_WINDOW_RETURN: u8 = 6;
const TAG_PING: u8 = 7;
const TAG_PONG: u8 = 8;
const TAG_CLIPBOARD: u8 = 9;
const TAG_APPROVE_CODE: u8 = 10;
const TAG_APPROVAL_DENIED: u8 = 11;
const TAG_PAIRED: u8 = 12;
const TAG_VERSION: u8 = 13;
const TAG_AUDIO_FORMAT: u8 = 14;
const TAG_AUDIO_CHUNK: u8 = 15;

/// A message on the encrypted desk link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeskMessage {
    /// Client to server: protocol version and computer name.
    Hello {
        /// Client protocol version.
        version: u16,
        /// Name shown on the sharing PC.
        name: String,
    },
    /// Server to client: accepted, plus where the client sits relative to the server.
    Welcome {
        /// Server protocol version.
        version: u16,
        /// Edge of the server where the client is placed.
        edge: Edge,
        /// Name of the sharing PC.
        name: String,
    },
    /// Server to client: a short code shown on both PCs while the user on the server approves
    /// the connection. Sent after `Hello` and before `Welcome`.
    ApproveCode {
        /// Short code in display form, for example `482 913`.
        code: String,
    },
    /// Server to client: the user on the server denied the connection.
    ApprovalDenied,
    /// Server to client after approving a first-contact connection: the server's pairing code
    /// in display form, so the client can save it and reconnect without another approval.
    Paired {
        /// Pairing code in display form, for example `ABCD-EFGH-IJKL-MNOP`.
        code: String,
    },
    /// Server to client: the pointer moved onto the client's screen.
    Enter {
        /// Edge of the client where the pointer enters (see [`entry_edge_for`]).
        edge: Edge,
    },
    /// Stop remote control and release every held button and key.
    Leave,
    /// Input event from the server.
    Input(DeskInput),
    /// Server to client: a window was dragged over and is streamed on `port`.
    WindowEnter {
        /// Title of the window.
        title: String,
        /// Outer window width in pixels.
        width: u32,
        /// Outer window height in pixels.
        height: u32,
        /// TCP port of the temporary stream host on the server.
        port: u16,
    },
    /// Client to server: put the handed-off window back, at this vertical position.
    /// Server to client: close the handed-off viewer window (`y` is ignored).
    WindowReturn {
        /// Vertical position in 0..=65535 from the top of the client's display.
        y: u16,
    },
    /// Keepalive.
    Ping,
    /// Keepalive reply.
    Pong,
    /// Either direction: plain Unicode text copied on one PC, for the other PC's clipboard.
    Clipboard {
        /// The copied text, 1 to [`MAX_CLIPBOARD_LEN`] UTF-8 bytes, without NUL characters.
        text: String,
    },
    /// Either direction: app version, for example `2027.1.4`.
    Version {
        /// Version string, 1 to [`MAX_VERSION_LEN`] printable UTF-8 bytes.
        app: String,
    },
    /// Sharing PC to other PC, after `Enter`: sample format of the `AudioChunk` messages that
    /// follow while the other PC has control.
    AudioFormat {
        /// Sample rate in Hz, `8_000..=192_000`.
        sample_rate: u32,
        /// Channel count, `1..=2`.
        channels: u8,
        /// Bits per sample; only 16 (signed little-endian PCM) is supported.
        bits: u8,
    },
    /// Sharing PC to other PC: part of the sharing PC's system audio as signed 16-bit
    /// little-endian PCM, sent while the other PC has control.
    AudioChunk {
        /// PCM bytes, 1 to [`MAX_AUDIO_CHUNK`] bytes.
        data: Vec<u8>,
    },
}

/// Approval codes are digits and spaces only, like the stream protocol's `ApproveCode`.
fn valid_approval_code(code: &str) -> Result<(), DeskError> {
    if code.is_empty()
        || code.len() > MAX_APPROVAL_CODE_LEN
        || !code.chars().all(|c| c.is_ascii_digit() || c == ' ')
    {
        return Err(DeskError::format("approval code must be digits"));
    }
    Ok(())
}

/// Validates a pairing code from a `Paired` message and returns it in display form.
fn valid_pairing_code(code: &str) -> Result<String, DeskError> {
    if code.is_empty() || code.len() > MAX_DISPLAY_LEN {
        return Err(DeskError::format(format!(
            "pairing code is {} bytes (1 to {MAX_DISPLAY_LEN})",
            code.len()
        )));
    }
    let canonical = normalize_code(code)
        .map_err(|e| DeskError::format(format!("pairing code is invalid: {e}")))?;
    Ok(display_code(&canonical))
}

fn valid_text(text: &str, max: usize, what: &str) -> Result<(), DeskError> {
    if text.len() > max {
        return Err(DeskError::format(format!("{what} is too long")));
    }
    if text.chars().any(char::is_control) {
        return Err(DeskError::format(format!(
            "{what} contains control characters"
        )));
    }
    if text.trim().is_empty() {
        return Err(DeskError::format(format!("{what} is empty")));
    }
    Ok(())
}

fn put_audio_chunk(out: &mut Vec<u8>, data: &[u8]) -> Result<(), DeskError> {
    if data.is_empty() || data.len() > MAX_AUDIO_CHUNK {
        return Err(DeskError::format(format!(
            "audio chunk is {} bytes (1 to {MAX_AUDIO_CHUNK})",
            data.len()
        )));
    }
    let len =
        u32::try_from(data.len()).map_err(|_| DeskError::format("audio chunk is too long"))?;
    out.push(TAG_AUDIO_CHUNK);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(data);
    Ok(())
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    // Lengths were validated before encoding and fit in u16 because max is at most 256.
    #[allow(clippy::cast_possible_truncation)]
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

/// Clipboard text may contain newlines, tabs and any other character a document has, but not
/// NUL (Windows text ends at NUL) and only up to [`MAX_CLIPBOARD_LEN`] UTF-8 bytes.
fn valid_clipboard(text: &str) -> Result<(), DeskError> {
    if text.is_empty() {
        return Err(DeskError::format("clipboard text is empty"));
    }
    if text.len() > MAX_CLIPBOARD_LEN {
        return Err(DeskError::format("clipboard text is too long"));
    }
    if text.contains('\0') {
        return Err(DeskError::format("clipboard text contains NUL"));
    }
    Ok(())
}

/// Sample format check (same limits as the stream protocol): 8,000–192,000 Hz, 1 or 2 channels,
/// 16-bit signed little-endian PCM.
fn valid_audio_format(sample_rate: u32, channels: u8, bits: u8) -> Result<(), DeskError> {
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(DeskError::format(format!(
            "invalid audio sample rate {sample_rate}"
        )));
    }
    if channels == 0 || channels > 2 {
        return Err(DeskError::format(format!(
            "invalid audio channel count {channels}"
        )));
    }
    if bits != 16 {
        return Err(DeskError::format(format!(
            "invalid audio bits {bits} (only 16)"
        )));
    }
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], DeskError> {
        let end = self
            .pos
            .checked_add(count)
            .ok_or_else(|| DeskError::format("length overflow"))?;
        if end > self.bytes.len() {
            return Err(DeskError::format("message is truncated"));
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, DeskError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, DeskError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(DeskError::format(format!("invalid flag {other}"))),
        }
    }

    fn u16(&mut self) -> Result<u16, DeskError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn i16(&mut self) -> Result<i16, DeskError> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> Result<u32, DeskError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn text(&mut self, max: usize, what: &str) -> Result<String, DeskError> {
        let len = usize::from(self.u16()?);
        if len == 0 || len > max {
            return Err(DeskError::format(format!("invalid {what} length {len}")));
        }
        let bytes = self.take(len)?;
        let text = std::str::from_utf8(bytes)
            .map_err(|_| DeskError::format(format!("{what} is not valid UTF-8")))?;
        valid_text(text, max, what)?;
        Ok(text.to_owned())
    }

    fn finish(&self) -> Result<(), DeskError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(DeskError::format("trailing bytes after message"))
        }
    }
}

impl DeskMessage {
    /// Encode the message into bytes for the encrypted desk link.
    pub fn encode(&self) -> Result<Vec<u8>, DeskError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// Encode the message into a reusable buffer (cleared first). Same bytes as [`Self::encode`].
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<(), DeskError> {
        out.clear();
        match self {
            DeskMessage::Hello { version, name } => {
                valid_text(name, MAX_NAME_LEN, "name")?;
                out.push(TAG_HELLO);
                out.extend_from_slice(&version.to_be_bytes());
                put_text(out, name);
            }
            DeskMessage::Welcome {
                version,
                edge,
                name,
            } => {
                valid_text(name, MAX_NAME_LEN, "name")?;
                out.push(TAG_WELCOME);
                out.extend_from_slice(&version.to_be_bytes());
                out.push(edge.to_byte());
                put_text(out, name);
            }
            DeskMessage::ApproveCode { code } => {
                valid_approval_code(code)?;
                out.push(TAG_APPROVE_CODE);
                put_text(out, code);
            }
            DeskMessage::ApprovalDenied => out.push(TAG_APPROVAL_DENIED),
            DeskMessage::Paired { code } => {
                let display = valid_pairing_code(code)?;
                out.push(TAG_PAIRED);
                put_text(out, &display);
            }
            DeskMessage::Enter { edge } => {
                out.push(TAG_ENTER);
                out.push(edge.to_byte());
            }
            DeskMessage::Leave => out.push(TAG_LEAVE),
            DeskMessage::Input(input) => {
                out.push(TAG_INPUT);
                match input {
                    DeskInput::Move { dx, dy } => {
                        out.push(0);
                        out.extend_from_slice(&dx.to_be_bytes());
                        out.extend_from_slice(&dy.to_be_bytes());
                    }
                    DeskInput::Button { button, pressed } => {
                        out.push(1);
                        out.push(button.to_byte());
                        out.push(u8::from(*pressed));
                    }
                    DeskInput::Wheel {
                        horizontal,
                        vertical,
                    } => {
                        out.push(2);
                        out.extend_from_slice(&horizontal.to_be_bytes());
                        out.extend_from_slice(&vertical.to_be_bytes());
                    }
                    DeskInput::Key { scancode, pressed } => {
                        out.push(3);
                        out.extend_from_slice(&scancode.to_be_bytes());
                        out.push(u8::from(*pressed));
                    }
                }
            }
            DeskMessage::WindowEnter {
                title,
                width,
                height,
                port,
            } => {
                valid_text(title, MAX_TITLE_LEN, "window title")?;
                if *width == 0 || *height == 0 || *width > 16_384 || *height > 16_384 {
                    return Err(DeskError::format("invalid window size"));
                }
                if *port == 0 {
                    return Err(DeskError::format("invalid window port"));
                }
                out.push(TAG_WINDOW_ENTER);
                put_text(out, title);
                out.extend_from_slice(&width.to_be_bytes());
                out.extend_from_slice(&height.to_be_bytes());
                out.extend_from_slice(&port.to_be_bytes());
            }
            DeskMessage::WindowReturn { y } => {
                out.push(TAG_WINDOW_RETURN);
                out.extend_from_slice(&y.to_be_bytes());
            }
            DeskMessage::Ping => out.push(TAG_PING),
            DeskMessage::Pong => out.push(TAG_PONG),
            DeskMessage::Clipboard { text } => {
                valid_clipboard(text)?;
                let len = u32::try_from(text.len())
                    .map_err(|_| DeskError::format("clipboard text is too long"))?;
                out.push(TAG_CLIPBOARD);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            DeskMessage::Version { app } => {
                valid_text(app, MAX_VERSION_LEN, "app version")?;
                out.push(TAG_VERSION);
                put_text(out, app);
            }
            DeskMessage::AudioFormat {
                sample_rate,
                channels,
                bits,
            } => {
                valid_audio_format(*sample_rate, *channels, *bits)?;
                out.push(TAG_AUDIO_FORMAT);
                out.extend_from_slice(&sample_rate.to_be_bytes());
                out.push(*channels);
                out.push(*bits);
            }
            DeskMessage::AudioChunk { data } => put_audio_chunk(out, data)?,
        }
        Ok(())
    }

    /// Encode one audio chunk directly from a borrowed slice, without building an
    /// `AudioChunk` message. Same wire bytes as [`Self::encode`] for `AudioChunk`.
    pub fn encode_audio_chunk_into(data: &[u8], out: &mut Vec<u8>) -> Result<(), DeskError> {
        out.clear();
        put_audio_chunk(out, data)
    }

    /// Decode a message received on the desk link.
    pub fn decode(bytes: &[u8]) -> Result<DeskMessage, DeskError> {
        if bytes.is_empty() {
            return Err(DeskError::format("empty message"));
        }
        let limit = match bytes[0] {
            TAG_CLIPBOARD => MAX_CLIPBOARD_MESSAGE,
            TAG_AUDIO_CHUNK => MAX_AUDIO_MESSAGE,
            _ => MAX_DESK_MESSAGE,
        };
        if bytes.len() > limit {
            return Err(DeskError::format("message is too large"));
        }
        let mut reader = Reader::new(bytes);
        let tag = reader.u8()?;
        let message = match tag {
            TAG_HELLO => {
                let version = reader.u16()?;
                let name = reader.text(MAX_NAME_LEN, "name")?;
                DeskMessage::Hello { version, name }
            }
            TAG_WELCOME => {
                let version = reader.u16()?;
                let edge = Edge::from_byte(reader.u8()?)?;
                let name = reader.text(MAX_NAME_LEN, "name")?;
                DeskMessage::Welcome {
                    version,
                    edge,
                    name,
                }
            }
            TAG_APPROVE_CODE => {
                let code = reader.text(MAX_APPROVAL_CODE_LEN, "approval code")?;
                valid_approval_code(&code)?;
                DeskMessage::ApproveCode { code }
            }
            TAG_APPROVAL_DENIED => DeskMessage::ApprovalDenied,
            TAG_PAIRED => {
                let len = usize::from(reader.u16()?);
                if len == 0 || len > MAX_DISPLAY_LEN {
                    return Err(DeskError::format(format!(
                        "invalid pairing code length {len}"
                    )));
                }
                let raw = reader.take(len)?;
                let code = std::str::from_utf8(raw)
                    .map_err(|_| DeskError::format("pairing code is not valid UTF-8"))?;
                let display = valid_pairing_code(code)?;
                DeskMessage::Paired { code: display }
            }
            TAG_ENTER => DeskMessage::Enter {
                edge: Edge::from_byte(reader.u8()?)?,
            },
            TAG_LEAVE => DeskMessage::Leave,
            TAG_INPUT => {
                let kind = reader.u8()?;
                let input = match kind {
                    0 => DeskInput::Move {
                        dx: reader.i16()?,
                        dy: reader.i16()?,
                    },
                    1 => DeskInput::Button {
                        button: DeskButton::from_byte(reader.u8()?)?,
                        pressed: reader.bool()?,
                    },
                    2 => DeskInput::Wheel {
                        horizontal: reader.i16()?,
                        vertical: reader.i16()?,
                    },
                    3 => {
                        let scancode = reader.u16()?;
                        let high = (scancode >> 8) as u8;
                        if high != 0 && high != 0xE0 {
                            return Err(DeskError::format(format!(
                                "invalid scan code {scancode:#06x}"
                            )));
                        }
                        DeskInput::Key {
                            scancode,
                            pressed: reader.bool()?,
                        }
                    }
                    other => {
                        return Err(DeskError::format(format!("unknown input kind {other}")));
                    }
                };
                DeskMessage::Input(input)
            }
            TAG_WINDOW_ENTER => {
                let title = reader.text(MAX_TITLE_LEN, "window title")?;
                let width = reader.u32()?;
                let height = reader.u32()?;
                let port = reader.u16()?;
                if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
                    return Err(DeskError::format("invalid window size"));
                }
                if port == 0 {
                    return Err(DeskError::format("invalid window port"));
                }
                DeskMessage::WindowEnter {
                    title,
                    width,
                    height,
                    port,
                }
            }
            TAG_WINDOW_RETURN => DeskMessage::WindowReturn { y: reader.u16()? },
            TAG_PING => DeskMessage::Ping,
            TAG_PONG => DeskMessage::Pong,
            TAG_CLIPBOARD => {
                let len = usize::try_from(reader.u32()?)
                    .map_err(|_| DeskError::format("invalid clipboard length"))?;
                if len == 0 || len > MAX_CLIPBOARD_LEN {
                    return Err(DeskError::format(format!("invalid clipboard length {len}")));
                }
                let raw = reader.take(len)?;
                let text = std::str::from_utf8(raw)
                    .map_err(|_| DeskError::format("clipboard text is not valid UTF-8"))?;
                valid_clipboard(text)?;
                DeskMessage::Clipboard {
                    text: text.to_owned(),
                }
            }
            TAG_VERSION => DeskMessage::Version {
                app: reader.text(MAX_VERSION_LEN, "app version")?,
            },
            TAG_AUDIO_FORMAT => {
                let sample_rate = reader.u32()?;
                let channels = reader.u8()?;
                let bits = reader.u8()?;
                valid_audio_format(sample_rate, channels, bits)?;
                DeskMessage::AudioFormat {
                    sample_rate,
                    channels,
                    bits,
                }
            }
            TAG_AUDIO_CHUNK => {
                let len = usize::try_from(reader.u32()?)
                    .map_err(|_| DeskError::format("invalid audio chunk length"))?;
                if len == 0 || len > MAX_AUDIO_CHUNK {
                    return Err(DeskError::format(format!(
                        "invalid audio chunk length {len}"
                    )));
                }
                let raw = reader.take(len)?;
                DeskMessage::AudioChunk { data: raw.to_vec() }
            }
            other => return Err(DeskError::format(format!("unknown message tag {other}"))),
        };
        reader.finish()?;
        Ok(message)
    }
}

/// Decides when clipboard text must cross the desk link and keeps a copy from bouncing back
/// and forth between the two PCs.
///
/// Windows bumps the clipboard sequence number on every change. A session remembers the last
/// sequence number it handled and the last text it sent or applied, so text that arrives from
/// the other PC and is written locally is not sent back, and nothing already on the clipboard
/// when the link connects is sent at all.
#[derive(Clone, Debug)]
pub struct ClipboardTracker {
    last_seq: u32,
    last_text: Option<String>,
}

impl ClipboardTracker {
    /// Start tracking from the clipboard state `seq`; existing clipboard content is not sent.
    pub fn new(seq: u32) -> Self {
        Self {
            last_seq: seq,
            last_text: None,
        }
    }

    /// Whether the clipboard changed since the last tracked state.
    pub fn seq_changed(&self, seq: u32) -> bool {
        seq != self.last_seq
    }

    /// The local clipboard changed to sequence `seq`. `text` is the new clipboard text, or
    /// `None` when the clipboard holds no plain text (for example an image). Returns the text
    /// to send to the other PC, if any.
    pub fn local_change(&mut self, seq: u32, text: Option<&str>) -> Option<String> {
        if seq == self.last_seq {
            return None;
        }
        self.last_seq = seq;
        match text {
            Some(text) => {
                if self.last_text.as_deref() == Some(text) {
                    return None;
                }
                self.last_text = Some(text.to_owned());
                Some(text.to_owned())
            }
            None => {
                self.last_text = None;
                None
            }
        }
    }

    /// Text from the other PC was written to the local clipboard, which now has sequence number
    /// `seq`. Remember it so the next poll does not send it back.
    pub fn applied_remote(&mut self, seq: u32, text: &str) {
        self.last_seq = seq;
        self.last_text = Some(text.to_owned());
    }
}

/// A display or monitor rectangle in physical pixels. `right` and `bottom` are exclusive, as in
/// the Windows virtual-screen coordinates used by [`crate::displays`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayRect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Right edge (exclusive).
    pub right: i32,
    /// Bottom edge (exclusive).
    pub bottom: i32,
}

impl DisplayRect {
    /// Build a rectangle from its origin and size.
    pub fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    /// Width in pixels.
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// Height in pixels.
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// Whether the point is inside the display area (right and bottom are exclusive).
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Whether the point is inside or on the given edge of the display rectangle, in the same
    /// sense as DeskUnion's barrier check.
    fn in_bounds(&self, x: i32, y: i32, edge: Edge) -> bool {
        match edge {
            Edge::Left => self.left <= x,
            Edge::Right => x < self.right,
            Edge::Top => self.top <= y,
            Edge::Bottom => y < self.bottom,
        }
    }

    /// Clamp a point into the display area.
    fn clamp(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(self.left, self.right - 1),
            y.clamp(self.top, self.bottom - 1),
        )
    }
}

fn display_at(displays: &[DisplayRect], point: (i32, i32)) -> Option<&DisplayRect> {
    displays
        .iter()
        .find(|display| display.contains(point.0, point.1))
}

/// The display containing `point`, or the closest one when the point is just outside the
/// desktop (for example at a barrier crossing).
fn nearest_display(displays: &[DisplayRect], point: (i32, i32)) -> Option<&DisplayRect> {
    display_at(displays, point).or_else(|| {
        displays.iter().min_by_key(|display| {
            let (x, y) = display.clamp(point.0, point.1);
            let dx = i64::from(point.0 - x);
            let dy = i64::from(point.1 - y);
            dx * dx + dy * dy
        })
    })
}

/// The edge crossed between two cursor positions, or `None` when the cursor stays on the
/// displays. `prev` must be on a display and `curr` outside every display at that edge, the
/// same rule as DeskUnion's barrier.
pub fn crossed_edge(prev: (i32, i32), curr: (i32, i32), displays: &[DisplayRect]) -> Option<Edge> {
    if displays.is_empty() || display_at(displays, prev).is_none() {
        return None;
    }
    Edge::ALL.into_iter().find(|&edge| {
        !displays
            .iter()
            .any(|display| display.in_bounds(curr.0, curr.1, edge))
    })
}

/// Whether `point` is the outermost inside pixel on `edge` of the display layout. Absolute
/// pointer placement keeps the cursor inside the desktop, so the receiving PC checks this to
/// know when the pointer has reached its barrier edge. Shared edges between adjacent displays
/// are not outer barrier edges.
pub fn at_barrier_edge(displays: &[DisplayRect], point: (i32, i32), edge: Edge) -> bool {
    let Some(display) = display_at(displays, point) else {
        return false;
    };
    // The point is on a display. It is on the outer barrier edge when its coordinate is the
    // outermost pixel of the whole layout.
    match edge {
        Edge::Left => {
            point.0
                == displays
                    .iter()
                    .map(|d| d.left)
                    .min()
                    .unwrap_or(display.left)
        }
        Edge::Right => {
            point.0
                == displays
                    .iter()
                    .map(|d| d.right)
                    .max()
                    .unwrap_or(display.right)
                    - 1
        }
        Edge::Top => point.1 == displays.iter().map(|d| d.top).min().unwrap_or(display.top),
        Edge::Bottom => {
            point.1
                == displays
                    .iter()
                    .map(|d| d.bottom)
                    .max()
                    .unwrap_or(display.bottom)
                    - 1
        }
    }
}

/// Distance in pixels from `point` to the outer pixel of the desktop on `edge` (0 at the
/// outermost pixel), or `None` when `point` is not on a display.
pub fn barrier_clearance(displays: &[DisplayRect], point: (i32, i32), edge: Edge) -> Option<i32> {
    let display = display_at(displays, point)?;
    Some(match edge {
        Edge::Left => {
            point.0
                - displays
                    .iter()
                    .map(|d| d.left)
                    .min()
                    .unwrap_or(display.left)
        }
        Edge::Right => {
            displays
                .iter()
                .map(|d| d.right)
                .max()
                .unwrap_or(display.right)
                - 1
                - point.0
        }
        Edge::Top => point.1 - displays.iter().map(|d| d.top).min().unwrap_or(display.top),
        Edge::Bottom => {
            displays
                .iter()
                .map(|d| d.bottom)
                .max()
                .unwrap_or(display.bottom)
                - 1
                - point.1
        }
    })
}

/// Whether the client's return barrier is armed after the pointer entered. It stays armed until
/// the next entry, and is armed once the pointer moves at least [`CLIENT_ENTRY_CLEARANCE`]
/// pixels inward from the barrier edge.
pub fn arm_return_barrier(armed: bool, clearance: Option<i32>) -> bool {
    armed || clearance.is_some_and(|pixels| pixels >= CLIENT_ENTRY_CLEARANCE)
}

/// Converts a physical-pixel pointer delta at `dpi` into logical (96-DPI) pixels. The
/// fractional remainder is carried in `remainder` between calls so small motions are not lost.
pub fn scale_to_logical(delta: i32, dpi: u32, remainder: &mut i32) -> i32 {
    let dpi = i32::try_from(dpi).ok().filter(|&d| d > 0).unwrap_or(96);
    let total = delta.saturating_mul(96).saturating_add(*remainder);
    let logical = total / dpi;
    *remainder = total - logical * dpi;
    logical
}

/// Applies logical (96-DPI) motion to a cursor tracked in physical virtual-desktop pixels at
/// 1/96-pixel units (`cursor_q = physical pixel * 96`). `bounds` is `(left, top, width,
/// height)` in physical pixels. Returns the new physical cursor position clamped to `bounds`.
pub fn logical_motion_step(
    cursor_q: &mut (i64, i64),
    dx: i32,
    dy: i32,
    dpi: u32,
    bounds: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (left, top, width, height) = bounds;
    let min_x = i64::from(left);
    let min_y = i64::from(top);
    let max_x = i64::from(left) + i64::from(width.max(1)) - 1;
    let max_y = i64::from(top) + i64::from(height.max(1)) - 1;
    let dpi = i64::from(dpi.max(1));
    let round = |q: i64| -> i64 { if q >= 0 { (q + 48) / 96 } else { (q - 48) / 96 } };
    let qx = cursor_q.0 + i64::from(dx) * dpi;
    let qy = cursor_q.1 + i64::from(dy) * dpi;
    let raw_x = round(qx);
    let raw_y = round(qy);
    let x = raw_x.clamp(min_x, max_x);
    let y = raw_y.clamp(min_y, max_y);
    // Keep the fractional pixel while inside the desktop; drop it only when clamped at an
    // edge so reversing direction reacts at once.
    cursor_q.0 = if x != raw_x { x * 96 } else { qx };
    cursor_q.1 = if y != raw_y { y * 96 } else { qy };
    (x as i32, y as i32)
}

/// Center of the display that contains `from` (or of the first display). The cursor is parked
/// here while the other PC receives pointer-motion deltas.
pub fn parking_point(displays: &[DisplayRect], from: (i32, i32)) -> Option<(i32, i32)> {
    let display = nearest_display(displays, from)?;
    Some((
        display.left + display.width() / 2,
        display.top + display.height() / 2,
    ))
}

/// Clamp a cursor position into the display that contains it, or into the nearest display.
pub fn clamp_to_display(displays: &[DisplayRect], point: (i32, i32)) -> (i32, i32) {
    match nearest_display(displays, point) {
        Some(display) => display.clamp(point.0, point.1),
        None => point,
    }
}

/// Where the cursor reappears on the PC with the physical mouse when control returns. `entry` is
/// the cursor position recorded when control left, and `server_edge` is where the other PC sits.
pub fn return_point(displays: &[DisplayRect], entry: (i32, i32), server_edge: Edge) -> (i32, i32) {
    let Some(display) = nearest_display(displays, entry) else {
        return entry;
    };
    let (x, y) = display.clamp(entry.0, entry.1);
    match server_edge {
        Edge::Left => (display.left + RETURN_INSET, y),
        Edge::Right => (display.right - 1 - RETURN_INSET, y),
        Edge::Top => (x, display.top + RETURN_INSET),
        Edge::Bottom => (x, display.bottom - 1 - RETURN_INSET),
    }
}

/// The display on the outer `edge` of the desktop layout, preferring the one nearest to
/// `along` (cursor y for left/right edges, cursor x for top/bottom edges).
fn edge_display(displays: &[DisplayRect], edge: Edge, along: i32) -> Option<&DisplayRect> {
    if displays.is_empty() {
        return None;
    }
    let extreme = displays
        .iter()
        .map(|display| match edge {
            Edge::Left => display.left,
            Edge::Right => display.right,
            Edge::Top => display.top,
            Edge::Bottom => display.bottom,
        })
        .reduce(|a, b| match edge {
            Edge::Left | Edge::Top => a.min(b),
            Edge::Right | Edge::Bottom => a.max(b),
        })?;
    let matches = |display: &DisplayRect| match edge {
        Edge::Left => display.left == extreme,
        Edge::Right => display.right == extreme,
        Edge::Top => display.top == extreme,
        Edge::Bottom => display.bottom == extreme,
    };
    let distance = |display: &DisplayRect| match edge {
        Edge::Left | Edge::Right => {
            if along < display.top {
                display.top - along
            } else if along >= display.bottom {
                along - display.bottom + 1
            } else {
                0
            }
        }
        Edge::Top | Edge::Bottom => {
            if along < display.left {
                display.left - along
            } else if along >= display.right {
                along - display.right + 1
            } else {
                0
            }
        }
    };
    displays
        .iter()
        .filter(|display| matches(display))
        .min_by_key(|display| distance(display))
}

/// Where the cursor enters on the PC that receives control: slightly inside `edge`, on the
/// display nearest to the client's current cursor position.
pub fn warp_point(displays: &[DisplayRect], edge: Edge, along: i32) -> Option<(i32, i32)> {
    let display = edge_display(displays, edge, along)?;
    Some(match edge {
        Edge::Left => (
            display.left + WARP_INSET,
            along.clamp(display.top, display.bottom - 1),
        ),
        Edge::Right => (
            display.right - 1 - WARP_INSET,
            along.clamp(display.top, display.bottom - 1),
        ),
        Edge::Top => (
            along.clamp(display.left, display.right - 1),
            display.top + WARP_INSET,
        ),
        Edge::Bottom => (
            along.clamp(display.left, display.right - 1),
            display.bottom - 1 - WARP_INSET,
        ),
    })
}

/// Where the viewer window for a handed-off window is placed on the client: near the edge where
/// the client sits (`edge` is the client's own barrier edge), centered on the cursor along the
/// other axis. Returns `(x, y, width, height)` clamped to fit on the display.
pub fn viewer_placement(
    displays: &[DisplayRect],
    edge: Edge,
    width: u32,
    height: u32,
    cursor: (i32, i32),
) -> Option<(i32, i32, u32, u32)> {
    let along = match edge {
        Edge::Left | Edge::Right => cursor.1,
        Edge::Top | Edge::Bottom => cursor.0,
    };
    let display = edge_display(displays, edge, along)?;
    let max_width = (display.width() - 2 * WINDOW_MARGIN).max(160);
    let max_height = (display.height() - 2 * WINDOW_MARGIN).max(120);
    let w = i32::try_from(width).unwrap_or(max_width).min(max_width);
    let h = i32::try_from(height).unwrap_or(max_height).min(max_height);
    let (x, y) = match edge {
        Edge::Left => (
            display.left + WINDOW_MARGIN,
            (cursor.1 - h / 2).clamp(
                display.top + WINDOW_MARGIN,
                display.bottom - h - WINDOW_MARGIN,
            ),
        ),
        Edge::Right => (
            display.right - w - WINDOW_MARGIN,
            (cursor.1 - h / 2).clamp(
                display.top + WINDOW_MARGIN,
                display.bottom - h - WINDOW_MARGIN,
            ),
        ),
        Edge::Top => (
            (cursor.0 - w / 2).clamp(
                display.left + WINDOW_MARGIN,
                display.right - w - WINDOW_MARGIN,
            ),
            display.top + WINDOW_MARGIN,
        ),
        Edge::Bottom => (
            (cursor.0 - w / 2).clamp(
                display.left + WINDOW_MARGIN,
                display.right - w - WINDOW_MARGIN,
            ),
            display.bottom - h - WINDOW_MARGIN,
        ),
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((x, y, w as u32, h as u32))
}

/// Vertical position of `point` on its display as a fraction in `0..=65535`, used when a
/// handed-off window is dragged back to the sharing PC.
pub fn vertical_fraction(displays: &[DisplayRect], point: (i32, i32)) -> u16 {
    let Some(display) = nearest_display(displays, point) else {
        return u16::MAX / 2;
    };
    let range = i64::from(display.height() - 1).max(1);
    let relative = i64::from((point.1 - display.top).clamp(0, display.height() - 1));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fraction = (relative * i64::from(u16::MAX) / range).clamp(0, i64::from(u16::MAX)) as u16;
    fraction
}

/// Where a handed-off window is put back on the sharing PC: near `server_edge` (where the other
/// PC sits), at the vertical fraction dragged by the user.
pub fn returned_window_position(
    displays: &[DisplayRect],
    server_edge: Edge,
    width: i32,
    height: i32,
    y_fraction: u16,
) -> Option<(i32, i32)> {
    let display = displays.first()?;
    let along = match server_edge {
        Edge::Left | Edge::Right => {
            display.top
                + i32::try_from(
                    i64::from(display.height()) * i64::from(y_fraction) / i64::from(u16::MAX),
                )
                .unwrap_or(0)
        }
        Edge::Top | Edge::Bottom => display.left + display.width() / 2,
    };
    let (x, y, _, _) = viewer_placement(
        displays,
        server_edge,
        u32::try_from(width.max(1)).unwrap_or(1),
        u32::try_from(height.max(1)).unwrap_or(1),
        (along, along),
    )?;
    Some((x, y))
}

// ---------------------------------------------------------------------------------------------
// Screen layout diagram (Share input page)
// ---------------------------------------------------------------------------------------------

/// Fits boxes `(x, y, width, height)` into `area = (left, top, width, height)` with a margin of
/// `pad`, keeping their real relative positions and proportions. The result is centered inside
/// the area. Empty input gives an empty result. Used by the Displays page and by the desk-mode
/// screen layout diagram.
pub fn fit_boxes(
    area: (i32, i32, i32, i32),
    boxes: &[(i32, i32, i32, i32)],
    pad: i32,
) -> Vec<(i32, i32, i32, i32)> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let (ax, ay, aw, ah) = area;
    let inner_w = (aw - 2 * pad).max(1);
    let inner_h = (ah - 2 * pad).max(1);
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for &(x, y, w, h) in boxes {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + w.max(0));
        max_y = max_y.max(y + h.max(0));
    }
    let bbox_w = (max_x - min_x).max(1);
    let bbox_h = (max_y - min_y).max(1);
    let scale =
        (f64::from(inner_w) / f64::from(bbox_w)).min(f64::from(inner_h) / f64::from(bbox_h));
    let content_w = (f64::from(bbox_w) * scale).round() as i32;
    let content_h = (f64::from(bbox_h) * scale).round() as i32;
    let origin_x = ax + pad + (inner_w - content_w) / 2;
    let origin_y = ay + pad + (inner_h - content_h) / 2;
    boxes
        .iter()
        .map(|&(x, y, w, h)| {
            let left = origin_x + ((f64::from(x - min_x) * scale).round() as i32);
            let top = origin_y + ((f64::from(y - min_y) * scale).round() as i32);
            let width = ((f64::from(w.max(1)) * scale).round() as i32).max(1);
            let height = ((f64::from(h.max(1)) * scale).round() as i32).max(1);
            (left, top, width, height)
        })
        .collect()
}

/// The bounding box `(left, top, width, height)` of `boxes`, or `(0, 0, 0, 0)` when empty.
pub fn boxes_bounds(boxes: &[(i32, i32, i32, i32)]) -> (i32, i32, i32, i32) {
    let Some(&(x0, y0, w0, h0)) = boxes.first() else {
        return (0, 0, 0, 0);
    };
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0 + w0, y0 + h0);
    for &(x, y, w, h) in boxes {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + w);
        max_y = max_y.max(y + h);
    }
    (min_x, min_y, (max_x - min_x).max(0), (max_y - min_y).max(0))
}

/// Gap between this PC and the other PC in the diagram, as a divisor of the larger desktop side.
const DIAGRAM_GAP_DIVISOR: i32 = 18;

/// The desk-mode screen layout diagram: this PC's monitors as one desktop and the other PC as a
/// screen beside it, like the layout editors in Synergy/Deskflow, Barrier and ShareMouse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskDiagram {
    /// This PC's screens, in the same order as the input displays.
    pub screens: Vec<(i32, i32, i32, i32)>,
    /// The other PC's screen.
    pub other: (i32, i32, i32, i32),
}

/// Lays out the desk-mode screen diagram inside `area = (left, top, width, height)`:
/// `screens` are this PC's displays in virtual-desktop coordinates (all monitors count as one
/// desktop, as they do for the barrier). The other PC is one screen the size of the first
/// display, placed beside the desktop at `edge` and centered on the shared side. Everything is
/// fitted into `area` with a margin of `pad`, keeping proportions, centered. Without display
/// information the diagram uses one 1920 x 1080 screen.
pub fn desk_diagram(
    area: (i32, i32, i32, i32),
    screens: &[(i32, i32, i32, i32)],
    edge: Edge,
    pad: i32,
) -> DeskDiagram {
    let own: Vec<(i32, i32, i32, i32)> = if screens.is_empty() {
        vec![(0, 0, 1920, 1080)]
    } else {
        screens
            .iter()
            .map(|&(x, y, w, h)| (x, y, w.max(1), h.max(1)))
            .collect()
    };
    let (min_x, min_y, desktop_w, desktop_h) = boxes_bounds(&own);
    let desktop_w = desktop_w.max(1);
    let desktop_h = desktop_h.max(1);
    let (max_x, max_y) = (min_x + desktop_w, min_y + desktop_h);
    let (pw, ph) = (own[0].2, own[0].3);
    let gap = (desktop_w.max(desktop_h) / DIAGRAM_GAP_DIVISOR).max(1);
    let other = match edge {
        Edge::Left => (min_x - gap - pw, min_y + (desktop_h - ph) / 2, pw, ph),
        Edge::Right => (max_x + gap, min_y + (desktop_h - ph) / 2, pw, ph),
        Edge::Top => (min_x + (desktop_w - pw) / 2, min_y - gap - ph, pw, ph),
        Edge::Bottom => (min_x + (desktop_w - pw) / 2, max_y + gap, pw, ph),
    };
    let mut all = own.clone();
    all.push(other);
    let mut fitted = fit_boxes(area, &all, pad);
    let other = fitted.pop().unwrap_or(other);
    DeskDiagram {
        screens: fitted,
        other,
    }
}

/// The edge a dragged Other PC screen snaps to. `block` is this PC's screens in the diagram
/// (`left, top, width, height`), `from` the center of the Other PC screen where it rested
/// when the drag began, and `pointer` the mouse position in the same pixels.
///
/// A pointer in the band directly above or below this PC's screens picks Top or Bottom, and a
/// pointer in the band to their left or right picks Left or Right, whatever the size of the
/// screens. With the pointer in a corner, the direction the screen was dragged from its
/// resting place decides. With the pointer over this PC's screens, the side with the largest
/// offset from the center (relative to each half-size) wins.
pub fn nearest_edge(block: (i32, i32, i32, i32), from: (i32, i32), pointer: (i32, i32)) -> Edge {
    let (bx, by, bw, bh) = block;
    let (px, py) = pointer;
    let inside_x = px >= bx && px < bx + bw;
    let inside_y = py >= by && py < by + bh;
    if inside_x && !inside_y {
        return if py < by { Edge::Top } else { Edge::Bottom };
    }
    if inside_y && !inside_x {
        return if px < bx { Edge::Left } else { Edge::Right };
    }
    if !inside_x && !inside_y {
        let dx = i64::from(px) - i64::from(from.0);
        let dy = i64::from(py) - i64::from(from.1);
        return if dx.abs() >= dy.abs() {
            if dx < 0 { Edge::Left } else { Edge::Right }
        } else if dy < 0 {
            Edge::Top
        } else {
            Edge::Bottom
        };
    }
    let half_w = f64::from(bw.max(1)) / 2.0;
    let half_h = f64::from(bh.max(1)) / 2.0;
    let nx = (f64::from(px) - (f64::from(bx) + half_w)) / half_w;
    let ny = (f64::from(py) - (f64::from(by) + half_h)) / half_h;
    if nx.abs() >= ny.abs() {
        if nx < 0.0 { Edge::Left } else { Edge::Right }
    } else if ny < 0.0 {
        Edge::Top
    } else {
        Edge::Bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_display() -> Vec<DisplayRect> {
        vec![DisplayRect::new(0, 0, 1920, 1080)]
    }

    fn two_displays() -> Vec<DisplayRect> {
        vec![
            DisplayRect::new(-1920, 0, 1920, 1080),
            DisplayRect::new(0, 0, 1920, 1080),
        ]
    }

    #[test]
    fn edge_helpers() {
        assert_eq!(Edge::Left.opposite(), Edge::Right);
        assert_eq!(Edge::Right.opposite(), Edge::Left);
        assert_eq!(Edge::Top.opposite(), Edge::Bottom);
        assert_eq!(Edge::Bottom.opposite(), Edge::Top);
        // Leaving through the top or bottom of the sharing PC enters at the same edge of the
        // other PC; the left and right edges enter at the opposite edge.
        assert_eq!(entry_edge_for(Edge::Top), Edge::Top);
        assert_eq!(entry_edge_for(Edge::Bottom), Edge::Bottom);
        assert_eq!(entry_edge_for(Edge::Left), Edge::Right);
        assert_eq!(entry_edge_for(Edge::Right), Edge::Left);
        let point = warp_point(&one_display(), entry_edge_for(Edge::Top), 300);
        assert_eq!(point, Some((300, WARP_INSET)));
        let point = warp_point(&one_display(), entry_edge_for(Edge::Bottom), 300);
        assert_eq!(point, Some((300, 1080 - 1 - WARP_INSET)));
        for edge in Edge::ALL {
            assert_eq!(Edge::from_name(edge.name()), Some(edge));
        }
        assert_eq!(Edge::from_name("middle"), None);
        assert_eq!(Edge::ALL.len(), 4);
    }

    #[test]
    fn crossing_detected_on_each_edge_of_one_display() {
        let displays = one_display();
        assert_eq!(
            crossed_edge((0, 500), (-1, 500), &displays),
            Some(Edge::Left)
        );
        assert_eq!(
            crossed_edge((1919, 500), (1920, 500), &displays),
            Some(Edge::Right)
        );
        assert_eq!(
            crossed_edge((500, 0), (500, -1), &displays),
            Some(Edge::Top)
        );
        assert_eq!(
            crossed_edge((500, 1079), (500, 1080), &displays),
            Some(Edge::Bottom)
        );
    }

    #[test]
    fn movement_inside_display_is_not_a_crossing() {
        let displays = one_display();
        assert_eq!(crossed_edge((100, 100), (500, 500), &displays), None);
        assert_eq!(crossed_edge((500, 500), (1919, 1079), &displays), None);
        assert_eq!(crossed_edge((500, 500), (0, 0), &displays), None);
    }

    #[test]
    fn crossing_needs_previous_point_on_a_display() {
        let displays = one_display();
        assert_eq!(crossed_edge((5000, 500), (2000, 500), &displays), None);
        assert_eq!(crossed_edge((0, 0), (-1, 0), &[]), None);
    }

    #[test]
    fn moving_between_adjacent_displays_is_not_a_crossing() {
        let displays = two_displays();
        // The right edge of the left display touches the left edge of the right display.
        assert_eq!(crossed_edge((-1, 500), (0, 500), &displays), None);
        assert_eq!(crossed_edge((0, 500), (-1, 500), &displays), None);
        // Only the outer edges cross.
        assert_eq!(
            crossed_edge((1919, 500), (1920, 500), &displays),
            Some(Edge::Right)
        );
        assert_eq!(
            crossed_edge((-1920, 500), (-1921, 500), &displays),
            Some(Edge::Left)
        );
    }

    #[test]
    fn parking_and_clamping() {
        let displays = two_displays();
        assert_eq!(parking_point(&displays, (-100, 500)), Some((-960, 540)));
        assert_eq!(parking_point(&displays, (100, 500)), Some((960, 540)));
        assert_eq!(parking_point(&displays, (5000, 500)), Some((960, 540)));
        assert_eq!(parking_point(&[], (0, 0)), None);
        assert_eq!(clamp_to_display(&displays, (1920, 1080)), (1919, 1079));
        assert_eq!(clamp_to_display(&displays, (-1925, -50)), (-1920, 0));
        assert_eq!(clamp_to_display(&displays, (-5, 10)), (-5, 10));
    }

    #[test]
    fn return_point_is_inside_the_edge_where_the_cursor_left() {
        let displays = one_display();
        assert_eq!(return_point(&displays, (-1, 400), Edge::Left), (2, 400));
        assert_eq!(
            return_point(&displays, (1920, 400), Edge::Right),
            (1917, 400)
        );
        assert_eq!(return_point(&displays, (700, -1), Edge::Top), (700, 2));
        assert_eq!(
            return_point(&displays, (700, 1080), Edge::Bottom),
            (700, 1077)
        );
        assert_eq!(return_point(&[], (10, 20), Edge::Right), (10, 20));
    }

    #[test]
    fn vertical_entry_does_not_return_control_until_the_pointer_moves_inward() {
        let displays = one_display();
        for edge in [Edge::Top, Edge::Bottom] {
            let entry = warp_point(&displays, entry_edge_for(edge), 300).unwrap();
            let at = |clearance: i32| match edge {
                Edge::Top => (300, clearance),
                Edge::Bottom => (300, 1080 - 1 - clearance),
                other => panic!("not a vertical edge: {other:?}"),
            };
            assert_eq!(entry, at(WARP_INSET));
            let mut armed = false;
            // Continuing outward after entering at the edge must not bounce control straight
            // back.
            for clearance in [WARP_INSET - 1, 4, 0] {
                let point = at(clearance);
                let pixels = barrier_clearance(&displays, point, edge);
                armed = arm_return_barrier(armed, pixels);
                assert!(
                    !armed,
                    "{edge:?} clearance={clearance} must not arm the return barrier"
                );
            }
            assert!(at_barrier_edge(&displays, at(0), edge));
            // Moving inward arms the barrier; touching the edge then returns control.
            let inward = barrier_clearance(&displays, at(CLIENT_ENTRY_CLEARANCE), edge);
            armed = arm_return_barrier(armed, inward);
            assert!(armed);
            assert_eq!(barrier_clearance(&displays, (5000, 500), edge), None);
        }
    }

    #[test]
    fn warp_point_uses_outer_display_on_that_edge() {
        let displays = two_displays();
        assert_eq!(warp_point(&displays, Edge::Left, 500), Some((-1912, 500)));
        assert_eq!(warp_point(&displays, Edge::Right, 500), Some((1911, 500)));
        // Outside the vertical range gets clamped onto the display.
        assert_eq!(warp_point(&displays, Edge::Left, -50), Some((-1912, 0)));
        assert_eq!(warp_point(&displays, Edge::Top, 300), Some((300, 8)));
        assert_eq!(
            warp_point(&displays, Edge::Bottom, 2000),
            Some((1919, 1071))
        );
        assert_eq!(warp_point(&[], Edge::Left, 0), None);
    }

    #[test]
    fn viewer_placement_sits_near_the_barrier_edge() {
        let displays = one_display();
        let placed = viewer_placement(&displays, Edge::Left, 800, 600, (100, 540)).unwrap();
        assert_eq!(placed, (16, 240, 800, 600));
        let placed = viewer_placement(&displays, Edge::Right, 800, 600, (100, 100)).unwrap();
        assert_eq!(placed, (1920 - 800 - 16, 16, 800, 600));
        let placed = viewer_placement(&displays, Edge::Top, 800, 600, (1800, 100)).unwrap();
        assert_eq!(placed, (1920 - 800 - 16, 16, 800, 600));
        // Oversized windows are clamped to fit with a margin.
        let placed = viewer_placement(&displays, Edge::Left, 5000, 4000, (100, 540)).unwrap();
        assert_eq!(placed, (16, 16, 1888, 1048));
        assert_eq!(viewer_placement(&[], Edge::Left, 800, 600, (0, 0)), None);
    }

    #[test]
    fn vertical_fraction_and_return_position_round_trip() {
        let displays = one_display();
        let middle = vertical_fraction(&displays, (500, 540));
        assert!(middle.abs_diff(32768) < 200, "middle was {middle}");
        assert_eq!(vertical_fraction(&displays, (500, 0)), 0);
        assert_eq!(vertical_fraction(&displays, (500, 2000)), u16::MAX);

        let (x, y) = returned_window_position(&displays, Edge::Right, 800, 600, middle).unwrap();
        assert_eq!(x, 1920 - 800 - 16);
        assert!((y - (1080 - 600) / 2).abs() <= 2, "y was {y}");
        let (x, y) = returned_window_position(&displays, Edge::Left, 800, 600, 0).unwrap();
        assert_eq!((x, y), (16, 16));
        let (x, _) = returned_window_position(&displays, Edge::Right, 800, 600, 0).unwrap();
        assert_eq!(x, 1920 - 800 - 16);
        assert_eq!(
            returned_window_position(&[], Edge::Right, 800, 600, 0),
            None
        );
    }

    fn roundtrip(message: DeskMessage) {
        let bytes = message.encode().expect("encode");
        assert!(bytes.len() <= MAX_DESK_MESSAGE);
        let decoded = DeskMessage::decode(&bytes).expect("decode");
        assert_eq!(decoded, message);
    }

    #[test]
    fn messages_round_trip() {
        roundtrip(DeskMessage::Hello {
            version: DESK_PROTOCOL_VERSION,
            name: "cronner-pc".into(),
        });
        roundtrip(DeskMessage::Welcome {
            version: DESK_PROTOCOL_VERSION,
            edge: Edge::Left,
            name: "Stue-PC".into(),
        });
        for edge in Edge::ALL {
            roundtrip(DeskMessage::Enter { edge });
        }
        roundtrip(DeskMessage::Leave);
        for input in [
            DeskInput::Move { dx: -3, dy: 120 },
            DeskInput::Move {
                dx: i16::MIN,
                dy: i16::MAX,
            },
            DeskInput::Button {
                button: DeskButton::Left,
                pressed: true,
            },
            DeskInput::Button {
                button: DeskButton::Forward,
                pressed: false,
            },
            DeskInput::Wheel {
                horizontal: -1,
                vertical: 120,
            },
            DeskInput::Key {
                scancode: 0x001E,
                pressed: true,
            },
            DeskInput::Key {
                scancode: 0xE01D,
                pressed: false,
            },
        ] {
            roundtrip(DeskMessage::Input(input));
        }
        roundtrip(DeskMessage::WindowEnter {
            title: "Notepad - notes.txt".into(),
            width: 1024,
            height: 768,
            port: 51000,
        });
        roundtrip(DeskMessage::WindowReturn { y: 40000 });
        roundtrip(DeskMessage::Ping);
        roundtrip(DeskMessage::Pong);
        roundtrip(DeskMessage::ApproveCode {
            code: "482 913".into(),
        });
        roundtrip(DeskMessage::ApprovalDenied);
        roundtrip(DeskMessage::Paired {
            code: "ABCD-EFGH-IJKL-MNOP".into(),
        });
        roundtrip(DeskMessage::Paired {
            code: "ABCD-EFGH-IJKL-MNOP-QRST-UVWX".into(),
        });
        roundtrip(DeskMessage::Version {
            app: "2027.1.4".into(),
        });
        // The paired code is normalized to display form and must be a real base32 code.
        let bytes = DeskMessage::Paired {
            code: "abcd efgh ijkl mnop".into(),
        }
        .encode()
        .unwrap();
        assert_eq!(
            DeskMessage::decode(&bytes).unwrap(),
            DeskMessage::Paired {
                code: "ABCD-EFGH-IJKL-MNOP".into()
            }
        );
        for code in [String::new(), "SHORT".into(), "1".repeat(40)] {
            assert!(
                DeskMessage::Paired { code }.encode().is_err(),
                "a paired code that is not a pairing code must be rejected"
            );
        }
    }

    #[test]
    fn approval_codes_are_validated() {
        for code in [
            String::new(),
            "bad\ncode".into(),
            "ABC 123".into(),
            "1".repeat(MAX_APPROVAL_CODE_LEN + 1),
        ] {
            assert!(
                DeskMessage::ApproveCode { code }.encode().is_err(),
                "an invalid approval code must be rejected"
            );
        }
        assert!(
            DeskMessage::ApproveCode {
                code: "482 913".into()
            }
            .encode()
            .is_ok()
        );
        let mut bytes = vec![TAG_APPROVE_CODE];
        put_text(&mut bytes, "ABC 123");
        assert!(
            DeskMessage::decode(&bytes).is_err(),
            "a decoded approval code with letters must be rejected"
        );
    }

    #[test]
    fn text_limits_are_enforced() {
        let long_name = "a".repeat(MAX_NAME_LEN + 1);
        assert!(
            DeskMessage::Hello {
                version: 1,
                name: long_name,
            }
            .encode()
            .is_err()
        );
        assert!(
            DeskMessage::Hello {
                version: 1,
                name: String::new(),
            }
            .encode()
            .is_err()
        );
        assert!(
            DeskMessage::Hello {
                version: 1,
                name: "bad\nname".into(),
            }
            .encode()
            .is_err()
        );
        let long_title = "t".repeat(MAX_TITLE_LEN + 1);
        assert!(
            DeskMessage::WindowEnter {
                title: long_title,
                width: 100,
                height: 100,
                port: 5000,
            }
            .encode()
            .is_err()
        );
        let danish = "Køkken-PC (æøå)";
        roundtrip(DeskMessage::Hello {
            version: 1,
            name: danish.into(),
        });
    }

    #[test]
    fn invalid_window_fields_are_rejected() {
        for (width, height, port) in [
            (0, 100, 5000),
            (100, 0, 5000),
            (100, 100, 0),
            (20_000, 100, 5000),
        ] {
            assert!(
                DeskMessage::WindowEnter {
                    title: "Window".into(),
                    width,
                    height,
                    port,
                }
                .encode()
                .is_err()
            );
        }
    }

    #[test]
    fn broken_messages_fail_to_decode() {
        assert!(DeskMessage::decode(&[]).is_err());
        assert!(DeskMessage::decode(&[99]).is_err());
        let oversized = vec![0u8; MAX_DESK_MESSAGE + 1];
        assert!(DeskMessage::decode(&oversized).is_err());

        let valid = DeskMessage::Enter { edge: Edge::Right }.encode().unwrap();
        assert!(DeskMessage::decode(&valid[..1]).is_err());
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(DeskMessage::decode(&trailing).is_err());

        // Unknown edge byte.
        assert!(DeskMessage::decode(&[TAG_ENTER, 9]).is_err());
        // Unknown input kind and button.
        assert!(DeskMessage::decode(&[TAG_INPUT, 9]).is_err());
        assert!(DeskMessage::decode(&[TAG_INPUT, 1, 9, 1]).is_err());
        // Invalid flag byte.
        assert!(DeskMessage::decode(&[TAG_INPUT, 1, 1, 2]).is_err());
        // Scan code with a high byte other than 0x00 or 0xE0.
        assert!(DeskMessage::decode(&[TAG_INPUT, 3, 0x12, 0x34, 1]).is_err());
        // Hello with a name length over the limit, and with invalid UTF-8.
        let mut hello = vec![TAG_HELLO, 0, 1];
        hello.extend_from_slice(&u16::try_from(MAX_NAME_LEN + 1).unwrap().to_be_bytes());
        hello.extend(std::iter::repeat_n(b'a', MAX_NAME_LEN + 1));
        assert!(DeskMessage::decode(&hello).is_err());
        assert!(DeskMessage::decode(&[TAG_HELLO, 0, 1, 0, 2, 0xFF, 0xFE]).is_err());
        // Window with zero port.
        let mut window = vec![TAG_WINDOW_ENTER];
        window.extend_from_slice(&2u16.to_be_bytes());
        window.extend_from_slice(b"ok");
        window.extend_from_slice(&100u32.to_be_bytes());
        window.extend_from_slice(&100u32.to_be_bytes());
        window.extend_from_slice(&0u16.to_be_bytes());
        assert!(DeskMessage::decode(&window).is_err());
    }

    #[test]
    fn clipboard_messages_round_trip() {
        for text in [
            "hello".to_owned(),
            "Hej med dig\nlinje 2\tog \"citat\" 🎉".to_owned(),
            "x".repeat(MAX_CLIPBOARD_LEN),
        ] {
            let message = DeskMessage::Clipboard { text };
            let bytes = message.encode().expect("encode");
            assert!(bytes.len() <= MAX_CLIPBOARD_MESSAGE);
            assert!(bytes.len() <= 5 + MAX_CLIPBOARD_LEN);
            assert_eq!(DeskMessage::decode(&bytes).expect("decode"), message);
        }
    }

    #[test]
    fn clipboard_messages_are_validated() {
        // Too long for the link, empty, or with a NUL.
        for text in [
            "x".repeat(MAX_CLIPBOARD_LEN + 1),
            String::new(),
            "a\0b".to_owned(),
        ] {
            assert!(DeskMessage::Clipboard { text }.encode().is_err());
        }
        // Only clipboard messages may exceed the normal 1024-byte message limit.
        let long = DeskMessage::Clipboard {
            text: "y".repeat(MAX_CLIPBOARD_LEN),
        }
        .encode()
        .expect("encode");
        let mut oversized = long.clone();
        oversized.push(0);
        assert!(DeskMessage::decode(&oversized).is_err());
        let mut hello = vec![TAG_HELLO, 0, 2, 0, 1];
        hello.resize(MAX_DESK_MESSAGE + 1, b'a');
        assert!(DeskMessage::decode(&hello).is_err());
        // Declared length zero, over the limit, or longer than the message; invalid UTF-8.
        assert!(DeskMessage::decode(&[TAG_CLIPBOARD, 0, 0, 0, 0]).is_err());
        let mut too_long = vec![TAG_CLIPBOARD];
        too_long.extend_from_slice(&u32::try_from(MAX_CLIPBOARD_LEN + 1).unwrap().to_be_bytes());
        too_long.resize(5 + MAX_CLIPBOARD_LEN + 1, b'a');
        assert!(DeskMessage::decode(&too_long).is_err());
        assert!(DeskMessage::decode(&[TAG_CLIPBOARD, 0, 0, 0, 5, b'a']).is_err());
        assert!(DeskMessage::decode(&[TAG_CLIPBOARD, 0, 0, 0, 2, 0xFF, 0xFE]).is_err());
        let mut nul = vec![TAG_CLIPBOARD];
        nul.extend_from_slice(&3u32.to_be_bytes());
        nul.extend_from_slice(b"a\0b");
        assert!(DeskMessage::decode(&nul).is_err());
        // Trailing bytes are rejected for clipboard messages too.
        let mut trailing = [TAG_CLIPBOARD, 0, 0, 0, 1].to_vec();
        trailing.push(b'a');
        trailing.push(b'b');
        assert!(DeskMessage::decode(&trailing).is_err());
    }

    #[test]
    fn audio_messages_round_trip() {
        for (sample_rate, channels, bits) in [(8_000, 1, 16), (48_000, 2, 16), (192_000, 2, 16)] {
            let message = DeskMessage::AudioFormat {
                sample_rate,
                channels,
                bits,
            };
            let bytes = message.encode().expect("encode");
            assert!(bytes.len() <= MAX_DESK_MESSAGE);
            assert_eq!(DeskMessage::decode(&bytes).expect("decode"), message);
        }
        let mut reused = vec![0xEE; 128];
        for data in [
            vec![0u8; 4],
            vec![0x7F, 0x80, 0xFF, 0x00, 0x01, 0x02],
            vec![0xA5; MAX_AUDIO_CHUNK],
        ] {
            let message = DeskMessage::AudioChunk { data: data.clone() };
            let bytes = message.encode().expect("encode");
            assert!(bytes.len() <= MAX_AUDIO_MESSAGE);
            assert_eq!(DeskMessage::decode(&bytes).expect("decode"), message);
            message.encode_into(&mut reused).expect("encode into");
            assert_eq!(reused, bytes);
            DeskMessage::encode_audio_chunk_into(&data, &mut reused).expect("audio chunk into");
            assert_eq!(reused, bytes);
        }
        assert!(DeskMessage::encode_audio_chunk_into(&[], &mut reused).is_err());
        assert!(
            DeskMessage::encode_audio_chunk_into(&vec![0; MAX_AUDIO_CHUNK + 1], &mut reused)
                .is_err()
        );
        // A failed encode leaves a cleared buffer, not old bytes.
        assert!(reused.is_empty());
    }

    #[test]
    fn audio_messages_are_validated() {
        // Invalid sample formats are rejected in both directions.
        for (sample_rate, channels, bits) in [
            (7_999, 2, 16),
            (192_001, 2, 16),
            (48_000, 0, 16),
            (48_000, 3, 16),
            (48_000, 2, 8),
            (48_000, 2, 24),
        ] {
            let message = DeskMessage::AudioFormat {
                sample_rate,
                channels,
                bits,
            };
            assert!(message.encode().is_err());
            let mut raw = vec![TAG_AUDIO_FORMAT];
            raw.extend_from_slice(&sample_rate.to_be_bytes());
            raw.push(channels);
            raw.push(bits);
            assert!(DeskMessage::decode(&raw).is_err());
        }
        // Only audio chunk messages may exceed the normal 1024-byte message limit.
        let mut oversized = DeskMessage::AudioChunk {
            data: vec![0; MAX_AUDIO_CHUNK],
        }
        .encode()
        .expect("encode");
        oversized.push(0);
        assert!(DeskMessage::decode(&oversized).is_err());
        // Empty chunks and chunks over the limit are rejected.
        assert!(
            DeskMessage::AudioChunk { data: Vec::new() }
                .encode()
                .is_err()
        );
        assert!(
            DeskMessage::AudioChunk {
                data: vec![0; MAX_AUDIO_CHUNK + 1],
            }
            .encode()
            .is_err()
        );
        // Declared length zero, over the limit, or longer than the message.
        assert!(DeskMessage::decode(&[TAG_AUDIO_CHUNK, 0, 0, 0, 0]).is_err());
        let mut too_long = vec![TAG_AUDIO_CHUNK];
        too_long.extend_from_slice(&u32::try_from(MAX_AUDIO_CHUNK + 1).unwrap().to_be_bytes());
        too_long.resize(5 + MAX_AUDIO_CHUNK + 1, 0);
        assert!(DeskMessage::decode(&too_long).is_err());
        assert!(DeskMessage::decode(&[TAG_AUDIO_CHUNK, 0, 0, 0, 5, 0]).is_err());
    }

    #[test]
    fn version_message_is_validated() {
        for app in [
            String::new(),
            "v".repeat(MAX_VERSION_LEN + 1),
            "bad\nversion".into(),
            "   ".into(),
        ] {
            assert!(DeskMessage::Version { app }.encode().is_err());
        }
        let bytes = DeskMessage::Version {
            app: "2027.1.4".into(),
        }
        .encode()
        .expect("encode");
        assert_eq!(bytes[0], TAG_VERSION);
        assert_eq!(
            DeskMessage::decode(&bytes).unwrap(),
            DeskMessage::Version {
                app: "2027.1.4".into()
            }
        );
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(DeskMessage::decode(&trailing).is_err());
        let mut long = vec![TAG_VERSION];
        long.extend_from_slice(&u16::try_from(MAX_VERSION_LEN + 1).unwrap().to_be_bytes());
        long.extend(std::iter::repeat_n(b'a', MAX_VERSION_LEN + 1));
        assert!(DeskMessage::decode(&long).is_err());
        let mut control = vec![TAG_VERSION];
        control.extend_from_slice(&2u16.to_be_bytes());
        control.extend_from_slice(b"a\n");
        assert!(DeskMessage::decode(&control).is_err());
        // Trailing bytes are also rejected for clipboard messages.
        let mut clipboard = DeskMessage::Clipboard { text: "x".into() }
            .encode()
            .unwrap();
        clipboard.push(0);
        assert!(DeskMessage::decode(&clipboard).is_err());
    }

    #[test]
    fn clipboard_tracker_sends_new_text_once_and_suppresses_echoes() {
        let mut tracker = ClipboardTracker::new(10);
        // Nothing already on the clipboard at connect time is sent.
        assert!(!tracker.seq_changed(10));
        assert_eq!(tracker.local_change(10, Some("old")), None);
        // A new local copy is sent once.
        assert!(tracker.seq_changed(11));
        assert_eq!(
            tracker.local_change(11, Some("hello")),
            Some("hello".into())
        );
        assert!(!tracker.seq_changed(11));
        // The same text again (new sequence) is not sent a second time.
        assert_eq!(tracker.local_change(12, Some("hello")), None);
        // Text from the other PC is written locally and must not bounce back.
        tracker.applied_remote(13, "from B");
        assert!(!tracker.seq_changed(13));
        assert_eq!(tracker.local_change(13, Some("from B")), None);
        // A different local copy after that is sent.
        assert_eq!(
            tracker.local_change(14, Some("new local")),
            Some("new local".into())
        );
        // Copying a non-text item (image, files) resets the memory, so the same text copied
        // again later is sent again.
        assert_eq!(tracker.local_change(15, None), None);
        assert_eq!(
            tracker.local_change(16, Some("new local")),
            Some("new local".into())
        );
    }

    #[test]
    fn clipboard_tracker_does_not_echo_between_two_sides() {
        let mut a = ClipboardTracker::new(0);
        let mut b = ClipboardTracker::new(0);
        // A copies text: B applies it, then B's poll sees the written sequence and sends nothing.
        let sent = a.local_change(1, Some("fra A")).expect("A sends");
        b.applied_remote(1, &sent);
        assert!(!b.seq_changed(1));
        assert_eq!(b.local_change(1, Some("fra A")), None);
        assert!(!a.seq_changed(1));
        // B copies text: A applies it, no echo on either side.
        let sent = b.local_change(2, Some("fra B")).expect("B sends");
        a.applied_remote(2, &sent);
        assert_eq!(a.local_change(2, Some("fra B")), None);
        assert!(!a.seq_changed(2));
        assert!(!b.seq_changed(2));
    }

    #[test]
    fn mouse_motion_scales_between_dpi_and_keeps_remainders() {
        // At 100% scaling physical and logical pixels are the same.
        let mut remainder = 0;
        assert_eq!(scale_to_logical(5, 96, &mut remainder), 5);
        assert_eq!(scale_to_logical(-3, 96, &mut remainder), -3);
        assert_eq!(remainder, 0);
        // At 150% scaling three 1-pixel motions become two logical pixels.
        let mut remainder = 0;
        let steps: Vec<i32> = (0..3)
            .map(|_| scale_to_logical(1, 144, &mut remainder))
            .collect();
        assert_eq!(steps, vec![0, 1, 1]);
        assert_eq!(remainder, 0);
        // Negative motion is symmetric.
        let mut remainder = 0;
        let steps: Vec<i32> = (0..3)
            .map(|_| scale_to_logical(-1, 144, &mut remainder))
            .collect();
        assert_eq!(steps, vec![0, -1, -1]);
        assert_eq!(remainder, 0);
        // At 200% scaling two physical pixels become one logical pixel.
        let mut remainder = 0;
        assert_eq!(scale_to_logical(1, 192, &mut remainder), 0);
        assert_eq!(scale_to_logical(1, 192, &mut remainder), 1);
        assert_eq!(remainder, 0);
        // A display below 100% scaling makes logical pixels larger than physical ones.
        let mut remainder = 0;
        assert_eq!(scale_to_logical(3, 72, &mut remainder), 4);
        assert_eq!(remainder, 0);
    }

    #[test]
    fn absolute_cursor_follows_logical_motion_and_clamps_at_edges() {
        // 100% scaling: 1 logical pixel is 1 physical pixel.
        let bounds = (0, 0, 1920, 1080);
        let mut cursor_q = (100 * 96, 200 * 96);
        assert_eq!(
            logical_motion_step(&mut cursor_q, 10, -5, 96, bounds),
            (110, 195)
        );
        // 150% scaling: four single logical-pixel steps give six physical pixels in total,
        // and the .5 pixels are spread over the steps instead of being dropped.
        let mut cursor_q = (0, 0);
        let positions: Vec<i32> = (0..4)
            .map(|_| logical_motion_step(&mut cursor_q, 1, 0, 144, bounds).0)
            .collect();
        assert_eq!(positions, vec![2, 3, 5, 6]);
        // Clamping at the last pixel and at a negative left edge; reversing moves at once.
        let mut cursor_q = (1919 * 96, 1079 * 96);
        assert_eq!(
            logical_motion_step(&mut cursor_q, 20, 20, 96, bounds),
            (1919, 1079)
        );
        assert_eq!(
            logical_motion_step(&mut cursor_q, -1, -1, 96, bounds),
            (1918, 1078)
        );
        let multi = (-1920, 0, 3840, 1080);
        let mut cursor_q = (-1915 * 96, 540 * 96);
        assert_eq!(
            logical_motion_step(&mut cursor_q, -20, 0, 96, multi),
            (-1920, 540)
        );
        assert_eq!(logical_motion_step(&mut cursor_q, 1, 0, 96, multi).0, -1919);
    }

    #[test]
    fn fit_boxes_fits_and_centers_its_boxes() {
        let tiles = fit_boxes((0, 0, 704, 336), &[(0, 0, 1920, 1080)], 28);
        assert_eq!(tiles.len(), 1);
        let (x, y, w, h) = tiles[0];
        assert!((w - 498).abs() <= 1 && (h - 280).abs() <= 1, "{w}x{h}");
        assert!((x - (704 - w) / 2).abs() <= 1);
        assert!((y - (336 - h) / 2).abs() <= 1);
        assert!(fit_boxes((0, 0, 100, 100), &[], 10).is_empty());
    }

    #[test]
    fn boxes_bounds_covers_every_box() {
        assert_eq!(boxes_bounds(&[]), (0, 0, 0, 0));
        assert_eq!(
            boxes_bounds(&[(10, 20, 30, 40), (-5, 0, 20, 10)]),
            (-5, 0, 45, 60)
        );
    }

    #[test]
    fn desk_diagram_puts_the_other_pc_beside_the_shared_edge() {
        let area = (246, 152, 668, 196);
        let pad = 18;
        let screens = [(0, 0, 1920, 1080)];
        let right = desk_diagram(area, &screens, Edge::Right, pad);
        let left = desk_diagram(area, &screens, Edge::Left, pad);
        let top = desk_diagram(area, &screens, Edge::Top, pad);
        let bottom = desk_diagram(area, &screens, Edge::Bottom, pad);
        let (sx, sy, sw, sh) = right.screens[0];
        let (ox, oy, _, oh) = right.other;
        assert!(ox > sx + sw, "the other PC must be to the right of this PC");
        assert!(
            (oy + oh / 2 - (sy + sh / 2)).abs() <= 1,
            "the other PC is centered on the shared side"
        );
        assert!(left.other.0 + left.other.2 < left.screens[0].0);
        assert!(top.other.1 + top.other.3 < top.screens[0].1);
        assert!(bottom.other.1 > bottom.screens[0].1 + bottom.screens[0].3);
        assert!(
            (top.other.0 + top.other.2 / 2 - (top.screens[0].0 + top.screens[0].2 / 2)).abs() <= 1
        );
        // Everything stays inside the panel with the pad margin.
        for diagram in [&right, &left, &top, &bottom] {
            for &(x, y, w, h) in diagram
                .screens
                .iter()
                .chain(std::iter::once(&diagram.other))
            {
                assert!(x >= area.0 + pad - 1 && y >= area.1 + pad - 1, "{x},{y}");
                assert!(x + w <= area.0 + area.2 - pad + 1, "{x}+{w}");
                assert!(y + h <= area.1 + area.3 - pad + 1, "{y}+{h}");
                assert!(w >= 1 && h >= 1);
            }
        }
    }

    #[test]
    fn desk_diagram_keeps_multiple_monitors_as_one_desktop() {
        let area = (246, 152, 668, 196);
        let pad = 18;
        let screens = [(0, 0, 1920, 1080), (1920, 0, 1920, 1080)];
        let diagram = desk_diagram(area, &screens, Edge::Right, pad);
        assert_eq!(diagram.screens.len(), 2);
        let (ax, ay, aw, ah) = diagram.screens[0];
        let (bx, by, bw, bh) = diagram.screens[1];
        assert!(ax < bx, "monitors keep their left-to-right order");
        assert_eq!(ay, by);
        assert_eq!(ah, bh);
        assert!(bx >= ax + aw - 1);
        // The other PC sits beside the whole desktop, not beside the first monitor.
        assert!(diagram.other.0 > bx + bw);
        // Without display information the diagram still shows one screen and the other PC.
        let fallback = desk_diagram(area, &[], Edge::Left, pad);
        assert_eq!(fallback.screens.len(), 1);
        assert!(fallback.other.0 + fallback.other.2 < fallback.screens[0].0);
    }

    #[test]
    fn nearest_edge_follows_the_side_the_pointer_is_on() {
        // This PC's screens in the diagram, 284 x 160 at (288, 170).
        let block = (288, 170, 284, 160);
        let (cx, cy) = (288 + 142, 170 + 80);
        let right_tile = (cx + 150, cy);
        let left_tile = (cx - 150, cy);
        let top_tile = (cx, cy - 150);
        let bottom_tile = (cx, cy + 150);
        // A pointer in the band beside or above/below this PC's screens picks that side.
        assert_eq!(nearest_edge(block, right_tile, (cx + 300, cy)), Edge::Right);
        assert_eq!(nearest_edge(block, right_tile, (cx - 300, cy)), Edge::Left);
        assert_eq!(nearest_edge(block, right_tile, (cx, cy - 200)), Edge::Top);
        assert_eq!(
            nearest_edge(block, right_tile, (cx, cy + 200)),
            Edge::Bottom
        );
        // Dragging the resting screen straight up, down, left or right picks that side, also
        // when the screen rests beside this PC and the pointer stays in a corner region.
        assert_eq!(
            nearest_edge(block, right_tile, (cx + 150, cy - 140)),
            Edge::Top
        );
        assert_eq!(
            nearest_edge(block, right_tile, (cx + 150, cy + 140)),
            Edge::Bottom
        );
        assert_eq!(
            nearest_edge(block, left_tile, (cx - 150, cy - 140)),
            Edge::Top
        );
        assert_eq!(
            nearest_edge(block, left_tile, (cx - 150, cy + 140)),
            Edge::Bottom
        );
        assert_eq!(
            nearest_edge(block, top_tile, (cx + 150, cy - 150)),
            Edge::Right
        );
        assert_eq!(
            nearest_edge(block, top_tile, (cx - 150, cy - 150)),
            Edge::Left
        );
        assert_eq!(
            nearest_edge(block, bottom_tile, (cx + 150, cy + 150)),
            Edge::Right
        );
        // Dropping the screen at its resting place keeps its side for every edge.
        assert_eq!(nearest_edge(block, right_tile, right_tile), Edge::Right);
        assert_eq!(nearest_edge(block, left_tile, left_tile), Edge::Left);
        assert_eq!(nearest_edge(block, top_tile, top_tile), Edge::Top);
        assert_eq!(nearest_edge(block, bottom_tile, bottom_tile), Edge::Bottom);
        // Over this PC's screens the side with the largest offset from the center wins.
        assert_eq!(nearest_edge(block, right_tile, (cx + 100, cy)), Edge::Right);
        assert_eq!(nearest_edge(block, right_tile, (cx - 100, cy)), Edge::Left);
        assert_eq!(nearest_edge(block, right_tile, (cx, cy - 60)), Edge::Top);
        assert_eq!(nearest_edge(block, right_tile, (cx, cy + 60)), Edge::Bottom);
        assert_eq!(nearest_edge(block, right_tile, (cx, cy)), Edge::Right);
        // An empty block still gives a side and never panics.
        assert_eq!(nearest_edge((0, 0, 0, 0), (0, 0), (0, 0)), Edge::Right);
    }

    #[test]
    fn desk_diagram_handles_negative_monitor_coordinates_and_mixed_sizes() {
        let area = (246, 152, 668, 194);
        let pad = 18;
        // A main 1920 x 1080 screen with a smaller 1280 x 1024 screen to its left, as Windows
        // reports it with negative virtual-desktop coordinates.
        let screens = [(0, 0, 1920, 1080), (-1280, 0, 1280, 1024)];
        let diagram = desk_diagram(area, &screens, Edge::Left, pad);
        assert_eq!(diagram.screens.len(), 2);
        let (main, side) = (diagram.screens[0], diagram.screens[1]);
        // The second monitor ends at the left edge of the main one (within rounding) and is
        // shorter than it, with the tops aligned.
        assert!(side.0 < main.0);
        assert!((side.0 + side.2 - main.0).abs() <= 2, "{side:?} {main:?}");
        assert!(side.3 < main.3);
        assert_eq!(side.1, main.1);
        // The other PC sits left of the whole desktop, beside the leftmost monitor edge.
        assert!(diagram.other.0 + diagram.other.2 < side.0);
        for tile in [main, side, diagram.other] {
            assert!(tile.0 >= area.0 + pad - 1 && tile.1 >= area.1 + pad - 1);
            assert!(tile.0 + tile.2 <= area.0 + area.2 - pad + 1);
            assert!(tile.1 + tile.3 <= area.1 + area.3 - pad + 1);
        }
    }

    #[test]
    fn barrier_edge_is_only_the_outer_pixels() {
        let single = [DisplayRect::new(0, 0, 1920, 1080)];
        assert!(at_barrier_edge(&single, (0, 500), Edge::Left));
        assert!(at_barrier_edge(&single, (1919, 500), Edge::Right));
        assert!(at_barrier_edge(&single, (500, 0), Edge::Top));
        assert!(at_barrier_edge(&single, (500, 1079), Edge::Bottom));
        assert!(!at_barrier_edge(&single, (1, 500), Edge::Left));
        assert!(!at_barrier_edge(&single, (1918, 500), Edge::Right));
        assert!(!at_barrier_edge(&single, (500, 1), Edge::Top));
        assert!(!at_barrier_edge(&single, (500, 1078), Edge::Bottom));
        // The inner edge where two displays touch is not a barrier edge.
        let side_by_side = [
            DisplayRect::new(0, 0, 1920, 1080),
            DisplayRect::new(1920, 0, 1920, 1080),
        ];
        assert!(at_barrier_edge(&side_by_side, (0, 500), Edge::Left));
        assert!(at_barrier_edge(&side_by_side, (3839, 500), Edge::Right));
        assert!(!at_barrier_edge(&side_by_side, (1919, 500), Edge::Right));
        assert!(!at_barrier_edge(&side_by_side, (1920, 500), Edge::Left));
        assert!(!at_barrier_edge(&single, (1920, 500), Edge::Right));
        // Displays stacked vertically share their left and right edges; only the top of the
        // upper display and the bottom of the lower display are barrier edges.
        let stacked = [
            DisplayRect::new(0, 0, 1920, 1080),
            DisplayRect::new(0, 1080, 1920, 1080),
        ];
        assert!(at_barrier_edge(&stacked, (500, 0), Edge::Top));
        assert!(at_barrier_edge(&stacked, (500, 2159), Edge::Bottom));
        assert!(at_barrier_edge(&stacked, (0, 1500), Edge::Left));
        assert!(!at_barrier_edge(&stacked, (500, 1080), Edge::Top));
        assert!(!at_barrier_edge(&stacked, (500, 1079), Edge::Bottom));
    }

    #[test]
    fn handover_grace_ignores_motion_toward_the_edge_right_after_return() {
        assert!(!in_handover_grace(None));
        assert!(in_handover_grace(Some(Duration::ZERO)));
        assert!(in_handover_grace(Some(
            HANDOVER_GRACE - Duration::from_millis(1)
        )));
        assert!(!in_handover_grace(Some(HANDOVER_GRACE)));
        assert!(!in_handover_grace(Some(Duration::from_secs(1))));
        // Where the cursor is placed on return and whether a push past that point still crosses
        // the edge once the grace period is over.
        let displays = one_display();
        let point = return_point(&displays, (1920, 400), Edge::Right);
        assert_eq!(point, (1917, 400));
        let clamped = clamp_to_display(&displays, (1921, 400));
        assert_eq!(clamped, (1919, 400));
        assert_eq!(
            crossed_edge(clamped, (1922, 400), &displays),
            Some(Edge::Right),
            "a push that keeps going past the edge still crosses after the grace"
        );
    }

    /// A maximum-size clipboard message must pass through a real encrypted connection: one
    /// Noise message carries 65 519 plaintext bytes at most.
    #[test]
    fn max_clipboard_message_fits_one_noise_message() {
        use crate::pairing::psk_from_code;
        use crate::secure::SecureConnection;
        use std::net::{TcpListener, TcpStream};

        let message = DeskMessage::Clipboard {
            text: "z".repeat(MAX_CLIPBOARD_LEN),
        };
        let encoded = message.encode().expect("encode");
        assert_eq!(encoded.len(), MAX_CLIPBOARD_MESSAGE);

        let psk = psk_from_code("AAAA-AAAA-AAAA-AAAA-AAAA-AAAA").expect("psk");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("address");
        let server_psk = psk;
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut conn = SecureConnection::accept(stream, &server_psk).expect("handshake");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(bytes) = conn.poll_recv().expect("receive") {
                    return DeskMessage::decode(&bytes).expect("decode");
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the maximum clipboard message never arrived"
                );
            }
        });
        let stream = TcpStream::connect(addr).expect("connect");
        let mut client = SecureConnection::connect(stream, &psk).expect("handshake");
        client
            .send(&encoded)
            .expect("a maximum clipboard message fits one Noise message");
        assert_eq!(server.join().expect("server thread"), message);
    }
}
