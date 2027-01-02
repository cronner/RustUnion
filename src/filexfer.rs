//! File transfer state machine for sending a local file to the other PC.
//!
//! The sender offers a name and size, streams chunks, and finishes with `done`. The receiver
//! checks every limit before touching the file system, stores the data in a `.part` file and
//! renames it into place only when all bytes arrived. Nothing the sender provides is used as a
//! path: only a sanitized final file name inside the configured destination folder.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Largest file accepted by the receiver (8 GiB).
pub const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024 * 1024;
/// Largest payload in one chunk message.
pub const MAX_CHUNK: usize = 60_000;
/// Longest sanitized file name in characters.
const MAX_NAME_CHARS: usize = 200;
/// Extensions longer than this are cut off with the rest of an over-long name.
const MAX_EXTENSION_CHARS: usize = 24;

/// True for a Windows device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`),
/// with or without an extension and in any case.
fn is_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end();
    let upper = base.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let rest = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"));
    matches!(rest, Some(digit) if digit.len() == 1 && matches!(digit.as_bytes()[0], b'1'..=b'9'))
}

/// Sanitizes a sender-provided file name into one safe final path component.
///
/// Only the last component is kept (both `/` and `\` separate components), control and
/// Windows-invalid characters are replaced with `_`, leading and trailing spaces and dots are
/// removed, and over-long names are cut while keeping the extension. Returns `None` when the
/// result is empty, `.`, `..` or a Windows device name.
pub fn sanitize_file_name(raw: &str) -> Option<String> {
    let component = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        // A trailing separator leaves an empty final component.
        .trim_end_matches(['/', '\\']);
    if component.is_empty() {
        return None;
    }
    let cleaned: String = component
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches([' ', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let mut name = trimmed.to_owned();
    if name.chars().count() > MAX_NAME_CHARS {
        let (stem, extension) = match name.rsplit_once('.') {
            Some((stem, ext))
                if !stem.is_empty()
                    && !ext.is_empty()
                    && ext.chars().count() <= MAX_EXTENSION_CHARS =>
            {
                (stem.to_owned(), Some(ext.to_owned()))
            }
            _ => (name.clone(), None),
        };
        let suffix = extension
            .as_ref()
            .map(|ext| format!(".{ext}"))
            .unwrap_or_default();
        let budget = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
        let short_stem: String = stem.chars().take(budget).collect();
        let short_stem = short_stem.trim_end_matches([' ', '.']);
        let short_stem = if short_stem.is_empty() {
            "file"
        } else {
            short_stem
        };
        name = format!("{short_stem}{suffix}");
        if name.chars().count() > MAX_NAME_CHARS {
            name = name.chars().take(MAX_NAME_CHARS).collect();
            name = name.trim_end_matches([' ', '.']).to_owned();
        }
    }
    if name.is_empty() || name == "." || name == ".." || is_reserved_name(&name) {
        return None;
    }
    Some(name)
}

/// Splits `name` into stem and extension for the ` (n)` suffix. A leading dot does not count as
/// an extension separator.
fn split_stem_extension(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    }
}

/// Returns a destination inside `dir` that does not exist yet: `name.ext`, then
/// `name (1).ext`, `name (2).ext`, and so on. Returns an error instead of panicking when no
/// free name can be found.
pub fn unique_destination(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let (stem, extension) = split_stem_extension(name);
    let first = dir.join(name);
    if !first.exists() {
        return Ok(first);
    }
    for n in 1u32.. {
        let candidate_name = match extension {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "could not find a free name for {name} in {}",
        dir.display()
    ))
}

/// Details of an accepted incoming file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptedFile {
    /// Transfer id chosen by the sender.
    pub id: u32,
    /// Sanitized file name.
    pub name: String,
    /// Expected size in bytes.
    pub size: u64,
    /// Final path the file will have after `on_done` (a free name in the destination folder).
    pub destination: PathBuf,
}

