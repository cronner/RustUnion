//! Wire format carried inside the encrypted window-stream connection.
//!
//! Every message is a small big-endian binary record. H.264 access units are split into chunks
//! that fit one Noise transport message (at most 60,000 bytes of payload plus header) and put
//! back together on the receiving side. The protocol is independent of TCP and stays versioned
//! through [`PROTOCOL_VERSION`] in [`StreamInfo`].

use std::time::{Duration, Instant};

use crate::pairing::{MAX_DISPLAY_LEN, display_code, normalize_code};
use thiserror::Error;

/// Version sent in [`StreamInfo`]. Version 4 adds [`Message::Paired`], sent when the host
/// approves a connection that had no pairing code. Version 5 adds app version exchange,
/// clipboard text, system audio and file transfer messages.
pub const PROTOCOL_VERSION: u16 = 5;
/// Default TCP port of the streaming host (and of the viewer profile address).
pub const DEFAULT_STREAM_PORT: u16 = 4252;
/// Largest computer name in a [`Message::ConnectRequest`], in bytes.
pub const MAX_NAME_LEN: usize = 64;
/// Largest approval code in a [`Message::ApproveCode`], in bytes.
pub const MAX_APPROVAL_CODE_LEN: usize = 16;
/// Largest H.264 payload in one [`VideoChunk`] (fits a Noise message with room to spare).
pub const MAX_CHUNK_DATA: usize = 60_000;
/// Largest app version string in bytes.
pub const MAX_VERSION_LEN: usize = 32;
/// Largest clipboard text in UTF-8 bytes, matching the desk protocol's clipboard limit.
pub const MAX_CLIPBOARD_LEN: usize = 65_000;
/// Largest file name in a [`Message::FileOffer`], in bytes.
pub const MAX_FILE_NAME_LEN: usize = 255;
/// Largest file size a [`Message::FileOffer`] may announce, in bytes (8 GiB).
pub const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024 * 1024;
/// Largest file payload in one [`Message::FileChunk`], in bytes.
pub const MAX_FILE_CHUNK: usize = 60_000;
/// Largest audio payload in one [`Message::AudioChunk`], in bytes.
pub const MAX_AUDIO_CHUNK: usize = 32_000;
/// Largest encoded stream message. The largest message is a full clipboard message: tag,
/// 2-byte length and [`MAX_CLIPBOARD_LEN`] bytes of text.
pub const MAX_MESSAGE_SIZE: usize = 1 + 2 + MAX_CLIPBOARD_LEN;

// A maximum-size message plus the fact that it fits the Noise transport's plaintext limit. It
// must fit in one Noise message, or [`crate::secure::SecureConnection::send`] would reject it
// and end the session.
const _: () = assert!(MAX_MESSAGE_SIZE + 16 <= crate::secure::MAX_NOISE_MESSAGE);
/// Largest access unit accepted from or sent to a peer.
pub const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;
/// Largest window title in bytes.
pub const MAX_TITLE_LEN: usize = 512;
/// Smallest coded width or height allowed by the H.264 encoder.
pub const MIN_DIMENSION: u16 = 16;
/// Largest coded width or height accepted by the pipeline.
pub const MAX_DIMENSION: u16 = 8192;
/// Frames per second must be in `1..=240`.
pub const MAX_FPS: u8 = 240;

/// How often each side sends a keepalive when it has nothing else to send.
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(2);
/// A peer that sends nothing for this long is treated as gone.
pub const PEER_TIMEOUT: Duration = Duration::from_secs(8);

const TAG_STREAM_INFO: u8 = 1;
const TAG_VIDEO_CHUNK: u8 = 2;
const TAG_REQUEST_KEYFRAME: u8 = 3;
const TAG_GOODBYE: u8 = 4;
const TAG_POINTER_MOVE: u8 = 5;
const TAG_POINTER_BUTTON: u8 = 6;
const TAG_POINTER_SCROLL: u8 = 7;
const TAG_KEY: u8 = 8;
const TAG_INPUT_RESET: u8 = 9;
const TAG_KEEP_ALIVE: u8 = 10;
const TAG_CONNECT_REQUEST: u8 = 11;
const TAG_APPROVE_CODE: u8 = 12;
const TAG_APPROVAL_DENIED: u8 = 13;
const TAG_PAIRED: u8 = 14;
const TAG_VERSION: u8 = 15;
const TAG_CLIPBOARD_TEXT: u8 = 16;
const TAG_AUDIO_FORMAT: u8 = 17;
const TAG_AUDIO_CHUNK: u8 = 18;
const TAG_FILE_OFFER: u8 = 19;
const TAG_FILE_CHUNK: u8 = 20;
const TAG_FILE_DONE: u8 = 21;
const TAG_FILE_ACK: u8 = 22;
const FLAG_KEYFRAME: u8 = 0x01;
const STREAM_FLAG_INPUT: u8 = 0x01;

/// Errors from encoding, decoding or reassembling protocol messages.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// The message ended before all fields were read.
    #[error("truncated message")]
    Truncated,
    /// Bytes were left over after the message.
    #[error("message has {0} trailing bytes")]
    TrailingBytes(usize),
    /// The one-byte message tag is unknown.
    #[error("unknown message tag {0}")]
    UnknownTag(u8),
    /// The peer speaks another protocol version.
    #[error("unsupported protocol version {0} (this build uses {PROTOCOL_VERSION})")]
    UnsupportedVersion(u16),
    /// The peer uses a codec this build does not know.
    #[error("unsupported codec id {0}")]
    UnsupportedCodec(u8),
    /// A field or flag has an invalid value.
    #[error("invalid protocol value: {0}")]
    Invalid(String),
    /// A frame payload is empty.
    #[error("video frame payload is empty")]
    EmptyFrame,
    /// A frame payload is larger than [`MAX_FRAME_SIZE`].
    #[error("video frame is {0} bytes (max {MAX_FRAME_SIZE})")]
    FrameTooLarge(usize),
    /// A chunk payload is larger than [`MAX_CHUNK_DATA`].
    #[error("video chunk is {0} bytes (max {MAX_CHUNK_DATA})")]
    ChunkTooLarge(usize),
    /// A chunk did not have the index that was expected next.
    #[error("expected chunk {expected}, got {got}")]
    UnexpectedChunk { expected: u16, got: u16 },
    /// Chunks of two frames were interleaved.
    #[error("chunk for frame {got} arrived while frame {expected} was incomplete")]
    InterleavedFrame { expected: u32, got: u32 },
    /// Chunks of one frame disagreed about its metadata.
    #[error("video chunk metadata changed within one frame")]
    InconsistentChunk,
    /// A message exceeds the transport's single-message limit.
    #[error("message is {0} bytes, too large for the transport")]
    MessageTooLarge(usize),
}

/// Video codecs understood by this protocol version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// H.264 Annex B access units (SPS/PPS before every IDR).
    H264,
}

impl Codec {
    fn to_u8(self) -> u8 {
        match self {
            Codec::H264 => 1,
        }
    }

    fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            1 => Ok(Codec::H264),
            other => Err(ProtocolError::UnsupportedCodec(other)),
        }
    }
}

/// Mouse buttons forwarded from the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MouseButton {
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

impl MouseButton {
    fn to_u8(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 3,
            MouseButton::Back => 4,
            MouseButton::Forward => 5,
        }
    }

    fn from_u8(value: u8) -> Result<Self, ProtocolError> {
        match value {
            1 => Ok(MouseButton::Left),
            2 => Ok(MouseButton::Right),
            3 => Ok(MouseButton::Middle),
            4 => Ok(MouseButton::Back),
            5 => Ok(MouseButton::Forward),
            other => Err(ProtocolError::Invalid(format!(
                "unknown mouse button {other}"
            ))),
        }
    }

    /// Lower-case name for logs and the input recorder.
    pub fn name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::Back => "back",
            MouseButton::Forward => "forward",
        }
    }
}

/// What the viewer needs to know before the first video frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    /// Codec of every following [`VideoChunk`].
    pub codec: Codec,
    /// Coded width in pixels (even, 16 to 8192).
    pub width: u16,
    /// Coded height in pixels (even, 16 to 8192).
    pub height: u16,
    /// Coded frame rate.
    pub fps: u8,
    /// Whether the host accepts remote mouse and keyboard input.
    pub input_enabled: bool,
    /// Title shown in the viewer window.
    pub title: String,
}

