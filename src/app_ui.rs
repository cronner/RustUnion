//! The RustUnion desktop app window (Windows only).
//!
//! One native GDI window (`RustUnionMain`, title `RustUnion`) with six pages in two sidebar
//! groups. **Remote desktop**: **Share** (start and stop the screen host, choose a display or
//! window, show the pairing code and address), **Connect** (viewer address and code) and
//! **Displays** (the Windows screen layout). **Mouse & keyboard**: **Share input** (share this
//! PC's mouse, keyboard and copied text, and drag windows to the other PC) and **Use input**
//! (use another PC's mouse, keyboard and copied text, and get handed-off windows). **Settings**
//! (remote desktop, mouse & keyboard, viewer and Windows autostart). Remote desktop and
//! mouse & keyboard sharing are separate tasks that run independently and can be on at the
//! same time. The window paints itself with the same dark palette as the viewer, has no
//! console, and keeps working when the viewer, host or desk mode runs on background threads.
//!
//! `rustunion` with no arguments opens this window on Share; `rustunion settings` opens it on
//! Settings; `Ctrl+Alt+S` in the viewer brings the window up on Settings.

use std::ffi::c_void;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM,
    LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, GetDC, GetDeviceCaps, HBITMAP, HDC, HGDIOBJ, InvalidateRect, LOGPIXELSX, PAINTSTRUCT,
    ReleaseDC, SRCCOPY, ScreenToClient, SelectObject,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, HICON, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND,
    IDC_IBEAM, IDI_APPLICATION, IMAGE_ICON, IsIconic, KillTimer, LR_DEFAULTCOLOR, LoadCursorW,
    LoadIconW, LoadImageW, MF_STRING, MINMAXINFO, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SM_CXICON, SM_CXSCREEN, SM_CXSMICON, SM_CYSCREEN,
    SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SYSTEM_METRICS_INDEX,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SETICON, WNDCLASS_STYLES, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{PCWSTR, w};

use crate::approval::{ApprovalCenter, PendingApproval};
use crate::autostart;
use crate::config;
use crate::desk::{DESK_DEFAULT_PORT, DeskEvent, Edge};
use crate::desk_win::{DeskClientOptions, DeskHostOptions, DeskVideo};
use crate::diagnostics::{self, Check};
use crate::discovery::{self, Found, Service, ServiceKind};
use crate::displays::{DisplayInfo, list_displays};
use crate::host::{self, HostEvent, HostOptions, SourceChoice, SourceKind, SourceRow};
use crate::logbuf;
use crate::pairing::{display_code, normalize_code};
use crate::recent::{self, RecentPc};
use crate::settings::{
    BITRATE_CHOICES, FPS_CHOICES, MAX_SIZE_CHOICES, MIN_PORT, QualityPreset, Settings,
};
use crate::textfield::{FieldId, TextField};
use crate::uikit::{Layout, clear_gdi_caches, wide};
use crate::update_check::{self, UpdateStatus};
use crate::wol;

/// Window class name of the app window.
pub(crate) const WINDOW_CLASS: &str = "RustUnionMain";
/// Window title of the app window.
pub(crate) const WINDOW_TITLE: &str = "RustUnion";
/// Number of source rows visible in the Share list.
pub(crate) const VISIBLE_SOURCE_ROWS: usize = 7;
/// Logical client size at 96 DPI.
pub(crate) const CLIENT_W: i32 = 960;
/// Logical client height at 96 DPI.
pub(crate) const CLIENT_H: i32 = 640;
/// Minimum client width in logical pixels.
const MIN_CLIENT_W: i32 = 960;
/// Minimum client height in logical pixels.
const MIN_CLIENT_H: i32 = 640;

// Messages not exposed by the windows crate modules imported above.
const WM_DESTROY: u32 = 0x0002;
const WM_NULL: u32 = 0x0000;
const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_CLOSE: u32 = 0x0010;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_COMMAND: u32 = 0x0111;
const WM_SYSCOMMAND: u32 = 0x0112;
const WM_SIZE: u32 = 0x0005;
const WM_CHAR: u32 = 0x0102;
const WM_TIMER: u32 = 0x0113;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_TRAY_RBUTTONUP: u32 = 0x0205;
const WM_TRAY_CONTEXTMENU: u32 = 0x007B;
const WM_MOUSELEAVE: u32 = 0x0675;
const WM_CUT: u32 = 0x0300;
const WM_COPY: u32 = 0x0301;
const WM_PASTE: u32 = 0x0302;
const WM_PRINT: u32 = 0x0317;
const WM_PRINTCLIENT: u32 = 0x0318;
const WM_NCDESTROY: u32 = 0x0082;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_APP: u32 = 0x8000;
/// Posted to the app window to bring it up on a page (`wparam` = [`Page`] index).
pub(crate) const WM_APP_NAVIGATE: u32 = WM_APP + 1;
/// Tray icon callback message (mouse events arrive in the low word of `lparam`).
const WM_APP_TRAY: u32 = WM_APP + 2;
/// Posted to restore the window from the notification area without changing the page.
const WM_APP_RESTORE: u32 = WM_APP + 3;
const TIMER_POLL: usize = 1;
const TRAY_ICON_ID: u32 = 1;
const TRAY_MENU_OPEN: usize = 1;
const TRAY_MENU_EXIT: usize = 2;
const TRAY_MENU_TOGGLE_DESK: usize = 3;
/// How long the elevated instance waits for the old instance to release the single-instance
/// lock after "Restart as administrator".
const RESTART_MUTEX_RETRY: Duration = Duration::from_millis(160);
const RESTART_MUTEX_ATTEMPTS: usize = 50;
const SC_MINIMIZE: usize = 0xF020;
const SIZE_MINIMIZED: usize = 1;

/// Window message that Explorer broadcasts when the taskbar is created again; filled in before
/// the window is created so a restarted Explorer gets the tray icon back.
static TASKBAR_CREATED_MESSAGE: AtomicU32 = AtomicU32::new(0);
/// Loaded notification-area icon, kept for the lifetime of the process.
static TRAY_ICON_HANDLE: AtomicIsize = AtomicIsize::new(0);
const CS_DBLCLKS: u32 = 0x0008;
const VK_KEY_A: u16 = 0x41;
const VK_KEY_C: u16 = 0x43;
const VK_KEY_V: u16 = 0x56;
const VK_KEY_X: u16 = 0x58;

/// Pages in the sidebar, in display order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    /// Remote desktop: host controls and what to share.
    Share = 0,
    /// Remote desktop: viewer connection.
    Connect = 1,
    /// Remote desktop: Windows screen layout and display selection.
    Displays = 2,
    /// Mouse & keyboard: share this PC's mouse, keyboard and copied text.
    ShareInput = 3,
    /// Mouse & keyboard: use another PC's mouse, keyboard and copied text.
    UseInput = 4,
    /// Remote desktop (its own tab) and mouse & keyboard options.
    Settings = 5,
}

impl Page {
    /// All pages in sidebar order.
    pub const ALL: [Page; 6] = [
        Page::Share,
        Page::Connect,
        Page::Displays,
        Page::ShareInput,
        Page::UseInput,
        Page::Settings,
    ];

    /// Sidebar label.
    pub fn title(self) -> &'static str {
        match self {
            Page::Share => "Share",
            Page::Connect => "Connect",
            Page::Displays => "Displays",
            Page::ShareInput => "Share input",
            Page::UseInput => "Use input",
            Page::Settings => "Settings",
        }
    }

    /// One-line page description under the heading.
    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Share => "Let another PC see and control this PC.",
            Page::Connect => "View and control another PC in its own window.",
            Page::Displays => "This is how Windows arranges your screens. Pick the one to share.",
            Page::ShareInput => "Share this PC's mouse, keyboard and copied text with another PC.",
            Page::UseInput => {
                "Use another PC's mouse, keyboard and copied text, and get windows sent over."
            }
            Page::Settings => "Choose remote desktop or mouse & keyboard settings.",
        }
    }

    /// Parses a page index used in messages; out-of-range values give `None`.
    pub fn from_index(index: usize) -> Option<Page> {
        match index {
            0 => Some(Page::Share),
            1 => Some(Page::Connect),
            2 => Some(Page::Displays),
            3 => Some(Page::ShareInput),
            4 => Some(Page::UseInput),
            5 => Some(Page::Settings),
            _ => None,
        }
    }
}

/// Toggle settings in the app window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ToggleId {
    AllowLan,
    DeskAllowLan,
    DeskAudio,
    RemoteInput,
    ShowCursor,
    SoftwareEncoder,
    Encryption,
    SoftwareDecoder,
    ViewerFullscreen,
    Autostart,
    DeskAutostart,
    Audio,
    Clipboard,
    Adaptive,
}

/// Tabs on the Settings page: remote desktop options and mouse & keyboard options are kept
/// apart instead of being mixed in one grid.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SettingsTab {
    /// Remote desktop host, video, viewer and startup options.
    RemoteDesktop = 0,
    /// Mouse & keyboard (Share input / Use input) options.
    MouseKeyboard = 1,
    /// Updates, administrator restart, self-test and log view.
    Tools = 2,
}

impl SettingsTab {
    /// All tabs in display order.
    pub const ALL: [SettingsTab; 3] = [
        SettingsTab::RemoteDesktop,
        SettingsTab::MouseKeyboard,
        SettingsTab::Tools,
    ];

    /// Tab label.
    pub fn title(self) -> &'static str {
        match self {
            SettingsTab::RemoteDesktop => "Remote desktop",
            SettingsTab::MouseKeyboard => "Mouse & keyboard",
            SettingsTab::Tools => "Tools",
        }
    }
}

/// Every clickable element in the app window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    Nav(Page),
    StartStopSharing,
    SourceRow(usize),
    RefreshSources,
    CopyCode,
    CopyAddress,
    RefreshCode,
    SettingsTab(usize),
    Connect,
    Field(FieldId),
    Toggle(ToggleId),
    SegmentFps(usize),
    SegmentBitrate(usize),
    SegmentMaxSize(usize),
    DisplayTile(usize),
    DisplayShareButton,
    DeskShareToggle,
    DeskConnectToggle,
    /// Approve the incoming connection shown in the modal prompt.
    ApprovalApprove,
    /// Deny the incoming connection shown in the modal prompt.
    ApprovalDeny,
    SegmentDeskEdge(usize),
    /// The Other PC screen in the Share input layout diagram (dragged, not clicked).
    DeskOtherScreen,
    FindDeskHost,
    FindStreamHost,
    /// Quality preset button on the Settings page (`0..3`).
    SegmentPreset(usize),
    /// Check GitHub for a newer release.
    CheckUpdates,
    /// Open the release page of the newer version.
    OpenDownload,
    RunSelfTest,
    ViewLog,
    CopyLog,
    ClearLog,
    CloseModal,
    RestartAdmin,
    /// A remembered PC in the Recent PCs list (fills the address field).
    RecentPc(usize),
    /// Send a Wake-on-LAN packet to a remembered PC.
    WakeRecent(usize),
}

/// A drag of the Other PC screen in the Share input page's screen layout diagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeskEdgeDrag {
    /// Where the button went down inside the tile, in client pixels.
    pub grab: (i32, i32),
    /// Current pointer position in client pixels.
    pub pointer: (i32, i32),
    /// Edge when the drag began: this PC's screens stay in place while dragging.
    pub origin: Edge,
    /// Edge the tile snaps to if it is dropped now.
    pub candidate: Edge,
}

/// Keyboard focus: a page control, a text field, or nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Focus {
    None,
    Target(Target),
    Field(FieldId),
}

/// A temporary message shown at the bottom of the window.
#[derive(Clone, Debug)]
pub(crate) struct Notice {
    pub text: String,
    pub is_error: bool,
    pub until: Option<Instant>,
}

impl Notice {
    pub fn info(text: impl Into<String>) -> Self {
        Notice {
            text: text.into(),
            is_error: false,
            until: Some(Instant::now() + Duration::from_secs(4)),
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Notice {
            text: text.into(),
            is_error: true,
            until: None,
        }
    }
}

/// What the host background thread is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostPhase {
    Stopped,
    Starting,
    Listening {
        addr: String,
    },
    ViewerConnected {
        peer: String,
    },
    Streaming {
        title: String,
        width: u32,
        height: u32,
        fps: u32,
        encoder: String,
    },
    Waiting {
        addr: String,
    },
    Failed {
        error: String,
    },
}

/// Shared host state updated by host events and read by the UI.
#[derive(Clone, Debug)]
pub(crate) struct HostLive {
    pub phase: HostPhase,
    pub addr: Option<String>,
    pub last_error: Option<String>,
    /// One-shot reason for a rejected connection, shown in the footer notice.
    pub notice: Option<String>,
    pub version: u64,
}

impl HostLive {
    fn new() -> Self {
        HostLive {
            phase: HostPhase::Stopped,
            addr: None,
            last_error: None,
            notice: None,
            version: 0,
        }
    }

    fn apply(&mut self, event: HostEvent) {
        match event {
            HostEvent::Listening { addr, .. } => {
                let text = addr.to_string();
                self.addr = Some(text.clone());
                self.phase = HostPhase::Listening { addr: text };
                self.last_error = None;
            }
            HostEvent::ViewerConnected { peer } => {
                self.last_error = None;
                self.phase = HostPhase::ViewerConnected {
                    peer: peer.to_string(),
                };
            }
            HostEvent::Streaming {
                title,
                width,
                height,
                fps,
                encoder,
            } => {
                self.last_error = None;
                self.phase = HostPhase::Streaming {
                    title,
                    width,
                    height,
                    fps,
                    encoder,
                };
            }
            HostEvent::ViewerDisconnected => {
                self.phase = match &self.addr {
                    Some(addr) => HostPhase::Waiting { addr: addr.clone() },
                    None => HostPhase::Stopped,
                };
            }
            HostEvent::SessionError(error) => {
                self.notice = Some(error.clone());
                self.last_error = Some(error);
            }
            HostEvent::Stopped => {
                self.phase = HostPhase::Stopped;
            }
        }
    }
}

/// True when the remote desktop host got past startup (it is listening or serving a viewer).
fn host_phase_active(phase: &HostPhase) -> bool {
    matches!(
        phase,
        HostPhase::Listening { .. }
            | HostPhase::ViewerConnected { .. }
            | HostPhase::Streaming { .. }
            | HostPhase::Waiting { .. }
    )
}

/// True when a pending tray autostart should try `start_sharing` again.
fn auto_start_due(
    pending: bool,
    host_running: bool,
    retry_at: Option<Instant>,
    now: Instant,
) -> bool {
    pending && !host_running && retry_at.is_some_and(|at| now >= at)
}

/// Background host thread and its shared status.
pub(crate) struct HostUi {
    pub handle: Option<JoinHandle<Result<(), String>>>,
    pub stop: Option<Arc<AtomicBool>>,
    pub live: Arc<Mutex<HostLive>>,
    pub seen_version: u64,
}

/// Which side of desk mode a running task is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeskRole {
    /// This PC shares its mouse and keyboard.
    Host,
    /// This PC uses the other PC's mouse and keyboard.
    Client,
}

/// What a desk mode task is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeskPhase {
    Stopped,
    Starting,
    /// Use input connected; the sharing PC asks its user to approve this PC (same code).
    WaitingApproval {
        code: String,
    },
    Listening {
        address: String,
    },
    Connected {
        name: String,
        peer: String,
    },
    RemoteControl,
    LocalControl,
    Disconnected,
    Failed {
        error: String,
    },
}

/// Shared desk mode state updated by desk events and read by the UI.
#[derive(Clone, Debug)]
pub(crate) struct DeskLive {
    pub role: DeskRole,
    pub phase: DeskPhase,
    pub addr: Option<String>,
    pub edge: Edge,
    pub last_error: Option<String>,
    pub notice: Option<Notice>,
    /// Pairing code received from the sharing PC after a first-contact pairing; the poll loop
    /// copies it into the pairing code fields and then clears it here.
    pub paired_code: Option<String>,
    pub version: u64,
}

impl DeskLive {
    fn new(role: DeskRole) -> Self {
        DeskLive {
            role,
            phase: DeskPhase::Stopped,
            addr: None,
            edge: Edge::Right,
            last_error: None,
            notice: None,
            paired_code: None,
            version: 0,
        }
    }

    fn apply(&mut self, event: DeskEvent) {
        match event {
            DeskEvent::Listening { address, edge, .. } => {
                self.addr = Some(address.clone());
                self.edge = edge;
                self.phase = DeskPhase::Listening { address };
                self.last_error = None;
            }
            DeskEvent::Connected { name, peer } => {
                self.last_error = None;
                self.phase = DeskPhase::Connected { name, peer };
            }
            DeskEvent::ApprovalCode { code } => {
                self.last_error = None;
                self.phase = DeskPhase::WaitingApproval { code };
            }
            DeskEvent::Paired { code } => {
                self.last_error = None;
                self.paired_code = Some(code.clone());
                self.notice = Some(Notice::info(format!(
                    "Paired with the other PC. Saved pairing code: {code}"
                )));
            }
            DeskEvent::ConnectionDenied => {
                let message = "The other PC declined the connection.".to_string();
                self.last_error = Some(message.clone());
                self.phase = DeskPhase::Failed {
                    error: message.clone(),
                };
                self.notice = Some(Notice::error(message));
            }
            DeskEvent::ControlEntered => self.phase = DeskPhase::RemoteControl,
            DeskEvent::ControlReturned => self.phase = DeskPhase::LocalControl,
            DeskEvent::WindowSent { title } => {
                self.notice = Some(Notice::info(format!(
                    "Handing off \"{title}\" to the other PC..."
                )));
            }
            DeskEvent::WindowReceived { title } => {
                self.notice = Some(Notice::info(format!(
                    "Window \"{title}\" received. Drag it to your screen edge to send it back."
                )));
            }
            DeskEvent::WindowReturned { title } => {
                self.notice = Some(Notice::info(format!("Window \"{title}\" returned.")));
            }
            DeskEvent::Disconnected => self.phase = DeskPhase::Disconnected,
            DeskEvent::Error(error) => {
                self.last_error = Some(error.clone());
                self.notice = Some(Notice::error(error));
            }
            DeskEvent::Stopped => self.phase = DeskPhase::Stopped,
        }
    }

    /// One-line status for the mouse & keyboard page that owns this task.
    pub(crate) fn status_line(&self) -> String {
        match (&self.role, &self.phase) {
            (DeskRole::Host, DeskPhase::Stopped) => "Not sharing.".into(),
            (DeskRole::Client, DeskPhase::Stopped) => "Not connected.".into(),
            (_, DeskPhase::Starting) => match self.role {
                DeskRole::Host => "Starting...".into(),
                DeskRole::Client => "Connecting...".into(),
            },
            (_, DeskPhase::WaitingApproval { code }) => {
                format!("Waiting for approval on the other PC. Code: {code}")
            }
            (_, DeskPhase::Listening { address }) => {
                format!("Listening on {address}; waiting for the other PC.")
            }
            (DeskRole::Host, DeskPhase::Connected { name, .. }) => {
                format!("\"{name}\" is connected.")
            }
            (DeskRole::Client, DeskPhase::Connected { name, .. }) => {
                format!("Connected to \"{name}\".")
            }
            (DeskRole::Host, DeskPhase::RemoteControl) => {
                "The other PC has your mouse and keyboard.".into()
            }
            (DeskRole::Client, DeskPhase::RemoteControl) => {
                "Your mouse and keyboard control the other PC.".into()
            }
            (DeskRole::Host, DeskPhase::LocalControl) => "Control is back on this PC.".into(),
            (DeskRole::Client, DeskPhase::LocalControl) => {
                "Control is back on the other PC.".into()
            }
            (DeskRole::Host, DeskPhase::Disconnected) => {
                "The other PC disconnected. Waiting for it again.".into()
            }
            (DeskRole::Client, DeskPhase::Disconnected) => "Connection lost. Retrying...".into(),
            (_, DeskPhase::Failed { error }) => format!("Stopped: {error}"),
        }
    }
}

/// Background desk mode task and its shared status.
pub(crate) struct DeskUi {
    pub edge: Edge,
    pub handle: Option<JoinHandle<Result<(), String>>>,
    pub stop: Option<Arc<AtomicBool>>,
    pub live: Arc<Mutex<DeskLive>>,
    pub seen_version: u64,
    /// Video options read by a running desk host at each window handoff.
    pub video: Arc<Mutex<DeskVideo>>,
}

impl DeskUi {
    pub(crate) fn new() -> Self {
        DeskUi {
            edge: Edge::Right,
            handle: None,
            stop: None,
            live: Arc::new(Mutex::new(DeskLive::new(DeskRole::Host))),
            seen_version: 0,
            video: Arc::new(Mutex::new(DeskVideo::default())),
        }
    }
}

/// How long fresh discovery results are reused by Find before searching again.
const SCAN_FRESH: Duration = Duration::from_secs(15);

/// How long a tray start at login waits before trying to start sharing again.
const AUTO_START_RETRY: Duration = Duration::from_secs(5);

/// Background LAN search started by a Find button, and its latest results.
#[derive(Default)]
pub(crate) struct ScanUi {
    pub handle: Option<JoinHandle<Vec<Found>>>,
    pub kind: Option<ServiceKind>,
    pub found: Vec<Found>,
    pub scanned_at: Option<Instant>,
    pub next: usize,
    /// Text of the target address field when the search started, to detect typing during it.
    pub field_before: String,
}

/// What a click on a Find button does when no search is running.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FindDecision {
    /// Search the local network again.
    Scan,
    /// Reuse fresh results of the same kind and show the result at this index.
    Step(usize),
}

/// State of the background update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdatePhase {
    Idle,
    Checking,
    Done(UpdateStatus),
}

/// Shared update-check result updated by a background thread and read by the UI.
#[derive(Clone, Debug)]
pub(crate) struct UpdateUi {
    pub phase: UpdatePhase,
    pub version: u64,
}

impl UpdateUi {
    fn new() -> Self {
        UpdateUi {
            phase: UpdatePhase::Idle,
            version: 0,
        }
    }
}

/// Shared self-test state updated by a background thread and read by the UI.
#[derive(Default)]
pub(crate) struct SelfTestUi {
    pub running: bool,
    pub result: Option<Vec<Check>>,
    pub version: u64,
}

