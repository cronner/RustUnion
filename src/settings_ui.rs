//! In-app settings window for `rustunion` (Windows only).
//!
//! The viewer opens it with `Ctrl+Alt+S`; `rustunion settings` (or `rustunion`
//! with no arguments) opens the same window directly. It holds the "Start host with Windows"
//! switch, which applies the change through [`crate::autostart`] as soon as it is clicked.
//!
//! The window is custom-drawn with GDI in the same dark palette as the viewer (background
//! `#141C26`, amber accent `#F59E0B`) so it looks like part of the app and does not depend on
//! classic Win32 control theming. Mouse and keyboard both work: click the card or button, Tab
//! moves focus, Space/Enter activates, and Esc closes.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FillRect, GetStockObject, GetTextExtentPoint32W,
    HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, NULL_BRUSH, PAINTSTRUCT, PS_NULL, PS_SOLID,
    RoundRect, SRCCOPY, ScreenToClient, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    HTCLIENT, IDC_ARROW, IDC_HAND, IDI_APPLICATION, LoadCursorW, LoadIconW, MSG, PostQuitMessage,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_PRINTCLIENT, WM_SETCURSOR, WNDCLASS_STYLES,
    WNDCLASSEXW, WS_CAPTION, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{PCWSTR, w};

const WINDOW_CLASS: &str = "RustUnionSettings";
const WINDOW_TITLE: &str = "RustUnion — Settings";

/// `WM_MOUSELEAVE` (not exposed by the `windows` crate module we use).
const WM_MOUSELEAVE: u32 = 675;
const WM_PRINT: u32 = 0x0317;
const WM_NCDESTROY: u32 = 130;
const WM_DESTROY: u32 = 2;
const WM_CLOSE: u32 = 16;
const WM_SETFOCUS: u32 = 7;
const WM_KILLFOCUS: u32 = 8;

// Logical client size and layout at 96 DPI. All values are scaled by the window DPI.
const CLIENT_W: i32 = 520;
const CLIENT_H: i32 = 300;
const ACCENT_BAR: (i32, i32, i32, i32) = (18, 26, 4, 24);
const HEADING: (i32, i32, i32, i32) = (32, 18, 456, 34);
const SUBTITLE: (i32, i32, i32, i32) = (32, 54, 456, 18);
const CARD: (i32, i32, i32, i32) = (28, 88, 464, 90);
const ROW_TITLE: (i32, i32, i32, i32) = (48, 108, 340, 22);
const ROW_DESC: (i32, i32, i32, i32) = (48, 132, 350, 18);
const TOGGLE: (i32, i32, i32, i32) = (422, 120, 46, 26);
const INFO1: (i32, i32, i32, i32) = (32, 194, 456, 18);
const INFO2: (i32, i32, i32, i32) = (32, 214, 456, 18);
const BUTTON: (i32, i32, i32, i32) = (400, 244, 88, 34);
const HINT: (i32, i32, i32, i32) = (32, 244, 350, 34);

// Palette (RGB, converted to COLORREF below). Matches the viewer's background and status bar.
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}
const BG: COLORREF = rgb(20, 28, 38);
const CARD_BG: COLORREF = rgb(26, 37, 52);
const CARD_BG_HOVER: COLORREF = rgb(31, 45, 63);
const CARD_BORDER: COLORREF = rgb(41, 56, 74);
const CARD_BORDER_HOVER: COLORREF = rgb(59, 80, 106);
const TEXT_PRIMARY: COLORREF = rgb(248, 250, 252);
const TEXT_SECONDARY: COLORREF = rgb(148, 163, 184);
const TEXT_MUTED: COLORREF = rgb(125, 143, 168);
const TEXT_CODE: COLORREF = rgb(203, 213, 225);
const ACCENT: COLORREF = rgb(245, 158, 11);
const TOGGLE_OFF: COLORREF = rgb(51, 65, 85);
const KNOB_OFF: COLORREF = rgb(203, 213, 225);
const KNOB_ON: COLORREF = rgb(255, 255, 255);
const BUTTON_BG: COLORREF = rgb(30, 41, 59);
const BUTTON_BG_HOVER: COLORREF = rgb(38, 54, 76);
const BUTTON_BG_PRESSED: COLORREF = rgb(22, 32, 47);
const BUTTON_BORDER: COLORREF = rgb(51, 65, 85);
const BUTTON_BORDER_HOVER: COLORREF = rgb(82, 105, 136);
const ERROR_TEXT: COLORREF = rgb(252, 165, 165);

