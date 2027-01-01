//! Windows clipboard access for remote-desktop clipboard sync.
//!
//! Implements [`crate::clipboard_sync::ClipboardIo`] with the Win32 clipboard API. The code
//! mirrors the proven desk-mode clipboard reader/writer in `desk_win` and uses the lane limit
//! [`crate::clipboard_sync::MAX_CLIPBOARD_LEN`].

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
                let mut len = 0usize;
                // SAFETY: the clipboard text is NUL-terminated inside a block of `capacity`
                // UTF-16 units; the walk stops at the terminator or the block end. The
                // MAX_CLIPBOARD_LEN cap keeps a huge clipboard from being scanned at all.
                let cap_units = capacity.min(MAX_CLIPBOARD_LEN + 1);
                while len < cap_units && *ptr.add(len) != 0 {
                    len += 1;
                }
                // SAFETY: the first `len` UTF-16 units are initialized while the block is locked.
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                let _ = GlobalUnlock(global);
                // The slice ends at the first NUL, so the text cannot contain one. Over-long
                // text (including one cut by the scan cap) is treated as unsendable.
                if len > MAX_CLIPBOARD_LEN || text.is_empty() || text.len() > MAX_CLIPBOARD_LEN {
                    ClipboardRead::NoText
                } else {
                    ClipboardRead::Text(text)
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