/// Persistent off-screen bitmap for the app window. It is resized only when the client size
/// changes; the GDI objects are released on drop.
struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
}

impl BackBuffer {
    fn new(reference: HDC, width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        // SAFETY: `reference` is a live device context. The created memory DC and bitmap are
        // checked before use and released in Drop.
        unsafe {
            let dc = CreateCompatibleDC(Some(reference));
            if dc.0.is_null() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(reference, width, height);
            if bitmap.0.is_null() {
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(BackBuffer {
                dc,
                bitmap,
                old,
                width,
                height,
            })
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        // SAFETY: the memory DC, bitmap and previous object belong to this back buffer created
        // by `BackBuffer::new`; the old object is restored before the bitmap and DC are freed.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The open log view modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LogModal {
    /// How many lines to scroll up from the newest line; 0 shows the end of the log.
    pub scroll_from_bottom: usize,
}

/// Everything the app window knows and draws.
pub(crate) struct AppState {
    pub page: Page,
    pub settings: Settings,
    pub data_dir: PathBuf,
    pub dpi: u32,
    pub client_w: i32,
    pub client_h: i32,
    /// Reusable paint buffer, resized only when the client size changes.
    backbuffer: Option<BackBuffer>,
    pub window_active: bool,
    /// Show keyboard focus rings; mouse clicks keep the UI quiet.
    pub show_focus_ring: bool,
    pub hot: Option<Target>,
    pub pressed: Option<Target>,
    pub focus: Focus,
    pub fields: [TextField; 5],
    pub field_drag: Option<FieldId>,
    pub caret_blink_on: bool,
    pub notice: Option<Notice>,
    pub code: String,
    pub settings_tab: SettingsTab,
    /// Restart the remote desktop host after its thread stops (new pairing code).
    pub restart_host: bool,
    /// Restart Share input after its thread stops (new pairing code).
    pub restart_desk_host: bool,
    pub local_ip: Option<Ipv4Addr>,
    pub sources: Vec<SourceRow>,
    pub sources_error: Option<String>,
    pub source_scroll: usize,
    pub selected_source: String,
    pub displays: Vec<DisplayInfo>,
    pub displays_error: Option<String>,
    pub host: HostUi,
    pub desk: DeskUi,
    /// The Other PC screen being dragged in the Share input layout diagram, if any.
    pub desk_drag: Option<DeskEdgeDrag>,
    /// Incoming connections waiting for Approve or Deny, shared with the host threads.
    pub approvals: Arc<ApprovalCenter>,
    /// The request the modal prompt shows now (mirrors `approvals.pending()`).
    pub pending_approval: Option<PendingApproval>,
    /// Last approval queue version copied into `pending_approval`.
    pub approvals_seen: u64,
    pub scan: ScanUi,
    /// The viewer runs in its own process (`rustunion view ...`); the viewer window library needs
    /// the main thread of a process.
    pub viewer_handle: Option<Child>,
    pub autostart_active: bool,
    pub autostart_error: Option<String>,
    /// True while the window is hidden in the notification area instead of on the taskbar.
    pub tray_hidden: bool,
    /// True while our notification-area icon is registered with Explorer.
    pub tray_visible: bool,
    /// True after a tray start at login until sharing is listening (or the user stops it).
    pub auto_start_pending: bool,
    /// When the next automatic sharing retry is due while `auto_start_pending` is set.
    pub auto_start_retry_at: Option<Instant>,
    pub port_invalid: bool,
    pub timer_ticks: u32,
    /// Remembered PCs on the Connect and Use input pages.
    pub recent: Vec<RecentPc>,
    /// Address of the running Use input connection, so its name can be saved in Recent PCs.
    pub desk_client_address: Option<String>,
    /// True when this process runs with an elevated administrator token.
    pub elevated: bool,
    /// Shared update-check result and the last version the UI saw.
    pub update_live: Arc<Mutex<UpdateUi>>,
    pub update_seen: u64,
    /// Shared self-test result and the last version the UI saw.
    pub self_test_live: Arc<Mutex<SelfTestUi>>,
    pub self_test_seen: u64,
    /// Self-test result modal; `None` when closed.
    pub diag_modal: Option<Vec<Check>>,
    /// Log view modal; `None` when closed.
    pub log_modal: Option<LogModal>,
    /// Last tooltip text sent to the tray icon.
    pub last_tray_tip: String,
}

impl AppState {
    pub(crate) fn field(&self, id: FieldId) -> &TextField {
        &self.fields[id.index()]
    }

    pub(crate) fn field_mut(&mut self, id: FieldId) -> &mut TextField {
        &mut self.fields[id.index()]
    }

    pub(crate) fn host_running(&self) -> bool {
        self.host.handle.is_some()
    }

    pub(crate) fn viewer_running(&self) -> bool {
        self.viewer_handle.is_some()
    }

    pub(crate) fn desk_running(&self) -> bool {
        self.desk.handle.is_some()
    }

    pub(crate) fn desk_snapshot(&self) -> DeskLive {
        self.desk
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn selected_display_index(&self) -> Option<usize> {
        let index: usize = self
            .selected_source
            .strip_prefix("monitor:")?
            .parse()
            .ok()?;
        (index < self.displays.len()).then_some(index)
    }

    pub(crate) fn host_snapshot(&self) -> HostLive {
        self.host
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn update_snapshot(&self) -> UpdateUi {
        self.update_live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// True while a modal view (self-test or log) covers the page.
    pub(crate) fn modal_open(&self) -> bool {
        self.log_modal.is_some() || self.diag_modal.is_some()
    }

    /// First visible source row and how many rows fit in the list.
    pub(crate) fn visible_source_range(&self) -> (usize, usize) {
        let start = self
            .source_scroll
            .min(self.sources.len().saturating_sub(VISIBLE_SOURCE_ROWS));
        let count = VISIBLE_SOURCE_ROWS.min(self.sources.len() - start);
        (start, count)
    }

    /// Address shown on the Share page for the other PC to type.
    pub(crate) fn connect_address(&self) -> String {
        if self.settings.allow_lan {
            let host = self
                .local_ip
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "your-PC-IP".into());
            format!("{host}:{}", self.settings.port)
        } else {
            format!("127.0.0.1:{}", self.settings.port)
        }
    }

    /// Short description of the login entry shown under the Start with Windows switch.
    pub(crate) fn login_summary(&self) -> String {
        format!("tray; same code {}", self.code)
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        clear_gdi_caches();
    }
}

/// Returns the reusable back buffer for `width × height`, rebuilding it only when the client
/// size changed. Falls back to `None` when Windows cannot create the bitmap.
fn backbuffer_dc(state: &mut AppState, reference: HDC, width: i32, height: i32) -> Option<HDC> {
    let matches = state
        .backbuffer
        .as_ref()
        .is_some_and(|buffer| buffer.width == width && buffer.height == height);
    if !matches {
        state.backbuffer = None;
        state.backbuffer = BackBuffer::new(reference, width, height);
    }
    state.backbuffer.as_ref().map(|buffer| buffer.dc)
}

fn invalidate(hwnd: HWND) {
    // SAFETY: `hwnd` is our app window; a null update rectangle asks for the whole client area
    // to be repainted.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

/// Small app icon for the notification area; loaded once and kept for the lifetime of the
/// process.
fn tray_icon() -> HICON {
    let cached = TRAY_ICON_HANDLE.load(Ordering::Relaxed);
    if cached != 0 {
        return HICON(cached as *mut c_void);
    }
    // SAFETY: a null module name asks for this executable's module handle.
    let icon = match unsafe { GetModuleHandleW(None) } {
        Ok(module) => load_app_icon(HINSTANCE(module.0), SM_CXSMICON),
        // SAFETY: the generic application icon is a shared system resource.
        Err(_) => unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default(),
    };
    if !icon.0.is_null() {
        TRAY_ICON_HANDLE.store(icon.0 as isize, Ordering::Relaxed);
    }
    icon
}

/// Tooltip for the notification-area icon: both features' current states.
fn tray_tip(state: &AppState) -> String {
    let live = state.desk_snapshot();
    format!(
        "RustUnion - Remote desktop: {} - Mouse & keyboard: {}",
        remote_status_summary(state.host_running(), state.viewer_running()),
        desk_status_summary(state.desk_running(), live.role)
    )
}

/// Registers the notification-area icon so the hidden window stays reachable near the clock.
fn add_tray_icon(hwnd: HWND, state: &mut AppState) {
    if state.tray_visible {
        return;
    }
    let tip = tray_tip(state);
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: tray_icon(),
        ..Default::default()
    };
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    // SAFETY: `data` is initialized for this window and the icon handle outlives the call.
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool() {
        state.tray_visible = true;
        state.last_tray_tip = tip;
    }
}

/// Updates the tray tooltip when the sharing state changes.
fn update_tray_tip(hwnd: HWND, state: &mut AppState) {
    if !state.tray_visible {
        return;
    }
    let tip = tray_tip(state);
    if tip == state.last_tray_tip {
        return;
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
        *slot = unit;
    }
    // SAFETY: `data` identifies the registered icon and contains a NUL-terminated tooltip.
    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
        state.last_tray_tip = tip;
    }
}

/// Removes the notification-area icon if it is registered.
fn remove_tray_icon(hwnd: HWND, state: &mut AppState) {
    if !state.tray_visible {
        return;
    }
    let data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        ..Default::default()
    };
    // SAFETY: `data` identifies the icon registered with this window and id.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    state.tray_visible = false;
}

/// Hides the window in the notification area. Returns false when no tray icon is available, so
/// the caller can fall back to a normal minimized window.
fn minimize_to_tray(hwnd: HWND, state: &mut AppState) -> bool {
    if state.tray_hidden {
        return true;
    }
    add_tray_icon(hwnd, state);
    if !state.tray_visible {
        return false;
    }
    state.tray_hidden = true;
    // SAFETY: `hwnd` is our window; hiding removes its taskbar button.
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    true
}

/// Shows the window again and removes its notification-area icon.
fn restore_from_tray(hwnd: HWND, state: &mut AppState) {
    remove_tray_icon(hwnd, state);
    state.tray_hidden = false;
    // SAFETY: `hwnd` is our window; these calls only change its show state and z-order.
    unsafe {
        let show = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, show);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    invalidate(hwnd);
}

/// Right-click menu for the notification-area icon: open the window, toggle Share input or exit
/// RustUnion.
fn show_tray_menu(hwnd: HWND, state: &AppState) {
    let desk_running = state.desk_running();
    let desk_role = state.desk_snapshot().role;
    let desk_label = if desk_running {
        match desk_role {
            DeskRole::Host => "Stop Share input",
            DeskRole::Client => "Stop Use input",
        }
    } else {
        "Start Share input"
    };
    let open = wide("Open RustUnion");
    let desk = wide(desk_label);
    let exit = wide("Exit");
    // SAFETY: `hwnd` is our window; the menu and point are local values and the menu is destroyed
    // after the call. SetForegroundWindow lets the menu close when the user clicks elsewhere.
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, TRAY_MENU_OPEN, PCWSTR(open.as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            TRAY_MENU_TOGGLE_DESK,
            PCWSTR(desk.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_STRING, TRAY_MENU_EXIT, PCWSTR(exit.as_ptr()));
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

fn save_settings(state: &mut AppState) {
    if let Err(error) = state.settings.save(&state.data_dir) {
        state.notice = Some(Notice::error(format!("Could not save settings: {error}")));
    }
    sync_desk_video(state);
}

/// Copies the app's video settings into the shared desk snapshot, so a handed-off window uses
/// the current Settings values (the desk host reads it when a window is handed off).
fn sync_desk_video(state: &AppState) {
    let mut video = state.desk.video.lock().unwrap_or_else(|e| e.into_inner());
    *video = DeskVideo {
        fps: state.settings.fps,
        bitrate_bps: state.settings.bitrate_bps(),
        max_width: state.settings.max_width,
        max_height: state.settings.max_height,
        software: state.settings.software_encoder,
    };
}

/// Rewrites the Windows login entry after a settings change while autostart is on.
fn sync_login_entry(state: &mut AppState) {
    if !state.autostart_active {
        return;
    }
    match autostart::enable_tray() {
        Ok(_) => state.autostart_error = None,
        Err(error) => {
            state.autostart_error = Some(error.clone());
            state.notice = Some(Notice::error(format!(
                "Could not update the sign-in entry: {error}"
            )));
        }
    }
}

fn refresh_autostart(state: &mut AppState) {
    match autostart::status() {
        Ok(status) => {
            state.autostart_active = status.active();
            state.autostart_error = None;
        }
        Err(error) => {
            state.autostart_error = Some(error);
        }
    }
}

/// Replaces an older hidden-host login entry with the tray entry when the app starts, so the
/// Start with Windows switch always means "starts in the notification area with the same code".
fn migrate_legacy_autostart(state: &mut AppState) {
    if !state.autostart_active {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let legacy = autostart::status()
        .ok()
        .and_then(|status| status.command)
        .is_some_and(|command| autostart::is_own_host_command(&command, &exe));
    if legacy && let Err(error) = autostart::enable_tray() {
        state.autostart_error = Some(error);
    }
}

fn enable_autostart(state: &mut AppState) {
    match autostart::enable_tray() {
        Ok(_) => {
            state.autostart_active = true;
            state.autostart_error = None;
            state.notice = Some(Notice::info(
                "RustUnion will start with Windows in the notification area. Sharing uses the same pairing code.",
            ));
        }
        Err(error) => {
            state.autostart_error = Some(error.clone());
            state.notice = Some(Notice::error(format!(
                "Could not turn on Start with Windows: {error}"
            )));
        }
    }
}

fn disable_autostart(state: &mut AppState) {
    match autostart::disable() {
        Ok(()) => {
            state.autostart_active = false;
            state.auto_start_pending = false;
            state.auto_start_retry_at = None;
            state.autostart_error = None;
            state.notice = Some(Notice::info("RustUnion will not start with Windows."));
        }
        Err(error) => {
            state.autostart_error = Some(error.clone());
            state.notice = Some(Notice::error(format!(
                "Could not turn off Start with Windows: {error}"
            )));
        }
    }
}

fn load_sources(state: &mut AppState) {
    match host::list_sources() {
        Ok(rows) => {
            state.sources = rows;
            state.sources_error = None;
        }
        Err(error) => {
            state.sources = Vec::new();
            state.sources_error = Some(error);
        }
    }
    ensure_selection(state);
}

fn ensure_selection(state: &mut AppState) {
    let exists = |id: &str| state.sources.iter().any(|row| row.id == id);
    if !exists(&state.selected_source) {
        if exists(&state.settings.last_source) {
            state.selected_source = state.settings.last_source.clone();
        } else if let Some(first) = state.sources.first() {
            state.selected_source = first
                .id
                .strip_prefix("window:")
                .map(|_| {
                    state
                        .displays
                        .first()
                        .map(|display| display.id.clone())
                        .unwrap_or_else(|| first.id.clone())
                })
                .unwrap_or_else(|| first.id.clone());
        }
    }
    if let Some(index) = state
        .sources
        .iter()
        .position(|row| row.id == state.selected_source)
    {
        if index < state.source_scroll {
            state.source_scroll = index;
        } else if index >= state.source_scroll + VISIBLE_SOURCE_ROWS {
            state.source_scroll = index + 1 - VISIBLE_SOURCE_ROWS;
        }
    }
    let max_scroll = state.sources.len().saturating_sub(VISIBLE_SOURCE_ROWS);
    state.source_scroll = state.source_scroll.min(max_scroll);
}

fn reset_port_field(state: &mut AppState) {
    let text = state.settings.port.to_string();
    state.field_mut(FieldId::Port).set_text(&text);
    state.port_invalid = false;
}

/// Applies the port typed in the Port field. An invalid value either marks the field invalid
/// (while typing) or restores the previous port (when the field is left).
fn apply_port_from_field(state: &mut AppState, restore_if_invalid: bool) {
    if state.focus != Focus::Field(FieldId::Port) && !restore_if_invalid {
        return;
    }
    let text = state.field(FieldId::Port).text();
    match text.parse::<u16>() {
        Ok(port) if port >= MIN_PORT => {
            state.port_invalid = false;
            if port != state.settings.port {
                state.settings.port = port;
                save_settings(state);
                sync_login_entry(state);
            }
        }
        _ => {
            if restore_if_invalid {
                reset_port_field(state);
                state.notice = Some(Notice::error(format!(
                    "Port must be {} to 65535. Kept {}.",
                    MIN_PORT, state.settings.port
                )));
            } else {
                state.port_invalid = true;
            }
        }
    }
}

fn leave_port_if_needed(state: &mut AppState) {
    if state.focus == Focus::Field(FieldId::Port) && state.port_invalid {
        reset_port_field(state);
        state.notice = Some(Notice::error(format!(
            "Port must be {} to 65535. Kept {}.",
            MIN_PORT, state.settings.port
        )));
    }
}

fn toggle_setting(state: &mut AppState, toggle: ToggleId) {
    match toggle {
        ToggleId::AllowLan => {
            state.settings.allow_lan = !state.settings.allow_lan;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::DeskAllowLan => {
            state.settings.desk_allow_lan = !state.settings.desk_allow_lan;
            save_settings(state);
            if state.desk_running() && state.desk_snapshot().role == DeskRole::Host {
                state.notice = Some(Notice::info(
                    "Saved. Stop sharing input and start again to use the new option.",
                ));
            }
        }
        ToggleId::DeskAudio => {
            state.settings.desk_audio = !state.settings.desk_audio;
            save_settings(state);
            if state.desk_running() {
                let text = match state.desk_snapshot().role {
                    DeskRole::Host => {
                        "Saved. Stop sharing input and start again to use the new option."
                    }
                    DeskRole::Client => {
                        "Saved. Stop Use input and start again to use the new option."
                    }
                };
                state.notice = Some(Notice::info(text));
            }
        }
        ToggleId::RemoteInput => {
            state.settings.remote_input = !state.settings.remote_input;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::ShowCursor => {
            state.settings.show_cursor = !state.settings.show_cursor;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::SoftwareEncoder => {
            state.settings.software_encoder = !state.settings.software_encoder;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::Encryption => {
            state.settings.encryption = !state.settings.encryption;
            save_settings(state);
            sync_login_entry(state);
            let text = if state.host_running() || state.desk_running() {
                if state.settings.encryption {
                    "Saved. Stop and start again to encrypt the connection."
                } else {
                    "Saved. Data is sent unencrypted. Stop and start again to use the new option."
                }
            } else if state.settings.encryption {
                "Saved. New connections are encrypted."
            } else {
                "Saved. Session data is sent unencrypted. Use only on a trusted network."
            };
            state.notice = Some(Notice::info(text));
        }
        ToggleId::SoftwareDecoder => {
            state.settings.software_decoder = !state.settings.software_decoder;
            save_settings(state);
        }
        ToggleId::ViewerFullscreen => {
            state.settings.viewer_fullscreen = !state.settings.viewer_fullscreen;
            save_settings(state);
        }
        ToggleId::Autostart => {
            if state.autostart_active {
                disable_autostart(state);
            } else {
                enable_autostart(state);
            }
        }
        ToggleId::DeskAutostart => {
            state.settings.desk_autostart = !state.settings.desk_autostart;
            save_settings(state);
            sync_login_entry(state);
            state.notice = Some(Notice::info(if state.settings.desk_autostart {
                if state.autostart_active {
                    "Share input will start when RustUnion starts at sign-in."
                } else {
                    "Saved. Turn on Start with Windows to run Share input at sign-in."
                }
            } else {
                "Share input will not start at sign-in."
            }));
        }
        ToggleId::Audio => {
            state.settings.audio = !state.settings.audio;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::Clipboard => {
            state.settings.clipboard = !state.settings.clipboard;
            save_settings(state);
            sync_login_entry(state);
        }
        ToggleId::Adaptive => {
            state.settings.adaptive = !state.settings.adaptive;
            save_settings(state);
            sync_login_entry(state);
        }
    }
    if matches!(
        toggle,
        ToggleId::AllowLan
            | ToggleId::RemoteInput
            | ToggleId::ShowCursor
            | ToggleId::SoftwareEncoder
            | ToggleId::Audio
            | ToggleId::Clipboard
            | ToggleId::Adaptive
    ) && state.host_running()
    {
        state.notice = Some(Notice::info(
            "Saved. Stop sharing and start again to use the new options.",
        ));
    }
}

fn select_source(state: &mut AppState, index: usize) {
    let Some(row) = state.sources.get(index) else {
        return;
    };
    let id = row.id.clone();
    let is_display = row.kind == SourceKind::Display;
    state.selected_source = id.clone();
    if is_display && state.settings.last_source != id {
        state.settings.last_source = id;
        save_settings(state);
        sync_login_entry(state);
    }
    if index < state.source_scroll {
        state.source_scroll = index;
    } else if index >= state.source_scroll + VISIBLE_SOURCE_ROWS {
        state.source_scroll = index + 1 - VISIBLE_SOURCE_ROWS;
    }
    state.notice = None;
    if state.host_running() {
        state.notice = Some(Notice::info(
            "Selection changed. Stop sharing and start again to share it.",
        ));
    }
}

fn start_sharing(state: &mut AppState) {
    if state.host.handle.is_some() {
        return;
    }
    state.restart_host = false;
    if state.sources.is_empty() {
        load_sources(state);
    }
    let Some(row) = state
        .sources
        .iter()
        .find(|row| row.id == state.selected_source)
        .cloned()
    else {
        state.notice = Some(Notice::error("Choose a display or window to share first."));
        return;
    };
    let settings = &state.settings;
    let options = HostOptions {
        bind: bind_addr(settings.allow_lan),
        port: settings.port,
        fps: settings.fps,
        bitrate_bps: settings.bitrate_bps(),
        max_width: settings.max_width,
        max_height: settings.max_height,
        cursor: settings.show_cursor,
        input: settings.remote_input,
        record_input: None,
        software: settings.software_encoder,
        encryption: settings.encryption,
        audio: settings.audio,
        clipboard: settings.clipboard,
        adaptive: settings.adaptive,
        once: false,
        code: None,
        approval: Some(Arc::clone(&state.approvals)),
    };
    if let Err(error) = options.validate() {
        state.notice = Some(Notice::error(format!("Could not start sharing: {error}")));
        return;
    }
    let source = SourceChoice {
        id: row.id,
        title: row.title,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let live = Arc::clone(&state.host.live);
    {
        let mut live_guard = live.lock().unwrap_or_else(|e| e.into_inner());
        live_guard.phase = HostPhase::Starting;
        live_guard.addr = None;
        live_guard.last_error = None;
        live_guard.notice = None;
        live_guard.version = live_guard.version.wrapping_add(1);
    }
    let live_thread = Arc::clone(&live);
    let spawned = thread::Builder::new()
        .name("rustunion-host".into())
        .spawn(move || {
            let live_cb = Arc::clone(&live_thread);
            let callback = Box::new(move |event: HostEvent| {
                let mut live_guard = live_cb.lock().unwrap_or_else(|e| e.into_inner());
                live_guard.apply(event);
                live_guard.version = live_guard.version.wrapping_add(1);
            });
            let result = host::run_host_controlled(options, source, stop_thread, callback);
            if let Err(error) = &result {
                let mut live_guard = live_thread.lock().unwrap_or_else(|e| e.into_inner());
                live_guard.phase = HostPhase::Failed {
                    error: error.clone(),
                };
                live_guard.version = live_guard.version.wrapping_add(1);
            }
            result
        });
    match spawned {
        Ok(handle) => {
            state.host.handle = Some(handle);
            state.host.stop = Some(stop);
            state.notice = None;
        }
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not start the sharing task: {error}"
            )));
        }
    }
}

fn stop_sharing(state: &mut AppState) {
    state.restart_host = false;
    state.auto_start_pending = false;
    state.auto_start_retry_at = None;
    if let Some(stop) = &state.host.stop {
        stop.store(true, Ordering::Release);
        state.notice = Some(Notice::info("Stopping sharing..."));
    }
}

/// Replaces the saved host pairing code and applies it to running sharing tasks. A running
/// remote desktop host or Share input stops and starts again with the new code (done on the
/// next UI poll, after the old thread has ended). Use input is not affected.
fn refresh_pairing_code(state: &mut AppState) {
    let code = match config::rotate_host_code(&state.data_dir) {
        Ok(code) => code,
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not create a new pairing code: {error}"
            )));
            return;
        }
    };
    state.code = code;
    let host_running = state.host_running();
    if host_running {
        stop_sharing(state);
        state.restart_host = true;
    }
    let desk_host_running = state.desk_running() && state.desk_snapshot().role == DeskRole::Host;
    if desk_host_running {
        stop_desk(state);
        state.restart_desk_host = true;
    }
    state.notice = Some(Notice::info(if host_running || desk_host_running {
        "New pairing code saved. Restarting sharing with the new code..."
    } else {
        "New pairing code saved. Enter it on the other PC."
    }));
}

/// Bind address for a host: all interfaces when its LAN switch is on, loopback otherwise. The
/// remote desktop host passes `allow_lan`; the mouse & keyboard host passes its own
/// `desk_allow_lan` and does not follow `allow_lan`.
fn bind_addr(allow_lan: bool) -> IpAddr {
    if allow_lan {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

fn start_desk_host(state: &mut AppState) {
    if state.desk.handle.is_some() {
        return;
    }
    state.restart_desk_host = false;
    // A handed-off window streams with the same video settings as the remote desktop host.
    sync_desk_video(state);
    let edge = state.desk.edge;
    let options = DeskHostOptions {
        bind: bind_addr(state.settings.desk_allow_lan),
        port: DESK_DEFAULT_PORT,
        edge,
        code: None,
        name: None,
        approval: Some(Arc::clone(&state.approvals)),
        video: Arc::clone(&state.desk.video),
        encryption: state.settings.encryption,
        audio: state.settings.desk_audio,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let live = Arc::new(Mutex::new(DeskLive::new(DeskRole::Host)));
    {
        let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
        guard.edge = edge;
        guard.phase = DeskPhase::Starting;
        guard.version = 1;
    }
    let live_thread = Arc::clone(&live);
    let spawned = thread::Builder::new()
        .name("rustunion-desk".into())
        .spawn(move || {
            let live_cb = Arc::clone(&live_thread);
            let callback = Box::new(move |event: DeskEvent| {
                let mut guard = live_cb.lock().unwrap_or_else(|e| e.into_inner());
                guard.apply(event);
                guard.version = guard.version.wrapping_add(1);
            });
            let result = crate::desk_win::run_desk_host_controlled(options, stop_thread, callback);
            if let Err(error) = &result {
                let mut guard = live_thread.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_error = Some(error.clone());
                guard.phase = DeskPhase::Failed {
                    error: error.clone(),
                };
                guard.version = guard.version.wrapping_add(1);
            }
            result
        });
    match spawned {
        Ok(handle) => {
            state.desk.handle = Some(handle);
            state.desk.stop = Some(stop);
            state.desk.live = live;
            state.desk.seen_version = 1;
            state.notice = Some(Notice::info(
                "Share input: sharing this PC's mouse and keyboard.",
            ));
        }
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not start the mouse & keyboard task: {error}"
            )));
        }
    }
}

fn start_desk_client(state: &mut AppState) {
    if state.desk.handle.is_some() {
        return;
    }
    let raw_address = state.field(FieldId::DeskAddress).text().trim().to_string();
    if raw_address.is_empty() {
        state.notice = Some(Notice::error(
            "Enter the address of the PC that shares its mouse and keyboard.",
        ));
        state.focus = Focus::Field(FieldId::DeskAddress);
        return;
    }
    if raw_address.chars().any(char::is_whitespace) {
        state.notice = Some(Notice::error("The address must not contain spaces."));
        state.focus = Focus::Field(FieldId::DeskAddress);
        return;
    }
    let raw_code = state.field(FieldId::DeskCode).text();
    let code = if raw_code.trim().is_empty() {
        None
    } else {
        match normalize_code(&raw_code) {
            Ok(canonical) => Some(display_code(&canonical)),
            Err(error) => {
                state.notice = Some(Notice::error(format!("Invalid pairing code: {error}")));
                state.focus = Focus::Field(FieldId::DeskCode);
                return;
            }
        }
    };
    let raw_address = if raw_address.contains(':') {
        raw_address
    } else {
        format!("{raw_address}:{DESK_DEFAULT_PORT}")
    };
    wake_if_recent(state, &raw_address);
    remember_recent(state, "", &raw_address);
    state.desk_client_address = Some(raw_address.clone());
    let options = DeskClientOptions {
        address: raw_address,
        code,
        reconnect: true,
        name: None,
        encryption: state.settings.encryption,
        audio: state.settings.desk_audio,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let live = Arc::new(Mutex::new(DeskLive::new(DeskRole::Client)));
    {
        let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
        guard.edge = state.desk.edge;
        guard.phase = DeskPhase::Starting;
        guard.version = 1;
    }
    let live_thread = Arc::clone(&live);
    let spawned = thread::Builder::new()
        .name("rustunion-desk".into())
        .spawn(move || {
            let live_cb = Arc::clone(&live_thread);
            let callback = Box::new(move |event: DeskEvent| {
                let mut guard = live_cb.lock().unwrap_or_else(|e| e.into_inner());
                guard.apply(event);
                guard.version = guard.version.wrapping_add(1);
            });
            let result =
                crate::desk_win::run_desk_client_controlled(options, stop_thread, callback);
            if let Err(error) = &result {
                let mut guard = live_thread.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_error = Some(error.clone());
                guard.phase = DeskPhase::Failed {
                    error: error.clone(),
                };
                guard.version = guard.version.wrapping_add(1);
            }
            result
        });
    match spawned {
        Ok(handle) => {
            state.desk.handle = Some(handle);
            state.desk.stop = Some(stop);
            state.desk.live = live;
            state.desk.seen_version = 1;
            state.notice = Some(Notice::info("Use input: connecting..."));
        }
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not start the mouse & keyboard task: {error}"
            )));
        }
    }
}

