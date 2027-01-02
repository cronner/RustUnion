//! Windows clipboard access for remote-desktop clipboard sync.
//!
//! Implements [`crate::clipboard_sync::ClipboardIo`] with the Win32 clipboard API. Viewer,
//! desk mode and the app window all use this one reader/writer, capped at
//! [`crate::clipboard_sync::MAX_CLIPBOARD_LEN`] UTF-16 units and UTF-8 bytes, and it frees
//! the memory block when writing fails.

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use crate::clipboard_sync::{ClipboardIo, ClipboardRead, MAX_CLIPBOARD_LEN};

/// The real Windows clipboard of this PC.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClipboard;

impl ClipboardIo for SystemClipboard {
    fn sequence(&self) -> u32 {
        // SAFETY: `GetClipboardSequenceNumber` has no preconditions and cannot fail.
        unsafe { GetClipboardSequenceNumber() }
    }

    fn read(&self) -> ClipboardRead {
        // SAFETY: the clipboard is opened and closed in this function; the returned handle is
        // owned by the clipboard and is only read while it is locked.
        unsafe {
            if OpenClipboard(None).is_err() {
                return ClipboardRead::Busy;
            }
            let result = (|| {
                let format = CF_UNICODETEXT.0 as u32;
                if IsClipboardFormatAvailable(format).is_err() {
                    return ClipboardRead::NoText;
                }
                let Ok(handle) = GetClipboardData(format) else {
                    return ClipboardRead::NoText;
                };
                let global = HGLOBAL(handle.0);
                let ptr = GlobalLock(global) as *const u16;
                if ptr.is_null() {
                    return ClipboardRead::NoText;
                }
                let capacity = (GlobalSize(global) / size_of::<u16>()).max(1);
                // The MAX_CLIPBOARD_LEN cap keeps a huge clipboard from being scanned or
                // converted at all: only the first MAX_CLIPBOARD_LEN + 1 units are inspected.
                let cap_units = capacity.min(MAX_CLIPBOARD_LEN + 1);
                // SAFETY: the block holds `capacity` UTF-16 units and is locked until after the
                // helper reads the at most `cap_units` units in this slice.
                let units = std::slice::from_raw_parts(ptr, cap_units);
                let text = clipboard_text(units);
                let _ = GlobalUnlock(global);
                match text {
                    Some(text) => ClipboardRead::Text(text),
                    None => ClipboardRead::NoText,
                }
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn write(&self, text: &str) -> bool {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = units.len() * size_of::<u16>();
        for attempt in 0..3 {
            // SAFETY: the clipboard is opened and closed in this function; the global memory
            // block is allocated, filled while locked, and handed to the clipboard on success
            // (or freed on failure before the clipboard is closed).
            let written = unsafe {
                if OpenClipboard(None).is_err() {
                    false
                } else {
                    let done = (|| {
                        let _ = EmptyClipboard();
                        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
                            return false;
                        };
                        let ptr = GlobalLock(memory) as *mut u16;
                        if ptr.is_null() {
                            let _ = GlobalFree(Some(memory));
                            return false;
                        }
                        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
                        let _ = GlobalUnlock(memory);
                        let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)))
                            .is_ok();
                        if !ok {
                            let _ = GlobalFree(Some(memory));
                        }
                        ok
                    })();
                    let _ = CloseClipboard();
                    done
                }
            };
            if written {
                return true;
            }
            if attempt < 2 {
                thread::sleep(Duration::from_millis(15));
            }
        }
        false
    }
}

/// Converts clipboard UTF-16 units (at most `MAX_CLIPBOARD_LEN + 1` of them) to text. Stops at
/// the first NUL; `None` for empty text, over-long text or text over the UTF-8 byte limit.
fn clipboard_text(units: &[u16]) -> Option<String> {
    let len = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    if len == 0 || len > MAX_CLIPBOARD_LEN {
        return None;
    }
    let text = String::from_utf16_lossy(&units[..len]);
    if text.is_empty() || text.len() > MAX_CLIPBOARD_LEN {
        None
    } else {
        Some(text)
    }
}

/// Reads Unicode text from the Windows clipboard; `None` when it has no usable text or is busy.
pub fn read_text() -> Option<String> {
    match SystemClipboard.read() {
        ClipboardRead::Text(text) => Some(text),
        _ => None,
    }
}

/// Copies `text` to the Windows clipboard. Returns false when the clipboard stays busy.
pub fn write_text(text: &str) -> bool {
    SystemClipboard.write(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_text_stops_at_nul_and_rejects_overlong_text() {
        let units: Vec<u16> = "hej\0rest".encode_utf16().collect();
        assert_eq!(clipboard_text(&units), Some("hej".to_owned()));
        assert_eq!(clipboard_text(&[0, b'a' as u16]), None);
        assert_eq!(clipboard_text(&[]), None);
        // Exactly at the limit is accepted; one unit over is rejected without conversion.
        let max = vec![b'a' as u16; MAX_CLIPBOARD_LEN];
        assert_eq!(
            clipboard_text(&max).map(|t| t.len()),
            Some(MAX_CLIPBOARD_LEN)
        );
        let over = vec![b'a' as u16; MAX_CLIPBOARD_LEN + 1];
        assert_eq!(clipboard_text(&over), None);
        // Multi-byte UTF-8 is limited by bytes as well as UTF-16 units.
        let wide = vec!['æ' as u16; MAX_CLIPBOARD_LEN / 2 + 1];
        assert_eq!(clipboard_text(&wide), None);
        let fits = vec!['æ' as u16; MAX_CLIPBOARD_LEN / 2];
        assert_eq!(
            clipboard_text(&fits),
            Some("æ".repeat(MAX_CLIPBOARD_LEN / 2))
        );
    }
}
