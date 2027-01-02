//! Viewer side: connects to a host, decrypts and decodes the stream, shows it in a `winit` +
//! `softbuffer` window and forwards local mouse and keyboard input while the window is focused.
//!
//! With a window (the default) the viewer reconnects on its own after a disconnect or while the
//! host is turned off. It keeps the window open, shows the last frame dimmed with an amber bar and
//! reports the retry state in the title bar. `--no-reconnect` exits the retry loop; headless mode
//! is one-shot unless `--reconnect` is given. `Ctrl+Alt+Q` closes the viewer window locally;
//! `Ctrl+Shift+B` sends a handed-off window back (closes the viewer) and `F11` toggles
//! fullscreen; `Esc` and every other key are sent to the host while input is enabled. Dropping a
//! file on the window sends it to the host. The title bar shows live stream statistics.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kessel_video::{
    DecodeError, DecoderConfig, EncodedInput, ImplPreference, PixelFormat, VideoCodec,
    VideoDecoder, VideoFrame, no_wake,
};
use log::warn;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton as WinitMouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Fullscreen, Window, WindowId};

use crate::audio::AudioPlayer;
use crate::clipboard_sync::ClipboardSync;
use crate::clipboard_win::SystemClipboard;
use crate::config;
use crate::input::{InputAction, InputQueue, key_to_scancode, normalized_pointer, wheel_delta};
use crate::pairing::psk_from_code;
use crate::protocol::{
    FrameAssembler, Liveness, MAX_FILE_CHUNK, MAX_FILE_NAME_LEN, MAX_FILE_SIZE, Message,
    MouseButton, StreamInfo, decode_message, encode_message,
};
use crate::secure::{Encryption, SecureConnection, SecureError};
use crate::snapshot::write_png_rgba;
use crate::winutil::{
    fit_rect, frame_to_rgba, is_disconnect_kind, is_peer_gone, system_backend, truncate_utf8,
    viewer_window_size,
};

/// Dial timeout for one host address.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How often the headless reconnect wait checks its stop flag and deadline.
const WAIT_SLICE: Duration = Duration::from_millis(25);

/// Options for a viewer run.
#[derive(Clone, Debug)]
pub struct ViewerOptions {
    /// Host address as `HOST:PORT`.
    pub address: String,
    /// Pairing code shown by the host.
    pub code: String,
    /// Decode and count frames without opening a viewer window.
    pub headless: bool,
    /// Stop after this many decoded frames.
    pub exit_after_frames: Option<u64>,
    /// Save the last decoded frame as a PNG file.
    pub snapshot: Option<PathBuf>,
    /// Force the software H.264 decoder.
    pub software_decode: bool,
    /// Give up after this long (headless safety timeout; `None` waits forever).
    pub timeout: Option<Duration>,
    /// Retry when the host is unreachable or disconnects.
    pub reconnect: bool,
    /// Open the viewer window in full-screen mode.
    pub fullscreen: bool,
    /// Initial outer window position in physical pixels (`--position X,Y`).
    pub position: Option<(i32, i32)>,
    /// Initial inner window size in physical pixels (`--size WIDTHxHEIGHT`).
    pub size: Option<(u32, u32)>,
    /// Pair on first contact when a saved code is refused. False for a typed `--code`, whose
    /// refusal is reported instead.
    pub allow_pairing_fallback: bool,
    /// Encrypt the connection (default on). Off sends session data unencrypted.
    pub encryption: bool,
    /// Play system audio sent by the host.
    pub audio: bool,
    /// Sync clipboard text with the host.
    pub clipboard: bool,
    /// This viewer shows a handed-off window: the title shows the send-back shortcut.
    pub handoff: bool,
}

/// Why the receive loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerExit {
    /// `--exit-after-frames` was reached.
    FrameLimit,
    /// The host sent `Goodbye` or closed the connection after the stream started.
    EndOfStream,
    /// The local stop flag was set (viewer window closed).
    Stopped,
    /// The user on the host denied the connection. The viewer does not retry.
    Denied,
}

/// Counters and stream details from one viewer session or from all sessions since start.
#[derive(Clone, Debug)]
pub struct ViewerSummary {
    /// Window title from the host.
    pub title: String,
    /// Coded width from the host.
    pub width: u16,
    /// Coded height from the host.
    pub height: u16,
    /// Coded frame rate from the host.
    pub fps: u8,
    /// Frames that came out of the decoder and were shown or kept.
    pub frames_decoded: u64,
    /// Complete encoded frames received from the host.
    pub frames_received: u64,
    /// Keyframes received.
    pub keyframes: u64,
    /// Frame or poll errors from the decoder.
    pub decode_errors: u64,
    /// Keyframe requests sent to the host.
    pub keyframe_requests: u64,
    /// Encoded video bytes received (without headers).
    pub bytes_received: u64,
    /// Time from the start of the viewer run to its end (including retry waits).
    pub elapsed: Duration,
    /// Why the receive loop ended.
    pub exit: ViewerExit,
    /// Decoder implementation reported by kessel-video.
    pub decoder: String,
    /// Number of successful reconnections after the first connection.
    pub reconnects: u32,
}

impl Default for ViewerSummary {
    fn default() -> Self {
        ViewerSummary {
            title: String::new(),
            width: 0,
            height: 0,
            fps: 0,
            frames_decoded: 0,
            frames_received: 0,
            keyframes: 0,
            decode_errors: 0,
            keyframe_requests: 0,
            bytes_received: 0,
            elapsed: Duration::ZERO,
            exit: ViewerExit::EndOfStream,
            decoder: String::new(),
            reconnects: 0,
        }
    }
}

fn print_viewer_summary(summary: &ViewerSummary) {
    let seconds = summary.elapsed.as_secs_f64();
    let fps = if seconds > 0.0 {
        summary.frames_decoded as f64 / seconds
    } else {
        0.0
    };
    let mbit_s = if seconds > 0.0 {
        summary.bytes_received as f64 * 8.0 / seconds / 1_000_000.0
    } else {
        0.0
    };
    let stream = if summary.width > 0 {
        format!(
            "\"{}\" {}x{} @ {} fps, ",
            summary.title, summary.width, summary.height, summary.fps
        )
    } else {
        String::new()
    };
    let reconnects = if summary.reconnects > 0 {
        format!(", {} reconnects", summary.reconnects)
    } else {
        String::new()
    };
    println!(
        "Viewer summary: {stream}{} frames decoded ({} received, {} keyframes), {} decode errors, {} keyframe requests{reconnects}, {:.2} MB, {:.1} fps, {:.2} Mbit/s, decoder {}, exit {:?}",
        summary.frames_decoded,
        summary.frames_received,
        summary.keyframes,
        summary.decode_errors,
        summary.keyframe_requests,
        summary.bytes_received as f64 / 1_000_000.0,
        fps,
        mbit_s,
        summary.decoder,
        summary.exit
    );
}

fn save_snapshot(path: &Path, frame: &VideoFrame) -> Result<(), String> {
    let (width, height, rgba) = frame_to_rgba(frame)?;
    write_png_rgba(path, width, height, &rgba)
        .map_err(|e| format!("write snapshot {}: {e}", path.display()))?;
    println!("Snapshot saved to {} ({width}x{height})", path.display());
    Ok(())
}

fn connect_to_host(address: &str) -> Result<(TcpStream, SocketAddr), String> {
    let addresses: Vec<SocketAddr> = address
        .to_socket_addrs()
        .map_err(|e| format!("could not resolve {address}: {e}"))?
        .collect();
    if addresses.is_empty() {
        return Err(format!("{address} resolved to no addresses"));
    }
    let mut last_error = String::from("no address tried");
    for addr in addresses {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok((stream, addr));
            }
            Err(e) => last_error = format!("{addr}: {e}"),
        }
    }
    Err(format!(
        "could not connect to {address} ({last_error}); is the host running and reachable?"
    ))
}

/// A failed connection attempt. `terminal` errors cannot be fixed by retrying (for example
/// an encryption setting mismatch), so automated reconnect stops and shows the reason.
#[derive(Debug)]
struct ConnectError {
    message: String,
    terminal: bool,
}

impl ConnectError {
    fn retry(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            terminal: false,
        }
    }

    fn terminal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            terminal: true,
        }
    }
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<ConnectError> for String {
    fn from(error: ConnectError) -> Self {
        error.message
    }
}

/// Wraps a Noise handshake failure from `peer`. Only an encryption mismatch is terminal.
fn secure_connect_error(peer: SocketAddr, error: SecureError) -> ConnectError {
    let message = format!("connection to {peer} failed: {error}");
    if matches!(error, SecureError::EncryptionMismatch(_)) {
        ConnectError::terminal(message)
    } else {
        ConnectError::retry(message)
    }
}

fn connect_session(
    address: &str,
    psk: &Option<[u8; 32]>,
    allow_pairing_fallback: bool,
    encryption: bool,
) -> Result<(SecureConnection, SocketAddr), ConnectError> {
    let encryption = Encryption::from(encryption);
    let (stream, peer) = connect_to_host(address).map_err(ConnectError::retry)?;
    println!("Connected to {peer}; authenticating...");
    let conn = match psk {
        Some(psk) => match SecureConnection::connect_with(stream, psk, encryption) {
            Ok(conn) => conn,
            Err(SecureError::Handshake(reason)) if allow_pairing_fallback => {
                // The host may not know this saved code any more (for example after a new
                // host code). Pair on first contact on a fresh connection instead.
                println!(
                    "Saved pairing code was not accepted ({reason}); pairing on first contact..."
                );
                let (stream, peer) = connect_to_host(address).map_err(ConnectError::retry)?;
                SecureConnection::connect_pairing_with(stream, encryption)
                    .map_err(|e| secure_connect_error(peer, e))?
            }
            Err(e) => return Err(secure_connect_error(peer, e)),
        },
        None => SecureConnection::connect_pairing_with(stream, encryption)
            .map_err(|e| secure_connect_error(peer, e))?,
    };
    conn.log_established(peer);
    Ok((conn, peer))
}

/// Saves a pairing code received from the host after approval and returns its key.
fn save_paired_code(address: &str, code: &str) -> Option<[u8; 32]> {
    match config::save_viewer_profile(&config::data_dir(), address, code) {
        Ok(profile) => {
            println!(
                "Paired with {address}. Saved pairing code: {}",
                profile.code
            );
            psk_from_code(&profile.code).ok()
        }
        Err(e) => {
            println!("Could not save the pairing code for {address}: {e}");
            psk_from_code(code).ok()
        }
    }
}

/// Delay before the next connection attempt after `failures` consecutive failures: 0.25, 0.5, 1,
/// 2, 4 and then 5 seconds. A short first delay makes a reconnect after a host reboot quick.
fn retry_delay(failures: u32) -> Duration {
    const STEPS_MS: [u64; 6] = [250, 500, 1_000, 2_000, 4_000, 5_000];
    let index = (failures as usize).min(STEPS_MS.len() - 1);
    Duration::from_millis(STEPS_MS[index])
}

/// Waits `delay` or until `stop` is set or `deadline` passes. Returns true when stopped.
fn wait_for_retry(
    stop: &AtomicBool,
    delay: Duration,
    deadline: Option<Instant>,
    started: Instant,
) -> Result<bool, String> {
    let until = Instant::now() + delay;
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(true);
        }
        let now = Instant::now();
        if let Some(deadline) = deadline
            && now >= deadline
        {
            return Err(format!(
                "timed out after {:.1} s while waiting to reconnect",
                started.elapsed().as_secs_f64()
            ));
        }
        if now >= until {
            return Ok(false);
        }
        let mut step = until - now;
        if let Some(deadline) = deadline {
            step = step.min(deadline - now);
        }
        thread::sleep(step.min(WAIT_SLICE));
    }
}

/// Accumulates statistics across reconnects so the final summary covers the whole run.
#[derive(Default)]
struct ViewerTotals {
    frames_decoded: u64,
    frames_received: u64,
    keyframes: u64,
    decode_errors: u64,
    keyframe_requests: u64,
    bytes_received: u64,
    connections: u32,
    title: String,
    width: u16,
    height: u16,
    fps: u8,
    decoder: String,
}

