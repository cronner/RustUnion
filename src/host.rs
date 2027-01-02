//! Host side: lists windows and displays, captures and encodes the selected one, streams it over
//! an encrypted TCP connection to one viewer at a time and applies remote mouse and keyboard
//! input. The listener keeps accepting new viewers after each session so a viewer can reconnect
//! on its own when this PC was off or the network dropped.
//!
//! Capture and H.264 encoding come from `kessel-video` (Windows Graphics Capture plus Media
//! Foundation). The encoded Annex B access units are chunked, encrypted and sent by a network
//! thread; a separate capture thread keeps capture and encoding off the network path. When the
//! network cannot keep up, whole encoded frames are dropped and a fresh IDR frame is requested so
//! the viewer never sees a broken reference chain.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use kessel_video::{
    CaptureConstraints, ContentHint, EncodeOptions, EncoderConfig, FrameSource, ImplPreference,
    Rates, ScreenKind, ScreenSelection, ScreenSourceInfo, SourceEvent, VideoBackend, VideoEncoder,
    VideoError, VideoFrame, no_wake,
};
use log::{debug, info, warn};

use crate::approval::{ApprovalCenter, ApprovalKind, ApprovalOutcome, drain_after_denial};
use crate::audio::SystemAudioCapture;
use crate::clipboard_sync::ClipboardSync;
use crate::clipboard_win::SystemClipboard;
use crate::config;
use crate::discovery;
use crate::filexfer::FileReceiver;
use crate::input::{InputHandler, InputMode, InputTarget};
use crate::pairing::{display_code, normalize_code, psk_from_code, psk_from_normalized};
use crate::protocol::{
    Codec, FrameMeta, Liveness, MAX_AUDIO_CHUNK, MAX_CHUNK_DATA, MAX_TITLE_LEN, Message,
    StreamInfo, decode_message, encode_audio_chunk_into, encode_frame_chunk_into, encode_message,
    encode_message_into, frame_chunk_count,
};
use crate::ratelimit::RateLimiter;
use crate::secure::{Encryption, SecureConnection, SecureError};
use crate::winutil::{coded_size_for, is_peer_gone, system_backend, truncate_utf8};

/// Largest coded side the CLI allows; matches the protocol limit.
const MAX_SIDE: u32 = 8192;
/// Largest frame rate the CLI allows.
const MAX_FPS: u32 = 240;
/// Frames that may wait for the network thread before new encoded frames are dropped. Two
/// frames absorb a short burst without adding more than about a frame of delay at 30 fps.
const FRAME_QUEUE_DEPTH: usize = 2;

/// What kind of source a row in [`list_sources`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    /// A whole display.
    Display,
    /// One top-level window.
    Window,
}

impl SourceKind {
    /// Lower-case name for the `list` table.
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Display => "display",
            SourceKind::Window => "window",
        }
    }
}

/// One selectable source from [`list_sources`].
#[derive(Clone, Debug)]
pub struct SourceRow {
    /// Id to pass to `host --id` (for example `window:123456` or `monitor:0`).
    pub id: String,
    /// Display or window.
    pub kind: SourceKind,
    /// Width in pixels as reported by the capture backend.
    pub width: u32,
    /// Height in pixels as reported by the capture backend.
    pub height: u32,
    /// Display name or window title.
    pub title: String,
    /// Owning application, when the backend knows it.
    pub app: Option<String>,
}

/// A resolved source: the id passed to the capture backend and its title.
#[derive(Clone, Debug)]
pub struct SourceChoice {
    /// Capture id (`window:<hwnd>` or `monitor:<n>`).
    pub id: String,
    /// Title shown in the viewer window and in logs.
    pub title: String,
}

/// Options for the streaming host. Defaults bind to loopback only.
#[derive(Clone, Debug)]
pub struct HostOptions {
    /// Address to listen on. Use `0.0.0.0` to accept viewers from other computers.
    pub bind: IpAddr,
    /// TCP port to listen on.
    pub port: u16,
    /// Target frame rate.
    pub fps: u32,
    /// Target H.264 bitrate in bits per second.
    pub bitrate_bps: u32,
    /// Largest delivered width; larger sources are scaled down.
    pub max_width: u32,
    /// Largest delivered height; larger sources are scaled down.
    pub max_height: u32,
    /// Draw the mouse cursor in display captures (default on).
    pub cursor: bool,
    /// Accept remote mouse and keyboard input from the viewer.
    pub input: bool,
    /// Record received remote input in this file instead of injecting it (diagnostics).
    pub record_input: Option<PathBuf>,
    /// Force the software H.264 encoder instead of preferring hardware.
    pub software: bool,
    /// Exit after the first successful viewer session instead of serving another viewer.
    pub once: bool,
    /// Fixed pairing code for automation. `None` generates a fresh random code.
    pub code: Option<String>,
    /// When set, every viewer must be approved in the app window (the confirmation code must
    /// match) before the stream starts. `None` accepts viewers after the handshake; the CLI and
    /// automated tests use that.
    pub approval: Option<Arc<ApprovalCenter>>,
    /// Encrypt the connection (default on). Off sends the stream unencrypted on the network.
    pub encryption: bool,
    /// Capture the host's system audio (WASAPI loopback) and send it to the viewer.
    pub audio: bool,
    /// Synchronize copied plain text with the viewer's clipboard.
    pub clipboard: bool,
    /// Lower and raise the H.264 bitrate automatically when the network is slow or recovers.
    pub adaptive: bool,
}

impl Default for HostOptions {
    fn default() -> Self {
        HostOptions {
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 4252,
            fps: 30,
            bitrate_bps: 8_000_000,
            max_width: 1920,
            max_height: 1080,
            cursor: true,
            input: true,
            record_input: None,
            software: false,
            once: false,
            code: None,
            approval: None,
            encryption: true,
            audio: false,
            clipboard: false,
            adaptive: true,
        }
    }
}

impl HostOptions {
    /// Checks values that the capture backend and protocol would otherwise reject later.
    pub fn validate(&self) -> Result<(), String> {
        if self.fps == 0 || self.fps > MAX_FPS {
            return Err(format!("fps {} is outside 1..={MAX_FPS}", self.fps));
        }
        if self.bitrate_bps < 10_000 {
            return Err(format!(
                "bitrate {} bit/s is below 10 kbit/s",
                self.bitrate_bps
            ));
        }
        for (name, value) in [
            ("max width", self.max_width),
            ("max height", self.max_height),
        ] {
            if !(16..=MAX_SIDE).contains(&value) {
                return Err(format!("{name} {value} is outside 16..={MAX_SIDE}"));
            }
        }
        if self.record_input.is_some() && !self.input {
            return Err("--record-input cannot be combined with --no-input".into());
        }
        Ok(())
    }
}

fn row_from_source(source: ScreenSourceInfo) -> SourceRow {
    let kind = match source.kind {
        ScreenKind::Display => SourceKind::Display,
        _ => SourceKind::Window,
    };
    SourceRow {
        id: source.id,
        kind,
        width: source.width,
        height: source.height,
        title: source.title,
        app: source.app,
    }
}

