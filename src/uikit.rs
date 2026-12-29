//! Shared GDI drawing helpers, palette and clipboard access for the RustUnion app window.
//!
//! Everything here works in physical pixels. [`Layout`] converts the logical 96-DPI values
//! used by the page code into physical pixels for the window's current DPI.

use std::mem::size_of;

use windows::Win32::Foundation::{COLORREF, HANDLE, HGLOBAL, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DT_NOPREFIX,
    DT_WORDBREAK, DeleteObject, DrawTextW, Ellipse, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION,
    FillRect, GetStockObject, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ, LineTo, MoveToEx,
    NULL_BRUSH, PS_NULL, PS_SOLID, Polygon, RoundRect, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::core::PCWSTR;

/// Converts an `0xRRGGBB` value to a GDI `COLORREF`.
pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}

// Palette. The dark base, card tone and amber accent match the viewer window.
pub const BG: COLORREF = rgb(20, 28, 38);
pub const SIDEBAR_BG: COLORREF = rgb(15, 22, 32);
pub const SIDEBAR_HOVER: COLORREF = rgb(23, 33, 49);
pub const SIDEBAR_ACTIVE: COLORREF = rgb(30, 41, 59);
pub const SEPARATOR: COLORREF = rgb(30, 41, 59);
pub const CARD_BG: COLORREF = rgb(26, 37, 52);
pub const CARD_BG_HOVER: COLORREF = rgb(31, 45, 63);
pub const CARD_BORDER: COLORREF = rgb(41, 56, 74);
pub const CARD_BORDER_HOVER: COLORREF = rgb(59, 80, 106);
pub const ROW_HOVER: COLORREF = rgb(33, 48, 67);
pub const ROW_SELECTED: COLORREF = rgb(36, 52, 74);
pub const TEXT_PRIMARY: COLORREF = rgb(248, 250, 252);
pub const TEXT_SECONDARY: COLORREF = rgb(148, 163, 184);
pub const TEXT_MUTED: COLORREF = rgb(125, 143, 168);
pub const ACCENT: COLORREF = rgb(245, 158, 11);
pub const ACCENT_HOVER: COLORREF = rgb(251, 191, 36);
pub const ACCENT_PRESSED: COLORREF = rgb(217, 139, 9);
pub const ON_ACCENT: COLORREF = rgb(20, 28, 38);
pub const SUCCESS: COLORREF = rgb(52, 211, 153);
pub const ERROR: COLORREF = rgb(252, 165, 165);
pub const SWITCH_OFF: COLORREF = rgb(51, 65, 85);
pub const KNOB_OFF: COLORREF = rgb(203, 213, 225);
pub const KNOB_ON: COLORREF = rgb(255, 255, 255);
pub const INPUT_BG: COLORREF = rgb(14, 22, 33);
pub const INPUT_BORDER: COLORREF = rgb(51, 65, 85);
pub const SEGMENT_BG: COLORREF = rgb(17, 26, 38);
pub const SEGMENT_HOVER: COLORREF = rgb(28, 42, 60);
pub const SEGMENT_TEXT: COLORREF = rgb(180, 194, 212);
pub const SELECTION_BG: COLORREF = rgb(38, 74, 122);
pub const BUTTON_BG: COLORREF = rgb(30, 41, 59);
pub const BUTTON_BG_HOVER: COLORREF = rgb(38, 54, 76);
pub const BUTTON_BG_PRESSED: COLORREF = rgb(22, 32, 47);
pub const BUTTON_BORDER: COLORREF = rgb(51, 65, 85);
pub const BUTTON_BORDER_HOVER: COLORREF = rgb(82, 105, 136);
pub const DANGER_BG: COLORREF = rgb(69, 36, 41);
pub const DANGER_BG_HOVER: COLORREF = rgb(88, 45, 51);
pub const DANGER_BORDER: COLORREF = rgb(127, 63, 70);

/// GDI text flags used for single-line text with ellipsis.
pub const DT_SINGLE: u32 = windows::Win32::Graphics::Gdi::DT_LEFT.0
    | windows::Win32::Graphics::Gdi::DT_SINGLELINE.0
    | windows::Win32::Graphics::Gdi::DT_VCENTER.0
    | DT_NOPREFIX.0
    | windows::Win32::Graphics::Gdi::DT_END_ELLIPSIS.0;

