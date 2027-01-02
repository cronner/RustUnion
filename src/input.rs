//! Remote input: the viewer-to-host event queue, key and pointer mapping, and host-side
//! injection with `SendInput`.
//!
//! The viewer sends normalized pointer coordinates (0..=65535 inside the video), mouse buttons,
//! wheel notches and Windows set-1 scan codes. The host maps pointer coordinates onto the screen
//! area of the captured monitor or window, injects the events into the Windows desktop, and keeps
//! track of pressed keys and buttons so they can be released on `InputReset` or when the viewer
//! disconnects. `--record-input` writes the same events to a file instead of injecting them.

use std::collections::{BTreeSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use winit::event::MouseScrollDelta;
use winit::keyboard::KeyCode;

use crate::protocol::{Message, MouseButton};
use crate::winutil::fit_rect;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyExW, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE,
    ShowWindow, XBUTTON1, XBUTTON2,
};
use windows::core::BOOL;

/// Maximum actions kept while a connection is slow; pointer moves coalesce so this is generous.
const MAX_QUEUED_ACTIONS: usize = 1024;

/// One local input action on its way to the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    /// Pointer moved to a normalized position in the video.
    Move { x: u16, y: u16 },
    /// Mouse button pressed or released at a normalized position.
    Button {
        x: u16,
        y: u16,
        button: MouseButton,
        pressed: bool,
    },
    /// Wheel scroll at a normalized position.
    Scroll {
        x: u16,
        y: u16,
        horizontal: i16,
        vertical: i16,
    },
    /// Key pressed or released.
    Key { scancode: u16, pressed: bool },
    /// Release every key and button held on the host.
    Reset,
}

impl InputAction {
    /// Wire message for this action.
    pub fn to_message(&self) -> Message {
        match *self {
            InputAction::Move { x, y } => Message::PointerMove { x, y },
            InputAction::Button {
                x,
                y,
                button,
                pressed,
            } => Message::PointerButton {
                x,
                y,
                button,
                pressed,
            },
            InputAction::Scroll {
                x,
                y,
                horizontal,
                vertical,
            } => Message::PointerScroll {
                x,
                y,
                horizontal,
                vertical,
            },
            InputAction::Key { scancode, pressed } => Message::Key { scancode, pressed },
            InputAction::Reset => Message::InputReset,
        }
    }
}

/// Thread-safe queue between the viewer window thread and the connection thread.
#[derive(Default)]
pub struct InputQueue {
    actions: Mutex<VecDeque<InputAction>>,
}

impl InputQueue {
    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<InputAction>> {
        self.actions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds an action. Consecutive pointer moves keep only the newest one. The queue is bounded;
    /// if a stalled connection fills it, an old pointer move is dropped first, then the oldest
    /// press; releases and resets are kept as long as possible so no key or button stays down.
    pub fn push(&self, action: InputAction) {
        let mut actions = self.lock();
        if matches!(action, InputAction::Move { .. })
            && let Some(InputAction::Move { .. }) = actions.back_mut()
        {
            *actions.back_mut().expect("checked above") = action;
            return;
        }
        if actions.len() >= MAX_QUEUED_ACTIONS {
            let is_release = |queued: &InputAction| {
                matches!(
                    queued,
                    InputAction::Button { pressed: false, .. }
                        | InputAction::Key { pressed: false, .. }
                        | InputAction::Reset
                )
            };
            let drop_at = actions
                .iter()
                .position(|queued| matches!(queued, InputAction::Move { .. }))
                .or_else(|| actions.iter().position(|queued| !is_release(queued)))
                .unwrap_or(0);
            actions.remove(drop_at);
        }
        actions.push_back(action);
    }

    /// Removes the next action, if any.
    pub fn pop(&self) -> Option<InputAction> {
        self.lock().pop_front()
    }

    /// Drops all queued actions (used on disconnect and before a new session).
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Number of queued actions (tests and diagnostics).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

/// Converts a winit scroll event into Windows wheel units (120 per notch). Trackpad pixel deltas
/// accumulate in `accum` (40 pixels per notch) so small events are not lost.
pub fn wheel_delta(delta: MouseScrollDelta, accum: &mut (f64, f64)) -> Option<(i16, i16)> {
    let clamp = |value: f64| value.round().clamp(-32768.0, 32767.0) as i16;
    let (horizontal, vertical) = match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            (clamp(f64::from(x) * 120.0), clamp(f64::from(y) * 120.0))
        }
        MouseScrollDelta::PixelDelta(position) => {
            accum.0 += position.x;
            accum.1 += position.y;
            let steps_x = (accum.0 / 40.0).trunc();
            let steps_y = (accum.1 / 40.0).trunc();
            accum.0 -= steps_x * 40.0;
            accum.1 -= steps_y * 40.0;
            (clamp(steps_x * 120.0), clamp(steps_y * 120.0))
        }
    };
    (horizontal != 0 || vertical != 0).then_some((horizontal, vertical))
}

