//! Clipboard text sync for the remote desktop stream.
//!
//! The state machine is platform independent: it reads a sequence number and text through
//! [`ClipboardIo`] so tests can use a simulated clipboard. The Windows implementation lives in
//! `clipboard_win`. The echo-suppression rules match the desk-mode clipboard tracker in
//! [`crate::desk`]: text written locally from the other PC is never sent back, and text that was
//! already on the clipboard when the session started is not sent.

use std::time::{Duration, Instant};

use crate::desk::ClipboardTracker;

/// Maximum clipboard text size in UTF-8 bytes; larger text stays on the PC where it was copied.
pub const MAX_CLIPBOARD_LEN: usize = 65_000;

/// How often local clipboard changes are checked.
pub const CLIPBOARD_POLL: Duration = Duration::from_millis(200);

/// What a local clipboard read found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardRead {
    /// Plain text that fits the link.
    Text(String),
    /// The clipboard changed but holds no usable plain text (or text that is too long).
    NoText,
    /// Another app holds the clipboard open; try again at the next poll.
    Busy,
}

/// Local clipboard access. Implemented by the Windows clipboard in `clipboard_win` and by fake
/// clipboards in tests.
pub trait ClipboardIo {
    /// Current clipboard sequence number; it changes with every clipboard update.
    fn sequence(&self) -> u32;
    /// Read local clipboard text.
    fn read(&self) -> ClipboardRead;
    /// Put plain text on the local clipboard; false when the clipboard is busy.
    fn write(&self, text: &str) -> bool;
}

/// Keeps the local clipboard and the other PC's clipboard in step during a stream session.
pub struct ClipboardSync {
    tracker: ClipboardTracker,
    last_poll: Option<Instant>,
}

impl ClipboardSync {
    /// Starts watching from the current clipboard state. Existing clipboard content is not sent.
    pub fn start(io: &dyn ClipboardIo) -> Self {
        Self {
            tracker: ClipboardTracker::new(io.sequence()),
            last_poll: None,
        }
    }

    /// User-readable rules for text that may cross the link.
    pub fn valid_text(text: &str) -> bool {
        !text.is_empty() && text.len() <= MAX_CLIPBOARD_LEN && !text.contains('\0')
    }

    /// Checks the local clipboard (at most every [`CLIPBOARD_POLL`]). Returns `Some(text)` when
    /// the user copied something new that should be sent to the other PC.
    pub fn poll(&mut self, io: &dyn ClipboardIo, now: Instant) -> Option<String> {
        if let Some(last) = self.last_poll
            && now.duration_since(last) < CLIPBOARD_POLL
        {
            return None;
        }
        self.last_poll = Some(now);
        let seq = io.sequence();
        if !self.tracker.seq_changed(seq) {
            return None;
        }
        match io.read() {
            ClipboardRead::Busy => None,
            ClipboardRead::NoText => {
                let _ = self.tracker.local_change(seq, None);
                None
            }
            ClipboardRead::Text(text) => {
                if Self::valid_text(&text) {
                    self.tracker.local_change(seq, Some(&text))
                } else {
                    let _ = self.tracker.local_change(seq, None);
                    None
                }
            }
        }
    }

    /// Text from the other PC arrived. Writes it to the local clipboard unless it is empty, too
    /// long or contains NUL. Returns false when the clipboard could not be written (busy).
    pub fn receive(&mut self, io: &dyn ClipboardIo, text: &str) -> bool {
        if !Self::valid_text(text) {
            return false;
        }
        if io.write(text) {
            self.tracker.applied_remote(io.sequence(), text);
            true
        } else {
            false
        }
    }