/// Lists all displays and top-level windows the capture backend can select right now.
pub fn list_sources() -> Result<Vec<SourceRow>, String> {
    let backend = system_backend()?;
    let sources = backend
        .screen_sources()
        .map_err(|e| format!("could not list displays and windows: {e}"))?;
    Ok(sources.into_iter().map(row_from_source).collect())
}

/// Resolves `--window <title>` or `--id <id>` against the current source list.
///
/// `--id` wins when both are given. A window query accepts an exact id, an exact title, or a
/// unique case-insensitive title substring. Ambiguous queries list the candidates.
pub fn resolve_source(window: Option<&str>, id: Option<&str>) -> Result<SourceChoice, String> {
    let backend = system_backend()?;
    let sources = backend
        .screen_sources()
        .map_err(|e| format!("could not list displays and windows: {e}"))?;
    let rows: Vec<SourceRow> = sources.into_iter().map(row_from_source).collect();
    if let Some(id) = id {
        let wanted = id.trim();
        let row = rows.iter().find(|row| row.id == wanted).ok_or_else(|| {
            format!(
                "no source with id \"{wanted}\". Run `rustunion list` to see the available ids."
            )
        })?;
        return Ok(SourceChoice {
            id: row.id.clone(),
            title: row.title.clone(),
        });
    }
    let Some(query) = window else {
        return Err(
            "no source selected: pass --window <title> or --id <id> (see `rustunion list`)".into(),
        );
    };
    if query.trim().is_empty() {
        return Err("--window needs a non-empty title substring".into());
    }
    let windows: Vec<&SourceRow> = rows
        .iter()
        .filter(|row| row.kind == SourceKind::Window)
        .collect();
    // Exact id, exact title, then a unique case-insensitive substring.
    let choose = |matches: Vec<&SourceRow>, how: &str| -> Result<SourceChoice, String> {
        let mut matches = matches;
        matches.dedup_by_key(|row| row.id.clone());
        match matches.as_slice() {
            [only] => Ok(SourceChoice {
                id: only.id.clone(),
                title: only.title.clone(),
            }),
            [] => Err(format!(
                "no visible window {how} \"{query}\". Run `rustunion list` to see the available windows."
            )),
            many => {
                let names = many
                    .iter()
                    .take(6)
                    .map(|row| format!("\"{}\" ({})", row.title, row.id))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "multiple windows match \"{query}\": {names}. Pass --id <id> to choose one."
                ))
            }
        }
    };
    if let Some(row) = windows.iter().find(|row| row.id == query) {
        return Ok(SourceChoice {
            id: row.id.clone(),
            title: row.title.clone(),
        });
    }
    let exact: Vec<&SourceRow> = windows
        .iter()
        .copied()
        .filter(|row| row.title == query)
        .collect();
    if !exact.is_empty() {
        return choose(exact, "is titled");
    }
    let needle = query.to_lowercase();
    let partial: Vec<&SourceRow> = windows
        .iter()
        .copied()
        .filter(|row| row.title.to_lowercase().contains(&needle))
        .collect();
    choose(partial, "contains")
}

/// Progress reported by the host loop so the app window can show what is happening.
#[derive(Clone, Debug)]
pub enum HostEvent {
    /// The listener is open with `addr` and the pairing code `code` is in use.
    Listening { addr: SocketAddr, code: String },
    /// A viewer passed the encrypted handshake.
    ViewerConnected { peer: SocketAddr },
    /// Capture and encoding started for the connected viewer.
    Streaming {
        title: String,
        width: u32,
        height: u32,
        fps: u32,
        encoder: String,
    },
    /// The viewer session ended and the host is waiting for the next viewer again.
    ViewerDisconnected,
    /// A viewer could not be served (handshake or capture setup failed); the host keeps
    /// listening.
    SessionError(String),
    /// The host loop has ended.
    Stopped,
}

/// Result of waiting for the viewer's connect request that starts every session.
enum RequestOutcome {
    Request { name: String },
    Stopped,
    Error(String),
}

/// Reads the viewer's [`Message::ConnectRequest`] before the stream starts, so the approval
/// prompt can show the viewing PC's name.
fn wait_for_connect_request(
    conn: &mut SecureConnection,
    stop: Option<&AtomicBool>,
) -> RequestOutcome {
    let started = Instant::now();
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return RequestOutcome::Stopped;
        }
        if started.elapsed() > Duration::from_secs(8) {
            return RequestOutcome::Error("no connect request arrived".into());
        }
        match conn.poll_recv() {
            Ok(Some(bytes)) => match decode_message(&bytes) {
                Ok(Message::ConnectRequest { name }) => return RequestOutcome::Request { name },
                Ok(Message::Version { app }) => {
                    warn_if_version_differs(&app);
                }
                Ok(_) => return RequestOutcome::Error("expected a connect request".into()),
                Err(e) => return RequestOutcome::Error(e.to_string()),
            },
            Ok(None) => thread::sleep(Duration::from_millis(2)),
            Err(e) => return RequestOutcome::Error(format!("connection failed: {e}")),
        }
    }
}

/// Logs a warning when the viewer runs another RustUnion version.
fn warn_if_version_differs(app: &str) {
    let ours = env!("CARGO_PKG_VERSION");
    if app != ours {
        warn!(
            "viewer runs RustUnion {app}; this host runs {ours}; update both PCs to the same version"
        );
    }
}

/// Runs the streaming host until the listener fails, a session ends with `--once`, or the process
/// is stopped. Without `--code` the pairing code is stored in the per-user data directory and
/// reused on the next start, so viewers can reconnect after a host restart.
pub fn run_host(options: HostOptions, source: SourceChoice) -> Result<(), String> {
    run_host_loop(options, source, None, None)
}

/// Like [`run_host`], but stops soon after `stop` is set and reports progress through
/// `on_event`. Used by the app window.
pub fn run_host_controlled(
    options: HostOptions,
    source: SourceChoice,
    stop: Arc<AtomicBool>,
    on_event: Box<dyn Fn(HostEvent) + Send>,
) -> Result<(), String> {
    run_host_loop(options, source, Some(stop), Some(on_event))
}