/// Maps a local window cursor position to normalized video coordinates. Returns `None` when the
/// cursor is outside the video (letterbox bars or outside the window). With `clamp`, positions
/// outside the video snap to its nearest edge, which keeps a drag going at the screen edge.
pub fn normalized_pointer(
    x: f64,
    y: f64,
    frame_w: u32,
    frame_h: u32,
    win_w: u32,
    win_h: u32,
    clamp: bool,
) -> Option<(u16, u16)> {
    let (ox, oy, dw, dh) = fit_rect(frame_w, frame_h, win_w, win_h);
    if dw == 0 || dh == 0 {
        return None;
    }
    let left = f64::from(ox);
    let top = f64::from(oy);
    let right = left + f64::from(dw);
    let bottom = top + f64::from(dh);
    if (x < left || x >= right || y < top || y >= bottom) && !clamp {
        return None;
    }
    let x = x.clamp(left, right - 1.0) - left;
    let y = y.clamp(top, bottom - 1.0) - top;
    let nx = if dw > 1 {
        (x / f64::from(dw - 1) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16
    } else {
        0
    };
    let ny = if dh > 1 {
        (y / f64::from(dh - 1) * 65535.0)
            .round()
            .clamp(0.0, 65535.0) as u16
    } else {
        0
    };
    Some((nx, ny))
}

/// Maps a physical winit key to a Windows set-1 scan code. Extended keys carry `0xE0` in the
/// high byte. Unmapped keys (media keys Windows handles differently, international keys, Pause)
/// return `None` and are not sent.
pub fn key_to_scancode(key: KeyCode) -> Option<u16> {
    let code = match key {
        KeyCode::Escape => 0x0001,
        KeyCode::Digit1 => 0x0002,
        KeyCode::Digit2 => 0x0003,
        KeyCode::Digit3 => 0x0004,
        KeyCode::Digit4 => 0x0005,
        KeyCode::Digit5 => 0x0006,
        KeyCode::Digit6 => 0x0007,
        KeyCode::Digit7 => 0x0008,
        KeyCode::Digit8 => 0x0009,
        KeyCode::Digit9 => 0x000A,
        KeyCode::Digit0 => 0x000B,
        KeyCode::Minus => 0x000C,
        KeyCode::Equal => 0x000D,
        KeyCode::Backspace => 0x000E,
        KeyCode::Tab => 0x000F,
        KeyCode::KeyQ => 0x0010,
        KeyCode::KeyW => 0x0011,
        KeyCode::KeyE => 0x0012,
        KeyCode::KeyR => 0x0013,
        KeyCode::KeyT => 0x0014,
        KeyCode::KeyY => 0x0015,
        KeyCode::KeyU => 0x0016,
        KeyCode::KeyI => 0x0017,
        KeyCode::KeyO => 0x0018,
        KeyCode::KeyP => 0x0019,
        KeyCode::BracketLeft => 0x001A,
        KeyCode::BracketRight => 0x001B,
        KeyCode::Enter => 0x001C,
        KeyCode::ControlLeft => 0x001D,
        KeyCode::KeyA => 0x001E,
        KeyCode::KeyS => 0x001F,
        KeyCode::KeyD => 0x0020,
        KeyCode::KeyF => 0x0021,
        KeyCode::KeyG => 0x0022,
        KeyCode::KeyH => 0x0023,
        KeyCode::KeyJ => 0x0024,
        KeyCode::KeyK => 0x0025,
        KeyCode::KeyL => 0x0026,
        KeyCode::Semicolon => 0x0027,
        KeyCode::Quote => 0x0028,
        KeyCode::Backquote => 0x0029,
        KeyCode::ShiftLeft => 0x002A,
        KeyCode::Backslash => 0x002B,
        KeyCode::KeyZ => 0x002C,
        KeyCode::KeyX => 0x002D,
        KeyCode::KeyC => 0x002E,
        KeyCode::KeyV => 0x002F,
        KeyCode::KeyB => 0x0030,
        KeyCode::KeyN => 0x0031,
        KeyCode::KeyM => 0x0032,
        KeyCode::Comma => 0x0033,
        KeyCode::Period => 0x0034,
        KeyCode::Slash => 0x0035,
        KeyCode::ShiftRight => 0x0036,
        KeyCode::NumpadMultiply => 0x0037,
        KeyCode::AltLeft => 0x0038,
        KeyCode::Space => 0x0039,
        KeyCode::CapsLock => 0x003A,
        KeyCode::F1 => 0x003B,
        KeyCode::F2 => 0x003C,
        KeyCode::F3 => 0x003D,
        KeyCode::F4 => 0x003E,
        KeyCode::F5 => 0x003F,
        KeyCode::F6 => 0x0040,
        KeyCode::F7 => 0x0041,
        KeyCode::F8 => 0x0042,
        KeyCode::F9 => 0x0043,
        KeyCode::F10 => 0x0044,
        KeyCode::NumLock => 0x0045,
        KeyCode::ScrollLock => 0x0046,
        KeyCode::Numpad7 => 0x0047,
        KeyCode::Numpad8 => 0x0048,
        KeyCode::Numpad9 => 0x0049,
        KeyCode::NumpadSubtract => 0x004A,
        KeyCode::Numpad4 => 0x004B,
        KeyCode::Numpad5 => 0x004C,
        KeyCode::Numpad6 => 0x004D,
        KeyCode::NumpadAdd => 0x004E,
        KeyCode::Numpad1 => 0x004F,
        KeyCode::Numpad2 => 0x0050,
        KeyCode::Numpad3 => 0x0051,
        KeyCode::Numpad0 => 0x0052,
        KeyCode::NumpadDecimal => 0x0053,
        KeyCode::IntlBackslash => 0x0056,
        KeyCode::F11 => 0x0057,
        KeyCode::F12 => 0x0058,
        KeyCode::NumpadEqual => 0x0059,
        KeyCode::F13 => 0x0064,
        KeyCode::F14 => 0x0065,
        KeyCode::F15 => 0x0066,
        KeyCode::F16 => 0x0067,
        KeyCode::F17 => 0x0068,
        KeyCode::F18 => 0x0069,
        KeyCode::F19 => 0x006A,
        KeyCode::F20 => 0x006B,
        KeyCode::F21 => 0x006C,
        KeyCode::F22 => 0x006D,
        KeyCode::F23 => 0x006E,
        KeyCode::F24 => 0x0076,
        KeyCode::PrintScreen => 0xE037,
        KeyCode::NumpadEnter => 0xE01C,
        KeyCode::ControlRight => 0xE01D,
        KeyCode::NumpadDivide => 0xE035,
        KeyCode::AltRight => 0xE038,
        KeyCode::Home => 0xE047,
        KeyCode::ArrowUp => 0xE048,
        KeyCode::PageUp => 0xE049,
        KeyCode::ArrowLeft => 0xE04B,
        KeyCode::ArrowRight => 0xE04D,
        KeyCode::End => 0xE04F,
        KeyCode::ArrowDown => 0xE050,
        KeyCode::PageDown => 0xE051,
        KeyCode::Insert => 0xE052,
        KeyCode::Delete => 0xE053,
        KeyCode::SuperLeft => 0xE05B,
        KeyCode::SuperRight => 0xE05C,
        KeyCode::ContextMenu => 0xE05D,
        KeyCode::MediaTrackPrevious => 0xE010,
        KeyCode::MediaTrackNext => 0xE019,
        KeyCode::AudioVolumeMute => 0xE020,
        KeyCode::MediaPlayPause => 0xE022,
        KeyCode::MediaStop => 0xE024,
        KeyCode::AudioVolumeDown => 0xE02E,
        KeyCode::AudioVolumeUp => 0xE030,
        KeyCode::BrowserHome => 0xE032,
        KeyCode::BrowserSearch => 0xE065,
        KeyCode::BrowserFavorites => 0xE066,
        KeyCode::BrowserRefresh => 0xE067,
        KeyCode::BrowserStop => 0xE068,
        KeyCode::BrowserForward => 0xE069,
        KeyCode::BrowserBack => 0xE06A,
        _ => return None,
    };
    Some(code)
}

/// Virtual key for `scancode` in `layout`. Returns 0 when the layout has no mapping.
fn virtual_key_for_layout(scancode: u16, layout: HKL) -> u16 {
    // SAFETY: MapVirtualKeyExW only reads the layout handle and translates one scan code.
    let mapped = unsafe { MapVirtualKeyExW(u32::from(scancode), MAPVK_VSC_TO_VK_EX, Some(layout)) };
    if mapped != 0 {
        return u16::try_from(mapped).unwrap_or(0);
    }
    if scancode > 0xff {
        // Some layouts only map the low byte of an extended key.
        // SAFETY: same call as above, with the low-byte form of the scan code.
        let low = unsafe {
            MapVirtualKeyExW(
                u32::from(scancode & 0x00ff),
                MAPVK_VSC_TO_VK_EX,
                Some(layout),
            )
        };
        return u16::try_from(low).unwrap_or(0);
    }
    0
}

/// Keyboard layout of the foreground window's thread, or of the calling thread when there is
/// no foreground window.
pub(crate) fn foreground_keyboard_layout() -> HKL {
    // SAFETY: these calls only read the foreground window, its thread id and that thread's
    // keyboard layout; null handles are checked and 0 selects the current thread.
    unsafe {
        let foreground = GetForegroundWindow();
        let thread = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        GetKeyboardLayout(thread)
    }
}

/// Keyboard event data for one set-1 scan code in `layout`.
///
/// Windows ignores `wVk` when `KEYEVENTF_SCANCODE` is set, so the event normally carries the
/// layout's virtual key in `wVk` without that flag (the scan code stays in `wScan`). The target
/// window then translates the virtual key with its own keyboard layout, so a Danish layout on
/// the receiving PC applies to remote input. Only when the layout has no virtual key for the
/// scan code does the event fall back to scan-code injection.
fn key_data(scancode: u16, layout: HKL, pressed: bool) -> KEYBDINPUT {
    let extended = scancode > 0xff;
    let vk = virtual_key_for_layout(scancode, layout);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !pressed {
        flags |= KEYEVENTF_KEYUP;
    }
    if vk == 0 {
        flags |= KEYEVENTF_SCANCODE;
    }
    KEYBDINPUT {
        wVk: VIRTUAL_KEY(vk),
        wScan: scancode & 0xff,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    }
}

/// Keyboard input for one set-1 scan code, using the foreground window's keyboard layout.
pub(crate) fn keyboard_input(scancode: u16, pressed: bool) -> INPUT {
    let ki = key_data(scancode, foreground_keyboard_layout(), pressed);
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// A rectangle on the Windows desktop in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

impl TargetRect {
    /// Maps normalized video coordinates to a desktop pixel inside this rectangle.
    pub fn map(&self, x: u16, y: u16) -> (i32, i32) {
        let w = i64::from(self.width.saturating_sub(1).max(0));
        let h = i64::from(self.height.saturating_sub(1).max(0));
        let px = i64::from(self.left) + (i64::from(x) * w + 32767) / 65535;
        let py = i64::from(self.top) + (i64::from(y) * h + 32767) / 65535;
        (px as i32, py as i32)
    }
}

/// Screen area that the host's video shows, used to place the host pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputTarget {
    /// A monitor by index in the capture backend's display list (`monitor:<n>`).
    Monitor(usize),
    /// A top-level window handle (`window:<hwnd>`).
    Window(isize),
    /// Unknown source id; remote input is ignored with a warning.
    Unsupported,
}

impl InputTarget {
    /// Parses a source id from `list` (`monitor:<n>` or `window:<hwnd>`).
    pub fn from_source_id(id: &str) -> Self {
        if let Some(rest) = id.strip_prefix("monitor:")
            && let Ok(index) = rest.parse::<usize>()
        {
            return InputTarget::Monitor(index);
        }
        if let Some(rest) = id.strip_prefix("window:")
            && let Ok(hwnd) = rest.parse::<isize>()
            && hwnd != 0
        {
            return InputTarget::Window(hwnd);
        }
        InputTarget::Unsupported
    }
}

thread_local! {
    static DPI_AWARE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The capture thread and the input thread must use physical pixels; make this thread
/// per-monitor DPI aware once.
pub(crate) fn ensure_dpi_awareness() {
    DPI_AWARE.with(|flag| {
        if !flag.replace(true) {
            // SAFETY: plain Win32 call with a constant argument that only changes the calling
            // thread's DPI awareness, matching the capture backend.
            unsafe {
                let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
        }
    });
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the pointer to the `Vec<TargetRect>` owned by `monitor_rects` for the
    // duration of `EnumDisplayMonitors`.
    let rects = unsafe { &mut *(data.0 as *mut Vec<TargetRect>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `monitor` is a valid handle from EnumDisplayMonitors and `info` is initialized with
    // its size field set.
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let r = info.rcMonitor;
        if r.right > r.left && r.bottom > r.top {
            rects.push(TargetRect {
                left: r.left,
                top: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
            });
        }
    }
    BOOL(1)
}

/// Monitor rectangles in Windows enumeration order. `monitor:<n>` follows the capture backend's
/// display list, which is built from the same enumeration.
pub fn monitor_rects() -> Vec<TargetRect> {
    ensure_dpi_awareness();
    let mut rects: Vec<TargetRect> = Vec::new();
    // SAFETY: the pointer in LPARAM stays valid until EnumDisplayMonitors returns, and the
    // callback only appends to it.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut rects as *mut Vec<TargetRect> as isize),
        );
    }
    rects
}

fn window_rect(hwnd: isize) -> Option<TargetRect> {
    ensure_dpi_awareness();
    let mut rect = RECT::default();
    // The extended frame bounds exclude the invisible DWM resize borders, so they match the
    // visible window frame (title bar included) that the capture shows.
    // SAFETY: DwmGetWindowAttribute writes one RECT into `rect`; the size matches RECT.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() || rect.right <= rect.left || rect.bottom <= rect.top {
        rect = RECT::default();
        // SAFETY: `hwnd` came from a capture source; GetWindowRect only writes into `rect`.
        unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut rect).ok()? };
    }
    (rect.right > rect.left && rect.bottom > rect.top).then(|| TargetRect {
        left: rect.left,
        top: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    })
}