fn stop_desk(state: &mut AppState) {
    state.restart_desk_host = false;
    if let Some(stop) = &state.desk.stop {
        stop.store(true, Ordering::Release);
        state.notice = Some(Notice::info("Stopping mouse & keyboard task..."));
    }
}

fn toggle_desk(state: &mut AppState, role: DeskRole) {
    if state.desk_running() {
        if state.desk_snapshot().role == role {
            stop_desk(state);
        } else {
            let running = match state.desk_snapshot().role {
                DeskRole::Host => "Share input",
                DeskRole::Client => "Use input",
            };
            state.notice = Some(Notice::info(format!("Stop {running} first.")));
        }
    } else if role == DeskRole::Host {
        start_desk_host(state);
    } else {
        start_desk_client(state);
    }
}

/// Decide whether a Find click starts a new search or steps through fresh results.
fn find_decision(scan: &ScanUi, kind: ServiceKind, now: Instant) -> FindDecision {
    let fresh = scan
        .scanned_at
        .and_then(|at| now.checked_duration_since(at))
        .is_some_and(|age| age < SCAN_FRESH);
    if scan.kind == Some(kind) && !scan.found.is_empty() && fresh {
        FindDecision::Step((scan.next + 1) % scan.found.len())
    } else {
        FindDecision::Scan
    }
}

fn address_field_for(kind: ServiceKind) -> FieldId {
    match kind {
        ServiceKind::Desk => FieldId::DeskAddress,
        ServiceKind::Stream => FieldId::Address,
    }
}

/// Start (or reuse) a LAN search for a RustUnion PC of `kind`, without typing an IP address.
fn find_pc(state: &mut AppState, kind: ServiceKind) {
    if state.scan.handle.is_some() {
        state.notice = Some(Notice::info("Already searching the local network..."));
        return;
    }
    match find_decision(&state.scan, kind, Instant::now()) {
        FindDecision::Step(next) => {
            state.scan.next = next;
            // The user asked for the next found PC, so replace whatever is in the field.
            if fill_from_found(state, kind, next, false) {
                auto_connect_after_find(state, kind);
            }
        }
        FindDecision::Scan => {
            let field_before = state.field(address_field_for(kind)).text();
            let spawned = thread::Builder::new()
                .name("rustunion-discover".into())
                .spawn(move || discovery::discover(&[kind], discovery::DISCOVERY_TIMEOUT));
            match spawned {
                Ok(handle) => {
                    state.scan = ScanUi {
                        handle: Some(handle),
                        kind: Some(kind),
                        found: Vec::new(),
                        scanned_at: None,
                        next: 0,
                        field_before,
                    };
                    state.notice = Some(Notice::info(
                        "Searching the local network for RustUnion PCs...",
                    ));
                }
                Err(error) => {
                    state.notice = Some(Notice::error(format!(
                        "Could not start the search: {error}"
                    )));
                }
            }
        }
    }
}

fn short_name(name: &str) -> String {
    const MAX_CHARS: usize = 24;
    if name.chars().count() <= MAX_CHARS {
        name.to_owned()
    } else {
        let mut short: String = name.chars().take(MAX_CHARS - 3).collect();
        short.push_str("...");
        short
    }
}

fn found_notice(found: &Found, index: usize, total: usize) -> String {
    let edge = match found.service {
        Service::Desk { edge } => format!(" (edge {})", edge.name()),
        Service::Stream => String::new(),
    };
    let name = short_name(&found.name);
    let address = found.address();
    if total > 1 {
        format!(
            "Found {} of {}: \"{name}\" at {address}{edge}. Click Find again for the next.",
            index + 1,
            total,
        )
    } else {
        format!("Found \"{name}\" at {address}{edge}.")
    }
}

fn kept_edit_notice(found: &Found) -> String {
    let edge = match found.service {
        Service::Desk { edge } => format!(" (edge {})", edge.name()),
        Service::Stream => String::new(),
    };
    format!(
        "Found \"{}\" at {}{edge}; kept your typed address.",
        short_name(&found.name),
        found.address()
    )
}

/// Put a found PC's address into the matching address field and tell the user what was filled in.
/// With `keep_typed`, an address typed while the search ran is kept instead. Returns true when
/// the address was filled in.
fn fill_from_found(
    state: &mut AppState,
    kind: ServiceKind,
    index: usize,
    keep_typed: bool,
) -> bool {
    let Some(found) = state.scan.found.get(index).cloned() else {
        return false;
    };
    let field = address_field_for(kind);
    let current = state.field(field).text();
    if keep_typed && !current.trim().is_empty() && current != state.scan.field_before {
        state.notice = Some(Notice::info(kept_edit_notice(&found)));
        return false;
    }
    state.field_mut(field).set_text(&found.address());
    state.notice = Some(Notice::info(found_notice(
        &found,
        index,
        state.scan.found.len(),
    )));
    true
}

/// When **Find** found exactly one PC, start connecting at once, so the user only clicks
/// **Approve** on the other PC when the two codes match. With several PCs found, **Find** steps
/// through the list first and the user clicks **Connect**. A cleared code field makes the
/// client use the saved code for that host, or pair on first contact when there is none.
fn auto_connect_allowed(found_count: usize, busy: bool, address_empty: bool) -> bool {
    found_count == 1 && !busy && !address_empty
}

fn auto_connect_after_find(state: &mut AppState, kind: ServiceKind) {
    let address_field = address_field_for(kind);
    let busy = match kind {
        ServiceKind::Desk => state.desk.handle.is_some(),
        ServiceKind::Stream => state.viewer_handle.is_some(),
    };
    if !auto_connect_allowed(
        state.scan.found.len(),
        busy,
        state.field(address_field).text().trim().is_empty(),
    ) {
        return;
    }
    let previous = state.notice.take().map(|notice| notice.text);
    match kind {
        ServiceKind::Desk => {
            state.field_mut(FieldId::DeskCode).set_text("");
            start_desk_client(state);
        }
        ServiceKind::Stream => {
            state.field_mut(FieldId::Code).set_text("");
            connect_viewer(state);
        }
    }
    if let Some(previous) = previous
        && state.notice.as_ref().is_some_and(|notice| !notice.is_error)
        && let Some(notice) = state.notice.take()
    {
        state.notice = Some(Notice::info(format!("{previous} {}", notice.text)));
    }
}

fn no_pc_message(kind: ServiceKind) -> &'static str {
    match kind {
        ServiceKind::Desk => {
            "No sharing PC answered on the local network (check Share input and Windows Firewall)."
        }
        ServiceKind::Stream => {
            "No host PC answered on the local network (check sharing and Windows Firewall)."
        }
    }
}

/// Short state text for the Remote desktop row in the sidebar.
pub(crate) fn remote_status_summary(host_running: bool, viewer_running: bool) -> &'static str {
    match (host_running, viewer_running) {
        (false, false) => "Off",
        (true, false) => "Sharing",
        (false, true) => "Viewer open",
        (true, true) => "Both on",
    }
}

/// Short state text for the Mouse & keyboard row in the sidebar.
pub(crate) fn desk_status_summary(running: bool, role: DeskRole) -> &'static str {
    match (running, role) {
        (false, _) => "Off",
        (true, DeskRole::Host) => "Sharing",
        (true, DeskRole::Client) => "In use",
    }
}

fn copy_to_clipboard(state: &mut AppState, text: &str, what: &str) {
    if crate::uikit::clipboard_set_text(text) {
        state.notice = Some(Notice::info(format!("{what} copied.")));
    } else {
        state.notice = Some(Notice::error("Could not copy: the clipboard is busy."));
    }
}

/// Human-readable text for the update card.
pub(crate) fn update_status_text(phase: &UpdatePhase) -> String {
    match phase {
        UpdatePhase::Idle => "Not checked yet.".into(),
        UpdatePhase::Checking => "Checking GitHub for the newest release...".into(),
        UpdatePhase::Done(UpdateStatus::UpToDate) => {
            format!(
                "RustUnion {} is up to date.",
                update_check::current_version()
            )
        }
        UpdatePhase::Done(UpdateStatus::Newer { version, .. }) => {
            format!("Version {version} is available on GitHub.")
        }
        UpdatePhase::Done(UpdateStatus::Failed(error)) => {
            format!("Could not check for updates: {error}")
        }
    }
}

/// Runs the local self-test on a background thread; the poll timer opens the result modal.
fn start_self_test(state: &mut AppState) {
    let live = Arc::clone(&state.self_test_live);
    {
        let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
        if guard.running {
            state.notice = Some(Notice::info("The self-test is already running..."));
            return;
        }
        guard.running = true;
        guard.result = None;
    }
    state.notice = Some(Notice::info("Running self-test..."));
    let data_dir = state.data_dir.clone();
    let spawned = thread::Builder::new()
        .name("rustunion-selftest".into())
        .spawn(move || {
            let checks = diagnostics::run_self_test(&data_dir);
            let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
            guard.result = Some(checks);
            guard.running = false;
            guard.version = guard.version.wrapping_add(1);
        });
    if let Err(error) = spawned {
        let mut guard = state
            .self_test_live
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.running = false;
        guard.version = guard.version.wrapping_add(1);
        state.notice = Some(Notice::error(format!(
            "Could not start the self-test: {error}"
        )));
    }
}

/// Starts a GitHub release check on a background thread; the poll timer repaints the result.
fn start_update_check(state: &mut AppState) {
    let live = Arc::clone(&state.update_live);
    {
        let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
        if guard.phase == UpdatePhase::Checking {
            return;
        }
        guard.phase = UpdatePhase::Checking;
        guard.version = guard.version.wrapping_add(1);
    }
    let spawned = thread::Builder::new()
        .name("rustunion-update".into())
        .spawn(move || {
            let status =
                update_check::check_status(update_check::current_version(), Duration::from_secs(5));
            let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
            guard.phase = UpdatePhase::Done(status);
            guard.version = guard.version.wrapping_add(1);
        });
    if let Err(error) = spawned {
        let mut guard = state.update_live.lock().unwrap_or_else(|e| e.into_inner());
        guard.phase = UpdatePhase::Done(UpdateStatus::Failed(format!(
            "could not start the check: {error}"
        )));
        guard.version = guard.version.wrapping_add(1);
    }
}

fn current_download_url(state: &AppState) -> Option<String> {
    let live = state.update_live.lock().unwrap_or_else(|e| e.into_inner());
    match &live.phase {
        UpdatePhase::Done(UpdateStatus::Newer { url, .. }) => Some(url.clone()),
        _ => None,
    }
}

/// True when `url` is an HTTPS page under the RustUnion GitHub repository.
fn valid_release_url(url: &str) -> bool {
    let prefix = "https://github.com/cronner/RustUnion/";
    url.len() <= 512
        && url
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        && !url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

fn open_url(hwnd: HWND, url: &str) -> bool {
    if !valid_release_url(url) {
        return false;
    }
    let file = wide(url);
    // SAFETY: the operation and file strings are live NUL-terminated UTF-16 buffers for the
    // duration of the call, `hwnd` is our window and the remaining string parameters are null.
    let result = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        )
    };
    result.0 as isize > 32
}

/// True when this process has an elevated administrator token.
fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no cleanup; OpenProcessToken
    // writes an owned token handle that is closed below; the buffer is a live TOKEN_ELEVATION.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        result.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Relaunches RustUnion elevated through UAC and closes this instance once the new one starts.
fn restart_as_admin(hwnd: HWND, state: &mut AppState) {
    if state.elevated {
        state.notice = Some(Notice::info(
            "RustUnion is already running as administrator.",
        ));
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        state.notice = Some(Notice::error(
            "Could not find the RustUnion program to restart.",
        ));
        return;
    };
    let file = wide(&exe.to_string_lossy());
    let parameters = wide("--elevated-restart");
    // SAFETY: the verb, program path and parameter strings are live NUL-terminated UTF-16
    // buffers for the duration of the call; no window parent or directory is needed.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(file.as_ptr()),
            PCWSTR(parameters.as_ptr()),
            PCWSTR::null(),
            SW_SHOW,
        )
    };
    if result.0 as isize > 32 {
        state.notice = Some(Notice::info("Restarting as administrator..."));
        // SAFETY: `hwnd` is our app window; closing follows the normal stop path.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    } else {
        state.notice = Some(Notice::error(
            "Could not restart as administrator. UAC was cancelled or access was denied.",
        ));
    }
}

/// Host part of an address (`HOST:PORT` -> `HOST`); IPv6 literals in brackets keep their host.
fn recent_host(address: &str) -> &str {
    let trimmed = address.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(trimmed);
    }
    match trimmed.rsplit_once(':') {
        Some((host, port))
            if !host.contains(':')
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            host
        }
        _ => trimmed,
    }
}

/// Splits `HOST:PORT` into host and optional numeric port. IPv6 literals keep their host.
fn recent_parts(address: &str) -> (&str, Option<&str>) {
    let trimmed = address.trim();
    let host = recent_host(trimmed);
    if host.len() == trimmed.len() {
        return (host, None);
    }
    let port = trimmed
        .rsplit_once(':')
        .map(|(_, port)| port)
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    (host, port)
}

