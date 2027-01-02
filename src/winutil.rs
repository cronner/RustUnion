//! Small helpers shared by the app window, the host and the viewer (console handling, error
//! dialog, video backend and frame utilities).

use std::io::ErrorKind;
use std::sync::Arc;

use kessel_video::{PixelFormat, VideoBackend, VideoFrame};

use crate::secure::SecureError;

/// Detaches this process from its console, used by `host --hidden` (the autostart mode). A
/// terminal the process was started from keeps its window; only this process's own login
/// console closes. A process without a console (for example one started by a service) is left
/// unchanged.
pub fn hide_console_window() {
    use windows::Win32::System::Console::FreeConsole;
    // SAFETY: FreeConsole only detaches this process from its own console. It takes no handles
    // or buffers that must stay alive.
    unsafe {
        let _ = FreeConsole();
    }
}

/// Gives command-line output a visible stream when the program was started from `cmd.exe` or
/// PowerShell. The binary uses the Windows GUI subsystem so double-clicking it never opens a
/// console; shells do not hand their console to GUI programs, so `AttachConsole` is needed
/// there. When stdout is already a pipe or a file (Git Bash, scripts, IDE terminals) it is
/// left untouched.
pub fn attach_parent_console() {
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };
    use windows::core::w;
    // SAFETY: these calls only inspect or attach this process's console and standard handles;
    // the handle returned by CreateFileW stays open for the life of the process.
    unsafe {
        let has_output = GetStdHandle(STD_OUTPUT_HANDLE)
            .is_ok_and(|handle| !handle.0.is_null() && handle != INVALID_HANDLE_VALUE);
        if has_output {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let Ok(handle) = CreateFileW(
            w!("CONOUT$"),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_WRITE | FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return;
        };
        let _ = SetStdHandle(STD_OUTPUT_HANDLE, handle);
        let _ = SetStdHandle(STD_ERROR_HANDLE, handle);
    }
}