fn run_host_loop(
    options: HostOptions,
    source: SourceChoice,
    stop: Option<Arc<AtomicBool>>,
    on_event: Option<Box<dyn Fn(HostEvent) + Send>>,
) -> Result<(), String> {
    let emit = |event: HostEvent| {
        if let Some(callback) = &on_event {
            callback(event);
        }
    };
    let should_stop = || {
        stop.as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    };
    options.validate()?;
    // If the program was moved and an autostart entry points at the old copy, refresh its path.
    if let Err(error) = crate::autostart::reconcile() {
        warn!("could not refresh the Windows autostart entry: {error}");
    }
    let (psk, code_display, saved_note) = match &options.code {
        Some(raw) => {
            let canonical =
                normalize_code(raw).map_err(|e| format!("invalid --code value: {e}"))?;
            (
                psk_from_normalized(&canonical),
                display_code(&canonical),
                None,
            )
        }
        None => {
            let dir = config::data_dir();
            let (display, created) = config::load_or_create_host_code(&dir)
                .map_err(|e| format!("could not load or create the saved pairing code: {e}"))?;
            let psk = psk_from_code(&display)
                .map_err(|e| format!("could not derive key from the saved pairing code: {e}"))?;
            let path = config::host_code_path(&dir);
            let note = if created {
                format!(
                    "New pairing code saved in {}; viewers can reconnect after a restart.",
                    path.display()
                )
            } else {
                format!("Using the saved pairing code in {}.", path.display())
            };
            (psk, display, Some(note))
        }
    };
    if let Some(path) = &options.record_input {
        std::fs::write(path, "")
            .map_err(|e| format!("could not create input log {}: {e}", path.display()))?;
    }
    let backend = system_backend()?;
    let listed = backend
        .screen_sources()
        .map_err(|e| format!("could not list displays and windows: {e}"))?;
    if !listed.iter().any(|row| row.id == source.id) {
        return Err(format!(
            "source \"{}\" ({}) is no longer available; run `rustunion list` again",
            source.title, source.id
        ));
    }
    let listener = TcpListener::bind(SocketAddr::new(options.bind, options.port))
        .map_err(|e| format!("could not listen on {}:{}: {e}", options.bind, options.port))?;
    let local = listener
        .local_addr()
        .map_err(|e| format!("could not read listener address: {e}"))?;
    // Make the host findable on the local network. A loopback-only listener and a one-shot
    // host (used for handed-off windows) are not advertised.
    let responder = if options.bind.is_loopback() || options.once {
        None
    } else {
        match discovery::Responder::start(discovery::Advertised {
            name: discovery::computer_name(),
            service: discovery::Service::Stream,
            tcp_port: local.port(),
        }) {
            Ok(responder) => Some(responder),
            Err(e) => {
                eprintln!("LAN discovery is off: {e}");
                None
            }
        }
    };
    let findable = responder.is_some();
    let _responder = responder;
    emit(HostEvent::Listening {
        addr: local,
        code: code_display.clone(),
    });
    println!("Source: \"{}\" [{}]", source.title, source.id);
    println!("Listening on {local}");
    if options.bind.is_loopback() {
        println!(
            "Loopback only. Add --bind 0.0.0.0 on the host to accept a viewer from another PC."
        );
    } else if findable {
        println!(
            "Findable on the local network (UDP {}); viewers can click Find or run `rustunion view` without an address.",
            discovery::STREAM_DISCOVERY_PORT
        );
    }
    println!("Pairing code: {code_display}");
    if let Some(note) = saved_note {
        println!("{note}");
    }
    if !options.input {
        println!("Remote input: disabled (--no-input).");
    } else if let Some(path) = &options.record_input {
        println!(
            "Remote input: recording to {} (nothing is injected).",
            path.display()
        );
    } else {
        println!("Remote input: enabled (mouse and keyboard from the viewer).");
    }
    let selection = ScreenSelection::Listed(source.id.clone());
    let input_target = InputTarget::from_source_id(&source.id);
    let input_mode = if !options.input {
        None
    } else if let Some(path) = &options.record_input {
        Some(InputMode::Record(path.clone()))
    } else {
        Some(InputMode::Inject)
    };

    if stop.is_some() {
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("could not set listener mode: {e}"))?;
    }
    let mut limiter = RateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(60));
    loop {
        if should_stop() {
            emit(HostEvent::Stopped);
            return Ok(());
        }
        let (stream, peer) = if stop.is_some() {
            loop {
                if should_stop() {
                    emit(HostEvent::Stopped);
                    return Ok(());
                }
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => return Err(format!("accept failed: {e}")),
                }
            }
        } else {
            listener
                .accept()
                .map_err(|e| format!("accept failed: {e}"))?
        };
        let _ = stream.set_nodelay(true);
        // On Windows a socket accepted from a non-blocking listener is non-blocking as well;
        // the session code uses blocking reads and writes.
        if let Err(e) = stream.set_nonblocking(false) {
            eprintln!("Viewer connection from {peer}: could not switch to blocking mode: {e}");
            emit(HostEvent::SessionError(format!(
                "a viewer from {peer} could not be prepared: {e}"
            )));
            continue;
        }
        if let Err(wait) = limiter.check(peer.ip(), Instant::now()) {
            eprintln!(
                "Connection from {peer} is rate-limited after repeated failures; retry in {:.0} s",
                wait.as_secs_f64().ceil()
            );
            drop(stream);
            continue;
        }
        println!("Viewer connection from {peer}");
        let encryption = Encryption::from(options.encryption);
        let accepted = if options.approval.is_some() {
            // A PC that found this host on the network may pair without a code; its user sees
            // the same confirmation code and this host's user approves or denies it below.
            SecureConnection::accept_pairing_with(stream, &psk, encryption)
        } else {
            SecureConnection::accept_with(stream, &psk, encryption)
        };
        let mut conn = match accepted {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("Handshake from {peer} rejected: {e}");
                let message = match &e {
                    // Both PCs have the right pairing code; only the encryption setting differs,
                    // so the attempt is not counted as a failed handshake.
                    SecureError::EncryptionMismatch(reason) => {
                        format!("a viewer from {peer} was rejected: {reason}")
                    }
                    _ => {
                        limiter.record_failure(peer.ip(), Instant::now());
                        format!("a viewer from {peer} failed the pairing handshake")
                    }
                };
                emit(HostEvent::SessionError(message));
                continue;
            }
        };
        conn.log_established(peer);
        let viewer_name = match wait_for_connect_request(&mut conn, stop.as_deref()) {
            RequestOutcome::Request { name } => name,
            RequestOutcome::Stopped => {
                emit(HostEvent::Stopped);
                return Ok(());
            }
            RequestOutcome::Error(e) => {
                limiter.record_failure(peer.ip(), Instant::now());
                eprintln!("Viewer connection from {peer} could not start: {e}");
                emit(HostEvent::SessionError(format!(
                    "a viewer from {peer} could not start: {e}"
                )));
                emit(HostEvent::ViewerDisconnected);
                continue;
            }
        };
        if let Some(center) = &options.approval {
            // Both PCs derived this code from the Noise handshake, so the viewer can verify
            // that the approval it receives comes from this host.
            let code = conn.confirmation_code().to_string();
            let request = match encode_message(&Message::ApproveCode { code: code.clone() }) {
                Ok(bytes) => bytes,
                Err(e) => {
                    let message = format!("protocol error: {e}");
                    eprintln!("{message}");
                    emit(HostEvent::SessionError(message));
                    emit(HostEvent::ViewerDisconnected);
                    continue;
                }
            };
            if let Err(e) = conn.send(&request) {
                eprintln!("Could not send the approval code to {peer}: {e}");
                emit(HostEvent::SessionError(format!(
                    "a viewer from {peer} lost the connection before approval"
                )));
                emit(HostEvent::ViewerDisconnected);
                continue;
            }
            println!(
                "Viewer \"{viewer_name}\" at {peer} asks to connect; confirmation code {code}"
            );
            let never_stop = AtomicBool::new(false);
            let stop_ref = stop.as_deref().unwrap_or(&never_stop);
            match center.ask(ApprovalKind::Viewer, &viewer_name, &code, stop_ref) {
                ApprovalOutcome::Approved => {
                    if conn.pairing() {
                        // First contact: give the viewer this host's pairing code so it can
                        // reconnect later without another approval.
                        match encode_message(&Message::Paired {
                            code: code_display.clone(),
                        }) {
                            Ok(paired) => {
                                if let Err(e) = conn.send(&paired) {
                                    eprintln!("Could not send the pairing code to {peer}: {e}");
                                    emit(HostEvent::SessionError(format!(
                                        "a viewer from {peer} lost the connection after approval"
                                    )));
                                    emit(HostEvent::ViewerDisconnected);
                                    continue;
                                }
                            }
                            Err(e) => {
                                let message = format!("protocol error: {e}");
                                eprintln!("{message}");
                                emit(HostEvent::SessionError(message));
                                emit(HostEvent::ViewerDisconnected);
                                continue;
                            }
                        }
                    }
                    println!("Viewer \"{viewer_name}\" at {peer} was approved");
                }
                ApprovalOutcome::Denied => {
                    // A user's explicit Deny is not a failed handshake and must not consume
                    // the lockout budget for that IP address.
                    if let Ok(denied) = encode_message(&Message::ApprovalDenied) {
                        let _ = conn.send(&denied);
                    }
                    drain_after_denial(&mut conn);
                    println!("Viewer \"{viewer_name}\" at {peer} was denied");
                    emit(HostEvent::SessionError(format!(
                        "connection from \"{viewer_name}\" was denied"
                    )));
                    emit(HostEvent::ViewerDisconnected);
                    continue;
                }
                ApprovalOutcome::Stopped => {
                    emit(HostEvent::Stopped);
                    return Ok(());
                }
            }
        }
        limiter.record_success(peer.ip());
        emit(HostEvent::ViewerConnected { peer });
        let input = match &input_mode {
            Some(mode) => match InputHandler::new(input_target, mode.clone()) {
                Ok(handler) => Some(handler),
                Err(e) => {
                    eprintln!("Could not prepare remote input for {peer}: {e}");
                    drop(conn);
                    if options.once {
                        return Err(e);
                    }
                    emit(HostEvent::SessionError(e));
                    emit(HostEvent::ViewerDisconnected);
                    continue;
                }
            },
            None => None,
        };
        let setup = match SessionSetup::open(
            &backend,
            &selection,
            &source.title,
            &options,
            stop.as_deref(),
        ) {
            Ok(setup) => setup,
            Err(e) => {
                if should_stop() {
                    emit(HostEvent::Stopped);
                    return Ok(());
                }
                eprintln!("Could not start capture for {peer}: {e}");
                drop(conn);
                if options.once {
                    return Err(e);
                }
                emit(HostEvent::SessionError(e));
                emit(HostEvent::ViewerDisconnected);
                continue;
            }
        };
        emit(HostEvent::Streaming {
            title: setup.info.title.clone(),
            width: u32::from(setup.info.width),
            height: u32::from(setup.info.height),
            fps: u32::from(setup.info.fps),
            encoder: setup.encoder_desc.clone(),
        });
        println!(
            "Streaming \"{}\" as {}x{} @ {} fps, encoder {}",
            setup.info.title,
            setup.info.width,
            setup.info.height,
            setup.info.fps,
            setup.encoder_desc
        );
        match run_session(&mut conn, setup, input, &options, stop.as_deref()) {
            Ok(summary) => {
                println!("{summary}");
                emit(HostEvent::ViewerDisconnected);
                if options.once || should_stop() {
                    break;
                }
            }
            Err(e) => {
                eprintln!("Session with {peer} failed: {e}");
                emit(HostEvent::SessionError(e.clone()));
                emit(HostEvent::ViewerDisconnected);
                if options.once {
                    return Err(e);
                }
                if should_stop() {
                    break;
                }
            }
        }
        drop(conn);
        println!("Waiting for the next viewer (Ctrl+C to stop)...");
    }
    emit(HostEvent::Stopped);
    Ok(())
}

