//! Windows side of desk mode: low-level mouse and keyboard hooks, `SendInput` emulation, the
//! encrypted desk session and window handoff.
//!
//! Flow (see [`crate::desk`] for the message format and geometry):
//!
//! - The **sharing PC** (`listen`) owns the physical mouse and keyboard. Its low-level hooks
//!   watch for the pointer crossing the configured screen edge. When it does, the cursor is
//!   parked in the middle of the display, further pointer-motion deltas, buttons and key presses are
//!   sent over the encrypted desk link, and the other PC injects them with `SendInput`. Control
//!   returns when the other PC's pointer touches its barrier edge again (or when the user
//!   presses `Ctrl+Alt+Q` on the sharing PC).
//! - When the drag that crosses the edge started on a window title bar, the window is handed
//!   over: the local drag is ended, the window is made invisible (`WS_EX_LAYERED`, alpha 0) and
//!   still captured by a temporary streaming host on a free port, and the other PC opens a
//!   normal RustUnion viewer window near its edge. Remote input lands in the invisible window
//!   because it stays topmost and focused. Dragging that viewer window to the edge (or closing
//!   it) brings the original window back on the sharing PC.
//!
//! The hook flow and edge handling are adapted from DeskUnion (GPL-3.0-or-later), a hard fork
//! of lan-mouse. No code is taken from RustDesk.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForSystem,
    MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VK_CONTROL, VK_LBUTTON, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, HTCAPTION,
    HTSYSMENU, HWND_NOTOPMOST, HWND_TOPMOST, IsWindow, IsWindowVisible, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED,
    LLMHF_LOWER_IL_INJECTED, LWA_ALPHA, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SM_CXPADDEDBORDER, SM_CXVIRTUALSCREEN, SM_CYCAPTION, SM_CYSIZEFRAME,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SendMessageTimeoutW,
    SetCursorPos, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WS_EX_LAYERED,
    WS_EX_TRANSPARENT, WindowFromPoint,
};

use crate::approval::{ApprovalCenter, ApprovalKind, ApprovalOutcome, drain_after_denial};
use crate::audio::{AudioPlayer, SystemAudioCapture};
use crate::clipboard_sync::{
    ClipboardIo as SharedClipboardIo, ClipboardRead as SharedClipboardRead,
};
use crate::config;
use crate::desk::{
    ClipboardTracker, DESK_DEFAULT_PORT, DESK_PROTOCOL_VERSION, DeskButton, DeskEvent, DeskInput,
    DeskMessage, DisplayRect, Edge, MAX_AUDIO_CHUNK, MAX_NAME_LEN, MAX_TITLE_LEN,
    arm_return_barrier, at_barrier_edge, barrier_clearance, clamp_to_display, crossed_edge,
    entry_edge_for, in_handover_grace, logical_motion_step, parking_point, return_point,
    returned_window_position, scale_to_logical, vertical_fraction, viewer_placement, warp_point,
};
use crate::displays;
use crate::host::{self, HostOptions, SourceChoice};
use crate::pairing::{display_code, normalize_code, psk_from_code, psk_from_normalized};
use crate::protocol::Liveness;
use crate::ratelimit::RateLimiter;
use crate::secure::{Encryption, SecureConnection, SecureError};

/// Callback that receives desk session events.
pub type DeskCallback = Box<dyn Fn(DeskEvent) + Send>;

/// Video options for a handed-off window stream. The desk host reads the shared copy when a
/// window is handed off, so a Settings change in the app applies to the next handoff without
/// stopping **Share input**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeskVideo {
    /// Target frame rate of a handed-off window stream.
    pub fps: u32,
    /// Target H.264 bitrate of a handed-off window stream, in bits per second.
    pub bitrate_bps: u32,
    /// Largest captured width of a handed-off window stream.
    pub max_width: u32,
    /// Largest captured height of a handed-off window stream.
    pub max_height: u32,
    /// Force the software H.264 encoder for a handed-off window stream.
    pub software: bool,
}

impl Default for DeskVideo {
    fn default() -> Self {
        Self {
            fps: 30,
            bitrate_bps: 8_000_000,
            max_width: 1920,
            max_height: 1080,
            software: false,
        }
    }
}

/// Options for the sharing side of desk mode (`rustunion desk share`).
#[derive(Clone, Debug)]
pub struct DeskHostOptions {
    /// Address to listen on. Use `0.0.0.0` to accept another PC.
    pub bind: IpAddr,
    /// TCP port for the desk link (default 4260).
    pub port: u16,
    /// Screen edge of this PC where the other PC sits.
    pub edge: Edge,
    /// Pairing code; `None` uses the saved host code from the data directory.
    pub code: Option<String>,
    /// Computer name shown on the other PC; `None` uses the Windows computer name.
    pub name: Option<String>,
    /// When set, every connecting PC must be approved in the app window (the confirmation
    /// code must match) before the session starts. `None` accepts the connection after the
    /// handshake; the CLI and automated tests use that.
    pub approval: Option<Arc<ApprovalCenter>>,
    /// Live video options for handed-off window streams (defaults 30 fps, 8 Mbit/s,
    /// 1920×1080, hardware encoder). The app shares this between its Settings and the desk
    /// host; the CLI keeps the defaults.
    pub video: Arc<Mutex<DeskVideo>>,
    /// Encrypt the desk link (default on). Off sends mouse, keyboard, clipboard, audio and
    /// handed-off windows unencrypted.
    pub encryption: bool,
    /// Send this PC's system audio to the other PC while it has control.
    pub audio: bool,
}

impl Default for DeskHostOptions {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: DESK_DEFAULT_PORT,
            edge: Edge::Right,
            code: None,
            name: None,
            approval: None,
            video: Arc::new(Mutex::new(DeskVideo::default())),
            encryption: true,
            audio: true,
        }
    }
}

/// Options for the connecting side of desk mode (`rustunion desk connect`).
#[derive(Clone, Debug)]
pub struct DeskClientOptions {
    /// Address of the sharing PC as `HOST` or `HOST:PORT` (default port 4260).
    pub address: String,
    /// Pairing code of the sharing PC; `None` uses the saved viewer code for that host, or
    /// pairs on first contact with an app host.
    pub code: Option<String>,
    /// Retry when the sharing PC is unreachable or disconnects.
    pub reconnect: bool,
    /// Computer name shown on the sharing PC; `None` uses the Windows computer name.
    pub name: Option<String>,
    /// Encrypt the desk link (default on). Off sends mouse, keyboard, clipboard, audio and
    /// handed-off windows unencrypted.
    pub encryption: bool,
    /// Play the sharing PC's system audio while this PC has control.
    pub audio: bool,
}

/// Why one client connection attempt ended.
enum ClientOnce {
    /// The stop flag was set.
    Stopped,
    /// The session ran and then ended (disconnect); reconnect may try again.
    Ended,
    /// The user on the sharing PC denied the connection; do not retry.
    Denied,
    /// The encryption settings of the two PCs differ; do not retry.
    EncryptionMismatch(String),
}

/// Control owner of the sharing PC's session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Local,
    Client,
}

// ---------------------------------------------------------------------------------------------
// Hook thread
// ---------------------------------------------------------------------------------------------

/// Which side of the desk link a hook thread serves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HookRole {
    Server,
    Client,
}

/// Events sent from the low-level hook thread to the session loop.
enum HookEvent {
    /// Server: the pointer crossed the barrier; `edge` is where it enters on the client.
    Entered {
        edge: Edge,
        window: Option<WindowCandidate>,
    },
    /// Server: the release chord (`Ctrl+Alt+Q`) was pressed while remote control was active.
    Release,
    /// Client: the pointer touched the barrier edge while remote control was active.
    Return { foreground: isize, left_down: bool },
    /// Server: input to forward to the client.
    Input(DeskInput),
}

/// A window that was being dragged when the pointer crossed the barrier. The expensive
/// eligibility and title-bar checks run on the session thread, never in the mouse hook.
#[derive(Clone, Copy)]
struct WindowCandidate {
    hwnd: isize,
    point: (i32, i32),
}

impl WindowCandidate {
    fn handoffable(&self) -> bool {
        let hwnd = hwnd_from(self.hwnd);
        valid_drag_window(hwnd) && caption_hit(hwnd, self.point)
    }
}

fn hook_err() -> windows::core::Error {
    windows::core::Error::from_win32()
}

thread_local! {
    static ROLE: std::cell::Cell<HookRole> = const { std::cell::Cell::new(HookRole::Client) };
    static BARRIER_EDGE: std::cell::Cell<Edge> = const { std::cell::Cell::new(Edge::Right) };
    static ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EMULATION_ACTIVE: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
    static TX: std::cell::RefCell<Option<SyncSender<HookEvent>>> = const { std::cell::RefCell::new(None) };
    static ORIGIN: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
    static ENTRY: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
    static PREV: std::cell::Cell<Option<(i32, i32)>> = const { std::cell::Cell::new(None) };
    static DISPLAYS: std::cell::RefCell<Option<(Vec<DisplayRect>, Instant)>> = const { std::cell::RefCell::new(None) };
    /// Window whose title bar was under the physical left-button press that is still held.
    static LEFT_DOWN_WINDOW: std::cell::Cell<Option<isize>> = const { std::cell::Cell::new(None) };
    /// DPI of the display the server parks the cursor on while remote control is active.
    static ACTIVE_DPI: std::cell::Cell<u32> = const { std::cell::Cell::new(96) };
    /// Fractional logical-pixel remainders for the server's motion conversion.
    static MOTION_REMAINDER: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
    /// When control last returned to this PC (server), for the handover grace.
    static RELEASED_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// Client: whether the pointer has moved inward enough after entering for the barrier edge
    /// to send control back to the sharing PC.
    static RETURN_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Set when a hook event could not be queued because the session loop fell behind. The session
/// then ends remote control instead of continuing with a missing release or entry event.
static HOOK_EVENTS_LOST: AtomicBool = AtomicBool::new(false);

fn current_displays() -> Vec<DisplayRect> {
    displays::list_displays()
        .into_iter()
        .map(|display| DisplayRect::new(display.x, display.y, display.width, display.height))
        .collect()
}

/// Cached display rectangles for use inside hook callbacks (refreshed every two seconds).
fn with_displays<T>(f: impl FnOnce(&[DisplayRect]) -> T) -> T {
    DISPLAYS.with(|cell| {
        let mut slot = cell.borrow_mut();
        let stale = match &*slot {
            Some((_, at)) => at.elapsed() > Duration::from_secs(2),
            None => true,
        };
        if stale {
            *slot = Some((current_displays(), Instant::now()));
        }
        match &*slot {
            Some((rects, _)) => f(rects),
            None => f(&[]),
        }
    })
}

fn send_hook_event(event: HookEvent) {
    TX.with(|cell| {
        if let Ok(slot) = cell.try_borrow()
            && let Some(tx) = slot.as_ref()
            && tx.try_send(event).is_err()
        {
            HOOK_EVENTS_LOST.store(true, Ordering::Release);
        }
    });
}

fn key_down(vk: u16) -> bool {
    // SAFETY: GetAsyncKeyState takes a virtual-key code and has no pointer preconditions.
    (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
}

fn cursor_position() -> (i32, i32) {
    let mut point = POINT::default();
    // SAFETY: `point` is a valid POINT that receives the cursor position.
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    (point.x, point.y)
}

/// DPI of the monitor nearest to `point`, falling back to the system DPI.
fn dpi_at_point(point: (i32, i32)) -> u32 {
    // SAFETY: MonitorFromPoint only reads the point; GetDpiForMonitor writes two u32 values.
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: point.0,
                y: point.1,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let (mut dx, mut dy) = (0u32, 0u32);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            return dx;
        }
        let dpi = GetDpiForSystem();
        if dpi > 0 { dpi } else { 96 }
    }
}

/// The physical-pixel bounds of the virtual desktop: `(left, top, width, height)`.
fn virtual_desktop() -> (i32, i32, i32, i32) {
    // SAFETY: GetSystemMetrics only reads system constants.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// A normal, visible, titled window that is not the desktop shell or our own process.
fn valid_drag_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: `hwnd` is a handle returned by the system; the call fails harmlessly if it is stale.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return false;
    }
    let class = class_name(hwnd);
    if matches!(
        class.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
    ) {
        return false;
    }
    if process_id(hwnd) == std::process::id() {
        return false;
    }
    !window_title(hwnd).trim().is_empty()
}

/// The top-level window under `point`, found without cross-process calls. Called in the mouse
/// hook on a physical left-button press; the window is still under the pointer then, because
/// a press on an inactive window's title bar happens before Windows activates it. All string
/// and `WM_NCHITTEST` work is deferred to the session thread.
fn window_under(point: (i32, i32)) -> Option<isize> {
    // SAFETY: WindowFromPoint only reads the window under the given screen point.
    let under = unsafe {
        WindowFromPoint(POINT {
            x: point.0,
            y: point.1,
        })
    };
    if under.0.is_null() {
        return None;
    }
    // SAFETY: GetAncestor reads the root of a window handle and returns null if it is invalid.
    let hwnd = unsafe { GetAncestor(under, GA_ROOT) };
    if hwnd.0.is_null() {
        return None;
    }
    Some(hwnd.0 as isize)
}

/// The window being dragged with a physical left-button press, if any. Only cheap handle
/// checks run in the hook; `WindowCandidate::handoffable` validates it on the session thread.
fn dragged_window(point: (i32, i32)) -> Option<WindowCandidate> {
    let expected = LEFT_DOWN_WINDOW.with(std::cell::Cell::get)?;
    // SAFETY: GetForegroundWindow has no preconditions and may return null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() || hwnd.0 as isize != expected {
        return None;
    }
    Some(WindowCandidate {
        hwnd: expected,
        point,
    })
}

/// Move the cursor back from the barrier edge and leave remote control on the hook thread.
fn release_active() {
    if !ACTIVE.with(|cell| cell.replace(false)) {
        return;
    }
    LEFT_DOWN_WINDOW.with(|cell| cell.set(None));
    MOTION_REMAINDER.with(|cell| cell.set((0, 0)));
    let edge = BARRIER_EDGE.with(std::cell::Cell::get);
    let entry = ENTRY.with(std::cell::Cell::get);
    let point = with_displays(|displays| return_point(displays, entry, edge));
    PREV.with(|cell| cell.set(Some(point)));
    RELEASED_AT.with(|cell| cell.set(Some(Instant::now())));
    // SAFETY: SetCursorPos takes screen coordinates and has no pointer preconditions.
    unsafe {
        let _ = SetCursorPos(point.0, point.1);
    }
}