/// True when the two addresses name the same PC and port. A stored address without a port
/// (older entries) matches any port for that host.
fn recent_matches(pc_address: &str, address: &str) -> bool {
    let (pc_host, pc_port) = recent_parts(pc_address);
    let (host, port) = recent_parts(address);
    if !pc_host.eq_ignore_ascii_case(host) {
        return false;
    }
    match (pc_port, port) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// True when the address uses the given port or has no port (older entries are shown on both
/// pages and connect on the page's default port).
fn recent_uses_port(address: &str, port: u16) -> bool {
    match recent_parts(address).1 {
        Some(stored) => stored == port.to_string(),
        None => true,
    }
}

/// Fixed list of state indices of Recent PCs entries, built without a heap allocation.
pub(crate) struct RecentIndices {
    items: [usize; recent::MAX_RECENT],
    len: usize,
}

impl RecentIndices {
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, usize> {
        self.items[..self.len].iter()
    }
}

impl IntoIterator for RecentIndices {
    type Item = usize;
    type IntoIter = std::iter::Take<std::array::IntoIter<usize, { recent::MAX_RECENT }>>;

    fn into_iter(self) -> Self::IntoIter {
        let len = self.len;
        self.items.into_iter().take(len)
    }
}

/// State indices of the Recent PCs entries shown on Connect (stream port, `desk == false`) or
/// Use input (desk port, `desk == true`).
pub(crate) fn recent_indices(state: &AppState, desk: bool) -> RecentIndices {
    let port = if desk {
        DESK_DEFAULT_PORT
    } else {
        state.settings.port
    };
    let mut out = RecentIndices {
        items: [0; recent::MAX_RECENT],
        len: 0,
    };
    for (index, pc) in state.recent.iter().enumerate() {
        if recent_uses_port(&pc.address, port) {
            out.items[out.len] = index;
            out.len += 1;
            if out.len == recent::MAX_RECENT {
                break;
            }
        }
    }
    out
}

fn host_ipv4(address: &str) -> Option<Ipv4Addr> {
    recent_host(address).parse::<Ipv4Addr>().ok()
}

fn save_recent(state: &mut AppState) {
    let path = recent::recent_path(&state.data_dir);
    if let Err(error) = recent::save(&path, &state.recent) {
        log::warn!("could not save recent PCs: {error}");
    }
}

/// Adds or updates a PC in the Recent PCs list and saves it.
fn remember_recent(state: &mut AppState, name: &str, address: &str) {
    let address = address.trim();
    if address.is_empty() {
        return;
    }
    let name = if name.trim().is_empty() {
        address.to_owned()
    } else {
        name.trim().to_owned()
    };
    let existing_mac = state
        .recent
        .iter()
        .find(|pc| recent_matches(&pc.address, address))
        .and_then(|pc| pc.mac.clone());
    let entry = RecentPc {
        name,
        address: address.to_owned(),
        mac: existing_mac,
        last_used: recent::now_unix(),
    };
    recent::add(&mut state.recent, entry, recent::MAX_RECENT);
    // Collapse duplicates that only differ in how the same host and port are written.
    let mut unique: Vec<RecentPc> = Vec::new();
    for pc in state.recent.drain(..) {
        if !unique
            .iter()
            .any(|kept| recent_matches(&kept.address, &pc.address))
        {
            unique.push(pc);
        }
    }
    state.recent = unique;
    save_recent(state);
}

fn update_recent_name(state: &mut AppState, address: &str, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let mut changed = false;
    if let Some(pc) = state
        .recent
        .iter_mut()
        .find(|pc| recent_matches(&pc.address, address))
        && pc.name != name
    {
        pc.name = name.to_owned();
        changed = true;
    }
    if changed {
        save_recent(state);
    }
}

/// Resolves a missing MAC address over ARP, saves it, and sends the Wake-on-LAN packet on a
/// background thread so the UI thread never blocks on ARP.
fn spawn_wake_lookup(data_dir: PathBuf, pc_address: String, ip: Ipv4Addr) -> std::io::Result<()> {
    thread::Builder::new()
        .name("rustunion-wol".into())
        .spawn(move || {
            let Some(mac) = wol::resolve_mac(ip) else {
                log::warn!("Could not find the MAC address for {pc_address} for Wake-on-LAN");
                return;
            };
            let path = recent::recent_path(&data_dir);
            let mut pcs = recent::load(&path);
            if let Some(entry) = pcs
                .iter_mut()
                .find(|entry| recent_matches(&entry.address, &pc_address))
            {
                entry.mac = Some(wol::format_mac(mac));
                if let Err(error) = recent::save(&path, &pcs) {
                    log::warn!("could not save MAC address for {pc_address}: {error}");
                }
            }
            match wol::wake(mac) {
                Ok(()) => log::info!(
                    "Sent Wake-on-LAN to {pc_address} ({})",
                    wol::format_mac(mac)
                ),
                Err(error) => log::warn!("Wake-on-LAN to {pc_address} failed: {error}"),
            }
        })?;
    Ok(())
}

/// Sends a Wake-on-LAN packet to a Recent PC. A stored MAC wakes at once; otherwise the MAC is
/// resolved over ARP on a background thread so the UI thread never blocks.
fn wake_recent(state: &mut AppState, index: usize) {
    let Some(pc) = state.recent.get(index).cloned() else {
        return;
    };
    let name = if pc.name.is_empty() {
        pc.address.clone()
    } else {
        pc.name.clone()
    };
    if let Some(mac) = pc.mac.as_deref().and_then(wol::parse_mac) {
        let shown = wol::format_mac(mac);
        match wol::wake(mac) {
            Ok(()) => {
                state.notice = Some(Notice::info(format!(
                    "Wake-on-LAN packet sent to {name} ({shown})."
                )));
            }
            Err(error) => {
                state.notice = Some(Notice::error(format!(
                    "Could not send Wake-on-LAN: {error}"
                )));
            }
        }
        return;
    }
    let Some(ip) = host_ipv4(&pc.address) else {
        state.notice = Some(Notice::error(format!(
            "Could not find the MAC address for {}. Wake-on-LAN needs the PC to be on the same local network or its MAC saved.",
            pc.address
        )));
        return;
    };
    match spawn_wake_lookup(state.data_dir.clone(), pc.address.clone(), ip) {
        Ok(()) => {
            state.notice = Some(Notice::info(format!(
                "Looking up the MAC address for {name} and sending Wake-on-LAN..."
            )));
        }
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not start the Wake-on-LAN lookup: {error}"
            )));
        }
    }
}

/// Wakes a remembered PC before connecting. A stored MAC is used at once; a missing MAC for an
/// IPv4 address is resolved and saved on a background thread so the UI does not block.
fn wake_if_recent(state: &mut AppState, address: &str) {
    let Some(pc) = state
        .recent
        .iter()
        .find(|pc| recent_matches(&pc.address, address))
        .cloned()
    else {
        return;
    };
    if let Some(mac) = pc.mac.as_deref().and_then(wol::parse_mac) {
        match wol::wake(mac) {
            Ok(()) => log::info!(
                "Sent Wake-on-LAN to {} ({})",
                pc.address,
                wol::format_mac(mac)
            ),
            Err(error) => log::warn!("Wake-on-LAN to {} failed: {error}", pc.address),
        }
        return;
    }
    let Some(ip) = host_ipv4(&pc.address) else {
        return;
    };
    if let Err(error) = spawn_wake_lookup(state.data_dir.clone(), pc.address.clone(), ip) {
        log::warn!("could not start the Wake-on-LAN lookup: {error}");
    }
}

fn connect_viewer(state: &mut AppState) {
    if state.viewer_handle.is_some() {
        state.notice = Some(Notice::info(
            "The viewer is already open. Press Ctrl+Alt+Q in the viewer to close it.",
        ));
        return;
    }
    let raw_address = state.field(FieldId::Address).text().trim().to_string();
    if raw_address.is_empty() {
        state.notice = Some(Notice::error(
            "Enter the host address, for example 192.168.1.20:4252.",
        ));
        state.focus = Focus::Field(FieldId::Address);
        return;
    }
    if raw_address.chars().any(char::is_whitespace) {
        state.notice = Some(Notice::error("The host address must not contain spaces."));
        state.focus = Focus::Field(FieldId::Address);
        return;
    }
    let address = if raw_address.contains(':') {
        raw_address
    } else {
        format!("{raw_address}:{}", state.settings.port)
    };
    // An empty code means the PCs have not paired yet: the viewer pairs on first contact, both
    // PCs show the same confirmation code, and the host's pairing code is saved after approval.
    let raw_code = state.field(FieldId::Code).text().trim().to_string();
    let (address, code) = if raw_code.is_empty() {
        state.field_mut(FieldId::Address).set_text(&address);
        (address, None)
    } else {
        let canonical = match normalize_code(&raw_code) {
            Ok(code) => code,
            Err(error) => {
                state.notice = Some(Notice::error(format!("Invalid pairing code: {error}")));
                state.focus = Focus::Field(FieldId::Code);
                return;
            }
        };
        let shown = display_code(&canonical);
        // A field that still holds the saved code for this address uses the saved profile
        // without --code, so the viewer can fall back to pairing when the host no longer
        // accepts that code (for example after New code). A different typed code is passed
        // as given and saved.
        let saved = config::load_viewer_profile(&state.data_dir)
            .ok()
            .flatten()
            .filter(|profile| {
                profile.address.eq_ignore_ascii_case(&address)
                    && normalize_code(&profile.code)
                        .map(|c| display_code(&c) == shown)
                        .unwrap_or(false)
            });
        if let Some(profile) = saved {
            state.field_mut(FieldId::Address).set_text(&profile.address);
            state.field_mut(FieldId::Code).set_text(&profile.code);
            (profile.address, None)
        } else {
            let profile = match config::save_viewer_profile(&state.data_dir, &address, &shown) {
                Ok(profile) => profile,
                Err(error) => {
                    state.notice = Some(Notice::error(error));
                    return;
                }
            };
            state.field_mut(FieldId::Address).set_text(&profile.address);
            state.field_mut(FieldId::Code).set_text(&profile.code);
            (profile.address, Some(profile.code))
        }
    };
    wake_if_recent(state, &address);
    remember_recent(state, "", &address);
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            state.notice = Some(Notice::error(format!(
                "Could not find the RustUnion program: {error}"
            )));
            return;
        }
    };
    let mut command = Command::new(exe);
    command
        .arg("view")
        .arg(&address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(code) = &code {
        command.arg("--code").arg(code);
    }
    if state.settings.software_decoder {
        command.arg("--software");
    }
    if state.settings.viewer_fullscreen {
        command.arg("--fullscreen");
    }
    if !state.settings.encryption {
        command.arg("--no-encryption");
    }
    match command.spawn() {
        Ok(child) => {
            state.viewer_handle = Some(child);
            state.notice = Some(Notice::info(
                "Viewer opened. Press Ctrl+Alt+Q in the viewer to close it.",
            ));
        }
        Err(error) => {
            state.notice = Some(Notice::error(format!("Could not open the viewer: {error}")));
        }
    }
}

/// Chooses the edge where the other PC sits. While Share input is running, the edge of the
/// active session is fixed, so the change is refused with a notice.
fn set_desk_edge(state: &mut AppState, edge: Edge) {
    if state.desk.edge == edge {
        return;
    }
    if state.desk_running() {
        state.notice = Some(Notice::info("Stop Share input before changing the edge."));
    } else {
        state.desk.edge = edge;
        state.notice = None;
    }
}

/// Starts dragging the Other PC screen with the button down at `(x, y)` in client pixels.
fn start_desk_drag(state: &mut AppState, x: i32, y: i32) {
    let l = Layout::new(state.dpi);
    let tile = crate::app_view::desk_other_rect(state, l);
    let edge = state.desk.edge;
    state.desk_drag = Some(DeskEdgeDrag {
        grab: (x - tile.left, y - tile.top),
        pointer: (x, y),
        origin: edge,
        candidate: edge,
    });
}

/// Position of `edge` in `Edge::ALL`, the order of the edge buttons.
fn desk_edge_index(edge: Edge) -> usize {
    Edge::ALL.iter().position(|&e| e == edge).unwrap_or(0)
}

/// Ends a drag of the Other PC screen at `(x, y)` in client pixels and picks the edge under
/// the pointer.
fn finish_desk_drag(state: &mut AppState, x: i32, y: i32) {
    let candidate = crate::app_view::desk_drag_candidate(state, (x, y));
    state.desk_drag = None;
    if let Some(edge) = candidate {
        set_desk_edge(state, edge);
    }
    // Keep keyboard focus on the button for the edge that was chosen, so Space or Enter does
    // not put the edge back to where the drag started.
    state.focus = Focus::Target(Target::SegmentDeskEdge(desk_edge_index(state.desk.edge)));
}

/// Answers the approval prompt with Approve or Deny and moves on to the next waiting request.
fn answer_approval(state: &mut AppState, approve: bool) {
    if let Some(pending) = state.pending_approval.take() {
        state.approvals.answer(pending.id, approve);
    }
    state.hot = None;
    state.pressed = None;
    state.pending_approval = state.approvals.pending();
    state.approvals_seen = state.approvals.version();
    state.focus = if state.pending_approval.is_some() {
        Focus::Target(Target::ApprovalApprove)
    } else {
        Focus::None
    };
}

fn activate(state: &mut AppState, hwnd: HWND, target: Target) {
    match target {
        Target::Nav(page) => {
            if page != Page::Settings {
                apply_port_from_field(state, true);
            }
            state.page = page;
            state.notice = None;
            if page == Page::Settings {
                refresh_autostart(state);
            }
            if page == Page::Share && state.sources.is_empty() {
                load_sources(state);
            }
        }
        Target::StartStopSharing => {
            if state.host_running() {
                stop_sharing(state);
            } else {
                state.auto_start_pending = false;
                state.auto_start_retry_at = None;
                start_sharing(state);
            }
        }
        Target::SourceRow(index) => select_source(state, index),
        Target::RefreshSources => {
            load_sources(state);
            state.notice = Some(Notice::info("Source list refreshed."));
        }
        Target::CopyCode => {
            let code = state.code.clone();
            copy_to_clipboard(state, &code, "Pairing code");
        }
        Target::CopyAddress => {
            let address = state.connect_address();
            copy_to_clipboard(state, &address, "Address");
        }
        Target::RefreshCode => refresh_pairing_code(state),
        Target::SettingsTab(index) => {
            if let Some(&tab) = SettingsTab::ALL.get(index) {
                state.settings_tab = tab;
                state.notice = None;
                if let Focus::Target(Target::SettingsTab(_)) = state.focus {
                    state.focus = Focus::Target(Target::SettingsTab(index));
                }
            }
        }
        Target::Connect => connect_viewer(state),
        Target::DeskShareToggle => toggle_desk(state, DeskRole::Host),
        Target::DeskConnectToggle => toggle_desk(state, DeskRole::Client),
        Target::ApprovalApprove => answer_approval(state, true),
        Target::ApprovalDeny => answer_approval(state, false),
        Target::FindDeskHost => find_pc(state, ServiceKind::Desk),
        Target::FindStreamHost => find_pc(state, ServiceKind::Stream),
        Target::SegmentPreset(index) => {
            let Some(&preset) = QualityPreset::ALL.get(index) else {
                return;
            };
            state.settings.apply_preset(preset);
            save_settings(state);
            sync_login_entry(state);
            if state.host_running() {
                stop_sharing(state);
                state.restart_host = true;
                state.notice = Some(Notice::info(format!(
                    "{} preset applied. Restarting sharing...",
                    preset.title()
                )));
            } else {
                state.notice = Some(Notice::info(format!("{} preset applied.", preset.title())));
            }
        }
        Target::CheckUpdates => {
            start_update_check(state);
            state.notice = Some(Notice::info("Checking GitHub for the newest release..."));
        }
        Target::OpenDownload => {
            if let Some(url) = current_download_url(state)
                && !open_url(hwnd, &url)
            {
                state.notice = Some(Notice::error("Could not open the download page."));
            }
        }
        Target::RunSelfTest => start_self_test(state),
        Target::ViewLog => {
            state.log_modal = Some(LogModal {
                scroll_from_bottom: 0,
            });
            state.focus = Focus::Target(Target::CloseModal);
            state.hot = None;
            state.pressed = None;
        }
        Target::CopyLog => {
            let text = logbuf::recent_lines().join("\r\n");
            if text.is_empty() {
                state.notice = Some(Notice::info("The log is empty."));
            } else {
                copy_to_clipboard(state, &text, "Log");
            }
        }
        Target::ClearLog => {
            logbuf::clear();
            if let Some(modal) = state.log_modal.as_mut() {
                modal.scroll_from_bottom = 0;
            }
            state.notice = Some(Notice::info("Log cleared."));
        }
        Target::CloseModal => {
            state.log_modal = None;
            state.diag_modal = None;
            state.focus = Focus::None;
            state.hot = None;
            state.pressed = None;
        }
        Target::RestartAdmin => restart_as_admin(hwnd, state),
        Target::RecentPc(index) => {
            let Some(pc) = state.recent.get(index).cloned() else {
                return;
            };
            let field = match state.page {
                Page::Connect => FieldId::Address,
                Page::UseInput => FieldId::DeskAddress,
                _ => return,
            };
            state.field_mut(field).set_text(&pc.address);
            state.focus = Focus::Field(field);
            state.notice = Some(Notice::info(format!("Filled in {}.", pc.address)));
        }
        Target::WakeRecent(index) => wake_recent(state, index),
        Target::SegmentDeskEdge(index) => {
            if let Some(&edge) = Edge::ALL.get(index) {
                set_desk_edge(state, edge);
            }
        }
        // The Other PC screen is dragged in the diagram; a click or key press there does nothing.
        Target::DeskOtherScreen => {}
        Target::Field(_) => {}
        Target::Toggle(toggle) => toggle_setting(state, toggle),
        Target::SegmentFps(index) => {
            if let Some(&fps) = FPS_CHOICES.get(index)
                && state.settings.fps != fps
            {
                state.settings.fps = fps;
                save_settings(state);
                sync_login_entry(state);
                if state.host_running() {
                    state.notice = Some(Notice::info(
                        "Saved. Stop sharing and start again to use the new options.",
                    ));
                }
            }
        }
        Target::SegmentBitrate(index) => {
            if let Some(&bitrate) = BITRATE_CHOICES.get(index)
                && state.settings.bitrate_mbps != bitrate
            {
                state.settings.bitrate_mbps = bitrate;
                save_settings(state);
                sync_login_entry(state);
                if state.host_running() {
                    state.notice = Some(Notice::info(
                        "Saved. Stop sharing and start again to use the new options.",
                    ));
                }
            }
        }
        Target::SegmentMaxSize(index) => {
            if let Some(&(width, height)) = MAX_SIZE_CHOICES.get(index)
                && (state.settings.max_width, state.settings.max_height) != (width, height)
            {
                state.settings.max_width = width;
                state.settings.max_height = height;
                save_settings(state);
                sync_login_entry(state);
                if state.host_running() {
                    state.notice = Some(Notice::info(
                        "Saved. Stop sharing and start again to use the new options.",
                    ));
                }
            }
        }
        Target::DisplayTile(index) => {
            let Some(display) = state.displays.get(index) else {
                return;
            };
            let id = display.id.clone();
            state.selected_source = id.clone();
            if state.settings.last_source != id {
                state.settings.last_source = id;
                save_settings(state);
                sync_login_entry(state);
            }
            state.notice = None;
            if state.host_running() {
                state.notice = Some(Notice::info(
                    "Selection changed. Stop sharing and start again to share it.",
                ));
            }
        }
        Target::DisplayShareButton => {
            if state.host_running() {
                stop_sharing(state);
            } else {
                let index = state
                    .selected_display_index()
                    .or_else(|| state.displays.iter().position(|d| d.primary))
                    .unwrap_or(0);
                if let Some(display) = state.displays.get(index) {
                    let id = display.id.clone();
                    state.selected_source = id.clone();
                    if state.settings.last_source != id {
                        state.settings.last_source = id;
                        save_settings(state);
                        sync_login_entry(state);
                    }
                    state.auto_start_pending = false;
                    state.auto_start_retry_at = None;
                    start_sharing(state);
                } else {
                    state.notice = Some(Notice::error("No display found to share."));
                }
            }
        }
    }
    invalidate(hwnd);
}

fn focus_order(state: &AppState) -> Vec<Focus> {
    // While an incoming connection waits for approval, only its two buttons have focus.
    if state.pending_approval.is_some() {
        return vec![
            Focus::Target(Target::ApprovalApprove),
            Focus::Target(Target::ApprovalDeny),
        ];
    }
    if state.log_modal.is_some() {
        return vec![
            Focus::Target(Target::CloseModal),
            Focus::Target(Target::CopyLog),
            Focus::Target(Target::ClearLog),
        ];
    }
    if state.diag_modal.is_some() {
        return vec![Focus::Target(Target::CloseModal)];
    }
    let mut order = Vec::new();
    match state.page {
        Page::Share => {
            order.push(Focus::Target(Target::StartStopSharing));
            order.push(Focus::Target(Target::RefreshSources));
            let (start, count) = state.visible_source_range();
            for index in start..start + count {
                order.push(Focus::Target(Target::SourceRow(index)));
            }
            order.push(Focus::Target(Target::CopyCode));
            order.push(Focus::Target(Target::RefreshCode));
            order.push(Focus::Target(Target::CopyAddress));
        }
        Page::Connect => {
            order.push(Focus::Field(FieldId::Address));
            order.push(Focus::Target(Target::FindStreamHost));
            order.push(Focus::Field(FieldId::Code));
            order.push(Focus::Target(Target::Toggle(ToggleId::ViewerFullscreen)));
            order.push(Focus::Target(Target::Connect));
            for index in recent_indices(state, false) {
                order.push(Focus::Target(Target::RecentPc(index)));
                order.push(Focus::Target(Target::WakeRecent(index)));
            }
        }
        Page::Displays => {
            for index in 0..state.displays.len() {
                order.push(Focus::Target(Target::DisplayTile(index)));
            }
            order.push(Focus::Target(Target::DisplayShareButton));
        }
        Page::ShareInput => {
            for index in 0..Edge::ALL.len() {
                order.push(Focus::Target(Target::SegmentDeskEdge(index)));
            }
            order.push(Focus::Target(Target::DeskShareToggle));
            order.push(Focus::Target(Target::RefreshCode));
            order.push(Focus::Target(Target::Toggle(ToggleId::DeskAllowLan)));
        }
        Page::UseInput => {
            order.push(Focus::Field(FieldId::DeskAddress));
            order.push(Focus::Target(Target::FindDeskHost));
            order.push(Focus::Field(FieldId::DeskCode));
            order.push(Focus::Target(Target::DeskConnectToggle));
            for index in recent_indices(state, true) {
                order.push(Focus::Target(Target::RecentPc(index)));
                order.push(Focus::Target(Target::WakeRecent(index)));
            }
        }
        Page::Settings => {
            for index in 0..SettingsTab::ALL.len() {
                order.push(Focus::Target(Target::SettingsTab(index)));
            }
            match state.settings_tab {
                SettingsTab::RemoteDesktop => {
                    order.push(Focus::Field(FieldId::Port));
                    for toggle in [
                        ToggleId::AllowLan,
                        ToggleId::RemoteInput,
                        ToggleId::ShowCursor,
                        ToggleId::SoftwareEncoder,
                        ToggleId::Encryption,
                    ] {
                        order.push(Focus::Target(Target::Toggle(toggle)));
                    }
                    for index in 0..QualityPreset::ALL.len() {
                        order.push(Focus::Target(Target::SegmentPreset(index)));
                    }
                    order.push(Focus::Target(Target::Toggle(ToggleId::Adaptive)));
                    for index in 0..FPS_CHOICES.len() {
                        order.push(Focus::Target(Target::SegmentFps(index)));
                    }
                    for index in 0..BITRATE_CHOICES.len() {
                        order.push(Focus::Target(Target::SegmentBitrate(index)));
                    }
                    for index in 0..MAX_SIZE_CHOICES.len() {
                        order.push(Focus::Target(Target::SegmentMaxSize(index)));
                    }
                    for toggle in [
                        ToggleId::ViewerFullscreen,
                        ToggleId::SoftwareDecoder,
                        ToggleId::Audio,
                        ToggleId::Clipboard,
                        ToggleId::Autostart,
                        ToggleId::DeskAutostart,
                    ] {
                        order.push(Focus::Target(Target::Toggle(toggle)));
                    }
                }
                SettingsTab::MouseKeyboard => {
                    order.push(Focus::Target(Target::Toggle(ToggleId::DeskAllowLan)));
                    order.push(Focus::Target(Target::Toggle(ToggleId::DeskAudio)));
                }
                SettingsTab::Tools => {
                    order.push(Focus::Target(Target::CheckUpdates));
                    if current_download_url(state).is_some() {
                        order.push(Focus::Target(Target::OpenDownload));
                    }
                    order.push(Focus::Target(Target::RunSelfTest));
                    order.push(Focus::Target(Target::ViewLog));
                    order.push(Focus::Target(Target::CopyLog));
                    order.push(Focus::Target(Target::ClearLog));
                    if !state.elevated {
                        order.push(Focus::Target(Target::RestartAdmin));
                    }
                }
            }
        }
    }
    for page in Page::ALL {
        order.push(Focus::Target(Target::Nav(page)));
    }
    order
}