struct SessionSetup {
    info: StreamInfo,
    source: Box<dyn FrameSource>,
    first_frame: VideoFrame,
    encoder: Box<dyn VideoEncoder>,
    encoder_desc: String,
}

impl SessionSetup {
    fn open(
        backend: &Arc<dyn VideoBackend>,
        selection: &ScreenSelection,
        source_title: &str,
        options: &HostOptions,
        stop: Option<&AtomicBool>,
    ) -> Result<Self, String> {
        let wake = no_wake();
        let mut constraints =
            CaptureConstraints::new(options.max_width, options.max_height, options.fps);
        constraints.cursor = options.cursor && !options.input;
        let mut source = backend
            .open_screen(selection, constraints, wake.clone())
            .map_err(|e| format!("open capture: {e}"))?;
        let first_frame = wait_first_frame(source.as_mut(), Duration::from_secs(6), stop)?;
        let (coded_w, coded_h) = coded_size_for(
            first_frame.width,
            first_frame.height,
            options.max_width,
            options.max_height,
        );
        let mut config = EncoderConfig::h264(coded_w, coded_h, options.fps, options.bitrate_bps);
        config.content = ContentHint::Screen;
        // Keyframes only when needed: the first frame, after frame drops, and when the viewer
        // asks. A periodic IDR (the old five-second interval) stalled the low-latency stream
        // while a large keyframe was sent.
        config.keyframe_interval = None;
        config.implementation = if options.software {
            ImplPreference::SoftwareOnly
        } else {
            ImplPreference::PreferHardware
        };
        let encoder = backend.encoder(config, wake).map_err(|e| {
            format!(
                "open H.264 encoder for {coded_w}x{coded_h} at {} fps: {e}",
                options.fps
            )
        })?;
        let encoder_info = encoder.info();
        let encoder_desc = format!("{} ({:?})", encoder_info.name, encoder_info.implementation);
        let width =
            u16::try_from(coded_w).map_err(|_| format!("coded width {coded_w} is out of range"))?;
        let height = u16::try_from(coded_h)
            .map_err(|_| format!("coded height {coded_h} is out of range"))?;
        let title = truncate_utf8(source_title, MAX_TITLE_LEN);
        let info = StreamInfo::new(
            Codec::H264,
            u32::from(width),
            u32::from(height),
            options.fps,
            title,
        )
        .map_err(|e| format!("invalid stream info: {e}"))?
        .with_input(options.input);
        Ok(SessionSetup {
            info,
            source,
            first_frame,
            encoder,
            encoder_desc,
        })
    }
}