impl StreamInfo {
    /// Builds and validates stream information.
    pub fn new(
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        title: impl Into<String>,
    ) -> Result<Self, ProtocolError> {
        let width = u16::try_from(width)
            .map_err(|_| ProtocolError::Invalid(format!("width {width} out of range")))?;
        let height = u16::try_from(height)
            .map_err(|_| ProtocolError::Invalid(format!("height {height} out of range")))?;
        let fps = u8::try_from(fps)
            .map_err(|_| ProtocolError::Invalid(format!("fps {fps} out of range")))?;
        let info = StreamInfo {
            codec,
            width,
            height,
            fps,
            input_enabled: true,
            title: title.into(),
        };
        info.validate()?;
        Ok(info)
    }

    /// Sets whether the host accepts remote input (enabled for [`StreamInfo::new`]).
    pub fn with_input(mut self, input_enabled: bool) -> Self {
        self.input_enabled = input_enabled;
        self
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        if self.width < MIN_DIMENSION
            || self.height < MIN_DIMENSION
            || self.width > MAX_DIMENSION
            || self.height > MAX_DIMENSION
            || !self.width.is_multiple_of(2)
            || !self.height.is_multiple_of(2)
        {
            return Err(ProtocolError::Invalid(format!(
                "coded size {}x{} (even, {MIN_DIMENSION} to {MAX_DIMENSION})",
                self.width, self.height
            )));
        }
        if self.fps == 0 || self.fps > MAX_FPS {
            return Err(ProtocolError::Invalid(format!(
                "fps {} (1 to {MAX_FPS})",
                self.fps
            )));
        }
        if self.title.len() > MAX_TITLE_LEN {
            return Err(ProtocolError::Invalid(format!(
                "title is {} bytes (max {MAX_TITLE_LEN})",
                self.title.len()
            )));
        }
        Ok(())
    }
}

/// One piece of an H.264 access unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoChunk {
    /// Monotonic frame number. All chunks of one frame carry the same id.
    pub frame_id: u32,
    /// Zero-based index of this chunk within the frame.
    pub chunk_index: u16,
    /// Number of chunks in this frame.
    pub chunk_count: u16,
    /// True for an IDR access unit.
    pub keyframe: bool,
    /// Coded width in pixels.
    pub width: u16,
    /// Coded height in pixels.
    pub height: u16,
    /// Capture timestamp from the host's monotonic clock, in microseconds.
    pub capture_us: u64,
    /// Part of the Annex B access unit.
    pub data: Vec<u8>,
}

/// A complete decoded-on-the-wire frame assembled from [`VideoChunk`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletedFrame {
    /// Frame number from the host.
    pub frame_id: u32,
    /// True for an IDR access unit.
    pub keyframe: bool,
    /// Coded width in pixels.
    pub width: u16,
    /// Coded height in pixels.
    pub height: u16,
    /// Capture timestamp in microseconds.
    pub capture_us: u64,
    /// Complete Annex B access unit.
    pub data: Vec<u8>,
}

/// One protocol message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// Stream parameters; always the first message from host to viewer.
    StreamInfo(StreamInfo),
    /// Part of a video frame.
    VideoChunk(VideoChunk),
    /// Viewer asks the host for an IDR frame.
    RequestKeyframe,
    /// Clean end of the stream.
    Goodbye,
    /// Moves the host pointer to a position in the video, normalized to `0..=65535`.
    PointerMove {
        /// Horizontal position in the video.
        x: u16,
        /// Vertical position in the video.
        y: u16,
    },
    /// Presses or releases a mouse button at a normalized position in the video.
    PointerButton {
        /// Horizontal position in the video.
        x: u16,
        /// Vertical position in the video.
        y: u16,
        /// Button to press or release.
        button: MouseButton,
        /// True for press, false for release.
        pressed: bool,
    },
    /// Scrolls the wheel at a normalized position in the video. Values use Windows wheel units
    /// (120 per notch); positive vertical scrolls up.
    PointerScroll {
        /// Horizontal position in the video.
        x: u16,
        /// Vertical position in the video.
        y: u16,
        /// Horizontal wheel delta.
        horizontal: i16,
        /// Vertical wheel delta.
        vertical: i16,
    },
    /// Presses or releases a key, identified by a Windows set-1 scan code. Extended keys use
    /// `0xE0` in the high byte (for example `0xE04B` for Left Arrow).
    Key {
        /// Scan code.
        scancode: u16,
        /// True for press, false for release.
        pressed: bool,
    },
    /// Releases every key and mouse button the viewer may have left pressed.
    InputReset,
    /// Keeps the connection alive when there is no video or input to send.
    KeepAlive,
    /// Viewer to host, before anything else: the computer name shown on the host's approval
    /// prompt.
    ConnectRequest {
        /// Name of the viewing PC.
        name: String,
    },
    /// Host to viewer while the user on the host has not answered the approval prompt: the
    /// short code shown on both PCs.
    ApproveCode {
        /// Code in display form, for example `482 913`.
        code: String,
    },
    /// Host to viewer: the user on the host denied the connection.
    ApprovalDenied,
    /// Host to viewer after approving a first-contact connection: the host's pairing code in
    /// display form, so the viewer can save it and reconnect without another approval.
    Paired {
        /// Pairing code in display form, for example `ABCD-EFGH-IJKL-MNOP`.
        code: String,
    },
    /// Either direction: app version, for example `2027.1.3`.
    Version {
        /// Version string, 1 to [`MAX_VERSION_LEN`] printable UTF-8 bytes.
        app: String,
    },
    /// Either direction: plain Unicode text copied on one PC, for the other PC's clipboard.
    ClipboardText {
        /// Copied text, 1 to [`MAX_CLIPBOARD_LEN`] UTF-8 bytes, without NUL characters.
        text: String,
    },
    /// Host to viewer: sample format of the [`Message::AudioChunk`] messages that follow.
    AudioFormat {
        /// Sample rate in Hz, `8_000..=192_000`.
        sample_rate: u32,
        /// Channel count, `1..=2`.
        channels: u8,
        /// Bits per sample; only 16 (signed little-endian PCM) is supported.
        bits: u8,
    },
    /// Host to viewer: part of the host's system audio as signed 16-bit little-endian PCM.
    AudioChunk {
        /// PCM bytes, 1 to [`MAX_AUDIO_CHUNK`] bytes.
        data: Vec<u8>,
    },
    /// Sender to receiver: a file is about to be sent under this id.
    FileOffer {
        /// File transfer id chosen by the sender.
        id: u32,
        /// File name, 1 to [`MAX_FILE_NAME_LEN`] bytes, without NUL characters.
        name: String,
        /// File size in bytes, at most [`MAX_FILE_SIZE`].
        size: u64,
    },
    /// Part of an offered file.
    FileChunk {
        /// File transfer id from the [`Message::FileOffer`].
        id: u32,
        /// File bytes, 1 to [`MAX_FILE_CHUNK`] bytes.
        data: Vec<u8>,
    },
    /// Sender to receiver: all bytes of the offered file have been sent.
    FileDone {
        /// File transfer id from the [`Message::FileOffer`].
        id: u32,
    },
    /// Receiver to sender: the file was saved (`ok`) or refused/failed.
    FileAck {
        /// File transfer id from the [`Message::FileOffer`].
        id: u32,
        /// True when the receiver saved the whole file.
        ok: bool,
    },
}

/// True for a set-1 scan code this protocol can carry: a non-zero low byte and a high byte of
/// `0x00` or `0xE0` (extended).
fn valid_scancode(scancode: u16) -> bool {
    let low = scancode & 0xff;
    let high = scancode >> 8;
    low != 0 && (high == 0 || high == 0xE0)
}