fn move_focus(hwnd: HWND, state: &mut AppState, delta: i32) {
    let order = focus_order(state);
    if order.is_empty() {
        return;
    }
    let current = match state.focus {
        Focus::None => None,
        focus => order.iter().position(|item| *item == focus),
    };
    let next = match current {
        Some(index) => (index as i32 + delta).rem_euclid(order.len() as i32) as usize,
        None => {
            if delta >= 0 {
                0
            } else {
                order.len() - 1
            }
        }
    };
    let new_focus = order[next];
    if state.focus == Focus::Field(FieldId::Port) && new_focus != Focus::Field(FieldId::Port) {
        leave_port_if_needed(state);
    }
    state.focus = new_focus;
    state.caret_blink_on = true;
    state.timer_ticks = 0;
    if let Focus::Field(id) = new_focus {
        ensure_field_caret_visible(hwnd, state, id);
    }
}

fn targets(state: &AppState) -> crate::app_view::Targets {
    crate::app_view::targets(state)
}

fn hit_test(state: &AppState, x: i32, y: i32) -> Option<Target> {
    targets(state)
        .into_iter()
        .rev()
        .find(|(rect, _)| crate::uikit::contains(rect, x, y))
        .map(|(_, target)| target)
}

fn target_rect(state: &AppState, wanted: Target) -> Option<RECT> {
    targets(state)
        .into_iter()
        .find(|(_, target)| *target == wanted)
        .map(|(rect, _)| rect)
}

fn caret_from_x(hwnd: HWND, state: &AppState, id: FieldId, rect: RECT, x: i32) -> usize {
    let layout = Layout::new(state.dpi);
    let field = state.field(id);
    // SAFETY: `hwnd` is our window and the returned DC is released again in this function.
    let hdc = unsafe { GetDC(Some(hwnd)) };
    let scroll = crate::app_view::field_scroll_px(hdc, layout, field, id, rect, true);
    let origin = rect.left + layout.px(12);
    let local_x = x - origin + scroll;
    let mut best = 0usize;
    let mut best_diff = i64::from(local_x).abs();
    for index in 1..=field.len() {
        let width = crate::app_view::measure_field_text(hdc, layout, id, &field.prefix(index));
        let diff = (i64::from(width) - i64::from(local_x)).abs();
        if diff < best_diff {
            best = index;
            best_diff = diff;
        }
    }
    // SAFETY: `hdc` came from GetDC for `hwnd`.
    unsafe {
        let _ = ReleaseDC(Some(hwnd), hdc);
    }
    best
}

fn ensure_field_caret_visible(hwnd: HWND, state: &mut AppState, id: FieldId) {
    let Some(rect) = target_rect(state, Target::Field(id)) else {
        return;
    };
    let layout = Layout::new(state.dpi);
    // SAFETY: `hwnd` is our window and the DC is released before returning.
    let hdc = unsafe { GetDC(Some(hwnd)) };
    let caret_x = crate::app_view::measure_field_text(
        hdc,
        layout,
        id,
        &state.field(id).prefix(state.field(id).caret()),
    );
    let total = crate::app_view::measure_field_text(hdc, layout, id, &state.field(id).text());
    // SAFETY: `hdc` came from GetDC for `hwnd`.
    unsafe {
        let _ = ReleaseDC(Some(hwnd), hdc);
    }
    let origin = rect.left + layout.px(12);
    let avail = (rect.right - layout.px(12)) - origin;
    let max_scroll = (total - avail).max(0);
    let field = state.field_mut(id);
    if caret_x - field.scroll > avail - layout.px(2) {
        field.scroll = caret_x - (avail - layout.px(2));
    }
    if caret_x - field.scroll < 0 {
        field.scroll = caret_x;
    }
    field.scroll = field.scroll.clamp(0, max_scroll.max(0));
}

fn insert_into_field(hwnd: HWND, state: &mut AppState, id: FieldId, text: &str) -> bool {
    let before = state.field(id).text();
    state.field_mut(id).insert_text(id, text);
    if state.field(id).text() == before {
        return false;
    }
    state.caret_blink_on = true;
    state.timer_ticks = 0;
    ensure_field_caret_visible(hwnd, state, id);
    if id == FieldId::Port {
        apply_port_from_field(state, false);
    }
    true
}

fn handle_field_key(hwnd: HWND, state: &mut AppState, vk: u16, lparam: LPARAM) -> bool {
    let Focus::Field(id) = state.focus else {
        return false;
    };
    // SAFETY: GetKeyState only reads the current keyboard state.
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    // SAFETY: GetKeyState only reads the current keyboard state.
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
    let repeat = (lparam.0 & 0x4000_0000) != 0;
    let mut text_changed = false;
    let mut selection_changed = false;
    match vk {
        VK_KEY_A if ctrl => {
            if !repeat {
                state.field_mut(id).select_all();
                selection_changed = true;
            }
        }
        VK_KEY_C if ctrl && !repeat => {
            if let Some(text) = state.field(id).selected_text() {
                crate::uikit::clipboard_set_text(&text);
            }
        }
        VK_KEY_X if ctrl && !repeat => {
            if let Some(text) = state.field_mut(id).cut() {
                crate::uikit::clipboard_set_text(&text);
                text_changed = true;
            }
        }
        VK_KEY_V if ctrl && !repeat => {
            if let Some(text) = crate::uikit::clipboard_get_text() {
                text_changed = insert_into_field(hwnd, state, id, &text);
            }
        }
        key if key == VK_BACK.0 => {
            text_changed = state.field_mut(id).backspace();
        }
        key if key == VK_DELETE.0 => {
            text_changed = state.field_mut(id).delete_forward();
        }
        key if key == VK_LEFT.0 => {
            state.field_mut(id).move_left(shift);
            selection_changed = true;
        }
        key if key == VK_RIGHT.0 => {
            state.field_mut(id).move_right(shift);
            selection_changed = true;
        }
        key if key == VK_HOME.0 => {
            state.field_mut(id).home(shift);
            selection_changed = true;
        }
        key if key == VK_END.0 => {
            state.field_mut(id).end(shift);
            selection_changed = true;
        }
        key if key == VK_TAB.0 => {
            if !repeat {
                if id == FieldId::Port {
                    apply_port_from_field(state, true);
                }
                state.show_focus_ring = true;
                move_focus(hwnd, state, if shift { -1 } else { 1 });
                invalidate(hwnd);
            }
            return true;
        }
        key if key == VK_RETURN.0 => {
            if !repeat {
                if id == FieldId::Port {
                    apply_port_from_field(state, true);
                    state.focus = Focus::None;
                    invalidate(hwnd);
                } else if state.page == Page::Connect {
                    activate(state, hwnd, Target::Connect);
                } else if state.page == Page::UseInput {
                    activate(state, hwnd, Target::DeskConnectToggle);
                }
            }
            return true;
        }
        key if key == VK_ESCAPE.0 => {
            if id == FieldId::Port {
                leave_port_if_needed(state);
            }
            state.focus = Focus::None;
            invalidate(hwnd);
            return true;
        }
        _ => return false,
    }
    if selection_changed {
        state.caret_blink_on = true;
        state.timer_ticks = 0;
        ensure_field_caret_visible(hwnd, state, id);
        invalidate(hwnd);
    } else if text_changed {
        if id == FieldId::Port {
            apply_port_from_field(state, false);
        }
        invalidate(hwnd);
    }
    true
}

fn handle_char(hwnd: HWND, state: &mut AppState, code: u32) {
    let Focus::Field(id) = state.focus else {
        return;
    };
    let Some(ch) = char::from_u32(code) else {
        return;
    };
    if !ch.is_ascii_graphic() {
        return;
    }
    if insert_into_field(hwnd, state, id, &ch.to_string()) {
        invalidate(hwnd);
    }
}

fn handle_field_message(hwnd: HWND, state: &mut AppState, msg: u32) -> bool {
    let Focus::Field(id) = state.focus else {
        return false;
    };
    match msg {
        WM_PASTE => {
            if let Some(text) = crate::uikit::clipboard_get_text()
                && insert_into_field(hwnd, state, id, &text)
            {
                invalidate(hwnd);
            }
        }
        WM_COPY => {
            if let Some(text) = state.field(id).selected_text() {
                crate::uikit::clipboard_set_text(&text);
            }
        }
        WM_CUT => {
            if let Some(text) = state.field_mut(id).cut() {
                crate::uikit::clipboard_set_text(&text);
                if id == FieldId::Port {
                    apply_port_from_field(state, false);
                }
                invalidate(hwnd);
            }
        }
        _ => return false,
    }
    true
}

fn field_click(hwnd: HWND, state: &mut AppState, id: FieldId, x: i32, shift: bool) {
    let Some(rect) = target_rect(state, Target::Field(id)) else {
        return;
    };
    let position = caret_from_x(hwnd, state, id, rect, x);
    state.field_mut(id).begin_drag_selection(position, shift);
    state.field_drag = Some(id);
    // SAFETY: `hwnd` is our window; capture keeps the drag selection alive when the pointer
    // leaves the window. It is released on button-up or when capture changes.
    unsafe {
        SetCapture(hwnd);
    }
    state.caret_blink_on = true;
    state.timer_ticks = 0;
    ensure_field_caret_visible(hwnd, state, id);
}

fn poll_background(hwnd: HWND, state: &mut AppState) -> bool {
    let mut dirty = false;
    update_tray_tip(hwnd, state);
    {
        let live = state.update_live.lock().unwrap_or_else(|e| e.into_inner());
        if live.version != state.update_seen {
            state.update_seen = live.version;
            dirty = true;
        }
    }
    // Bring the window forward when another PC asks to connect and show the prompt.
    let approval_version = state.approvals.version();
    if approval_version != state.approvals_seen {
        state.approvals_seen = approval_version;
        let pending = state.approvals.pending();
        if pending != state.pending_approval {
            let appeared = state.pending_approval.is_none() && pending.is_some();
            state.pending_approval = pending;
            if appeared {
                state.focus = Focus::Target(Target::ApprovalApprove);
                restore_from_tray(hwnd, state);
            } else if state.pending_approval.is_none() {
                state.focus = Focus::None;
            }
            dirty = true;
        }
    }
    {
        let finished = {
            let mut live = state
                .self_test_live
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if live.version != state.self_test_seen {
                state.self_test_seen = live.version;
                Some(live.result.take())
            } else {
                None
            }
        };
        if let Some(result) = finished {
            if let Some(checks) = result {
                state.diag_modal = Some(checks);
                state.focus = Focus::Target(Target::CloseModal);
                state.hot = None;
                state.pressed = None;
                state.notice = None;
            }
            dirty = true;
        }
    }
    // Explorer may start a little after the app at Windows login, or restart later; keep trying
    // to register the tray icon while the window is hidden.
    if state.tray_hidden && !state.tray_visible {
        add_tray_icon(hwnd, state);
    }
    // A tray start at login retries sharing until the host is listening, for example when a
    // display or the capture service is not ready yet.
    if state.auto_start_pending {
        let active = {
            let live = state.host.live.lock().unwrap_or_else(|e| e.into_inner());
            host_phase_active(&live.phase)
        };
        if active {
            state.auto_start_pending = false;
            state.auto_start_retry_at = None;
        } else if auto_start_due(
            state.auto_start_pending,
            state.host_running(),
            state.auto_start_retry_at,
            Instant::now(),
        ) {
            state.auto_start_retry_at = Some(Instant::now() + AUTO_START_RETRY);
            start_sharing(state);
            dirty = true;
        }
    }
    if state
        .host
        .handle
        .as_ref()
        .is_some_and(|handle| handle.is_finished())
        && let Some(handle) = state.host.handle.take()
    {
        state.host.stop = None;
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                {
                    let mut live = state.host.live.lock().unwrap_or_else(|e| e.into_inner());
                    live.phase = HostPhase::Failed {
                        error: error.clone(),
                    };
                    live.version = live.version.wrapping_add(1);
                }
                state.notice = Some(Notice::error(format!("Sharing stopped: {error}")));
            }
            Err(_) => {
                state.notice = Some(Notice::error("The sharing task stopped unexpectedly."));
            }
        }
        if state.restart_host {
            state.restart_host = false;
            start_sharing(state);
            if state.host_running() {
                state.notice = Some(Notice::info(
                    "New pairing code saved. Sharing restarted with the new code.",
                ));
            }
        }
        dirty = true;
    }
    {
        let (notice, changed) = {
            let mut live = state.host.live.lock().unwrap_or_else(|e| e.into_inner());
            if live.version != state.host.seen_version {
                state.host.seen_version = live.version;
                (live.notice.take(), true)
            } else {
                (None, false)
            }
        };
        if changed {
            dirty = true;
        }
        if let Some(notice) = notice {
            state.notice = Some(Notice::error(notice));
        }
    }
    if state
        .desk
        .handle
        .as_ref()
        .is_some_and(|handle| handle.is_finished())
        && let Some(handle) = state.desk.handle.take()
    {
        state.desk.stop = None;
        state.desk_client_address = None;
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                {
                    let mut live = state.desk.live.lock().unwrap_or_else(|e| e.into_inner());
                    live.phase = DeskPhase::Failed {
                        error: error.clone(),
                    };
                    live.version = live.version.wrapping_add(1);
                }
                state.notice = Some(Notice::error(format!("Mouse & keyboard stopped: {error}")));
            }
            Err(_) => {
                state.notice = Some(Notice::error(
                    "The mouse & keyboard task stopped unexpectedly.",
                ));
            }
        }
        if state.restart_desk_host {
            state.restart_desk_host = false;
            start_desk_host(state);
            if state.desk.handle.is_some() {
                state.notice = Some(Notice::info(
                    "New pairing code saved. Share input restarted with the new code.",
                ));
            }
        }
        dirty = true;
    }
    {
        let (paired_code, notice, changed) = {
            let mut live = state.desk.live.lock().unwrap_or_else(|e| e.into_inner());
            if live.version != state.desk.seen_version {
                state.desk.seen_version = live.version;
                (live.paired_code.take(), live.notice.take(), true)
            } else {
                (None, None, false)
            }
        };
        if changed {
            if let Some(code) = paired_code {
                state.field_mut(FieldId::DeskCode).set_text(&code);
                state.field_mut(FieldId::Code).set_text(&code);
            }
            if let Some(notice) = notice {
                state.notice = Some(notice);
            }
            if let Some(address) = state.desk_client_address.clone()
                && let DeskPhase::Connected { name, .. } = state.desk_snapshot().phase
            {
                update_recent_name(state, &address, &name);
            }
            dirty = true;
        }
    }
    let viewer_finished = match state.viewer_handle.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        },
        None => None,
    };
    if let Some(code) = viewer_finished {
        state.viewer_handle = None;
        state.notice = Some(match code {
            Some(0) | None => Notice::info("Viewer closed."),
            Some(other) => Notice::error(format!("Viewer ended with exit code {other}.")),
        });
        // The viewer saves the pairing code received after a first-contact pairing; show it on
        // the Connect page once the viewer closes.
        let address = state.field(FieldId::Address).text().trim().to_string();
        if let Ok(Some(profile)) = config::load_viewer_profile(&state.data_dir)
            && profile.address.eq_ignore_ascii_case(&address)
            && !profile.code.is_empty()
            && state.field(FieldId::Code).text() != profile.code
        {
            state.field_mut(FieldId::Code).set_text(&profile.code);
        }
        dirty = true;
    }
    if state
        .scan
        .handle
        .as_ref()
        .is_some_and(|handle| handle.is_finished())
        && let Some(handle) = state.scan.handle.take()
    {
        let kind = state.scan.kind;
        match handle.join() {
            Ok(found) => {
                state.scan.found = found;
                state.scan.scanned_at = Some(Instant::now());
                state.scan.next = 0;
                match kind {
                    Some(kind) if state.scan.found.is_empty() => {
                        state.notice = Some(Notice::error(no_pc_message(kind)));
                    }
                    Some(kind) => {
                        if fill_from_found(state, kind, 0, true) {
                            auto_connect_after_find(state, kind);
                        }
                    }
                    None => {}
                }
            }
            Err(_) => {
                state.notice = Some(Notice::error("The network search stopped unexpectedly."));
            }
        }
        dirty = true;
    }
    if let Some(notice) = &state.notice
        && notice.until.is_some_and(|until| Instant::now() >= until)
    {
        state.notice = None;
        dirty = true;
    }
    if matches!(state.focus, Focus::Field(_)) && state.window_active {
        state.timer_ticks = state.timer_ticks.wrapping_add(1);
        if state.timer_ticks % 4 == 0 {
            state.caret_blink_on = !state.caret_blink_on;
            dirty = true;
        }
    } else if !state.caret_blink_on {
        state.caret_blink_on = true;
        dirty = true;
    }
    if dirty {
        invalidate(hwnd);
    }
    dirty
}

fn apply_dwm_style(hwnd: HWND) {
    let dark: i32 = 1;
    let caption = crate::uikit::BG;
    let text = crate::uikit::TEXT_PRIMARY;
    let border = crate::uikit::CARD_BORDER;
    let corners = DWMWCP_ROUND;
    // SAFETY: every attribute pointer refers to a local 4-byte value that is valid for the call.
    // Unsupported attributes on older Windows builds fail harmlessly and are ignored.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const c_void,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &caption as *const COLORREF as *const c_void,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            &text as *const COLORREF as *const c_void,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const COLORREF as *const c_void,
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corners as *const _ as *const c_void,
            4,
        );
    }
}

fn minimum_track_size(dpi: u32) -> (i32, i32) {
    let layout = Layout::new(dpi);
    let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0);
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: layout.px(MIN_CLIENT_W),
        bottom: layout.px(MIN_CLIENT_H),
    };
    // SAFETY: `frame` is a valid RECT and the style values describe our window.
    let _ = unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, WINDOW_EX_STYLE(0), dpi) };
    (frame.right - frame.left, frame.bottom - frame.top)
}