/// GDI text flags used for centered single-line text.
pub const DT_CENTERED: u32 = windows::Win32::Graphics::Gdi::DT_CENTER.0
    | windows::Win32::Graphics::Gdi::DT_SINGLELINE.0
    | windows::Win32::Graphics::Gdi::DT_VCENTER.0
    | DT_NOPREFIX.0;

/// GDI text flags used for wrapped text without a trailing ellipsis.
pub const DT_WRAP: u32 = windows::Win32::Graphics::Gdi::DT_LEFT.0 | DT_NOPREFIX.0 | DT_WORDBREAK.0;

/// DPI scaler for the logical 96-DPI layout values used across the UI code.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// Window DPI (96 = 100 %).
    pub dpi: u32,
}

impl Layout {
    /// Creates a layout for `dpi` (values below 96 are treated as 96).
    pub fn new(dpi: u32) -> Self {
        Layout { dpi: dpi.max(96) }
    }

    /// Scales a logical pixel value to physical pixels.
    pub fn px(&self, value: i32) -> i32 {
        ((value as f64) * (self.dpi as f64) / 96.0).round() as i32
    }

    /// Scales a logical `(x, y, width, height)` rectangle to physical pixels.
    pub fn rect(&self, bounds: (i32, i32, i32, i32)) -> RECT {
        let (x, y, width, height) = bounds;
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + width),
            bottom: self.px(y + height),
        }
    }
}

/// True when the physical point `(x, y)` is inside `rect`.
pub fn contains(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// Converts a string to a NUL-terminated UTF-16 buffer.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converts GDI text flags into the `DRAW_TEXT_FORMAT` wrapper.
pub fn draw_format(flags: u32) -> windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT {
    windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags)
}