impl ViewerTotals {
    fn add(&mut self, summary: ViewerSummary) {
        self.frames_decoded += summary.frames_decoded;
        self.frames_received += summary.frames_received;
        self.keyframes += summary.keyframes;
        self.decode_errors += summary.decode_errors;
        self.keyframe_requests += summary.keyframe_requests;
        self.bytes_received += summary.bytes_received;
        if !summary.title.is_empty() {
            self.title = summary.title;
            self.width = summary.width;
            self.height = summary.height;
            self.fps = summary.fps;
        }
        if !summary.decoder.is_empty() && summary.decoder != "not opened" {
            self.decoder = summary.decoder;
        }
    }

    fn into_summary(self, elapsed: Duration, exit: ViewerExit) -> ViewerSummary {
        let decoder = if self.decoder.is_empty() {
            "not opened".into()
        } else {
            self.decoder
        };
        ViewerSummary {
            title: self.title,
            width: self.width,
            height: self.height,
            fps: self.fps,
            frames_decoded: self.frames_decoded,
            frames_received: self.frames_received,
            keyframes: self.keyframes,
            decode_errors: self.decode_errors,
            keyframe_requests: self.keyframe_requests,
            bytes_received: self.bytes_received,
            elapsed,
            exit,
            decoder,
            reconnects: self.connections.saturating_sub(1),
        }
    }
}

/// Dials the host and runs the viewer: a headless receive loop or the interactive window.
pub fn run_viewer(options: ViewerOptions) -> Result<(), String> {
    // An empty code means the PC has not paired with this host yet: connect for first contact
    // pairing and let the host's approved code be saved below.
    let psk = if options.code.trim().is_empty() {
        None
    } else {
        Some(psk_from_code(&options.code).map_err(|e| format!("invalid --code value: {e}"))?)
    };
    if options.headless {
        run_headless(options, &psk)
    } else {
        run_gui(options, psk)
    }
}

/// Live stream statistics shown in the viewer title bar.
#[derive(Clone, Debug, Default, PartialEq)]
struct ViewerStats {
    /// Decoded frames per second, measured locally over a short window.
    fps: f32,
    /// Frames that arrived complete but did not come out of the decoder.
    drops: u64,
    /// Decoder implementation name from kessel-video ("Hardware", "Software", ...).
    codec: String,
    /// App version reported by the host via `Message::Version`.
    host_version: Option<String>,
    /// True when the host runs a different RustUnion version than this PC.
    version_mismatch: bool,
}

struct ReceiveControl<'a> {
    stop: &'a AtomicBool,
    exit_after_frames: Option<u64>,
    deadline: Option<Instant>,
    software_decode: bool,
    input: &'a InputQueue,
    /// Play system audio from the host (never true in headless mode).
    audio: bool,
    /// Sync clipboard text with the host (never true in headless mode).
    clipboard: bool,
    /// Files dropped on the viewer window, waiting to be sent to the host.
    uploads: &'a Mutex<Vec<PathBuf>>,
    on_info: &'a mut dyn FnMut(&StreamInfo),
    on_frame: &'a mut dyn FnMut(VideoFrame),
    on_stats: &'a mut dyn FnMut(&ViewerStats),
    /// Called with the confirmation code while the user on the host has not approved yet.
    on_approval: &'a mut dyn FnMut(&str),
    /// Called with this host's pairing code after the user on the host approved a first-contact
    /// pairing connection.
    on_paired: &'a mut dyn FnMut(&str),
}

/// One file being streamed to the host in chunks.
struct ActiveUpload {
    id: u32,
    name: String,
    size: u64,
    file: File,
    sent: u64,
}

/// File name sent in a `FileOffer`, cut to the protocol limit on a UTF-8 boundary.
fn upload_name(path: &Path) -> Option<String> {
    let raw = path.file_name()?.to_string_lossy();
    let cleaned = raw.replace('\0', "");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_FILE_NAME_LEN {
        return Some(trimmed.to_owned());
    }
    let mut end = MAX_FILE_NAME_LEN;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let cut = trimmed[..end].trim_end();
    if cut.is_empty() {
        None
    } else {
        Some(cut.to_owned())
    }
}

fn start_upload(path: &Path, id: u32) -> Result<ActiveUpload, String> {
    let Some(name) = upload_name(path) else {
        return Err(format!(
            "cannot upload {}: no usable file name",
            path.display()
        ));
    };
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("cannot upload {}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("cannot upload {}: not a file", path.display()));
    }
    let size = metadata.len();
    if size > MAX_FILE_SIZE {
        return Err(format!(
            "cannot upload {}: file is too large ({size} bytes; the limit is {MAX_FILE_SIZE})",
            path.display()
        ));
    }
    let file = File::open(path).map_err(|e| format!("cannot upload {}: {e}", path.display()))?;
    Ok(ActiveUpload {
        id,
        name,
        size,
        file,
        sent: 0,
    })
}

fn request_keyframe(
    decoder: &mut Box<dyn VideoDecoder>,
    waiting_keyframe: &mut bool,
    summary: &mut ViewerSummary,
    conn: &mut SecureConnection,
    last_request: &mut Option<Instant>,
) -> Result<(), String> {
    *waiting_keyframe = true;
    decoder.reset();
    let now = Instant::now();
    let due =
        last_request.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(400));
    if due {
        let message =
            encode_message(&Message::RequestKeyframe).map_err(|e| format!("protocol: {e}"))?;
        conn.send(&message)
            .map_err(|e| format!("send keyframe request: {e}"))?;
        summary.keyframe_requests += 1;
        *last_request = Some(now);
    }
    Ok(())
}