fn server_mouse(message: u32, info: &MSLLHOOKSTRUCT, injected: bool, pos: (i32, i32)) -> bool {
    let active = ACTIVE.with(std::cell::Cell::get);
    if message == WM_MOUSEMOVE {
        if injected {
            // Injected events (our own left-up that ends a local drag, or input for a handed-off
            // window) must pass through untouched.
            return false;
        }
        if active {
            // Injected input for a handed-off window can move this PC's cursor away from the
            // parking point. Measure the physical motion against the real cursor position and
            // put the cursor back on the parking point so the next event is relative to it.
            let current = cursor_position();
            let parking = ORIGIN.with(std::cell::Cell::get);
            let dx_phys = pos.0 - current.0;
            let dy_phys = pos.1 - current.1;
            // The hook reports physical pixels. Send logical (96-DPI) pixels so the receiving
            // PC's own display scaling and mouse acceleration do not multiply the speed.
            let dpi = ACTIVE_DPI.with(std::cell::Cell::get);
            let (dx, dy) = MOTION_REMAINDER.with(|cell| {
                let mut remainder = cell.get();
                let dx = scale_to_logical(dx_phys, dpi, &mut remainder.0);
                let dy = scale_to_logical(dy_phys, dpi, &mut remainder.1);
                cell.set(remainder);
                (dx, dy)
            });
            let dx = dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            let dy = dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
            if current != parking {
                // SAFETY: the parking point lies on a display.
                unsafe {
                    let _ = SetCursorPos(parking.0, parking.1);
                }
            }
            if dx != 0 || dy != 0 {
                send_hook_event(HookEvent::Input(DeskInput::Move {
                    dx: dx as i16,
                    dy: dy as i16,
                }));
            }
            return true;
        }
        let prev = PREV.with(std::cell::Cell::get).unwrap_or(pos);
        let edge = BARRIER_EDGE.with(std::cell::Cell::get);
        let crossed = with_displays(|displays| {
            crossed_edge(prev, pos, displays).filter(|&crossed| crossed == edge)
        });
        if crossed.is_some() {
            // Control just came back to this PC: do not bounce straight over to the other PC
            // again while pointer motion still goes toward the edge. Keep the previous point
            // on a display so the next event can cross once the grace period is over.
            let since_release = RELEASED_AT
                .with(std::cell::Cell::get)
                .map(|at| at.elapsed());
            if in_handover_grace(since_release) {
                let clamped = with_displays(|displays| clamp_to_display(displays, pos));
                PREV.with(|cell| cell.set(Some(clamped)));
                return false;
            }
            let (entry, parking) = with_displays(|displays| {
                let entry = clamp_to_display(displays, pos);
                (entry, parking_point(displays, prev).unwrap_or(entry))
            });
            let candidate = if key_down(VK_LBUTTON.0) {
                dragged_window(pos)
            } else {
                None
            };
            ACTIVE.with(|cell| cell.set(true));
            ORIGIN.with(|cell| cell.set(parking));
            ENTRY.with(|cell| cell.set(entry));
            PREV.with(|cell| cell.set(Some(pos)));
            LEFT_DOWN_WINDOW.with(|cell| cell.set(None));
            ACTIVE_DPI.with(|cell| cell.set(dpi_at_point(parking)));
            MOTION_REMAINDER.with(|cell| cell.set((0, 0)));
            // SAFETY: parking is a screen coordinate inside a display.
            unsafe {
                let _ = SetCursorPos(parking.0, parking.1);
            }
            send_hook_event(HookEvent::Entered {
                edge: entry_edge_for(edge),
                window: candidate,
            });
            return true;
        }
        PREV.with(|cell| cell.set(Some(pos)));
        return false;
    }
    if injected {
        return false;
    }
    if !active {
        if message == WM_LBUTTONDOWN {
            LEFT_DOWN_WINDOW.with(|cell| cell.set(window_under(pos)));
        } else if message == WM_LBUTTONUP {
            LEFT_DOWN_WINDOW.with(|cell| cell.set(None));
        }
        return false;
    }
    if message == WM_LBUTTONUP {
        LEFT_DOWN_WINDOW.with(|cell| cell.set(None));
    }
    let pressed = matches!(
        message,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    );
    let button = match message {
        WM_LBUTTONDOWN | WM_LBUTTONUP => Some(DeskButton::Left),
        WM_RBUTTONDOWN | WM_RBUTTONUP => Some(DeskButton::Right),
        WM_MBUTTONDOWN | WM_MBUTTONUP => Some(DeskButton::Middle),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let which = ((info.mouseData >> 16) & 0xFFFF) as u16;
            Some(if which == 2 {
                DeskButton::Forward
            } else {
                DeskButton::Back
            })
        }
        _ => None,
    };
    if let Some(button) = button {
        send_hook_event(HookEvent::Input(DeskInput::Button { button, pressed }));
        return true;
    }
    match message {
        WM_MOUSEWHEEL => {
            let delta = ((info.mouseData >> 16) & 0xFFFF) as u16 as i16;
            send_hook_event(HookEvent::Input(DeskInput::Wheel {
                horizontal: 0,
                vertical: delta,
            }));
            true
        }
        WM_MOUSEHWHEEL => {
            let delta = ((info.mouseData >> 16) & 0xFFFF) as u16 as i16;
            send_hook_event(HookEvent::Input(DeskInput::Wheel {
                horizontal: delta,
                vertical: 0,
            }));
            true
        }
        _ => true,
    }
}

fn client_mouse(message: u32, pos: (i32, i32)) -> bool {
    if message != WM_MOUSEMOVE {
        return false;
    }
    let simulating = EMULATION_ACTIVE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    });
    if !simulating {
        // Local pointer motion before the other PC sends control: skip the display geometry
        // work and keep the barrier disarmed. `Enter` resyncs the previous point anyway.
        PREV.with(|cell| cell.set(Some(pos)));
        RETURN_ARMED.with(|cell| cell.set(false));
        return false;
    }
    let prev = PREV.with(std::cell::Cell::get).unwrap_or(pos);
    let barrier = BARRIER_EDGE.with(std::cell::Cell::get);
    // Absolute pointer placement keeps the cursor inside the desktop, so also check the
    // outermost inside pixel of the barrier edge.
    let (reached, clearance) = with_displays(|displays| {
        let reached = crossed_edge(prev, pos, displays) == Some(barrier)
            || at_barrier_edge(displays, pos, barrier);
        (reached, barrier_clearance(displays, pos, barrier))
    });
    let armed = RETURN_ARMED.with(|cell| {
        let armed = arm_return_barrier(cell.get(), clearance);
        cell.set(armed);
        armed
    });
    if reached && armed {
        let was_active = EMULATION_ACTIVE.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|flag| flag.swap(false, Ordering::AcqRel))
        });
        if was_active {
            let left_down = key_down(VK_LBUTTON.0);
            // SAFETY: GetForegroundWindow has no preconditions and may return null.
            let foreground = unsafe { GetForegroundWindow() };
            PREV.with(|cell| cell.set(None));
            send_hook_event(HookEvent::Return {
                foreground: foreground.0 as isize,
                left_down,
            });
            return true;
        }
    }
    PREV.with(|cell| cell.set(Some(pos)));
    false
}

fn server_keyboard(info: &KBDLLHOOKSTRUCT, message: u32) -> bool {
    let pressed = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let released = matches!(message, WM_KEYUP | WM_SYSKEYUP);
    if !pressed && !released {
        return false;
    }
    let low = (info.scanCode & 0xFF) as u16;
    let scancode = if info.flags.contains(LLKHF_EXTENDED) {
        low | 0xE000
    } else {
        low
    };
    // Q's scan code is 0x10 on every layout; Ctrl+Alt+Q ends remote control.
    if pressed && low == 0x10 && key_down(VK_CONTROL.0) && key_down(VK_MENU.0) {
        release_active();
        send_hook_event(HookEvent::Release);
        return true;
    }
    send_hook_event(HookEvent::Input(DeskInput::Key { scancode, pressed }));
    true
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 {
        // SAFETY: forwarding the hook call unchanged, as required by the hook contract.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    // SAFETY: Windows passes a valid MSLLHOOKSTRUCT pointer as lparam to low-level mouse hooks.
    let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    let injected = info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0;
    let pos = (info.pt.x, info.pt.y);
    let message = wparam.0 as u32;
    let swallow = match ROLE.with(std::cell::Cell::get) {
        HookRole::Server => server_mouse(message, info, injected, pos),
        HookRole::Client => client_mouse(message, pos),
    };
    if swallow {
        LRESULT(1)
    } else {
        // SAFETY: chaining to the next hook with the original arguments.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code < 0 || ROLE.with(std::cell::Cell::get) != HookRole::Server {
        // SAFETY: forwarding the hook call unchanged.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    if !ACTIVE.with(std::cell::Cell::get) {
        // SAFETY: forwarding the hook call unchanged.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    // SAFETY: Windows passes a valid KBDLLHOOKSTRUCT pointer as lparam to low-level keyboard
    // hooks.
    let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    if info.flags.contains(LLKHF_INJECTED) || info.flags.contains(LLKHF_LOWER_IL_INJECTED) {
        // SAFETY: forwarding the hook call unchanged.
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }
    let message = wparam.0 as u32;
    if server_keyboard(info, message) {
        LRESULT(1)
    } else {
        // SAFETY: chaining to the next hook with the original arguments.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

struct HookConfig {
    role: HookRole,
    edge: Edge,
    emulation_active: Option<Arc<AtomicBool>>,
}

const HOOK_MSG_RELEASE: usize = 1;
const HOOK_MSG_EXIT: usize = 2;
const HOOK_MSG_RESYNC: usize = 3;

fn pack_point(point: (i32, i32)) -> isize {
    (((point.0 as u32) as u64) | (((point.1 as u32) as u64) << 32)) as isize
}

fn unpack_point(value: isize) -> (i32, i32) {
    let packed = value as u64;
    (
        (packed & 0xFFFF_FFFF) as u32 as i32,
        (packed >> 32) as u32 as i32,
    )
}

/// Low-level hook thread plus the event channel it feeds.
struct HookThread {
    thread: Option<JoinHandle<()>>,
    thread_id: u32,
    events: Receiver<HookEvent>,
}

impl HookThread {
    fn start(config: HookConfig) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<HookEvent>(4096);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        HOOK_EVENTS_LOST.store(false, Ordering::Release);
        let thread = thread::Builder::new()
            .name("rustunion-desk-hooks".into())
            .spawn(move || hook_thread_main(config, tx, ready_tx))
            .map_err(|e| format!("could not start the input hook thread: {e}"))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread: Some(thread),
                thread_id,
                events: rx,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("the input hook thread stopped before it was ready".into()),
        }
    }

    fn post(&self, command: usize, lparam: isize) {
        // SAFETY: posts a thread message to the hook thread's message queue.
        let _ =
            unsafe { PostThreadMessageW(self.thread_id, WM_APP, WPARAM(command), LPARAM(lparam)) };
    }

    /// Ask the hook thread to end remote control and restore the cursor.
    fn release(&self) {
        self.post(HOOK_MSG_RELEASE, 0);
    }

    /// Ask the hook thread to forget the previous cursor position at `point`.
    fn resync(&self, point: (i32, i32)) {
        self.post(HOOK_MSG_RESYNC, pack_point(point));
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.post(HOOK_MSG_EXIT, 0);
            let _ = thread.join();
        }
    }
}

impl Drop for HookThread {
    fn drop(&mut self) {
        self.stop();
    }
}

fn hook_thread_main(
    config: HookConfig,
    tx: SyncSender<HookEvent>,
    ready: SyncSender<Result<u32, String>>,
) {
    // SAFETY: makes this thread per-monitor DPI aware so mouse coordinates and SendInput use
    // physical pixels on every monitor.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    ROLE.with(|cell| cell.set(config.role));
    BARRIER_EDGE.with(|cell| cell.set(config.edge));
    EMULATION_ACTIVE.with(|cell| *cell.borrow_mut() = config.emulation_active);
    TX.with(|cell| *cell.borrow_mut() = Some(tx));
    // Create this thread's message queue before installing hooks.
    let mut msg = MSG::default();
    // SAFETY: `msg` is a valid MSG; PM_NOREMOVE only creates the queue.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    // SAFETY: the hook procedures have the required signature and stay valid while installed.
    let mouse_hook = match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) }
    {
        Ok(hook) => hook,
        Err(_) => {
            TX.with(|cell| *cell.borrow_mut() = None);
            let _ = ready.send(Err(format!(
                "could not install the mouse hook: {}",
                hook_err()
            )));
            return;
        }
    };
    // SAFETY: same as the mouse hook.
    let keyboard_hook =
        match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) } {
            Ok(hook) => hook,
            Err(_) => {
                // SAFETY: `mouse_hook` was installed by this thread and is no longer needed.
                unsafe {
                    let _ = UnhookWindowsHookEx(mouse_hook);
                }
                TX.with(|cell| *cell.borrow_mut() = None);
                let _ = ready.send(Err(format!(
                    "could not install the keyboard hook: {}",
                    hook_err()
                )));
                return;
            }
        };
    if ready.send(Ok(thread_id)).is_err() {
        // SAFETY: both hooks were installed by this thread.
        unsafe {
            let _ = UnhookWindowsHookEx(keyboard_hook);
            let _ = UnhookWindowsHookEx(mouse_hook);
        }
        TX.with(|cell| *cell.borrow_mut() = None);
        return;
    }
    loop {
        // SAFETY: `msg` is a valid MSG and this thread has a message queue.
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if result.0 <= 0 {
            break;
        }
        if msg.hwnd.0.is_null() && msg.message == WM_APP {
            match msg.wParam.0 {
                HOOK_MSG_RELEASE => release_active(),
                HOOK_MSG_EXIT => break,
                HOOK_MSG_RESYNC => {
                    PREV.with(|cell| cell.set(Some(unpack_point(msg.lParam.0))));
                    RETURN_ARMED.with(|cell| cell.set(false));
                }
                _ => {}
            }
            continue;
        }
        // SAFETY: dispatching a message retrieved by GetMessageW for this thread.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // SAFETY: both hooks were installed by this thread and are removed before it exits.
    unsafe {
        let _ = UnhookWindowsHookEx(keyboard_hook);
        let _ = UnhookWindowsHookEx(mouse_hook);
    }
    // Put the cursor back at the return point when the session ends while the other PC still
    // has the pointer; otherwise it would stay parked in the middle of the display.
    release_active();
    TX.with(|cell| *cell.borrow_mut() = None);
}

// ---------------------------------------------------------------------------------------------
// SendInput emulation (client side)
// ---------------------------------------------------------------------------------------------

struct Emulator {
    keys: BTreeSet<u16>,
    buttons: BTreeSet<DeskButton>,
    /// Physical cursor position in virtual-desktop pixels, tracked at 1/96-pixel units.
    cursor_q: Option<(i64, i64)>,
}

impl Emulator {
    fn new() -> Self {
        Self {
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            cursor_q: None,
        }
    }

    /// Resets the tracked pointer to the physical `point` where remote control starts.
    fn set_cursor(&mut self, point: (i32, i32)) {
        self.cursor_q = Some((i64::from(point.0) * 96, i64::from(point.1) * 96));
    }

