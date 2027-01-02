//! Shared GDI drawing helpers, palette and clipboard access for the RustUnion app window.
//!
//! Everything here works in physical pixels. [`Layout`] converts the logical 96-DPI values
//! used by the page code into physical pixels for the window's current DPI.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CreateFontW, CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DT_NOPREFIX,
    DT_WORDBREAK, DeleteObject, DrawTextW, Ellipse, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION,
    FillRect, GetStockObject, GetTextExtentPoint32W, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, LineTo,
    MoveToEx, NULL_BRUSH, NULL_PEN, PS_SOLID, Polygon, RoundRect, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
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

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct FontKey {
    dpi: u32,
    size: i32,
    weight: i32,
    face: usize,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PenKey {
    color: u32,
    width: i32,
}

/// GDI objects reused across paints. The cache is per UI thread; every handle is deselected
/// before each drawing call returns, so clearing the cache can delete the handles safely.
#[derive(Default)]
struct GdiCache {
    fonts: HashMap<FontKey, HFONT>,
    pens: HashMap<PenKey, HPEN>,
    brushes: HashMap<u32, HBRUSH>,
}

impl GdiCache {
    fn clear(&mut self) {
        // SAFETY: every handle was created by this cache and is not selected into a DC while
        // stored here. DeleteObject releases the GDI objects owned below.
        unsafe {
            for font in self.fonts.values() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            for pen in self.pens.values() {
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            for brush in self.brushes.values() {
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
        self.fonts.clear();
        self.pens.clear();
        self.brushes.clear();
    }
}

impl Drop for GdiCache {
    fn drop(&mut self) {
        self.clear();
    }
}

thread_local! {
    static CACHE: RefCell<GdiCache> = RefCell::new(GdiCache::default());
    static TEXT_UNITS: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

/// Deletes all cached GDI fonts, pens and brushes on this thread. Call it on DPI changes and
/// when the app window shuts down.
pub fn clear_gdi_caches() {
    CACHE.with(|cache| cache.borrow_mut().clear());
}

fn cached_brush(color: COLORREF) -> HBRUSH {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(brush) = cache.brushes.get(&color.0) {
            return *brush;
        }
        // SAFETY: CreateSolidBrush creates an independently owned brush from a plain color.
        let brush = unsafe { CreateSolidBrush(color) };
        cache.brushes.insert(color.0, brush);
        brush
    })
}

fn cached_pen(color: COLORREF, width: i32) -> HPEN {
    let key = PenKey {
        color: color.0,
        width: width.max(1),
    };
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(pen) = cache.pens.get(&key) {
            return *pen;
        }
        // SAFETY: CreatePen creates an independently owned pen from plain values.
        let pen = unsafe { CreatePen(PS_SOLID, key.width, color) };
        cache.pens.insert(key, pen);
        pen
    })
}

fn cached_font(layout: Layout, size: i32, weight: i32, face: PCWSTR) -> HFONT {
    let key = FontKey {
        dpi: layout.dpi,
        size,
        weight,
        face: face.0 as usize,
    };
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(font) = cache.fonts.get(&key) {
            return *font;
        }
        // SAFETY: `face` is a static wide string and CreateFontW copies its contents into an
        // independently owned font handle.
        let font = unsafe {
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
        };
        cache.fonts.insert(key, font);
        font
    })
}

fn with_text_units<R>(text: &str, f: impl FnOnce(&mut [u16]) -> R) -> R {
    TEXT_UNITS.with(|units| {
        let mut units = units.borrow_mut();
        units.clear();
        units.extend(text.encode_utf16());
        f(&mut units)
    })
}

/// Fills a rectangle with a solid color.
pub fn fill_rect(hdc: HDC, rect: RECT, color: COLORREF) {
    let brush = cached_brush(color);
    // SAFETY: `hdc` is a live device context and `rect` is a plain stack value. The cached
    // brush is selected for the call and the previous brush is restored before returning.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(brush.0));
        let _ = FillRect(hdc, &rect, brush);
        SelectObject(hdc, old);
    }
}

/// Fills a rounded rectangle.
pub fn fill_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF) {
    let brush = cached_brush(color);
    // SAFETY: `hdc` is a live device context; the cached brush and the stock null pen are
    // selected for the call and the previous objects are restored before returning.
    unsafe {
        let pen = GetStockObject(NULL_PEN);
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, pen);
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
    let brush = cached_brush(fill);
    let pen = cached_pen(border, border_width);
    // SAFETY: `hdc` is a live device context; the cached brush and pen are selected for the
    // call and the previous objects are restored before returning.
    unsafe {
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
    }
}