/// True when remote input should first bring the shared window to the foreground: only for a
/// window target that is not the foreground window already.
fn activation_needed(target: InputTarget, foreground: isize) -> bool {
    matches!(target, InputTarget::Window(hwnd) if hwnd != foreground)
}

/// Counters for remote input handled during one host session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputStats {
    /// Pointer moves received.
    pub moves: u64,
    /// Mouse button presses and releases received.
    pub buttons: u64,
    /// Wheel events received.
    pub scrolls: u64,
    /// Key presses and releases received.
    pub keys: u64,
    /// Reset requests received.
    pub resets: u64,
    /// `SendInput` calls that injected fewer events than sent (or nothing).
    pub failed: u64,
}

impl InputStats {
    /// Total number of input messages handled (without failed injections).
    pub fn total(&self) -> u64 {
        self.moves + self.buttons + self.scrolls + self.keys + self.resets
    }

    /// One-line summary for the host session log.
    pub fn summary(&self) -> String {
        let mut line = format!(
            "{} moves, {} buttons, {} scrolls, {} keys, {} resets",
            self.moves, self.buttons, self.scrolls, self.keys, self.resets
        );
        if self.failed > 0 {
            line.push_str(&format!(", {} injection failures", self.failed));
        }
        line
    }
}

/// How the host handles remote input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputMode {
    /// Inject events into the Windows desktop with `SendInput`.
    Inject,
    /// Append a readable line per event to this file instead of injecting anything.
    Record(PathBuf),
}