    /// Moves the pointer by `dx, dy` logical (96-DPI) pixels using absolute placement. Absolute
    /// placement does not pass through the receiving PC's pointer-speed and acceleration
    /// settings, so the motion stays at the speed the physical mouse had on the sharing PC.
    fn move_pointer(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        if dx == 0 && dy == 0 {
            return Ok(());
        }
        let bounds = virtual_desktop();
        if bounds.2 <= 0 || bounds.3 <= 0 {
            return Ok(());
        }
        let current = cursor_position();
        let dpi = dpi_at_point(current);
        let mut cursor_q = self
            .cursor_q
            .unwrap_or((i64::from(current.0) * 96, i64::from(current.1) * 96));
        let (x, y) = logical_motion_step(&mut cursor_q, dx, dy, dpi, bounds);
        self.cursor_q = Some(cursor_q);
        let (nx, ny) =
            crate::input::normalized_to_desktop(x, y, bounds.0, bounds.1, bounds.2, bounds.3);
        mouse_input(
            nx,
            ny,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            0,
        )
    }

    fn apply(&mut self, input: DeskInput) -> Result<(), String> {
        match input {
            DeskInput::Move { dx, dy } => self.move_pointer(i32::from(dx), i32::from(dy)),
            DeskInput::Button { button, pressed } => {
                if pressed {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                }
                let (flags, data) = button_flags(button, pressed);
                mouse_input(0, 0, flags, data)
            }
            DeskInput::Wheel {
                horizontal,
                vertical,
            } => {
                if vertical != 0 {
                    mouse_input(0, 0, MOUSEEVENTF_WHEEL, i32::from(vertical) as u32)?;
                }
                if horizontal != 0 {
                    mouse_input(0, 0, MOUSEEVENTF_HWHEEL, i32::from(horizontal) as u32)?;
                }
                Ok(())
            }
            DeskInput::Key { scancode, pressed } => {
                if pressed {
                    self.keys.insert(scancode);
                } else {
                    self.keys.remove(&scancode);
                }
                let mut flags = KEYEVENTF_SCANCODE;
                if scancode & 0xFF00 == 0xE000 {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !pressed {
                    flags |= KEYEVENTF_KEYUP;
                }
                key_input(scancode & 0x00FF, flags)
            }
        }
    }

    /// Release every key and button still held on the remote PC.
    fn release_all(&mut self) {
        let keys: Vec<u16> = self.keys.iter().copied().collect();
        self.keys.clear();
        for scancode in keys {
            let mut flags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
            if scancode & 0xFF00 == 0xE000 {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            let _ = key_input(scancode & 0x00FF, flags);
        }
        let buttons: Vec<DeskButton> = self.buttons.iter().copied().collect();
        self.buttons.clear();
        for button in buttons {
            let (flags, data) = button_flags(button, false);
            let _ = mouse_input(0, 0, flags, data);
        }
        self.cursor_q = None;
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        self.release_all();
    }
}

fn button_flags(button: DeskButton, pressed: bool) -> (MOUSE_EVENT_FLAGS, u32) {
    match (button, pressed) {
        (DeskButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (DeskButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (DeskButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (DeskButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (DeskButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (DeskButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (DeskButton::Back, true) => (MOUSEEVENTF_XDOWN, 1),
        (DeskButton::Back, false) => (MOUSEEVENTF_XUP, 1),
        (DeskButton::Forward, true) => (MOUSEEVENTF_XDOWN, 2),
        (DeskButton::Forward, false) => (MOUSEEVENTF_XUP, 2),
    }
}

fn send_input(input: &INPUT) -> Result<(), String> {
    let size = i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(40);
    // SAFETY: `input` is a fully initialised INPUT structure valid for the duration of the call.
    let sent = unsafe { SendInput(std::slice::from_ref(input), size) };
    if sent == 1 {
        Ok(())
    } else {
        Err("Windows blocked input injection (the desktop may be locked or a higher-privilege window has focus)".into())
    }
}

/// True when the input desktop is not the normal `Default` desktop: the secure desktop
/// (`Winlogon`: UAC prompts, the lock screen) is up or the process may not open it. A normal
/// process gets `ERROR_ACCESS_DENIED` from `OpenInputDesktop` while the secure desktop is up.
fn secure_desktop_active() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
        OpenInputDesktop, UOI_NAME,
    };
    // SAFETY: opens the current input desktop for reading only; a returned handle is closed
    // below on every path.
    let desktop = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) };
    let desktop = match desktop {
        Ok(desktop) => desktop,
        // ERROR_ACCESS_DENIED: the secure desktop takes input and cannot be opened here.
        Err(e) => return (e.code().0 as u32 & 0xFFFF) == ERROR_ACCESS_DENIED.0,
    };
    let mut name = [0u16; 64];
    let mut needed = 0u32;
    // SAFETY: `name` is a valid UTF-16 buffer of 64 units and the handle was opened above.
    let named = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            (name.len() * std::mem::size_of::<u16>()) as u32,
            Some(&mut needed),
        )
    }
    .is_ok();
    // SAFETY: the handle was opened by `OpenInputDesktop` above and is closed once.
    let _ = unsafe { CloseDesktop(desktop) };
    if !named {
        return false;
    }
    let len = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("Default")
}

fn mouse_input(dx: i32, dy: i32, flags: MOUSE_EVENT_FLAGS, mouse_data: u32) -> Result<(), String> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    send_input(&input)
}

fn key_input(scancode: u16, flags: KEYBD_EVENT_FLAGS) -> Result<(), String> {
    // One shared builder for remote desktop and desk mode: it uses the foreground window's
    // keyboard layout for the virtual key (without KEYEVENTF_SCANCODE, where Windows ignores
    // wVk), so a Danish layout on the PC that receives input applies to the remote key.
    let full = if flags.contains(KEYEVENTF_EXTENDEDKEY) {
        scancode | 0xE000
    } else {
        scancode
    };
    let pressed = !flags.contains(KEYEVENTF_KEYUP);
    let input = crate::input::keyboard_input(full, pressed);
    send_input(&input)
}

// ---------------------------------------------------------------------------------------------
// Window helpers and window handoff
// ---------------------------------------------------------------------------------------------

fn hwnd_from(isize_value: isize) -> HWND {
    HWND(isize_value as *mut core::ffi::c_void)
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: GetWindowTextLengthW accepts any window handle and fails with 0 when stale.
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; usize::try_from(length).unwrap_or(0).min(1024) + 1];
    // SAFETY: `buffer` is valid for writes of its own length.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let count = usize::try_from(copied).unwrap_or(0).min(buffer.len());
    String::from_utf16_lossy(&buffer[..count])
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: `buffer` is valid for writes of its own length.
    let copied = unsafe { GetClassNameW(hwnd, &mut buffer) };
    let count = usize::try_from(copied).unwrap_or(0).min(buffer.len());
    String::from_utf16_lossy(&buffer[..count])
}

fn process_id(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer; the call only reads the window handle.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn caption_hit(hwnd: HWND, point: (i32, i32)) -> bool {
    let lparam =
        LPARAM(((((point.1 as u32) & 0xFFFF) << 16) | ((point.0 as u32) & 0xFFFF)) as isize);
    let mut result = 0usize;
    // SAFETY: sends WM_NCHITTEST to a valid top-level window with packed screen coordinates; the
    // timeout keeps a hung window from blocking the session thread (never the mouse hook).
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NCHITTEST,
            WPARAM(0),
            lparam,
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut result),
        )
    };
    if ok.0 != 0 {
        let hit = result as u32;
        if hit == HTCAPTION || hit == HTSYSMENU {
            return true;
        }
        if hit != 0 {
            return false;
        }
    }
    // Fallback: the top strip of the window rectangle.
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out pointer.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    // SAFETY: GetSystemMetrics only reads system constants.
    let caption = unsafe {
        GetSystemMetrics(SM_CYCAPTION)
            + GetSystemMetrics(SM_CYSIZEFRAME)
            + GetSystemMetrics(SM_CXPADDEDBORDER)
    };
    point.0 >= rect.left
        && point.0 < rect.right
        && point.1 >= rect.top
        && point.1 < rect.top + caption
}

fn safe_text(raw: &str, max: usize, fallback: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > max {
            break;
        }
        out.push(ch);
    }
    if out.trim().is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

fn computer_name() -> String {
    crate::discovery::computer_name()
}

/// Make the invisible handed-off window receive remote input (`remote == true`) or let local
/// clicks pass through it (`remote == false`).
fn set_handoff_remote(handoff: &mut Handoff, remote: bool) {
    let hwnd = hwnd_from(handoff.hwnd);
    // SAFETY: checks that the tracked window handle is still a window.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return;
    }
    // SAFETY: reading the extended window style of a valid window.
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let transparent = WS_EX_TRANSPARENT.0 as isize;
    let new_style = if remote {
        ex_style & !transparent
    } else {
        ex_style | transparent
    };
    if new_style != ex_style {
        // SAFETY: updating the extended style of a valid window.
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);
        }
    }
    // SAFETY: keeping the window invisible, topmost and on-screen so capture and input mapping
    // keep working.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
    }
    if remote {
        let _ = crate::winutil::force_foreground(hwnd);
    }
}

/// A window handed off to the other PC: tracked while its temporary stream host runs.
struct Handoff {
    hwnd: isize,
    title: String,
    width: u32,
    height: u32,
    original_ex: isize,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
    port: u16,
}