fn receive_stream(
    conn: &mut SecureConnection,
    ctl: &mut ReceiveControl<'_>,
) -> Result<ViewerSummary, String> {
    let started = Instant::now();
    let info_deadline = started + Duration::from_secs(20);
    let expected_confirmation = conn.confirmation_code().to_string();
    let pairing_connection = conn.pairing();
    let mut paired_received = false;
    let mut summary = ViewerSummary::default();
    let mut assembler = FrameAssembler::new();
    let mut info: Option<StreamInfo> = None;
    let mut decoder: Option<Box<dyn VideoDecoder>> = None;
    let mut waiting_keyframe = true;
    let mut last_keyframe_request: Option<Instant> = None;
    let mut liveness = Liveness::new(started);
    // True between the host's approval code and its answer; the info deadline does not run
    // while the user on the other PC is deciding.
    let mut approval_pending = false;
    let mut stats = ViewerStats::default();
    let mut stats_window_started = Instant::now();
    let mut stats_window_frames: u64 = 0;
    let clipboard_io = SystemClipboard;
    let mut clipboard = if ctl.clipboard {
        Some(ClipboardSync::start(&clipboard_io))
    } else {
        None
    };
    let mut player: Option<AudioPlayer> = None;
    let mut audio_failed = false;
    let mut next_upload_id: u32 = 1;
    let mut active_upload: Option<ActiveUpload> = None;
    let exit;
    let request = encode_message(&Message::ConnectRequest {
        name: crate::discovery::computer_name(),
    })
    .map_err(|e| format!("protocol: {e}"))?;
    conn.send(&request)
        .map_err(|e| format!("send connect request: {e}"))?;

    'stream: loop {
        if ctl.stop.load(Ordering::Acquire) {
            exit = ViewerExit::Stopped;
            break;
        }
        if let Some(limit) = ctl.exit_after_frames
            && summary.frames_decoded >= limit
        {
            exit = ViewerExit::FrameLimit;
            break;
        }
        if let Some(deadline) = ctl.deadline
            && Instant::now() >= deadline
        {
            return Err(format!(
                "timed out after {:.1} s ({} frames decoded, {} received)",
                started.elapsed().as_secs_f64(),
                summary.frames_decoded,
                summary.frames_received
            ));
        }
        let now = Instant::now();
        if info.is_some() && liveness.peer_dead(now) {
            exit = ViewerExit::EndOfStream;
            break;
        }
        // Keepalives only start once the stream is up; before that (waiting for stream info or
        // for approval on the other PC) the viewer sends nothing, so the host's decision to
        // deny reaches an idle, empty receive buffer.
        if info.is_some() && liveness.keepalive_due(now) {
            let keepalive =
                encode_message(&Message::KeepAlive).map_err(|e| format!("protocol: {e}"))?;
            match conn.send(&keepalive) {
                Ok(()) => liveness.mark_sent(now),
                Err(error)
                    if info.is_some()
                        && (is_peer_gone(&error) || matches!(error, SecureError::Io(_))) =>
                {
                    exit = ViewerExit::EndOfStream;
                    break;
                }
                Err(error) => return Err(format!("send keepalive: {error}")),
            }
        }
        // Forward queued mouse and keyboard actions. Actions before stream info or for a view-only
        // host are dropped.
        while let Some(action) = ctl.input.pop() {
            let Some(stream_info) = info.as_ref() else {
                continue;
            };
            if !stream_info.input_enabled {
                continue;
            }
            let message =
                encode_message(&action.to_message()).map_err(|e| format!("protocol: {e}"))?;
            if let Err(error) = conn.send(&message) {
                if is_peer_gone(&error) || matches!(error, SecureError::Io(_)) {
                    exit = ViewerExit::EndOfStream;
                    break 'stream;
                }
                return Err(format!("send input: {error}"));
            }
        }
        if info.is_some() {
            if let Some(sync) = clipboard.as_mut()
                && let Some(text) = sync.poll(&clipboard_io, Instant::now())
                && ClipboardSync::valid_text(&text)
            {
                let message = encode_message(&Message::ClipboardText { text })
                    .map_err(|e| format!("protocol: {e}"))?;
                match conn.send(&message) {
                    Ok(()) => {}
                    Err(error) if is_peer_gone(&error) || matches!(error, SecureError::Io(_)) => {
                        exit = ViewerExit::EndOfStream;
                        break 'stream;
                    }
                    Err(error) => return Err(format!("send clipboard: {error}")),
                }
            }
            if active_upload.is_none() {
                let next_path = {
                    let mut queue = ctl.uploads.lock().unwrap_or_else(|e| e.into_inner());
                    if queue.is_empty() {
                        None
                    } else {
                        Some(queue.remove(0))
                    }
                };
                if let Some(path) = next_path {
                    match start_upload(&path, next_upload_id) {
                        Ok(upload) => {
                            next_upload_id = next_upload_id.wrapping_add(1);
                            println!(
                                "Sending file \"{}\" ({} bytes) to host...",
                                upload.name, upload.size
                            );
                            let offer = encode_message(&Message::FileOffer {
                                id: upload.id,
                                name: upload.name.clone(),
                                size: upload.size,
                            })
                            .map_err(|e| format!("protocol: {e}"))?;
                            match conn.send(&offer) {
                                Ok(()) => active_upload = Some(upload),
                                Err(error)
                                    if is_peer_gone(&error)
                                        || matches!(error, SecureError::Io(_)) =>
                                {
                                    exit = ViewerExit::EndOfStream;
                                    break 'stream;
                                }
                                Err(error) => {
                                    return Err(format!("send file offer: {error}"));
                                }
                            }
                        }
                        Err(error) => warn!("{error}"),
                    }
                }
            }
            if active_upload.is_some() {
                let mut upload_finished = false;
                if let Some(upload) = active_upload.as_mut() {
                    for _ in 0..2 {
                        if upload.sent >= upload.size {
                            upload_finished = true;
                            break;
                        }
                        let remaining =
                            (upload.size - upload.sent).min(MAX_FILE_CHUNK as u64) as usize;
                        let mut buffer = vec![0u8; remaining];
                        let read = match upload.file.read(&mut buffer) {
                            Ok(0) => {
                                warn!(
                                    "file \"{}\" ended after {} of {} bytes",
                                    upload.name, upload.sent, upload.size
                                );
                                upload_finished = true;
                                break;
                            }
                            Ok(read) => read,
                            Err(error) => {
                                warn!("could not read file \"{}\": {error}", upload.name);
                                upload_finished = true;
                                break;
                            }
                        };
                        buffer.truncate(read);
                        let chunk = encode_message(&Message::FileChunk {
                            id: upload.id,
                            data: buffer,
                        })
                        .map_err(|e| format!("protocol: {e}"))?;
                        match conn.send(&chunk) {
                            Ok(()) => {
                                upload.sent += read as u64;
                                if upload.sent >= upload.size {
                                    upload_finished = true;
                                    break;
                                }
                            }
                            Err(error)
                                if is_peer_gone(&error) || matches!(error, SecureError::Io(_)) =>
                            {
                                exit = ViewerExit::EndOfStream;
                                break 'stream;
                            }
                            Err(error) => return Err(format!("send file chunk: {error}")),
                        }
                    }
                    if upload_finished {
                        let done = encode_message(&Message::FileDone { id: upload.id })
                            .map_err(|e| format!("protocol: {e}"))?;
                        let complete = upload.sent >= upload.size;
                        let name = upload.name.clone();
                        match conn.send(&done) {
                            Ok(()) => {
                                if complete {
                                    println!(
                                        "File \"{name}\" sent to host (waiting for confirmation)"
                                    );
                                }
                            }
                            Err(error)
                                if is_peer_gone(&error) || matches!(error, SecureError::Io(_)) =>
                            {
                                exit = ViewerExit::EndOfStream;
                                break 'stream;
                            }
                            Err(error) => {
                                return Err(format!("send file done: {error}"));
                            }
                        }
                    }
                }
                if upload_finished {
                    active_upload = None;
                }
            }
        }
        if info.is_none() && !approval_pending && Instant::now() >= info_deadline {
            return Err("timed out waiting for stream info from the host".into());
        }
        let bytes = match conn.poll_recv() {
            Ok(Some(bytes)) => {
                liveness.mark_received(Instant::now());
                bytes
            }
            Ok(None) => continue,
            Err(SecureError::PeerClosed) => {
                if info.is_some() {
                    exit = ViewerExit::EndOfStream;
                    break;
                }
                return Err(
                    "host closed the connection before sending stream info (wrong pairing code, or capture could not start)"
                        .into(),
                );
            }
            Err(SecureError::Io(e)) if is_disconnect_kind(e.kind()) && info.is_some() => {
                exit = ViewerExit::EndOfStream;
                break;
            }
            Err(e) => return Err(format!("receive from host: {e}")),
        };
        let message =
            decode_message(&bytes).map_err(|e| format!("protocol error from host: {e}"))?;
        match message {
            Message::StreamInfo(new_info) => {
                if info.is_some() {
                    return Err("host sent stream info twice".into());
                }
                if pairing_connection && !paired_received {
                    return Err(
                        "host approved the connection without sending its pairing code".into(),
                    );
                }
                println!(
                    "Stream: \"{}\" {}x{} @ {} fps (H.264, {})",
                    new_info.title,
                    new_info.width,
                    new_info.height,
                    new_info.fps,
                    if new_info.input_enabled {
                        "remote control"
                    } else {
                        "view only"
                    }
                );
                let backend = system_backend()?;
                let mut config = DecoderConfig::new(VideoCodec::H264);
                config.output = PixelFormat::Bgra;
                config.implementation = if ctl.software_decode {
                    ImplPreference::SoftwareOnly
                } else {
                    ImplPreference::PreferHardware
                };
                let new_decoder = backend
                    .decoder(config, no_wake())
                    .map_err(|e| format!("could not open H.264 decoder: {e}"))?;
                decoder = Some(new_decoder);
                summary.title = new_info.title.clone();
                summary.width = new_info.width;
                summary.height = new_info.height;
                summary.fps = new_info.fps;
                info = Some(new_info.clone());
                (ctl.on_info)(&new_info);
                let version = encode_message(&Message::Version {
                    app: env!("CARGO_PKG_VERSION").to_owned(),
                })
                .map_err(|e| format!("protocol: {e}"))?;
                match conn.send(&version) {
                    Ok(()) => {}
                    Err(error) if is_peer_gone(&error) || matches!(error, SecureError::Io(_)) => {
                        exit = ViewerExit::EndOfStream;
                        break;
                    }
                    Err(error) => return Err(format!("send version: {error}")),
                }
                stats_window_started = Instant::now();
                stats_window_frames = 0;
                (ctl.on_stats)(&stats);
            }
            Message::VideoChunk(chunk) => {
                let Some(stream_info) = info.as_ref() else {
                    return Err("received video before stream info".into());
                };
                if chunk.width != stream_info.width || chunk.height != stream_info.height {
                    return Err(format!(
                        "frame size {}x{} does not match stream info {}x{}",
                        chunk.width, chunk.height, stream_info.width, stream_info.height
                    ));
                }
                let Some(frame) = assembler
                    .push(chunk)
                    .map_err(|e| format!("protocol error: {e}"))?
                else {
                    continue;
                };
                let Some(dec) = decoder.as_mut() else {
                    return Err("internal error: stream info did not open a decoder".into());
                };
                summary.frames_received += 1;
                summary.bytes_received += frame.data.len() as u64;
                let keyframe = frame.keyframe;
                if keyframe {
                    summary.keyframes += 1;
                }
                if waiting_keyframe && !keyframe {
                    continue;
                }
                // Move the assembled frame into the decoder instead of cloning its bytes.
                let input =
                    EncodedInput::new(VideoCodec::H264, frame.data, keyframe, frame.capture_us);
                match dec.submit(input) {
                    Ok(()) => waiting_keyframe = false,
                    Err(DecodeError::Busy) => {
                        warn!("decoder input queue full; waiting for a keyframe");
                        request_keyframe(
                            dec,
                            &mut waiting_keyframe,
                            &mut summary,
                            conn,
                            &mut last_keyframe_request,
                        )?;
                        continue;
                    }
                    Err(DecodeError::NeedKeyframe) => {
                        request_keyframe(
                            dec,
                            &mut waiting_keyframe,
                            &mut summary,
                            conn,
                            &mut last_keyframe_request,
                        )?;
                        continue;
                    }
                    Err(e) => {
                        summary.decode_errors += 1;
                        warn!("decoder rejected frame: {e}");
                        request_keyframe(
                            dec,
                            &mut waiting_keyframe,
                            &mut summary,
                            conn,
                            &mut last_keyframe_request,
                        )?;
                        continue;
                    }
                }
                let mut latest: Option<VideoFrame> = None;
                let mut poll_failed = false;
                let mut poll_errors = 0u64;
                while let Some(result) = dec.poll() {
                    match result {
                        Ok(frame) => latest = Some(frame),
                        Err(e) => {
                            poll_failed = true;
                            poll_errors += 1;
                            if !matches!(e, DecodeError::Busy | DecodeError::EndOfStream) {
                                warn!("decode error: {e}");
                            }
                        }
                    }
                }
                summary.decode_errors += poll_errors;
                if poll_failed {
                    request_keyframe(
                        dec,
                        &mut waiting_keyframe,
                        &mut summary,
                        conn,
                        &mut last_keyframe_request,
                    )?;
                    continue;
                }
                if summary.decoder.is_empty()
                    && let Some(implementation) = dec.implementation()
                {
                    summary.decoder = format!("{implementation:?}");
                    stats.codec = summary.decoder.clone();
                    (ctl.on_stats)(&stats);
                }
                if let Some(frame) = latest {
                    summary.frames_decoded += 1;
                    stats_window_frames += 1;
                    let now_stats = Instant::now();
                    let elapsed = now_stats.duration_since(stats_window_started);
                    if elapsed >= Duration::from_millis(500) {
                        stats.fps = (stats_window_frames as f64 / elapsed.as_secs_f64()) as f32;
                        stats.drops = summary
                            .frames_received
                            .saturating_sub(summary.frames_decoded);
                        stats_window_started = now_stats;
                        stats_window_frames = 0;
                        (ctl.on_stats)(&stats);
                    }
                    (ctl.on_frame)(frame);
                }
            }
            Message::KeepAlive => {}
            Message::Version { app } => {
                let mismatch = app != env!("CARGO_PKG_VERSION");
                if mismatch {
                    warn!(
                        "host runs RustUnion {app} but this PC runs {}; update one PC so both run the same version",
                        env!("CARGO_PKG_VERSION")
                    );
                }
                stats.host_version = Some(app);
                stats.version_mismatch = mismatch;
                (ctl.on_stats)(&stats);
            }
            Message::ClipboardText { text } => {
                if let Some(sync) = clipboard.as_mut()
                    && !sync.receive(&clipboard_io, &text)
                {
                    warn!("clipboard text from the host could not be applied (busy or invalid)");
                }
            }
            Message::AudioFormat {
                sample_rate,
                channels,
                bits,
            } => {
                if ctl.audio && player.is_none() && !audio_failed {
                    if bits != 16 {
                        warn!("host audio is {bits} bit; only 16-bit PCM is supported");
                        audio_failed = true;
                    } else {
                        match AudioPlayer::open(sample_rate, channels) {
                            Ok(opened) => {
                                println!(
                                    "System audio from host: {sample_rate} Hz, {channels} channel(s)"
                                );
                                player = Some(opened);
                            }
                            Err(error) => {
                                warn!("system audio playback unavailable: {error}");
                                audio_failed = true;
                            }
                        }
                    }
                }
            }
            Message::AudioChunk { data } => {
                if let Some(opened) = player.as_mut() {
                    opened.push(&data);
                }
            }
            Message::FileAck { id, ok } => {
                if ok {
                    println!("Host accepted file transfer {id}");
                } else {
                    warn!("Host rejected file transfer {id}");
                    if active_upload.as_ref().is_some_and(|upload| upload.id == id) {
                        let name = active_upload
                            .take()
                            .map(|upload| upload.name)
                            .unwrap_or_default();
                        warn!("Upload of \"{name}\" aborted");
                    }
                }
            }
            Message::FileOffer { .. } | Message::FileChunk { .. } | Message::FileDone { .. } => {
                warn!("ignoring unexpected file transfer message from the host");
            }
            Message::Goodbye => {
                exit = ViewerExit::EndOfStream;
                break;
            }
            Message::ApproveCode { code } => {
                if info.is_some() {
                    return Err("host sent an approval code after the stream started".into());
                }
                // Both PCs derive this code from the encrypted handshake. A different code
                // means the approval did not come from the host this PC thinks it reached.
                if code != expected_confirmation {
                    return Err(format!(
                        "confirmation code mismatch: this PC expected {expected_confirmation}, the other PC sent {code}; update RustUnion on both PCs to the same version"
                    ));
                }
                approval_pending = true;
                (ctl.on_approval)(&code);
            }
            Message::Paired { code } => {
                if info.is_some() || !approval_pending || !pairing_connection {
                    return Err("host sent a pairing code when no pairing was in progress".into());
                }
                paired_received = true;
                (ctl.on_paired)(&code);
            }
            Message::ApprovalDenied => {
                exit = ViewerExit::Denied;
                break;
            }
            Message::RequestKeyframe
            | Message::PointerMove { .. }
            | Message::PointerButton { .. }
            | Message::PointerScroll { .. }
            | Message::Key { .. }
            | Message::InputReset
            | Message::ConnectRequest { .. } => {
                return Err("host sent a viewer-only message".into());
            }
        }
    }

    summary.elapsed = started.elapsed();
    summary.exit = exit;
    if summary.decoder.is_empty() {
        summary.decoder = "not opened".into();
    }
    Ok(summary)
}

