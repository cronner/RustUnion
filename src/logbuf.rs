//! In-memory log ring buffer for the in-app log view.
//!
//! [`install`] replaces the process logger with one that keeps the most recent log lines in
//! memory (for the diagnostics/log view in the app window) and forwards every record to
//! `env_logger`, so console and `RUST_LOG` behaviour stays the same.

use std::collections::VecDeque;
use std::fmt::Write as _;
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

    fn range(&self, start: usize, end: usize) -> Vec<String> {
        let end = end.min(self.lines.len());
        let start = start.min(end);
        self.lines
            .iter()
            .skip(start)
            .take(end - start)
            .cloned()
            .collect()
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

/// Number of buffered log lines, without copying them.
pub fn len() -> usize {
    let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    guard.lines.len()
}

/// Copies only the buffered log lines in `start..end`, oldest first. Out-of-range bounds are
/// clamped to the available lines.
pub fn lines_range(start: usize, end: usize) -> Vec<String> {
    let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    guard.range(start, end)
}

/// Returns `(buffered lines, warnings and errors)` without copying the lines.
pub fn summary() -> (usize, usize) {
    let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    let issues = guard
        .lines
        .iter()
        .filter(|line| line.contains(" WARN ") || line.contains(" ERROR "))
        .count();
    (guard.lines.len(), issues)
}

/// Removes all buffered log lines.
pub fn clear() {
    let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
}

#[cfg(test)]
fn hms_from_secs(secs: u64) -> String {
    let day = secs % 86_400;
    format!("{:02}:{:02}:{:02}", day / 3600, (day / 60) % 60, day % 60)
}

fn write_utc_hms(out: &mut String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let day = secs % 86_400;
    let _ = write!(
        out,
        "{:02}:{:02}:{:02}",
        day / 3600,
        (day / 60) % 60,
        day % 60
    );
}

fn truncate_line(line: String, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line;
    }
    let mut cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
fn truncate_chars(text: &str, max_chars: usize) -> String {
    truncate_line(text.to_owned(), max_chars)
}

fn format_record(level: log::Level, target: &str, message: &std::fmt::Arguments<'_>) -> String {
    let mut line = String::with_capacity(64 + target.len());
    write_utc_hms(&mut line);
    let _ = write!(line, " {level:<5} {target}: {message}");
    truncate_line(line, MAX_LINE_CHARS)
}

#[cfg(test)]
fn format_line(level: log::Level, target: &str, message: &str) -> String {
    format_record(level, target, &format_args!("{message}"))
}

struct Logbuf {
    inner: env_logger::Logger,
}

impl Logbuf {
    fn record(&self, record: &log::Record<'_>) {
        let line = format_record(record.level(), record.target(), record.args());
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
        assert_eq!(ring.range(1, 3), vec!["line 4", "line 5"]);
        assert_eq!(ring.range(2, 99), vec!["line 5"]);
        assert!(ring.range(9, 10).is_empty());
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