struct Recorder {
    file: File,
}

impl Recorder {
    fn log(&mut self, line: &str) {
        let _ = writeln!(self.file, "{line}");
        let _ = self.file.flush();
    }
}

/// Maps normalized video coordinates to absolute Windows mouse coordinates across the virtual
/// desktop (`vx, vy, vw, vh` from `GetSystemMetrics`).
pub fn normalized_to_desktop(x: i32, y: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let scale = |value: i32, origin: i32, extent: i32| -> i32 {
        if extent <= 1 {
            return 0;
        }
        let numerator = i64::from(value - origin) * 65535 + i64::from(extent - 1) / 2;
        (numerator / i64::from(extent - 1)).clamp(0, 65535) as i32
    };
    (scale(x, vx, vw), scale(y, vy, vh))
}

/// `MOUSEINPUT` that places the pointer at `cursor` (normalized video coordinates) inside
/// `target_rect`. `None` when there is no rectangle to map to.
pub(crate) fn pointer_mouse_input(
    target_rect: Option<TargetRect>,
    cursor: (u16, u16),
) -> Option<MOUSEINPUT> {
    let rect = target_rect?;
    let (x, y) = rect.map(cursor.0, cursor.1);
    // SAFETY: GetSystemMetrics only reads system metrics.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let (dx, dy) = normalized_to_desktop(x, y, vx, vy, vw, vh);
    Some(MOUSEINPUT {
        dx,
        dy,
        mouseData: 0,
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        time: 0,
        dwExtraInfo: 0,
    })
}