fn put_i16(out: &mut Vec<u8>, value: i16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_flag(out: &mut Vec<u8>, value: bool) {
    out.push(u8::from(value));
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self.pos.checked_add(n).ok_or(ProtocolError::Truncated)?;
        if end > self.bytes.len() {
            return Err(ProtocolError::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        let bytes = self.take(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn finish(&self) -> Result<(), ProtocolError> {
        let left = self.bytes.len().saturating_sub(self.pos);
        if left != 0 {
            return Err(ProtocolError::TrailingBytes(left));
        }
        Ok(())
    }
}

fn validate_video_chunk(chunk: &VideoChunk) -> Result<(), ProtocolError> {
    validate_video_chunk_fields(
        chunk.chunk_count,
        chunk.chunk_index,
        chunk.width,
        chunk.height,
        chunk.data.len(),
    )
}

fn validate_video_chunk_fields(
    chunk_count: u16,
    chunk_index: u16,
    width: u16,
    height: u16,
    data_len: usize,
) -> Result<(), ProtocolError> {
    if chunk_count == 0 {
        return Err(ProtocolError::Invalid("chunk_count is 0".into()));
    }
    if chunk_index >= chunk_count {
        return Err(ProtocolError::Invalid(format!(
            "chunk index {chunk_index} is not below chunk count {chunk_count}"
        )));
    }
    let max_chunks = MAX_FRAME_SIZE.div_ceil(MAX_CHUNK_DATA);
    if usize::from(chunk_count) > max_chunks {
        return Err(ProtocolError::Invalid(format!(
            "chunk count {chunk_count} exceeds {max_chunks}"
        )));
    }
    if data_len == 0 {
        return Err(ProtocolError::EmptyFrame);
    }
    if data_len > MAX_CHUNK_DATA {
        return Err(ProtocolError::ChunkTooLarge(data_len));
    }
    let dimensions_ok =
        |v: u16| (MIN_DIMENSION..=MAX_DIMENSION).contains(&v) && v.is_multiple_of(2);
    if !dimensions_ok(width) || !dimensions_ok(height) {
        return Err(ProtocolError::Invalid(format!(
            "frame size {width}x{height}"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_video_chunk(
    out: &mut Vec<u8>,
    frame_id: u32,
    chunk_index: u16,
    chunk_count: u16,
    keyframe: bool,
    width: u16,
    height: u16,
    capture_us: u64,
    data: &[u8],
) -> Result<(), ProtocolError> {
    let len = u16::try_from(data.len()).map_err(|_| ProtocolError::ChunkTooLarge(data.len()))?;
    out.reserve(1 + 4 + 2 + 2 + 1 + 2 + 2 + 8 + 2 + data.len());
    out.push(TAG_VIDEO_CHUNK);
    put_u32(out, frame_id);
    put_u16(out, chunk_index);
    put_u16(out, chunk_count);
    out.push(if keyframe { FLAG_KEYFRAME } else { 0 });
    put_u16(out, width);
    put_u16(out, height);
    put_u64(out, capture_us);
    put_u16(out, len);
    out.extend_from_slice(data);
    Ok(())
}

/// Encodes one message. The result fits a single Noise transport message.
pub fn encode_message(message: &Message) -> Result<Vec<u8>, ProtocolError> {
    let mut out = Vec::new();
    encode_message_into(message, &mut out)?;
    Ok(out)
}

/// Encodes one message into `out`, replacing its previous contents. The buffer can be reused
/// between messages so repeated sends do not allocate a new `Vec` each time.
pub fn encode_message_into(message: &Message, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    out.clear();
    match message {
        Message::StreamInfo(info) => {
            info.validate()?;
            let title = info.title.as_bytes();
            let len = u16::try_from(title.len())
                .map_err(|_| ProtocolError::Invalid("title too long".into()))?;
            out.push(TAG_STREAM_INFO);
            put_u16(out, PROTOCOL_VERSION);
            out.push(info.codec.to_u8());
            put_u16(out, info.width);
            put_u16(out, info.height);
            out.push(info.fps);
            out.push(if info.input_enabled {
                STREAM_FLAG_INPUT
            } else {
                0
            });
            put_u16(out, len);
            out.extend_from_slice(title);
        }
        Message::VideoChunk(chunk) => {
            validate_video_chunk(chunk)?;
            write_video_chunk(
                out,
                chunk.frame_id,
                chunk.chunk_index,
                chunk.chunk_count,
                chunk.keyframe,
                chunk.width,
                chunk.height,
                chunk.capture_us,
                &chunk.data,
            )?;
        }
        Message::RequestKeyframe => out.push(TAG_REQUEST_KEYFRAME),
        Message::Goodbye => out.push(TAG_GOODBYE),
        Message::PointerMove { x, y } => {
            out.push(TAG_POINTER_MOVE);
            put_u16(out, *x);
            put_u16(out, *y);
        }
        Message::PointerButton {
            x,
            y,
            button,
            pressed,
        } => {
            out.push(TAG_POINTER_BUTTON);
            put_u16(out, *x);
            put_u16(out, *y);
            out.push(button.to_u8());
            put_flag(out, *pressed);
        }
        Message::PointerScroll {
            x,
            y,
            horizontal,
            vertical,
        } => {
            out.push(TAG_POINTER_SCROLL);
            put_u16(out, *x);
            put_u16(out, *y);
            put_i16(out, *horizontal);
            put_i16(out, *vertical);
        }
        Message::Key { scancode, pressed } => {
            if !valid_scancode(*scancode) {
                return Err(ProtocolError::Invalid(format!(
                    "scan code 0x{scancode:04x}"
                )));
            }
            out.push(TAG_KEY);
            put_u16(out, *scancode);
            put_flag(out, *pressed);
        }
        Message::InputReset => out.push(TAG_INPUT_RESET),
        Message::KeepAlive => out.push(TAG_KEEP_ALIVE),
        Message::ConnectRequest { name } => {
            valid_name(name)?;
            out.push(TAG_CONNECT_REQUEST);
            put_u16(out, name.len() as u16);
            out.extend_from_slice(name.as_bytes());
        }
        Message::ApproveCode { code } => {
            valid_approval_code(code)?;
            out.push(TAG_APPROVE_CODE);
            put_u16(out, code.len() as u16);
            out.extend_from_slice(code.as_bytes());
        }
        Message::ApprovalDenied => out.push(TAG_APPROVAL_DENIED),
        Message::Paired { code } => {
            let display = valid_pairing_code(code)?;
            out.push(TAG_PAIRED);
            put_u16(out, display.len() as u16);
            out.extend_from_slice(display.as_bytes());
        }
        Message::Version { app } => {
            valid_version(app)?;
            out.push(TAG_VERSION);
            put_u16(out, app.len() as u16);
            out.extend_from_slice(app.as_bytes());
        }
        Message::ClipboardText { text } => {
            valid_clipboard(text)?;
            out.push(TAG_CLIPBOARD_TEXT);
            put_u16(out, text.len() as u16);
            out.extend_from_slice(text.as_bytes());
        }
        Message::AudioFormat {
            sample_rate,
            channels,
            bits,
        } => {
            valid_audio_format(*sample_rate, *channels, *bits)?;
            out.push(TAG_AUDIO_FORMAT);
            put_u32(out, *sample_rate);
            out.push(*channels);
            out.push(*bits);
        }
        Message::AudioChunk { data } => {
            valid_audio_chunk(data)?;
            write_audio_chunk(out, data);
        }
        Message::FileOffer { id, name, size } => {
            valid_file_offer(name, *size)?;
            out.push(TAG_FILE_OFFER);
            put_u32(out, *id);
            put_u64(out, *size);
            put_u16(out, name.len() as u16);
            out.extend_from_slice(name.as_bytes());
        }
        Message::FileChunk { id, data } => {
            valid_file_chunk(data)?;
            out.push(TAG_FILE_CHUNK);
            put_u32(out, *id);
            put_u16(out, data.len() as u16);
            out.extend_from_slice(data);
        }
        Message::FileDone { id } => {
            out.push(TAG_FILE_DONE);
            put_u32(out, *id);
        }
        Message::FileAck { id, ok } => {
            out.push(TAG_FILE_ACK);
            put_u32(out, *id);
            put_flag(out, *ok);
        }
    }
    if out.len() > MAX_MESSAGE_SIZE {
        return Err(ProtocolError::MessageTooLarge(out.len()));
    }
    Ok(())
}

fn write_audio_chunk(out: &mut Vec<u8>, data: &[u8]) {
    out.reserve(1 + 2 + data.len());
    out.push(TAG_AUDIO_CHUNK);
    put_u16(out, data.len() as u16);
    out.extend_from_slice(data);
}

/// Encodes one audio chunk into `out`, replacing its previous contents. The buffer can be reused
/// between chunks to avoid a fresh allocation for every captured audio packet.
pub fn encode_audio_chunk_into(data: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    valid_audio_chunk(data)?;
    out.clear();
    write_audio_chunk(out, data);
    Ok(())
}

/// Decodes and validates one message.
pub fn decode_message(bytes: &[u8]) -> Result<Message, ProtocolError> {
    if bytes.len() > MAX_MESSAGE_SIZE {
        return Err(ProtocolError::MessageTooLarge(bytes.len()));
    }
    let mut reader = Reader::new(bytes);
    let tag = reader.u8()?;
    let message = match tag {
        TAG_STREAM_INFO => {
            let version = reader.u16()?;
            if version != PROTOCOL_VERSION {
                return Err(ProtocolError::UnsupportedVersion(version));
            }
            let codec = Codec::from_u8(reader.u8()?)?;
            let width = reader.u16()?;
            let height = reader.u16()?;
            let fps = reader.u8()?;
            let flags = reader.u8()?;
            if flags & !STREAM_FLAG_INPUT != 0 {
                return Err(ProtocolError::Invalid(format!(
                    "unknown stream flags 0x{flags:02x}"
                )));
            }
            let title_len = usize::from(reader.u16()?);
            if title_len > MAX_TITLE_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "title is {title_len} bytes (max {MAX_TITLE_LEN})"
                )));
            }
            let title_bytes = reader.take(title_len)?;
            let title = String::from_utf8(title_bytes.to_vec())
                .map_err(|_| ProtocolError::Invalid("title is not UTF-8".into()))?;
            let info = StreamInfo {
                codec,
                width,
                height,
                fps,
                input_enabled: flags & STREAM_FLAG_INPUT != 0,
                title,
            };
            info.validate()?;
            Message::StreamInfo(info)
        }
        TAG_VIDEO_CHUNK => {
            let frame_id = reader.u32()?;
            let chunk_index = reader.u16()?;
            let chunk_count = reader.u16()?;
            let flags = reader.u8()?;
            if flags & !FLAG_KEYFRAME != 0 {
                return Err(ProtocolError::Invalid(format!(
                    "unknown chunk flags 0x{flags:02x}"
                )));
            }
            let width = reader.u16()?;
            let height = reader.u16()?;
            let capture_us = reader.u64()?;
            let len = usize::from(reader.u16()?);
            let data = reader.take(len)?.to_vec();
            let chunk = VideoChunk {
                frame_id,
                chunk_index,
                chunk_count,
                keyframe: flags & FLAG_KEYFRAME != 0,
                width,
                height,
                capture_us,
                data,
            };
            validate_video_chunk(&chunk)?;
            Message::VideoChunk(chunk)
        }
        TAG_REQUEST_KEYFRAME => Message::RequestKeyframe,
        TAG_GOODBYE => Message::Goodbye,
        TAG_POINTER_MOVE => Message::PointerMove {
            x: reader.u16()?,
            y: reader.u16()?,
        },
        TAG_POINTER_BUTTON => {
            let x = reader.u16()?;
            let y = reader.u16()?;
            let button = MouseButton::from_u8(reader.u8()?)?;
            let pressed = read_flag(&mut reader)?;
            Message::PointerButton {
                x,
                y,
                button,
                pressed,
            }
        }
        TAG_POINTER_SCROLL => {
            let x = reader.u16()?;
            let y = reader.u16()?;
            let horizontal = i16::from_be_bytes([reader.u8()?, reader.u8()?]);
            let vertical = i16::from_be_bytes([reader.u8()?, reader.u8()?]);
            Message::PointerScroll {
                x,
                y,
                horizontal,
                vertical,
            }
        }
        TAG_KEY => {
            let scancode = reader.u16()?;
            if !valid_scancode(scancode) {
                return Err(ProtocolError::Invalid(format!(
                    "scan code 0x{scancode:04x}"
                )));
            }
            let pressed = read_flag(&mut reader)?;
            Message::Key { scancode, pressed }
        }
        TAG_INPUT_RESET => Message::InputReset,
        TAG_KEEP_ALIVE => Message::KeepAlive,
        TAG_CONNECT_REQUEST => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_NAME_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "name is {len} bytes (1 to {MAX_NAME_LEN})"
                )));
            }
            let name = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("name is not UTF-8".into()))?;
            valid_name(&name)?;
            Message::ConnectRequest { name }
        }
        TAG_APPROVE_CODE => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_APPROVAL_CODE_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "approval code is {len} bytes (1 to {MAX_APPROVAL_CODE_LEN})"
                )));
            }
            let code = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("approval code is not UTF-8".into()))?;
            valid_approval_code(&code)?;
            Message::ApproveCode { code }
        }
        TAG_APPROVAL_DENIED => Message::ApprovalDenied,
        TAG_PAIRED => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_DISPLAY_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "pairing code is {len} bytes (1 to {MAX_DISPLAY_LEN})"
                )));
            }
            let code = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("pairing code is not UTF-8".into()))?;
            let display = valid_pairing_code(&code)?;
            Message::Paired { code: display }
        }
        TAG_VERSION => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_VERSION_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "app version is {len} bytes (1 to {MAX_VERSION_LEN})"
                )));
            }
            let app = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("app version is not UTF-8".into()))?;
            valid_version(&app)?;
            Message::Version { app }
        }
        TAG_CLIPBOARD_TEXT => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_CLIPBOARD_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "clipboard text is {len} bytes (1 to {MAX_CLIPBOARD_LEN})"
                )));
            }
            let text = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("clipboard text is not UTF-8".into()))?;
            valid_clipboard(&text)?;
            Message::ClipboardText { text }
        }
        TAG_AUDIO_FORMAT => {
            let sample_rate = reader.u32()?;
            let channels = reader.u8()?;
            let bits = reader.u8()?;
            valid_audio_format(sample_rate, channels, bits)?;
            Message::AudioFormat {
                sample_rate,
                channels,
                bits,
            }
        }
        TAG_AUDIO_CHUNK => {
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_AUDIO_CHUNK {
                return Err(ProtocolError::Invalid(format!(
                    "audio chunk is {len} bytes (1 to {MAX_AUDIO_CHUNK})"
                )));
            }
            let data = reader.take(len)?.to_vec();
            Message::AudioChunk { data }
        }
        TAG_FILE_OFFER => {
            let id = reader.u32()?;
            let size = reader.u64()?;
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_FILE_NAME_LEN {
                return Err(ProtocolError::Invalid(format!(
                    "file name is {len} bytes (1 to {MAX_FILE_NAME_LEN})"
                )));
            }
            let name = String::from_utf8(reader.take(len)?.to_vec())
                .map_err(|_| ProtocolError::Invalid("file name is not UTF-8".into()))?;
            valid_file_offer(&name, size)?;
            Message::FileOffer { id, name, size }
        }
        TAG_FILE_CHUNK => {
            let id = reader.u32()?;
            let len = usize::from(reader.u16()?);
            if len == 0 || len > MAX_FILE_CHUNK {
                return Err(ProtocolError::Invalid(format!(
                    "file chunk is {len} bytes (1 to {MAX_FILE_CHUNK})"
                )));
            }
            let data = reader.take(len)?.to_vec();
            Message::FileChunk { id, data }
        }
        TAG_FILE_DONE => Message::FileDone { id: reader.u32()? },
        TAG_FILE_ACK => {
            let id = reader.u32()?;
            let ok = read_flag(&mut reader)?;
            Message::FileAck { id, ok }
        }
        other => return Err(ProtocolError::UnknownTag(other)),
    };
    reader.finish()?;
    Ok(message)
}

