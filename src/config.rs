//! Persistent pairing code for hosts and the last viewer connection.
//!
//! Both files live in the per-user data directory (`%LOCALAPPDATA%\RustUnion` on Windows,
//! or the directory named by `RUSTUNION_DATA_DIR`). The host keeps its pairing code across
//! restarts so a viewer can reconnect after the host PC was turned off. The viewer keeps the last
//! address and code so it can be started without arguments.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::pairing::{display_code, generate_code, normalize_code};

/// Environment variable that overrides the data directory (tests and portable use).
pub const DATA_DIR_ENV: &str = "RUSTUNION_DATA_DIR";
/// File in the data directory that stores the host pairing code.
pub const HOST_CODE_FILE: &str = "host-code.txt";
/// File in the data directory that stores the last viewer connection.
pub const VIEWER_PROFILE_FILE: &str = "viewer.txt";

/// A saved viewer connection. `code` is in display form (groups of four).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewerProfile {
    /// Host address as `HOST:PORT`.
    pub address: String,
    /// Pairing code shown by the host.
    pub code: String,
}

/// Directory for persistent state.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV)
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("RustUnion");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("rustunion");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("rustunion");
    }
    std::env::temp_dir().join("rustunion")
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Replaces `from` with `to` atomically on Windows (write-through), so a crash or power loss
/// leaves either the old file or the complete new file, never a truncated one.
#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::PCWSTR;

    let wide = |path: &Path| -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let from = wide(from);
    let to = wide(to);
    // SAFETY: both paths are NUL-terminated UTF-16 buffers that stay alive for the call.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(std::io::Error::other)
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

/// Writes a small file through a temporary file in the same directory and replaces the target
/// atomically. Creates the parent directory when needed.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let temp = path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("could not write {}: {e}", path.display()));
    }
    Ok(())
}

fn write_private(path: &Path, contents: &str) -> Result<(), String> {
    write_atomic(path, contents)
}

/// Returns the saved host pairing code in display form, creating and saving a new random one on
/// first use. The bool is true when a new code was generated.
pub fn load_or_create_host_code(dir: &Path) -> Result<(String, bool), String> {
    let path = dir.join(HOST_CODE_FILE);
    match fs::read(&path) {
        Ok(bytes) => {
            if let Ok(raw) = String::from_utf8(bytes)
                && let Ok(canonical) = normalize_code(raw.trim())
            {
                return Ok((display_code(&canonical), false));
            }
            // Invalid content (including invalid UTF-8) is replaced with a fresh code.
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // Keep an existing code when the file could not be read for another reason (for
        // example a locked or temporarily unavailable file) instead of replacing it.
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    }
    let display = generate_code().map_err(|e| format!("could not generate pairing code: {e}"))?;
    let canonical =
        normalize_code(&display).map_err(|e| format!("generated an invalid pairing code: {e}"))?;
    write_private(&path, &format!("{}\n", display_code(&canonical)))?;
    Ok((display_code(&canonical), true))
}

/// Replaces the saved host pairing code with a fresh random one and returns it in display
/// form. Running hosts keep the code they started with until they restart.
pub fn rotate_host_code(dir: &Path) -> Result<String, String> {
    let display = generate_code().map_err(|e| format!("could not generate pairing code: {e}"))?;
    let canonical =
        normalize_code(&display).map_err(|e| format!("generated an invalid pairing code: {e}"))?;
    let display = display_code(&canonical);
    write_private(&host_code_path(dir), &format!("{display}\n"))?;
    Ok(display)
}

/// Path of the saved host code, for messages and documentation.
pub fn host_code_path(dir: &Path) -> PathBuf {
    dir.join(HOST_CODE_FILE)
}

fn valid_address(address: &str) -> bool {
    !address.is_empty() && !address.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Loads the saved viewer connection. A missing file is `Ok(None)`; a corrupt file is an error so
/// the user knows why saved defaults are not used.
pub fn load_viewer_profile(dir: &Path) -> Result<Option<ViewerProfile>, String> {
    let path = dir.join(VIEWER_PROFILE_FILE);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let mut address = None;
    let mut code = None;
    for line in raw.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "address" => address = Some(value.trim().to_string()),
            "code" => code = Some(value.trim().to_string()),
            _ => {}
        }
    }
    let (Some(address), Some(code)) = (address, code) else {
        return Err(format!(
            "saved connection {} is incomplete; pass <HOST:PORT> and --code to replace it",
            path.display()
        ));
    };
    if !valid_address(&address) {
        return Err(format!(
            "saved address in {} is invalid; pass <HOST:PORT> to replace it",
            path.display()
        ));
    }
    // An empty code means the PC has not paired with this host yet; it pairs on first contact
    // and saves the code the host sends after the user there approves it.
    if code.is_empty() {
        return Ok(Some(ViewerProfile {
            address,
            code: String::new(),
        }));
    }
    let canonical = normalize_code(&code).map_err(|e| {
        format!(
            "saved pairing code in {} is invalid ({e}); pass --code to replace it",
            path.display()
        )
    })?;
    Ok(Some(ViewerProfile {
        address,
        code: display_code(&canonical),
    }))
}