/// Shows a blocking error dialog. Used when the app window cannot open and there is no console
/// to print to.
pub fn message_box_error(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;
    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both buffers are NUL-terminated and live for the duration of the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Opens the Windows capture/codec backend from `kessel-video`.
pub fn system_backend() -> Result<Arc<dyn VideoBackend>, String> {
    kessel_video::system(kessel_video::SystemConfig::default())
        .map_err(|e| format!("Windows video backend unavailable: {e}"))
}

/// How long `force_foreground` waits for Windows to switch the foreground window before it
/// tries harder, and again after its last try.
const FOREGROUND_WAIT_STEPS: u32 = 6;
const FOREGROUND_WAIT_STEP: std::time::Duration = std::time::Duration::from_millis(10);

/// Keyboard input for one Alt press or release. Both go in one `SendInput` call so Alt cannot
/// stay down.
fn alt_key_input(pressed: bool) -> windows::Win32::UI::Input::KeyboardAndMouse::INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, VK_MENU,
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_MENU,
                wScan: 0,
                dwFlags: if pressed {
                    KEYBD_EVENT_FLAGS(0)
                } else {
                    KEYEVENTF_KEYUP
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Joins the input queues of the foreground window's thread and `hwnd`'s thread, raises the
/// window, and leaves the queues again.
///
/// SAFETY: the thread ids come from valid window handles, and the queues are detached again
/// before returning.
unsafe fn attach_and_raise(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    };
    // SAFETY: the caller upholds the contract above; failures only leave the window where it
    // was.
    unsafe {
        let foreground = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let foreground_thread = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let target_thread = GetWindowThreadProcessId(hwnd, None);
        let mut attached_foreground = false;
        let mut attached_target = false;
        if foreground_thread != 0 && foreground_thread != current {
            attached_foreground = AttachThreadInput(current, foreground_thread, true).as_bool();
        }
        if target_thread != 0 && target_thread != current && target_thread != foreground_thread {
            attached_target = AttachThreadInput(current, target_thread, true).as_bool();
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        if attached_target {
            let _ = AttachThreadInput(current, target_thread, false);
        }
        if attached_foreground {
            let _ = AttachThreadInput(current, foreground_thread, false);
        }
    }
}

/// Waits a short while for `hwnd` to be the foreground window.
fn wait_for_foreground(hwnd: windows::Win32::Foundation::HWND) -> bool {
    for _ in 0..FOREGROUND_WAIT_STEPS {
        // SAFETY: GetForegroundWindow only reads the current foreground window.
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == hwnd {
            return true;
        }
        std::thread::sleep(FOREGROUND_WAIT_STEP);
    }
    // SAFETY: same read as above.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == hwnd }
}

/// Brings `hwnd` to the foreground from a background process and returns whether `hwnd` is the
/// foreground window afterwards.
///
/// The first try joins the input queues of the foreground and target threads around
/// `SetForegroundWindow` (the usual workaround for Windows' foreground lock). If Windows still
/// keeps another window in front, the function taps Alt once, which resets that lock, and
/// tries again. The Alt tap is sent with `SendInput`, so RustUnion's own low-level hooks
/// ignore it like all injected input.
pub(crate) fn force_foreground(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::SendInput;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: all calls only use valid window handles and thread ids; the Alt tap is a
    // harmless pair of an Alt-down and an Alt-up event in one call, and the join is undone.
    unsafe {
        if GetForegroundWindow() == hwnd {
            return true;
        }
        attach_and_raise(hwnd);
        if wait_for_foreground(hwnd) {
            return true;
        }
        let alt_tap = [alt_key_input(true), alt_key_input(false)];
        let sent = SendInput(
            &alt_tap,
            std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>() as i32,
        );
        if sent != alt_tap.len() as u32 {
            // Windows may have inserted only the Alt-down. Send a separate Alt-up so Alt
            // cannot stay down.
            let alt_up = [alt_key_input(false)];
            let _ = SendInput(
                &alt_up,
                std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>() as i32,
            );
        }
        attach_and_raise(hwnd);
        wait_for_foreground(hwnd)
    }
}

/// Error kinds that mean the TCP peer went away (used to end a session quietly).
pub fn is_disconnect_kind(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::BrokenPipe
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::UnexpectedEof
            | ErrorKind::TimedOut
            | ErrorKind::NotConnected
    )
}

/// True when a transport error means the peer closed or reset the connection.
pub fn is_peer_gone(error: &SecureError) -> bool {
    match error {
        SecureError::PeerClosed => true,
        SecureError::Io(e) => is_disconnect_kind(e.kind()),
        _ => false,
    }
}

/// Fits `frame_w` x `frame_h` into `max_w` x `max_h` and rounds to an even coded size the H.264
/// encoder accepts. `fit_within` already keeps the aspect ratio and rounds to even; the clamp
/// covers tiny windows and the 16..=8192 encoder limit.
pub fn coded_size_for(frame_w: u32, frame_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = kessel_video::fit_within(
        frame_w.max(16),
        frame_h.max(16),
        max_w.max(16),
        max_h.max(16),
    );
    let even = |value: u32| (value & !1).clamp(16, 8192);
    (even(w), even(h))
}

/// Fits a frame into a window and returns `(offset_x, offset_y, width, height)` of the drawn
/// image inside the window. The image is centred with black bars where the aspect ratios differ.
pub fn fit_rect(frame_w: u32, frame_h: u32, win_w: u32, win_h: u32) -> (u32, u32, u32, u32) {
    if frame_w == 0 || frame_h == 0 || win_w == 0 || win_h == 0 {
        return (0, 0, win_w, win_h);
    }
    let scale = (f64::from(win_w) / f64::from(frame_w)).min(f64::from(win_h) / f64::from(frame_h));
    let dw = ((f64::from(frame_w) * scale).round() as u32).clamp(1, win_w);
    let dh = ((f64::from(frame_h) * scale).round() as u32).clamp(1, win_h);
    ((win_w - dw) / 2, (win_h - dh) / 2, dw, dh)
}

/// Initial viewer window size: fits the streamed size into a comfortable box while keeping the
/// aspect ratio, never smaller than a usable window.
pub fn viewer_window_size(stream_w: u32, stream_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) =
        kessel_video::fit_within(stream_w.max(2), stream_h.max(2), max_w.max(2), max_h.max(2));
    (w.max(2), h.max(2))
}

/// Truncates a string to at most `max_bytes` bytes without splitting a UTF-8 character.
pub fn truncate_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