fn valid_name(name: &str) -> Result<(), ProtocolError> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(ProtocolError::Invalid(format!(
            "name is {} bytes (1 to {MAX_NAME_LEN})",
            name.len()
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ProtocolError::Invalid(
            "name contains control characters".into(),
        ));
    }
    Ok(())
}

fn valid_version(app: &str) -> Result<(), ProtocolError> {
    if app.is_empty() || app.len() > MAX_VERSION_LEN {
        return Err(ProtocolError::Invalid(format!(
            "app version is {} bytes (1 to {MAX_VERSION_LEN})",
            app.len()
        )));
    }
    if app.trim().is_empty() || app.chars().any(char::is_control) {
        return Err(ProtocolError::Invalid(
            "app version contains control characters".into(),
        ));
    }
    Ok(())
}

fn valid_clipboard(text: &str) -> Result<(), ProtocolError> {
    if text.is_empty() {
        return Err(ProtocolError::Invalid("clipboard text is empty".into()));
    }
    if text.len() > MAX_CLIPBOARD_LEN {
        return Err(ProtocolError::Invalid(format!(
            "clipboard text is {} bytes (max {MAX_CLIPBOARD_LEN})",
            text.len()
        )));
    }
    if text.contains('\0') {
        return Err(ProtocolError::Invalid("clipboard text contains NUL".into()));
    }
    Ok(())
}