struct ActiveFile {
    id: u32,
    name: String,
    size: u64,
    destination: PathBuf,
    part_path: PathBuf,
    file: Option<File>,
    received: u64,
}

/// Receives one file at a time into `dest_dir`.
pub struct FileReceiver {
    dest_dir: PathBuf,
    active: Option<ActiveFile>,
}

impl FileReceiver {
    /// Creates a receiver that saves files under `dest_dir`. The folder is created on demand.
    pub fn new(dest_dir: PathBuf) -> Self {
        Self {
            dest_dir,
            active: None,
        }
    }

    /// Destination folder.
    pub fn dest_dir(&self) -> &Path {
        &self.dest_dir
    }

    /// Accepts an offer for one file. Rejects an invalid name, a size above [`MAX_FILE_SIZE`],
    /// or a new offer while another transfer is active.
    pub fn on_offer(&mut self, id: u32, raw_name: &str, size: u64) -> Result<AcceptedFile, String> {
        if self.active.is_some() {
            return Err("another file transfer is still active".into());
        }
        if size > MAX_FILE_SIZE {
            return Err(format!(
                "file is too large ({size} bytes; the limit is {MAX_FILE_SIZE})"
            ));
        }
        let Some(name) = sanitize_file_name(raw_name) else {
            return Err("file name is not usable".into());
        };
        fs::create_dir_all(&self.dest_dir)
            .map_err(|e| format!("could not create {}: {e}", self.dest_dir.display()))?;
        let destination = unique_destination(&self.dest_dir, &name)?;
        let (part_path, file) = create_part_file(&self.dest_dir, &name, id)?;
        let accepted = AcceptedFile {
            id,
            name: name.clone(),
            size,
            destination: destination.clone(),
        };
        self.active = Some(ActiveFile {
            id,
            name,
            size,
            destination,
            part_path,
            file: Some(file),
            received: 0,
        });
        Ok(accepted)
    }

    /// Writes one chunk to the active transfer. Rejects a wrong id, an empty or over-long chunk,
    /// and data beyond the offered size.
    pub fn on_chunk(&mut self, id: u32, data: &[u8]) -> Result<(), String> {
        let Some(active) = self.active.as_mut() else {
            return Err("no file transfer is active".into());
        };
        if active.id != id {
            return Err(format!(
                "chunk for file id {id} does not match active transfer {}",
                active.id
            ));
        }
        if data.is_empty() {
            return Err("empty file chunk".into());
        }
        if data.len() > MAX_CHUNK {
            return Err(format!(
                "file chunk is too large ({} bytes; the limit is {MAX_CHUNK})",
                data.len()
            ));
        }
        let next = active
            .received
            .checked_add(data.len() as u64)
            .ok_or_else(|| "file size overflow".to_string())?;
        if next > active.size {
            let error = format!(
                "file data exceeds the offered size ({} bytes offered)",
                active.size
            );
            self.cancel();
            return Err(error);
        }
        let write_result = match active.file.as_mut() {
            Some(file) => file.write_all(data),
            None => Err(std::io::Error::other("file handle is closed")),
        };
        if let Err(e) = write_result {
            let error = format!("could not write file data: {e}");
            self.cancel();
            return Err(error);
        }
        active.received = next;
        Ok(())
    }