fn wait_first_frame(
    source: &mut dyn FrameSource,
    timeout: Duration,
    stop: Option<&AtomicBool>,
) -> Result<VideoFrame, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err("sharing was stopped".into());
        }
        while let Some(event) = source.try_event() {
            match event {
                SourceEvent::Ended(reason) => {
                    return Err(format!(
                        "capture source ended before the first frame ({reason:?})"
                    ));
                }
                SourceEvent::Error(e) => warn!("capture event error: {e}"),
                SourceEvent::Started { width, height, fps } => {
                    debug!("capture started: {width}x{height} @ {fps} fps")
                }
                _ => {}
            }
        }
        if let Some(frame) = source.try_recv() {
            return Ok(frame);
        }
        if Instant::now() >= deadline {
            return Err(
                "timed out waiting for the first captured frame (is the window minimized or hidden?)"
                    .into(),
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
}

struct OutFrame {
    frame_id: u32,
    keyframe: bool,
    capture_us: u64,
    data: kessel_video::Bytes,
}

#[derive(Default)]
struct StreamSummary {
    frames_queued: u64,
    keyframes_queued: u64,
    frames_dropped: u64,
    frames_skipped: u64,
    inputs_busy: u64,
    encoder_frames_out: u64,
    encoder_dropped_by_rc: u64,
    end_reason: Option<String>,
}

enum SendOutcome {
    PeerGone,
    Failed(String),
}

fn send_encoded(conn: &mut SecureConnection, bytes: &[u8]) -> Result<(), SendOutcome> {
    conn.send(bytes).map_err(|e| {
        if is_peer_gone(&e) {
            SendOutcome::PeerGone
        } else {
            SendOutcome::Failed(format!("send: {e}"))
        }
    })
}

fn send_message(conn: &mut SecureConnection, message: &Message) -> Result<(), SendOutcome> {
    let mut bytes = Vec::new();
    encode_message_into(message, &mut bytes)
        .map_err(|e| SendOutcome::Failed(format!("protocol error: {e}")))?;
    send_encoded(conn, &bytes)
}

/// Folder where files dragged onto the viewer are saved on the host.
fn file_receive_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let downloads = PathBuf::from(profile).join("Downloads");
        if downloads.is_dir() {
            return downloads.join("RustUnion");
        }
    }
    config::data_dir().join("received")
}

fn send_video_frame(
    conn: &mut SecureConnection,
    info: &StreamInfo,
    frame: &OutFrame,
    scratch: &mut Vec<u8>,
) -> Result<usize, SendOutcome> {
    let meta = FrameMeta {
        frame_id: frame.frame_id,
        keyframe: frame.keyframe,
        capture_us: frame.capture_us,
        width: info.width,
        height: info.height,
    };
    let data: &[u8] = &frame.data;
    let chunk_count =
        frame_chunk_count(data).map_err(|e| SendOutcome::Failed(format!("protocol error: {e}")))?;
    let mut bytes = 0usize;
    for (index, piece) in data.chunks(MAX_CHUNK_DATA).enumerate() {
        encode_frame_chunk_into(&meta, index as u16, chunk_count, piece, scratch)
            .map_err(|e| SendOutcome::Failed(format!("protocol error: {e}")))?;
        match conn.send(scratch) {
            Ok(()) => bytes += scratch.len(),
            Err(e) if is_peer_gone(&e) => return Err(SendOutcome::PeerGone),
            Err(e) => return Err(SendOutcome::Failed(format!("send video: {e}"))),
        }
    }
    Ok(bytes)
}

#[derive(Debug, PartialEq, Eq)]
struct PreparedFrame {
    keyframe: bool,
    frame_id: u32,
}

/// Keeps the viewer's H.264 reference chain intact.
///
/// The gate starts closed (only a keyframe may go out), closes again whenever the network queue
/// rejects a frame, and reopens only for the next keyframe. Frame ids advance only for frames
/// that were actually queued, so the viewer sees consecutive ids.
struct FrameGate {
    dropping: bool,
    next_frame_id: u32,
}

impl FrameGate {
    fn new() -> Self {
        FrameGate {
            dropping: true,
            next_frame_id: 0,
        }
    }

    fn prepare(&mut self, keyframe: bool) -> Option<PreparedFrame> {
        if self.dropping {
            if !keyframe {
                return None;
            }
            self.dropping = false;
        }
        Some(PreparedFrame {
            keyframe,
            frame_id: self.next_frame_id,
        })
    }

    fn mark_sent(&mut self) {
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
    }

    fn mark_dropped(&mut self) {
        self.dropping = true;
    }
}