/// `MOUSEINPUT` for one mouse button press or release at the current pointer position.
fn button_mouse_input(button: MouseButton, pressed: bool) -> MOUSEINPUT {
    let (flags, mouse_data) = match (button, pressed) {
        (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (MouseButton::Back, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
        (MouseButton::Back, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
        (MouseButton::Forward, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
        (MouseButton::Forward, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
    };
    MOUSEINPUT {
        dx: 0,
        dy: 0,
        mouseData: mouse_data,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    }
}

const fn empty_mouse_input() -> MOUSEINPUT {
    MOUSEINPUT {
        dx: 0,
        dy: 0,
        mouseData: 0,
        dwFlags: MOUSE_EVENT_FLAGS(0),
        time: 0,
        dwExtraInfo: 0,
    }
}

/// `MOUSEINPUT` events for one wheel message: vertical first, then horizontal when present.
/// Returns a stack array and the number of filled entries (no heap allocation).
fn wheel_mouse_inputs(horizontal: i16, vertical: i16) -> ([MOUSEINPUT; 2], usize) {
    let mut inputs = [empty_mouse_input(); 2];
    let mut len = 0usize;
    if vertical != 0 {
        inputs[len] = MOUSEINPUT {
            mouseData: i32::from(vertical) as u32,
            dwFlags: MOUSEEVENTF_WHEEL,
            ..empty_mouse_input()
        };
        len += 1;
    }
    if horizontal != 0 {
        inputs[len] = MOUSEINPUT {
            mouseData: i32::from(horizontal) as u32,
            dwFlags: MOUSEEVENTF_HWHEEL,
            ..empty_mouse_input()
        };
        len += 1;
    }
    (inputs, len)
}

/// Fills `out` with one `SendInput` batch: the pointer placement first (when known), then the
/// event inputs. `out` is cleared first and keeps its capacity between calls.
fn mouse_inputs_into(out: &mut Vec<INPUT>, pointer: Option<MOUSEINPUT>, events: &[MOUSEINPUT]) {
    out.clear();
    if let Some(mi) = pointer {
        out.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        });
    }
    for &mi in events {
        out.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        });
    }
}

/// Applies remote input for one host session.
pub struct InputHandler {
    mode: InputMode,
    target: InputTarget,
    /// Screen rectangle the video maps to. It is refreshed while no button is held and stays
    /// frozen during a drag, so moving the captured window does not feed back into the mapping.
    target_rect: Option<TargetRect>,
    held_keys: BTreeSet<u16>,
    held_buttons: BTreeSet<MouseButton>,
    cursor: (u16, u16),
    recorder: Option<Recorder>,
    stats: InputStats,
    failures_logged: u64,
    focus_failed_logged: bool,
    /// While set and in the future, `focus_target` skips the raise and its wait, so a window
    /// that cannot be brought forward does not stall every click with the full retry.
    focus_retry_after: Option<std::time::Instant>,
    /// Reusable `SendInput` buffer for mouse batches (keeps its capacity).
    mouse_inputs: Vec<INPUT>,
}

/// How long `focus_target` waits before it tries to raise a window that just failed to come
/// to the foreground again.
const FOCUS_RETRY_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(1);

impl InputHandler {
    /// Opens the session input handler. In record mode the file is created and appended to.
    pub fn new(target: InputTarget, mode: InputMode) -> Result<Self, String> {
        let recorder = match &mode {
            InputMode::Record(path) => Some(Recorder {
                file: OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| format!("could not open input log {}: {e}", path.display()))?,
            }),
            InputMode::Inject => None,
        };
        let target_rect = match (target, &mode) {
            (InputTarget::Monitor(index), InputMode::Inject) => {
                let rects = monitor_rects();
                rects.get(index).copied().or_else(|| {
                    log::warn!(
                        "remote input: monitor:{index} not found (Windows lists {} monitors); using the primary monitor",
                        rects.len()
                    );
                    rects.first().copied()
                })
            }
            (InputTarget::Window(hwnd), InputMode::Inject) => window_rect(hwnd),
            _ => None,
        };
        if target == InputTarget::Unsupported {
            log::warn!(
                "remote input: the selected source is not monitor:<n> or window:<hwnd>; remote input will be ignored"
            );
        }
        Ok(InputHandler {
            mode,
            target,
            target_rect,
            held_keys: BTreeSet::new(),
            held_buttons: BTreeSet::new(),
            cursor: (0, 0),
            recorder,
            stats: InputStats::default(),
            failures_logged: 0,
            focus_failed_logged: false,
            focus_retry_after: None,
            mouse_inputs: Vec::new(),
        })
    }

    /// Statistics for the session summary.
    pub fn stats(&self) -> &InputStats {
        &self.stats
    }

    /// Handles one protocol message. Non-input messages are ignored.
    pub fn handle(&mut self, message: &Message) {
        match *message {
            Message::PointerMove { x, y } => {
                self.stats.moves += 1;
                if self.held_buttons.is_empty() {
                    self.refresh_target();
                }
                self.cursor = (x, y);
                self.place_pointer();
                self.log(format_args!("move x={x} y={y}"));
            }
            Message::PointerButton {
                x,
                y,
                button,
                pressed,
            } => {
                self.stats.buttons += 1;
                if pressed && self.held_buttons.is_empty() {
                    self.focus_target();
                    self.refresh_target();
                }
                self.cursor = (x, y);
                if pressed {
                    self.held_buttons.insert(button);
                } else {
                    self.held_buttons.remove(&button);
                }
                self.send_pointer_event(&[button_mouse_input(button, pressed)]);
                self.log(format_args!(
                    "button {} {} x={x} y={y}",
                    button.name(),
                    if pressed { "down" } else { "up" }
                ));
                if !pressed && self.held_buttons.is_empty() {
                    // The window may have moved during the drag; use its new place next time.
                    self.refresh_target();
                }
            }
            Message::PointerScroll {
                x,
                y,
                horizontal,
                vertical,
            } => {
                self.stats.scrolls += 1;
                if self.held_buttons.is_empty() {
                    self.focus_target();
                    self.refresh_target();
                }
                self.cursor = (x, y);
                let (wheel, count) = wheel_mouse_inputs(horizontal, vertical);
                self.send_pointer_event(&wheel[..count]);
                self.log(format_args!(
                    "scroll h={horizontal} v={vertical} x={x} y={y}"
                ));
            }
            Message::Key { scancode, pressed } => {
                self.stats.keys += 1;
                if pressed {
                    self.held_keys.insert(scancode);
                } else {
                    self.held_keys.remove(&scancode);
                }
                self.inject_key(scancode, pressed);
                self.log(format_args!(
                    "key 0x{scancode:04x} {}",
                    if pressed { "down" } else { "up" }
                ));
            }
            Message::InputReset => self.reset(),
            _ => {}
        }
    }

    fn log(&mut self, args: std::fmt::Arguments<'_>) {
        if let Some(recorder) = &mut self.recorder {
            recorder.log(&args.to_string());
        }
    }

    fn injecting(&self) -> bool {
        matches!(self.mode, InputMode::Inject)
    }

    /// Brings a shared window to the foreground before a remote click or wheel event, so the
    /// event reaches the shared window and not a window that covers it on the host desktop.
    fn focus_target(&mut self) {
        if !self.injecting() {
            return;
        }
        if let InputTarget::Window(hwnd) = self.target {
            let target = HWND(hwnd as *mut _);
            // SAFETY: GetForegroundWindow and IsIconic only read window state.
            let (foreground, iconic) =
                unsafe { (GetForegroundWindow(), IsIconic(target).as_bool()) };
            if !activation_needed(self.target, foreground.0 as isize) {
                return;
            }
            if self
                .focus_retry_after
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                return;
            }
            if iconic {
                // SAFETY: the handle came from the capture source; restoring it only shows it.
                let _ = unsafe { ShowWindow(target, SW_RESTORE) };
            }
            if !crate::winutil::force_foreground(target) {
                self.focus_retry_after = Some(std::time::Instant::now() + FOCUS_RETRY_COOLDOWN);
                if !self.focus_failed_logged {
                    self.focus_failed_logged = true;
                    log::warn!(
                        "remote input: could not bring the shared window to the foreground; remote clicks may go to the window in front"
                    );
                }
            } else {
                self.focus_retry_after = None;
            }
        }
    }

    /// Refreshes a window target's rectangle. Only call this while no mouse button is held: a
    /// drag must keep the rectangle from the button-down moment, or a moved (captured) window
    /// would shift the mapping under the drag.
    fn refresh_target(&mut self) {
        if !self.injecting() {
            return;
        }
        if let InputTarget::Window(hwnd) = self.target {
            self.target_rect = window_rect(hwnd);
        }
    }

    fn place_pointer(&mut self) {
        if !self.injecting() {
            return;
        }
        if let Some(pointer) = pointer_mouse_input(self.target_rect, self.cursor) {
            self.send_mouse_batch(Some(pointer), &[]);
        }
    }

    /// Sends the pointer placement at `self.cursor` together with `events` in one `SendInput`
    /// call, so Windows applies them in order and no local mouse movement on the host can come
    /// between placing the pointer and the button or wheel event.
    fn send_pointer_event(&mut self, events: &[MOUSEINPUT]) {
        if !self.injecting() {
            return;
        }
        let pointer = pointer_mouse_input(self.target_rect, self.cursor);
        self.send_mouse_batch(pointer, events);
    }

    fn send_inputs(&mut self, inputs: &[INPUT]) {
        if inputs.is_empty() {
            return;
        }
        // SAFETY: every INPUT in `inputs` is fully initialized; SendInput reads their count.
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) as usize };
        if sent < inputs.len() {
            self.stats.failed += 1;
            self.failures_logged += 1;
            if self.failures_logged == 1 || self.failures_logged.is_multiple_of(1000) {
                log::warn!(
                    "SendInput injected {sent} of {} events ({} failures so far; is an elevated window in front?)",
                    inputs.len(),
                    self.failures_logged
                );
            }
        }
    }

    fn send_mouse_batch(&mut self, pointer: Option<MOUSEINPUT>, events: &[MOUSEINPUT]) {
        if !self.injecting() || (pointer.is_none() && events.is_empty()) {
            return;
        }
        let mut inputs = std::mem::take(&mut self.mouse_inputs);
        mouse_inputs_into(&mut inputs, pointer, events);
        self.send_inputs(&inputs);
        self.mouse_inputs = inputs;
    }

    fn send_keyboard(&mut self, ki: KEYBDINPUT) {
        if !self.injecting() {
            return;
        }
        self.send_inputs(&[INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki },
        }]);
    }

    fn inject_key(&mut self, scancode: u16, pressed: bool) {
        let ki = key_data(scancode, foreground_keyboard_layout(), pressed);
        self.send_keyboard(ki);
    }

    /// Releases every held key and button and counts one reset request.
    pub fn reset(&mut self) {
        self.stats.resets += 1;
        self.log(format_args!("reset"));
        self.release_all();
    }

    /// Releases every held key and mouse button. Safe to call more than once.
    pub fn release_all(&mut self) {
        let keys: Vec<u16> = self.held_keys.iter().copied().collect();
        self.held_keys.clear();
        for scancode in keys {
            self.inject_key(scancode, false);
            self.log(format_args!("release key 0x{scancode:04x}"));
        }
        // There are only five mouse buttons, so a fixed stack batch holds every release.
        let mut releases = [empty_mouse_input(); 5];
        let mut count = 0usize;
        for button in std::mem::take(&mut self.held_buttons) {
            if count < releases.len() {
                releases[count] = button_mouse_input(button, false);
                count += 1;
            }
            self.log(format_args!("release button {}", button.name()));
        }
        self.send_mouse_batch(None, &releases[..count]);
    }
}