    /// Remembers the local clipboard's current content as already handled, so the next poll
    /// does not send it. Use it after this app itself puts text on the clipboard.
    pub fn note_local_write(&mut self, io: &dyn ClipboardIo) {
        let seq = io.sequence();
        match io.read() {
            ClipboardRead::Text(text) if Self::valid_text(&text) => {
                let _ = self.tracker.local_change(seq, Some(&text));
            }
            _ => {
                let _ = self.tracker.local_change(seq, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeState {
        seq: u32,
        text: Option<String>,
        busy: bool,
    }

    #[derive(Default)]
    struct FakeClipboard {
        state: Mutex<FakeState>,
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
                Some(text) if ClipboardSync::valid_text(text) => ClipboardRead::Text(text.clone()),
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
    fn sync_moves_text_both_ways_without_echo() {
        let a_clip = FakeClipboard::default();
        let b_clip = FakeClipboard::default();
        // Old clipboard content at connect time is not sent.
        a_clip.copy_text("gammelt");
        b_clip.copy_text("old");
        let mut a = ClipboardSync::start(&a_clip);
        let mut b = ClipboardSync::start(&b_clip);
        let t0 = Instant::now();
        let tick = |n: u32| t0 + Duration::from_millis(u64::from(n) * 250);
        assert_eq!(a.poll(&a_clip, tick(0)), None);
        assert_eq!(b.poll(&b_clip, tick(0)), None);

        // A copies: A sends once, B writes it, neither side echoes it back.
        a_clip.copy_text("Hej fra A\nlinje 2 🎉");
        let sent = a.poll(&a_clip, tick(1)).expect("A sends its copy");
        assert!(b.receive(&b_clip, &sent));
        assert_eq!(b_clip.text().as_deref(), Some("Hej fra A\nlinje 2 🎉"));
        assert_eq!(b.poll(&b_clip, tick(2)), None);
        assert_eq!(a.poll(&a_clip, tick(2)), None);
        assert_eq!(b.poll(&b_clip, tick(4)), None);
        assert_eq!(a.poll(&a_clip, tick(4)), None);

        // B copies: B sends once, A writes it, no echo.
        b_clip.copy_text("Svar fra B");
        let sent = b.poll(&b_clip, tick(5)).expect("B sends its copy");
        assert!(a.receive(&a_clip, &sent));
        assert_eq!(a_clip.text().as_deref(), Some("Svar fra B"));
        assert_eq!(a.poll(&a_clip, tick(6)), None);
        assert_eq!(b.poll(&b_clip, tick(6)), None);

        // Copying an image (no text) is ignored, and the same text copied again is sent again.
        b_clip.copy_non_text();
        assert_eq!(b.poll(&b_clip, tick(8)), None);
        b_clip.copy_text("Svar fra B");
        assert_eq!(b.poll(&b_clip, tick(9)).as_deref(), Some("Svar fra B"));

        // Polling respects the interval: an immediate second poll does not send.
        b_clip.copy_text("ny");
        assert_eq!(b.poll(&b_clip, tick(9) + Duration::from_millis(50)), None);
        assert_eq!(b.poll(&b_clip, tick(10)).as_deref(), Some("ny"));

        // A busy clipboard is retried at the next poll and sends the copy then.
        b_clip.set_busy(true);
        b_clip.copy_text("igen");
        assert_eq!(b.poll(&b_clip, tick(11)), None);
        b_clip.set_busy(false);
        assert_eq!(b.poll(&b_clip, tick(12)).as_deref(), Some("igen"));

        // A failed remote write reports false and leaves no phantom local copy to send.
        a_clip.set_busy(true);
        assert!(!a.receive(&a_clip, "tabt"));
        a_clip.set_busy(false);
        assert_eq!(a.poll(&a_clip, tick(13)), None);
    }

    #[test]
    fn invalid_remote_text_is_not_written() {
        let clip = FakeClipboard::default();
        clip.copy_text("start");
        let mut sync = ClipboardSync::start(&clip);
        assert!(!sync.receive(&clip, ""));
        assert!(!sync.receive(&clip, "a\0b"));
        let too_long = "x".repeat(MAX_CLIPBOARD_LEN + 1);
        assert!(!sync.receive(&clip, &too_long));
        assert_eq!(clip.text().as_deref(), Some("start"));
        let longest = "y".repeat(MAX_CLIPBOARD_LEN);
        assert!(sync.receive(&clip, &longest));
        assert_eq!(clip.text().as_deref(), Some(longest.as_str()));
    }

    #[test]
    fn note_local_write_marks_current_text_as_handled() {
        let clip = FakeClipboard::default();
        let mut sync = ClipboardSync::start(&clip);
        // Simulate the app writing its own text and marking it as handled without sending it.
        let t0 = Instant::now();
        clip.copy_text("own copy");
        sync.note_local_write(&clip);
        assert_eq!(sync.poll(&clip, t0 + Duration::from_secs(1)), None);
        // A user copy afterwards is still sent.
        clip.copy_text("new copy");
        assert_eq!(
            sync.poll(&clip, t0 + Duration::from_secs(2)).as_deref(),
            Some("new copy")
        );
    }

    #[test]
    fn overlong_local_text_is_ignored_and_cleared() {
        let clip = FakeClipboard::default();
        let mut sync = ClipboardSync::start(&clip);
        let huge = "z".repeat(MAX_CLIPBOARD_LEN + 10);
        clip.copy_text(&huge);
        let t0 = Instant::now();
        assert_eq!(sync.poll(&clip, t0), None);
        // Later old content is not sent as a stale change.
        assert_eq!(sync.poll(&clip, t0 + Duration::from_secs(1)), None);
    }
}