fn run_session(
    conn: &mut SecureConnection,
    setup: SessionSetup,
    mut input: Option<InputHandler>,
    options: &HostOptions,
    stop: Option<&AtomicBool>,
) -> Result<String, String> {
    let SessionSetup {
        info,
        source,
        first_frame,
        encoder,
        encoder_desc,
    } = setup;
    let info_message =
        encode_message(&Message::StreamInfo(info.clone())).map_err(|e| format!("protocol: {e}"))?;
    conn.send(&info_message)
        .map_err(|e| format!("send stream info: {e}"))?;
    let version_message = encode_message(&Message::Version {
        app: env!("CARGO_PKG_VERSION").to_owned(),
    })
    .map_err(|e| format!("protocol: {e}"))?;
    conn.send(&version_message)
        .map_err(|e| format!("send version: {e}"))?;

    let mut audio: Option<(SystemAudioCapture, Instant)> = None;
    if options.audio {
        match SystemAudioCapture::start() {
            Ok((capture, format)) => {
                let format_message = Message::AudioFormat {
                    sample_rate: format.sample_rate,
                    channels: format.channels,
                    bits: 16,
                };
                match send_message(conn, &format_message) {
                    Ok(()) => {
                        info!(
                            "system audio: {} Hz, {} channel(s)",
                            format.sample_rate, format.channels
                        );
                        audio = Some((capture, Instant::now()));
                    }
                    Err(SendOutcome::PeerGone) => return Err("viewer disconnected".into()),
                    Err(SendOutcome::Failed(e)) => return Err(e),
                }
            }
            Err(e) => warn!("system audio is off: {e}"),
        }
    }
    let clip_io = SystemClipboard;
    let mut clipboard = options.clipboard.then(|| ClipboardSync::start(&clip_io));
    let mut files: Option<FileReceiver> = None;

    let (frame_tx, frame_rx) = mpsc::sync_channel::<OutFrame>(FRAME_QUEUE_DEPTH);
    let (ctl_tx, ctl_rx) = mpsc::channel::<()>();
    let (rate_tx, rate_rx) = mpsc::channel::<u32>();
    let dropped_frames = Arc::new(AtomicU64::new(0));
    let stream_dropped = Arc::clone(&dropped_frames);
    let stream_info = info.clone();
    let stream_handle = thread::Builder::new()
        .name("rustunion-stream".into())
        .spawn(move || {
            stream_loop(
                source,
                first_frame,
                encoder,
                stream_info,
                frame_tx,
                ctl_rx,
                rate_rx,
                stream_dropped,
            )
        })
        .map_err(|e| format!("could not spawn encode thread: {e}"))?;

    let started = Instant::now();
    let mut frames_sent: u64 = 0;
    let mut keyframes_sent: u64 = 0;
    let mut bytes_sent: u64 = 0;
    let mut keyframe_requests: u64 = 0;
    let mut network_error: Option<String> = None;
    let mut stream_ended_cleanly = false;
    let mut peer_gone = false;
    let mut viewer_timed_out = false;
    let mut input_ignored: u64 = 0;
    let mut liveness = Liveness::new(Instant::now());
    let base_bps = options.bitrate_bps;
    let min_bps = (base_bps / 4).max(300_000).min(base_bps);
    let mut target_bps = base_bps;
    let mut last_rate_check = Instant::now();
    let mut last_rate_adjust = Instant::now();
    let mut last_sent_snapshot: u64 = 0;
    let mut last_dropped_snapshot: u64 = 0;
    // Reused for every video chunk and audio chunk so steady streaming does not allocate a
    // fresh encoded message per chunk.
    let mut send_scratch: Vec<u8> = Vec::new();
    let mut audio_pcm: Vec<u8> = Vec::new();

    'session: loop {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            break;
        }
        if liveness.peer_dead(Instant::now()) {
            viewer_timed_out = true;
            peer_gone = true;
            break;
        }
        let now = Instant::now();
        // Service audio before video so a queued video frame cannot delay audio under network
        // backpressure.
        let mut audio_failed = false;
        let mut audio_send_error: Option<SendOutcome> = None;
        if let Some((capture, next_poll)) = audio.as_mut()
            && now >= *next_poll
        {
            *next_poll = now + Duration::from_millis(10);
            match capture.poll_pcm_into(&mut audio_pcm) {
                Ok(()) => {
                    let mut chunks_this_tick = 0usize;
                    for chunk in audio_pcm.chunks(MAX_AUDIO_CHUNK) {
                        if chunks_this_tick >= 4 {
                            debug!("system audio backlog dropped");
                            break;
                        }
                        let encoded = encode_audio_chunk_into(chunk, &mut send_scratch)
                            .map_err(|e| SendOutcome::Failed(format!("protocol error: {e}")))
                            .and_then(|()| send_encoded(conn, &send_scratch));
                        match encoded {
                            Ok(()) => chunks_this_tick += 1,
                            Err(e) => {
                                audio_send_error = Some(e);
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    warn!("system audio capture ended: {e}");
                    audio_failed = true;
                }
            }
        }
        if audio_failed {
            audio = None;
        }
        if let Some(error) = audio_send_error {
            match error {
                SendOutcome::PeerGone => {
                    peer_gone = true;
                    break;
                }
                SendOutcome::Failed(e) => {
                    network_error = Some(e);
                    break;
                }
            }
        }
        // Send at most one queued frame per iteration; the next iteration services audio and
        // viewer input again before the next frame.
        match frame_rx.try_recv() {
            Ok(frame) => match send_video_frame(conn, &info, &frame, &mut send_scratch) {
                Ok(bytes) => {
                    frames_sent += 1;
                    bytes_sent += bytes as u64;
                    if frame.keyframe {
                        keyframes_sent += 1;
                    }
                }
                Err(SendOutcome::PeerGone) => {
                    peer_gone = true;
                    break;
                }
                Err(SendOutcome::Failed(e)) => {
                    network_error = Some(e);
                    break;
                }
            },
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                stream_ended_cleanly = true;
                break;
            }
        }
        if peer_gone || network_error.is_some() {
            break;
        }
        match conn.poll_recv() {
            Ok(Some(bytes)) => {
                liveness.mark_received(Instant::now());
                match decode_message(&bytes) {
                    Ok(Message::RequestKeyframe) => {
                        keyframe_requests += 1;
                        // If the capture thread is already gone, the next try_recv reports why.
                        let _ = ctl_tx.send(());
                    }
                    Ok(Message::Goodbye) => break,
                    Ok(Message::KeepAlive) => {}
                    Ok(Message::Version { app }) => warn_if_version_differs(&app),
                    Ok(Message::ClipboardText { text }) => {
                        if let Some(sync) = clipboard.as_mut()
                            && !sync.receive(&clip_io, &text)
                        {
                            debug!("could not write the viewer's clipboard text");
                        }
                    }
                    Ok(Message::FileOffer { id, name, size }) => {
                        let receiver =
                            files.get_or_insert_with(|| FileReceiver::new(file_receive_dir()));
                        let ok = match receiver.on_offer(id, &name, size) {
                            Ok(accepted) => {
                                info!(
                                    "receiving file \"{}\" ({} bytes) into {}",
                                    accepted.name,
                                    accepted.size,
                                    accepted.destination.display()
                                );
                                true
                            }
                            Err(e) => {
                                warn!("file offer rejected: {e}");
                                false
                            }
                        };
                        match send_message(conn, &Message::FileAck { id, ok }) {
                            Ok(()) => {}
                            Err(SendOutcome::PeerGone) => {
                                peer_gone = true;
                                break;
                            }
                            Err(SendOutcome::Failed(e)) => {
                                network_error = Some(e);
                                break;
                            }
                        }
                    }
                    Ok(Message::FileChunk { id, data }) => {
                        let outcome = match files.as_mut() {
                            Some(receiver) => match receiver.on_chunk(id, &data) {
                                Ok(()) => Ok(()),
                                Err(e) => {
                                    receiver.cancel();
                                    Err(e)
                                }
                            },
                            None => Err("no file transfer is active".into()),
                        };
                        if let Err(e) = outcome {
                            warn!("file chunk rejected: {e}");
                            match send_message(conn, &Message::FileAck { id, ok: false }) {
                                Ok(()) => {}
                                Err(SendOutcome::PeerGone) => {
                                    peer_gone = true;
                                    break;
                                }
                                Err(SendOutcome::Failed(e)) => {
                                    network_error = Some(e);
                                    break;
                                }
                            }
                        }
                    }
                    Ok(Message::FileDone { id }) => {
                        let result = match files.as_mut() {
                            Some(receiver) => match receiver.on_done(id) {
                                Ok(path) => Ok(path),
                                Err(e) => {
                                    receiver.cancel();
                                    Err(e)
                                }
                            },
                            None => Err("no file transfer is active".into()),
                        };
                        let ok = match result {
                            Ok(path) => {
                                info!("file saved to {}", path.display());
                                println!("File saved to {}", path.display());
                                true
                            }
                            Err(e) => {
                                warn!("file transfer failed: {e}");
                                false
                            }
                        };
                        match send_message(conn, &Message::FileAck { id, ok }) {
                            Ok(()) => {}
                            Err(SendOutcome::PeerGone) => {
                                peer_gone = true;
                                break;
                            }
                            Err(SendOutcome::Failed(e)) => {
                                network_error = Some(e);
                                break;
                            }
                        }
                    }
                    Ok(
                        message @ (Message::PointerMove { .. }
                        | Message::PointerButton { .. }
                        | Message::PointerScroll { .. }
                        | Message::Key { .. }
                        | Message::InputReset),
                    ) => {
                        if let Some(handler) = input.as_mut() {
                            handler.handle(&message);
                        } else {
                            input_ignored += 1;
                        }
                    }
                    Ok(other) => {
                        network_error = Some(format!("unexpected message from viewer: {other:?}"));
                        break;
                    }
                    Err(e) => {
                        network_error = Some(format!("protocol error from viewer: {e}"));
                        break 'session;
                    }
                }
            }
            Ok(None) => {}
            Err(SecureError::PeerClosed) => {
                peer_gone = true;
                break;
            }
            Err(e) if is_peer_gone(&e) => {
                peer_gone = true;
                break;
            }
            Err(e) => {
                network_error = Some(format!("receive from viewer: {e}"));
                break;
            }
        }
        if liveness.keepalive_due(now) {
            match encode_message(&Message::KeepAlive) {
                Ok(message) => match conn.send(&message) {
                    Ok(()) => liveness.mark_sent(now),
                    Err(e) if is_peer_gone(&e) => {
                        peer_gone = true;
                        break;
                    }
                    Err(e) => {
                        network_error = Some(format!("send keepalive: {e}"));
                        break;
                    }
                },
                Err(e) => {
                    network_error = Some(format!("protocol: {e}"));
                    break;
                }
            }
        }
        if let Some(sync) = clipboard.as_mut()
            && let Some(text) = sync.poll(&clip_io, now)
        {
            match send_message(conn, &Message::ClipboardText { text }) {
                Ok(()) => {}
                Err(SendOutcome::PeerGone) => {
                    peer_gone = true;
                    break;
                }
                Err(SendOutcome::Failed(e)) => {
                    network_error = Some(e);
                    break;
                }
            }
        }
        if options.adaptive && now.duration_since(last_rate_check) >= Duration::from_secs(1) {
            last_rate_check = now;
            let dropped = dropped_frames.load(Ordering::Relaxed);
            let dropped_delta = dropped.saturating_sub(last_dropped_snapshot);
            let sent_delta = frames_sent.saturating_sub(last_sent_snapshot);
            last_dropped_snapshot = dropped;
            last_sent_snapshot = frames_sent;
            let since_adjust = now.duration_since(last_rate_adjust);
            if let Some(next_bps) = adapt_bitrate(
                target_bps,
                base_bps,
                min_bps,
                dropped_delta,
                sent_delta,
                since_adjust,
            ) {
                let lowered = next_bps < target_bps;
                target_bps = next_bps;
                let _ = rate_tx.send(target_bps);
                last_rate_adjust = now;
                if lowered {
                    info!(
                        "network backpressure: bitrate lowered to {} kbit/s",
                        target_bps / 1000
                    );
                } else {
                    info!(
                        "network recovered: bitrate raised to {} kbit/s",
                        target_bps / 1000
                    );
                }
            } else if dropped_delta > 0 {
                // Keep the 1 s lowering interval ticking even when the floor was already hit.
                let attempts = dropped_delta + sent_delta;
                let pressure = attempts == 0 || dropped_delta.saturating_mul(10) >= attempts;
                if pressure && since_adjust >= Duration::from_secs(1) {
                    last_rate_adjust = now;
                }
            }
        }
    }

    // Release every key and mouse button before the capture thread is joined, so a viewer that
    // vanished cannot leave a modifier stuck on the host.
    if let Some(handler) = input.as_mut() {
        handler.release_all();
    }
    let input_stats = input.as_ref().map(|handler| handler.stats().clone());
    drop(frame_rx);
    drop(ctl_tx);
    drop(rate_tx);
    let stream_result = match stream_handle.join() {
        Ok(result) => result,
        Err(_) => Err("encode thread panicked".into()),
    };
    if stream_result.is_ok()
        && stream_ended_cleanly
        && !peer_gone
        && network_error.is_none()
        && let Ok(bye) = encode_message(&Message::Goodbye)
    {
        let _ = conn.send(&bye);
    }
    if let Some(error) = network_error {
        return Err(error);
    }
    let stream = stream_result?;
    let elapsed = started.elapsed();
    let seconds = elapsed.as_secs_f64();
    let fps = if seconds > 0.0 {
        frames_sent as f64 / seconds
    } else {
        0.0
    };
    let mbit_s = if seconds > 0.0 {
        bytes_sent as f64 * 8.0 / seconds / 1_000_000.0
    } else {
        0.0
    };
    let mut line = format!(
        "Stream summary: {frames_sent} frames sent ({keyframes_sent} keyframes, {} dropped for backpressure, {keyframe_requests} keyframe requests), {:.2} MB, {:.1} fps, {:.2} Mbit/s, encoder {encoder_desc}",
        stream.frames_dropped,
        bytes_sent as f64 / 1_000_000.0,
        fps,
        mbit_s
    );
    if let Some(reason) = &stream.end_reason {
        line.push_str(&format!(", {reason}"));
    }
    if let Some(stats) = &input_stats
        && (stats.total() > 0 || stats.failed > 0)
    {
        line.push_str(&format!(", input: {}", stats.summary()));
    }
    if input_ignored > 0 {
        line.push_str(&format!(
            ", ignored {input_ignored} input messages (host input disabled)"
        ));
    }
    if viewer_timed_out {
        line.push_str(", viewer stopped responding");
    }
    info!(
        "encode thread: queued {} frames ({} keyframes), skipped {} until keyframe, {} submit busy, encoder out {}, rc dropped {}",
        stream.frames_queued,
        stream.keyframes_queued,
        stream.frames_skipped,
        stream.inputs_busy,
        stream.encoder_frames_out,
        stream.encoder_dropped_by_rc
    );
    Ok(line)
}