/// Draws a rounded outline with a transparent inside.
pub fn stroke_round(hdc: HDC, rect: RECT, radius: i32, color: COLORREF, width: i32) {
    let pen = cached_pen(color, width);
    // SAFETY: `hdc` is a live device context; the stock hollow brush and the cached pen are
    // selected for the call and the previous objects are restored before returning.
    unsafe {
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
    }
}

/// Fills an ellipse inside `rect`.
pub fn fill_ellipse(hdc: HDC, rect: RECT, color: COLORREF) {
    let brush = cached_brush(color);
    // SAFETY: `hdc` is a live device context; the cached brush and the stock null pen are
    // selected for the call and the previous objects are restored before returning.
    unsafe {
        let pen = GetStockObject(NULL_PEN);
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, pen);
        let _ = Ellipse(hdc, rect.left, rect.top, rect.right, rect.bottom);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
    }
}

/// Draws a line with the given width.
pub fn draw_line(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, color: COLORREF, width: i32) {
    let pen = cached_pen(color, width);
    // SAFETY: `hdc` is a live device context; the cached pen is selected for the call and the
    // previous pen is restored before returning.
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = MoveToEx(hdc, x0, y0, None);
        let _ = LineTo(hdc, x1, y1);
        SelectObject(hdc, old);
    }
}

/// Fills a polygon with a solid color.
pub fn fill_polygon(hdc: HDC, points: &[POINT], color: COLORREF) {
    let brush = cached_brush(color);
    // SAFETY: `hdc` is a live device context; the cached brush and the stock null pen are
    // selected for the call and the previous objects are restored. `points` is a valid slice
    // for the duration of the call.
    unsafe {
        let pen = GetStockObject(NULL_PEN);
        let old_brush = SelectObject(hdc, HGDIOBJ(brush.0));
        let old_pen = SelectObject(hdc, pen);
        let _ = Polygon(hdc, points);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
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
    let font = cached_font(layout, size, weight, face);
    with_text_units(text, |units| {
        let mut rc = rect;
        // SAFETY: `hdc` is a live device context, the cached font is selected for the call and
        // deselected before returning, and the text buffer and rectangle stay valid.
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, color);
            DrawTextW(hdc, units, &mut rc, draw_format(flags));
            SelectObject(hdc, old);
        }
    });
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
    let font = cached_font(layout, size, weight, face);
    let mut extent = windows::Win32::Foundation::SIZE::default();
    with_text_units(text, |units| {
        // SAFETY: `hdc` is a live device context, the cached font is selected for the call and
        // deselected after the measurement, and the text slice and SIZE output stay valid.
        unsafe {
            let old = SelectObject(hdc, HGDIOBJ(font.0));
            let _ = GetTextExtentPoint32W(hdc, units, &mut extent);
            SelectObject(hdc, old);
        }
    });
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
/// or is busy. Uses the same capped reader as remote-desktop and desk clipboard sync.
pub fn clipboard_get_text() -> Option<String> {
    crate::clipboard_win::read_text()
}

/// Copies `text` to the Windows clipboard. Returns false when the clipboard stays busy. Uses
/// the same leak-free writer as remote-desktop and desk clipboard sync.
pub fn clipboard_set_text(text: &str) -> bool {
    crate::clipboard_win::write_text(text)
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
    fn font_cache_reuses_handles_per_key_and_clears() {
        const SEGOE: PCWSTR = windows::core::w!("Segoe UI");
        let first = cached_font(Layout::new(96), 12, 400, SEGOE);
        let again = cached_font(Layout::new(96), 12, 400, SEGOE);
        assert_eq!(first.0, again.0);
        let larger_dpi = cached_font(Layout::new(144), 12, 400, SEGOE);
        assert_ne!(first.0, larger_dpi.0);
        let bold = cached_font(Layout::new(96), 12, 700, SEGOE);
        assert_ne!(first.0, bold.0);
        clear_gdi_caches();
        CACHE.with(|cache| {
            let cache = cache.borrow();
            assert!(cache.fonts.is_empty());
            assert!(cache.pens.is_empty());
            assert!(cache.brushes.is_empty());
        });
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