const DT_BASE: u32 = DT_LEFT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_NOPREFIX.0 | DT_END_ELLIPSIS.0;
const DT_CENTERED: u32 = DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_NOPREFIX.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusTarget {
    Toggle,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Row,
    Close,
}

struct SettingsState {
    enabled: bool,
    /// Host options shown under "At sign-in" / "When turned on".
    signin_args: String,
    focus: FocusTarget,
    hot: Option<Target>,
    pressed: Option<Target>,
    focused: bool,
    error: Option<String>,
    dpi: u32,
}

#[derive(Clone, Copy)]
struct Layout {
    dpi: u32,
}

impl Layout {
    fn px(&self, value: i32) -> i32 {
        ((value as f64) * (self.dpi as f64) / 96.0).round() as i32
    }

    fn rect(&self, bounds: (i32, i32, i32, i32)) -> RECT {
        let (x, y, width, height) = bounds;
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + width),
            bottom: self.px(y + height),
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn contains(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn draw_format(flags: u32) -> windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT {
    windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags)
}

fn fill_rect(hdc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: `hdc` is the paint or memory device context owned by the paint routine, and
    // `rect` is a plain in/out value on the stack. The brush is deleted after use.
    unsafe {
        let brush = CreateSolidBrush(color);
        let old = SelectObject(hdc, HGDIOBJ(brush.0));
        let _ = FillRect(hdc, &rect, brush);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn fill_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF) {
    // SAFETY: `hdc` is a valid device context; the brush and pen are created here and deleted
    // after they are deselected again.
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn fill_round_border(
    hdc: HDC,
    rect: RECT,
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
    border_width: i32,
) {
    // SAFETY: `hdc` is a valid device context; both GDI objects are created here and deleted
    // after the previous objects are selected back in.
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, border_width, border);
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn stroke_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF, width: i32) {
    // SAFETY: `hdc` is a valid device context; the hollow stock brush needs no cleanup and the
    // pen is deleted after it is deselected.
    unsafe {
        let pen = CreatePen(PS_SOLID, width, color);
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius * 2,
            radius * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn fill_ellipse(hdc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: `hdc` is a valid device context; brush and pen are created here and deleted after
    // they are deselected again.
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = Ellipse(hdc, rect.left, rect.top, rect.right, rect.bottom);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn create_ui_font(layout: Layout, size: i32, weight: i32, face: PCWSTR) -> HFONT {
    // SAFETY: `face` is a static wide string literal, and CreateFontW copies its contents while
    // returning an independently owned font handle.
    unsafe {
        CreateFontW(
            -layout.px(size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    hdc: HDC,
    layout: Layout,
    text: &str,
    size: i32,
    weight: i32,
    face: PCWSTR,
    color: COLORREF,
    rect: RECT,
    flags: u32,
) {
    let font = create_ui_font(layout, size, weight, face);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut rc = rect;
    // SAFETY: `hdc` is a valid device context, `font` was just created and is deleted after it
    // is deselected, and the text buffer and rectangle are valid for the duration of the call.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color);
        DrawTextW(hdc, &mut units, &mut rc, draw_format(flags));
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

fn text_width(hdc: HDC, layout: Layout, text: &str, size: i32, weight: i32, face: PCWSTR) -> i32 {
    let font = create_ui_font(layout, size, weight, face);
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut extent = windows::Win32::Foundation::SIZE::default();
    // SAFETY: `hdc` is a valid device context, `font` is deselected and deleted after the
    // measurement, and the text slice and SIZE output are valid stack values.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(hdc, &units, &mut extent);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
    extent.cx
}

fn hit_test(state: &SettingsState, x: i32, y: i32) -> Option<Target> {
    let layout = Layout { dpi: state.dpi };
    if contains(&layout.rect(CARD), x, y) {
        Some(Target::Row)
    } else if contains(&layout.rect(BUTTON), x, y) {
        Some(Target::Close)
    } else {
        None
    }
}

fn invalidate(hwnd: HWND) {
    // SAFETY: `hwnd` is our settings window; a null update rectangle asks for the whole client
    // area to be repainted.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

fn paint_window(hwnd: HWND, hdc: HDC, state: &SettingsState) {
    let mut client = RECT::default();
    // SAFETY: `hwnd` is our window and `client` is a valid RECT output.
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let width = client.right.max(1);
    let height = client.bottom.max(1);
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        BG,
    );

    let layout = Layout { dpi: state.dpi };
    let row_hover = state.hot == Some(Target::Row);
    let button_hover = state.hot == Some(Target::Close);
    let button_pressed = button_hover && state.pressed == Some(Target::Close);

    // Accent mark and heading.
    fill_round(hdc, layout.rect(ACCENT_BAR), layout.px(2), ACCENT);
    draw_text(
        hdc,
        layout,
        "Remote desktop host",
        24,
        600,
        w!("Segoe UI"),
        TEXT_PRIMARY,
        layout.rect(HEADING),
        DT_BASE,
    );
    draw_text(
        hdc,
        layout,
        "Choose how the host starts on this computer.",
        13,
        400,
        w!("Segoe UI"),
        TEXT_SECONDARY,
        layout.rect(SUBTITLE),
        DT_BASE,
    );

    // Switch card.
    let card = layout.rect(CARD);
    fill_round_border(
        hdc,
        card,
        layout.px(12),
        if row_hover { CARD_BG_HOVER } else { CARD_BG },
        if row_hover {
            CARD_BORDER_HOVER
        } else {
            CARD_BORDER
        },
        1,
    );
    draw_text(
        hdc,
        layout,
        "Start host with Windows",
        15,
        600,
        w!("Segoe UI"),
        TEXT_PRIMARY,
        layout.rect(ROW_TITLE),
        DT_BASE,
    );
    draw_text(
        hdc,
        layout,
        "Runs hidden in the background when you sign in.",
        12,
        400,
        w!("Segoe UI"),
        TEXT_SECONDARY,
        layout.rect(ROW_DESC),
        DT_BASE,
    );

    // Toggle switch.
    let track = layout.rect(TOGGLE);
    fill_round(
        hdc,
        track,
        layout.px(13),
        if state.enabled { ACCENT } else { TOGGLE_OFF },
    );
    let knob = layout.px(20);
    let knob_left = if state.enabled {
        track.right - layout.px(3) - knob
    } else {
        track.left + layout.px(3)
    };
    let knob_top = track.top + ((track.bottom - track.top) - knob) / 2;
    fill_ellipse(
        hdc,
        RECT {
            left: knob_left,
            top: knob_top,
            right: knob_left + knob,
            bottom: knob_top + knob,
        },
        if state.enabled { KNOB_ON } else { KNOB_OFF },
    );

    // Keyboard focus ring around the focused control, only while the window has focus.
    if state.focused {
        match state.focus {
            FocusTarget::Toggle => {
                let ring = layout.rect((CARD.0 - 3, CARD.1 - 3, CARD.2 + 6, CARD.3 + 6));
                stroke_round(hdc, ring, layout.px(14), ACCENT, layout.px(2).max(1));
            }
            FocusTarget::Close => {
                let ring = layout.rect((BUTTON.0 - 3, BUTTON.1 - 3, BUTTON.2 + 6, BUTTON.3 + 6));
                stroke_round(hdc, ring, layout.px(10), ACCENT, layout.px(2).max(1));
            }
        }
    }

    // What the login entry runs and where the pairing code lives. Both values share one
    // value column so the two rows line up, also when the first label changes with the switch.
    let info_font = 12;
    let info_label_x = layout.rect(INFO1).left;
    let info_y = layout.rect(INFO1).top;
    let info_h = layout.rect(INFO1).bottom - info_y;
    let info_face = w!("Segoe UI");
    let code_face = w!("Consolas");
    let label1 = if state.enabled {
        "At sign-in:"
    } else {
        "When turned on:"
    };
    let label2 = "Pairing code:";
    let measure = |text: &str| text_width(hdc, layout, text, info_font, 400, info_face);
    let value_x = info_label_x
        + measure("At sign-in:")
            .max(measure("When turned on:"))
            .max(measure(label2))
        + layout.px(10);
    draw_text_coords(
        hdc,
        layout,
        label1,
        info_font,
        400,
        info_face,
        TEXT_MUTED,
        info_label_x,
        info_y,
        info_h,
    );
    draw_text_coords(
        hdc,
        layout,
        &format!("host {}", state.signin_args),
        info_font,
        400,
        code_face,
        TEXT_CODE,
        value_x,
        info_y,
        info_h,
    );
    let info2_y = layout.rect(INFO2).top;
    let info2_h = layout.rect(INFO2).bottom - info2_y;
    draw_text_coords(
        hdc,
        layout,
        label2,
        info_font,
        400,
        info_face,
        TEXT_MUTED,
        info_label_x,
        info2_y,
        info2_h,
    );
    draw_text_coords(
        hdc,
        layout,
        "host-code.txt",
        info_font,
        400,
        code_face,
        TEXT_CODE,
        value_x,
        info2_y,
        info2_h,
    );

    // Footer hint or inline error (single line, ellipsis if it is longer than the space left of
    // the Close button).
    let hint = layout.rect(HINT);
    if let Some(error) = &state.error {
        draw_text(
            hdc,
            layout,
            error,
            12,
            400,
            w!("Segoe UI"),
            ERROR_TEXT,
            hint,
            DT_BASE,
        );
    } else {
        draw_text(
            hdc,
            layout,
            "Changes are saved immediately.",
            12,
            400,
            w!("Segoe UI"),
            TEXT_MUTED,
            hint,
            DT_BASE,
        );
    }

    // Close button.
    let button = layout.rect(BUTTON);
    fill_round_border(
        hdc,
        button,
        layout.px(8),
        if button_pressed {
            BUTTON_BG_PRESSED
        } else if button_hover {
            BUTTON_BG_HOVER
        } else {
            BUTTON_BG
        },
        if button_hover {
            BUTTON_BORDER_HOVER
        } else {
            BUTTON_BORDER
        },
        layout.px(1).max(1),
    );
    draw_text(
        hdc,
        layout,
        "Close",
        13,
        600,
        w!("Segoe UI"),
        TEXT_PRIMARY,
        button,
        DT_CENTERED,
    );
}

/// Draws one line inside a horizontal band starting at `(x, y)`.
#[allow(clippy::too_many_arguments)]
fn draw_text_coords(
    hdc: HDC,
    layout: Layout,
    text: &str,
    size: i32,
    weight: i32,
    face: PCWSTR,
    color: COLORREF,
    x: i32,
    y: i32,
    height: i32,
) {
    let rect = RECT {
        left: x,
        top: y,
        right: layout.px(CLIENT_W - 32),
        bottom: y + height,
    };
    draw_text(hdc, layout, text, size, weight, face, color, rect, DT_BASE);
}

fn apply_toggle(hwnd: HWND, state: &mut SettingsState, enabled: bool) {
    match crate::autostart::set_enabled(enabled) {
        Ok(_) => {
            state.enabled = enabled;
            state.signin_args = crate::autostart::signin_args();
            state.error = None;
        }
        Err(error) => {
            state.error = Some(format!("Could not save the setting: {error}"));
        }
    }
    invalidate(hwnd);
}

fn activate(hwnd: HWND, state: &mut SettingsState, target: Target) {
    match target {
        Target::Row => apply_toggle(hwnd, state, !state.enabled),
        Target::Close => {
            // SAFETY: `hwnd` is our settings window.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `hwnd` is our window; the pointer is null until set and cleared in WM_NCDESTROY,
    // so any non-null value points at the live SettingsState box.
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SettingsState;
    let has_state = !state.is_null();

    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: `paint` is a valid PAINTSTRUCT output for our window.
            let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
            if has_state {
                // SAFETY: the state pointer was checked above and lives until WM_NCDESTROY.
                let state = unsafe { &mut *state };
                let mut client = RECT::default();
                // SAFETY: `hwnd` is our window and `client` is a valid RECT output.
                let _ = unsafe { GetClientRect(hwnd, &mut client) };
                let width = (client.right - client.left).max(1);
                let height = (client.bottom - client.top).max(1);
                // SAFETY: `hdc` is our live paint DC; the memory DC and bitmap are created from
                // it and released before EndPaint.
                unsafe {
                    let memory = CreateCompatibleDC(Some(hdc));
                    let bitmap = CreateCompatibleBitmap(hdc, width, height);
                    let old = SelectObject(memory, HGDIOBJ(bitmap.0));
                    paint_window(hwnd, memory, state);
                    let _ = BitBlt(hdc, 0, 0, width, height, Some(memory), 0, 0, SRCCOPY);
                    SelectObject(memory, old);
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                    let _ = DeleteDC(memory);
                }
            }
            // SAFETY: `paint` was filled by BeginPaint above and matches `hdc`.
            let _ = unsafe { EndPaint(hwnd, &paint) };
            return LRESULT(0);
        }
        WM_PRINTCLIENT | WM_PRINT => {
            if has_state {
                // SAFETY: the state pointer is live, and WM_PRINTCLIENT passes a device context
                // in wparam that is valid for the duration of this message.
                let state = unsafe { &*state };
                paint_window(hwnd, HDC(wparam.0 as *mut c_void), state);
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETFOCUS => {
            if has_state {
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                state.focused = true;
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            if has_state {
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                state.focused = false;
                invalidate(hwnd);
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            // Only the client area gets the hand; title bar and borders keep their own cursors.
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT && has_state {
                // SAFETY: the state pointer is live; GetCursorPos/ScreenToClient fill stack
                // values and do not keep pointers.
                let state = unsafe { &*state };
                let mut point = POINT::default();
                // SAFETY: `point` is a valid POINT output.
                let _ = unsafe { GetCursorPos(&mut point) };
                // SAFETY: `point` is a live POINT value and `hwnd` is our window.
                let _ = unsafe { ScreenToClient(hwnd, &mut point) };
                if hit_test(state, point.x, point.y).is_some() {
                    // SAFETY: the hand cursor is a shared system resource.
                    let cursor = unsafe { LoadCursorW(None, IDC_HAND) }.unwrap_or_default();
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
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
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
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                if state.hot.take().is_some() {
                    invalidate(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            if has_state {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: the state pointer is live; focusing the top-level window is valid.
                let state = unsafe { &mut *state };
                state.pressed = hit_test(state, x, y);
                if let Some(target) = state.pressed {
                    state.focus = match target {
                        Target::Row => FocusTarget::Toggle,
                        Target::Close => FocusTarget::Close,
                    };
                }
                // SAFETY: `hwnd` is our live window; it receives keyboard input after the click.
                let _ = unsafe { SetFocus(Some(hwnd)) };
                invalidate(hwnd);
                return LRESULT(0);
            }
        }
        WM_LBUTTONUP => {
            if has_state {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                let target = hit_test(state, x, y);
                let pressed = state.pressed.take();
                if let (Some(pressed), Some(target)) = (pressed, target)
                    && pressed == target
                {
                    activate(hwnd, state, target);
                } else {
                    invalidate(hwnd);
                }
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if has_state {
                let key = wparam.0 as u16;
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                if key == VK_ESCAPE.0 {
                    // SAFETY: `hwnd` is our settings window.
                    let _ = unsafe { DestroyWindow(hwnd) };
                    return LRESULT(0);
                }
                if key == VK_TAB.0 {
                    state.focus = match state.focus {
                        FocusTarget::Toggle => FocusTarget::Close,
                        FocusTarget::Close => FocusTarget::Toggle,
                    };
                    invalidate(hwnd);
                    return LRESULT(0);
                }
                if key == VK_SPACE.0 || key == VK_RETURN.0 {
                    // Bit 30 of lParam is set for auto-repeat keydown messages; ignore repeats so
                    // holding Space or Enter does not toggle or close over and over.
                    if (lparam.0 & 0x4000_0000) != 0 {
                        return LRESULT(0);
                    }
                    match state.focus {
                        FocusTarget::Toggle => {
                            let enabled = !state.enabled;
                            apply_toggle(hwnd, state, enabled);
                        }
                        FocusTarget::Close => {
                            // SAFETY: `hwnd` is our settings window.
                            let _ = unsafe { DestroyWindow(hwnd) };
                        }
                    }
                    return LRESULT(0);
                }
            }
        }
        WM_DPICHANGED => {
            if has_state {
                // SAFETY: the state pointer is live for the duration of the message.
                let state = unsafe { &mut *state };
                state.dpi = ((wparam.0 >> 16) & 0xFFFF).max(96) as u32;
                // SAFETY: for WM_DPICHANGED, lparam is a pointer to the suggested window rect
                // owned by the system for this message; it is copied before use.
                let suggested = lparam.0 as *const RECT;
                if !suggested.is_null() {
                    // SAFETY: checked non-null just above; the rectangle is valid for this
                    // message.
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
        WM_CLOSE => {
            // SAFETY: `hwnd` is our settings window.
            let _ = unsafe { DestroyWindow(hwnd) };
            return LRESULT(0);
        }
        WM_DESTROY => {
            // SAFETY: PostQuitMessage only posts WM_QUIT to this thread's message queue.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_NCDESTROY if has_state => {
            // SAFETY: `hwnd` is our window; clearing the stored pointer returns the box set
            // in `show_settings_window`, which is dropped here exactly once.
            let boxed = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut SettingsState;
            if !boxed.is_null() {
                // SAFETY: the pointer came from `Box::into_raw` in this module and was just
                // cleared, so this is the only owner and it is not used again.
                drop(unsafe { Box::from_raw(boxed) });
            }
        }
        _ => {}
    }
    // SAFETY: forwarding unhandled messages with their original handles and parameters to the
    // default window procedure is valid for our window.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn apply_dwm_style(hwnd: HWND) {
    let dark: i32 = 1;
    let caption = BG;
    let text = TEXT_PRIMARY;
    let border = CARD_BORDER;
    let corners = DWMWCP_ROUND;
    // SAFETY: every attribute pointer refers to a local value of the documented 4-byte size and
    // is valid for the duration of the call. Unsupported attributes on older Windows fail
    // harmlessly and are ignored.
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

/// Opens the settings window and runs its message loop until the window is closed.
pub fn show_settings_window() -> Result<(), String> {
    // SAFETY: this only opts this process into per-monitor DPI awareness. If the process
    // (for example the viewer) already set it, the call fails harmlessly.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let (enabled, init_error) = match crate::autostart::status() {
        Ok(status) => (status.active(), None),
        Err(error) => (false, Some(format!("Could not read the setting: {error}"))),
    };
    // SAFETY: a null module name asks for this executable's module handle, which needs no
    // cleanup.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|error| format!("could not get the program module: {error}"))?;
    let instance = HINSTANCE(module.0);
    let class = wide(WINDOW_CLASS);
    let title = wide(WINDOW_TITLE);
    let class_ptr = PCWSTR(class.as_ptr());
    // SAFETY: the standard arrow cursor and application icon are shared system resources.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    // SAFETY: the standard application icon is a shared system resource.
    let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
    let class_info = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: WNDCLASS_STYLES(CS_HREDRAW.0 | CS_VREDRAW.0),
        lpfnWndProc: Some(settings_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: cursor,
        // The window paints its whole client area itself (WM_ERASEBKGND returns 1).
        hbrBackground: HBRUSH::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: class_ptr,
        hIconSm: icon,
    };
    // A second settings window finds the class already registered; that is fine.
    // SAFETY: `class_info` is fully initialized and its string pointers live through the call.
    let _ = unsafe { RegisterClassExW(&class_info) };

    // SAFETY: GetDpiForSystem only reads a system metric; 0 falls back to 96 DPI.
    let dpi = match unsafe { GetDpiForSystem() } {
        0 => 96,
        value => value,
    };
    let layout = Layout { dpi };
    let style = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0);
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
    // SAFETY: both calls only read system metric values.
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
    .map_err(|error| format!("could not open the settings window: {error}"))?;
    apply_dwm_style(hwnd);

    let state = Box::into_raw(Box::new(SettingsState {
        enabled,
        signin_args: crate::autostart::signin_args(),
        focus: FocusTarget::Toggle,
        hot: None,
        pressed: None,
        focused: true,
        error: init_error,
        dpi,
    }));
    // SAFETY: `hwnd` is our settings window; the box pointer stays owned by the window and is
    // reclaimed in WM_NCDESTROY.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize) };
    // SAFETY: `hwnd` is our live top-level window.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    // SAFETY: `hwnd` is our live top-level window.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    // SAFETY: `hwnd` is our live window in this thread; keyboard input goes to the window
    // procedure, which handles Tab, Space/Enter and Esc itself.
    let _ = unsafe { SetFocus(Some(hwnd)) };

    let mut message = MSG::default();
    // SAFETY: `message` is a valid MSG buffer; the loop ends when GetMessageW returns 0 on
    // WM_QUIT or -1 on error.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        // SAFETY: translating and dispatching the retrieved message to the owning window is
        // the standard message loop.
        let _ = unsafe { TranslateMessage(&message) };
        // SAFETY: same as above; the message target is our own window.
        unsafe { DispatchMessageW(&message) };
    }
    Ok(())
}

/// Opens the settings window in the background so the viewer keeps running.
pub fn open_settings_window_in_background() {
    std::thread::spawn(|| {
        if let Err(error) = show_settings_window() {
            log::warn!("could not open the settings window: {error}");
        }
    });
}