#[allow(clippy::too_many_arguments)]
fn stream_loop(
    mut source: Box<dyn FrameSource>,
    first_frame: VideoFrame,
    mut encoder: Box<dyn VideoEncoder>,
    info: StreamInfo,
    frame_tx: SyncSender<OutFrame>,
    ctl_rx: Receiver<()>,
    rate_rx: Receiver<u32>,
    dropped_frames: Arc<AtomicU64>,
) -> Result<StreamSummary, String> {
    let mut summary = StreamSummary::default();
    let mut pending = Some(first_frame);
    let mut gate = FrameGate::new();
    let mut source_ended_at: Option<Instant> = None;

    'outer: loop {
        loop {
            match ctl_rx.try_recv() {
                Ok(()) => encoder.request_keyframe(),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        }
        let mut new_rate: Option<u32> = None;
        while let Ok(bitrate_bps) = rate_rx.try_recv() {
            new_rate = Some(bitrate_bps);
        }
        if let Some(bitrate_bps) = new_rate
            && let Err(e) = encoder.set_rates(Rates::new(bitrate_bps, u32::from(info.fps)))
        {
            warn!("could not change the encoder bitrate: {e}");
        }

        let mut frame = pending.take();
        while let Some(newer) = source.try_recv() {
            frame = Some(newer);
        }
        while let Some(event) = source.try_event() {
            match event {
                SourceEvent::Ended(reason) => {
                    if source_ended_at.is_none() {
                        source_ended_at = Some(Instant::now());
                    }
                    summary.end_reason = Some(format!("source ended ({reason:?})"));
                }
                SourceEvent::Error(e) => warn!("capture error: {e}"),
                SourceEvent::Started { width, height, fps } => {
                    debug!("capture now {width}x{height} @ {fps} fps")
                }
                _ => {}
            }
        }
        if let Some(frame) = frame {
            match encoder.submit(&frame, EncodeOptions::default()) {
                Ok(()) => {}
                Err(VideoError::Busy) => summary.inputs_busy += 1,
                Err(e) => return Err(format!("encoder submit failed: {e}")),
            }
        }

        while let Some(polled) = encoder.poll() {
            match polled {
                Ok(encoded) => {
                    if encoded.width != u32::from(info.width)
                        || encoded.height != u32::from(info.height)
                    {
                        return Err(format!(
                            "encoder produced {}x{} instead of {}x{}",
                            encoded.width, encoded.height, info.width, info.height
                        ));
                    }
                    let Some(prepared) = gate.prepare(encoded.keyframe) else {
                        summary.frames_skipped += 1;
                        continue;
                    };
                    let out = OutFrame {
                        frame_id: prepared.frame_id,
                        keyframe: prepared.keyframe,
                        capture_us: encoded.capture_us,
                        data: encoded.data,
                    };
                    match frame_tx.try_send(out) {
                        Ok(()) => {
                            gate.mark_sent();
                            summary.frames_queued += 1;
                            if prepared.keyframe {
                                summary.keyframes_queued += 1;
                            }
                        }
                        Err(TrySendError::Full(_)) => {
                            summary.frames_dropped += 1;
                            dropped_frames.fetch_add(1, Ordering::Relaxed);
                            gate.mark_dropped();
                            encoder.request_keyframe();
                        }
                        Err(TrySendError::Disconnected(_)) => break 'outer,
                    }
                }
                Err(e) => return Err(format!("encoder failed: {e}")),
            }
        }
        if let Some(at) = source_ended_at
            && at.elapsed() >= Duration::from_millis(200)
        {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }

    let stats = encoder.stats();
    summary.encoder_frames_out = stats.frames_out;
    summary.encoder_dropped_by_rc = stats.dropped_by_rc;
    Ok(summary)
}

/// Applies one adaptive-bitrate decision.
///
/// With drop pressure (any drops and at least 10 % of attempts dropped) the target is lowered
/// by 15 % at most once per second, never below `min_bps`. Without pressure it is raised by
/// 10 % at most once every 5 s, never above `base_bps`. Returns `None` when nothing changes.
fn adapt_bitrate(
    target_bps: u32,
    base_bps: u32,
    min_bps: u32,
    dropped_delta: u64,
    sent_delta: u64,
    since_adjust: Duration,
) -> Option<u32> {
    let attempts = dropped_delta + sent_delta;
    let pressure =
        dropped_delta > 0 && (attempts == 0 || dropped_delta.saturating_mul(10) >= attempts);
    if pressure {
        if since_adjust < Duration::from_secs(1) {
            return None;
        }
        let reduced = ((u64::from(target_bps) * 85 / 100) as u32).max(min_bps);
        (reduced < target_bps).then_some(reduced)
    } else {
        if target_bps >= base_bps || since_adjust < Duration::from_secs(5) {
            return None;
        }
        let raised = ((u64::from(target_bps) * 110 / 100) as u32).min(base_bps);
        (raised > target_bps).then_some(raised)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_bitrate_lowers_on_drop_pressure_and_respects_intervals() {
        let base = 8_000_000;
        let min = base / 4;
        // Few drops (under 10 %) do not count as pressure.
        assert_eq!(
            adapt_bitrate(base, base, min, 1, 19, Duration::from_secs(1)),
            None
        );
        // Enough drops lower by 15 %, but only once per second.
        assert_eq!(
            adapt_bitrate(base, base, min, 2, 18, Duration::from_millis(500)),
            None
        );
        assert_eq!(
            adapt_bitrate(base, base, min, 2, 18, Duration::from_secs(1)),
            Some(6_800_000)
        );
        // The floor stops further lowering.
        assert_eq!(
            adapt_bitrate(min, base, min, 5, 0, Duration::from_secs(1)),
            None
        );
        // Recovery raises by 10 % with a 5 s interval and stops at the base rate.
        assert_eq!(
            adapt_bitrate(4_000_000, base, min, 0, 20, Duration::from_secs(4)),
            None
        );
        assert_eq!(
            adapt_bitrate(4_000_000, base, min, 0, 20, Duration::from_secs(5)),
            Some(4_400_000)
        );
        assert_eq!(
            adapt_bitrate(7_900_000, base, min, 0, 20, Duration::from_secs(5)),
            Some(base)
        );
        assert_eq!(
            adapt_bitrate(base, base, min, 0, 20, Duration::from_secs(60)),
            None
        );
    }

    #[test]
    fn options_validate_ranges() {
        assert!(HostOptions::default().validate().is_ok());
        assert!(
            HostOptions {
                fps: 0,
                ..HostOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            HostOptions {
                bitrate_bps: 500,
                ..HostOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            HostOptions {
                max_width: 15,
                ..HostOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            HostOptions {
                max_height: 9000,
                ..HostOptions::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn frame_gate_waits_for_keyframe_and_keeps_ids_consecutive() {
        let mut gate = FrameGate::new();
        // Before the first keyframe, delta frames are skipped.
        assert_eq!(gate.prepare(false), None);
        let first = gate.prepare(true).unwrap();
        assert!(first.keyframe);
        assert_eq!(first.frame_id, 0);
        gate.mark_sent();
        let second = gate.prepare(false).unwrap();
        assert_eq!(second.frame_id, 1);
        // The queue is full when frame 1 is offered: mark_dropped closes the gate and the id
        // stays with 1 for the next frame that is actually sent.
        gate.mark_dropped();
        assert_eq!(gate.prepare(false), None);
        assert_eq!(gate.prepare(false), None);
        let recovered = gate.prepare(true).unwrap();
        assert!(recovered.keyframe);
        assert_eq!(recovered.frame_id, 1);
        gate.mark_sent();
        let next = gate.prepare(false).unwrap();
        assert_eq!(next.frame_id, 2);
    }
}