impl Handoff {
    fn host_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
    }

    /// Stop the temporary stream host and put the window back on screen at `place`
    /// (`server_edge`, vertical fraction), or in the middle of the edge when `None`.
    fn stop_and_restore(&mut self, place: Option<(Edge, u16)>) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let hwnd = hwnd_from(self.hwnd);
        let Some((edge, fraction)) = place else {
            return;
        };
        // SAFETY: the handle was a valid window when the handoff started; every call fails
        // harmlessly if the user closed it meanwhile.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, self.original_ex);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let displays_now = current_displays();
            let width = i32::try_from(self.width).unwrap_or(1024);
            let height = i32::try_from(self.height).unwrap_or(768);
            if let Some((x, y)) =
                returned_window_position(&displays_now, edge, width, height, fraction)
            {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                );
            } else {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
        .map_err(|e| format!("could not reserve a port for the window stream: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("could not read the reserved port: {e}"))
}

/// Stream options for the temporary one-shot host that carries a handed-off window.
///
/// The cursor is never drawn into the stream: the viewer already shows the other PC's own
/// pointer, and the cursor that the stream host injects into the hidden window (to deliver
/// the viewer's input) would appear as a second, lagging pointer that jumps around. Video
/// quality follows the desk host's stream settings instead of a fixed lower profile.
fn handoff_host_options(
    desk: &DeskHostOptions,
    bind: IpAddr,
    port: u16,
    code: &str,
) -> HostOptions {
    let video = *desk.video.lock().unwrap_or_else(|e| e.into_inner());
    HostOptions {
        bind,
        port,
        fps: video.fps,
        bitrate_bps: video.bitrate_bps,
        max_width: video.max_width,
        max_height: video.max_height,
        cursor: false,
        input: true,
        once: true,
        software: video.software,
        code: Some(code.to_owned()),
        encryption: desk.encryption,
        audio: false,
        clipboard: false,
        adaptive: true,
        ..HostOptions::default()
    }
}

/// Hide `candidate` and start a temporary one-shot stream host for it. `stream_bind` is the
/// listen address for that stream (`127.0.0.1` when the desk link is loopback only).
fn start_handoff(
    candidate: WindowCandidate,
    code: &str,
    stream_bind: IpAddr,
    desk: &DeskHostOptions,
) -> Result<Handoff, String> {
    let hwnd = hwnd_from(candidate.hwnd);
    // SAFETY: verifies that the dragged window still exists before changing its style.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err("the dragged window was closed".into());
    }
    let title = safe_text(&window_title(hwnd), MAX_TITLE_LEN, "Window");
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out pointer for a valid window handle.
    unsafe { GetWindowRect(hwnd, &mut rect) }
        .map_err(|e| format!("could not measure the dragged window: {e}"))?;
    // End the local title-bar drag so the window's move loop stops following the cursor and
    // releases its mouse capture. The event is injected and passes through this PC's hooks.
    if let Err(e) = mouse_input(0, 0, MOUSEEVENTF_LEFTUP, 0) {
        eprintln!("Could not end the local window drag: {e}");
    }
    let width = u32::try_from((rect.right - rect.left).max(64)).unwrap_or(1024);
    let height = u32::try_from((rect.bottom - rect.top).max(64)).unwrap_or(768);
    // SAFETY: reading the extended window style of a valid window.
    let original_ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let layered_ex = original_ex | WS_EX_LAYERED.0 as isize;
    // SAFETY: the handle is valid; setting WS_EX_LAYERED and alpha 0 keeps the window on-screen
    // and capturable while invisible, and HWND_TOPMOST keeps it above other windows for input.
    unsafe {
        if layered_ex != original_ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, layered_ex);
        }
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)
            .map_err(|e| format!("could not hide the dragged window: {e}"))?;
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
        .map_err(|e| format!("could not raise the dragged window: {e}"))?;
    }
    let port = free_port().inspect_err(|_| restore_window_style(hwnd, original_ex))?;
    let options = handoff_host_options(desk, stream_bind, port, code);
    if let Err(e) = options.validate() {
        restore_window_style(hwnd, original_ex);
        return Err(format!("the window stream settings are invalid: {e}"));
    }
    let source = SourceChoice {
        id: format!("window:{}", candidate.hwnd),
        title: title.clone(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let (event_tx, event_rx) = mpsc::sync_channel::<host::HostEvent>(8);
    let thread = thread::Builder::new()
        .name("rustunion-desk-window".into())
        .spawn(move || {
            let callback = Box::new(move |event: host::HostEvent| {
                let _ = event_tx.try_send(event);
            });
            let result = host::run_host_controlled(options, source, thread_stop, callback);
            if let Err(e) = &result {
                eprintln!("Handed-off window stream ended: {e}");
            }
            result
        });
    let thread = match thread {
        Ok(thread) => thread,
        Err(e) => {
            restore_window_style(hwnd, original_ex);
            return Err(format!("could not start the window stream: {e}"));
        }
    };
    // Wait until the temporary stream is listening before telling the other PC to connect;
    // the viewer is started with --no-reconnect and would otherwise give up too early.
    let started = Instant::now();
    let mut ready = false;
    let mut timed_out = false;
    loop {
        match event_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(host::HostEvent::Listening { .. }) => {
                ready = true;
                break;
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if thread.is_finished() {
                    break;
                }
                if started.elapsed() > Duration::from_secs(5) {
                    timed_out = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !ready {
        stop.store(true, Ordering::Release);
        let joined = thread.join();
        restore_window_style(hwnd, original_ex);
        return Err(match joined {
            Ok(Err(e)) => format!("the window stream could not start: {e}"),
            _ if timed_out => "the window stream did not start in time".into(),
            _ => "the window stream stopped before it was ready".into(),
        });
    }
    Ok(Handoff {
        hwnd: candidate.hwnd,
        title,
        width,
        height,
        original_ex,
        stop,
        thread: Some(thread),
        port,
    })
}

fn restore_window_style(hwnd: HWND, original_ex: isize) {
    // SAFETY: best-effort restore of a valid window's original extended style, alpha and
    // topmost state (handoff raises the window before it starts the stream).
    unsafe {
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, original_ex);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Restores a handed-off window if the session ends while a handoff is still active.
struct HandoffGuard {
    handoff: Option<Handoff>,
    edge: Edge,
}

impl Drop for HandoffGuard {
    fn drop(&mut self) {
        if let Some(mut handoff) = self.handoff.take() {
            handoff.stop_and_restore(Some((self.edge, u16::MAX / 2)));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Link helpers
// ---------------------------------------------------------------------------------------------

thread_local! {
    /// Reusable encode buffer for desk messages (keeps its capacity between sends).
    static DESK_SEND_BUFFER: std::cell::RefCell<Vec<u8>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn send_desk(conn: &mut SecureConnection, message: &DeskMessage) -> Result<(), String> {
    DESK_SEND_BUFFER.with(|buffer| {
        let mut bytes = buffer.borrow_mut();
        message.encode_into(&mut bytes).map_err(|e| e.to_string())?;
        conn.send(bytes.as_slice())
            .map_err(|e| format!("desk link send failed: {e}"))
    })
}

fn send_audio_chunk(conn: &mut SecureConnection, data: &[u8]) -> Result<(), String> {
    DESK_SEND_BUFFER.with(|buffer| {
        let mut bytes = buffer.borrow_mut();
        DeskMessage::encode_audio_chunk_into(data, &mut bytes).map_err(|e| e.to_string())?;
        conn.send(bytes.as_slice())
            .map_err(|e| format!("desk link send failed: {e}"))
    })
}

/// The app version sent once in each direction after the desk greeting.
fn version_message() -> DeskMessage {
    DeskMessage::Version {
        app: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

/// Warn when the other PC runs another RustUnion version; both PCs must match to pair.
fn check_peer_version(app: &str) {
    if app == env!("CARGO_PKG_VERSION") {
        log::debug!("Desk peer runs RustUnion {app}");
    } else {
        log::warn!(
            "The other PC runs RustUnion {app}; this PC runs {}; update RustUnion on both PCs to the same version",
            env!("CARGO_PKG_VERSION")
        );
    }
}

fn flush_move(conn: &mut SecureConnection, pending: &mut (i32, i32)) -> Result<(), String> {
    let (dx, dy) = *pending;
    if dx == 0 && dy == 0 {
        return Ok(());
    }
    *pending = (0, 0);
    let dx = dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let dy = dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    send_desk(conn, &DeskMessage::Input(DeskInput::Move { dx, dy }))
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Split a desk address (`HOST` or `HOST:PORT`) into host and port.
pub fn parse_desk_address(address: &str) -> Result<(String, u16), String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("enter the address of the PC that shares its mouse and keyboard".into());
    }
    if let Ok(socket) = trimmed.parse::<SocketAddr>() {
        return Ok((socket.ip().to_string(), socket.port()));
    }
    if let Some((host, port)) = trimmed.rsplit_once(':')
        && !host.is_empty()
        && !host.contains(':')
        && !host.contains(']')
    {
        let port: u16 = port
            .parse()
            .map_err(|_| format!("invalid port in address \"{trimmed}\""))?;
        if port == 0 {
            return Err("the port in the address must not be 0".into());
        }
        return Ok((host.to_owned(), port));
    }
    Ok((trimmed.to_owned(), DESK_DEFAULT_PORT))
}

fn to_socket_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    let text = format_host_port(host, port);
    text.parse::<SocketAddr>()
        .or_else(|_| {
            text.to_socket_addrs()
                .ok()
                .and_then(|mut addrs| addrs.next())
                .ok_or(())
        })
        .map_err(|()| format!("could not resolve {text}"))
}

/// Resolve the sharing PC's pairing code and pre-shared key.
fn resolve_host_code(requested: &Option<String>) -> Result<(String, [u8; 32]), String> {
    match requested {
        Some(raw) => {
            let canonical =
                normalize_code(raw).map_err(|e| format!("invalid pairing code: {e}"))?;
            Ok((display_code(&canonical), psk_from_normalized(&canonical)))
        }
        None => {
            let dir = config::data_dir();
            let (saved, _) = config::load_or_create_host_code(&dir)
                .map_err(|e| format!("could not load or create the saved pairing code: {e}"))?;
            let psk = psk_from_code(&saved).map_err(|e| {
                format!("could not derive the key from the saved pairing code: {e}")
            })?;
            Ok((saved, psk))
        }
    }
}

/// Address saved to `viewer.txt` when a desk client receives a pairing code. A saved viewer
/// address for the same host is kept (it may use another streaming port); otherwise the
/// default streaming port is used, never the desk port.
fn viewer_profile_address(host: &str) -> String {
    if let Ok(Some(profile)) = config::load_viewer_profile(&config::data_dir())
        && let Ok((saved_host, _)) = parse_desk_address(&profile.address)
        && saved_host.eq_ignore_ascii_case(host)
    {
        return profile.address;
    }
    format_host_port(host, crate::protocol::DEFAULT_STREAM_PORT)
}

/// Resolve the client pairing code: an explicit value, or the saved viewer code when its host
/// matches `host`. `None` means this PC has not paired with that host yet: connect for first
/// contact pairing and save the code the sharing PC sends after approval.
fn resolve_client_code(
    requested: &Option<String>,
    host: &str,
) -> Result<Option<(String, [u8; 32])>, String> {
    if requested.is_some() {
        return resolve_host_code(requested).map(Some);
    }
    let dir = config::data_dir();
    if let Ok(Some(profile)) = config::load_viewer_profile(&dir)
        && !profile.code.trim().is_empty()
        && let Ok((saved_host, _)) = parse_desk_address(&profile.address)
        && saved_host.eq_ignore_ascii_case(host)
        && let Ok(canonical) = normalize_code(&profile.code)
    {
        return Ok(Some((
            display_code(&canonical),
            psk_from_normalized(&canonical),
        )));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------------------------
// Sharing side
// ---------------------------------------------------------------------------------------------

/// Result of waiting for the client's greeting.
enum HelloOutcome {
    Hello { name: String, version: u16 },
    Stopped,
    Error(String),
}

fn wait_for_hello(conn: &mut SecureConnection, stop: &AtomicBool) -> HelloOutcome {
    let started = Instant::now();
    loop {
        if stop.load(Ordering::Acquire) {
            return HelloOutcome::Stopped;
        }
        if started.elapsed() > Duration::from_secs(8) {
            return HelloOutcome::Error("no greeting arrived".into());
        }
        match conn.poll_recv() {
            Ok(Some(bytes)) => match DeskMessage::decode(&bytes) {
                Ok(DeskMessage::Hello { version, name }) => {
                    return HelloOutcome::Hello { name, version };
                }
                Ok(_) => return HelloOutcome::Error("expected a desk greeting".into()),
                Err(e) => return HelloOutcome::Error(e.to_string()),
            },
            Ok(None) => {}
            Err(e) => return HelloOutcome::Error(format!("connection failed: {e}")),
        }
    }
}

/// Run desk mode as the PC that shares its physical mouse and keyboard.
pub fn run_desk_host(options: DeskHostOptions, on_event: DeskCallback) -> Result<(), String> {
    run_desk_host_controlled(options, Arc::new(AtomicBool::new(false)), on_event)
}

/// Like [`run_desk_host`], but stops soon after `stop` is set. Used by the app window.
pub fn run_desk_host_controlled(
    options: DeskHostOptions,
    stop: Arc<AtomicBool>,
    on_event: DeskCallback,
) -> Result<(), String> {
    run_desk_host_with(options, stop, on_event, &SystemClipboard)
}

/// Host loop with an explicit clipboard backend (tests pass a simulated clipboard).
fn run_desk_host_with(
    options: DeskHostOptions,
    stop: Arc<AtomicBool>,
    on_event: DeskCallback,
    clipboard_io: &dyn ClipboardIo,
) -> Result<(), String> {
    let (code, psk) = resolve_host_code(&options.code)?;
    let server_name = options
        .name
        .as_deref()
        .map(|name| safe_text(name, MAX_NAME_LEN, "Windows PC"))
        .unwrap_or_else(computer_name);
    let bind = SocketAddr::new(options.bind, options.port);
    let listener =
        TcpListener::bind(bind).map_err(|e| format!("could not listen on {bind}: {e}"))?;
    let local = listener
        .local_addr()
        .map_err(|e| format!("could not read the listener address: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("could not set listener mode: {e}"))?;
    // Make this PC findable on the local network, but never advertise a loopback-only listener.
    let responder = if options.bind.is_loopback() {
        None
    } else {
        match crate::discovery::Responder::start(crate::discovery::Advertised {
            name: server_name.clone(),
            service: crate::discovery::Service::Desk { edge: options.edge },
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
    on_event(DeskEvent::Listening {
        address: local.to_string(),
        edge: options.edge,
        code: code.clone(),
    });
    println!("Desk mode: sharing this PC's mouse and keyboard.");
    println!(
        "Listening on {local}; the other PC sits at the {} edge.",
        options.edge.name()
    );
    println!("Pairing code: {code}");
    if options.bind.is_loopback() {
        println!("Loopback only. Use --bind 0.0.0.0 to accept a PC from the network.");
    } else if findable {
        println!(
            "Findable on the local network as \"{server_name}\" (UDP {}); the other PC can click Find or run `rustunion desk connect` without an address.",
            crate::discovery::DESK_DISCOVERY_PORT
        );
    }
    let mut last_error: Option<String> = None;
    let mut rate_limiter = RateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(60));
    loop {
        if stop.load(Ordering::Acquire) {
            on_event(DeskEvent::Stopped);
            return Ok(());
        }
        let (stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                let message = format!("desk listener failed: {e}");
                eprintln!("{message}");
                on_event(DeskEvent::Error(message.clone()));
                return Err(message);
            }
        };
        let peer_ip = peer.ip();
        if let Err(wait) = rate_limiter.check(peer_ip, Instant::now()) {
            eprintln!(
                "Desk connection from {peer} is blocked for {} s after too many failed attempts",
                wait.as_secs().max(1)
            );
            drop(stream);
            continue;
        }
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let encryption = Encryption::from(options.encryption);
        let accepted = if options.approval.is_some() {
            // A PC that found this sharing PC on the network may pair without a code; both
            // sides show the same confirmation code and the user here approves or denies it.
            SecureConnection::accept_pairing_with(stream, &psk, encryption)
        } else {
            SecureConnection::accept_with(stream, &psk, encryption)
        };
        let mut conn = match accepted {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("A PC at {peer} failed the pairing handshake: {e}");
                let message = match &e {
                    SecureError::EncryptionMismatch(reason) => {
                        // Both PCs have the right pairing code; only the encryption setting
                        // differs, so the attempt is not counted as a failed handshake.
                        format!("A PC at {peer} was rejected: {reason}")
                    }
                    _ => {
                        rate_limiter.record_failure(peer_ip, Instant::now());
                        "A PC failed the pairing handshake (wrong pairing code?)".to_owned()
                    }
                };
                if last_error.as_deref() != Some(message.as_str()) {
                    on_event(DeskEvent::Error(message.clone()));
                    last_error = Some(message);
                }
                continue;
            }
        };
        last_error = None;
        conn.log_established(peer);
        match wait_for_hello(&mut conn, &stop) {
            HelloOutcome::Stopped => {
                on_event(DeskEvent::Stopped);
                return Ok(());
            }
            HelloOutcome::Error(e) => {
                rate_limiter.record_failure(peer_ip, Instant::now());
                eprintln!("A PC at {peer} sent an invalid greeting: {e}");
                on_event(DeskEvent::Error(format!(
                    "A PC at {peer} sent an invalid greeting"
                )));
                continue;
            }
            HelloOutcome::Hello { name, version } => {
                if version != DESK_PROTOCOL_VERSION {
                    rate_limiter.record_failure(peer_ip, Instant::now());
                    let message = format!(
                        "A PC at {peer} uses desk protocol {version}; this RustUnion uses {DESK_PROTOCOL_VERSION}"
                    );
                    eprintln!("{message}");
                    on_event(DeskEvent::Error(message));
                    continue;
                }
                if let Some(center) = &options.approval {
                    // Both PCs derived this code from the Noise handshake, so the client can
                    // verify that the approval comes from the sharing PC it reached.
                    let confirmation = conn.confirmation_code().to_string();
                    if let Err(e) = send_desk(
                        &mut conn,
                        &DeskMessage::ApproveCode {
                            code: confirmation.clone(),
                        },
                    ) {
                        eprintln!("Could not ask \"{name}\" for approval: {e}");
                        on_event(DeskEvent::Error(e));
                        continue;
                    }
                    println!(
                        "Desk client \"{name}\" from {peer} asks to connect; confirmation code {confirmation}"
                    );
                    match center.ask(ApprovalKind::Desk, &name, &confirmation, &stop) {
                        ApprovalOutcome::Approved => {
                            if conn.pairing() {
                                // First contact: give the client this PC's pairing code so it
                                // can reconnect later without another approval.
                                if let Err(e) = send_desk(
                                    &mut conn,
                                    &DeskMessage::Paired { code: code.clone() },
                                ) {
                                    eprintln!("Could not send the pairing code to \"{name}\": {e}");
                                    on_event(DeskEvent::Error(e));
                                    continue;
                                }
                            }
                            println!("Desk client \"{name}\" from {peer} was approved");
                        }
                        ApprovalOutcome::Denied => {
                            // A user's explicit Deny is not a failed handshake and must not
                            // consume the lockout budget for that IP address.
                            let _ = send_desk(&mut conn, &DeskMessage::ApprovalDenied);
                            drain_after_denial(&mut conn);
                            println!("Desk client \"{name}\" from {peer} was denied");
                            continue;
                        }
                        ApprovalOutcome::Stopped => {
                            on_event(DeskEvent::Stopped);
                            return Ok(());
                        }
                    }
                }
                let welcome = DeskMessage::Welcome {
                    version: DESK_PROTOCOL_VERSION,
                    edge: options.edge,
                    name: server_name.clone(),
                };
                if let Err(e) = send_desk(&mut conn, &welcome) {
                    rate_limiter.record_failure(peer_ip, Instant::now());
                    eprintln!("Could not greet {peer}: {e}");
                    on_event(DeskEvent::Error(e));
                    continue;
                }
                if let Err(e) = send_desk(&mut conn, &version_message()) {
                    // Version is informational; do not fail the session if the client leaves
                    // right after the greeting.
                    eprintln!("Could not send the RustUnion version to {peer}: {e}");
                }
                rate_limiter.record_success(peer_ip);
                println!("Desk client \"{name}\" connected from {peer}");
                on_event(DeskEvent::Connected {
                    name,
                    peer: peer.to_string(),
                });
                let stream_bind = if options.bind.is_loopback() {
                    IpAddr::V4(Ipv4Addr::LOCALHOST)
                } else {
                    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
                };
                let result = run_host_session(
                    &mut conn,
                    &options,
                    &code,
                    stream_bind,
                    clipboard_io,
                    &stop,
                    &on_event,
                );
                on_event(DeskEvent::Disconnected);
                if stop.load(Ordering::Acquire) {
                    on_event(DeskEvent::Stopped);
                    return Ok(());
                }
                match result {
                    Ok(()) => println!("Desk client from {peer} left."),
                    Err(e) => {
                        eprintln!("Desk session with {peer} ended: {e}");
                        on_event(DeskEvent::Error(format!("Desk session ended: {e}")));
                    }
                }
            }
        }
    }
}

/// How often desk sessions look for a new local copy.
const CLIPBOARD_POLL: Duration = Duration::from_millis(200);

/// What a clipboard read found.
enum ClipboardRead {
    /// Plain text that fits the desk link.
    Text(String),
    /// The clipboard changed but holds no plain text (or text that cannot be sent).
    NoText,
    /// Another app holds the clipboard open; try again at the next poll.
    Busy,
}

/// Local clipboard access for desk sync. Separated from the Win32 calls so tests can use a
/// simulated clipboard instead of the real one.
trait ClipboardIo {
    /// Current clipboard sequence number; it changes with every clipboard update.
    fn sequence(&self) -> u32;
    /// Read local clipboard text.
    fn read(&self) -> ClipboardRead;
    /// Put plain text on the local clipboard; false when the clipboard is busy.
    fn write(&self, text: &str) -> bool;
}

/// The real Windows clipboard of this PC. Delegates to the shared clipboard backend used by
/// remote-desktop clipboard sync, so desk mode and viewer mode share the same read cap and
/// allocation cleanup.
struct SystemClipboard;

impl ClipboardIo for SystemClipboard {
    fn sequence(&self) -> u32 {
        crate::clipboard_win::SystemClipboard.sequence()
    }

    fn read(&self) -> ClipboardRead {
        match crate::clipboard_win::SystemClipboard.read() {
            SharedClipboardRead::Text(text) => ClipboardRead::Text(text),
            SharedClipboardRead::NoText => ClipboardRead::NoText,
            SharedClipboardRead::Busy => ClipboardRead::Busy,
        }
    }

    fn write(&self, text: &str) -> bool {
        crate::clipboard_win::SystemClipboard.write(text)
    }
}

/// Keeps the local clipboard and the other PC's clipboard in step while a desk session runs.
struct ClipboardSync<'a> {
    io: &'a dyn ClipboardIo,
    tracker: ClipboardTracker,
    last_poll: Option<Instant>,
}

impl<'a> ClipboardSync<'a> {
    /// Start watching from the current clipboard state; existing clipboard content is not sent.
    fn start(io: &'a dyn ClipboardIo) -> Self {
        Self {
            io,
            tracker: ClipboardTracker::new(io.sequence()),
            last_poll: None,
        }
    }

    /// Check the local clipboard (at most every [`CLIPBOARD_POLL`]). Returns text to send to the
    /// other PC when the user copied something new.
    fn poll(&mut self, now: Instant) -> Option<String> {
        if let Some(last) = self.last_poll
            && now.duration_since(last) < CLIPBOARD_POLL
        {
            return None;
        }
        self.last_poll = Some(now);
        let seq = self.io.sequence();
        if !self.tracker.seq_changed(seq) {
            return None;
        }
        match self.io.read() {
            ClipboardRead::Busy => None,
            ClipboardRead::NoText => {
                let _ = self.tracker.local_change(seq, None);
                None
            }
            ClipboardRead::Text(text) => self.tracker.local_change(seq, Some(&text)),
        }
    }

    /// Put text from the other PC on the local clipboard. Returns false when the clipboard
    /// could not be written.
    fn apply_remote(&mut self, text: &str) -> bool {
        if self.io.write(text) {
            self.tracker.applied_remote(self.io.sequence(), text);
            true
        } else {
            false
        }
    }

    /// Handle a `Clipboard` message from the other PC. Logs only the character count.
    fn receive(&mut self, text: &str) {
        if self.apply_remote(text) {
            println!(
                "Clipboard: text from the other PC is ready to paste ({} characters)",
                text.chars().count()
            );
        } else {
            eprintln!(
                "Could not put text from the other PC on the clipboard (another app may be holding it)"
            );
        }
    }

    /// Poll the local clipboard and send a new local copy to the other PC.
    fn send_local(&mut self, conn: &mut SecureConnection, now: Instant) -> Result<(), String> {
        if let Some(text) = self.poll(now) {
            let characters = text.chars().count();
            send_desk(conn, &DeskMessage::Clipboard { text })?;
            println!("Clipboard: sent {characters} characters to the other PC");
        }
        Ok(())
    }
}

fn run_host_session(
    conn: &mut SecureConnection,
    options: &DeskHostOptions,
    code: &str,
    stream_bind: IpAddr,
    clipboard_io: &dyn ClipboardIo,
    stop: &AtomicBool,
    emit: &dyn Fn(DeskEvent),
) -> Result<(), String> {
    let edge = options.edge;
    let hook = HookThread::start(HookConfig {
        role: HookRole::Server,
        edge,
        emulation_active: None,
    })?;
    let mut guard = HandoffGuard {
        handoff: None,
        edge,
    };
    let mut control = Control::Local;
    let mut pending = (0i32, 0i32);
    let mut last_flush = Instant::now();
    let mut liveness = Liveness::new(Instant::now());
    let mut clipboard = ClipboardSync::start(clipboard_io);
    // System audio of this PC, sent while the other PC has control.
    let mut audio: Option<(SystemAudioCapture, Instant)> = None;
    let mut audio_pcm: Vec<u8> = Vec::new();
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        // Messages from the client.
        let mut failed = None;
        loop {
            match conn.poll_recv() {
                Ok(Some(bytes)) => {
                    let message = match DeskMessage::decode(&bytes) {
                        Ok(message) => message,
                        Err(e) => {
                            failed = Some(format!("malformed message from the other PC: {e}"));
                            break;
                        }
                    };
                    liveness.mark_received(Instant::now());
                    match message {
                        DeskMessage::Leave => {
                            if control == Control::Client {
                                audio = None;
                                hook.release();
                                control = Control::Local;
                                if let Some(handoff) = guard.handoff.as_mut() {
                                    set_handoff_remote(handoff, false);
                                }
                                emit(DeskEvent::ControlReturned);
                            }
                        }
                        DeskMessage::WindowReturn { y } => {
                            if let Some(mut handoff) = guard.handoff.take() {
                                let title = handoff.title.clone();
                                handoff.stop_and_restore(Some((edge, y)));
                                emit(DeskEvent::WindowReturned { title });
                            }
                        }
                        DeskMessage::Ping => {
                            if let Err(e) = send_desk(conn, &DeskMessage::Pong) {
                                failed = Some(e);
                                break;
                            }
                        }
                        DeskMessage::Pong => {}
                        DeskMessage::Version { app } => check_peer_version(&app),
                        DeskMessage::Clipboard { text } => clipboard.receive(&text),
                        _ => {}
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    failed = Some(format!("desk link lost: {e}"));
                    break;
                }
            }
        }
        if let Some(e) = failed {
            break Err(e);
        }
        // Input and barrier events from the local hooks.
        let mut send_failed = None;
        while let Ok(event) = hook.events.try_recv() {
            match event {
                HookEvent::Entered {
                    edge: entry_edge,
                    window,
                } => {
                    if control == Control::Client {
                        continue;
                    }
                    let window = window.filter(|candidate| candidate.handoffable());
                    if let Some(candidate) = window
                        && guard.handoff.is_none()
                    {
                        match start_handoff(candidate, code, stream_bind, options) {
                            Ok(mut handoff) => {
                                let message = DeskMessage::WindowEnter {
                                    title: safe_text(&handoff.title, MAX_TITLE_LEN, "Window"),
                                    width: handoff.width,
                                    height: handoff.height,
                                    port: handoff.port,
                                };
                                set_handoff_remote(&mut handoff, true);
                                if let Err(e) = send_desk(conn, &message) {
                                    send_failed = Some(e);
                                    break;
                                }
                                println!("Handing off window \"{}\"", handoff.title);
                                emit(DeskEvent::WindowSent {
                                    title: handoff.title.clone(),
                                });
                                guard.handoff = Some(handoff);
                            }
                            Err(e) => {
                                eprintln!("Could not hand off the dragged window: {e}");
                                emit(DeskEvent::Error(format!(
                                    "Could not hand off the dragged window: {e}"
                                )));
                            }
                        }
                    } else if let Some(handoff) = guard.handoff.as_mut() {
                        set_handoff_remote(handoff, true);
                    }
                    if let Err(e) = send_desk(conn, &DeskMessage::Enter { edge: entry_edge }) {
                        send_failed = Some(e);
                        break;
                    }
                    control = Control::Client;
                    // Capture this PC's system audio for as long as the other PC has control.
                    // A missing audio device or a failed send of the format is not fatal: the
                    // desk session continues without audio.
                    if options.audio {
                        match SystemAudioCapture::start() {
                            Ok((capture, format)) => {
                                let message = DeskMessage::AudioFormat {
                                    sample_rate: format.sample_rate,
                                    channels: format.channels,
                                    bits: 16,
                                };
                                match send_desk(conn, &message) {
                                    Ok(()) => {
                                        log::info!(
                                            "desk system audio: {} Hz, {} channel(s)",
                                            format.sample_rate,
                                            format.channels
                                        );
                                        audio = Some((capture, Instant::now()));
                                    }
                                    Err(e) => {
                                        send_failed = Some(e);
                                        break;
                                    }
                                }
                            }
                            Err(e) => log::warn!("desk system audio is off: {e}"),
                        }
                    }
                    emit(DeskEvent::ControlEntered);
                }
                HookEvent::Release => {
                    if control == Control::Client {
                        audio = None;
                        if let Some(mut handoff) = guard.handoff.take() {
                            let title = handoff.title.clone();
                            handoff.stop_and_restore(Some((edge, u16::MAX / 2)));
                            let _ = send_desk(conn, &DeskMessage::WindowReturn { y: u16::MAX / 2 });
                            emit(DeskEvent::WindowReturned { title });
                        }
                        if let Err(e) = send_desk(conn, &DeskMessage::Leave) {
                            send_failed = Some(e);
                            break;
                        }
                        control = Control::Local;
                        emit(DeskEvent::ControlReturned);
                    }
                }
                HookEvent::Input(input) => {
                    if control != Control::Client {
                        continue;
                    }
                    match input {
                        DeskInput::Move { dx, dy } => {
                            pending.0 = (pending.0 + i32::from(dx))
                                .clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                            pending.1 = (pending.1 + i32::from(dy))
                                .clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                        }
                        other => {
                            if let Err(e) = flush_move(conn, &mut pending) {
                                send_failed = Some(e);
                                break;
                            }
                            last_flush = Instant::now();
                            if let Err(e) = send_desk(conn, &DeskMessage::Input(other)) {
                                send_failed = Some(e);
                                break;
                            }
                        }
                    }
                }
                HookEvent::Return { .. } => {}
            }
        }
        if let Some(e) = send_failed {
            break Err(e);
        }
        if HOOK_EVENTS_LOST.swap(false, Ordering::AcqRel) {
            // A hook event was dropped because this loop fell behind: release the hook so the
            // cursor cannot stay parked in the middle of the display with control elsewhere.
            // A new crossing enters the other PC again.
            hook.release();
        }
        // Coalesce pointer motion so the link carries at most ~125 move messages per second.
        if (pending.0 != 0 || pending.1 != 0)
            && (last_flush.elapsed() >= Duration::from_millis(8)
                || pending.0.abs() >= 512
                || pending.1.abs() >= 512)
        {
            if let Err(e) = flush_move(conn, &mut pending) {
                break Err(e);
            }
            last_flush = Instant::now();
        }
        // The temporary window stream ended (viewer closed or stream failed): restore the window.
        if guard.handoff.as_ref().is_some_and(Handoff::host_finished)
            && let Some(mut handoff) = guard.handoff.take()
        {
            let title = handoff.title.clone();
            handoff.stop_and_restore(Some((edge, u16::MAX / 2)));
            emit(DeskEvent::WindowReturned { title });
        }
        // Text copied on this PC goes to the other PC.
        if let Err(e) = clipboard.send_local(conn, Instant::now()) {
            break Err(e);
        }
        let now = Instant::now();
        // System audio while the other PC has control: poll every 10 ms, send at most four
        // chunks per tick and drop the backlog if the link cannot keep up.
        if control == Control::Client
            && let Some((capture, next_poll)) = audio.as_mut()
            && now >= *next_poll
        {
            *next_poll = now + Duration::from_millis(10);
            let mut chunks_this_tick = 0usize;
            let mut capture_failed = false;
            let mut send_error = None;
            match capture.poll_pcm_into(&mut audio_pcm) {
                Ok(()) => {
                    for chunk in audio_pcm.chunks(MAX_AUDIO_CHUNK) {
                        if chunks_this_tick >= 4 {
                            log::debug!("desk system audio backlog dropped");
                            break;
                        }
                        match send_audio_chunk(conn, chunk) {
                            Ok(()) => chunks_this_tick += 1,
                            Err(e) => {
                                send_error = Some(e);
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    log::warn!("desk system audio capture ended: {e}");
                    capture_failed = true;
                }
            }
            if capture_failed {
                audio = None;
            }
            if let Some(e) = send_error {
                break Err(e);
            }
        }
        if liveness.keepalive_due(now) {
            if let Err(e) = send_desk(conn, &DeskMessage::Ping) {
                break Err(e);
            }
            liveness.mark_sent(now);
        }
        if liveness.peer_dead(now) {
            break Err("the other PC stopped responding".into());
        }
    };
    if result.is_ok() || control == Control::Client {
        let _ = flush_move(conn, &mut pending);
        if control == Control::Client {
            let _ = send_desk(conn, &DeskMessage::Leave);
        }
    }
    drop(guard);
    drop(hook);
    result
}

/// Run desk mode as the PC that uses the other PC's mouse and keyboard.
pub fn run_desk_client(options: DeskClientOptions, on_event: DeskCallback) -> Result<(), String> {
    run_desk_client_controlled(options, Arc::new(AtomicBool::new(false)), on_event)
}

/// Like [`run_desk_client`], but stops soon after `stop` is set. Used by the app window.
pub fn run_desk_client_controlled(
    options: DeskClientOptions,
    stop: Arc<AtomicBool>,
    on_event: DeskCallback,
) -> Result<(), String> {
    let (host, port) = parse_desk_address(&options.address)?;
    // A typed --code that the sharing PC refuses is reported; a saved or empty code falls back
    // to first-contact pairing.
    let allow_pairing_fallback = options.code.is_none();
    let mut code = resolve_client_code(&options.code, &host)?;
    let client_name = options
        .name
        .as_deref()
        .map(|name| safe_text(name, MAX_NAME_LEN, "Windows PC"))
        .unwrap_or_else(computer_name);
    let mut backoff = Duration::from_millis(250);
    let mut was_connected = false;
    loop {
        if stop.load(Ordering::Acquire) {
            on_event(DeskEvent::Stopped);
            return Ok(());
        }
        let address_text = format_host_port(&host, port);
        match run_client_once(
            &host,
            port,
            &mut code,
            allow_pairing_fallback,
            &client_name,
            options.encryption,
            options.audio,
            &stop,
            &mut was_connected,
            &on_event,
        ) {
            Ok(ClientOnce::Stopped) => {
                on_event(DeskEvent::Stopped);
                return Ok(());
            }
            Ok(ClientOnce::Ended) => {
                if was_connected {
                    on_event(DeskEvent::Disconnected);
                    was_connected = false;
                }
                if !options.reconnect {
                    on_event(DeskEvent::Stopped);
                    return Ok(());
                }
                println!("Desk connection to {address_text} ended; retrying...");
            }
            Ok(ClientOnce::Denied) => {
                println!("The sharing PC declined the connection.");
                on_event(DeskEvent::ConnectionDenied);
                return Ok(());
            }
            Ok(ClientOnce::EncryptionMismatch(reason)) => {
                // Retrying cannot fix different encryption settings, on either PC.
                eprintln!("Desk connection to {address_text} failed: {reason}");
                if was_connected {
                    on_event(DeskEvent::Disconnected);
                }
                on_event(DeskEvent::Error(reason.clone()));
                return Err(reason);
            }
            Err(e) => {
                eprintln!("Desk connection to {address_text} failed: {e}");
                if !options.reconnect {
                    on_event(DeskEvent::Error(e.clone()));
                    return Err(e);
                }
                // Only a session that reached Connected must leave that phase. A failed first
                // connect stays in Connecting... instead of claiming the connection was lost.
                if was_connected {
                    on_event(DeskEvent::Disconnected);
                    was_connected = false;
                }
            }
        }
        let deadline = Instant::now() + backoff;
        loop {
            if stop.load(Ordering::Acquire) {
                on_event(DeskEvent::Stopped);
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(50)));
        }
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_client_once(
    host: &str,
    port: u16,
    code: &mut Option<(String, [u8; 32])>,
    allow_pairing_fallback: bool,
    client_name: &str,
    encryption: bool,
    audio: bool,
    stop: &Arc<AtomicBool>,
    was_connected: &mut bool,
    emit: &DeskCallback,
) -> Result<ClientOnce, String> {
    let encryption = Encryption::from(encryption);
    let address_text = format_host_port(host, port);
    let socket = to_socket_addr(host, port)?;
    let connect_stream = || -> Result<TcpStream, String> {
        let stream = TcpStream::connect_timeout(&socket, Duration::from_secs(4))
            .map_err(|e| format!("could not connect to {address_text}: {e}"))?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    };
    let stream = connect_stream()?;
    let mut conn = match code.as_ref() {
        Some((_, psk)) => match SecureConnection::connect_with(stream, psk, encryption) {
            Ok(conn) => conn,
            Err(SecureError::Handshake(reason)) if allow_pairing_fallback => {
                // The sharing PC may not know this saved code any more (for example after a
                // new host code). Pair on first contact on a fresh connection instead.
                println!(
                    "Saved pairing code was not accepted ({reason}); pairing on first contact..."
                );
                let stream = connect_stream()?;
                match SecureConnection::connect_pairing_with(stream, encryption) {
                    Ok(conn) => conn,
                    Err(e @ SecureError::EncryptionMismatch(_)) => {
                        return Ok(ClientOnce::EncryptionMismatch(e.to_string()));
                    }
                    Err(e) => return Err(format!("pairing handshake failed: {e}")),
                }
            }
            Err(e @ SecureError::EncryptionMismatch(_)) => {
                return Ok(ClientOnce::EncryptionMismatch(e.to_string()));
            }
            Err(e) => {
                return Err(format!(
                    "pairing handshake failed (wrong pairing code?): {e}"
                ));
            }
        },
        None => match SecureConnection::connect_pairing_with(stream, encryption) {
            Ok(conn) => conn,
            Err(e @ SecureError::EncryptionMismatch(_)) => {
                return Ok(ClientOnce::EncryptionMismatch(e.to_string()));
            }
            Err(e) => return Err(format!("pairing handshake failed: {e}")),
        },
    };
    conn.log_established(&address_text);
    let pairing = conn.pairing();
    let expected_confirmation = conn.confirmation_code().to_string();
    send_desk(
        &mut conn,
        &DeskMessage::Hello {
            version: DESK_PROTOCOL_VERSION,
            name: client_name.to_owned(),
        },
    )?;
    let started = Instant::now();
    // The sharing PC answers with an approval code (and waits for its user) or directly with
    // Welcome when approval is off. The 8-second limit only runs until that first answer.
    let mut waiting_approval = false;
    let mut paired_received = false;
    let (server_name, server_edge) = loop {
        if stop.load(Ordering::Acquire) {
            return Ok(ClientOnce::Stopped);
        }
        if !waiting_approval && started.elapsed() > Duration::from_secs(8) {
            return Err("the sharing PC did not answer".into());
        }
        match conn.poll_recv() {
            Ok(Some(bytes)) => match DeskMessage::decode(&bytes).map_err(|e| e.to_string())? {
                DeskMessage::ApproveCode { code } => {
                    if waiting_approval {
                        return Err("the sharing PC sent two approval codes".into());
                    }
                    // Both PCs derive this code from the encrypted handshake. A different code
                    // means the approval did not come from the sharing PC this PC reached.
                    if code != expected_confirmation {
                        return Err(format!(
                            "confirmation code mismatch: this PC expected {expected_confirmation}, the sharing PC sent {code}; update RustUnion on both PCs to the same version"
                        ));
                    }
                    waiting_approval = true;
                    println!("Waiting for approval on {host}. Confirmation code: {code}");
                    emit(DeskEvent::ApprovalCode { code });
                }
                DeskMessage::Paired { code: host_code } => {
                    if !waiting_approval || !pairing || paired_received {
                        return Err(
                            "the sharing PC sent a pairing code when no pairing was in progress"
                                .into(),
                        );
                    }
                    paired_received = true;
                    let profile_address = viewer_profile_address(host);
                    let saved = config::save_viewer_profile(
                        &config::data_dir(),
                        &profile_address,
                        &host_code,
                    );
                    let shown = match saved {
                        Ok(profile) => {
                            println!(
                                "Paired with {address_text}. Saved pairing code: {}",
                                profile.code
                            );
                            profile.code
                        }
                        Err(e) => {
                            println!("Could not save the pairing code for {address_text}: {e}");
                            host_code
                        }
                    };
                    if let Ok(psk) = psk_from_code(&shown) {
                        *code = Some((shown.clone(), psk));
                        emit(DeskEvent::Paired { code: shown });
                    }
                }
                DeskMessage::ApprovalDenied => {
                    println!("The sharing PC declined the connection.");
                    return Ok(ClientOnce::Denied);
                }
                DeskMessage::Version { app } => check_peer_version(&app),
                DeskMessage::Welcome {
                    version,
                    edge,
                    name,
                } => {
                    if version != DESK_PROTOCOL_VERSION {
                        return Err(format!(
                            "the sharing PC uses desk protocol {version}; this RustUnion uses {DESK_PROTOCOL_VERSION}"
                        ));
                    }
                    if pairing && !paired_received {
                        return Err(
                            "the sharing PC approved the connection without sending its pairing code"
                                .into(),
                        );
                    }
                    break (name, edge);
                }
                other => {
                    return Err(format!(
                        "unexpected greeting from the sharing PC: {other:?}"
                    ));
                }
            },
            Ok(None) => thread::sleep(Duration::from_millis(2)),
            Err(e) => return Err(format!("desk link lost during greeting: {e}")),
        }
    };
    println!(
        "Connected to \"{server_name}\" ({address_text}); the pointer enters at this PC's {} edge.",
        entry_edge_for(server_edge).name()
    );
    if let Err(e) = send_desk(&mut conn, &version_message()) {
        return Err(format!("could not send the RustUnion version: {e}"));
    }
    *was_connected = true;
    emit(DeskEvent::Connected {
        name: server_name,
        peer: address_text,
    });
    let barrier = entry_edge_for(server_edge);
    let session_code = code.as_ref().map(|(display, _)| display.clone());
    let result = run_client_session(
        &mut conn,
        host,
        barrier,
        session_code.as_deref(),
        encryption == Encryption::Off,
        audio,
        &SystemClipboard,
        stop,
        emit.as_ref(),
    );
    result.map(|()| ClientOnce::Ended)
}

struct InputGuard {
    emulator: Emulator,
    emulation_active: Arc<AtomicBool>,
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        self.emulation_active.store(false, Ordering::Release);
        self.emulator.release_all();
    }
}

struct ViewerChild {
    child: Child,
    title: String,
    pid: u32,
    exited: bool,
}

impl ViewerChild {
    fn has_exited(&mut self) -> bool {
        if self.exited {
            return true;
        }
        // A viewer that has not exited yet returns Ok(None).
        match self.child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                self.exited = true;
                true
            }
            Ok(None) => false,
        }
    }

    fn stop(&mut self) {
        if !self.exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.exited = true;
        }
    }
}

impl Drop for ViewerChild {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_viewer(
    host: &str,
    port: u16,
    code: Option<&str>,
    placement: Option<(i32, i32, u32, u32)>,
    title: &str,
    encryption_off: bool,
) -> Result<ViewerChild, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("could not find the RustUnion program: {e}"))?;
    let mut command = ProcessCommand::new(exe);
    command.arg("view").arg(format_host_port(host, port));
    if let Some(code) = code {
        command.arg("--code").arg(code);
    }
    command.arg("--no-reconnect");
    if encryption_off {
        command.arg("--no-encryption");
    }
    // The viewer shows the send-back hint and lets Ctrl+Shift+B close it.
    command.arg("--handoff");
    if let Some((x, y, width, height)) = placement {
        command.arg("--position").arg(format!("{x},{y}"));
        command.arg("--size").arg(format!("{width}x{height}"));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command
        .spawn()
        .map_err(|e| format!("could not start the viewer: {e}"))?;
    let pid = child.id();
    Ok(ViewerChild {
        child,
        title: safe_text(title, MAX_TITLE_LEN, "Window"),
        pid,
        exited: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_client_session(
    conn: &mut SecureConnection,
    host: &str,
    barrier: Edge,
    code: Option<&str>,
    encryption_off: bool,
    audio: bool,
    clipboard_io: &dyn ClipboardIo,
    stop: &AtomicBool,
    emit: &dyn Fn(DeskEvent),
) -> Result<(), String> {
    // Use physical pixels for display rectangles, warp points and absolute pointer placement.
    crate::input::ensure_dpi_awareness();
    let emulation_active = Arc::new(AtomicBool::new(false));
    let hook = HookThread::start(HookConfig {
        role: HookRole::Client,
        edge: barrier,
        emulation_active: Some(Arc::clone(&emulation_active)),
    })?;
    let mut input = InputGuard {
        emulator: Emulator::new(),
        emulation_active,
    };
    let mut viewer: Option<ViewerChild> = None;
    let mut liveness = Liveness::new(Instant::now());
    let mut clipboard = ClipboardSync::start(clipboard_io);
    // Audio of the sharing PC, played while this PC has control.
    let mut player: Option<AudioPlayer> = None;
    // Set while remote input is blocked by the secure desktop (a UAC prompt or the lock
    // screen): control is kept and input resumes when the secure desktop closes.
    let mut blocked_by_secure_desktop = false;
    let result = 'session: loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        let mut failed = None;
        loop {
            match conn.poll_recv() {
                Ok(Some(bytes)) => {
                    let message = match DeskMessage::decode(&bytes) {
                        Ok(message) => message,
                        Err(e) => {
                            failed = Some(format!("malformed message from the sharing PC: {e}"));
                            break;
                        }
                    };
                    liveness.mark_received(Instant::now());
                    match message {
                        DeskMessage::Enter { edge } => {
                            let cursor = cursor_position();
                            let along = match edge {
                                Edge::Left | Edge::Right => cursor.1,
                                Edge::Top | Edge::Bottom => cursor.0,
                            };
                            let displays_now = current_displays();
                            if let Some(point) = warp_point(&displays_now, edge, along) {
                                // SAFETY: the point lies on a display in virtual-screen coordinates.
                                unsafe {
                                    let _ = SetCursorPos(point.0, point.1);
                                }
                                hook.resync(point);
                                input.emulator.set_cursor(point);
                            } else {
                                input.emulator.set_cursor(cursor_position());
                            }
                            blocked_by_secure_desktop = false;
                            input.emulation_active.store(true, Ordering::Release);
                            emit(DeskEvent::ControlEntered);
                        }
                        DeskMessage::Leave => {
                            let was_active = input.emulation_active.swap(false, Ordering::Release);
                            input.emulator.release_all();
                            if was_active {
                                emit(DeskEvent::ControlReturned);
                            }
                        }
                        DeskMessage::WindowEnter {
                            title,
                            width,
                            height,
                            port: stream_port,
                        } => {
                            if let Some(mut old) = viewer.take() {
                                old.stop();
                            }
                            let displays_now = current_displays();
                            let cursor = cursor_position();
                            let placement =
                                viewer_placement(&displays_now, barrier, width, height, cursor);
                            let Some(viewer_code) = code else {
                                let message = "Window handoff needs the pairing code; connect with the code once.";
                                eprintln!("{message}");
                                emit(DeskEvent::Error(message.into()));
                                continue;
                            };
                            match spawn_viewer(
                                host,
                                stream_port,
                                Some(viewer_code),
                                placement,
                                &title,
                                encryption_off,
                            ) {
                                Ok(child) => {
                                    println!("Handed-off window \"{title}\" opened");
                                    emit(DeskEvent::WindowReceived {
                                        title: child.title.clone(),
                                    });
                                    viewer = Some(child);
                                }
                                Err(e) => {
                                    eprintln!("Could not open the handed-off window: {e}");
                                    emit(DeskEvent::Error(format!(
                                        "Could not open the handed-off window: {e}"
                                    )));
                                }
                            }
                        }
                        DeskMessage::WindowReturn { .. } => {
                            if let Some(mut child) = viewer.take() {
                                let title = child.title.clone();
                                child.stop();
                                emit(DeskEvent::WindowReturned { title });
                            }
                        }
                        DeskMessage::Input(event) => {
                            if !input.emulation_active.load(Ordering::Acquire) {
                                continue;
                            }
                            match input.emulator.apply(event) {
                                Ok(()) => {
                                    if blocked_by_secure_desktop {
                                        blocked_by_secure_desktop = false;
                                        eprintln!("Remote input works again");
                                    }
                                }
                                Err(e) => {
                                    // Release held keys/buttons and clear the tracked cursor so
                                    // motion resumes from the real pointer afterwards.
                                    input.emulator.release_all();
                                    if blocked_by_secure_desktop {
                                        // Already blocked by the secure desktop. If it closed
                                        // between the failed SendInput and this check, keep
                                        // control; a block that remains sends Leave when the
                                        // next event fails too.
                                        blocked_by_secure_desktop = secure_desktop_active();
                                        continue;
                                    }
                                    if secure_desktop_active() {
                                        // A UAC prompt or the lock screen ignores injected
                                        // input. Keep control so the pointer and keyboard come
                                        // back when the prompt closes.
                                        blocked_by_secure_desktop = true;
                                        eprintln!(
                                            "Remote input is blocked while the secure desktop is open (a UAC prompt or the lock screen). Control is kept; input resumes when it closes. Ctrl+Alt+Q on the sharing PC ends control."
                                        );
                                    } else {
                                        // An elevated window in front (UIPI) or another block:
                                        // give control back so the pointer does not stay frozen.
                                        input.emulation_active.store(false, Ordering::Release);
                                        eprintln!("Remote input could not be injected: {e}");
                                        if let Err(e) = send_desk(conn, &DeskMessage::Leave) {
                                            failed = Some(e);
                                            break;
                                        }
                                        emit(DeskEvent::ControlReturned);
                                    }
                                }
                            }
                        }
                        DeskMessage::Ping => {
                            if let Err(e) = send_desk(conn, &DeskMessage::Pong) {
                                failed = Some(e);
                                break;
                            }
                        }
                        DeskMessage::Pong => {}
                        DeskMessage::Version { app } => check_peer_version(&app),
                        DeskMessage::Clipboard { text } => clipboard.receive(&text),
                        // AudioFormat is always 16-bit PCM: decode rejects other formats.
                        DeskMessage::AudioFormat {
                            sample_rate,
                            channels,
                            bits: _,
                        } => {
                            if audio && input.emulation_active.load(Ordering::Acquire) {
                                player = None;
                                match AudioPlayer::open(sample_rate, channels) {
                                    Ok(opened) => {
                                        println!(
                                            "System audio from the sharing PC: {sample_rate} Hz, {channels} channel(s)"
                                        );
                                        player = Some(opened);
                                    }
                                    Err(e) => {
                                        log::warn!("desk system audio playback unavailable: {e}")
                                    }
                                }
                            }
                        }
                        DeskMessage::AudioChunk { data } => {
                            let playback_ended = match player.as_mut() {
                                Some(opened) if opened.is_open() => {
                                    opened.push(&data);
                                    false
                                }
                                Some(_) => true,
                                None => false,
                            };
                            if playback_ended {
                                log::warn!("desk system audio playback ended");
                                player = None;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    failed = Some(format!("desk link lost: {e}"));
                    break;
                }
            }
        }
        if let Some(e) = failed {
            break Err(e);
        }
        while let Ok(event) = hook.events.try_recv() {
            if let HookEvent::Return {
                foreground,
                left_down,
            } = event
            {
                // The hook already cleared the emulation flag.
                let mut returned = None;
                if let Some(child) = viewer.as_mut() {
                    let foreground_pid = if foreground != 0 {
                        let hwnd = hwnd_from(foreground);
                        // SAFETY: only inspects the foreground window handle reported by the hook.
                        unsafe {
                            if IsWindow(Some(hwnd)).as_bool() {
                                process_id(hwnd)
                            } else {
                                0
                            }
                        }
                    } else {
                        0
                    };
                    if left_down && foreground_pid == child.pid {
                        returned = Some((
                            child.title.clone(),
                            vertical_fraction(&current_displays(), cursor_position()),
                        ));
                    }
                }
                if let Some((title, y)) = returned {
                    if let Err(e) = send_desk(conn, &DeskMessage::WindowReturn { y }) {
                        break 'session Err(e);
                    }
                    if let Some(mut child) = viewer.take() {
                        child.stop();
                    }
                    emit(DeskEvent::WindowReturned { title });
                }
                input.emulator.release_all();
                if let Err(e) = send_desk(conn, &DeskMessage::Leave) {
                    break 'session Err(e);
                }
                emit(DeskEvent::ControlReturned);
            }
        }
        if HOOK_EVENTS_LOST.swap(false, Ordering::AcqRel)
            && input.emulation_active.swap(false, Ordering::AcqRel)
        {
            // A hook event was dropped because this loop fell behind (a missed Return): stop
            // injecting and give control back instead of leaving the pointer locked here.
            input.emulator.release_all();
            if let Err(e) = send_desk(conn, &DeskMessage::Leave) {
                break Err(e);
            }
            emit(DeskEvent::ControlReturned);
        }
        if let Some(child) = viewer.as_mut()
            && child.has_exited()
        {
            viewer = None;
        }
        // Audio only plays while this PC has control.
        if player.is_some() && !input.emulation_active.load(Ordering::Acquire) {
            player = None;
        }
        // Text copied on this PC goes to the sharing PC.
        if let Err(e) = clipboard.send_local(conn, Instant::now()) {
            break Err(e);
        }
        let now = Instant::now();
        if liveness.keepalive_due(now) {
            if let Err(e) = send_desk(conn, &DeskMessage::Ping) {
                break Err(e);
            }
            liveness.mark_sent(now);
            if liveness.peer_dead(now) {
                break Err("the sharing PC stopped responding".into());
            }
        } else if liveness.peer_dead(now) {
            break Err("the sharing PC stopped responding".into());
        }
    };
    drop(viewer);
    drop(input);
    drop(hook);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::{MAX_CLIPBOARD_LEN, RETURN_INSET};

    #[test]
    fn desk_address_parsing() {
        assert_eq!(
            parse_desk_address("192.168.1.20").unwrap(),
            ("192.168.1.20".to_owned(), DESK_DEFAULT_PORT)
        );
        assert_eq!(
            parse_desk_address(" 192.168.1.20:5000 ").unwrap(),
            ("192.168.1.20".to_owned(), 5000)
        );
        assert_eq!(
            parse_desk_address("desk.local:4261").unwrap(),
            ("desk.local".to_owned(), 4261)
        );
        assert_eq!(
            parse_desk_address("[fe80::1]:4260").unwrap(),
            ("fe80::1".to_owned(), 4260)
        );
        assert_eq!(
            parse_desk_address("fe80::1").unwrap(),
            ("fe80::1".to_owned(), DESK_DEFAULT_PORT)
        );
        assert!(parse_desk_address("").is_err());
        assert!(parse_desk_address("host:0").is_err());
        assert!(parse_desk_address("host:notaport").is_err());
        assert_eq!(format_host_port("fe80::1", 4260), "[fe80::1]:4260");
        assert_eq!(format_host_port("pc", 4260), "pc:4260");
    }

    #[test]
    fn empty_window_candidate_is_not_handoffable() {
        assert!(
            !WindowCandidate {
                hwnd: 0,
                point: (0, 0),
            }
            .handoffable()
        );
    }

    #[test]
    fn point_packing_round_trips() {
        for point in [(0, 0), (1919, 1079), (-1920, -300), (i32::MIN, i32::MAX)] {
            assert_eq!(unpack_point(pack_point(point)), point);
        }
    }

    #[test]
    fn titles_are_sanitized_for_the_protocol() {
        assert_eq!(safe_text("  Notes\n", MAX_TITLE_LEN, "Window"), "Notes");
        assert_eq!(safe_text("", MAX_TITLE_LEN, "Window"), "Window");
        assert_eq!(safe_text("\u{7}", MAX_TITLE_LEN, "Window"), "Window");
        let long = "æ".repeat(MAX_TITLE_LEN);
        let cleaned = safe_text(&long, MAX_TITLE_LEN, "Window");
        assert!(cleaned.len() <= MAX_TITLE_LEN);
        assert!(cleaned.chars().all(|c| c == 'æ'));
    }

    #[test]
    fn return_inset_is_used_by_release() {
        let displays = [DisplayRect::new(0, 0, 1920, 1080)];
        let entry = clamp_to_display(&displays, (1920, 540));
        assert_eq!(
            return_point(&displays, entry, Edge::Right),
            (1920 - 1 - RETURN_INSET, 540)
        );
    }

    struct StopOnDrop(Arc<AtomicBool>);

    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    /// Real encrypted desk link over loopback: greeting, clipboard text both ways (with echo
    /// suppression), keepalive and clean stop, using a simulated clipboard. No physical mouse
    /// or keyboard input is generated or required, and the real clipboard is never touched.
    #[test]
    fn loopback_link_greets_and_stops() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        let port = free_port().expect("free port");
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_guard = StopOnDrop(Arc::clone(&stop));
        let events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let host_events = Arc::clone(&events);
        let host_stop = Arc::clone(&stop);
        let fake_clip = Arc::new(FakeClipboard::default());
        // Existing clipboard content before the session starts must not be sent.
        fake_clip.copy_text("gammelt");
        let host_clip = Arc::clone(&fake_clip);
        let host_thread = thread::spawn(move || {
            run_desk_host_with(
                DeskHostOptions {
                    bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    edge: Edge::Right,
                    code: Some(CODE.into()),
                    name: Some("Test PC".into()),
                    approval: None,
                    ..DeskHostOptions::default()
                },
                host_stop,
                Box::new(move |event| {
                    host_events.lock().unwrap().push(event);
                }),
                host_clip.as_ref(),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, DeskEvent::Listening { .. }))
            {
                break;
            }
            assert!(Instant::now() < deadline, "host did not start listening");
            thread::sleep(Duration::from_millis(10));
        }
        let psk = psk_from_code(CODE).expect("psk");
        let stream = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
            .expect("connect");
        let mut conn = SecureConnection::connect(stream, &psk).expect("handshake");
        send_desk(
            &mut conn,
            &DeskMessage::Hello {
                version: DESK_PROTOCOL_VERSION,
                name: "Test Client".into(),
            },
        )
        .expect("send hello");
        let mut received = Vec::new();
        let welcome = loop {
            match conn.poll_recv().expect("poll") {
                Some(bytes) => {
                    received.push(DeskMessage::decode(&bytes).expect("decode"));
                    break received.pop().unwrap();
                }
                None => assert!(Instant::now() < deadline, "no welcome arrived"),
            }
        };
        assert_eq!(
            welcome,
            DeskMessage::Welcome {
                version: DESK_PROTOCOL_VERSION,
                edge: Edge::Right,
                name: "Test PC".into(),
            }
        );
        // The sharing PC sends its app version right after Welcome.
        let version = loop {
            match conn.poll_recv().expect("poll") {
                Some(bytes) => break DeskMessage::decode(&bytes).expect("decode"),
                None => assert!(Instant::now() < deadline, "no version arrived"),
            }
        };
        assert_eq!(
            version,
            DeskMessage::Version {
                app: env!("CARGO_PKG_VERSION").to_owned(),
            }
        );
        // Leave is accepted and a keepalive is answered.
        send_desk(&mut conn, &DeskMessage::Leave).expect("leave");
        send_desk(&mut conn, &DeskMessage::Ping).expect("ping");
        let reply = loop {
            match conn.poll_recv().expect("poll") {
                Some(bytes) => break DeskMessage::decode(&bytes).expect("decode"),
                None => assert!(Instant::now() < deadline, "no pong arrived"),
            }
        };
        assert_eq!(reply, DeskMessage::Pong);
        // A new local copy on the sharing PC arrives as one Clipboard message.
        fake_clip.copy_text("Hej fra værten\nlinje 2 🎉");
        let clipboard_deadline = Instant::now() + Duration::from_secs(5);
        let copied = loop {
            match conn.poll_recv().expect("poll") {
                Some(bytes) => {
                    let message = DeskMessage::decode(&bytes).expect("decode");
                    if matches!(message, DeskMessage::Clipboard { .. }) {
                        break message;
                    }
                }
                None => assert!(
                    Instant::now() < clipboard_deadline,
                    "no clipboard message arrived"
                ),
            }
        };
        assert_eq!(
            copied,
            DeskMessage::Clipboard {
                text: "Hej fra værten\nlinje 2 🎉".into()
            }
        );
        // Text copied on the other PC is put on the sharing PC's clipboard and not echoed back.
        send_desk(
            &mut conn,
            &DeskMessage::Clipboard {
                text: "fra klienten".into(),
            },
        )
        .expect("send clipboard");
        let write_deadline = Instant::now() + Duration::from_secs(5);
        while fake_clip.text().as_deref() != Some("fra klienten") {
            assert!(
                Instant::now() < write_deadline,
                "the sharing PC did not write the clipboard"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let echo_until = Instant::now() + Duration::from_millis(700);
        while Instant::now() < echo_until {
            if let Some(bytes) = conn.poll_recv().expect("poll") {
                let message = DeskMessage::decode(&bytes).expect("decode");
                assert!(
                    !matches!(message, DeskMessage::Clipboard { .. }),
                    "clipboard text was echoed back: {message:?}"
                );
            }
        }
        stop.store(true, Ordering::Release);
        drop(conn);
        let result = host_thread.join().expect("host thread");
        assert!(result.is_ok(), "host failed: {result:?}");
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            DeskEvent::Connected { name, .. } if name == "Test Client"
        )));
        assert!(events.contains(&DeskEvent::Stopped));
        // Control never entered the client, so no control events may appear.
        assert!(!events.contains(&DeskEvent::ControlEntered));
    }

    /// A wrong pairing code must never get past the encrypted handshake.
    #[test]
    fn loopback_wrong_code_is_rejected() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        const WRONG: &str = "BBBB-BBBB-BBBB-BBBB-BBBB-BBBB";
        let port = free_port().expect("free port");
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_guard = StopOnDrop(Arc::clone(&stop));
        let events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let host_events = Arc::clone(&events);
        let host_stop = Arc::clone(&stop);
        let host_thread = thread::spawn(move || {
            run_desk_host_controlled(
                DeskHostOptions {
                    bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    edge: Edge::Left,
                    code: Some(CODE.into()),
                    name: None,
                    approval: None,
                    ..DeskHostOptions::default()
                },
                host_stop,
                Box::new(move |event| {
                    host_events.lock().unwrap().push(event);
                }),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, DeskEvent::Listening { .. }))
            {
                break;
            }
            assert!(Instant::now() < deadline, "host did not start listening");
            thread::sleep(Duration::from_millis(10));
        }
        let wrong_psk = psk_from_code(WRONG).expect("psk");
        let stream = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
            .expect("connect");
        assert!(SecureConnection::connect(stream, &wrong_psk).is_err());
        stop.store(true, Ordering::Release);
        let result = host_thread.join().expect("host thread");
        assert!(result.is_ok(), "host failed: {result:?}");
        let events = events.lock().unwrap();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DeskEvent::Connected { .. }))
        );
    }

    /// With approval on, the host shows a code, waits for the user's answer and greets a
    /// client with Welcome only after Approve. A Deny reaches the client as ApprovalDenied.
    #[test]
    fn loopback_link_waits_for_approval() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        let port = free_port().expect("free port");
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_guard = StopOnDrop(Arc::clone(&stop));
        let events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let approval = Arc::new(ApprovalCenter::new());
        let host_events = Arc::clone(&events);
        let host_stop = Arc::clone(&stop);
        let host_approval = Arc::clone(&approval);
        let fake_clip = Arc::new(FakeClipboard::default());
        let host_clip = Arc::clone(&fake_clip);
        let host_thread = thread::spawn(move || {
            run_desk_host_with(
                DeskHostOptions {
                    bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    edge: Edge::Right,
                    code: Some(CODE.into()),
                    name: Some("Test PC".into()),
                    approval: Some(host_approval),
                    ..DeskHostOptions::default()
                },
                host_stop,
                Box::new(move |event| {
                    host_events.lock().unwrap().push(event);
                }),
                host_clip.as_ref(),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, DeskEvent::Listening { .. }))
            {
                break;
            }
            assert!(Instant::now() < deadline, "host did not start listening");
            thread::sleep(Duration::from_millis(10));
        }
        let psk = psk_from_code(CODE).expect("psk");
        let connect = |name: &str| -> SecureConnection {
            let stream = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
                .expect("connect");
            let mut conn = SecureConnection::connect(stream, &psk).expect("handshake");
            send_desk(
                &mut conn,
                &DeskMessage::Hello {
                    version: DESK_PROTOCOL_VERSION,
                    name: name.into(),
                },
            )
            .expect("send hello");
            conn
        };
        let recv = |conn: &mut SecureConnection| -> DeskMessage {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                match conn.poll_recv().expect("poll") {
                    Some(bytes) => break DeskMessage::decode(&bytes).expect("decode"),
                    None => {
                        assert!(Instant::now() < until, "no message arrived");
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        };
        let wait_pending = || -> crate::approval::PendingApproval {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(pending) = approval.pending() {
                    return pending;
                }
                assert!(Instant::now() < until, "no approval prompt appeared");
                thread::sleep(Duration::from_millis(5));
            }
        };
        // First client is denied: the host showed the same code and sends ApprovalDenied.
        let mut denied = connect("Deny-PC");
        let DeskMessage::ApproveCode { code } = recv(&mut denied) else {
            panic!("expected ApproveCode first");
        };
        let pending = wait_pending();
        assert_eq!(pending.kind, ApprovalKind::Desk);
        assert_eq!(pending.name, "Deny-PC");
        assert_eq!(pending.code, code);
        assert!(approval.answer(pending.id, false));
        assert_eq!(recv(&mut denied), DeskMessage::ApprovalDenied);
        drop(denied);
        // Second client is approved: Welcome follows and the session runs as usual.
        let mut allowed = connect("Allow-PC");
        let DeskMessage::ApproveCode { code } = recv(&mut allowed) else {
            panic!("expected ApproveCode first");
        };
        let pending = wait_pending();
        assert_eq!(pending.name, "Allow-PC");
        assert_eq!(pending.code, code);
        assert!(approval.answer(pending.id, true));
        assert_eq!(
            recv(&mut allowed),
            DeskMessage::Welcome {
                version: DESK_PROTOCOL_VERSION,
                edge: Edge::Right,
                name: "Test PC".into(),
            }
        );
        send_desk(&mut allowed, &DeskMessage::Leave).expect("leave");
        stop.store(true, Ordering::Release);
        drop(allowed);
        let result = host_thread.join().expect("host thread");
        assert!(result.is_ok(), "host failed: {result:?}");
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            DeskEvent::Connected { name, .. } if name == "Allow-PC"
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            DeskEvent::Connected { name, .. } if name == "Deny-PC"
        )));
    }

    /// A PC without a saved code pairs on first contact: both sides share the confirmation code
    /// from the handshake, and after approval the host sends its pairing code before Welcome.
    #[test]
    fn loopback_first_contact_pairing_receives_host_code() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        let port = free_port().expect("free port");
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_guard = StopOnDrop(Arc::clone(&stop));
        let events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let approval = Arc::new(ApprovalCenter::new());
        let host_events = Arc::clone(&events);
        let host_stop = Arc::clone(&stop);
        let host_approval = Arc::clone(&approval);
        let fake_clip = Arc::new(FakeClipboard::default());
        let host_clip = Arc::clone(&fake_clip);
        let host_thread = thread::spawn(move || {
            run_desk_host_with(
                DeskHostOptions {
                    bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    edge: Edge::Right,
                    code: Some(CODE.into()),
                    name: Some("Test PC".into()),
                    approval: Some(host_approval),
                    ..DeskHostOptions::default()
                },
                host_stop,
                Box::new(move |event| {
                    host_events.lock().unwrap().push(event);
                }),
                host_clip.as_ref(),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, DeskEvent::Listening { .. }))
            {
                break;
            }
            assert!(Instant::now() < deadline, "host did not start listening");
            thread::sleep(Duration::from_millis(10));
        }
        let stream = TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
            .expect("connect");
        let mut conn = SecureConnection::connect_pairing(stream).expect("pairing handshake");
        assert!(conn.pairing());
        let expected = conn.confirmation_code().to_string();
        send_desk(
            &mut conn,
            &DeskMessage::Hello {
                version: DESK_PROTOCOL_VERSION,
                name: "New-PC".into(),
            },
        )
        .expect("send hello");
        let recv = |conn: &mut SecureConnection| -> DeskMessage {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                match conn.poll_recv().expect("poll") {
                    Some(bytes) => break DeskMessage::decode(&bytes).expect("decode"),
                    None => {
                        assert!(Instant::now() < until, "no message arrived");
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        };
        let DeskMessage::ApproveCode { code } = recv(&mut conn) else {
            panic!("expected ApproveCode first");
        };
        assert_eq!(code, expected);
        let pending = loop {
            if let Some(pending) = approval.pending() {
                break pending;
            }
            assert!(Instant::now() < deadline, "no approval prompt appeared");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(pending.code, expected);
        assert!(approval.answer(pending.id, true));
        assert_eq!(recv(&mut conn), DeskMessage::Paired { code: CODE.into() });
        assert_eq!(
            recv(&mut conn),
            DeskMessage::Welcome {
                version: DESK_PROTOCOL_VERSION,
                edge: Edge::Right,
                name: "Test PC".into(),
            }
        );
        assert!(matches!(recv(&mut conn), DeskMessage::Version { .. }));
        send_desk(&mut conn, &DeskMessage::Leave).expect("leave");
        stop.store(true, Ordering::Release);
        drop(conn);
        let result = host_thread.join().expect("host thread");
        assert!(result.is_ok(), "host failed: {result:?}");
        let events = events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            DeskEvent::Connected { name, .. } if name == "New-PC"
        )));
    }

    /// Simulated clipboard for one "PC" in clipboard sync tests; never touches the real one.
    #[derive(Default)]
    struct FakeClipboard {
        state: std::sync::Mutex<FakeState>,
    }

    #[derive(Default)]
    struct FakeState {
        seq: u32,
        text: Option<String>,
        busy: bool,
    }

    impl FakeClipboard {
        fn copy_text(&self, text: &str) {
            let mut state = self.state.lock().unwrap();
            state.seq += 1;
            state.text = Some(text.to_owned());
        }

        fn copy_non_text(&self) {
            let mut state = self.state.lock().unwrap();
            state.seq += 1;
            state.text = None;
        }

        fn text(&self) -> Option<String> {
            self.state.lock().unwrap().text.clone()
        }

        fn set_busy(&self, busy: bool) {
            self.state.lock().unwrap().busy = busy;
        }
    }

    impl ClipboardIo for FakeClipboard {
        fn sequence(&self) -> u32 {
            self.state.lock().unwrap().seq
        }

        fn read(&self) -> ClipboardRead {
            let state = self.state.lock().unwrap();
            if state.busy {
                return ClipboardRead::Busy;
            }
            match &state.text {
                Some(text) if text.len() <= MAX_CLIPBOARD_LEN => ClipboardRead::Text(text.clone()),
                _ => ClipboardRead::NoText,
            }
        }

        fn write(&self, text: &str) -> bool {
            let mut state = self.state.lock().unwrap();
            if state.busy {
                return false;
            }
            state.seq += 1;
            state.text = Some(text.to_owned());
            true
        }
    }

    #[test]
    fn clipboard_sync_moves_text_both_ways_without_echo() {
        let a_clip = FakeClipboard::default();
        let b_clip = FakeClipboard::default();
        // Old clipboard content at connect time is not sent.
        a_clip.copy_text("gammelt");
        b_clip.copy_text("old");
        let mut a = ClipboardSync::start(&a_clip);
        let mut b = ClipboardSync::start(&b_clip);
        let t0 = Instant::now();
        let tick = |n: u32| t0 + Duration::from_millis(u64::from(n) * 250);
        assert_eq!(a.poll(tick(0)), None);
        assert_eq!(b.poll(tick(0)), None);
        // A copies: A sends once, B writes it, neither side echoes it back.
        a_clip.copy_text("Hej fra A\nlinje 2 🎉");
        let sent = a.poll(tick(1)).expect("A sends its copy");
        assert!(b.apply_remote(&sent));
        assert_eq!(b_clip.text().as_deref(), Some("Hej fra A\nlinje 2 🎉"));
        assert_eq!(b.poll(tick(2)), None);
        assert_eq!(a.poll(tick(2)), None);
        assert_eq!(b.poll(tick(4)), None);
        assert_eq!(a.poll(tick(4)), None);
        // B copies: B sends once, A writes it, no echo.
        b_clip.copy_text("Svar fra B");
        let sent = b.poll(tick(5)).expect("B sends its copy");
        assert!(a.apply_remote(&sent));
        assert_eq!(a_clip.text().as_deref(), Some("Svar fra B"));
        assert_eq!(a.poll(tick(6)), None);
        assert_eq!(b.poll(tick(6)), None);
        // Copying an image (no text) is ignored, and the same text copied again is sent again.
        b_clip.copy_non_text();
        assert_eq!(b.poll(tick(8)), None);
        b_clip.copy_text("Svar fra B");
        assert_eq!(b.poll(tick(9)).as_deref(), Some("Svar fra B"));
        // Polling respects the interval: an immediate second poll does not send.
        b_clip.copy_text("ny");
        assert_eq!(b.poll(tick(9) + Duration::from_millis(50)), None);
        assert_eq!(b.poll(tick(10)).as_deref(), Some("ny"));
        // A busy clipboard is retried at the next poll and sends the copy then.
        b_clip.set_busy(true);
        b_clip.copy_text("igen");
        assert_eq!(b.poll(tick(11)), None);
        b_clip.set_busy(false);
        assert_eq!(b.poll(tick(12)).as_deref(), Some("igen"));
        // A failed remote write reports false and leaves no phantom local copy to send.
        a_clip.set_busy(true);
        assert!(!a.apply_remote("tabt"));
        a_clip.set_busy(false);
        assert_eq!(a.poll(tick(13)), None);
    }

    #[test]
    fn paired_desk_client_saves_a_streaming_address_not_the_desk_port() {
        let address = viewer_profile_address("192.0.2.55");
        assert_eq!(address, "192.0.2.55:4252");
        assert!(!address.ends_with(":4260"));
    }

    #[test]
    fn handoff_stream_hides_the_cursor_and_uses_the_desk_stream_settings() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        let video = Arc::new(Mutex::new(DeskVideo {
            fps: 60,
            bitrate_bps: 16_000_000,
            max_width: 2560,
            max_height: 1440,
            software: true,
        }));
        let desk = DeskHostOptions {
            video: Arc::clone(&video),
            ..DeskHostOptions::default()
        };
        let options = handoff_host_options(&desk, IpAddr::V4(Ipv4Addr::LOCALHOST), 4261, CODE);
        assert!(
            !options.cursor,
            "a captured cursor lags behind the viewer's"
        );
        assert!(options.input);
        assert!(options.once);
        assert!(options.software);
        assert_eq!(
            (
                options.fps,
                options.bitrate_bps,
                options.max_width,
                options.max_height
            ),
            (60, 16_000_000, 2560, 1440)
        );
        assert_eq!(options.code.as_deref(), Some(CODE));
        assert_eq!(options.port, 4261);
        assert_eq!(options.bind, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(options.validate().is_ok());
        let defaults = handoff_host_options(
            &DeskHostOptions::default(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            4261,
            CODE,
        );
        assert_eq!(
            (
                defaults.fps,
                defaults.bitrate_bps,
                defaults.max_width,
                defaults.max_height
            ),
            (30, 8_000_000, 1920, 1080)
        );
        assert_eq!(defaults.bind, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert!(!defaults.cursor);
        // Settings changed while Share input runs apply to the next handoff.
        *video.lock().unwrap() = DeskVideo {
            fps: 24,
            bitrate_bps: 4_000_000,
            max_width: 1280,
            max_height: 720,
            software: false,
        };
        let updated = handoff_host_options(&desk, IpAddr::V4(Ipv4Addr::LOCALHOST), 4261, CODE);
        assert_eq!(
            (
                updated.fps,
                updated.bitrate_bps,
                updated.max_width,
                updated.max_height,
                updated.software
            ),
            (24, 4_000_000, 1280, 720, false)
        );
    }

    /// With different encryption settings the client stops with the mismatch reason and does
    /// not retry in a loop, even when reconnect is on.
    #[test]
    fn loopback_encryption_mismatch_stops_without_retry() {
        const CODE: &str = "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA";
        let port = free_port().expect("free port");
        let stop = Arc::new(AtomicBool::new(false));
        let _stop_guard = StopOnDrop(Arc::clone(&stop));
        let host_events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let host_events_thread = Arc::clone(&host_events);
        let host_stop = Arc::clone(&stop);
        let host_thread = thread::spawn(move || {
            run_desk_host_controlled(
                DeskHostOptions {
                    bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    port,
                    edge: Edge::Left,
                    code: Some(CODE.into()),
                    name: None,
                    approval: None,
                    encryption: true,
                    ..DeskHostOptions::default()
                },
                host_stop,
                Box::new(move |event| {
                    host_events_thread.lock().unwrap().push(event);
                }),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if host_events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, DeskEvent::Listening { .. }))
            {
                break;
            }
            assert!(Instant::now() < deadline, "host did not start listening");
            thread::sleep(Duration::from_millis(10));
        }
        let client_events: Arc<std::sync::Mutex<Vec<DeskEvent>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let client_events_thread = Arc::clone(&client_events);
        let client_stop = Arc::clone(&stop);
        let options = DeskClientOptions {
            address: format!("127.0.0.1:{port}"),
            code: Some(CODE.into()),
            reconnect: true,
            name: None,
            encryption: false,
            audio: false,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let client_thread = thread::spawn(move || {
            let result = run_desk_client_controlled(
                options,
                client_stop,
                Box::new(move |event| {
                    client_events_thread.lock().unwrap().push(event);
                }),
            );
            let _ = tx.send(result);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the client must stop on a mismatch instead of retrying");
        client_thread.join().expect("client thread");
        let error = result.expect_err("a mismatch must be an error");
        assert!(
            error.contains("encryption settings do not match"),
            "{error}"
        );
        {
            let events = client_events.lock().unwrap();
            assert!(events.iter().any(|event| matches!(
                event,
                DeskEvent::Error(message) if message.contains("encryption settings do not match")
            )));
            assert!(!events.iter().any(|event| matches!(
                event,
                DeskEvent::Connected { .. } | DeskEvent::Disconnected
            )));
        }
        stop.store(true, Ordering::Release);
        let host_result = host_thread.join().expect("host thread");
        assert!(host_result.is_ok(), "host failed: {host_result:?}");
        let events = host_events.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            DeskEvent::Error(message) if message.contains("was rejected")
                && message.contains("encryption settings do not match")
        )));
    }
}