fn run_headless(options: ViewerOptions, psk: &Option<[u8; 32]>) -> Result<(), String> {
    if !options.reconnect {
        return run_headless_once(&options, psk);
    }
    let mut psk = *psk;
    let stop = AtomicBool::new(false);
    let input = InputQueue::new();
    let started = Instant::now();
    let deadline = options.timeout.map(|timeout| started + timeout);
    let mut totals = ViewerTotals::default();
    let mut latest: Option<VideoFrame> = None;
    let mut failures: u32 = 0;
    let mut reached_frame_limit = false;
    let mut denied_by_host = false;

    loop {
        if let Some(deadline) = deadline
            && Instant::now() >= deadline
        {
            return Err(format!(
                "timed out after {:.1} s ({} frames decoded over {} connection(s))",
                started.elapsed().as_secs_f64(),
                totals.frames_decoded,
                totals.connections
            ));
        }
        let remaining = options
            .exit_after_frames
            .map(|limit| limit.saturating_sub(totals.frames_decoded));
        if remaining == Some(0) {
            reached_frame_limit = true;
            break;
        }
        match connect_session(
            &options.address,
            &psk,
            options.allow_pairing_fallback,
            options.encryption,
        ) {
            Ok((mut conn, peer)) => {
                failures = 0;
                if totals.connections > 0 {
                    println!(
                        "Reconnected to {peer} (connection {})",
                        totals.connections + 1
                    );
                }
                totals.connections += 1;
                input.clear();
                let session = {
                    let uploads = Mutex::new(Vec::new());
                    let mut on_stats = |_stats: &ViewerStats| {};
                    let mut on_info = |_info: &StreamInfo| {};
                    let mut on_frame = |frame: VideoFrame| {
                        latest = Some(frame);
                    };
                    let mut on_approval = |code: &str| {
                        println!("Waiting for approval on the other PC. Confirmation code: {code}");
                    };
                    let mut on_paired = |code: &str| {
                        if let Some(new_psk) = save_paired_code(&options.address, code) {
                            psk = Some(new_psk);
                        }
                    };
                    let mut ctl = ReceiveControl {
                        stop: &stop,
                        exit_after_frames: remaining,
                        deadline,
                        software_decode: options.software_decode,
                        input: &input,
                        audio: false,
                        clipboard: false,
                        uploads: &uploads,
                        on_info: &mut on_info,
                        on_frame: &mut on_frame,
                        on_stats: &mut on_stats,
                        on_approval: &mut on_approval,
                        on_paired: &mut on_paired,
                    };
                    receive_stream(&mut conn, &mut ctl)
                };
                drop(conn);
                input.clear();
                match session {
                    Ok(summary) => {
                        let reached_limit =
                            remaining.is_some_and(|remaining| summary.frames_decoded >= remaining);
                        let exit = summary.exit;
                        totals.add(summary);
                        if reached_limit {
                            reached_frame_limit = true;
                            break;
                        }
                        if exit == ViewerExit::Stopped {
                            break;
                        }
                        if exit == ViewerExit::Denied {
                            denied_by_host = true;
                            break;
                        }
                        if let Some(deadline) = deadline
                            && Instant::now() >= deadline
                        {
                            return Err(format!(
                                "timed out after {:.1} s ({} frames decoded over {} connection(s))",
                                started.elapsed().as_secs_f64(),
                                totals.frames_decoded,
                                totals.connections
                            ));
                        }
                        let delay = retry_delay(failures);
                        failures = failures.saturating_add(1);
                        println!(
                            "Host disconnected ({exit:?}); reconnecting in {:.1} s (attempt {failures})...",
                            delay.as_secs_f64()
                        );
                        if wait_for_retry(&stop, delay, deadline, started)? {
                            break;
                        }
                    }
                    Err(error) => {
                        if let Some(deadline) = deadline
                            && Instant::now() >= deadline
                        {
                            return Err(format!(
                                "timed out after {:.1} s ({} frames decoded over {} connection(s))",
                                started.elapsed().as_secs_f64(),
                                totals.frames_decoded,
                                totals.connections
                            ));
                        }
                        let delay = retry_delay(failures);
                        failures = failures.saturating_add(1);
                        println!(
                            "Connection lost: {error}; reconnecting in {:.1} s (attempt {failures})...",
                            delay.as_secs_f64()
                        );
                        if wait_for_retry(&stop, delay, deadline, started)? {
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                if error.terminal {
                    return Err(error.into());
                }
                let delay = retry_delay(failures);
                failures = failures.saturating_add(1);
                println!(
                    "Connection failed: {error}; reconnecting in {:.1} s (attempt {failures})...",
                    delay.as_secs_f64()
                );
                if wait_for_retry(&stop, delay, deadline, started)? {
                    break;
                }
            }
        }
    }

    let exit = if reached_frame_limit {
        ViewerExit::FrameLimit
    } else if denied_by_host {
        ViewerExit::Denied
    } else {
        ViewerExit::Stopped
    };
    let summary = totals.into_summary(started.elapsed(), exit);
    if let Some(path) = &options.snapshot {
        let frame = latest.ok_or_else(|| "no decoded frame to save with --snapshot".to_string())?;
        save_snapshot(path, &frame)?;
    }
    print_viewer_summary(&summary);
    if denied_by_host {
        return Err("the other PC denied the connection".into());
    }
    if let Some(limit) = options.exit_after_frames
        && summary.frames_decoded < limit
    {
        return Err(format!(
            "stream ended after {} of {limit} requested frames (exit {:?})",
            summary.frames_decoded, summary.exit
        ));
    }
    Ok(())
}

fn run_headless_once(options: &ViewerOptions, psk: &Option<[u8; 32]>) -> Result<(), String> {
    let (mut conn, _peer) = connect_session(
        &options.address,
        psk,
        options.allow_pairing_fallback,
        options.encryption,
    )?;
    let stop = AtomicBool::new(false);
    let input = InputQueue::new();
    let started = Instant::now();
    let deadline = options.timeout.map(|timeout| started + timeout);
    let mut latest: Option<VideoFrame> = None;
    let summary = {
        let uploads = Mutex::new(Vec::new());
        let mut on_stats = |_stats: &ViewerStats| {};
        let mut on_info = |_info: &StreamInfo| {};
        let mut on_frame = |frame: VideoFrame| {
            latest = Some(frame);
        };
        let mut on_approval = |code: &str| {
            println!("Waiting for approval on the other PC. Confirmation code: {code}");
        };
        let mut on_paired = |code: &str| {
            save_paired_code(&options.address, code);
        };
        let mut ctl = ReceiveControl {
            stop: &stop,
            exit_after_frames: options.exit_after_frames,
            deadline,
            software_decode: options.software_decode,
            input: &input,
            audio: false,
            clipboard: false,
            uploads: &uploads,
            on_info: &mut on_info,
            on_frame: &mut on_frame,
            on_stats: &mut on_stats,
            on_approval: &mut on_approval,
            on_paired: &mut on_paired,
        };
        receive_stream(&mut conn, &mut ctl)?
    };
    print_viewer_summary(&summary);
    if summary.exit == ViewerExit::Denied {
        return Err("the other PC denied the connection".into());
    }
    if let Some(path) = &options.snapshot {
        let frame = latest.ok_or_else(|| "no decoded frame to save with --snapshot".to_string())?;
        save_snapshot(path, &frame)?;
    }
    if let Some(limit) = options.exit_after_frames
        && summary.frames_decoded < limit
    {
        return Err(format!(
            "stream ended after {} of {limit} requested frames (exit {:?})",
            summary.frames_decoded, summary.exit
        ));
    }
    Ok(())
}

/// Connection state shown in the viewer title bar and as an overlay on the last frame.
#[derive(Clone, Debug)]
enum ViewerStatus {
    Connecting {
        attempt: u32,
    },
    /// The host shows a code and waits for its user to approve this viewer.
    WaitingApproval {
        code: String,
    },
    Connected(StreamInfo),
    Retrying {
        attempt: u32,
        delay: Duration,
        error: String,
    },
    Ended {
        reason: String,
    },
}

/// Event sent from the network/decoder thread to the window thread. Frame events only ask for a
/// repaint; title and status work happens only for state changes.
#[derive(Clone, Copy, Debug)]
enum ViewerEvent {
    Frame,
    State,
}

struct SharedState {
    status: ViewerStatus,
    frame: Option<Arc<VideoFrame>>,
    exit: Option<ViewerExit>,
    /// Increases on every state that is not `Connected`, so the window thread can clear local
    /// input state even when several status changes are coalesced into one event.
    epoch: u64,
    stats: ViewerStats,
}

struct SharedView {
    state: Mutex<SharedState>,
    proxy: EventLoopProxy<ViewerEvent>,
    /// Files dropped on the viewer window, waiting for the stream to send them.
    uploads: Mutex<Vec<PathBuf>>,
}

impl SharedView {
    fn notify(&self, event: ViewerEvent) {
        let _ = self.proxy.send_event(event);
    }

    fn set_status(&self, status: ViewerStatus) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(status, ViewerStatus::Connected(_)) {
            state.epoch = state.epoch.wrapping_add(1);
        }
        state.status = status;
        drop(state);
        self.notify(ViewerEvent::State);
    }

    fn set_frame(&self, frame: VideoFrame) {
        // Moving the frame into an Arc is O(1); the window thread clones only the Arc.
        self.state.lock().unwrap_or_else(|e| e.into_inner()).frame = Some(Arc::new(frame));
        self.notify(ViewerEvent::Frame);
    }

    fn set_stats(&self, stats: ViewerStats) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.stats == stats {
            return;
        }
        state.stats = stats;
        drop(state);
        self.notify(ViewerEvent::State);
    }

    fn queue_upload(&self, path: PathBuf) {
        self.uploads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(path);
    }

    fn finish(&self, exit: ViewerExit) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).exit = Some(exit);
        self.notify(ViewerEvent::State);
    }
}

/// Adds live stream statistics, pause state and the handoff hint to the base title.
fn viewer_title_with(
    status: &ViewerStatus,
    stats: &ViewerStats,
    paused: bool,
    handoff: bool,
) -> String {
    let mut title = viewer_title(status);
    if matches!(status, ViewerStatus::Connected(_)) {
        let mut parts: Vec<String> = Vec::new();
        if stats.fps > 0.0 || stats.drops > 0 {
            parts.push(format!("{:.0} fps", stats.fps));
            parts.push(format!("drops {}", stats.drops));
        }
        if stats.codec.is_empty() {
            parts.push("H264".into());
        } else {
            parts.push(format!("H264 {}", stats.codec));
        }
        if let Some(version) = &stats.host_version {
            parts.push(format!("host {version}"));
            if stats.version_mismatch {
                parts.push("update one PC".into());
            }
        }
        title.push_str(" — ");
        title.push_str(&parts.join(" · "));
        if paused {
            title.push_str(" — INPUT PAUSED (Ctrl+Shift+P resumes)");
        }
        if handoff {
            title.push_str(" — Ctrl+Shift+B: send back");
        }
    }
    title
}

fn viewer_title(status: &ViewerStatus) -> String {
    match status {
        ViewerStatus::Connecting { attempt } => {
            if *attempt <= 1 {
                "RustUnion — connecting ... (Ctrl+Alt+S settings)".into()
            } else {
                format!("RustUnion — connecting (attempt {attempt}) ... (Ctrl+Alt+S settings)")
            }
        }
        ViewerStatus::WaitingApproval { code } => {
            format!("RustUnion — waiting for approval — code {code} (Ctrl+Alt+Q exits)")
        }
        ViewerStatus::Connected(info) => {
            let mode = if info.input_enabled {
                "remote control (Ctrl+Alt+S settings, Ctrl+Alt+Q exits)"
            } else {
                "view only (Ctrl+Alt+S settings)"
            };
            format!(
                "RustUnion — \"{}\" {}x{} @ {} fps — {mode}",
                truncate_utf8(&info.title, 60),
                info.width,
                info.height,
                info.fps
            )
        }
        ViewerStatus::Retrying {
            attempt,
            delay,
            error,
        } => format!(
            "RustUnion — reconnecting in {:.1} s (attempt {attempt}): {} (Ctrl+Alt+S settings)",
            delay.as_secs_f64(),
            truncate_utf8(error, 90)
        ),
        // No truncation: an ended session can carry an actionable reason such as an
        // encryption setting mismatch, and the title must show all of it.
        ViewerStatus::Ended { reason } => {
            format!("RustUnion — disconnected: {reason} (Ctrl+Alt+S settings)")
        }
    }
}