impl Drop for InputHandler {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::PhysicalPosition;

    #[test]
    fn queue_coalesces_moves_and_keeps_events_in_order() {
        let queue = InputQueue::new();
        queue.push(InputAction::Move { x: 1, y: 2 });
        queue.push(InputAction::Move { x: 3, y: 4 });
        queue.push(InputAction::Key {
            scancode: 0x001e,
            pressed: true,
        });
        queue.push(InputAction::Move { x: 5, y: 6 });
        queue.push(InputAction::Move { x: 7, y: 8 });
        queue.push(InputAction::Reset);
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.pop(), Some(InputAction::Move { x: 3, y: 4 }));
        assert_eq!(
            queue.pop(),
            Some(InputAction::Key {
                scancode: 0x001e,
                pressed: true
            })
        );
        assert_eq!(queue.pop(), Some(InputAction::Move { x: 7, y: 8 }));
        assert_eq!(queue.pop(), Some(InputAction::Reset));
        assert!(queue.pop().is_none());
        assert!(queue.is_empty());
        queue.push(InputAction::Move { x: 1, y: 1 });
        queue.clear();
        assert!(queue.is_empty());
    }

    #[test]
    fn scan_code_table_covers_common_keys_and_extended_keys() {
        assert_eq!(key_to_scancode(KeyCode::KeyA), Some(0x001E));
        assert_eq!(key_to_scancode(KeyCode::Escape), Some(0x0001));
        assert_eq!(key_to_scancode(KeyCode::Enter), Some(0x001C));
        assert_eq!(key_to_scancode(KeyCode::Digit1), Some(0x0002));
        assert_eq!(key_to_scancode(KeyCode::ShiftRight), Some(0x0036));
        assert_eq!(key_to_scancode(KeyCode::F11), Some(0x0057));
        assert_eq!(key_to_scancode(KeyCode::ArrowLeft), Some(0xE04B));
        assert_eq!(key_to_scancode(KeyCode::Delete), Some(0xE053));
        assert_eq!(key_to_scancode(KeyCode::SuperLeft), Some(0xE05B));
        assert_eq!(key_to_scancode(KeyCode::NumpadEnter), Some(0xE01C));
        assert_eq!(key_to_scancode(KeyCode::ControlRight), Some(0xE01D));
        assert_eq!(key_to_scancode(KeyCode::Pause), None);
    }

    #[test]
    fn keyboard_input_uses_layout_vk_without_scancode_flag() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            ACTIVATE_KEYBOARD_LAYOUT_FLAGS, LoadKeyboardLayoutW, ToUnicodeEx, VK_2, VK_CONTROL,
            VK_LEFT, VK_MENU, VK_RCONTROL, VK_RMENU, VK_SHIFT, VK_Y, VK_Z,
        };
        use windows::core::w;
        // SAFETY: preloading layouts changes neither the active layout nor any setting; the
        // returned handles are only passed to the translation functions.
        let (Ok(us), Ok(danish), Ok(german)) = (unsafe {
            (
                LoadKeyboardLayoutW(w!("00000409"), ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0)),
                LoadKeyboardLayoutW(w!("00000406"), ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0)),
                LoadKeyboardLayoutW(w!("00000407"), ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0)),
            )
        }) else {
            return;
        };
        let translate = |ki: &KEYBDINPUT, keys: &[u8; 256]| -> Vec<u16> {
            let mut out = [0u16; 8];
            // SAFETY: the keyboard state and output buffer are valid for the call.
            let count = unsafe {
                ToUnicodeEx(
                    ki.wVk.0.into(),
                    ki.wScan.into(),
                    keys,
                    &mut out,
                    0,
                    Some(danish),
                )
            };
            let count = usize::try_from(count).unwrap_or(0).min(out.len());
            out[..count].to_vec()
        };
        let none = [0u8; 256];
        // Keys are injected with the layout's virtual key and without KEYEVENTF_SCANCODE,
        // because Windows ignores wVk when that flag is set.
        for (scancode, expected) in [(0x28u16, 'ø'), (0x27, 'æ'), (0x1a, 'å')] {
            let ki = key_data(scancode, danish, true);
            assert_ne!(
                ki.wVk.0, 0,
                "scan code 0x{scancode:02x} needs a virtual key"
            );
            assert!(!ki.dwFlags.contains(KEYEVENTF_SCANCODE));
            assert_eq!(ki.wScan, scancode);
            assert_eq!(translate(&ki, &none), vec![expected as u16]);
            let up = key_data(scancode, danish, false);
            assert!(up.dwFlags.contains(KEYEVENTF_KEYUP));
            assert!(!up.dwFlags.contains(KEYEVENTF_SCANCODE));
        }
        // Shift gives the capital Danish letters.
        let mut shift = [0u8; 256];
        shift[VK_SHIFT.0 as usize] = 0x80;
        assert_eq!(
            translate(&key_data(0x28, danish, true), &shift),
            vec!['Ø' as u16]
        );
        // AltGr (Ctrl+Alt) + 2 gives @ on a Danish layout. ToUnicodeEx reads the generic
        // Ctrl and Alt state bits, which Windows sets while AltGr is held.
        let mut altgr = [0u8; 256];
        altgr[VK_CONTROL.0 as usize] = 0x80;
        altgr[VK_MENU.0 as usize] = 0x80;
        let two = key_data(0x03, danish, true);
        assert_eq!(two.wVk.0, VK_2.0);
        assert_eq!(translate(&two, &altgr), vec!['@' as u16]);
        // Extended keys map to their right-side virtual keys, not the left-side ones.
        for (scancode, expected) in [
            (0xE01Du16, VK_RCONTROL.0),
            (0xE038, VK_RMENU.0),
            (0xE04B, VK_LEFT.0),
        ] {
            let ki = key_data(scancode, us, true);
            assert_eq!(ki.wVk.0, expected, "extended scan code 0x{scancode:04x}");
            assert!(ki.dwFlags.contains(KEYEVENTF_EXTENDEDKEY));
            assert!(!ki.dwFlags.contains(KEYEVENTF_SCANCODE));
        }
        // Physical Z (scan code 0x2C) is Z on a US layout and Y on a German layout.
        assert_eq!(key_data(0x2c, us, true).wVk.0, VK_Z.0);
        assert_eq!(key_data(0x2c, german, true).wVk.0, VK_Y.0);
    }

    #[test]
    fn pointer_mapping_scales_inside_the_video_and_rejects_letterbox() {
        // A 4:2 video in a 60x20 window fills x=10..50, y=0..20.
        assert_eq!(
            normalized_pointer(10.0, 0.0, 4, 2, 60, 20, false),
            Some((0, 0))
        );
        assert_eq!(
            normalized_pointer(49.0, 19.0, 4, 2, 60, 20, false),
            Some((65535, 65535))
        );
        assert_eq!(
            normalized_pointer(29.5, 9.5, 4, 2, 60, 20, false),
            Some((32768, 32768))
        );
        assert_eq!(normalized_pointer(9.0, 5.0, 4, 2, 60, 20, false), None);
        assert_eq!(normalized_pointer(50.0, 5.0, 4, 2, 60, 20, false), None);
        // Clamping keeps drags at the edge of the remote screen.
        assert_eq!(
            normalized_pointer(0.0, 0.0, 4, 2, 60, 20, true),
            Some((0, 0))
        );
        assert_eq!(
            normalized_pointer(59.0, 19.0, 4, 2, 60, 20, true),
            Some((65535, 65535))
        );
    }

    #[test]
    fn wheel_delta_supports_lines_and_accumulates_pixels() {
        let mut accum = (0.0, 0.0);
        assert_eq!(
            wheel_delta(MouseScrollDelta::LineDelta(0.0, 1.0), &mut accum),
            Some((0, 120))
        );
        assert_eq!(
            wheel_delta(MouseScrollDelta::LineDelta(1.0, -1.0), &mut accum),
            Some((120, -120))
        );
        assert_eq!(
            wheel_delta(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 20.0)),
                &mut accum
            ),
            None
        );
        assert_eq!(
            wheel_delta(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 25.0)),
                &mut accum
            ),
            Some((0, 120))
        );
        assert_eq!(
            wheel_delta(
                MouseScrollDelta::PixelDelta(PhysicalPosition::new(-80.0, 0.0)),
                &mut accum
            ),
            Some((-240, 0))
        );
        assert_eq!(accum, (0.0, 5.0));
        assert_eq!(
            wheel_delta(MouseScrollDelta::LineDelta(0.0, 0.0), &mut accum),
            None
        );
    }

    #[test]
    fn target_rect_maps_normalized_points_to_its_edges() {
        let rect = TargetRect {
            left: 100,
            top: 50,
            width: 1920,
            height: 1080,
        };
        assert_eq!(rect.map(0, 0), (100, 50));
        assert_eq!(rect.map(65535, 65535), (2019, 1129));
        assert_eq!(rect.map(32768, 32768), (1060, 590));
        let tiny = TargetRect {
            left: -10,
            top: -20,
            width: 1,
            height: 1,
        };
        assert_eq!(tiny.map(65535, 0), (-10, -20));
    }

    #[test]
    fn normalized_desktop_coordinates_span_the_virtual_screen() {
        assert_eq!(normalized_to_desktop(0, 0, 0, 0, 2560, 1440), (0, 0));
        assert_eq!(
            normalized_to_desktop(2559, 1439, 0, 0, 2560, 1440),
            (65535, 65535)
        );
        // A second monitor left of the primary one still maps into 0..=65535.
        assert_eq!(
            normalized_to_desktop(-1920, 0, -1920, 0, 4480, 1440),
            (0, 0)
        );
        assert_eq!(
            normalized_to_desktop(-1, 0, -1920, 0, 4480, 1440),
            (28078, 0)
        );
        assert_eq!(normalized_to_desktop(5, 5, 0, 0, 1, 1), (0, 0));
    }

    #[test]
    fn input_target_parses_source_ids() {
        assert_eq!(
            InputTarget::from_source_id("monitor:0"),
            InputTarget::Monitor(0)
        );
        assert_eq!(
            InputTarget::from_source_id("monitor:2"),
            InputTarget::Monitor(2)
        );
        assert_eq!(
            InputTarget::from_source_id("window:1967728"),
            InputTarget::Window(1967728)
        );
        assert_eq!(
            InputTarget::from_source_id("window:0"),
            InputTarget::Unsupported
        );
        assert_eq!(
            InputTarget::from_source_id("display:1"),
            InputTarget::Unsupported
        );
        assert_eq!(
            InputTarget::from_source_id("monitor:x"),
            InputTarget::Unsupported
        );
    }

    #[test]
    fn only_other_window_targets_are_activated() {
        assert!(activation_needed(InputTarget::Window(42), 7));
        assert!(!activation_needed(InputTarget::Window(42), 42));
        assert!(!activation_needed(InputTarget::Monitor(0), 7));
        assert!(!activation_needed(InputTarget::Unsupported, 7));
    }

    #[test]
    fn pointer_and_button_inputs_build_absolute_move_and_flags() {
        // No rectangle (record mode, unknown target): no pointer input.
        assert!(pointer_mouse_input(None, (100, 100)).is_none());
        let rect = TargetRect {
            left: 100,
            top: 50,
            width: 1920,
            height: 1080,
        };
        // SAFETY: GetSystemMetrics only reads system metrics.
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let corner = pointer_mouse_input(Some(rect), (0, 0)).unwrap();
        assert_eq!(
            (corner.dx, corner.dy),
            normalized_to_desktop(100, 50, vx, vy, vw, vh)
        );
        assert_eq!(corner.mouseData, 0);
        assert_eq!(
            corner.dwFlags.0,
            (MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK).0
        );
        let far = pointer_mouse_input(Some(rect), (65535, 65535)).unwrap();
        assert_eq!(
            (far.dx, far.dy),
            normalized_to_desktop(2019, 1129, vx, vy, vw, vh)
        );
        for (button, down, up, data) in [
            (
                MouseButton::Left,
                MOUSEEVENTF_LEFTDOWN,
                MOUSEEVENTF_LEFTUP,
                0,
            ),
            (
                MouseButton::Right,
                MOUSEEVENTF_RIGHTDOWN,
                MOUSEEVENTF_RIGHTUP,
                0,
            ),
            (
                MouseButton::Middle,
                MOUSEEVENTF_MIDDLEDOWN,
                MOUSEEVENTF_MIDDLEUP,
                0,
            ),
            (
                MouseButton::Back,
                MOUSEEVENTF_XDOWN,
                MOUSEEVENTF_XUP,
                u32::from(XBUTTON1),
            ),
            (
                MouseButton::Forward,
                MOUSEEVENTF_XDOWN,
                MOUSEEVENTF_XUP,
                u32::from(XBUTTON2),
            ),
        ] {
            let press = button_mouse_input(button, true);
            assert_eq!((press.dx, press.dy), (0, 0));
            assert_eq!(press.dwFlags.0, down.0, "{} down", button.name());
            assert_eq!(press.mouseData, data, "{} down data", button.name());
            let release = button_mouse_input(button, false);
            assert_eq!(release.dwFlags.0, up.0, "{} up", button.name());
            assert_eq!(release.mouseData, data, "{} up data", button.name());
        }
    }

    #[test]
    fn wheel_inputs_and_event_batches_keep_order() {
        let (empty, count) = wheel_mouse_inputs(0, 0);
        assert_eq!(count, 0);
        let _ = empty;
        let (vertical, count) = wheel_mouse_inputs(0, 120);
        assert_eq!(count, 1);
        assert_eq!(vertical[0].dwFlags.0, MOUSEEVENTF_WHEEL.0);
        assert_eq!(vertical[0].mouseData, 120);
        let (both, count) = wheel_mouse_inputs(120, -120);
        assert_eq!(count, 2);
        assert_eq!(both[0].dwFlags.0, MOUSEEVENTF_WHEEL.0);
        assert_eq!(both[0].mouseData, i32::from(-120i16) as u32);
        assert_eq!(both[1].dwFlags.0, MOUSEEVENTF_HWHEEL.0);
        assert_eq!(both[1].mouseData, 120);
        let move_input = pointer_mouse_input(
            Some(TargetRect {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            }),
            (100, 200),
        );
        let button = button_mouse_input(MouseButton::Left, true);
        // One SendInput batch: the pointer move first, then the button-down event.
        let mut batch = Vec::new();
        mouse_inputs_into(&mut batch, move_input, &[button]);
        assert_eq!(batch.len(), 2);
        // SAFETY: both entries were just created as INPUT_MOUSE values.
        let (first, second) = unsafe { (batch[0].Anonymous.mi, batch[1].Anonymous.mi) };
        assert_eq!(first, move_input.unwrap());
        assert_eq!(second.dwFlags.0, button.dwFlags.0);
        // Without a known rectangle only the events are sent, and reusing the buffer keeps
        // exactly the new batch.
        mouse_inputs_into(&mut batch, None, &[button]);
        assert_eq!(batch.len(), 1);
        // SAFETY: the entry was just created as an INPUT_MOUSE value.
        assert_eq!(unsafe { batch[0].Anonymous.mi }, button);
    }

    #[test]
    fn record_mode_writes_events_and_releases_held_input() {
        let path =
            std::env::temp_dir().join(format!("rustunion-input-test-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut handler =
                InputHandler::new(InputTarget::Monitor(0), InputMode::Record(path.clone()))
                    .unwrap();
            handler.handle(&Message::PointerMove { x: 100, y: 200 });
            handler.handle(&Message::PointerButton {
                x: 100,
                y: 200,
                button: MouseButton::Left,
                pressed: true,
            });
            handler.handle(&Message::PointerScroll {
                x: 100,
                y: 200,
                horizontal: 0,
                vertical: 120,
            });
            handler.handle(&Message::Key {
                scancode: 0x001e,
                pressed: true,
            });
            handler.handle(&Message::Key {
                scancode: 0xE04B,
                pressed: true,
            });
            handler.handle(&Message::InputReset);
            handler.handle(&Message::PointerButton {
                x: 100,
                y: 200,
                button: MouseButton::Left,
                pressed: true,
            });
            assert_eq!(
                handler.stats(),
                &InputStats {
                    moves: 1,
                    buttons: 2,
                    scrolls: 1,
                    keys: 2,
                    resets: 1,
                    failed: 0
                }
            );
            assert_eq!(handler.stats().total(), 7);
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let expected = [
            "move x=100 y=200",
            "button left down x=100 y=200",
            "scroll h=0 v=120 x=100 y=200",
            "key 0x001e down",
            "key 0xe04b down",
            "reset",
            "release key 0x001e",
            "release key 0xe04b",
            "release button left",
            "button left down x=100 y=200",
            "release button left",
        ];
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines, expected, "{text}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn queue_evicts_pointer_moves_before_presses_when_full() {
        let queue = InputQueue::new();
        for i in 0..(MAX_QUEUED_ACTIONS / 2) {
            queue.push(InputAction::Key {
                scancode: 0x001E + (i as u16 % 2),
                pressed: true,
            });
            queue.push(InputAction::Move {
                x: 500 + i as u16,
                y: 500,
            });
        }
        assert_eq!(queue.len(), MAX_QUEUED_ACTIONS);
        queue.push(InputAction::Key {
            scancode: 0x0011,
            pressed: true,
        });
        let all: Vec<InputAction> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(all.len(), MAX_QUEUED_ACTIONS);
        assert_eq!(
            all.iter()
                .filter(|action| matches!(action, InputAction::Move { .. }))
                .count(),
            MAX_QUEUED_ACTIONS / 2 - 1
        );
        assert_eq!(
            all.iter()
                .filter(|action| matches!(action, InputAction::Key { pressed: true, .. }))
                .count(),
            MAX_QUEUED_ACTIONS / 2 + 1
        );
        assert_eq!(
            all.last(),
            Some(&InputAction::Key {
                scancode: 0x0011,
                pressed: true
            })
        );
    }

    #[test]
    fn queue_keeps_releases_when_a_press_can_be_dropped() {
        let queue = InputQueue::new();
        for _ in 0..MAX_QUEUED_ACTIONS {
            queue.push(InputAction::Key {
                scancode: 0x001E,
                pressed: true,
            });
        }
        queue.push(InputAction::Key {
            scancode: 0x001E,
            pressed: false,
        });
        let all: Vec<InputAction> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(all.len(), MAX_QUEUED_ACTIONS);
        assert_eq!(
            all.iter()
                .filter(|action| matches!(action, InputAction::Key { pressed: false, .. }))
                .count(),
            1
        );
        assert_eq!(
            all.last(),
            Some(&InputAction::Key {
                scancode: 0x001E,
                pressed: false
            })
        );
    }
}
