//! Displays on this PC and the screen layout shown on the Displays page.
//!
//! Enumeration uses the same order as `kessel-video` (Windows `EnumDisplayMonitors`), so the
//! index of a row here is the `monitor:<n>` id the host uses for capture and input.

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::core::BOOL;

/// Flag in `MONITORINFO::dwFlags` for the main display.
const MONITORINFOF_PRIMARY: u32 = 1;

/// One display attached to this PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    /// Host source id (`monitor:<n>`).
    pub id: String,
    /// One-based number shown to the user.
    pub number: usize,
    /// Title for lists (`Display 1`, `Display 1 (main)`).
    pub title: String,
    /// Left edge in virtual-desktop coordinates (can be negative).
    pub x: i32,
    /// Top edge in virtual-desktop coordinates (can be negative).
    pub y: i32,
    /// Width in physical pixels.
    pub width: i32,
    /// Height in physical pixels.
    pub height: i32,
    /// True for the main display.
    pub primary: bool,
}

/// Lists the displays in the order Windows enumerates them.
pub fn list_displays() -> Vec<DisplayInfo> {
    unsafe extern "system" fn each(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<DisplayInfo>` passed below; it lives for the whole
        // EnumDisplayMonitors call.
        let out = unsafe { &mut *(data.0 as *mut Vec<DisplayInfo>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `monitor` comes from the enumeration and `info` is a sized MONITORINFO.
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let index = out.len();
            let primary = info.dwFlags & MONITORINFOF_PRIMARY != 0;
            let title = if primary {
                format!("Display {} (main)", index + 1)
            } else {
                format!("Display {}", index + 1)
            };
            out.push(DisplayInfo {
                id: format!("monitor:{index}"),
                number: index + 1,
                title,
                x: info.rcMonitor.left,
                y: info.rcMonitor.top,
                width: (info.rcMonitor.right - info.rcMonitor.left).max(0),
                height: (info.rcMonitor.bottom - info.rcMonitor.top).max(0),
                primary,
            });
        }
        BOOL(1)
    }

    let mut out: Vec<DisplayInfo> = Vec::new();
    // SAFETY: the callback only writes to `out`, which lives until the call returns.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(each),
            LPARAM(&mut out as *mut Vec<DisplayInfo> as isize),
        )
    };
    out
}

/// Maps displays from virtual-desktop coordinates into `area` as `(left, top, width, height)`
/// rectangles, keeping their real relative positions and adding a margin of `pad` pixels.
/// The result is centered inside the area.
pub fn fit_layout(
    area: (i32, i32, i32, i32),
    displays: &[(i32, i32, i32, i32)],
    pad: i32,
) -> Vec<(i32, i32, i32, i32)> {
    crate::desk::fit_boxes(area, displays, pad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_display_is_centered_and_keeps_aspect() {
        let tiles = fit_layout((0, 0, 704, 336), &[(0, 0, 1920, 1080)], 28);
        assert_eq!(tiles.len(), 1);
        let (x, y, w, h) = tiles[0];
        // Inner box is 648x280; a 16:9 display fits by height: 498x280.
        assert!((w - 498).abs() <= 1 && (h - 280).abs() <= 1, "{w}x{h}");
        assert!((x - (704 - w) / 2).abs() <= 1);
        assert!((y - (336 - h) / 2).abs() <= 1);
    }

    #[test]
    fn side_by_side_displays_keep_order_gaps_and_negative_coordinates() {
        let displays = [(-1920, 0, 1920, 1080), (0, 0, 1920, 1080)];
        let tiles = fit_layout((100, 50, 1000, 400), &displays, 50);
        assert_eq!(tiles.len(), 2);
        let (lx, ly, lw, lh) = tiles[0];
        let (rx, ry, rw, rh) = tiles[1];
        // Inner box is 900x300; the 3840x1080 desktop scales to 900x253.
        assert!((lw - 450).abs() <= 1 && (lh - 253).abs() <= 1, "{lw}x{lh}");
        assert_eq!(lw, rw);
        assert_eq!(lh, rh);
        assert_eq!(lx, 150);
        assert_eq!(rx, 600);
        assert_eq!(ly, ry);
        // Centered vertically inside the inner box (50 + (300 - 253) / 2 = 73).
        assert_eq!(ly, 50 + 50 + (300 - lh) / 2);
    }

    #[test]
    fn second_display_above_keeps_vertical_relation() {
        let displays = [(0, 0, 1920, 1080), (0, -1080, 1920, 1080)];
        let tiles = fit_layout((0, 0, 600, 600), &displays, 20);
        let (bx, by, bw, bh) = tiles[0];
        let (tx, ty, tw, th) = tiles[1];
        assert_eq!(bw, tw);
        assert_eq!(bh, th);
        assert_eq!(bx, tx);
        assert!(ty + th <= by + 1);
        assert!(by - (ty + th) <= 1);
    }

    #[test]
    fn empty_and_tiny_areas_do_not_panic() {
        assert!(fit_layout((0, 0, 100, 100), &[], 10).is_empty());
        let tiles = fit_layout((0, 0, 4, 4), &[(0, 0, 1920, 1080)], 10);
        assert_eq!(tiles.len(), 1);
        assert!(tiles[0].2 >= 1 && tiles[0].3 >= 1);
    }
}