/// Runs the connection in a background thread for the windowed viewer. It reconnects until `stop`
/// is set, publishes its state and latest frame through `shared`, and returns aggregated totals.
fn gui_supervisor(
    shared: &Arc<SharedView>,
    input: &Arc<InputQueue>,
    stop: &AtomicBool,
    options: &ViewerOptions,
    psk: Option<[u8; 32]>,
) -> ViewerSummary {
    let mut psk = psk;
    let started = Instant::now();
    let mut totals = ViewerTotals::default();
    let mut failures: u32 = 0;

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        shared.set_status(ViewerStatus::Connecting {
            attempt: failures.saturating_add(1),
        });
        match connect_session(
            &options.address,
            &psk,
            options.allow_pairing_fallback,
            options.encryption,
        ) {
            Ok((mut conn, peer)) => {
                failures = 0;
                if totals.connections > 0 {
                    println!(
                        "Reconnected to {peer} (connection {})",
                        totals.connections + 1
                    );
                }
                totals.connections += 1;
                input.clear();
                let session = {
                    let mut on_info = |info: &StreamInfo| {
                        shared.set_status(ViewerStatus::Connected(info.clone()));
                    };
                    let mut on_frame = |frame: VideoFrame| shared.set_frame(frame);
                    let mut on_stats = |stats: &ViewerStats| shared.set_stats(stats.clone());
                    let mut on_approval = |code: &str| {
                        shared.set_status(ViewerStatus::WaitingApproval {
                            code: code.to_owned(),
                        });
                    };
                    let mut on_paired = |code: &str| {
                        if let Some(new_psk) = save_paired_code(&options.address, code) {
                            psk = Some(new_psk);
                        }
                    };
                    let mut ctl = ReceiveControl {
                        stop,
                        exit_after_frames: options.exit_after_frames,
                        deadline: None,
                        software_decode: options.software_decode,
                        input,
                        audio: options.audio,
                        clipboard: options.clipboard,
                        uploads: &shared.uploads,
                        on_info: &mut on_info,
                        on_frame: &mut on_frame,
                        on_stats: &mut on_stats,
                        on_approval: &mut on_approval,
                        on_paired: &mut on_paired,
                    };
                    receive_stream(&mut conn, &mut ctl)
                };
                drop(conn);
                input.clear();
                let (exit, error) = match session {
                    Ok(summary) => {
                        let exit = summary.exit;
                        totals.add(summary);
                        (Some(exit), None)
                    }
                    Err(error) => (None, Some(error)),
                };
                if stop.load(Ordering::Acquire) || exit == Some(ViewerExit::Stopped) {
                    break;
                }
                if exit == Some(ViewerExit::Denied) {
                    shared.set_status(ViewerStatus::Ended {
                        reason: "The other PC declined the connection.".into(),
                    });
                    // Keep the window open with the reason in its title until the user closes
                    // it; the denied connection is never retried.
                    while !stop.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(50));
                    }
                    break;
                }
                let reason = error.unwrap_or_else(|| match exit {
                    Some(exit) => format!("stream ended ({exit:?})"),
                    None => "stream ended".into(),
                });
                if !options.reconnect || exit == Some(ViewerExit::FrameLimit) {
                    shared.set_status(ViewerStatus::Ended { reason });
                    break;
                }
                let delay = retry_delay(failures);
                failures = failures.saturating_add(1);
                println!(
                    "Host disconnected ({reason}); reconnecting in {:.1} s (attempt {failures})...",
                    delay.as_secs_f64()
                );
                shared.set_status(ViewerStatus::Retrying {
                    attempt: failures,
                    delay,
                    error: reason,
                });
                if wait_for_retry(stop, delay, None, started).unwrap_or(true) {
                    break;
                }
            }
            Err(error) => {
                if error.terminal {
                    shared.set_status(ViewerStatus::Ended {
                        reason: error.message,
                    });
                    // Keep the window open with the reason in its title until the user
                    // closes it; retrying cannot fix an encryption setting mismatch.
                    while !stop.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(50));
                    }
                    break;
                }
                if !options.reconnect {
                    shared.set_status(ViewerStatus::Ended {
                        reason: error.message,
                    });
                    break;
                }
                let delay = retry_delay(failures);
                failures = failures.saturating_add(1);
                println!(
                    "Connection failed: {error}; reconnecting in {:.1} s (attempt {failures})...",
                    delay.as_secs_f64()
                );
                shared.set_status(ViewerStatus::Retrying {
                    attempt: failures,
                    delay,
                    error: error.message,
                });
                if wait_for_retry(stop, delay, None, started).unwrap_or(true) {
                    break;
                }
            }
        }
    }

    let exit = if stop.load(Ordering::Acquire) {
        ViewerExit::Stopped
    } else {
        ViewerExit::EndOfStream
    };
    let summary = totals.into_summary(started.elapsed(), exit);
    shared.finish(exit);
    summary
}

/// Window background (`0x00RRGGBB`) behind letterbox bars and before the first frame.
const VIEWER_BACKGROUND: u32 = 0x0014_1C26;
/// Amber status bar shown over the last frame while the viewer is not connected.
const STATUS_BAR_COLOR: u32 = 0x00F5_9E0B;
/// Brightness kept for the dimmed last frame, in percent.
const DIM_PERCENT: u32 = 45;

/// Source taps for one output axis: the two neighbouring source pixels and the weight
/// (0..=256 out of 256) of the second one. Output pixel centres map to source pixel centres
/// and clamp at the edges, so the border pixels extend to the edge.
fn scale_taps(out_len: u32, src_len: u32) -> Vec<(usize, usize, u32)> {
    let out = out_len.max(1) as usize;
    let src = src_len.max(1) as usize;
    let max_pos = ((src - 1) << 8) as u64;
    (0..out)
        .map(|i| {
            // ((i + 0.5) * src / out - 0.5) in 8.8 fixed point.
            let num = (2 * i as u64 + 1) * src as u64 * 128;
            let pos = (num / out as u64).saturating_sub(128).min(max_pos);
            let idx = (pos >> 8) as usize;
            let next = (idx + 1).min(src - 1);
            (idx, next, (pos & 0xff) as u32)
        })
        .collect()
}

/// Blends four channel samples with the weights from [`scale_taps`].
#[inline]
fn blend_channel(t00: u32, t10: u32, t01: u32, t11: u32, fx: u32, fy: u32) -> u32 {
    let top = t00 * (256 - fx) + t10 * fx;
    let bottom = t01 * (256 - fx) + t11 * fx;
    (top * (256 - fy) + bottom * fy + (1 << 15)) >> 16
}

/// Scales a decoded BGRA or RGBA frame into `buffer` (softbuffer `0x00RRGGBB` pixels), centred
/// and letterboxed with [`fit_rect`]. Scaling uses bilinear interpolation so that a viewer
/// window that is slightly larger or smaller than the stream stays smooth instead of repeating
/// or dropping source pixels; a frame that exactly matches the target rect is copied pixel for
/// pixel. With `dim` the pixels are darkened so a status overlay reads clearly.
fn blit_frame(frame: &VideoFrame, buffer: &mut [u32], win_w: u32, win_h: u32, dim: bool) {
    let Some(planes) = frame.planes() else {
        return;
    };
    let (fw, fh) = (frame.width, frame.height);
    if fw == 0 || fh == 0 || win_w == 0 || win_h == 0 {
        return;
    }
    let bgra = match planes.format {
        PixelFormat::Bgra => true,
        PixelFormat::Rgba => false,
        _ => return,
    };
    let (ox, oy, dw, dh) = fit_rect(fw, fh, win_w, win_h);
    if dw == 0 || dh == 0 {
        return;
    }
    let (red, blue) = if bgra { (2, 0) } else { (0, 2) };
    let pixel = |r: u32, g: u32, b: u32| -> u32 {
        if dim {
            (r * DIM_PERCENT / 100) << 16 | (g * DIM_PERCENT / 100) << 8 | (b * DIM_PERCENT / 100)
        } else {
            (r << 16) | (g << 8) | b
        }
    };
    if dw == fw && dh == fh {
        // Exact size: copy the source pixels one to one.
        for dy in 0..dh {
            let row = planes.row(0, dy as usize, fw, fh);
            let out_start = (oy + dy) as usize * win_w as usize + ox as usize;
            let Some(out_row) = buffer.get_mut(out_start..out_start + dw as usize) else {
                break;
            };
            for (dx, px) in row.as_chunks::<4>().0.iter().take(dw as usize).enumerate() {
                out_row[dx] = pixel(u32::from(px[red]), u32::from(px[1]), u32::from(px[blue]));
            }
        }
        return;
    }
    let x_taps = scale_taps(dw, fw);
    let y_taps = scale_taps(dh, fh);
    for (dy, &(y0, y1, fy)) in y_taps.iter().enumerate() {
        let top = planes.row(0, y0, fw, fh);
        let bottom = planes.row(0, y1, fw, fh);
        let out_start = (oy as usize + dy) * win_w as usize + ox as usize;
        let Some(out_row) = buffer.get_mut(out_start..out_start + dw as usize) else {
            break;
        };
        for (dx, &(x0, x1, fx)) in x_taps.iter().enumerate() {
            let t0 = &top[x0 * 4..x0 * 4 + 4];
            let t1 = &top[x1 * 4..x1 * 4 + 4];
            let b0 = &bottom[x0 * 4..x0 * 4 + 4];
            let b1 = &bottom[x1 * 4..x1 * 4 + 4];
            let r = blend_channel(
                u32::from(t0[red]),
                u32::from(t1[red]),
                u32::from(b0[red]),
                u32::from(b1[red]),
                fx,
                fy,
            );
            let g = blend_channel(
                u32::from(t0[1]),
                u32::from(t1[1]),
                u32::from(b0[1]),
                u32::from(b1[1]),
                fx,
                fy,
            );
            let b = blend_channel(
                u32::from(t0[blue]),
                u32::from(t1[blue]),
                u32::from(b0[blue]),
                u32::from(b1[blue]),
                fx,
                fy,
            );
            out_row[dx] = pixel(r, g, b);
        }
    }
}

/// Draws the amber bar across the top of the window.
fn draw_banner(buffer: &mut [u32], win_w: usize, win_h: usize) {
    if win_w == 0 || win_h == 0 {
        return;
    }
    let bar = (win_h / 120).clamp(4, 10).min(win_h);
    let count = (bar * win_w).min(buffer.len());
    buffer[..count].fill(STATUS_BAR_COLOR);
}

fn map_mouse_button(button: WinitMouseButton) -> Option<MouseButton> {
    match button {
        WinitMouseButton::Left => Some(MouseButton::Left),
        WinitMouseButton::Right => Some(MouseButton::Right),
        WinitMouseButton::Middle => Some(MouseButton::Middle),
        WinitMouseButton::Back => Some(MouseButton::Back),
        WinitMouseButton::Forward => Some(MouseButton::Forward),
        WinitMouseButton::Other(_) => None,
    }
}

/// Windowed viewer. The window and input handling live on the winit event loop thread; the
/// connection and decoder run in [`gui_supervisor`] on a background thread.
struct ViewerApp {
    shared: Arc<SharedView>,
    input: Arc<InputQueue>,
    stop: Arc<AtomicBool>,
    fullscreen: bool,
    handoff: bool,
    input_paused: bool,
    position: Option<(i32, i32)>,
    size: Option<(u32, u32)>,
    window: Option<Rc<Window>>,
    _context: Option<Context<Rc<Window>>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    focused: bool,
    seen_epoch: u64,
    cursor_position: Option<PhysicalPosition<f64>>,
    hover_pointer: Option<(u16, u16)>,
    last_pointer: Option<(u16, u16)>,
    held_buttons: HashSet<MouseButton>,
    ctrl_down: bool,
    alt_down: bool,
    shift_down: bool,
    swallow_s_release: bool,
    swallow_q_release: bool,
    swallow_b_release: bool,
    swallow_p_release: bool,
    swallow_f11_release: bool,
    cursor_visible: Option<bool>,
    scroll_accum: (f64, f64),
    resized_to_stream: bool,
    title: String,
    startup_error: Option<String>,
}

impl ViewerApp {
    fn new(
        shared: Arc<SharedView>,
        input: Arc<InputQueue>,
        stop: Arc<AtomicBool>,
        fullscreen: bool,
        position: Option<(i32, i32)>,
        size: Option<(u32, u32)>,
        handoff: bool,
    ) -> Self {
        ViewerApp {
            shared,
            input,
            stop,
            fullscreen,
            handoff,
            input_paused: false,
            position,
            size,
            window: None,
            _context: None,
            surface: None,
            focused: false,
            seen_epoch: 0,
            cursor_position: None,
            hover_pointer: None,
            last_pointer: None,
            held_buttons: HashSet::new(),
            ctrl_down: false,
            alt_down: false,
            shift_down: false,
            swallow_s_release: false,
            swallow_q_release: false,
            swallow_b_release: false,
            swallow_p_release: false,
            swallow_f11_release: false,
            cursor_visible: None,
            scroll_accum: (0.0, 0.0),
            resized_to_stream: false,
            title: "RustUnion — connecting ...".into(),
            startup_error: None,
        }
    }

    /// Stream dimensions when the host is connected and accepts remote input.
    fn input_dims(&self) -> Option<(u32, u32)> {
        if self.input_paused {
            return None;
        }
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        match &state.status {
            ViewerStatus::Connected(info) if info.input_enabled => {
                Some((u32::from(info.width), u32::from(info.height)))
            }
            _ => None,
        }
    }

    fn input_enabled(&self) -> bool {
        self.input_dims().is_some()
    }