fn valid_audio_format(sample_rate: u32, channels: u8, bits: u8) -> Result<(), ProtocolError> {
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(ProtocolError::Invalid(format!(
            "audio sample rate {sample_rate}"
        )));
    }
    if !(1..=2).contains(&channels) {
        return Err(ProtocolError::Invalid(format!("audio channels {channels}")));
    }
    if bits != 16 {
        return Err(ProtocolError::Invalid(format!(
            "audio bits {bits} (only 16)"
        )));
    }
    Ok(())
}

fn valid_audio_chunk(data: &[u8]) -> Result<(), ProtocolError> {
    if data.is_empty() || data.len() > MAX_AUDIO_CHUNK {
        return Err(ProtocolError::Invalid(format!(
            "audio chunk is {} bytes (1 to {MAX_AUDIO_CHUNK})",
            data.len()
        )));
    }
    Ok(())
}

fn valid_file_offer(name: &str, size: u64) -> Result<(), ProtocolError> {
    if name.is_empty() || name.len() > MAX_FILE_NAME_LEN {
        return Err(ProtocolError::Invalid(format!(
            "file name is {} bytes (1 to {MAX_FILE_NAME_LEN})",
            name.len()
        )));
    }
    if name.contains('\0') {
        return Err(ProtocolError::Invalid("file name contains NUL".into()));
    }
    if size > MAX_FILE_SIZE {
        return Err(ProtocolError::Invalid(format!(
            "file size {size} bytes (max {MAX_FILE_SIZE})"
        )));
    }
    Ok(())
}

fn valid_file_chunk(data: &[u8]) -> Result<(), ProtocolError> {
    if data.is_empty() || data.len() > MAX_FILE_CHUNK {
        return Err(ProtocolError::Invalid(format!(
            "file chunk is {} bytes (1 to {MAX_FILE_CHUNK})",
            data.len()
        )));
    }
    Ok(())
}

fn valid_approval_code(code: &str) -> Result<(), ProtocolError> {
    if code.is_empty()
        || code.len() > MAX_APPROVAL_CODE_LEN
        || !code.chars().all(|c| c.is_ascii_digit() || c == ' ')
    {
        return Err(ProtocolError::Invalid(
            "approval code must be digits".into(),
        ));
    }
    Ok(())
}

/// Validates a pairing code from a `Paired` message and returns it in display form.
fn valid_pairing_code(code: &str) -> Result<String, ProtocolError> {
    if code.is_empty() || code.len() > MAX_DISPLAY_LEN {
        return Err(ProtocolError::Invalid(format!(
            "pairing code is {} bytes (1 to {MAX_DISPLAY_LEN})",
            code.len()
        )));
    }
    let canonical = normalize_code(code)
        .map_err(|e| ProtocolError::Invalid(format!("pairing code is invalid: {e}")))?;
    Ok(display_code(&canonical))
}

fn read_flag(reader: &mut Reader<'_>) -> Result<bool, ProtocolError> {
    match reader.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(ProtocolError::Invalid(format!(
            "boolean flag {other} is not 0 or 1"
        ))),
    }
}

/// Tracks keepalive sending and peer silence on one connection.
#[derive(Clone, Copy, Debug)]
pub struct Liveness {
    last_received: Instant,
    last_sent: Instant,
    interval: Duration,
    timeout: Duration,
}

impl Liveness {
    /// Starts with the production keepalive interval and peer timeout.
    pub fn new(now: Instant) -> Self {
        Liveness::with_timings(now, KEEPALIVE_INTERVAL, PEER_TIMEOUT)
    }

    /// Starts with explicit timings (tests use short durations).
    pub fn with_timings(now: Instant, interval: Duration, timeout: Duration) -> Self {
        Liveness {
            last_received: now,
            last_sent: now,
            interval,
            timeout,
        }
    }

    /// Records that any message arrived from the peer.
    pub fn mark_received(&mut self, now: Instant) {
        self.last_received = now;
    }

    /// True when this side should send a keepalive now.
    pub fn keepalive_due(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_sent) >= self.interval
    }

    /// Records that a keepalive was sent.
    pub fn mark_sent(&mut self, now: Instant) {
        self.last_sent = now;
    }

    /// True when the peer has been silent for longer than the timeout.
    pub fn peer_dead(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_received) > self.timeout
    }
}

/// Metadata shared by all chunks of one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMeta {
    /// Monotonic frame number.
    pub frame_id: u32,
    /// True for an IDR access unit.
    pub keyframe: bool,
    /// Capture timestamp in microseconds.
    pub capture_us: u64,
    /// Coded width in pixels.
    pub width: u16,
    /// Coded height in pixels.
    pub height: u16,
}

/// Number of [`Message::VideoChunk`] messages one encoded access unit needs.
pub fn frame_chunk_count(data: &[u8]) -> Result<u16, ProtocolError> {
    if data.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }
    if data.len() > MAX_FRAME_SIZE {
        return Err(ProtocolError::FrameTooLarge(data.len()));
    }
    u16::try_from(data.len().div_ceil(MAX_CHUNK_DATA))
        .map_err(|_| ProtocolError::FrameTooLarge(data.len()))
}

/// Encodes one chunk of a frame into `out`, replacing its previous contents. The buffer can be
/// reused across chunks and frames so the send path does not allocate a new `Vec` per chunk.
pub fn encode_frame_chunk_into(
    meta: &FrameMeta,
    chunk_index: u16,
    chunk_count: u16,
    data: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    validate_video_chunk_fields(
        chunk_count,
        chunk_index,
        meta.width,
        meta.height,
        data.len(),
    )?;
    out.clear();
    write_video_chunk(
        out,
        meta.frame_id,
        chunk_index,
        chunk_count,
        meta.keyframe,
        meta.width,
        meta.height,
        meta.capture_us,
        data,
    )
}

/// Splits one access unit into encoded [`Message::VideoChunk`] messages.
pub fn encode_frame_chunks(meta: &FrameMeta, data: &[u8]) -> Result<Vec<Vec<u8>>, ProtocolError> {
    let chunk_count = frame_chunk_count(data)?;
    let mut out = Vec::with_capacity(usize::from(chunk_count));
    for (index, piece) in data.chunks(MAX_CHUNK_DATA).enumerate() {
        let mut encoded = Vec::new();
        encode_frame_chunk_into(meta, index as u16, chunk_count, piece, &mut encoded)?;
        out.push(encoded);
    }
    Ok(out)
}

#[derive(Debug)]
struct PartialFrame {
    frame_id: u32,
    keyframe: bool,
    width: u16,
    height: u16,
    capture_us: u64,
    chunk_count: u16,
    next_index: u16,
    data: Vec<u8>,
}

/// Reassembles [`VideoChunk`]s into complete frames. TCP preserves order, so chunks of one frame
/// must arrive in order and no other frame may interleave.
#[derive(Debug, Default)]
pub struct FrameAssembler {
    current: Option<PartialFrame>,
}