/// Fills a rectangle with a solid color.
pub fn fill_rect(hdc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: `hdc` is a live device context and `rect` is a plain stack value. The brush is
    // deselected and deleted before returning.
    unsafe {
        let brush = CreateSolidBrush(color);
        let old = SelectObject(hdc, HGDIOBJ(brush.0));
        let _ = FillRect(hdc, &rect, brush);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// Fills a rounded rectangle.
pub fn fill_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF) {
    // SAFETY: `hdc` is a live device context; the brush and pen are created here, selected out
    // again and deleted.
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
            radius.max(0) * 2,
            radius.max(0) * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// Fills a rounded rectangle with a border of `border_width` physical pixels.
pub fn fill_round_border(
    hdc: HDC,
    rect: RECT,
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
    border_width: i32,
) {
    // SAFETY: `hdc` is a live device context; both GDI objects are created here, deselected and
    // deleted before returning.
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, border_width.max(1), border);
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius.max(0) * 2,
            radius.max(0) * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// Draws a rounded outline with a transparent inside.
pub fn stroke_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF, width: i32) {
    // SAFETY: `hdc` is a live device context; the stock hollow brush needs no cleanup and the
    // pen is deselected and deleted.
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(
            hdc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius.max(0) * 2,
            radius.max(0) * 2,
        );
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

/// Fills an ellipse inside `rect`.
pub fn fill_ellipse(hdc: HDC, rect: RECT, color: COLORREF) {
    // SAFETY: `hdc` is a live device context; the brush and pen are created here, deselected and
    // deleted.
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

/// Draws a line with the given width.
pub fn draw_line(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, color: COLORREF, width: i32) {
    // SAFETY: `hdc` is a live device context; the pen is created here, deselected and deleted.
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = MoveToEx(hdc, x0, y0, None);
        let _ = LineTo(hdc, x1, y1);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

/// Fills a polygon with a solid color.
pub fn fill_polygon(hdc: HDC, points: &[POINT], color: COLORREF) {
    // SAFETY: `hdc` is a live device context; the brush and pen are created here, deselected and
    // deleted. `points` is a valid slice for the duration of the call.
    unsafe {
        let brush = CreateSolidBrush(color);
        let pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = Polygon(hdc, points);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

/// Creates a GDI font scaled to the window DPI.
pub fn create_font(layout: Layout, size: i32, weight: i32, face: PCWSTR) -> HFONT {
    // SAFETY: `face` is a static wide string and CreateFontW copies its contents into an
    // independently owned font handle.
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

/// Draws text into a physical-pixel rectangle with a font scaled to `layout`.
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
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
    let font = create_font(layout, size, weight, face);
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut rc = rect;
    // SAFETY: `hdc` is a live device context, the font is deselected and deleted after use, and
    // the text buffer and rectangle stay valid for the call.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color);
        DrawTextW(hdc, &mut units, &mut rc, draw_format(flags));
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

/// Measures the advance width of `text` in physical pixels.
pub fn text_width(
    hdc: HDC,
    layout: Layout,
    text: &str,
    size: i32,
    weight: i32,
    face: PCWSTR,
) -> i32 {
    let font = create_font(layout, size, weight, face);
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut extent = windows::Win32::Foundation::SIZE::default();
    // SAFETY: `hdc` is a live device context, the font is deselected and deleted after the
    // measurement, and the text slice and SIZE output are valid stack values.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(hdc, &units, &mut extent);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
    extent.cx
}

/// Draws a toggle switch inside `rect`. The track fills `rect`; the knob is a circle.
pub fn draw_switch(hdc: HDC, rect: RECT, on: bool, hover: bool, radius: i32) {
    let track = if on {
        if hover { ACCENT_HOVER } else { ACCENT }
    } else if hover {
        rgb(63, 80, 104)
    } else {
        SWITCH_OFF
    };
    fill_round(hdc, rect, radius, track);
    let height = rect.bottom - rect.top;
    let knob = height - 6;
    let left = if on {
        rect.right - 3 - knob
    } else {
        rect.left + 3
    };
    let top = rect.top + 3;
    fill_ellipse(
        hdc,
        RECT {
            left,
            top,
            right: left + knob,
            bottom: top + knob,
        },
        if on { KNOB_ON } else { KNOB_OFF },
    );
}

/// Reads Unicode text from the Windows clipboard. Returns `None` when the clipboard has no text
/// or is busy.
pub fn clipboard_get_text() -> Option<String> {
    // SAFETY: the clipboard is opened and closed in this function; the returned handle is owned
    // by the clipboard and is only read while it is locked.
    unsafe {
        OpenClipboard(None).ok()?;
        let result = (|| {
            let format = CF_UNICODETEXT.0 as u32;
            IsClipboardFormatAvailable(format).ok()?;
            let handle = GetClipboardData(format).ok()?;
            let global = HGLOBAL(handle.0);
            let ptr = GlobalLock(global) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            // SAFETY: the clipboard text is NUL-terminated; this walks it while the memory is
            // locked. A hard cap keeps a malformed clipboard from running away.
            while len < 16_384 && *ptr.add(len) != 0 {
                len += 1;
            }
            // SAFETY: `ptr` points to at least `len` initialized UTF-16 units in the locked
            // global memory block.
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(global);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Copies `text` to the Windows clipboard. Returns false when the clipboard is busy.
pub fn clipboard_set_text(hwnd: HWND, text: &str) -> bool {
    // SAFETY: the clipboard is opened for `hwnd` and closed again; the global memory block is
    // allocated, filled while locked, and handed to the clipboard on success.
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * size_of::<u16>();
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(memory) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        let _ = GlobalUnlock(memory);
        let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_scales_logical_rectangles() {
        let layout = Layout::new(144);
        assert_eq!(layout.px(100), 150);
        assert_eq!(layout.px(10), 15);
        let rect = layout.rect((10, 20, 100, 40));
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (15, 30, 165, 90)
        );
        assert_eq!(Layout::new(0).dpi, 96);
    }

    #[test]
    fn contains_checks_half_open_bounds() {
        let rect = RECT {
            left: 10,
            top: 10,
            right: 20,
            bottom: 20,
        };
        assert!(contains(&rect, 10, 10));
        assert!(contains(&rect, 19, 19));
        assert!(!contains(&rect, 20, 19));
        assert!(!contains(&rect, 9, 10));
    }
}