    fn fail_startup(&mut self, event_loop: &ActiveEventLoop, error: String) {
        self.startup_error = Some(error);
        self.stop.store(true, Ordering::Release);
        event_loop.exit();
    }

    fn clear_local_input(&mut self) {
        self.held_buttons.clear();
        self.ctrl_down = false;
        self.alt_down = false;
        self.shift_down = false;
        self.swallow_s_release = false;
        self.swallow_q_release = false;
        self.swallow_b_release = false;
        self.swallow_p_release = false;
        self.swallow_f11_release = false;
        self.hover_pointer = None;
        self.last_pointer = None;
        self.scroll_accum = (0.0, 0.0);
    }

    fn update_title(&mut self, status: &ViewerStatus, stats: &ViewerStats) {
        let title = viewer_title_with(status, stats, self.input_paused, self.handoff);
        if title == self.title {
            return;
        }
        self.title = title;
        if let Some(window) = &self.window {
            window.set_title(&self.title);
            window.request_redraw();
        }
    }

    /// Pointer position under the cursor right now, for a click or scroll that arrives before
    /// the next `CursorMoved` (for example the first click after a reconnect).
    fn pointer_from_cursor(&self) -> Option<(u16, u16)> {
        let (frame_w, frame_h) = self.input_dims()?;
        let window = self.window.as_ref()?;
        let position = self.cursor_position?;
        let size = window.inner_size();
        normalized_pointer(
            position.x,
            position.y,
            frame_w,
            frame_h,
            size.width,
            size.height,
            false,
        )
    }

    fn refresh_from_shared(&mut self, event_loop: &ActiveEventLoop) {
        let (status, stats, exit, epoch) = {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.status.clone(),
                state.stats.clone(),
                state.exit,
                state.epoch,
            )
        };
        if epoch != self.seen_epoch {
            // A disconnect releases everything on the host; drop local key and button state so
            // nothing stale is sent (or held) after the next reconnect.
            self.seen_epoch = epoch;
            self.input_paused = false;
            self.clear_local_input();
        }
        self.update_title(&status, &stats);
        if let Some(window) = &self.window {
            // While this PC controls the host remotely, the local cursor is the only pointer;
            // the host does not draw its cursor into the capture. In view-only mode the host
            // cursor is part of the video, so the local cursor is hidden.
            let desired_cursor = match &status {
                ViewerStatus::Connected(info) => info.input_enabled,
                _ => true,
            };
            if self.cursor_visible != Some(desired_cursor) {
                window.set_cursor_visible(desired_cursor);
                self.cursor_visible = Some(desired_cursor);
            }
            if !self.resized_to_stream
                && !self.fullscreen
                && self.size.is_none()
                && let ViewerStatus::Connected(info) = &status
            {
                let (width, height) =
                    viewer_window_size(u32::from(info.width), u32::from(info.height), 1600, 1000);
                let _ = window.request_inner_size(PhysicalSize::new(width, height));
                self.resized_to_stream = true;
            }
        }
        if exit.is_some() {
            event_loop.exit();
        }
    }

    fn draw(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let size = window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        if let Err(error) = surface.resize(width, height) {
            warn!("viewer surface resize failed: {error}");
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        buffer.fill(VIEWER_BACKGROUND);
        let (frame, connected) = {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let frame = state.frame.clone();
            let connected = matches!(state.status, ViewerStatus::Connected(_));
            (frame, connected)
        };
        // The lock is released before the blit so the decoder thread never waits on the
        // window's upscaling and present work.
        if let Some(frame) = frame {
            blit_frame(
                frame.as_ref(),
                &mut buffer,
                size.width,
                size.height,
                !connected,
            );
        }
        if !connected {
            draw_banner(&mut buffer, size.width as usize, size.height as usize);
        }
        if let Err(error) = buffer.present() {
            warn!("viewer present failed: {error}");
        }
    }
}