    /// Finishes the active transfer and moves the part file to its final name. Rejects a wrong
    /// id or missing bytes; an incomplete transfer is cancelled.
    pub fn on_done(&mut self, id: u32) -> Result<PathBuf, String> {
        let Some(active) = self.active.as_mut() else {
            return Err("no file transfer is active".into());
        };
        if active.id != id {
            return Err(format!(
                "done for file id {id} does not match active transfer {}",
                active.id
            ));
        }
        if active.received != active.size {
            let missing = active.size - active.received;
            let error = format!("file is incomplete ({missing} bytes missing)");
            self.cancel();
            return Err(error);
        }
        if let Some(mut file) = active.file.take()
            && let Err(e) = file.flush()
        {
            let error = format!("could not flush file data: {e}");
            self.cancel();
            return Err(error);
        }
        let Some(active) = self.active.take() else {
            return Err("no file transfer is active".into());
        };
        // Pick a fresh free name in case another process created the original one meanwhile.
        let mut destination = unique_destination(&self.dest_dir, &active.name)?;
        for _ in 0..16 {
            match fs::rename(&active.part_path, &destination) {
                Ok(()) => return Ok(destination),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    destination = unique_destination(&self.dest_dir, &active.name)?;
                }
                Err(e) => {
                    let _ = fs::remove_file(&active.part_path);
                    return Err(format!("could not save {}: {e}", destination.display()));
                }
            }
        }
        let _ = fs::remove_file(&active.part_path);
        Err(format!(
            "could not find a free name for {}",
            active.destination.display()
        ))
    }

    /// Aborts the active transfer and deletes its part file.
    pub fn cancel(&mut self) {
        if let Some(mut active) = self.active.take() {
            active.file = None;
            let _ = fs::remove_file(&active.part_path);
        }
    }

    /// Bytes received and offered total for the active transfer.
    pub fn progress(&self) -> Option<(u64, u64)> {
        self.active
            .as_ref()
            .map(|active| (active.received, active.size))
    }

    /// Id of the active transfer, if any.
    pub fn active_id(&self) -> Option<u32> {
        self.active.as_ref().map(|active| active.id)
    }

    /// Expected final path of the active transfer, if any.
    pub fn active_destination(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .map(|active| active.destination.as_path())
    }
}