impl FrameAssembler {
    /// A fresh assembler with no partial frame.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one chunk. Returns the complete frame when the last chunk arrived.
    pub fn push(&mut self, chunk: VideoChunk) -> Result<Option<CompletedFrame>, ProtocolError> {
        validate_video_chunk(&chunk)?;
        if let Some(partial) = &mut self.current {
            if chunk.frame_id != partial.frame_id {
                return Err(ProtocolError::InterleavedFrame {
                    expected: partial.frame_id,
                    got: chunk.frame_id,
                });
            }
            if chunk.chunk_count != partial.chunk_count
                || chunk.keyframe != partial.keyframe
                || chunk.width != partial.width
                || chunk.height != partial.height
                || chunk.capture_us != partial.capture_us
            {
                return Err(ProtocolError::InconsistentChunk);
            }
            if chunk.chunk_index != partial.next_index {
                return Err(ProtocolError::UnexpectedChunk {
                    expected: partial.next_index,
                    got: chunk.chunk_index,
                });
            }
            if partial.data.len() + chunk.data.len() > MAX_FRAME_SIZE {
                return Err(ProtocolError::FrameTooLarge(
                    partial.data.len() + chunk.data.len(),
                ));
            }
            partial.data.extend_from_slice(&chunk.data);
            partial.next_index += 1;
            if partial.next_index == partial.chunk_count {
                let done = self.current.take().expect("partial frame exists");
                return Ok(Some(CompletedFrame {
                    frame_id: done.frame_id,
                    keyframe: done.keyframe,
                    width: done.width,
                    height: done.height,
                    capture_us: done.capture_us,
                    data: done.data,
                }));
            }
            return Ok(None);
        }

        if chunk.chunk_index != 0 {
            return Err(ProtocolError::UnexpectedChunk {
                expected: 0,
                got: chunk.chunk_index,
            });
        }
        let mut data = chunk.data;
        if chunk.chunk_count > 1 {
            // Reserve the full frame once so later chunks extend without reallocating. The
            // declared chunk count is bounded by MAX_FRAME_SIZE and MAX_CHUNK_DATA.
            let expected = usize::from(chunk.chunk_count)
                .saturating_mul(MAX_CHUNK_DATA)
                .min(MAX_FRAME_SIZE);
            data.reserve_exact(expected.saturating_sub(data.len()));
        }
        let partial = PartialFrame {
            frame_id: chunk.frame_id,
            keyframe: chunk.keyframe,
            width: chunk.width,
            height: chunk.height,
            capture_us: chunk.capture_us,
            chunk_count: chunk.chunk_count,
            next_index: 1,
            data,
        };
        if partial.next_index == partial.chunk_count {
            let done = partial;
            return Ok(Some(CompletedFrame {
                frame_id: done.frame_id,
                keyframe: done.keyframe,
                width: done.width,
                height: done.height,
                capture_us: done.capture_us,
                data: done.data,
            }));
        }
        if partial.data.len() > MAX_FRAME_SIZE {
            return Err(ProtocolError::FrameTooLarge(partial.data.len()));
        }
        self.current = Some(partial);
        Ok(None)
    }