impl ApplicationHandler<ViewerEvent> for ViewerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attributes = Window::default_attributes()
            .with_title(&self.title)
            .with_window_icon(crate::winutil::app_window_icon())
            .with_inner_size(PhysicalSize::new(1280u32, 720u32))
            .with_min_inner_size(PhysicalSize::new(320u32, 180u32))
            .with_fullscreen(self.fullscreen.then_some(Fullscreen::Borderless(None)));
        if let Some((x, y)) = self.position {
            attributes = attributes.with_position(PhysicalPosition::new(x, y));
        }
        if let Some((width, height)) = self.size {
            attributes = attributes.with_inner_size(PhysicalSize::new(width, height));
        }
        let window = match event_loop.create_window(attributes) {
            Ok(window) => window,
            Err(error) => {
                self.fail_startup(event_loop, format!("could not open viewer window: {error}"));
                return;
            }
        };
        let window = Rc::new(window);
        let context = match Context::new(Rc::clone(&window)) {
            Ok(context) => context,
            Err(error) => {
                self.fail_startup(
                    event_loop,
                    format!("viewer window surface unavailable: {error}"),
                );
                return;
            }
        };
        let surface = match Surface::new(&context, Rc::clone(&window)) {
            Ok(surface) => surface,
            Err(error) => {
                self.fail_startup(
                    event_loop,
                    format!("viewer drawing surface unavailable: {error}"),
                );
                return;
            }
        };
        self._context = Some(context);
        self.surface = Some(surface);
        self.window = Some(window);
        self.refresh_from_shared(event_loop);
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ViewerEvent) {
        match event {
            ViewerEvent::Frame => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            ViewerEvent::State => self.refresh_from_shared(event_loop),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                self.stop.store(true, Ordering::Release);
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused && self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                self.clear_local_input();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_position = Some(position);
                if !self.focused {
                    return;
                }
                let Some((frame_w, frame_h)) = self.input_dims() else {
                    self.hover_pointer = None;
                    self.last_pointer = None;
                    return;
                };
                let Some(window) = &self.window else {
                    return;
                };
                let size = window.inner_size();
                let inside = normalized_pointer(
                    position.x,
                    position.y,
                    frame_w,
                    frame_h,
                    size.width,
                    size.height,
                    false,
                );
                let normalized = normalized_pointer(
                    position.x,
                    position.y,
                    frame_w,
                    frame_h,
                    size.width,
                    size.height,
                    !self.held_buttons.is_empty(),
                );
                self.hover_pointer = inside;
                if let Some((nx, ny)) = normalized {
                    self.last_pointer = Some((nx, ny));
                    self.input.push(InputAction::Move { x: nx, y: ny });
                } else {
                    self.last_pointer = None;
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor_position = None;
                self.hover_pointer = None;
                if self.held_buttons.is_empty() {
                    self.last_pointer = None;
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if !self.focused {
                    return;
                }
                let Some(button) = map_mouse_button(button) else {
                    return;
                };
                match state {
                    ElementState::Pressed => {
                        let pointer = self.hover_pointer.or_else(|| self.pointer_from_cursor());
                        if let Some((nx, ny)) = pointer
                            && self.input_enabled()
                            && self.held_buttons.insert(button)
                        {
                            self.hover_pointer = Some((nx, ny));
                            self.last_pointer = Some((nx, ny));
                            self.input.push(InputAction::Button {
                                x: nx,
                                y: ny,
                                button,
                                pressed: true,
                            });
                        }
                    }
                    ElementState::Released => {
                        if self.held_buttons.remove(&button)
                            && self.input_enabled()
                            && let Some((nx, ny)) = self.last_pointer
                        {
                            self.input.push(InputAction::Button {
                                x: nx,
                                y: ny,
                                button,
                                pressed: false,
                            });
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if !self.focused {
                    return;
                }
                let Some((nx, ny)) = self.hover_pointer.or_else(|| self.pointer_from_cursor())
                else {
                    return;
                };
                if !self.input_enabled() {
                    return;
                }
                if let Some((horizontal, vertical)) = wheel_delta(delta, &mut self.scroll_accum) {
                    self.input.push(InputAction::Scroll {
                        x: nx,
                        y: ny,
                        horizontal,
                        vertical,
                    });
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                self.handle_key(event_loop, &event);
            }
            WindowEvent::DroppedFile(path) => {
                println!("Queued file for upload to host: {}", path.display());
                self.shared.queue_upload(path);
            }
            _ => {}
        }
    }
}

/// Viewer-local chords that are not sent to the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalShortcut {
    Settings,
    Quit,
    ToggleFullscreen,
    TogglePauseInput,
    SendBack,
    ReleaseInput,
}

/// Local shortcuts: `Ctrl+Alt+S` opens the RustUnion app on Settings, `Ctrl+Alt+Q` exits,
/// `F11` toggles fullscreen, `Ctrl+Shift+P` pauses remote input, `Ctrl+Shift+B` sends a
/// handed-off window back (closes the viewer) and `Ctrl+Shift+Q` releases all held input. Only a
/// fresh press counts; auto-repeat and missing modifiers are forwarded as usual.
fn local_shortcut(
    code: KeyCode,
    pressed: bool,
    repeat: bool,
    ctrl_down: bool,
    alt_down: bool,
    shift_down: bool,
) -> Option<LocalShortcut> {
    if !pressed || repeat {
        return None;
    }
    if ctrl_down && alt_down {
        return match code {
            KeyCode::KeyS => Some(LocalShortcut::Settings),
            KeyCode::KeyQ => Some(LocalShortcut::Quit),
            _ => None,
        };
    }
    if ctrl_down && shift_down && !alt_down {
        return match code {
            KeyCode::KeyP => Some(LocalShortcut::TogglePauseInput),
            KeyCode::KeyB => Some(LocalShortcut::SendBack),
            KeyCode::KeyQ => Some(LocalShortcut::ReleaseInput),
            _ => None,
        };
    }
    if !ctrl_down && !alt_down && !shift_down && code == KeyCode::F11 {
        return Some(LocalShortcut::ToggleFullscreen);
    }
    None
}

impl ViewerApp {
    /// Forwards a key to the host. The local chords are swallowed together with their key
    /// releases. `Esc` and every other key go to the host while input is enabled.
    fn handle_key(&mut self, event_loop: &ActiveEventLoop, event: &winit::event::KeyEvent) {
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        let pressed = event.state == ElementState::Pressed;
        match code {
            KeyCode::ControlLeft | KeyCode::ControlRight => self.ctrl_down = pressed,
            KeyCode::AltLeft | KeyCode::AltRight => self.alt_down = pressed,
            KeyCode::ShiftLeft | KeyCode::ShiftRight => self.shift_down = pressed,
            _ => {}
        }
        match local_shortcut(
            code,
            pressed,
            event.repeat,
            self.ctrl_down,
            self.alt_down,
            self.shift_down,
        ) {
            Some(LocalShortcut::Settings) => {
                self.swallow_s_release = true;
                // The modifier presses were forwarded before the chord was known; release them
                // on the host before the app window takes focus.
                if self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                crate::app_ui::open_settings();
                return;
            }
            Some(LocalShortcut::Quit) => {
                self.swallow_q_release = true;
                self.stop.store(true, Ordering::Release);
                if self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                event_loop.exit();
                return;
            }
            Some(LocalShortcut::ToggleFullscreen) => {
                self.swallow_f11_release = true;
                self.fullscreen = !self.fullscreen;
                if let Some(window) = &self.window {
                    window.set_fullscreen(if self.fullscreen {
                        Some(Fullscreen::Borderless(None))
                    } else {
                        None
                    });
                }
                return;
            }
            Some(LocalShortcut::TogglePauseInput) => {
                if self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                self.clear_local_input();
                self.input_paused = !self.input_paused;
                self.swallow_p_release = true;
                let (status, stats) = {
                    let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.status.clone(), state.stats.clone())
                };
                self.update_title(&status, &stats);
                return;
            }
            Some(LocalShortcut::SendBack) => {
                self.swallow_b_release = true;
                self.stop.store(true, Ordering::Release);
                if self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                event_loop.exit();
                return;
            }
            Some(LocalShortcut::ReleaseInput) => {
                if self.input_enabled() {
                    self.input.push(InputAction::Reset);
                }
                self.clear_local_input();
                self.swallow_q_release = true;
                return;
            }
            None => {}
        }
        if code == KeyCode::KeyS && self.swallow_s_release {
            if !pressed {
                self.swallow_s_release = false;
            }
            return;
        }
        if code == KeyCode::KeyQ && self.swallow_q_release {
            if !pressed {
                self.swallow_q_release = false;
            }
            return;
        }
        if code == KeyCode::KeyB && self.swallow_b_release {
            if !pressed {
                self.swallow_b_release = false;
            }
            return;
        }
        if code == KeyCode::KeyP && self.swallow_p_release {
            if !pressed {
                self.swallow_p_release = false;
            }
            return;
        }
        if code == KeyCode::F11 && self.swallow_f11_release {
            if !pressed {
                self.swallow_f11_release = false;
            }
            return;
        }
        if !self.input_enabled() {
            return;
        }
        if let Some(scancode) = key_to_scancode(code) {
            self.input.push(InputAction::Key { scancode, pressed });
        }
    }
}

fn run_gui(options: ViewerOptions, psk: Option<[u8; 32]>) -> Result<(), String> {
    let event_loop = EventLoop::<ViewerEvent>::with_user_event()
        .build()
        .map_err(|e| format!("could not create viewer event loop: {e}"))?;
    let proxy = event_loop.create_proxy();
    let shared = Arc::new(SharedView {
        state: Mutex::new(SharedState {
            status: ViewerStatus::Connecting { attempt: 1 },
            frame: None,
            exit: None,
            epoch: 0,
            stats: ViewerStats::default(),
        }),
        proxy,
        uploads: Mutex::new(Vec::new()),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let input = Arc::new(InputQueue::new());
    let supervisor = {
        let shared = Arc::clone(&shared);
        let input = Arc::clone(&input);
        let stop = Arc::clone(&stop);
        let options = options.clone();
        thread::Builder::new()
            .name("rustunion-viewer".into())
            .spawn(move || gui_supervisor(&shared, &input, &stop, &options, psk))
            .map_err(|e| format!("could not spawn viewer thread: {e}"))?
    };
    let mut app = ViewerApp::new(
        Arc::clone(&shared),
        Arc::clone(&input),
        Arc::clone(&stop),
        options.fullscreen,
        options.position,
        options.size,
        options.handoff,
    );
    let run_result = event_loop
        .run_app(&mut app)
        .map_err(|e| format!("viewer window error: {e}"));
    stop.store(true, Ordering::Release);
    let summary = match supervisor.join() {
        Ok(summary) => summary,
        Err(_) => return Err("viewer connection thread panicked".into()),
    };
    if let Some(error) = app.startup_error.take() {
        return Err(error);
    }
    run_result?;
    if let Some(path) = &options.snapshot {
        let frame = {
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.frame.clone()
        };
        let frame = frame.ok_or_else(|| "no decoded frame to save with --snapshot".to_string())?;
        save_snapshot(path, &frame)?;
    }
    print_viewer_summary(&summary);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Codec;
    use kessel_video::Planes;

    fn solid_frame(width: u32, height: u32, bgra: [u8; 4]) -> VideoFrame {
        let data: Vec<u8> = bgra
            .iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();
        let planes = Planes::tight(PixelFormat::Bgra, width, height, data).expect("planes");
        VideoFrame::from_planes(planes, width, height, 0).expect("frame")
    }

    fn bgra(r: u8, g: u8, b: u8) -> [u8; 4] {
        [b, g, r, 255]
    }

    fn pixels_frame(width: u32, height: u32, pixels: &[[u8; 4]]) -> VideoFrame {
        let data: Vec<u8> = pixels.iter().flatten().copied().collect();
        let planes = Planes::tight(PixelFormat::Bgra, width, height, data).expect("planes");
        VideoFrame::from_planes(planes, width, height, 0).expect("frame")
    }

    #[test]
    fn retry_delay_follows_backoff_schedule() {
        let steps: Vec<f64> = (0..8).map(|n| retry_delay(n).as_secs_f64()).collect();
        assert_eq!(steps, vec![0.25, 0.5, 1.0, 2.0, 4.0, 5.0, 5.0, 5.0]);
    }

    #[test]
    fn wait_for_retry_stops_immediately_and_honours_deadline() {
        let started = Instant::now();
        let stopped = AtomicBool::new(true);
        assert_eq!(
            wait_for_retry(&stopped, Duration::from_secs(30), None, started),
            Ok(true)
        );
        let running = AtomicBool::new(false);
        let expired = wait_for_retry(&running, Duration::from_secs(30), Some(started), started);
        assert!(expired.is_err());
        let normal = wait_for_retry(&running, Duration::from_millis(5), None, started);
        assert_eq!(normal, Ok(false));
    }

    #[test]
    fn totals_sum_reconnects_and_stream_details() {
        let mut first = ViewerSummary {
            title: "one".into(),
            width: 640,
            height: 360,
            fps: 30,
            frames_decoded: 10,
            frames_received: 11,
            keyframes: 2,
            decode_errors: 1,
            keyframe_requests: 3,
            bytes_received: 1_000,
            decoder: "Software".into(),
            exit: ViewerExit::EndOfStream,
            ..ViewerSummary::default()
        };
        first.elapsed = Duration::from_secs(2);
        let second = ViewerSummary {
            title: "two".into(),
            width: 1280,
            height: 720,
            fps: 60,
            frames_decoded: 5,
            frames_received: 5,
            keyframes: 1,
            bytes_received: 2_000,
            decoder: "Hardware".into(),
            exit: ViewerExit::EndOfStream,
            ..ViewerSummary::default()
        };
        let mut totals = ViewerTotals {
            connections: 2,
            ..ViewerTotals::default()
        };
        totals.add(first);
        totals.add(second);
        let summary = totals.into_summary(Duration::from_secs(3), ViewerExit::FrameLimit);
        assert_eq!(summary.title, "two");
        assert_eq!(
            (summary.width, summary.height, summary.fps),
            (1280, 720, 60)
        );
        assert_eq!(summary.frames_decoded, 15);
        assert_eq!(summary.frames_received, 16);
        assert_eq!(summary.keyframes, 3);
        assert_eq!(summary.decode_errors, 1);
        assert_eq!(summary.keyframe_requests, 3);
        assert_eq!(summary.bytes_received, 3_000);
        assert_eq!(summary.decoder, "Hardware");
        assert_eq!(summary.reconnects, 1);
        assert_eq!(summary.exit, ViewerExit::FrameLimit);
    }

    #[test]
    fn blit_scales_and_letterboxes() {
        let frame = solid_frame(4, 2, bgra(0x10, 0x20, 0x30));
        let (win_w, win_h) = (60u32, 20u32);
        let mut buffer = vec![VIEWER_BACKGROUND; (win_w * win_h) as usize];
        blit_frame(&frame, &mut buffer, win_w, win_h, false);
        // fit_rect(4, 2, 60, 20) = (10, 0, 40, 20): bars keep the background.
        assert_eq!(buffer[0], VIEWER_BACKGROUND);
        assert_eq!(buffer[9], VIEWER_BACKGROUND);
        assert_eq!(buffer[10], 0x0010_2030);
        assert_eq!(buffer[59], VIEWER_BACKGROUND);
        assert_eq!(buffer[19 * 60 + 49], 0x0010_2030);
        assert_eq!(buffer[19 * 60 + 50], VIEWER_BACKGROUND);
    }

    #[test]
    fn blit_copies_an_exact_size_frame_pixel_for_pixel() {
        let frame = pixels_frame(
            2,
            2,
            &[
                bgra(10, 20, 30),
                bgra(40, 50, 60),
                bgra(70, 80, 90),
                bgra(100, 110, 120),
            ],
        );
        let mut buffer = vec![VIEWER_BACKGROUND; 4];
        blit_frame(&frame, &mut buffer, 2, 2, false);
        assert_eq!(buffer[0], 0x000A_141E);
        assert_eq!(buffer[1], 0x0028_323C);
        assert_eq!(buffer[2], 0x0046_505A);
        assert_eq!(buffer[3], 0x0064_6E78);
    }

    #[test]
    fn blit_bilinear_blends_when_scaled() {
        // Red/blue above green/white, scaled 4x in both directions.
        let frame = pixels_frame(
            2,
            2,
            &[
                bgra(255, 0, 0),
                bgra(0, 0, 255),
                bgra(0, 255, 0),
                bgra(255, 255, 255),
            ],
        );
        let (win_w, win_h) = (8u32, 8u32);
        let mut buffer = vec![VIEWER_BACKGROUND; (win_w * win_h) as usize];
        blit_frame(&frame, &mut buffer, win_w, win_h, false);
        let at = |x: usize, y: usize| buffer[y * win_w as usize + x];
        // Corners keep the source colours.
        assert_eq!(at(0, 0), 0x00FF_0000);
        assert_eq!(at(7, 0), 0x0000_00FF);
        assert_eq!(at(0, 7), 0x0000_FF00);
        assert_eq!(at(7, 7), 0x00FF_FFFF);
        // Between two source pixels the output is blended, not a copy of the nearest one.
        let top = at(3, 0);
        let (r, g, b) = ((top >> 16) & 0xff, (top >> 8) & 0xff, top & 0xff);
        assert!((150..=170).contains(&r), "r was {r}");
        assert_eq!(g, 0, "top row has no green");
        assert!((85..=105).contains(&b), "b was {b}");
        let left = at(0, 3);
        let (r, g, b) = ((left >> 16) & 0xff, (left >> 8) & 0xff, left & 0xff);
        assert!((150..=170).contains(&r), "r was {r}");
        assert!((85..=105).contains(&g), "g was {g}");
        assert_eq!(b, 0, "left column has no blue");
        // The pixel between all four corners mixes all four colours.
        let middle = at(3, 3);
        assert_ne!(middle >> 16 & 0xff, 0);
        assert_ne!(middle >> 8 & 0xff, 0);
        assert_ne!(middle & 0xff, 0);
    }

    #[test]
    fn blit_centres_portrait_with_background_at_corners() {
        let frame = solid_frame(2, 4, bgra(0xF0, 0x80, 0x40));
        let (win_w, win_h) = (20u32, 20u32);
        let mut buffer = vec![VIEWER_BACKGROUND; 400];
        blit_frame(&frame, &mut buffer, win_w, win_h, false);
        // fit_rect(2, 4, 20, 20) = (5, 0, 10, 20).
        assert_eq!(buffer[0], VIEWER_BACKGROUND);
        assert_eq!(buffer[19], VIEWER_BACKGROUND);
        assert_eq!(buffer[10 * 20 + 10], 0x00F0_8040);
        assert_eq!(buffer[4], VIEWER_BACKGROUND);
        assert_eq!(buffer[5], 0x00F0_8040);
        assert_eq!(buffer[15], VIEWER_BACKGROUND);
    }

    #[test]
    fn dim_darkens_frame_and_banner_marks_top_row() {
        let frame = solid_frame(4, 4, bgra(200, 100, 50));
        let (win_w, win_h) = (40u32, 40u32);
        let mut buffer = vec![VIEWER_BACKGROUND; (win_w * win_h) as usize];
        blit_frame(&frame, &mut buffer, win_w, win_h, true);
        let r = 200 * DIM_PERCENT / 100;
        let g = 100 * DIM_PERCENT / 100;
        let b = 50 * DIM_PERCENT / 100;
        assert_eq!(buffer[20 * 40 + 20], (r << 16) | (g << 8) | b);
        let below_bar = buffer[10 * 40 + 20];
        draw_banner(&mut buffer, 40, 40);
        // bar = 40 / 120 = 0 -> clamped to 4 rows.
        assert_eq!(buffer[0], STATUS_BAR_COLOR);
        assert_eq!(buffer[39], STATUS_BAR_COLOR);
        assert_eq!(buffer[3 * 40 + 20], STATUS_BAR_COLOR);
        assert_eq!(buffer[4 * 40 + 20], below_bar);
    }

    #[test]
    fn local_shortcuts_need_ctrl_alt_and_a_fresh_press() {
        assert_eq!(
            local_shortcut(KeyCode::KeyS, true, false, true, true, false),
            Some(LocalShortcut::Settings)
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyQ, true, false, true, true, false),
            Some(LocalShortcut::Quit)
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyS, true, false, false, true, false),
            None
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyQ, true, true, true, true, false),
            None
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyS, false, false, true, true, false),
            None
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyA, true, false, true, true, false),
            None
        );
    }

    #[test]
    fn local_shortcuts_cover_fullscreen_pause_send_back_and_release() {
        assert_eq!(
            local_shortcut(KeyCode::F11, true, false, false, false, false),
            Some(LocalShortcut::ToggleFullscreen)
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyP, true, false, true, false, true),
            Some(LocalShortcut::TogglePauseInput)
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyB, true, false, true, false, true),
            Some(LocalShortcut::SendBack)
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyQ, true, false, true, false, true),
            Some(LocalShortcut::ReleaseInput)
        );
        assert_eq!(
            local_shortcut(KeyCode::F11, true, false, true, false, false),
            None
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyP, true, false, false, false, true),
            None
        );
        assert_eq!(
            local_shortcut(KeyCode::KeyP, true, true, true, false, true),
            None
        );
    }

    #[test]
    fn title_overlay_shows_stats_pause_handoff_and_version_mismatch() {
        let info = StreamInfo::new(Codec::H264, 1280, 720, 30, "Demo").expect("info");
        let status = ViewerStatus::Connected(info);
        let stats = ViewerStats {
            fps: 29.6,
            drops: 2,
            codec: "Hardware".into(),
            host_version: Some("2027.1.2".into()),
            version_mismatch: true,
        };
        let title = viewer_title_with(&status, &stats, true, true);
        assert!(title.contains("30 fps"), "{title}");
        assert!(title.contains("drops 2"), "{title}");
        assert!(title.contains("H264 Hardware"), "{title}");
        assert!(title.contains("host 2027.1.2"), "{title}");
        assert!(title.contains("update one PC"), "{title}");
        assert!(title.contains("INPUT PAUSED"), "{title}");
        assert!(title.contains("Ctrl+Shift+B: send back"), "{title}");
        let base = viewer_title_with(&status, &ViewerStats::default(), false, false);
        assert!(base.contains("remote control"), "{base}");
        assert!(!base.contains("INPUT PAUSED"), "{base}");
    }

    #[test]
    fn upload_name_truncates_on_char_boundary_and_rejects_empty() {
        let long = "ä".repeat(200);
        let name = upload_name(Path::new(&long)).expect("name");
        assert!(name.len() <= MAX_FILE_NAME_LEN);
        assert_eq!(name.chars().count(), 127);
        assert_eq!(
            upload_name(Path::new("report.txt")).as_deref(),
            Some("report.txt")
        );
        assert_eq!(upload_name(Path::new("")), None);
        assert_eq!(upload_name(Path::new("   ")), None);
        assert_eq!(
            upload_name(Path::new("a\0b.txt")).as_deref(),
            Some("ab.txt")
        );
    }

    #[test]
    fn titles_describe_connection_state() {
        let info = StreamInfo::new(Codec::H264, 1280, 720, 30, "Demo").expect("info");
        assert!(
            viewer_title(&ViewerStatus::Connected(info.clone()))
                .contains("remote control (Ctrl+Alt+S settings, Ctrl+Alt+Q exits)")
        );
        assert!(
            viewer_title(&ViewerStatus::Connected(info.with_input(false)))
                .contains("view only (Ctrl+Alt+S settings)")
        );
        let retry = viewer_title(&ViewerStatus::Retrying {
            attempt: 2,
            delay: Duration::from_millis(500),
            error: "refused".into(),
        });
        assert!(retry.contains("reconnecting in 0.5 s (attempt 2)"));
        assert!(retry.contains("refused"));
        assert!(viewer_title(&ViewerStatus::Connecting { attempt: 1 }).contains("connecting"));
        let waiting = viewer_title(&ViewerStatus::WaitingApproval {
            code: "482 913".into(),
        });
        assert!(waiting.contains("waiting for approval"), "{waiting}");
        assert!(waiting.contains("482 913"), "{waiting}");
    }

    fn wait_for_connect_request(conn: &mut SecureConnection) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match conn.poll_recv().expect("poll") {
                Some(bytes) => match decode_message(&bytes).expect("decode") {
                    Message::ConnectRequest { name } => return name,
                    other => panic!("expected a connect request, got {other:?}"),
                },
                None => {
                    assert!(Instant::now() < deadline, "no connect request arrived");
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    #[test]
    fn viewer_asks_for_approval_and_stops_when_denied() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let psk = [7u8; 32];
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut conn = SecureConnection::accept(stream, &psk).expect("accept handshake");
            let code = conn.confirmation_code().to_string();
            let name = wait_for_connect_request(&mut conn);
            conn.send(
                &encode_message(&Message::ApproveCode { code: code.clone() }).expect("encode"),
            )
            .expect("send code");
            // More than one keepalive interval: the viewer must not send anything while it
            // waits, and the denial must still reach it after the user takes their time.
            thread::sleep(Duration::from_millis(2500));
            conn.send(&encode_message(&Message::ApprovalDenied).expect("encode"))
                .expect("send denied");
            crate::approval::drain_after_denial(&mut conn);
            (name, code)
        });
        let stream = TcpStream::connect(addr).expect("connect");
        let mut conn = SecureConnection::connect(stream, &psk).expect("connect handshake");
        let expected = conn.confirmation_code().to_string();
        let stop = AtomicBool::new(false);
        let input = InputQueue::new();
        let uploads = Mutex::new(Vec::new());
        let mut on_stats = |_stats: &ViewerStats| {};
        let mut seen: Vec<String> = Vec::new();
        let summary = {
            let mut on_info = |_info: &StreamInfo| {};
            let mut on_frame = |_frame: VideoFrame| {};
            let mut on_approval = |code: &str| seen.push(code.to_owned());
            let mut on_paired = |_code: &str| panic!("no pairing code expected");
            let mut ctl = ReceiveControl {
                stop: &stop,
                exit_after_frames: None,
                deadline: Some(Instant::now() + Duration::from_secs(10)),
                software_decode: true,
                input: &input,
                audio: false,
                clipboard: false,
                uploads: &uploads,
                on_info: &mut on_info,
                on_frame: &mut on_frame,
                on_stats: &mut on_stats,
                on_approval: &mut on_approval,
                on_paired: &mut on_paired,
            };
            receive_stream(&mut conn, &mut ctl).expect("receive stream")
        };
        assert_eq!(summary.exit, ViewerExit::Denied);
        assert_eq!(seen, vec![expected.clone()]);
        let (name, host_code) = host.join().expect("host thread");
        assert!(!name.is_empty());
        // Both PCs derived the same code from the handshake.
        assert_eq!(host_code, expected);
    }

    #[test]
    fn viewer_rejects_a_confirmation_code_that_does_not_match() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let psk = [9u8; 32];
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut conn = SecureConnection::accept(stream, &psk).expect("accept handshake");
            let _ = wait_for_connect_request(&mut conn);
            conn.send(
                &encode_message(&Message::ApproveCode {
                    code: "000 000".into(),
                })
                .expect("encode"),
            )
            .expect("send code");
            thread::sleep(Duration::from_millis(200));
        });
        let stream = TcpStream::connect(addr).expect("connect");
        let mut conn = SecureConnection::connect(stream, &psk).expect("connect handshake");
        let stop = AtomicBool::new(false);
        let input = InputQueue::new();
        let uploads = Mutex::new(Vec::new());
        let mut on_stats = |_stats: &ViewerStats| {};
        let error = {
            let mut on_info = |_info: &StreamInfo| {};
            let mut on_frame = |_frame: VideoFrame| {};
            let mut on_approval = |_code: &str| {};
            let mut on_paired = |_code: &str| {};
            let mut ctl = ReceiveControl {
                stop: &stop,
                exit_after_frames: None,
                deadline: Some(Instant::now() + Duration::from_secs(5)),
                software_decode: true,
                input: &input,
                audio: false,
                clipboard: false,
                uploads: &uploads,
                on_info: &mut on_info,
                on_frame: &mut on_frame,
                on_stats: &mut on_stats,
                on_approval: &mut on_approval,
                on_paired: &mut on_paired,
            };
            receive_stream(&mut conn, &mut ctl).unwrap_err()
        };
        assert!(error.contains("confirmation code mismatch"), "{error}");
        let _ = host.join();
    }

    #[test]
    fn first_contact_pairing_receives_the_host_code_after_approval() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let host_psk = crate::pairing::psk_from_code("ABCD-EFGH-IJKL-MNOP").unwrap();
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut conn =
                SecureConnection::accept_pairing(stream, &host_psk).expect("accept pairing");
            assert!(conn.pairing());
            let code = conn.confirmation_code().to_string();
            let _ = wait_for_connect_request(&mut conn);
            for message in [
                Message::ApproveCode { code: code.clone() },
                Message::Paired {
                    code: "ABCD EFGH IJKL MNOP".into(),
                },
            ] {
                conn.send(&encode_message(&message).expect("encode"))
                    .expect("send");
            }
            thread::sleep(Duration::from_millis(200));
        });
        let stream = TcpStream::connect(addr).expect("connect");
        let mut conn = SecureConnection::connect_pairing(stream).expect("connect pairing");
        assert!(conn.pairing());
        let stop = AtomicBool::new(false);
        let input = InputQueue::new();
        let uploads = Mutex::new(Vec::new());
        let mut on_stats = |_stats: &ViewerStats| {};
        let mut paired: Vec<String> = Vec::new();
        let error = {
            let mut on_info = |_info: &StreamInfo| {};
            let mut on_frame = |_frame: VideoFrame| {};
            let mut on_approval = |_code: &str| {};
            let mut on_paired = |code: &str| paired.push(code.to_owned());
            let mut ctl = ReceiveControl {
                stop: &stop,
                exit_after_frames: None,
                deadline: Some(Instant::now() + Duration::from_secs(5)),
                software_decode: true,
                input: &input,
                audio: false,
                clipboard: false,
                uploads: &uploads,
                on_info: &mut on_info,
                on_frame: &mut on_frame,
                on_stats: &mut on_stats,
                on_approval: &mut on_approval,
                on_paired: &mut on_paired,
            };
            receive_stream(&mut conn, &mut ctl).unwrap_err()
        };
        assert_eq!(paired, vec!["ABCD-EFGH-IJKL-MNOP".to_string()]);
        assert!(error.contains("before sending stream info"), "{error}");
        let _ = host.join();
    }

    #[test]
    fn typed_wrong_code_is_refused_without_pairing_fallback() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let host_psk = crate::pairing::psk_from_code("ABCD-EFGH-IJKL-MNOP").unwrap();
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            assert!(SecureConnection::accept(stream, &host_psk).is_err());
        });
        let wrong = crate::pairing::psk_from_code("AAAA-AAAA-AAAA-AAAA-AAAA-AAAA").unwrap();
        let error = connect_session(&addr.to_string(), &Some(wrong), false, true)
            .expect_err("a typed wrong code must not pair");
        assert!(error.message.contains("handshake failed"), "{error}");
        assert!(!error.terminal, "a wrong pairing code may be retried");
        host.join().unwrap();
    }

    #[test]
    fn saved_wrong_code_falls_back_to_first_contact_pairing() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let host_psk = crate::pairing::psk_from_code("ABCD-EFGH-IJKL-MNOP").unwrap();
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("first accept");
            assert!(SecureConnection::accept(stream, &host_psk).is_err());
            let (stream, _) = listener.accept().expect("second accept");
            let conn = SecureConnection::accept_pairing(stream, &host_psk).expect("pairing");
            assert!(conn.pairing());
        });
        let wrong = crate::pairing::psk_from_code("AAAA-AAAA-AAAA-AAAA-AAAA-AAAA").unwrap();
        let (conn, _) = connect_session(&addr.to_string(), &Some(wrong), true, true)
            .expect("fallback to pairing");
        assert!(conn.pairing());
        drop(conn);
        host.join().unwrap();
    }

    #[test]
    fn encryption_mismatch_is_terminal_and_shown_in_full() {
        use crate::secure::SecureConnection;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let addr = listener.local_addr().expect("addr");
        let psk = crate::pairing::psk_from_code("ABCD-EFGH-IJKL-MNOP").unwrap();
        let host = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            assert!(SecureConnection::accept(stream, &psk).is_err());
        });
        // The host encrypts, the viewer has encryption off.
        let error = connect_session(&addr.to_string(), &Some(psk), true, false)
            .expect_err("a mismatch must fail");
        host.join().unwrap();
        assert!(error.terminal, "retrying cannot fix a mismatch");
        assert!(
            error.message.contains("encryption settings do not match"),
            "{}",
            error.message
        );
        let title = viewer_title(&ViewerStatus::Ended {
            reason: error.message,
        });
        assert!(
            title.contains("Use the same setting on both PCs."),
            "{title}"
        );
    }
}