unsafe extern "system" fn app_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `hwnd` is our window; the pointer is null until set and cleared in WM_NCDESTROY,
    // so any non-null value points at the live AppState box.
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    let has_state = !state_ptr.is_null();
    let taskbar_created = TASKBAR_CREATED_MESSAGE.load(Ordering::Relaxed);
    if has_state && taskbar_created != 0 && msg == taskbar_created {
        // Explorer restarted: register the icon again if the window is hidden in the tray.
        // SAFETY: the state pointer is live for this message.
        let state = unsafe { &mut *state_ptr };
        state.tray_visible = false;
        if state.tray_hidden {
            add_tray_icon(hwnd, state);
        }
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: `paint` is a valid PAINTSTRUCT output for our window.
            let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
            if has_state {
                // SAFETY: the state pointer was checked above and lives until WM_NCDESTROY.
                let state = unsafe { &mut *state_ptr };
                let mut client = RECT::default();
                // SAFETY: `hwnd` is our window and `client` is a valid RECT output.
                let _ = unsafe { GetClientRect(hwnd, &mut client) };
                state.client_w = (client.right - client.left).max(1);
                state.client_h = (client.bottom - client.top).max(1);
                let width = state.client_w;
                let height = state.client_h;
                if let Some(memory) = backbuffer_dc(state, hdc, width, height) {
                    crate::app_view::paint(hwnd, memory, state);
                    // SAFETY: `hdc` is the live paint DC and `memory` is the live persistent
                    // back buffer of the same client size; both stay valid for the call.
                    unsafe {
                        let _ = BitBlt(hdc, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
                    }
                } else {
                    crate::app_view::paint(hwnd, hdc, state);
                }
            }
            // SAFETY: `paint` was filled by BeginPaint above and matches `hdc`.
            let _ = unsafe { EndPaint(hwnd, &paint) };
            return LRESULT(0);
        }
        WM_PRINTCLIENT | WM_PRINT => {
            if has_state {
                // SAFETY: the state pointer is live and wparam is a device context valid for
                // this message.
                let state = unsafe { &mut *state_ptr };
                crate::app_view::paint(hwnd, HDC(wparam.0 as *mut c_void), state);
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if wparam.0 == SIZE_MINIMIZED && !state.tray_hidden && minimize_to_tray(hwnd, state)
                {
                    return LRESULT(0);
                }
                let mut client = RECT::default();
                // SAFETY: `hwnd` is our window and `client` is a valid RECT output.
                let _ = unsafe { GetClientRect(hwnd, &mut client) };
                state.client_w = (client.right - client.left).max(1);
                state.client_h = (client.bottom - client.top).max(1);
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_SYSCOMMAND => {
            if has_state && (wparam.0 & 0xFFF0) == SC_MINIMIZE {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if minimize_to_tray(hwnd, state) {
                    return LRESULT(0);
                }
            }
        }
        WM_GETMINMAXINFO => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &*state_ptr };
                let (min_w, min_h) = minimum_track_size(state.dpi);
                // SAFETY: for WM_GETMINMAXINFO lparam is a pointer to a MINMAXINFO owned by the
                // system for this message.
                let info = lparam.0 as *mut MINMAXINFO;
                if !info.is_null() {
                    // SAFETY: checked non-null above; the struct is valid for this message.
                    let info = unsafe { &mut *info };
                    info.ptMinTrackSize.x = min_w;
                    info.ptMinTrackSize.y = min_h;
                }
            }
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                state.window_active = (wparam.0 & 0xFFFF) != 0;
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                state.window_active = true;
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                state.window_active = false;
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if has_state && wparam.0 == TIMER_POLL {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                poll_background(hwnd, state);
            }
            return LRESULT(0);
        }
        WM_APP_NAVIGATE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if let Some(page) = Page::from_index(wparam.0) {
                    leave_port_if_needed(state);
                    apply_port_from_field(state, true);
                    state.page = page;
                    state.notice = None;
                    if page == Page::Settings {
                        refresh_autostart(state);
                    }
                    if page == Page::Share {
                        load_sources(state);
                    }
                    state.focus = Focus::None;
                    invalidate(hwnd);
                }
                // Restore only when minimized or hidden in the tray so a maximized window
                // stays maximized.
                restore_from_tray(hwnd, state);
            }
            return LRESULT(0);
        }
        WM_APP_RESTORE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                restore_from_tray(hwnd, state);
            }
            return LRESULT(0);
        }
        WM_APP_TRAY => {
            if has_state {
                let event = (lparam.0 as u32) & 0xFFFF;
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => restore_from_tray(hwnd, state),
                    WM_TRAY_RBUTTONUP | WM_TRAY_CONTEXTMENU => show_tray_menu(hwnd, state),
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                match wparam.0 & 0xFFFF {
                    TRAY_MENU_OPEN => restore_from_tray(hwnd, state),
                    TRAY_MENU_TOGGLE_DESK => {
                        let role = if state.desk_running() {
                            state.desk_snapshot().role
                        } else {
                            DeskRole::Host
                        };
                        toggle_desk(state, role);
                        update_tray_tip(hwnd, state);
                        invalidate(hwnd);
                    }
                    TRAY_MENU_EXIT => {
                        remove_tray_icon(hwnd, state);
                        // SAFETY: `hwnd` is our window; closing follows the normal stop path.
                        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                state.dpi = ((wparam.0 >> 16) & 0xFFFF).max(96) as u32;
                clear_gdi_caches();
                state.backbuffer = None;
                // A drag of the Other PC screen stores pixel positions at the old DPI; cancel
                // it so the tile and the snap side are measured with one DPI.
                if state.desk_drag.take().is_some() {
                    // SAFETY: releases the mouse capture taken when the drag began, if any.
                    let _ = unsafe { ReleaseCapture() };
                }
                // SAFETY: for WM_DPICHANGED, lparam is a pointer to the suggested window rect
                // owned by the system for this message; it is copied before use.
                let suggested = lparam.0 as *const RECT;
                if !suggested.is_null() {
                    // SAFETY: checked non-null above; the rectangle is valid for this message.
                    let rect = unsafe { *suggested };
                    // SAFETY: `hwnd` is our window and the rectangle comes from the system.
                    let _ = unsafe {
                        SetWindowPos(
                            hwnd,
                            None,
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(
                                SWP_NOZORDER.0 | SWP_NOACTIVATE.0,
                            ),
                        )
                    };
                    invalidate(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == 1 && has_state {
                // SAFETY: the state pointer is live; GetCursorPos/ScreenToClient fill stack values.
                let state = unsafe { &*state_ptr };
                let mut point = POINT::default();
                // SAFETY: `point` is a valid POINT output.
                let _ = unsafe { GetCursorPos(&mut point) };
                // SAFETY: `point` is a live POINT value and `hwnd` is our window.
                let _ = unsafe { ScreenToClient(hwnd, &mut point) };
                if let Some(target) = hit_test(state, point.x, point.y) {
                    let cursor_id = match target {
                        Target::Field(_) => IDC_IBEAM,
                        _ => IDC_HAND,
                    };
                    // SAFETY: the cursor is a shared system resource.
                    let cursor = unsafe { LoadCursorW(None, cursor_id) }.unwrap_or_default();
                    // SAFETY: setting the cursor for the current message is valid.
                    let _ = unsafe { SetCursor(Some(cursor)) };
                    return LRESULT(1);
                }
            }
        }
        WM_MOUSEMOVE => {
            if has_state {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if let Some(id) = state.field_drag {
                    if let Some(rect) = target_rect(state, Target::Field(id)) {
                        let position = caret_from_x(hwnd, state, id, rect, x);
                        state.field_mut(id).drag_to(position);
                        state.caret_blink_on = true;
                        state.timer_ticks = 0;
                        ensure_field_caret_visible(hwnd, state, id);
                        invalidate(hwnd);
                    }
                    return LRESULT(0);
                }
                if let Some(candidate) = crate::app_view::desk_drag_candidate(state, (x, y)) {
                    if let Some(drag) = state.desk_drag.as_mut() {
                        drag.pointer = (x, y);
                        drag.candidate = candidate;
                    }
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                let hot = hit_test(state, x, y);
                if state.hot != hot {
                    state.hot = hot;
                    invalidate(hwnd);
                }
                if hot.is_some() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: `track` is a fully initialized TRACKMOUSEEVENT for our window.
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                }
                return LRESULT(0);
            }
        }
        WM_MOUSELEAVE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if state.hot.take().is_some() {
                    invalidate(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if has_state {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                state.show_focus_ring = false;
                // SAFETY: `hwnd` is our live window; it receives keyboard input after the click.
                let _ = unsafe { SetFocus(Some(hwnd)) };
                let target = hit_test(state, x, y);
                if let Some(Target::Field(id)) = target {
                    if state.focus != Focus::Field(id) {
                        if state.focus == Focus::Field(FieldId::Port) {
                            apply_port_from_field(state, true);
                        }
                        state.focus = Focus::Field(id);
                    }
                    if msg == WM_LBUTTONDBLCLK {
                        state.field_mut(id).select_all();
                        state.field_drag = None;
                    } else {
                        // SAFETY: GetKeyState only reads the current keyboard state.
                        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                        field_click(hwnd, state, id, x, shift);
                    }
                    state.hot = target;
                    state.pressed = None;
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                state.field_drag = None;
                if state.focus == Focus::Field(FieldId::Port) {
                    apply_port_from_field(state, true);
                }
                if let Some(Target::DeskOtherScreen) = target {
                    if state.desk_running() {
                        state.notice =
                            Some(Notice::info("Stop Share input before changing the edge."));
                        state.pressed = None;
                        invalidate(hwnd);
                        return LRESULT(0);
                    }
                    start_desk_drag(state, x, y);
                    state.pressed = None;
                    state.focus =
                        Focus::Target(Target::SegmentDeskEdge(desk_edge_index(state.desk.edge)));
                    state.caret_blink_on = true;
                    // SAFETY: mouse capture keeps the drag alive when the pointer leaves the
                    // tile or the window; it is released on button-up, Escape or loss of
                    // capture.
                    unsafe {
                        SetCapture(hwnd);
                    }
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                state.pressed = target;
                if let Some(target) = target {
                    state.focus = Focus::Target(target);
                }
                state.caret_blink_on = true;
                invalidate(hwnd);
                return LRESULT(0);
            }
        }
        WM_LBUTTONUP => {
            if has_state {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if let Some(id) = state.field_drag.take() {
                    // SAFETY: releases the mouse capture taken in `field_click` for this drag.
                    let _ = unsafe { ReleaseCapture() };
                    state.field_mut(id).collapse_selection();
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                if state.desk_drag.is_some() {
                    // SAFETY: releases the capture taken in the button-down handler for the
                    // drag of the Other PC screen.
                    let _ = unsafe { ReleaseCapture() };
                    finish_desk_drag(state, x, y);
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                let released = hit_test(state, x, y);
                let pressed = state.pressed.take();
                if let (Some(pressed), Some(released)) = (pressed, released)
                    && pressed == released
                {
                    activate(state, hwnd, pressed);
                } else {
                    invalidate(hwnd);
                }
                return LRESULT(0);
            }
        }
        WM_CAPTURECHANGED => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                // SAFETY: GetCapture only reads which window currently holds mouse capture.
                let still_ours = (unsafe { GetCapture() }) == hwnd;
                if !still_ours && let Some(id) = state.field_drag.take() {
                    state.field_mut(id).collapse_selection();
                    invalidate(hwnd);
                }
                // Losing mouse capture cancels a drag of the Other PC screen; the edge stays.
                if !still_ours && state.desk_drag.take().is_some() {
                    invalidate(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if let Some(modal) = state.log_modal.as_mut() {
                    let total = logbuf::len();
                    let max_scroll = total.saturating_sub(crate::app_view::LOG_MODAL_LINES);
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    if delta > 0 {
                        modal.scroll_from_bottom = (modal.scroll_from_bottom + 3).min(max_scroll);
                    } else {
                        modal.scroll_from_bottom = modal.scroll_from_bottom.saturating_sub(3);
                    }
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                if state.page == Page::Share {
                    let mut point = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    // SAFETY: `point` is a valid POINT value and `hwnd` is our window.
                    let _ = unsafe { ScreenToClient(hwnd, &mut point) };
                    let list_rect = crate::app_view::source_list_rect(Layout::new(state.dpi));
                    if crate::uikit::contains(&list_rect, point.x, point.y) {
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        let steps = if delta > 0 { -1 } else { 1 };
                        let max_scroll = state.sources.len().saturating_sub(VISIBLE_SOURCE_ROWS);
                        state.source_scroll = (state.source_scroll as i32 + steps)
                            .clamp(0, max_scroll as i32)
                            as usize;
                        invalidate(hwnd);
                    }
                }
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                handle_char(hwnd, state, wparam.0 as u32);
            }
            return LRESULT(0);
        }
        WM_PASTE | WM_COPY | WM_CUT => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if handle_field_message(hwnd, state, msg) {
                    return LRESULT(0);
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if has_state {
                let key = wparam.0 as u16;
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                if matches!(state.focus, Focus::Field(_))
                    && handle_field_key(hwnd, state, key, lparam)
                {
                    return LRESULT(0);
                }
                // Escape denies the incoming connection in the approval prompt.
                if state.pending_approval.is_some() && key == VK_ESCAPE.0 {
                    answer_approval(state, false);
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                // Escape closes the self-test or log modal.
                if state.modal_open() && key == VK_ESCAPE.0 {
                    state.log_modal = None;
                    state.diag_modal = None;
                    state.focus = Focus::None;
                    state.hot = None;
                    state.pressed = None;
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                // Escape cancels a drag of the Other PC screen; the edge stays as it was.
                if key == VK_ESCAPE.0 && state.desk_drag.take().is_some() {
                    // SAFETY: releases the capture taken in the button-down handler for the
                    // drag of the Other PC screen.
                    let _ = unsafe { ReleaseCapture() };
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                let repeat = (lparam.0 & 0x4000_0000) != 0;
                match key {
                    key if key == VK_TAB.0 => {
                        if !repeat {
                            // SAFETY: GetKeyState only reads the current keyboard state.
                            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                            state.show_focus_ring = true;
                            move_focus(hwnd, state, if shift { -1 } else { 1 });
                            invalidate(hwnd);
                        }
                    }
                    key if key == VK_SPACE.0 || key == VK_RETURN.0 => {
                        if !repeat && let Focus::Target(target) = state.focus {
                            activate(state, hwnd, target);
                        }
                    }
                    key if key == VK_ESCAPE.0 && state.focus != Focus::None => {
                        state.focus = Focus::None;
                        invalidate(hwnd);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                remove_tray_icon(hwnd, state);
                if let Some(stop) = &state.host.stop {
                    stop.store(true, Ordering::Release);
                }
                if let Some(stop) = &state.desk.stop {
                    stop.store(true, Ordering::Release);
                }
                // Give desk mode a moment to finish: it releases held keys and restores a
                // window that is currently handed off to the other PC before the app exits.
                if let Some(handle) = state.desk.handle.take() {
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while !handle.is_finished() && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(20));
                    }
                    if handle.is_finished() {
                        let _ = handle.join();
                    }
                    state.desk.stop = None;
                }
                // The viewer is a child process; close it together with the app so no viewer
                // window is left behind for a closed app.
                if let Some(mut child) = state.viewer_handle.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            // SAFETY: `hwnd` is our app window.
            let _ = unsafe { DestroyWindow(hwnd) };
            return LRESULT(0);
        }
        WM_DESTROY => {
            if has_state {
                // SAFETY: the state pointer is live for this message.
                let state = unsafe { &mut *state_ptr };
                remove_tray_icon(hwnd, state);
            }
            // SAFETY: `hwnd` is our app window and the timer id belongs to it.
            let _ = unsafe { KillTimer(Some(hwnd), TIMER_POLL) };
            // SAFETY: PostQuitMessage only posts WM_QUIT to this thread's message queue.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_NCDESTROY if has_state => {
            // SAFETY: `hwnd` is our window; clearing the stored pointer returns the box set in
            // `show_app`, which is dropped here exactly once.
            let boxed = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut AppState;
            if !boxed.is_null() {
                // SAFETY: the pointer came from `Box::into_raw` in this module and was just
                // cleared, so this is the only owner.
                // SAFETY: `boxed` is a live pointer to the AppState box; cleared the registry.
                unsafe {
                    let state = Box::from_raw(boxed);
                    if let Some(stop) = &state.host.stop {
                        stop.store(true, Ordering::Release);
                    }
                    if let Some(stop) = &state.desk.stop {
                        stop.store(true, Ordering::Release);
                    }
                    drop(state);
                }
            }
        }
        _ => {}
    }
    // SAFETY: forwarding unhandled messages with their original handles and parameters to the
    // default window procedure is valid for our window.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn find_main_window() -> Option<HWND> {
    // SAFETY: both arguments are static NUL-terminated strings; FindWindowW only reads them.
    let hwnd = unsafe { FindWindowW(w!("RustUnionMain"), PCWSTR::null()) }.ok()?;
    (!hwnd.0.is_null()).then_some(hwnd)
}

/// Asks the app window to restore itself (also from the notification area).
fn post_restore(hwnd: HWND) {
    // SAFETY: `hwnd` is the app window and the message carries only plain integers.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_RESTORE, WPARAM(0), LPARAM(0)) };
}

fn post_navigate(hwnd: HWND, page: Page) {
    // SAFETY: `hwnd` is the app window and the message carries only plain integers.
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_APP_NAVIGATE,
            WPARAM(page as usize),
            LPARAM(0),
        )
    };
}

/// Brings the app window up on the Settings page, or starts it with `settings` when it is not
/// running. Called from the viewer on `Ctrl+Alt+S`.
pub fn open_settings() {
    if let Some(hwnd) = find_main_window() {
        post_navigate(hwnd, Page::Settings);
        return;
    }
    match std::env::current_exe() {
        Ok(exe) => {
            if let Err(error) = std::process::Command::new(exe).arg("settings").spawn() {
                log::warn!("could not open the RustUnion window: {error}");
            }
        }
        Err(error) => log::warn!("could not find this program: {error}"),
    }
}

/// Resource id of the icon group that `build.rs` embeds from `assets/rustunion.ico` with
/// `winresource::WindowsResource::set_icon` (resource id 1).
const APP_ICON_RESOURCE: usize = 1;

/// Loads the embedded app icon at the system size for `metric` (`SM_CXICON` or
/// `SM_CXSMICON`, which Windows scales per monitor for the title bar). Falls back to the
/// generic application icon if the resource is missing. The returned handle is owned by the
/// window class and stays valid for the lifetime of the process, so it is not destroyed here.
fn load_app_icon(instance: HINSTANCE, metric: SYSTEM_METRICS_INDEX) -> HICON {
    // SAFETY: `instance` is this module, the resource id is an integer atom (MAKEINTRESOURCE,
    // not a pointer), and LoadImageW only reads the module's resource table.
    let loaded = unsafe {
        let edge = GetSystemMetrics(metric).max(16);
        LoadImageW(
            Some(instance),
            PCWSTR(APP_ICON_RESOURCE as *const u16),
            IMAGE_ICON,
            edge,
            edge,
            LR_DEFAULTCOLOR,
        )
    };
    match loaded {
        Ok(handle) => HICON(handle.0),
        // SAFETY: the generic application icon is a shared system resource.
        Err(_) => unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default(),
    }
}

/// Opens the app window on `start_page` and runs its message loop until the window closes.
pub fn show_app(start_page: Page) -> Result<(), String> {
    show_app_with(start_page, false, false)
}

/// Starts RustUnion hidden in the notification area and starts sharing the remote desktop host
/// with the saved settings and pairing code (used by Start with Windows).
pub fn show_app_in_tray(start_page: Page) -> Result<(), String> {
    show_app_with(start_page, true, false)
}

/// Opens the app window after "Restart as administrator". Waits for the old, non-elevated
/// instance to exit and release the single-instance lock instead of bringing the old window
/// forward.
pub fn show_app_restarted(start_page: Page, start_in_tray: bool) -> Result<(), String> {
    show_app_with(start_page, start_in_tray, true)
}

fn show_app_with(start_page: Page, start_in_tray: bool, after_restart: bool) -> Result<(), String> {
    // SAFETY: this only opts this process into per-monitor DPI awareness; failure is harmless.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // Registered before the window is created so the first watcher gets the broadcast when
    // Explorer or the taskbar starts again.
    // SAFETY: the string is a static NUL-terminated literal.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    TASKBAR_CREATED_MESSAGE.store(taskbar_created, Ordering::Relaxed);

    // Single instance: a second launch brings the open window forward instead of opening a
    // second one. The mutex handle is kept for the lifetime of the process. After an elevated
    // restart the old instance may still be shutting down, so retry for a few seconds first.
    let attempts = if after_restart {
        RESTART_MUTEX_ATTEMPTS
    } else {
        1
    };
    let mut main_mutex = None;
    let mut already_running = false;
    for attempt in 0..attempts {
        // SAFETY: the name is a static NUL-terminated string; CreateMutexW creates or opens it.
        let created = unsafe { CreateMutexW(None, false, w!("Local\\RustUnion.MainWindow")) };
        if let Ok(handle) = created {
            // SAFETY: GetLastError reads the thread's last error from CreateMutexW.
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                // SAFETY: the handle came from CreateMutexW and is not used further.
                let _ = unsafe { CloseHandle(handle) };
                if attempt + 1 < attempts {
                    thread::sleep(RESTART_MUTEX_RETRY);
                    continue;
                }
                already_running = true;
            } else {
                main_mutex = Some(handle);
            }
        }
        break;
    }
    let _main_mutex = main_mutex;
    if already_running {
        // The first instance may still be creating its window; wait briefly for it.
        for _ in 0..40 {
            if let Some(hwnd) = find_main_window() {
                // A tray start at login must not pop up a window that is already running.
                if !start_in_tray {
                    post_restore(hwnd);
                    if start_page == Page::Settings {
                        post_navigate(hwnd, Page::Settings);
                    }
                }
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        // No window ever appeared in the other instance; fall through and open one here
        // instead of exiting silently.
    }

    // SAFETY: a null module name asks for this executable's module handle.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|error| format!("could not get the program module: {error}"))?;
    let instance = HINSTANCE(module.0);
    let class = wide(WINDOW_CLASS);
    let title = wide(WINDOW_TITLE);
    let class_ptr = PCWSTR(class.as_ptr());
    // SAFETY: the arrow cursor is a shared system resource.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let icon = load_app_icon(instance, SM_CXICON);
    let icon_small = load_app_icon(instance, SM_CXSMICON);
    let class_info = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: WNDCLASS_STYLES(
            windows::Win32::UI::WindowsAndMessaging::CS_HREDRAW.0
                | windows::Win32::UI::WindowsAndMessaging::CS_VREDRAW.0
                | CS_DBLCLKS,
        ),
        lpfnWndProc: Some(app_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: cursor,
        // The window paints its whole client area itself (WM_ERASEBKGND returns 1).
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: class_ptr,
        hIconSm: icon_small,
    };
    // A second window in the same process would find the class already registered; that is fine.
    // SAFETY: `class_info` is fully initialized and its string pointers live through the call.
    let _ = unsafe { RegisterClassExW(&class_info) };

    // `GetDpiForSystem` reports 96 for per-monitor aware processes, so read the real DPI of the
    // primary display from a screen device context instead.
    // SAFETY: GetDC(None) returns a DC for the whole screen and it is released right after use.
    let screen_dc = unsafe { GetDC(None) };
    let dpi = if screen_dc.0.is_null() {
        96
    } else {
        // SAFETY: `screen_dc` is a live DC and GetDeviceCaps only reads its capabilities.
        let value = unsafe { GetDeviceCaps(Some(screen_dc), LOGPIXELSX) };
        // SAFETY: `screen_dc` came from GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, screen_dc);
        }
        if value >= 96 { value as u32 } else { 96 }
    };
    let layout = Layout::new(dpi);
    let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0);
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: layout.px(CLIENT_W),
        bottom: layout.px(CLIENT_H),
    };
    // SAFETY: `frame` is a valid RECT and the style values describe the window below.
    let _ = unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, WINDOW_EX_STYLE(0), dpi) };
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;
    // SAFETY: both calls only read system metric values.
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    // SAFETY: as above.
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = ((screen_w - width) / 2).max(0);
    let y = ((screen_h - height) / 2).max(0);
    // SAFETY: the class and title strings outlive the call, the class is registered above, and
    // `instance` is this module's handle.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_ptr,
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|error| format!("could not open the app window: {error}"))?;
    apply_dwm_style(hwnd);
    // SAFETY: `hwnd` is our window and both icons come from the embedded resource, which stays
    // loaded for the lifetime of the process. WM_SETICON only stores the handles on the window.
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(icon_small.0 as isize)),
        );
    }

    let data_dir = config::data_dir();
    let settings = Settings::load(&data_dir);
    let (code, code_error) = match config::load_or_create_host_code(&data_dir) {
        Ok((code, _created)) => (code, None),
        Err(error) => ("----------------------------".into(), Some(error)),
    };
    let displays = list_displays();
    let displays_error = displays
        .is_empty()
        .then(|| "No displays were found.".to_string());
    let recent_pcs = recent::load(&recent::recent_path(&data_dir));
    let mut state = AppState {
        page: start_page,
        settings,
        data_dir,
        dpi,
        client_w: layout.px(CLIENT_W),
        client_h: layout.px(CLIENT_H),
        backbuffer: None,
        window_active: true,
        show_focus_ring: false,
        hot: None,
        pressed: None,
        focus: Focus::None,
        fields: [
            TextField::default(),
            TextField::default(),
            TextField::default(),
            TextField::default(),
            TextField::default(),
        ],
        field_drag: None,
        caret_blink_on: true,
        notice: None,
        code,
        settings_tab: SettingsTab::RemoteDesktop,
        restart_host: false,
        restart_desk_host: false,
        local_ip: discovery::local_ipv4(),
        sources: Vec::new(),
        sources_error: None,
        source_scroll: 0,
        selected_source: String::new(),
        displays,
        displays_error,
        host: HostUi {
            handle: None,
            stop: None,
            live: Arc::new(Mutex::new(HostLive::new())),
            seen_version: 0,
        },
        desk: DeskUi::new(),
        desk_drag: None,
        approvals: Arc::new(ApprovalCenter::new()),
        pending_approval: None,
        approvals_seen: 0,
        scan: ScanUi::default(),
        viewer_handle: None,
        autostart_active: false,
        autostart_error: None,
        tray_hidden: false,
        tray_visible: false,
        auto_start_pending: false,
        auto_start_retry_at: None,
        port_invalid: false,
        timer_ticks: 0,
        recent: recent_pcs,
        desk_client_address: None,
        elevated: is_elevated(),
        update_live: Arc::new(Mutex::new(UpdateUi::new())),
        update_seen: 0,
        self_test_live: Arc::new(Mutex::new(SelfTestUi::default())),
        self_test_seen: 0,
        diag_modal: None,
        log_modal: None,
        last_tray_tip: String::new(),
    };
    let port_text = state.settings.port.to_string();
    state.field_mut(FieldId::Port).set_text(&port_text);
    state.selected_source = state.settings.last_source.clone();
    load_sources(&mut state);
    match config::load_viewer_profile(&state.data_dir) {
        Ok(Some(profile)) => {
            state.field_mut(FieldId::Address).set_text(&profile.address);
            state.field_mut(FieldId::Code).set_text(&profile.code);
            state.field_mut(FieldId::DeskCode).set_text(&profile.code);
        }
        Ok(None) => {}
        Err(error) => {
            state.notice = Some(Notice::error(error));
        }
    }
    if let Some(error) = code_error {
        state.notice = Some(Notice::error(format!(
            "Could not load or create the pairing code: {error}"
        )));
    }
    refresh_autostart(&mut state);
    migrate_legacy_autostart(&mut state);
    start_update_check(&mut state);
    if start_in_tray {
        // Start sharing with the saved host-code.txt, so the other PC can reconnect with the
        // same pairing code right after Windows logs in. The poll retries until the host
        // listens so a display or capture service that is not ready at login does not leave
        // sharing off.
        state.auto_start_pending = true;
        state.auto_start_retry_at = Some(Instant::now() + AUTO_START_RETRY);
        start_sharing(&mut state);
        if state.settings.desk_autostart {
            start_desk_host(&mut state);
        }
    }

    let state_ptr = Box::into_raw(Box::new(state));
    // SAFETY: `hwnd` is our app window; the box pointer stays owned by the window and is
    // reclaimed in WM_NCDESTROY.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };
    // SAFETY: `hwnd` is our live window; the timer id is owned by it.
    let _ = unsafe { SetTimer(Some(hwnd), TIMER_POLL, 150, None) };
    // SAFETY: the state pointer is live until WM_NCDESTROY; read the DPI Windows assigned.
    let actual_dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    // The window may land on a display with another DPI than the primary one; resize it so the
    // client area is still 960 x 640 logical pixels there.
    if actual_dpi != dpi {
        let actual = Layout::new(actual_dpi);
        let mut box_rect = RECT {
            left: 0,
            top: 0,
            right: actual.px(CLIENT_W),
            bottom: actual.px(CLIENT_H),
        };
        // SAFETY: `box_rect` is a valid RECT and the style values describe the window.
        let _ = unsafe {
            AdjustWindowRectExForDpi(&mut box_rect, style, false, WINDOW_EX_STYLE(0), actual_dpi)
        };
        // SAFETY: `hwnd` is our live window.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                box_rect.right - box_rect.left,
                box_rect.bottom - box_rect.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
    // SAFETY: the state pointer was created above and is owned by the window.
    unsafe {
        (*state_ptr).dpi = actual_dpi;
    }
    if start_in_tray {
        // Stay hidden; the notification-area icon (retried by the timer if Explorer is not ready
        // yet) is the window's entry point.
        // SAFETY: the state pointer is live and owned by the window.
        let state = unsafe { &mut *state_ptr };
        add_tray_icon(hwnd, state);
        state.tray_hidden = true;
    } else {
        // SAFETY: `hwnd` is our live top-level window.
        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        // SAFETY: `hwnd` is our live top-level window.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        // SAFETY: `hwnd` is our live window in this thread and receives keyboard input.
        let _ = unsafe { SetFocus(Some(hwnd)) };
    }

    let mut message = MSG::default();
    // SAFETY: `message` is a valid MSG buffer; the loop ends when GetMessageW returns 0 on
    // WM_QUIT or -1 on error.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        // SAFETY: translating and dispatching the retrieved message to the owning window is the
        // standard message loop.
        let _ = unsafe { TranslateMessage(&message) };
        // SAFETY: same as above; the message target is our window.
        unsafe { DispatchMessageW(&message) };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_indices_roundtrip() {
        assert_eq!(Page::ALL.len(), 6);
        for page in Page::ALL {
            assert_eq!(Page::from_index(page as usize), Some(page));
        }
        assert_eq!(Page::from_index(5), Some(Page::Settings));
        assert_eq!(Page::from_index(6), None);
        // Remote desktop and mouse & keyboard pages are separate, and Settings comes last.
        assert_eq!(Page::ShareInput.title(), "Share input");
        assert_eq!(Page::UseInput.title(), "Use input");
        assert_eq!(Page::ALL[5], Page::Settings);
    }

    #[test]
    fn sidebar_summaries_show_each_feature_separately() {
        assert_eq!(remote_status_summary(false, false), "Off");
        assert_eq!(remote_status_summary(true, false), "Sharing");
        assert_eq!(remote_status_summary(false, true), "Viewer open");
        assert_eq!(remote_status_summary(true, true), "Both on");
        assert_eq!(desk_status_summary(false, DeskRole::Host), "Off");
        assert_eq!(desk_status_summary(false, DeskRole::Client), "Off");
        assert_eq!(desk_status_summary(true, DeskRole::Host), "Sharing");
        assert_eq!(desk_status_summary(true, DeskRole::Client), "In use");
    }

    #[test]
    fn sidebar_status_rows_fit_their_column() {
        // SAFETY: GetDC(None) returns a screen DC that is released at the end of the test.
        let hdc = unsafe { GetDC(None) };
        assert!(!hdc.0.is_null());
        for dpi in [96u32, 144] {
            let l = crate::uikit::Layout::new(dpi);
            let available = l.px(198) - l.px(40);
            let rows = [
                format!("Remote desktop: {}", remote_status_summary(true, true)),
                format!("Remote desktop: {}", remote_status_summary(false, true)),
                format!(
                    "Mouse & keyboard: {}",
                    desk_status_summary(true, DeskRole::Client)
                ),
                format!(
                    "Mouse & keyboard: {}",
                    desk_status_summary(true, DeskRole::Host)
                ),
            ];
            for row in rows {
                let width =
                    crate::uikit::text_width(hdc, l, &row, 11, 500, windows::core::w!("Segoe UI"));
                assert!(
                    width <= available,
                    "{row:?} is {width} px but the column is {available} px at {dpi} DPI"
                );
            }
        }
        // SAFETY: `hdc` came from GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, hdc);
        }
    }

    #[test]
    fn bind_addr_uses_each_hosts_own_lan_setting() {
        assert_eq!(bind_addr(true), IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(bind_addr(false), IpAddr::V4(Ipv4Addr::LOCALHOST));
        let mut state = test_state();
        state.settings.allow_lan = true;
        state.settings.desk_allow_lan = false;
        assert_eq!(
            bind_addr(state.settings.desk_allow_lan),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        state.settings.allow_lan = false;
        state.settings.desk_allow_lan = true;
        assert_eq!(
            bind_addr(state.settings.desk_allow_lan),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );
    }

    #[test]
    fn separated_pages_have_their_own_controls() {
        let mut state = test_state();
        state.page = Page::ShareInput;
        let list = targets(&state);
        assert!(list.iter().any(|(_, t)| *t == Target::DeskShareToggle));
        assert!(
            list.iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::DeskAllowLan))
        );
        assert!(!list.iter().any(|(_, t)| *t == Target::DeskConnectToggle));
        assert!(
            !list
                .iter()
                .any(|(_, t)| *t == Target::Field(FieldId::DeskAddress))
        );
        state.page = Page::UseInput;
        let list = targets(&state);
        assert!(list.iter().any(|(_, t)| *t == Target::DeskConnectToggle));
        assert!(list.iter().any(|(_, t)| *t == Target::FindDeskHost));
        assert!(!list.iter().any(|(_, t)| *t == Target::DeskShareToggle));
        state.page = Page::Settings;
        state.settings_tab = SettingsTab::RemoteDesktop;
        let list = targets(&state);
        assert!(
            list.iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::AllowLan))
        );
        assert!(
            !list
                .iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::DeskAllowLan))
        );
        assert!(list.iter().any(|(_, t)| *t == Target::SettingsTab(0)));
        state.settings_tab = SettingsTab::MouseKeyboard;
        let list = targets(&state);
        assert!(
            list.iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::DeskAllowLan))
        );
        assert!(
            list.iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::DeskAudio))
        );
        assert!(
            !list
                .iter()
                .any(|(_, t)| *t == Target::Toggle(ToggleId::AllowLan))
        );
        assert!(!list.iter().any(|(_, t)| *t == Target::SegmentFps(0)));
    }

    #[test]
    fn startup_summary_names_the_same_pairing_code() {
        let state = test_state();
        let summary = state.login_summary();
        assert!(summary.contains("tray"), "{summary}");
        assert!(summary.contains(&state.code), "{summary}");
        // The summary and the toggle description must fit the Startup card at 96 and 150% DPI.
        // SAFETY: GetDC(None) returns a screen DC that is released at the end of the test.
        let hdc = unsafe { GetDC(None) };
        assert!(!hdc.0.is_null());
        for dpi in [96u32, 144] {
            let l = Layout::new(dpi);
            for label in ["At sign-in: ", "When turned on: "] {
                let row = format!("{label}{summary}");
                let width = crate::uikit::text_width(hdc, l, &row, 10, 400, w!("Consolas"));
                assert!(
                    width <= l.px(312),
                    "{row:?} is {width} px but the line is {} px at {dpi} DPI",
                    l.px(312)
                );
            }
            let description = "Starts in tray with the same pairing code.";
            let width = crate::uikit::text_width(hdc, l, description, 11, 400, w!("Segoe UI"));
            assert!(
                width <= l.px(268),
                "{description:?} is {width} px but the row has {} px at {dpi} DPI",
                l.px(268)
            );
        }
        // SAFETY: `hdc` came from GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, hdc);
        }
    }

    #[test]
    fn auto_start_retries_until_the_host_is_listening() {
        assert!(!host_phase_active(&HostPhase::Stopped));
        assert!(!host_phase_active(&HostPhase::Starting));
        assert!(!host_phase_active(&HostPhase::Failed {
            error: "port in use".into()
        }));
        assert!(host_phase_active(&HostPhase::Listening {
            addr: "0.0.0.0:4252".into()
        }));
        assert!(host_phase_active(&HostPhase::ViewerConnected {
            peer: "192.168.1.20".into()
        }));
        assert!(host_phase_active(&HostPhase::Streaming {
            title: "Screen".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            encoder: "h264".into(),
        }));
        assert!(host_phase_active(&HostPhase::Waiting {
            addr: "0.0.0.0:4252".into()
        }));

        let now = Instant::now();
        let retry = Some(now + AUTO_START_RETRY);
        // Only a pending tray start without a running host retries, and only when due.
        assert!(!auto_start_due(false, false, retry, now + AUTO_START_RETRY));
        assert!(!auto_start_due(true, false, None, now + AUTO_START_RETRY));
        assert!(!auto_start_due(
            true,
            false,
            retry,
            now + Duration::from_secs(1)
        ));
        assert!(!auto_start_due(true, true, retry, now + AUTO_START_RETRY));
        assert!(auto_start_due(true, false, retry, now + AUTO_START_RETRY));
    }

    #[test]
    fn new_pairing_code_is_saved_and_shown() {
        let mut state = test_state();
        let dir = std::env::temp_dir().join(format!(
            "rustunion-refresh-code-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        state.data_dir = dir.clone();
        state.code = "ABCD-EFGH-IJKL-MNOP".into();
        refresh_pairing_code(&mut state);
        assert_ne!(state.code, "ABCD-EFGH-IJKL-MNOP");
        assert_eq!(state.code.len(), 19);
        assert_eq!(normalize_code(&state.code).unwrap().len(), 16);
        let saved = std::fs::read_to_string(dir.join(config::HOST_CODE_FILE)).unwrap();
        assert_eq!(saved.trim(), state.code);
        assert!(
            state
                .notice
                .as_ref()
                .is_some_and(|n| n.text.contains("New pairing code saved"))
        );
        assert!(!state.restart_host);
        assert!(!state.restart_desk_host);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desk_live_tracks_phases() {
        let mut live = DeskLive::new(DeskRole::Host);
        assert_eq!(live.phase, DeskPhase::Stopped);
        assert_eq!(live.status_line(), "Not sharing.");
        live.apply(DeskEvent::Listening {
            address: "0.0.0.0:4260".into(),
            edge: Edge::Right,
            code: "CODE".into(),
        });
        assert_eq!(
            live.phase,
            DeskPhase::Listening {
                address: "0.0.0.0:4260".into()
            }
        );
        live.apply(DeskEvent::Connected {
            name: "Stue-PC".into(),
            peer: "192.168.1.9:51000".into(),
        });
        assert_eq!(live.status_line(), "\"Stue-PC\" is connected.");
        live.apply(DeskEvent::ControlEntered);
        assert_eq!(live.phase, DeskPhase::RemoteControl);
        live.apply(DeskEvent::WindowSent {
            title: "Notepad".into(),
        });
        assert!(live.notice.is_some());
        live.apply(DeskEvent::WindowReturned {
            title: "Notepad".into(),
        });
        live.apply(DeskEvent::ControlReturned);
        assert_eq!(live.phase, DeskPhase::LocalControl);
        live.apply(DeskEvent::Disconnected);
        assert_eq!(live.phase, DeskPhase::Disconnected);
        live.apply(DeskEvent::Stopped);
        assert_eq!(live.phase, DeskPhase::Stopped);
        let mut client = DeskLive::new(DeskRole::Client);
        assert_eq!(client.status_line(), "Not connected.");
        client.apply(DeskEvent::ApprovalCode {
            code: "482 913".into(),
        });
        assert_eq!(
            client.status_line(),
            "Waiting for approval on the other PC. Code: 482 913"
        );
        client.apply(DeskEvent::ConnectionDenied);
        assert_eq!(
            client.status_line(),
            "Stopped: The other PC declined the connection."
        );
        assert!(client.notice.is_some());
        client.apply(DeskEvent::ControlEntered);
        assert_eq!(
            client.status_line(),
            "Your mouse and keyboard control the other PC."
        );
    }

    #[test]
    fn host_live_tracks_listening_stream_and_waiting() {
        let mut live = HostLive::new();
        assert_eq!(live.phase, HostPhase::Stopped);
        live.apply(HostEvent::Listening {
            addr: "0.0.0.0:4252".parse().unwrap(),
            code: "CODE".into(),
        });
        assert_eq!(
            live.phase,
            HostPhase::Listening {
                addr: "0.0.0.0:4252".into()
            }
        );
        live.apply(HostEvent::ViewerConnected {
            peer: "192.168.1.9:51000".parse().unwrap(),
        });
        assert!(matches!(live.phase, HostPhase::ViewerConnected { .. }));
        live.apply(HostEvent::Streaming {
            title: "Demo".into(),
            width: 640,
            height: 360,
            fps: 30,
            encoder: "Software (Software)".into(),
        });
        assert!(matches!(live.phase, HostPhase::Streaming { .. }));
        live.apply(HostEvent::ViewerDisconnected);
        assert_eq!(
            live.phase,
            HostPhase::Waiting {
                addr: "0.0.0.0:4252".into()
            }
        );
        live.apply(HostEvent::SessionError("boom".into()));
        assert_eq!(live.last_error.as_deref(), Some("boom"));
        assert_eq!(live.notice.as_deref(), Some("boom"));
        live.apply(HostEvent::Stopped);
        assert_eq!(live.phase, HostPhase::Stopped);
    }

    #[test]
    fn connect_address_uses_lan_or_loopback() {
        let mut state = test_state();
        state.settings.allow_lan = true;
        state.local_ip = Some(Ipv4Addr::new(192, 168, 1, 20));
        assert_eq!(state.connect_address(), "192.168.1.20:4252");
        state.local_ip = None;
        assert_eq!(state.connect_address(), "your-PC-IP:4252");
        state.settings.allow_lan = false;
        assert_eq!(state.connect_address(), "127.0.0.1:4252");
    }

    #[test]
    fn approval_prompt_blocks_the_page_and_answers_the_host() {
        let mut state = test_state();
        let center = Arc::clone(&state.approvals);
        let stop = Arc::new(AtomicBool::new(false));
        // A host thread asks the user; the app window shows only the prompt and answers it.
        let host_center = Arc::clone(&center);
        let host_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            host_center.ask(
                crate::approval::ApprovalKind::Viewer,
                "AI-PC",
                "482 913",
                &host_stop,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.approvals.pending().is_none() {
            assert!(Instant::now() < deadline, "no approval request arrived");
            thread::sleep(Duration::from_millis(5));
        }
        state.pending_approval = state.approvals.pending();
        // While the prompt is open, only its two buttons can be clicked or focused, and the
        // focused Approve button answers with Space or Enter.
        let names: Vec<Target> = targets(&state).iter().map(|(_, target)| *target).collect();
        assert_eq!(names, vec![Target::ApprovalApprove, Target::ApprovalDeny]);
        assert_eq!(
            focus_order(&state),
            vec![
                Focus::Target(Target::ApprovalApprove),
                Focus::Target(Target::ApprovalDeny)
            ]
        );
        answer_approval(&mut state, true);
        assert_eq!(
            handle.join().expect("host thread"),
            crate::approval::ApprovalOutcome::Approved
        );
        assert!(state.pending_approval.is_none());
        assert_eq!(state.focus, Focus::None);
        // The normal page targets are back afterwards.
        assert!(
            targets(&state)
                .iter()
                .any(|(_, target)| *target == Target::Nav(Page::Share))
        );
        // Deny reaches a waiting host too.
        let host_center = Arc::clone(&center);
        let host_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            host_center.ask(
                crate::approval::ApprovalKind::Desk,
                "Stue-PC",
                "111 222",
                &host_stop,
            )
        });
        while state.approvals.pending().is_none() {
            assert!(Instant::now() < deadline, "no approval request arrived");
            thread::sleep(Duration::from_millis(5));
        }
        state.pending_approval = state.approvals.pending();
        answer_approval(&mut state, false);
        assert_eq!(
            handle.join().expect("host thread"),
            crate::approval::ApprovalOutcome::Denied
        );
    }

    #[test]
    fn dragging_the_other_pc_screen_picks_the_side_under_the_pointer() {
        let mut state = test_state();
        state.page = Page::ShareInput;
        state.displays = vec![DisplayInfo {
            id: "monitor:0".into(),
            number: 1,
            title: "Display 1 (main)".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            primary: true,
        }];
        state.desk.edge = Edge::Right;
        let l = Layout::new(state.dpi);
        let tile = crate::app_view::desk_other_rect(&state, l);
        // The Other PC screen is drawn and clickable on the Share input page only.
        assert!(
            targets(&state)
                .iter()
                .any(|(rect, target)| { *target == Target::DeskOtherScreen && *rect == tile })
        );
        state.page = Page::UseInput;
        assert!(
            !targets(&state)
                .iter()
                .any(|(_, target)| *target == Target::DeskOtherScreen)
        );
        state.page = Page::ShareInput;
        let panel = l.rect((246, 152, 668, 194));
        let mid_y = (panel.top + panel.bottom) / 2;
        // Press inside the Other PC screen and drag toward each side of the diagram.
        let (grab_x, grab_y) = ((tile.left + tile.right) / 2, (tile.top + tile.bottom) / 2);
        start_desk_drag(&mut state, grab_x, grab_y);
        let drag = state.desk_drag.expect("the Other PC screen starts a drag");
        assert_eq!(drag.origin, Edge::Right);
        assert_eq!(drag.candidate, Edge::Right);
        fn drag_point(state: &mut AppState, x: i32, y: i32) -> Option<Edge> {
            let candidate = crate::app_view::desk_drag_candidate(state, (x, y));
            if let (Some(drag), Some(candidate)) = (state.desk_drag.as_mut(), candidate) {
                drag.pointer = (x, y);
                drag.candidate = candidate;
            }
            state.desk_drag.map(|drag| drag.candidate)
        }
        assert_eq!(
            drag_point(&mut state, panel.left + 2, mid_y),
            Some(Edge::Left)
        );
        assert_eq!(
            drag_point(&mut state, panel.left + 60, panel.top + 2),
            Some(Edge::Top)
        );
        assert_eq!(
            drag_point(&mut state, panel.left + 60, panel.bottom - 2),
            Some(Edge::Bottom)
        );
        assert_eq!(
            drag_point(&mut state, panel.right - 2, mid_y),
            Some(Edge::Right)
        );
        // Dragging the resting screen straight up or down picks Top or Bottom, also though
        // the pointer is beyond both the top and the right of this PC's screens.
        let rest_x = (tile.left + tile.right) / 2;
        assert!(rest_x > panel.left + (panel.right - panel.left) / 2);
        assert_eq!(
            drag_point(&mut state, rest_x, panel.top + 2),
            Some(Edge::Top)
        );
        assert_eq!(
            drag_point(&mut state, rest_x, panel.bottom - 2),
            Some(Edge::Bottom)
        );
        drag_point(&mut state, panel.right - 2, mid_y);
        // The dragged screen stays inside the diagram panel.
        let moved = crate::app_view::desk_other_rect(&state, l);
        assert!(moved.left >= panel.left && moved.right <= panel.right);
        assert!(moved.top >= panel.top && moved.bottom <= panel.bottom);
        // Dropping on the left side sets the edge, also when the drag started elsewhere.
        drag_point(&mut state, panel.left + 2, mid_y);
        finish_desk_drag(&mut state, panel.left + 2, mid_y);
        assert_eq!(state.desk.edge, Edge::Left);
        assert!(state.desk_drag.is_none());
        // The screen now sits left of this PC, and a click on it without moving keeps the edge.
        let tile = crate::app_view::desk_other_rect(&state, l);
        assert!(tile.right < panel.left + (panel.right - panel.left) / 2);
        let (cx, cy) = ((tile.left + tile.right) / 2, (tile.top + tile.bottom) / 2);
        start_desk_drag(&mut state, cx, cy);
        finish_desk_drag(&mut state, cx, cy);
        assert_eq!(state.desk.edge, Edge::Left);
        assert!(state.desk_drag.is_none());
    }

    #[test]
    fn share_input_diagram_texts_fit_the_card_and_tiles() {
        // SAFETY: GetDC(None) returns a screen DC that is released at the end of the test.
        let hdc = unsafe { GetDC(None) };
        assert!(!hdc.0.is_null());
        let smallest =
            crate::desk::desk_diagram((246, 152, 668, 194), &[(0, 0, 1920, 1080)], Edge::Top, 18)
                .other;
        for dpi in [96u32, 144] {
            let l = Layout::new(dpi);
            for line in [
                "Drag the Other PC screen to the side of this PC where it sits.",
                "The pointer leaves at that edge; copied text is shared both ways and windows can be dragged over.",
            ] {
                let width = crate::uikit::text_width(hdc, l, line, 12, 400, w!("Segoe UI"));
                assert!(
                    width <= l.px(660),
                    "{line:?} is {width} px but the card line is {} px at {dpi} DPI",
                    l.px(660)
                );
            }
            // The tile labels fit the smallest Other PC screen (placed above or below).
            let label = crate::uikit::text_width(hdc, l, "Other PC", 11, 700, w!("Segoe UI"));
            assert!(
                label <= l.px(smallest.2) - l.px(8),
                "the tile label is {label} px but the smallest screen is {} px at {dpi} DPI",
                l.px(smallest.2)
            );
        }
        // SAFETY: `hdc` came from GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, hdc);
        }
    }

    fn test_state() -> AppState {
        AppState {
            page: Page::Share,
            settings: Settings::default(),
            data_dir: std::env::temp_dir().join("rustunion-ui-test-unused"),
            dpi: 96,
            client_w: 960,
            client_h: 640,
            backbuffer: None,
            window_active: true,
            show_focus_ring: false,
            hot: None,
            pressed: None,
            focus: Focus::None,
            fields: [
                TextField::default(),
                TextField::default(),
                TextField::default(),
                TextField::default(),
                TextField::default(),
            ],
            field_drag: None,
            caret_blink_on: true,
            notice: None,
            code: "ABCD-EFGH-IJKL-MNOP".into(),
            settings_tab: SettingsTab::RemoteDesktop,
            restart_host: false,
            restart_desk_host: false,
            local_ip: None,
            scan: ScanUi::default(),
            sources: Vec::new(),
            sources_error: None,
            source_scroll: 0,
            selected_source: "monitor:0".into(),
            displays: Vec::new(),
            displays_error: None,
            host: HostUi {
                handle: None,
                stop: None,
                live: Arc::new(Mutex::new(HostLive::new())),
                seen_version: 0,
            },
            desk: DeskUi::new(),
            desk_drag: None,
            approvals: Arc::new(ApprovalCenter::new()),
            pending_approval: None,
            approvals_seen: 0,
            viewer_handle: None,
            autostart_active: false,
            autostart_error: None,
            tray_hidden: false,
            tray_visible: false,
            auto_start_pending: false,
            auto_start_retry_at: None,
            port_invalid: false,
            timer_ticks: 0,
            recent: Vec::new(),
            desk_client_address: None,
            elevated: false,
            update_live: Arc::new(Mutex::new(UpdateUi::new())),
            update_seen: 0,
            self_test_live: Arc::new(Mutex::new(SelfTestUi::default())),
            self_test_seen: 0,
            diag_modal: None,
            log_modal: None,
            last_tray_tip: String::new(),
        }
    }

    fn found_pc(name: &str, ip: [u8; 4], service: Service, tcp_port: u16) -> Found {
        Found {
            name: name.to_owned(),
            ip: Ipv4Addr::from(ip),
            service,
            tcp_port,
        }
    }

    #[test]
    fn find_decision_steps_through_fresh_results_and_rescans_when_stale() {
        let now = Instant::now();
        let desk = found_pc(
            "Desk",
            [192, 168, 1, 20],
            Service::Desk { edge: Edge::Right },
            4260,
        );
        let stream = found_pc("Host", [192, 168, 1, 21], Service::Stream, 4252);
        let mut scan = ScanUi::default();
        // Nothing found yet: always scan.
        assert_eq!(
            find_decision(&scan, ServiceKind::Desk, now),
            FindDecision::Scan
        );
        scan.kind = Some(ServiceKind::Desk);
        scan.found = vec![desk.clone(), desk];
        scan.scanned_at = Some(now);
        scan.next = 0;
        // Fresh results of the same kind: step to the next PC and wrap around.
        assert_eq!(
            find_decision(&scan, ServiceKind::Desk, now + Duration::from_secs(1)),
            FindDecision::Step(1)
        );
        scan.next = 1;
        assert_eq!(
            find_decision(&scan, ServiceKind::Desk, now + Duration::from_secs(14)),
            FindDecision::Step(0)
        );
        // Another kind or stale results: scan again.
        assert_eq!(
            find_decision(&scan, ServiceKind::Stream, now),
            FindDecision::Scan
        );
        assert_eq!(
            find_decision(&scan, ServiceKind::Desk, now + Duration::from_secs(15)),
            FindDecision::Scan
        );
        // An empty result list never steps, and a missing timestamp is stale.
        scan.found.clear();
        assert_eq!(
            find_decision(&scan, ServiceKind::Desk, now),
            FindDecision::Scan
        );
        scan.found = vec![stream];
        scan.kind = Some(ServiceKind::Stream);
        scan.scanned_at = None;
        assert_eq!(
            find_decision(&scan, ServiceKind::Stream, now),
            FindDecision::Scan
        );
    }

    #[test]
    fn fill_from_found_sets_the_field_and_notice() {
        let mut state = test_state();
        let desk = found_pc(
            "TestDesk",
            [192, 168, 1, 20],
            Service::Desk { edge: Edge::Right },
            4360,
        );
        state.scan.kind = Some(ServiceKind::Desk);
        state.scan.found = vec![desk];
        fill_from_found(&mut state, ServiceKind::Desk, 0, true);
        assert_eq!(
            state.field(FieldId::DeskAddress).text(),
            "192.168.1.20:4360"
        );
        let notice = state.notice.as_ref().unwrap();
        assert_eq!(
            notice.text,
            "Found \"TestDesk\" at 192.168.1.20:4360 (edge right)."
        );
        assert!(!notice.is_error);

        // A typed address survives a search that finishes afterwards.
        state
            .field_mut(FieldId::DeskAddress)
            .set_text("10.0.0.9:4260");
        state.scan.field_before = "old".into();
        fill_from_found(&mut state, ServiceKind::Desk, 0, true);
        assert_eq!(state.field(FieldId::DeskAddress).text(), "10.0.0.9:4260");
        assert_eq!(
            state.notice.as_ref().unwrap().text,
            "Found \"TestDesk\" at 192.168.1.20:4360 (edge right); kept your typed address."
        );
        // Stepping with Find replaces the typed address again.
        fill_from_found(&mut state, ServiceKind::Desk, 0, false);
        assert_eq!(
            state.field(FieldId::DeskAddress).text(),
            "192.168.1.20:4360"
        );
        // The text the field had when the search started is replaced normally.
        state
            .field_mut(FieldId::DeskAddress)
            .set_text("192.168.1.99:4260");
        state.scan.field_before = "192.168.1.99:4260".into();
        fill_from_found(&mut state, ServiceKind::Desk, 0, true);
        assert_eq!(
            state.field(FieldId::DeskAddress).text(),
            "192.168.1.20:4360"
        );

        // A streaming host uses the Connect field and the count notice for several results.
        let stream = found_pc("AI-PC", [192, 168, 1, 21], Service::Stream, 4252);
        let zeta = found_pc("Zeta", [192, 168, 1, 22], Service::Stream, 4352);
        state.scan.kind = Some(ServiceKind::Stream);
        state.scan.found = vec![stream, zeta];
        fill_from_found(&mut state, ServiceKind::Stream, 0, true);
        assert_eq!(state.field(FieldId::Address).text(), "192.168.1.21:4252");
        assert_eq!(
            state.notice.as_ref().unwrap().text,
            "Found 1 of 2: \"AI-PC\" at 192.168.1.21:4252. Click Find again for the next."
        );
        fill_from_found(&mut state, ServiceKind::Stream, 1, false);
        assert_eq!(state.field(FieldId::Address).text(), "192.168.1.22:4352");
        assert_eq!(
            state.notice.as_ref().unwrap().text,
            "Found 2 of 2: \"Zeta\" at 192.168.1.22:4352. Click Find again for the next."
        );
        // A missing index does nothing.
        fill_from_found(&mut state, ServiceKind::Stream, 5, true);
        assert_eq!(state.field(FieldId::Address).text(), "192.168.1.22:4352");
        // Long names are shortened in the notice.
        state.field_mut(FieldId::Address).set_text("");
        state.scan.found = vec![found_pc(
            "Very-Long-Computer-Name-0123456789",
            [192, 168, 1, 30],
            Service::Stream,
            4252,
        )];
        fill_from_found(&mut state, ServiceKind::Stream, 0, true);
        let notice = &state.notice.as_ref().unwrap().text;
        assert!(notice.contains("\"Very-Long-Computer-Na...\""), "{notice}");
    }

    #[test]
    fn find_auto_connects_only_one_free_pc() {
        assert!(auto_connect_allowed(1, false, false));
        assert!(!auto_connect_allowed(0, false, false));
        assert!(!auto_connect_allowed(2, false, false));
        assert!(!auto_connect_allowed(1, true, false));
        assert!(!auto_connect_allowed(1, false, true));

        // Several found PCs stay on the Find list: no connection starts and a code in the
        // field is left alone.
        let mut state = test_state();
        state.scan.kind = Some(ServiceKind::Desk);
        state.scan.found = vec![
            found_pc(
                "A",
                [192, 168, 1, 20],
                Service::Desk { edge: Edge::Right },
                4260,
            ),
            found_pc(
                "B",
                [192, 168, 1, 21],
                Service::Desk { edge: Edge::Left },
                4260,
            ),
        ];
        fill_from_found(&mut state, ServiceKind::Desk, 0, false);
        state.field_mut(FieldId::DeskCode).set_text("typed-code");
        auto_connect_after_find(&mut state, ServiceKind::Desk);
        assert!(state.desk.handle.is_none());
        assert_eq!(state.field(FieldId::DeskCode).text(), "typed-code");
    }

    #[test]
    fn tools_tab_lists_tools_and_modals_block_the_page() {
        let mut state = test_state();
        state.page = Page::Settings;
        state.settings_tab = SettingsTab::Tools;
        let list = targets(&state);
        assert!(list.iter().any(|(_, t)| *t == Target::CheckUpdates));
        assert!(list.iter().any(|(_, t)| *t == Target::RunSelfTest));
        assert!(list.iter().any(|(_, t)| *t == Target::ViewLog));
        assert!(list.iter().any(|(_, t)| *t == Target::RestartAdmin));
        assert!(!list.iter().any(|(_, t)| *t == Target::OpenDownload));

        // A newer release adds the download button.
        {
            let mut update = state.update_live.lock().unwrap();
            update.phase = UpdatePhase::Done(UpdateStatus::Newer {
                version: "2099.1.1".into(),
                url: "https://github.com/cronner/RustUnion/releases/tag/v2099.1.1".into(),
            });
        }
        assert!(
            targets(&state)
                .iter()
                .any(|(_, t)| *t == Target::OpenDownload)
        );

        // The log modal only exposes its own buttons.
        state.log_modal = Some(LogModal {
            scroll_from_bottom: 0,
        });
        let names: Vec<Target> = targets(&state).into_iter().map(|(_, t)| t).collect();
        assert_eq!(
            names,
            vec![Target::CloseModal, Target::CopyLog, Target::ClearLog]
        );
        assert_eq!(
            focus_order(&state),
            vec![
                Focus::Target(Target::CloseModal),
                Focus::Target(Target::CopyLog),
                Focus::Target(Target::ClearLog),
            ]
        );
        state.log_modal = None;

        // The self-test modal only exposes Close.
        state.diag_modal = Some(Vec::new());
        let names: Vec<Target> = targets(&state).into_iter().map(|(_, t)| t).collect();
        assert_eq!(names, vec![Target::CloseModal]);
        assert_eq!(focus_order(&state), vec![Focus::Target(Target::CloseModal)]);
    }

    #[test]
    fn preset_buttons_apply_and_save_settings() {
        let mut state = test_state();
        let dir =
            std::env::temp_dir().join(format!("rustunion-preset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        state.data_dir = dir.clone();
        state.page = Page::Settings;
        state.settings_tab = SettingsTab::RemoteDesktop;
        activate(&mut state, HWND::default(), Target::SegmentPreset(2));
        assert_eq!(state.settings.fps, 60);
        assert_eq!(state.settings.bitrate_mbps, 16);
        assert!(!state.settings.adaptive);
        assert_eq!(state.settings.active_preset(), Some(QualityPreset::Video));
        assert_eq!(Settings::load(&dir), state.settings);
        activate(&mut state, HWND::default(), Target::SegmentPreset(1));
        assert_eq!(state.settings.fps, 15);
        assert_eq!(state.settings.bitrate_mbps, 8);
        assert!(!state.settings.adaptive);
        assert_eq!(state.settings.active_preset(), Some(QualityPreset::Text));
        activate(&mut state, HWND::default(), Target::SegmentPreset(0));
        assert!(state.settings.adaptive);
        assert_eq!(state.settings.fps, 30);
        assert_eq!(state.settings.active_preset(), Some(QualityPreset::Auto));
        activate(&mut state, HWND::default(), Target::Toggle(ToggleId::Audio));
        assert!(!state.settings.audio);
        activate(
            &mut state,
            HWND::default(),
            Target::Toggle(ToggleId::DeskAutostart),
        );
        assert!(state.settings.desk_autostart);
        assert!(state.settings.desk_audio);
        activate(
            &mut state,
            HWND::default(),
            Target::Toggle(ToggleId::DeskAudio),
        );
        assert!(!state.settings.desk_audio);
        assert_eq!(Settings::load(&dir), state.settings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_address_helpers_and_clickable_entries() {
        assert_eq!(recent_host("192.168.1.20:4252"), "192.168.1.20");
        assert_eq!(recent_host("192.168.1.20"), "192.168.1.20");
        assert_eq!(recent_host("[::1]:4252"), "::1");
        assert!(recent_matches("192.168.1.20:4252", "192.168.1.20"));
        assert!(recent_matches("PC.LAN", "pc.lan:4260"));
        assert!(recent_matches("PC.LAN:4252", "pc.lan:4252"));
        assert!(!recent_matches("192.168.1.20:4252", "192.168.1.20:4260"));
        assert_eq!(
            host_ipv4("192.168.1.20:4260"),
            Some(Ipv4Addr::new(192, 168, 1, 20))
        );
        assert_eq!(host_ipv4("example.com:4252"), None);

        let mut state = test_state();
        state.page = Page::Connect;
        state.recent.push(RecentPc {
            name: "Office PC".into(),
            address: "192.168.1.20:4252".into(),
            mac: Some("aa:bb:cc:dd:ee:ff".into()),
            last_used: 0,
        });
        state.recent.push(RecentPc {
            name: "Office Desk".into(),
            address: "192.168.1.20:4260".into(),
            mac: None,
            last_used: 0,
        });
        // Each page shows only the entries for its own port.
        let list = targets(&state);
        assert!(list.iter().any(|(_, t)| *t == Target::RecentPc(0)));
        assert!(list.iter().any(|(_, t)| *t == Target::WakeRecent(0)));
        assert!(!list.iter().any(|(_, t)| *t == Target::RecentPc(1)));
        activate(&mut state, HWND::default(), Target::RecentPc(0));
        assert_eq!(state.field(FieldId::Address).text(), "192.168.1.20:4252");
        state.page = Page::UseInput;
        let list = targets(&state);
        assert!(list.iter().any(|(_, t)| *t == Target::RecentPc(1)));
        assert!(!list.iter().any(|(_, t)| *t == Target::RecentPc(0)));
        activate(&mut state, HWND::default(), Target::RecentPc(1));
        assert_eq!(
            state.field(FieldId::DeskAddress).text(),
            "192.168.1.20:4260"
        );
    }

    #[test]
    fn update_status_messages_and_url_validation() {
        assert!(update_status_text(&UpdatePhase::Checking).contains("Checking"));
        assert!(
            update_status_text(&UpdatePhase::Done(UpdateStatus::UpToDate)).contains("up to date")
        );
        assert!(
            update_status_text(&UpdatePhase::Done(UpdateStatus::Newer {
                version: "2099.1.1".into(),
                url: "https://github.com/cronner/RustUnion/releases/tag/v2099.1.1".into(),
            }))
            .contains("2099.1.1")
        );
        assert!(valid_release_url(
            "https://github.com/cronner/RustUnion/releases/tag/v2099.1.1"
        ));
        assert!(!valid_release_url("https://example.com/"));
        assert!(!valid_release_url(
            "https://github.com/cronner/RustUnion/evil\n"
        ));
    }

    #[test]
    fn elevated_restart_waits_for_the_old_instance() {
        assert!(RESTART_MUTEX_RETRY * RESTART_MUTEX_ATTEMPTS as u32 >= Duration::from_secs(5));
    }

    #[test]
    fn encryption_toggle_saves_and_explains_the_change() {
        let mut state = test_state();
        let dir =
            std::env::temp_dir().join(format!("rustunion-encryption-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        state.data_dir = dir.clone();
        state.page = Page::Settings;
        state.settings_tab = SettingsTab::RemoteDesktop;
        assert!(state.settings.encryption);
        activate(
            &mut state,
            HWND::default(),
            Target::Toggle(ToggleId::Encryption),
        );
        assert!(!state.settings.encryption);
        assert_eq!(Settings::load(&dir), state.settings);
        let notice = state.notice.as_ref().expect("notice").text.clone();
        assert!(notice.contains("unencrypted"), "{notice}");
        activate(
            &mut state,
            HWND::default(),
            Target::Toggle(ToggleId::Encryption),
        );
        assert!(state.settings.encryption);
        assert_eq!(Settings::load(&dir), state.settings);
        let notice = state.notice.as_ref().expect("notice").text.clone();
        assert!(notice.contains("encrypted"), "{notice}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_toggles_fit_above_the_footer_and_encryption_is_in_the_focus_order() {
        let mut state = test_state();
        state.page = Page::Settings;
        state.settings_tab = SettingsTab::RemoteDesktop;
        let order = focus_order(&state);
        let encryption = order
            .iter()
            .position(|focus| *focus == Focus::Target(Target::Toggle(ToggleId::Encryption)))
            .expect("encryption toggle in focus order");
        let software = order
            .iter()
            .position(|focus| *focus == Focus::Target(Target::Toggle(ToggleId::SoftwareEncoder)))
            .expect("software encoder toggle in focus order");
        assert_eq!(encryption, software + 1);
        let list = targets(&state);
        let rect_of = |wanted: Target| {
            list.iter()
                .find(|(_, target)| *target == wanted)
                .map(|(rect, _)| *rect)
                .unwrap_or_else(|| panic!("missing target {wanted:?}"))
        };
        let toggles = [
            ToggleId::AllowLan,
            ToggleId::RemoteInput,
            ToggleId::ShowCursor,
            ToggleId::SoftwareEncoder,
            ToggleId::Encryption,
            ToggleId::Autostart,
            ToggleId::DeskAutostart,
        ];
        let rects: Vec<RECT> = toggles
            .iter()
            .map(|toggle| rect_of(Target::Toggle(*toggle)))
            .collect();
        let footer_top = state.client_h - 42;
        for (index, rect) in rects.iter().enumerate() {
            assert!(
                rect.bottom <= footer_top,
                "{:?} overlaps the footer notice band",
                toggles[index]
            );
            assert!(
                rect.top >= 96,
                "{:?} is above the Settings cards",
                toggles[index]
            );
        }
        for (i, first) in rects.iter().enumerate() {
            for (j, second) in rects.iter().enumerate().skip(i + 1) {
                let overlap = first.left < second.right
                    && second.left < first.right
                    && first.top < second.bottom
                    && second.top < first.bottom;
                assert!(!overlap, "{:?} overlaps {:?}", toggles[i], toggles[j]);
            }
        }
    }
}