/// Converts a decoded CPU frame (BGRA or RGBA) into tightly packed RGBA pixels for a PNG.
pub fn frame_to_rgba(frame: &VideoFrame) -> Result<(u32, u32, Vec<u8>), String> {
    let planes = frame
        .planes()
        .ok_or_else(|| "decoded frame has no CPU planes".to_string())?;
    let (width, height) = (frame.width, frame.height);
    let row_bytes = width as usize * 4;
    let mut out = vec![0u8; row_bytes * height as usize];
    match planes.format {
        PixelFormat::Bgra => {
            for y in 0..height {
                let row = planes.row(0, y as usize, width, height);
                let dst = &mut out[y as usize * row_bytes..(y as usize + 1) * row_bytes];
                for (src, px) in row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    px[0] = src[2];
                    px[1] = src[1];
                    px[2] = src[0];
                    px[3] = 255;
                }
            }
        }
        PixelFormat::Rgba => {
            for y in 0..height {
                let row = planes.row(0, y as usize, width, height);
                let dst = &mut out[y as usize * row_bytes..(y as usize + 1) * row_bytes];
                for (src, px) in row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    px[..3].copy_from_slice(&src[..3]);
                    px[3] = 255;
                }
            }
        }
        other => {
            return Err(format!(
                "unexpected decoded pixel format {other:?} (expected BGRA or RGBA)"
            ));
        }
    }
    Ok((width, height, out))
}

/// PNG bytes of the 64 x 64 app icon, embedded in the executable so the winit windows (viewer
/// and demo) show the same icon as the main window and the `.exe` file.
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon-64.png");

/// Decodes the embedded icon PNG into tightly packed 8-bit RGBA pixels and its dimensions.
fn decode_app_icon_png() -> Option<(Vec<u8>, u32, u32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(APP_ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buffer.truncate(info.buffer_size());
    Some((buffer, info.width, info.height))
}

/// Builds the icon for a winit window from the embedded PNG. Returns `None` if the image
/// cannot be decoded; the window then keeps the executable's icon resource.
pub fn app_window_icon() -> Option<winit::window::Icon> {
    let (rgba, width, height) = decode_app_icon_png()?;
    winit::window::Icon::from_rgba(rgba, width, height).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_app_icon_decodes_as_rgba() {
        let (rgba, width, height) = decode_app_icon_png().expect("embedded icon decodes");
        assert_eq!((width, height), (64, 64));
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert!(app_window_icon().is_some());
    }

    #[test]
    fn coded_size_is_even_and_clamped() {
        assert_eq!(coded_size_for(1279, 719, 1920, 1080), (1278, 718));
        assert_eq!(coded_size_for(960, 540, 1920, 1080), (960, 540));
        assert_eq!(coded_size_for(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(coded_size_for(3, 3, 1920, 1080), (16, 16));
        assert_eq!(coded_size_for(171, 93, 100, 100), (100, 54));
    }

    #[test]
    fn fit_rect_letterboxes_and_fills() {
        assert_eq!(fit_rect(4, 2, 60, 20), (10, 0, 40, 20));
        assert_eq!(fit_rect(2, 4, 20, 20), (5, 0, 10, 20));
        assert_eq!(fit_rect(16, 9, 1280, 720), (0, 0, 1280, 720));
        assert_eq!(fit_rect(16, 9, 1280, 1024), (0, 152, 1280, 720));
        assert_eq!(fit_rect(0, 9, 100, 50), (0, 0, 100, 50));
    }

    #[test]
    fn alt_tap_is_alt_down_then_alt_up() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MENU,
        };
        let down = alt_key_input(true);
        // SAFETY: reading the union field that the function just initialized.
        let down = unsafe { down.Anonymous.ki };
        assert_eq!(down.wVk, VK_MENU);
        assert_eq!(down.dwFlags, KEYBD_EVENT_FLAGS(0));
        let up = alt_key_input(false);
        // SAFETY: same field as above.
        let up = unsafe { up.Anonymous.ki };
        assert_eq!(up.wVk, VK_MENU);
        assert_eq!(up.dwFlags, KEYEVENTF_KEYUP);
    }

    #[test]
    fn truncate_keeps_utf8_boundaries() {
        assert_eq!(truncate_utf8("abc", 5), "abc");
        assert_eq!(truncate_utf8("abcdef", 4), "abcd");
        assert_eq!(truncate_utf8("ååå", 4), "åå");
        assert_eq!(truncate_utf8("ååå", 3), "å");
        assert_eq!(truncate_utf8("ååå", 1), "");
    }
}
