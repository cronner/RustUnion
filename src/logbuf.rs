//! In-memory log ring buffer for the in-app log view.
//!
//! [`install`] replaces the process logger with one that keeps the most recent log lines in
//! memory (for the diagnostics/log view in the app window) and forwards every record to
//! `env_logger`, so console and `RUST_LOG` behaviour stays the same.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many recent log lines are kept for the in-app log view.
pub const RING_CAPACITY: usize = 300;
/// Longest stored line; longer log messages are cut at a character boundary.
const MAX_LINE_CHARS: usize = 2000;

static INSTALLED: AtomicBool = AtomicBool::new(false);

fn ring() -> &'static Mutex<Ring> {
    static RING: OnceLock<Mutex<Ring>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(Ring::new(RING_CAPACITY)))
}

struct Ring {
    lines: VecDeque<String>,
    capacity: usize,
}

impl Ring {
    fn new(capacity: usize) -> Self {
        Ring {
            lines: VecDeque::with_capacity(capacity.min(64)),
            capacity: capacity.max(1),
        }
    }

    fn push(&mut self, line: String) {
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    fn lines(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }

    fn clear(&mut self) {
        self.lines.clear();
    }
}

/// Recent log lines, oldest first.
pub fn recent_lines() -> Vec<String> {
    let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    guard.lines()
}

/// Removes all buffered log lines.
pub fn clear() {
    let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
}

fn hms_from_secs(secs: u64) -> String {
    let day = secs % 86_400;
    format!("{:02}:{:02}:{:02}", day / 3600, (day / 60) % 60, day % 60)
}

fn utc_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    hms_from_secs(secs)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn format_line(level: log::Level, target: &str, message: &str) -> String {
    let line = format!("{} {:<5} {target}: {message}", utc_hms(), level);
    truncate_chars(&line, MAX_LINE_CHARS)
}

struct Logbuf {
    inner: env_logger::Logger,
}

impl Logbuf {
    fn record(&self, record: &log::Record<'_>) {
        let line = format_line(record.level(), record.target(), &record.args().to_string());
        {
            let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
            guard.push(line);
        }
    }
}

impl log::Log for Logbuf {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        log::Log::enabled(&self.inner, metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        if log::Log::enabled(&self.inner, record.metadata()) {
            self.record(record);
            log::Log::log(&self.inner, record);
        }
    }

    fn flush(&self) {
        log::Log::flush(&self.inner);
    }
}

/// Installs the ring-buffer logger, keeping `env_logger` output (default level `info`,
/// configurable with `RUST_LOG`). Calling it again, or after another logger is already set, is
/// harmless and does nothing.
pub fn install() {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let inner =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    let level = inner.filter();
    if log::set_boxed_logger(Box::new(Logbuf { inner })).is_err() {
        // Another logger is already installed; leave it alone.
        INSTALLED.store(false, Ordering::Release);
        return;
    }
    log::set_max_level(level);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_newest_lines_in_order() {
        let mut ring = Ring::new(3);
        for n in 1..=5 {
            ring.push(format!("line {n}"));
        }
        assert_eq!(ring.lines(), vec!["line 3", "line 4", "line 5"]);
        ring.clear();
        assert!(ring.lines().is_empty());
    }

    #[test]
    fn format_line_has_level_target_and_message() {
        let line = format_line(log::Level::Warn, "rustunion::host", "connection lost");
        assert!(line.contains("WARN"));
        assert!(line.contains("rustunion::host"));
        assert!(line.contains("connection lost"));
    }

    #[test]
    fn truncation_stops_at_a_character_boundary() {
        let long = "æ".repeat(MAX_LINE_CHARS + 50);
        let cut = truncate_chars(&long, MAX_LINE_CHARS);
        assert_eq!(cut.chars().count(), MAX_LINE_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn time_format_wraps_at_midnight() {
        assert_eq!(hms_from_secs(0), "00:00:00");
        assert_eq!(hms_from_secs(86_400 + 3_661), "01:01:01");
    }
}