/// Saves the viewer connection for the next start. Returns the normalized profile.
pub fn save_viewer_profile(dir: &Path, address: &str, code: &str) -> Result<ViewerProfile, String> {
    let address = address.trim();
    if !valid_address(address) {
        return Err("the host address must not be empty or contain spaces".into());
    }
    let canonical = normalize_code(code).map_err(|e| format!("invalid pairing code: {e}"))?;
    let profile = ViewerProfile {
        address: address.to_string(),
        code: display_code(&canonical),
    };
    let path = dir.join(VIEWER_PROFILE_FILE);
    write_private(
        &path,
        &format!("address={}\ncode={}\n", profile.address, profile.code),
    )?;
    Ok(profile)
}

/// Resolves the address and code from command line values and the saved profile.
///
/// Both given: uses and saves them. Only the address given: reuses the saved code when the saved
/// address is the same, otherwise returns the address with an empty code (first contact pairing).
/// Only the code given: reuses the saved address. Neither given: reloads the saved connection.
/// Returns the profile and whether a saved code or address was used.
pub fn resolve_viewer_profile(
    dir: &Path,
    address: Option<&str>,
    code: Option<&str>,
) -> Result<(ViewerProfile, bool), String> {
    let saved = if address.is_none() || code.is_none() {
        load_viewer_profile(dir)?
    } else {
        None
    };
    match (address, code) {
        (Some(address), Some(code)) => Ok((save_viewer_profile(dir, address, code)?, false)),
        (None, Some(code)) => {
            let Some(saved) = saved else {
                return Err(
                    "no saved view address; pass <HOST:PORT> the first time (for example view 192.168.1.20:4252)"
                        .into(),
                );
            };
            Ok((save_viewer_profile(dir, &saved.address, code)?, true))
        }
        (Some(address), None) => {
            let address = address.trim();
            if !valid_address(address) {
                return Err("the host address must not be empty or contain spaces".into());
            }
            if let Some(saved) = &saved
                && saved.address.eq_ignore_ascii_case(address)
                && !saved.code.is_empty()
            {
                return Ok((saved.clone(), true));
            }
            // No saved code for this host: pair on first contact. The code the host sends
            // after approval is saved by the viewer.
            Ok((
                ViewerProfile {
                    address: address.to_string(),
                    code: String::new(),
                },
                false,
            ))
        }
        (None, None) => {
            let Some(saved) = saved else {
                return Err("no saved connection; pass <HOST:PORT> the first time".into());
            };
            Ok((saved, true))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rustunion-config-{}-{label}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn host_code_is_generated_once_and_reused() {
        let dir = temp_dir("host");
        let _ = fs::remove_dir_all(&dir);
        let (first, created) = load_or_create_host_code(&dir).unwrap();
        assert!(created);
        assert_eq!(normalize_code(&first).unwrap(), first.replace('-', ""));
        let (second, created_again) = load_or_create_host_code(&dir).unwrap();
        assert!(!created_again);
        assert_eq!(first, second);
        assert!(host_code_path(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotating_the_host_code_writes_a_new_code() {
        let dir = temp_dir("rotate");
        let _ = fs::remove_dir_all(&dir);
        let (first, created) = load_or_create_host_code(&dir).unwrap();
        assert!(created);
        let second = rotate_host_code(&dir).unwrap();
        assert_ne!(first, second);
        assert_eq!(normalize_code(&second).unwrap().len(), 16);
        let (loaded, created_again) = load_or_create_host_code(&dir).unwrap();
        assert!(!created_again);
        assert_eq!(loaded, second);
        // A saved 24-character code from an older version is still loaded as it is.
        let legacy = "ABCD-EFGH-IJKL-MNOP-QRST-UVWX";
        fs::write(host_code_path(&dir), format!("{legacy}\n")).unwrap();
        let (loaded, created_again) = load_or_create_host_code(&dir).unwrap();
        assert!(!created_again);
        assert_eq!(loaded, legacy);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_host_code_is_replaced() {
        let dir = temp_dir("corrupt-host");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(host_code_path(&dir), "not a code\n").unwrap();
        let (code, created) = load_or_create_host_code(&dir).unwrap();
        assert!(created);
        assert_eq!(normalize_code(&code).unwrap(), code.replace('-', ""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_host_code_is_not_overwritten() {
        let dir = temp_dir("host-read-error");
        let _ = fs::remove_dir_all(&dir);
        let path = host_code_path(&dir);
        // A directory in place of the file makes the read fail for a reason other than a
        // missing file, and the failed path must stay untouched.
        fs::create_dir_all(&path).unwrap();
        let result = load_or_create_host_code(&dir);
        assert!(result.is_err());
        assert!(path.is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_save_replaces_the_file_and_leaves_no_temp_file() {
        let dir = temp_dir("atomic");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("state.txt");
        write_atomic(&path, "first\n").unwrap();
        write_atomic(&path, "second\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["state.txt".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn viewer_profile_is_saved_and_resolved() {
        let dir = temp_dir("viewer");
        let _ = fs::remove_dir_all(&dir);
        let saved =
            save_viewer_profile(&dir, " 192.168.1.20:4252 ", "abcd efgh ijkl mnop qrst uvwx")
                .unwrap();
        assert_eq!(saved.address, "192.168.1.20:4252");
        assert_eq!(saved.code, "ABCD-EFGH-IJKL-MNOP-QRST-UVWX");

        let (profile, used_saved) = resolve_viewer_profile(&dir, None, None).unwrap();
        assert!(used_saved);
        assert_eq!(profile, saved);

        let (profile, used_saved) =
            resolve_viewer_profile(&dir, Some("192.168.1.20:4252"), None).unwrap();
        assert!(used_saved);
        assert_eq!(profile, saved);

        let (profile, used_saved) =
            resolve_viewer_profile(&dir, None, Some("ABCD-EFGH-IJKL-MNOP-QRST-UVWY")).unwrap();
        assert!(used_saved);
        assert_eq!(profile.address, "192.168.1.20:4252");
        assert_eq!(profile.code, "ABCD-EFGH-IJKL-MNOP-QRST-UVWY");
        // A code given on the command line was saved for the next start.
        let reloaded = load_viewer_profile(&dir).unwrap().unwrap();
        assert_eq!(reloaded, profile);

        // A different address without a code pairs on first contact with an empty code and does
        // not touch the saved profile.
        let (profile, used_saved) =
            resolve_viewer_profile(&dir, Some(" 192.168.1.99:4252 "), None).unwrap();
        assert!(!used_saved);
        assert_eq!(profile.address, "192.168.1.99:4252");
        assert!(profile.code.is_empty());
        let still_saved = load_viewer_profile(&dir).unwrap().unwrap();
        assert_eq!(still_saved.address, "192.168.1.20:4252");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_profile_without_a_code_pairs_on_first_contact() {
        let dir = temp_dir("viewer-pairing");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(VIEWER_PROFILE_FILE),
            "address=192.168.1.20:4252\ncode=\n",
        )
        .unwrap();
        let saved = load_viewer_profile(&dir).unwrap().unwrap();
        assert_eq!(saved.address, "192.168.1.20:4252");
        assert!(saved.code.is_empty());
        let (profile, used_saved) =
            resolve_viewer_profile(&dir, Some("192.168.1.20:4252"), None).unwrap();
        assert!(!used_saved);
        assert!(profile.code.is_empty());
        // An empty code still cannot be saved explicitly: only the host sends a real code.
        assert!(save_viewer_profile(&dir, "192.168.1.20:4252", "").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn viewer_profile_validation_and_corruption() {
        let dir = temp_dir("viewer-bad");
        let _ = fs::remove_dir_all(&dir);
        assert!(save_viewer_profile(&dir, "", "ABCD-EFGH-IJKL-MNOP-QRST-UVWX").is_err());
        assert!(save_viewer_profile(&dir, "host name:1", "ABCD-EFGH-IJKL-MNOP-QRST-UVWX").is_err());
        assert!(save_viewer_profile(&dir, "127.0.0.1:4252", "nope").is_err());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(VIEWER_PROFILE_FILE), "address=127.0.0.1:4252\n").unwrap();
        assert!(
            load_viewer_profile(&dir)
                .unwrap_err()
                .contains("incomplete")
        );
        assert!(
            resolve_viewer_profile(
                &dir,
                Some("127.0.0.1:4252"),
                Some("ABCD-EFGH-IJKL-MNOP-QRST-UVWX")
            )
            .is_ok()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