impl Drop for FileReceiver {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Creates a fresh `.part` file for transfer `id`, never reusing an existing path.
fn create_part_file(dir: &Path, name: &str, id: u32) -> Result<(PathBuf, File), String> {
    for serial in 0u32..1000 {
        let candidate = dir.join(format!(".{name}.{id}.{serial}.part"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "could not create temporary file in {}: {e}",
                    dir.display()
                ));
            }
        }
    }
    Err(format!(
        "could not create a temporary file in {}",
        dir.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_DIR: AtomicU32 = AtomicU32::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let serial = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rustunion-filexfer-{label}-{}-{nanos}-{serial}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn sanitize_keeps_only_a_safe_final_name() {
        assert_eq!(
            sanitize_file_name("report.pdf").as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            sanitize_file_name("C:\\Users\\me\\Desktop\\photo.JPG").as_deref(),
            Some("photo.JPG")
        );
        assert_eq!(
            sanitize_file_name("../../etc/passwd").as_deref(),
            Some("passwd")
        );
        assert_eq!(
            sanitize_file_name("folder/sub/notes.txt").as_deref(),
            Some("notes.txt")
        );
        // Invalid and control characters become underscores; surrounding dots/spaces go away.
        assert_eq!(
            sanitize_file_name(" bad<name>:.txt ").as_deref(),
            Some("bad_name__.txt")
        );
        assert_eq!(
            sanitize_file_name("a\u{0001}b.txt").as_deref(),
            Some("a_b.txt")
        );
        assert_eq!(sanitize_file_name("...").as_deref(), None);
        assert_eq!(sanitize_file_name(" . . ").as_deref(), None);
        assert_eq!(sanitize_file_name("dir/").as_deref(), None);
        assert_eq!(sanitize_file_name("").as_deref(), None);
        assert_eq!(sanitize_file_name("..").as_deref(), None);
        // Windows device names are rejected in any case, with or without an extension.
        assert_eq!(sanitize_file_name("CON").as_deref(), None);
        assert_eq!(sanitize_file_name("nul.txt").as_deref(), None);
        assert_eq!(sanitize_file_name("Com7.log").as_deref(), None);
        assert_eq!(sanitize_file_name("LPT9").as_deref(), None);
        assert_eq!(sanitize_file_name("COM0.txt").as_deref(), Some("COM0.txt"));
        assert_eq!(
            sanitize_file_name("console.txt").as_deref(),
            Some("console.txt")
        );
        assert_eq!(
            sanitize_file_name("COM10.txt").as_deref(),
            Some("COM10.txt")
        );
    }

    #[test]
    fn sanitize_shortens_long_names_but_keeps_the_extension() {
        let long = format!("{}.txt", "a".repeat(500));
        let short = sanitize_file_name(&long).expect("usable");
        assert!(short.chars().count() <= MAX_NAME_CHARS);
        assert!(short.ends_with(".txt"));
        assert!(short.starts_with("aaaa"));
        let no_extension = "b".repeat(400);
        let short = sanitize_file_name(&no_extension).expect("usable");
        assert_eq!(short.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn unique_destination_avoids_existing_files() {
        let temp = TempDir::new("unique");
        assert_eq!(
            unique_destination(&temp.path, "notes.txt"),
            Ok(temp.path.join("notes.txt"))
        );
        fs::write(temp.path.join("notes.txt"), b"one").unwrap();
        assert_eq!(
            unique_destination(&temp.path, "notes.txt"),
            Ok(temp.path.join("notes (1).txt"))
        );
        fs::write(temp.path.join("notes (1).txt"), b"two").unwrap();
        assert_eq!(
            unique_destination(&temp.path, "notes.txt"),
            Ok(temp.path.join("notes (2).txt"))
        );
        assert_eq!(
            unique_destination(&temp.path, "README"),
            Ok(temp.path.join("README"))
        );
        fs::write(temp.path.join("README"), b"x").unwrap();
        assert_eq!(
            unique_destination(&temp.path, "README"),
            Ok(temp.path.join("README (1)"))
        );
    }

    #[test]
    fn receives_chunks_and_saves_the_file() {
        let temp = TempDir::new("receive");
        let dir = temp.path.join("received");
        let mut receiver = FileReceiver::new(dir.clone());
        let content = b"hello from the viewer".repeat(100);
        let accepted = receiver
            .on_offer(7, "C:\\temp\\../hello.txt", content.len() as u64)
            .expect("offer");
        assert_eq!(accepted.id, 7);
        assert_eq!(accepted.name, "hello.txt");
        assert_eq!(accepted.destination, dir.join("hello.txt"));
        assert_eq!(receiver.progress(), Some((0, content.len() as u64)));
        for chunk in content.chunks(MAX_CHUNK.min(64)) {
            receiver.on_chunk(7, chunk).expect("chunk");
        }
        assert_eq!(
            receiver.progress(),
            Some((content.len() as u64, content.len() as u64))
        );
        let saved = receiver.on_done(7).expect("done");
        assert_eq!(saved, dir.join("hello.txt"));
        assert_eq!(fs::read(&saved).unwrap(), content);
        assert_eq!(receiver.progress(), None);
        assert_eq!(receiver.active_id(), None);
        // No part files are left behind.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".part"))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    }

    #[test]
    fn a_second_file_does_not_overwrite_the_first() {
        let temp = TempDir::new("collision");
        let mut receiver = FileReceiver::new(temp.path.clone());
        for (id, content) in [(1u32, &b"first"[..]), (2, &b"second"[..])] {
            let accepted = receiver
                .on_offer(id, "same.bin", content.len() as u64)
                .expect("offer");
            receiver.on_chunk(id, content).expect("chunk");
            let saved = receiver.on_done(id).expect("done");
            assert_eq!(saved, accepted.destination);
        }
        assert_eq!(fs::read(temp.path.join("same.bin")).unwrap(), b"first");
        assert_eq!(fs::read(temp.path.join("same (1).bin")).unwrap(), b"second");
    }

    #[test]
    fn zero_byte_files_work() {
        let temp = TempDir::new("empty");
        let mut receiver = FileReceiver::new(temp.path.clone());
        let accepted = receiver.on_offer(3, "empty.txt", 0).expect("offer");
        let saved = receiver.on_done(3).expect("done");
        assert_eq!(saved, accepted.destination);
        assert_eq!(fs::read(&saved).unwrap(), b"");
    }

    #[test]
    fn invalid_offers_are_rejected() {
        let temp = TempDir::new("reject");
        let mut receiver = FileReceiver::new(temp.path.clone());
        assert!(receiver.on_offer(1, "ok.txt", MAX_FILE_SIZE + 1).is_err());
        assert!(receiver.on_offer(1, "..", 10).is_err());
        assert!(receiver.on_offer(1, "CON", 10).is_err());
        assert!(receiver.on_offer(1, "ok.txt", 10).is_ok());
        // A second active transfer is rejected and leaves the first one intact.
        assert!(receiver.on_offer(2, "other.txt", 10).is_err());
        assert_eq!(receiver.active_id(), Some(1));
    }

    #[test]
    fn wrong_id_oversize_and_empty_chunks_are_rejected() {
        let temp = TempDir::new("limits");
        let mut receiver = FileReceiver::new(temp.path.clone());
        receiver.on_offer(1, "file.bin", 4).expect("offer");
        assert!(receiver.on_chunk(1, b"").is_err());
        assert!(receiver.on_chunk(1, &[0u8; MAX_CHUNK + 1]).is_err());
        assert!(receiver.on_chunk(2, b"ab").is_err());
        receiver.on_chunk(1, b"ab").expect("chunk");
        // More bytes than offered cancels the transfer and removes the part file.
        assert!(receiver.on_chunk(1, b"cde").is_err());
        assert_eq!(receiver.active_id(), None);
        assert_eq!(fs::read_dir(&temp.path).unwrap().count(), 0);
        assert!(receiver.on_chunk(1, b"x").is_err());
        assert!(receiver.on_done(1).is_err());
    }

    #[test]
    fn incomplete_done_is_rejected_and_cleans_up() {
        let temp = TempDir::new("incomplete");
        let mut receiver = FileReceiver::new(temp.path.clone());
        receiver.on_offer(1, "file.bin", 10).expect("offer");
        receiver.on_chunk(1, b"1234").expect("chunk");
        assert!(receiver.on_done(2).is_err());
        assert_eq!(receiver.active_id(), Some(1));
        assert!(receiver.on_done(1).is_err());
        assert_eq!(receiver.active_id(), None);
        assert_eq!(fs::read_dir(&temp.path).unwrap().count(), 0);
    }

    #[test]
    fn cancel_and_drop_remove_the_part_file() {
        let temp = TempDir::new("cancel");
        let mut receiver = FileReceiver::new(temp.path.clone());
        receiver.on_offer(1, "file.bin", 100).expect("offer");
        receiver.on_chunk(1, b"partial").expect("chunk");
        receiver.cancel();
        assert_eq!(receiver.active_id(), None);
        assert_eq!(fs::read_dir(&temp.path).unwrap().count(), 0);

        let mut receiver = FileReceiver::new(temp.path.clone());
        receiver.on_offer(2, "drop.bin", 100).expect("offer");
        receiver.on_chunk(2, b"partial").expect("chunk");
        drop(receiver);
        assert_eq!(fs::read_dir(&temp.path).unwrap().count(), 0);
    }

    #[test]
    fn write_chunk_uses_offered_name_and_size() {
        let temp = TempDir::new("size");
        let mut receiver = FileReceiver::new(temp.path.clone());
        let accepted = receiver.on_offer(9, "data.bin", 3).expect("offer");
        receiver.on_chunk(9, b"abc").expect("chunk");
        assert_eq!(
            receiver.active_destination(),
            Some(accepted.destination.as_path())
        );
        assert_eq!(receiver.on_done(9).unwrap(), accepted.destination);
    }
}