    /// True while a frame is incomplete.
    pub fn has_partial(&self) -> bool {
        self.current.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_info() -> StreamInfo {
        StreamInfo::new(Codec::H264, 1280, 720, 30, "Demo — vindue").unwrap()
    }

    #[test]
    fn stream_info_roundtrip() {
        let info = sample_info();
        assert!(info.input_enabled);
        let bytes = encode_message(&Message::StreamInfo(info.clone())).unwrap();
        assert_eq!(decode_message(&bytes).unwrap(), Message::StreamInfo(info));
        let view_only = sample_info().with_input(false);
        let bytes = encode_message(&Message::StreamInfo(view_only.clone())).unwrap();
        assert_eq!(
            decode_message(&bytes).unwrap(),
            Message::StreamInfo(view_only)
        );
    }

    #[test]
    fn control_messages_roundtrip() {
        for message in [
            Message::RequestKeyframe,
            Message::Goodbye,
            Message::KeepAlive,
            Message::InputReset,
        ] {
            let bytes = encode_message(&message).unwrap();
            assert_eq!(decode_message(&bytes).unwrap(), message);
        }
    }

    #[test]
    fn input_messages_roundtrip_and_validate() {
        let messages = [
            Message::PointerMove { x: 0, y: 65535 },
            Message::PointerMove { x: 32768, y: 1234 },
            Message::PointerButton {
                x: 4000,
                y: 5000,
                button: MouseButton::Left,
                pressed: true,
            },
            Message::PointerButton {
                x: 4000,
                y: 5000,
                button: MouseButton::Forward,
                pressed: false,
            },
            Message::PointerScroll {
                x: 100,
                y: 200,
                horizontal: -120,
                vertical: 360,
            },
            Message::Key {
                scancode: 0x001e,
                pressed: true,
            },
            Message::Key {
                scancode: 0xE04B,
                pressed: false,
            },
        ];
        for message in messages {
            let bytes = encode_message(&message).unwrap();
            assert_eq!(decode_message(&bytes).unwrap(), message);
        }
        for bad in [
            Message::Key {
                scancode: 0,
                pressed: true,
            },
            Message::Key {
                scancode: 0x0100,
                pressed: false,
            },
            Message::Key {
                scancode: 0x1234,
                pressed: true,
            },
        ] {
            assert!(matches!(
                encode_message(&bad),
                Err(ProtocolError::Invalid(_))
            ));
        }
        // A corrupt button number and a non-boolean flag are rejected on decode.
        let mut bad_button = encode_message(&Message::PointerButton {
            x: 1,
            y: 2,
            button: MouseButton::Left,
            pressed: true,
        })
        .unwrap();
        bad_button[5] = 9;
        assert!(matches!(
            decode_message(&bad_button),
            Err(ProtocolError::Invalid(_))
        ));
        let mut bad_flag = encode_message(&Message::Key {
            scancode: 0x001e,
            pressed: true,
        })
        .unwrap();
        *bad_flag.last_mut().unwrap() = 2;
        assert!(matches!(
            decode_message(&bad_flag),
            Err(ProtocolError::Invalid(_))
        ));
        let mut bad_stream_flag = encode_message(&Message::StreamInfo(sample_info())).unwrap();
        // tag(1) + version(2) + codec(1) + width(2) + height(2) + fps(1) = offset 9
        bad_stream_flag[9] = 0x80;
        assert!(matches!(
            decode_message(&bad_stream_flag),
            Err(ProtocolError::Invalid(_))
        ));
    }

    #[test]
    fn liveness_tracks_keepalives_and_peer_silence() {
        let start = Instant::now();
        let mut live = Liveness::with_timings(
            start,
            Duration::from_millis(100),
            Duration::from_millis(300),
        );
        assert!(!live.keepalive_due(start + Duration::from_millis(99)));
        assert!(live.keepalive_due(start + Duration::from_millis(100)));
        let sent = start + Duration::from_millis(100);
        live.mark_sent(sent);
        assert!(!live.keepalive_due(sent + Duration::from_millis(99)));
        assert!(!live.peer_dead(start + Duration::from_millis(300)));
        assert!(live.peer_dead(start + Duration::from_millis(301)));
        let heard = start + Duration::from_millis(250);
        live.mark_received(heard);
        assert!(!live.peer_dead(heard + Duration::from_millis(300)));
        assert!(live.peer_dead(heard + Duration::from_millis(301)));
    }

    #[test]
    fn stream_info_validation() {
        assert!(StreamInfo::new(Codec::H264, 1280, 720, 30, "x").is_ok());
        assert!(StreamInfo::new(Codec::H264, 1279, 720, 30, "x").is_err());
        assert!(StreamInfo::new(Codec::H264, 14, 16, 30, "x").is_err());
        assert!(StreamInfo::new(Codec::H264, 1280, 720, 0, "x").is_err());
        assert!(
            StreamInfo::new(Codec::H264, 1280, 720, 30, "x".repeat(MAX_TITLE_LEN + 1)).is_err()
        );
        assert!(decode_message(&[]).is_err());
        assert!(decode_message(&[TAG_STREAM_INFO]).is_err());
        let mut bad_version = encode_message(&Message::StreamInfo(sample_info())).unwrap();
        bad_version[1..3].copy_from_slice(&(PROTOCOL_VERSION + 1).to_be_bytes());
        assert_eq!(
            decode_message(&bad_version),
            Err(ProtocolError::UnsupportedVersion(PROTOCOL_VERSION + 1))
        );
        assert_eq!(
            decode_message(&[TAG_REQUEST_KEYFRAME, 0]),
            Err(ProtocolError::TrailingBytes(1))
        );
        assert_eq!(decode_message(&[99]), Err(ProtocolError::UnknownTag(99)));
    }

    #[test]
    fn approval_messages_roundtrip_and_validate() {
        for message in [
            Message::ConnectRequest {
                name: "cronner-pc".into(),
            },
            Message::ConnectRequest {
                name: "Køkken-PC (æøå)".into(),
            },
            Message::ApproveCode {
                code: "482 913".into(),
            },
            Message::ApprovalDenied,
            Message::Paired {
                code: "ABCD-EFGH-IJKL-MNOP".into(),
            },
            Message::Paired {
                code: "ABCD-EFGH-IJKL-MNOP-QRST-UVWX".into(),
            },
        ] {
            let bytes = encode_message(&message).unwrap();
            assert_eq!(decode_message(&bytes).unwrap(), message);
        }
        // The paired code is normalized to display form and must be a real base32 code.
        let bytes = encode_message(&Message::Paired {
            code: "abcd efgh ijkl mnop".into(),
        })
        .unwrap();
        assert_eq!(
            decode_message(&bytes).unwrap(),
            Message::Paired {
                code: "ABCD-EFGH-IJKL-MNOP".into()
            }
        );
        for code in [String::new(), "SHORT".into(), "1".repeat(40)] {
            assert!(
                encode_message(&Message::Paired { code }).is_err(),
                "paired code should be rejected"
            );
        }
        // An empty, overlong or control-character name cannot be sent or decoded.
        for name in [
            String::new(),
            "a".repeat(MAX_NAME_LEN + 1),
            "bad\nname".into(),
        ] {
            assert!(
                encode_message(&Message::ConnectRequest { name }).is_err(),
                "name should be rejected"
            );
        }
        let mut bad_name = vec![TAG_CONNECT_REQUEST];
        bad_name.extend_from_slice(&0u16.to_be_bytes());
        assert!(decode_message(&bad_name).is_err());
        let mut long_name = vec![TAG_CONNECT_REQUEST];
        long_name.extend_from_slice(&u16::try_from(MAX_NAME_LEN + 1).unwrap().to_be_bytes());
        long_name.extend(std::iter::repeat_n(b'a', MAX_NAME_LEN + 1));
        assert!(decode_message(&long_name).is_err());
        // Approval codes are digits with optional spaces only.
        for code in [
            String::new(),
            "12AB".into(),
            "1".repeat(MAX_APPROVAL_CODE_LEN + 1),
        ] {
            assert!(
                encode_message(&Message::ApproveCode { code }).is_err(),
                "approval code should be rejected"
            );
        }
        let mut bad_code = vec![TAG_APPROVE_CODE];
        bad_code.extend_from_slice(&3u16.to_be_bytes());
        bad_code.extend_from_slice(b"1x3");
        assert!(decode_message(&bad_code).is_err());
    }

    #[test]
    fn video_chunk_roundtrip_and_validation() {
        let chunk = VideoChunk {
            frame_id: 42,
            chunk_index: 1,
            chunk_count: 3,
            keyframe: true,
            width: 1280,
            height: 720,
            capture_us: 123_456_789,
            data: vec![1, 2, 3, 4, 5],
        };
        let bytes = encode_message(&Message::VideoChunk(chunk.clone())).unwrap();
        assert_eq!(decode_message(&bytes).unwrap(), Message::VideoChunk(chunk));

        let mut bad = vec![TAG_VIDEO_CHUNK];
        bad.extend_from_slice(&1u32.to_be_bytes()); // frame id
        bad.extend_from_slice(&1u16.to_be_bytes()); // chunk index
        bad.extend_from_slice(&1u16.to_be_bytes()); // chunk count (index >= count)
        bad.push(0);
        bad.extend_from_slice(&1280u16.to_be_bytes());
        bad.extend_from_slice(&720u16.to_be_bytes());
        bad.extend_from_slice(&0u64.to_be_bytes());
        bad.extend_from_slice(&1u16.to_be_bytes());
        bad.push(9);
        assert!(decode_message(&bad).is_err());
    }

    #[test]
    fn single_chunk_frame_roundtrip() {
        let meta = FrameMeta {
            frame_id: 7,
            keyframe: true,
            capture_us: 99,
            width: 640,
            height: 360,
        };
        let data = vec![0xab; 1000];
        let messages = encode_frame_chunks(&meta, &data).unwrap();
        assert_eq!(messages.len(), 1);
        let mut assembler = FrameAssembler::new();
        let Message::VideoChunk(chunk) = decode_message(&messages[0]).unwrap() else {
            panic!("expected video chunk");
        };
        let frame = assembler.push(chunk).unwrap().expect("complete frame");
        assert_eq!(frame.frame_id, 7);
        assert!(frame.keyframe);
        assert_eq!(frame.capture_us, 99);
        assert_eq!((frame.width, frame.height), (640, 360));
        assert_eq!(frame.data, data);
        assert!(!assembler.has_partial());
    }

    #[test]
    fn multi_chunk_frame_roundtrip() {
        let meta = FrameMeta {
            frame_id: 1234,
            keyframe: false,
            capture_us: 987_654_321,
            width: 1920,
            height: 1080,
        };
        let data: Vec<u8> = (0..(MAX_CHUNK_DATA * 2 + 12345))
            .map(|i| (i % 251) as u8)
            .collect();
        let messages = encode_frame_chunks(&meta, &data).unwrap();
        assert_eq!(messages.len(), 3);
        let mut assembler = FrameAssembler::new();
        let mut completed = None;
        for (i, bytes) in messages.iter().enumerate() {
            assert!(bytes.len() <= 64 + MAX_CHUNK_DATA);
            let Message::VideoChunk(chunk) = decode_message(bytes).unwrap() else {
                panic!("expected video chunk");
            };
            assert_eq!(chunk.chunk_index, i as u16);
            let result = assembler.push(chunk).unwrap();
            if i < 2 {
                assert!(result.is_none());
                assert!(assembler.has_partial());
            } else {
                completed = result;
            }
        }
        let frame = completed.expect("complete frame");
        assert_eq!(frame.frame_id, meta.frame_id);
        assert!(!frame.keyframe);
        assert_eq!(frame.capture_us, meta.capture_us);
        assert_eq!(frame.data, data);
        assert!(!assembler.has_partial());
    }

    #[test]
    fn reusable_encode_buffers_match_allocating_encoders() {
        let meta = FrameMeta {
            frame_id: 42,
            keyframe: true,
            capture_us: 1234,
            width: 1280,
            height: 720,
        };
        let data: Vec<u8> = (0..(MAX_CHUNK_DATA + 77))
            .map(|i| (i % 251) as u8)
            .collect();
        let messages = encode_frame_chunks(&meta, &data).unwrap();
        let chunk_count = frame_chunk_count(&data).unwrap();
        assert_eq!(usize::from(chunk_count), messages.len());
        let mut scratch = vec![0xaa; 12];
        for (index, piece) in data.chunks(MAX_CHUNK_DATA).enumerate() {
            encode_frame_chunk_into(&meta, index as u16, chunk_count, piece, &mut scratch).unwrap();
            assert_eq!(scratch, messages[index]);
        }
        let audio = Message::AudioChunk {
            data: vec![1, 2, 3, 4],
        };
        scratch.extend_from_slice(&[0xbb; 200]);
        encode_message_into(&audio, &mut scratch).unwrap();
        assert_eq!(scratch, encode_message(&audio).unwrap());
        encode_audio_chunk_into(&[5, 6], &mut scratch).unwrap();
        assert_eq!(
            scratch,
            encode_message(&Message::AudioChunk { data: vec![5, 6] }).unwrap()
        );
        assert_eq!(frame_chunk_count(&[]), Err(ProtocolError::EmptyFrame));
    }

    #[test]
    fn assembler_rejects_bad_sequences() {
        let chunk = |frame_id, chunk_index, chunk_count| VideoChunk {
            frame_id,
            chunk_index,
            chunk_count,
            keyframe: false,
            width: 640,
            height: 360,
            capture_us: 1,
            data: vec![1, 2, 3],
        };
        let mut assembler = FrameAssembler::new();
        assert_eq!(
            assembler.push(chunk(1, 1, 2)),
            Err(ProtocolError::UnexpectedChunk {
                expected: 0,
                got: 1
            })
        );
        assert!(assembler.push(chunk(1, 0, 2)).unwrap().is_none());
        assert_eq!(
            assembler.push(chunk(2, 1, 2)),
            Err(ProtocolError::InterleavedFrame {
                expected: 1,
                got: 2
            })
        );
        let mut other_meta = chunk(1, 1, 2);
        other_meta.keyframe = true;
        assert_eq!(
            assembler.push(other_meta),
            Err(ProtocolError::InconsistentChunk)
        );
        assert!(assembler.push(chunk(1, 1, 2)).unwrap().is_some());

        let mut second = FrameAssembler::new();
        assert!(second.push(chunk(7, 0, 2)).unwrap().is_none());
        assert_eq!(
            second.push(chunk(7, 0, 2)),
            Err(ProtocolError::UnexpectedChunk {
                expected: 1,
                got: 0
            })
        );
        assert_eq!(
            encode_frame_chunks(
                &FrameMeta {
                    frame_id: 0,
                    keyframe: false,
                    capture_us: 0,
                    width: 640,
                    height: 360
                },
                &[]
            ),
            Err(ProtocolError::EmptyFrame)
        );
        assert_eq!(
            encode_frame_chunks(
                &FrameMeta {
                    frame_id: 0,
                    keyframe: false,
                    capture_us: 0,
                    width: 640,
                    height: 360
                },
                &vec![0u8; MAX_FRAME_SIZE + 1]
            ),
            Err(ProtocolError::FrameTooLarge(MAX_FRAME_SIZE + 1))
        );
    }

    #[test]
    fn version_and_clipboard_roundtrip_and_validate() {
        for message in [
            Message::Version {
                app: "2027.1.3".into(),
            },
            Message::Version {
                app: "2027.1.4-beta 1".into(),
            },
            Message::ClipboardText {
                text: "hello".into(),
            },
            Message::ClipboardText {
                text: "Hej\nlinje 2\t\"citat\" 🎉".into(),
            },
            Message::ClipboardText {
                text: "x".repeat(MAX_CLIPBOARD_LEN),
            },
        ] {
            let bytes = encode_message(&message).unwrap();
            assert!(bytes.len() <= MAX_MESSAGE_SIZE);
            assert!(bytes.len() + 16 <= crate::secure::MAX_NOISE_MESSAGE);
            assert_eq!(decode_message(&bytes).unwrap(), message);
        }
        for app in [
            String::new(),
            "v".repeat(MAX_VERSION_LEN + 1),
            "bad\nversion".into(),
            "   ".into(),
        ] {
            assert!(encode_message(&Message::Version { app }).is_err());
        }
        for text in [
            String::new(),
            "x".repeat(MAX_CLIPBOARD_LEN + 1),
            "a\0b".into(),
        ] {
            assert!(encode_message(&Message::ClipboardText { text }).is_err());
        }
        // An empty, overlong or control-character version is rejected on decode too.
        assert!(decode_message(&[TAG_VERSION]).is_err());
        let mut long_version = vec![TAG_VERSION];
        long_version.extend_from_slice(&u16::try_from(MAX_VERSION_LEN + 1).unwrap().to_be_bytes());
        long_version.extend(std::iter::repeat_n(b'a', MAX_VERSION_LEN + 1));
        assert!(decode_message(&long_version).is_err());
        let mut control_version = vec![TAG_VERSION];
        control_version.extend_from_slice(&2u16.to_be_bytes());
        control_version.extend_from_slice(b"a\n");
        assert!(decode_message(&control_version).is_err());
        let mut trailing = encode_message(&Message::Version { app: "1".into() }).unwrap();
        trailing.push(0);
        assert_eq!(
            decode_message(&trailing),
            Err(ProtocolError::TrailingBytes(1))
        );
        assert!(decode_message(&vec![0u8; MAX_MESSAGE_SIZE + 1]).is_err());
        let mut nul_clipboard = vec![TAG_CLIPBOARD_TEXT];
        nul_clipboard.extend_from_slice(&3u16.to_be_bytes());
        nul_clipboard.extend_from_slice(b"a\0b");
        assert!(decode_message(&nul_clipboard).is_err());
        let mut empty_clipboard = vec![TAG_CLIPBOARD_TEXT];
        empty_clipboard.extend_from_slice(&0u16.to_be_bytes());
        assert!(decode_message(&empty_clipboard).is_err());
    }

    #[test]
    fn audio_and_file_messages_roundtrip_and_validate() {
        for message in [
            Message::AudioFormat {
                sample_rate: 48_000,
                channels: 2,
                bits: 16,
            },
            Message::AudioFormat {
                sample_rate: 8_000,
                channels: 1,
                bits: 16,
            },
            Message::AudioChunk {
                data: vec![0u8; MAX_AUDIO_CHUNK],
            },
            Message::FileOffer {
                id: 1,
                name: "notes.txt".into(),
                size: 0,
            },
            Message::FileOffer {
                id: 2,
                name: "Køkken 🎉.png".into(),
                size: MAX_FILE_SIZE,
            },
            Message::FileChunk {
                id: 2,
                data: vec![7u8; MAX_FILE_CHUNK],
            },
            Message::FileDone { id: 2 },
            Message::FileAck { id: 2, ok: true },
            Message::FileAck { id: 2, ok: false },
        ] {
            let bytes = encode_message(&message).unwrap();
            assert!(bytes.len() <= MAX_MESSAGE_SIZE);
            assert_eq!(decode_message(&bytes).unwrap(), message);
        }
        for bad in [
            Message::AudioFormat {
                sample_rate: 7_999,
                channels: 2,
                bits: 16,
            },
            Message::AudioFormat {
                sample_rate: 192_001,
                channels: 2,
                bits: 16,
            },
            Message::AudioFormat {
                sample_rate: 48_000,
                channels: 0,
                bits: 16,
            },
            Message::AudioFormat {
                sample_rate: 48_000,
                channels: 3,
                bits: 16,
            },
            Message::AudioFormat {
                sample_rate: 48_000,
                channels: 2,
                bits: 8,
            },
            Message::AudioChunk { data: Vec::new() },
            Message::AudioChunk {
                data: vec![0u8; MAX_AUDIO_CHUNK + 1],
            },
            Message::FileOffer {
                id: 1,
                name: String::new(),
                size: 1,
            },
            Message::FileOffer {
                id: 1,
                name: "x".repeat(MAX_FILE_NAME_LEN + 1),
                size: 1,
            },
            Message::FileOffer {
                id: 1,
                name: "a\0b".into(),
                size: 1,
            },
            Message::FileOffer {
                id: 1,
                name: "a".into(),
                size: MAX_FILE_SIZE + 1,
            },
            Message::FileChunk {
                id: 1,
                data: Vec::new(),
            },
            Message::FileChunk {
                id: 1,
                data: vec![0u8; MAX_FILE_CHUNK + 1],
            },
        ] {
            assert!(encode_message(&bad).is_err(), "{bad:?} should be rejected");
        }
        // Invalid audio format and FileAck flag bytes are rejected on decode.
        let mut bad_format = encode_message(&Message::AudioFormat {
            sample_rate: 48_000,
            channels: 2,
            bits: 16,
        })
        .unwrap();
        *bad_format.last_mut().unwrap() = 24;
        assert!(decode_message(&bad_format).is_err());
        let mut bad_ack = encode_message(&Message::FileAck { id: 3, ok: true }).unwrap();
        *bad_ack.last_mut().unwrap() = 2;
        assert!(decode_message(&bad_ack).is_err());
        // Empty audio chunk and oversized file chunk declarations are rejected on decode.
        let mut empty_audio = vec![TAG_AUDIO_CHUNK];
        empty_audio.extend_from_slice(&0u16.to_be_bytes());
        assert!(decode_message(&empty_audio).is_err());
        let mut long_file = vec![TAG_FILE_CHUNK];
        long_file.extend_from_slice(&1u32.to_be_bytes());
        long_file.extend_from_slice(&u16::try_from(MAX_FILE_CHUNK + 1).unwrap().to_be_bytes());
        long_file.resize(7 + MAX_FILE_CHUNK + 1, b'a');
        assert!(decode_message(&long_file).is_err());
        let mut long_audio = vec![TAG_AUDIO_CHUNK];
        long_audio.extend_from_slice(&u16::try_from(MAX_AUDIO_CHUNK + 1).unwrap().to_be_bytes());
        long_audio.resize(3 + MAX_AUDIO_CHUNK + 1, b'a');
        assert!(decode_message(&long_audio).is_err());
        let mut empty_offer = vec![TAG_FILE_OFFER];
        empty_offer.extend_from_slice(&1u32.to_be_bytes());
        empty_offer.extend_from_slice(&1u64.to_be_bytes());
        empty_offer.extend_from_slice(&0u16.to_be_bytes());
        assert!(decode_message(&empty_offer).is_err());
    }

    #[test]
    fn new_message_tags_are_stable() {
        let cases = [
            (Message::Version { app: "v".into() }, 15u8),
            (Message::ClipboardText { text: "x".into() }, 16),
            (
                Message::AudioFormat {
                    sample_rate: 48_000,
                    channels: 2,
                    bits: 16,
                },
                17,
            ),
            (Message::AudioChunk { data: vec![1] }, 18),
            (
                Message::FileOffer {
                    id: 1,
                    name: "f".into(),
                    size: 1,
                },
                19,
            ),
            (
                Message::FileChunk {
                    id: 1,
                    data: vec![1],
                },
                20,
            ),
            (Message::FileDone { id: 1 }, 21),
            (Message::FileAck { id: 1, ok: true }, 22),
        ];
        for (message, tag) in cases {
            assert_eq!(encode_message(&message).unwrap()[0], tag);
        }
    }
}
