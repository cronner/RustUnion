//! Start the host together with Windows, controlled from the app's Settings page (or the
//! matching CLI subcommand for scripts).
//!
//! The entry lives in the per-user `Run` key
//! (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), so no administrator rights are
//! needed. Windows may store its own on/off choice as a binary value under
//! `Explorer\StartupApproved\Run` when the entry is turned off in Task Manager's Startup tab;
//! [`status`] reads it and [`enable`] clears it so the in-app switch always wins.

use std::path::{Path, PathBuf};

/// Value name under the `Run` key. Only this value is ever touched.
pub const RUN_VALUE_NAME: &str = "RustUnionHost";
/// The per-user `Run` key that Windows starts programs from at login.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Windows keeps the on/off choice from Settings > Apps > Startup.
const STARTUP_APPROVED_RUN_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// Test override for the `Run` key path (never set in normal use).
const RUN_KEY_ENV: &str = "RUSTUNION_AUTOSTART_KEY";
/// Test override for the `StartupApproved` key path (never set in normal use).
const APPROVED_KEY_ENV: &str = "RUSTUNION_AUTOSTART_APPROVED_KEY";
/// Address the autostart host listens on unless the user passes another `--bind`.
pub const DEFAULT_BIND: &str = "0.0.0.0";

/// What is registered for Windows login and whether Windows currently allows it to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutostartStatus {
    /// The command in the `Run` key, or `None` when nothing is registered.
    pub command: Option<String>,
    /// True when Settings > Apps > Startup (or Task Manager) has turned the entry off.
    pub disabled_in_windows: bool,
}

impl AutostartStatus {
    /// True when a `Run` entry exists, even if Windows has disabled it.
    pub fn registered(&self) -> bool {
        self.command.is_some()
    }

    /// True when a `Run` entry exists and Windows will actually start it at login.
    pub fn active(&self) -> bool {
        self.command.is_some() && !self.disabled_in_windows
    }
}

/// Adds `--bind 0.0.0.0` (unless the user chose a bind address) and `--hidden` (unless given)
/// so the login start listens on the LAN without keeping a console window open.
pub fn prepare_host_args(host_args: &[String]) -> Vec<String> {
    let has_bind = host_args
        .iter()
        .any(|arg| arg == "--bind" || arg.starts_with("--bind="));
    let has_hidden = host_args.iter().any(|arg| arg == "--hidden");
    let mut args = Vec::new();
    if !has_bind {
        args.push("--bind".to_string());
        args.push(DEFAULT_BIND.to_string());
    }
    args.extend(host_args.iter().cloned());
    if !has_hidden {
        args.push("--hidden".to_string());
    }
    args
}

/// Quotes one command-line argument the way `CommandLineToArgvW` (and clap) parses it back.
pub fn quote_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The command Windows runs at login: the quoted executable, `host`, and its options.
pub fn build_command(exe: &Path, host_args: &[String]) -> String {
    let mut line = format!("\"{}\" host", exe.display());
    for arg in host_args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    line
}

/// Splits a stored command into the quoted executable path and the text after `host`.
fn parse_host_command(command: &str) -> Option<(&str, &str)> {
    let rest = command.strip_prefix('"')?;
    let close = rest.find('"')?;
    let exe = &rest[..close];
    if exe.is_empty() {
        return None;
    }
    let after = rest[close + 1..].trim_start();
    let after = after.strip_prefix("host")?;
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    Some((exe, after.trim_start()))
}

/// Rewrites a stored command for a moved executable with the same file name, keeping its
/// `host` options. Returns `None` for anything that is not an autostart host command of ours.
fn refresh_command_for(existing: &str, current_exe: &Path) -> Option<String> {
    let (old_exe, args) = parse_host_command(existing)?;
    let old_name = Path::new(old_exe).file_name()?.to_str()?;
    let new_name = current_exe.file_name()?.to_str()?;
    if !old_name.eq_ignore_ascii_case(new_name) {
        return None;
    }
    let mut command = format!("\"{}\" host", current_exe.display());
    if !args.is_empty() {
        command.push(' ');
        command.push_str(args);
    }
    Some(command)
}

fn run_key_path() -> String {
    std::env::var(RUN_KEY_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| RUN_KEY.to_string())
}

fn approved_key_path() -> String {
    std::env::var(APPROVED_KEY_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| STARTUP_APPROVED_RUN_KEY.to_string())
}

/// Reads the current autostart entry and Windows' on/off choice for it.
pub fn status() -> Result<AutostartStatus, String> {
    status_at(&run_key_path(), &approved_key_path())
}

/// Registers the host for the current user's Windows login with `host_args` (plus a default
/// `--bind 0.0.0.0` and `--hidden` when they are not given). Returns the stored command.
pub fn enable(host_args: &[String]) -> Result<String, String> {
    let exe =
        std::env::current_exe().map_err(|error| format!("could not find this program: {error}"))?;
    let args = prepare_host_args(host_args);
    let command = build_command(&exe, &args);
    enable_at(&run_key_path(), &approved_key_path(), &command)?;
    Ok(command)
}

/// Updates the stored path when an existing autostart entry points at an older copy of this
/// executable (same file name, after moving or installing a new version). Returns true when the
/// entry was rewritten. It never creates an entry, never touches a foreign value and leaves the
/// Windows Settings on/off choice alone.
pub fn reconcile() -> Result<bool, String> {
    let exe =
        std::env::current_exe().map_err(|error| format!("could not find this program: {error}"))?;
    reconcile_at(&run_key_path(), &exe)
}

fn reconcile_at(run_key: &str, current_exe: &Path) -> Result<bool, String> {
    let Some(existing) = reg::read_string(run_key, RUN_VALUE_NAME)? else {
        return Ok(false);
    };
    let Some(refreshed) = refresh_command_for(&existing, current_exe) else {
        return Ok(false);
    };
    if refreshed == existing {
        return Ok(false);
    }
    reg::write_string(run_key, RUN_VALUE_NAME, &refreshed)?;
    Ok(true)
}

/// Removes the autostart entry and Windows' saved on/off choice for it.
pub fn disable() -> Result<(), String> {
    disable_at(&run_key_path(), &approved_key_path())
}

/// File in the data folder where the in-app switch remembers custom `host` options.
fn stored_args_path() -> PathBuf {
    crate::config::data_dir().join("autostart-args.txt")
}

/// Turns autostart on or off from the in-app switch. Turning it off remembers any custom
/// `host` options stored in the login entry; turning it on brings them back (with the current
/// executable path). Without stored options it writes the default command
/// (`--bind 0.0.0.0 --hidden`). Returns the stored command when turned on.
pub fn set_enabled(enabled: bool) -> Result<Option<String>, String> {
    let exe =
        std::env::current_exe().map_err(|error| format!("could not find this program: {error}"))?;
    set_enabled_at(
        &run_key_path(),
        &approved_key_path(),
        &exe,
        &stored_args_path(),
        enabled,
    )
}

/// Host options that the login entry uses, or would use when switched on (including remembered
/// custom options while the switch is off), for display in the app's Settings page.
pub fn signin_args() -> String {
    signin_args_at(&run_key_path(), &stored_args_path())
}

fn signin_args_at(run_key: &str, args_file: &Path) -> String {
    if let Ok(Some(command)) = reg::read_string(run_key, RUN_VALUE_NAME)
        && let Some((_, args)) = parse_host_command(&command)
        && !args.is_empty()
    {
        return args.to_string();
    }
    read_stored_args(args_file).unwrap_or_else(|| prepare_host_args(&[]).join(" "))
}

fn read_stored_args(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let args = text.trim();
    (!args.is_empty()).then(|| args.to_string())
}

fn write_stored_args(path: &Path, args: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!("could not save the host options for the autostart switch: {error}")
        })?;
    }
    std::fs::write(path, args).map_err(|error| {
        format!("could not save the host options for the autostart switch: {error}")
    })
}

fn set_enabled_at(
    run_key: &str,
    approved_key: &str,
    exe: &Path,
    args_file: &Path,
    enabled: bool,
) -> Result<Option<String>, String> {
    if !enabled {
        let existing = reg::read_string(run_key, RUN_VALUE_NAME)?;
        let custom = match existing.as_deref() {
            Some(command) if refresh_command_for(command, exe).is_some() => {
                parse_host_command(command)
                    .map(|(_, args)| args)
                    .filter(|args| !args.is_empty())
            }
            _ => None,
        };
        if let Some(args) = custom {
            // Save the options before removing the entry: if saving fails the switch stays on
            // and the user sees a real error instead of losing the options.
            write_stored_args(args_file, args)?;
        }
        disable_at(run_key, approved_key)?;
        if custom.is_none() {
            let _ = std::fs::remove_file(args_file);
        }
        return Ok(None);
    }
    let default_args = prepare_host_args(&[]);
    let command = match reg::read_string(run_key, RUN_VALUE_NAME)? {
        Some(existing) => {
            refresh_command_for(&existing, exe).unwrap_or_else(|| build_command(exe, &default_args))
        }
        None => match read_stored_args(args_file) {
            Some(args) => format!("\"{}\" host {args}", exe.display()),
            None => build_command(exe, &default_args),
        },
    };
    enable_at(run_key, approved_key, &command)?;
    let _ = std::fs::remove_file(args_file);
    Ok(Some(command))
}

fn status_at(run_key: &str, approved_key: &str) -> Result<AutostartStatus, String> {
    let command = reg::read_string(run_key, RUN_VALUE_NAME)?;
    let disabled_in_windows =
        command.is_some() && reg::startup_disabled(approved_key, RUN_VALUE_NAME)?;
    Ok(AutostartStatus {
        command,
        disabled_in_windows,
    })
}

fn enable_at(run_key: &str, approved_key: &str, command: &str) -> Result<(), String> {
    reg::write_string(run_key, RUN_VALUE_NAME, command)?;
    // A previous "off" choice from Windows Settings lives in a separate key; clear it so the
    // entry is active again. A missing key or value is fine.
    reg::delete_value(approved_key, RUN_VALUE_NAME)?;
    Ok(())
}

fn disable_at(run_key: &str, approved_key: &str) -> Result<(), String> {
    reg::delete_value(run_key, RUN_VALUE_NAME)?;
    reg::delete_value(approved_key, RUN_VALUE_NAME)?;
    Ok(())
}

mod reg {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn failed(what: &str, code: WIN32_ERROR) -> String {
        format!("{what}: Windows error code {}", code.0)
    }

    /// Reads a value's type and bytes. A missing key or value is `Ok(None)`.
    pub(super) fn read_raw(
        key_path: &str,
        name: &str,
    ) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
        let key = wide(key_path);
        let name = wide(name);
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the calls; the
        // key handle is closed on every path after it was opened.
        unsafe {
            let mut raw = HKEY(std::ptr::null_mut());
            let code = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut raw,
            );
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if code != ERROR_SUCCESS {
                return Err(failed(
                    "could not open the Windows autostart registry key",
                    code,
                ));
            }
            let mut kind = REG_VALUE_TYPE(0);
            let mut size = 0u32;
            let code = RegQueryValueExW(
                raw,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut size),
            );
            if code == ERROR_FILE_NOT_FOUND {
                let _ = RegCloseKey(raw);
                return Ok(None);
            }
            if code != ERROR_SUCCESS {
                let _ = RegCloseKey(raw);
                return Err(failed("could not read the Windows autostart entry", code));
            }
            let mut data = vec![0u8; size as usize];
            let code = RegQueryValueExW(
                raw,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut kind),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            );
            let _ = RegCloseKey(raw);
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if code != ERROR_SUCCESS {
                return Err(failed("could not read the Windows autostart entry", code));
            }
            data.truncate(size as usize);
            Ok(Some((kind, data)))
        }
    }

    fn write_raw(
        key_path: &str,
        name: &str,
        kind: REG_VALUE_TYPE,
        bytes: &[u8],
    ) -> Result<(), String> {
        let key = wide(key_path);
        let name = wide(name);
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the calls; `bytes`
        // is read for exactly its length. The key handle is closed on every path.
        unsafe {
            let mut raw = HKEY(std::ptr::null_mut());
            let code = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut raw,
                None,
            );
            if code != ERROR_SUCCESS {
                return Err(failed(
                    "could not open the Windows autostart registry key",
                    code,
                ));
            }
            let code = RegSetValueExW(raw, PCWSTR(name.as_ptr()), None, kind, Some(bytes));
            let _ = RegCloseKey(raw);
            if code != ERROR_SUCCESS {
                return Err(failed("could not update the Windows autostart entry", code));
            }
        }
        Ok(())
    }

    /// A `REG_SZ` value with a trailing NUL; a missing key or value is `Ok(None)`.
    pub(super) fn read_string(key_path: &str, name: &str) -> Result<Option<String>, String> {
        let Some((kind, data)) = read_raw(key_path, name)? else {
            return Ok(None);
        };
        if kind != REG_SZ {
            return Ok(None);
        }
        let units: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| u16::from_le_bytes(*bytes))
            .collect();
        let text = String::from_utf16_lossy(&units);
        Ok(Some(text.trim_end_matches('\0').to_owned()))
    }

    pub(super) fn write_string(key_path: &str, name: &str, value: &str) -> Result<(), String> {
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = data.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        write_raw(key_path, name, REG_SZ, &bytes)
    }

    #[cfg(test)]
    pub(super) fn write_bytes(key_path: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
        write_raw(key_path, name, REG_BINARY, bytes)
    }

    /// Removes a value; a missing key or value is not an error.
    pub(super) fn delete_value(key_path: &str, name: &str) -> Result<(), String> {
        let key = wide(key_path);
        let name = wide(name);
        // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the calls; the key
        // handle is closed on every path after it was opened.
        unsafe {
            let mut raw = HKEY(std::ptr::null_mut());
            let code = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut raw,
            );
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if code != ERROR_SUCCESS {
                return Err(failed(
                    "could not open the Windows autostart registry key",
                    code,
                ));
            }
            let code = RegDeleteValueW(raw, PCWSTR(name.as_ptr()));
            let _ = RegCloseKey(raw);
            if code == ERROR_SUCCESS || code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(failed("could not remove the Windows autostart entry", code))
            }
        }
    }

    /// Windows Settings > Apps > Startup writes a binary choice here when the user flips the
    /// switch: the low bit of the first byte is the state (even bytes such as 0x02, 0x04, 0x06,
    /// 0x08 mean enabled; odd bytes such as 0x01, 0x03, 0x07, 0x09 mean disabled).
    pub(super) fn startup_disabled(key_path: &str, name: &str) -> Result<bool, String> {
        let Some((kind, data)) = read_raw(key_path, name)? else {
            return Ok(false);
        };
        if kind != REG_BINARY {
            return Ok(false);
        }
        Ok(data.first().is_some_and(|byte| byte & 1 == 1))
    }

    #[cfg(test)]
    pub(super) fn delete_key(key_path: &str) -> Result<(), String> {
        use windows::Win32::System::Registry::RegDeleteKeyW;
        let key = wide(key_path);
        // SAFETY: the key string is a NUL-terminated UTF-16 buffer that outlives the call.
        let code = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
        if code == ERROR_SUCCESS || code == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(failed("could not delete the test registry key", code))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn test_keys(label: &str) -> (String, String) {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = format!(
            r"Software\RustUnionAutostartTest-{}-{label}-{unique}",
            std::process::id()
        );
        (base.clone(), format!("{base}-approved"))
    }

    fn cleanup(keys: &(String, String)) {
        let _ = reg::delete_value(&keys.0, RUN_VALUE_NAME);
        let _ = reg::delete_value(&keys.1, RUN_VALUE_NAME);
        let _ = reg::delete_key(&keys.0);
        let _ = reg::delete_key(&keys.1);
    }

    #[test]
    fn command_line_quotes_the_executable_and_host_arguments() {
        let exe = Path::new(r"C:\Program Files\RustUnion\rustunion.exe");
        let args = vec![
            "--bind".to_string(),
            "0.0.0.0".to_string(),
            "--window".to_string(),
            "My Window".to_string(),
            "--note".to_string(),
            "say \"hi\"".to_string(),
        ];
        assert_eq!(
            build_command(exe, &args),
            r#""C:\Program Files\RustUnion\rustunion.exe" host --bind 0.0.0.0 --window "My Window" --note "say \"hi\"""#
        );
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("--bind=0.0.0.0"), "--bind=0.0.0.0");
    }

    #[test]
    fn defaults_add_bind_and_hidden_only_when_missing() {
        assert_eq!(
            prepare_host_args(&[]),
            vec![
                "--bind".to_string(),
                "0.0.0.0".to_string(),
                "--hidden".to_string()
            ]
        );
        assert_eq!(
            prepare_host_args(&["--port".to_string(), "4300".to_string()]),
            vec![
                "--bind".to_string(),
                "0.0.0.0".to_string(),
                "--port".to_string(),
                "4300".to_string(),
                "--hidden".to_string()
            ]
        );
        assert_eq!(
            prepare_host_args(&["--bind".to_string(), "127.0.0.1".to_string()]),
            vec![
                "--bind".to_string(),
                "127.0.0.1".to_string(),
                "--hidden".to_string()
            ]
        );
        assert_eq!(
            prepare_host_args(&["--bind=192.168.1.5".to_string(), "--hidden".to_string()]),
            vec!["--bind=192.168.1.5".to_string(), "--hidden".to_string()]
        );
    }

    #[test]
    fn registry_round_trip_respects_the_windows_startup_switch() {
        let keys = test_keys("roundtrip");
        cleanup(&keys);
        assert_eq!(
            status_at(&keys.0, &keys.1).expect("missing entries read as off"),
            AutostartStatus {
                command: None,
                disabled_in_windows: false
            }
        );

        let command = r#""C:\Tools\rustunion.exe" host --bind 0.0.0.0"#;
        enable_at(&keys.0, &keys.1, command).expect("enable");
        let status = status_at(&keys.0, &keys.1).expect("status");
        assert!(status.registered());
        assert!(status.active());
        assert_eq!(status.command.as_deref(), Some(command));

        // Windows Settings turns the app off: the Run value stays, StartupApproved changes.
        // The low bit of the first byte is the switch, so every odd state byte means disabled.
        for disabled in [0x01u8, 0x03, 0x07, 0x09] {
            reg::write_bytes(&keys.1, RUN_VALUE_NAME, &[disabled, 0, 0, 0, 0, 0, 0, 0])
                .expect("approval");
            let status = status_at(&keys.0, &keys.1).expect("status");
            assert!(status.registered());
            assert!(
                status.disabled_in_windows,
                "state byte 0x{disabled:02x} must count as disabled"
            );
            assert!(!status.active());
        }

        // Windows Settings turns it back on: every even state byte means enabled.
        for enabled in [0x02u8, 0x04, 0x06, 0x08] {
            reg::write_bytes(&keys.1, RUN_VALUE_NAME, &[enabled, 0, 0, 0, 0, 0, 0, 0])
                .expect("approval");
            let status = status_at(&keys.0, &keys.1).expect("status");
            assert!(
                status.active(),
                "state byte 0x{enabled:02x} must count as enabled"
            );
            assert!(!status.disabled_in_windows);
        }

        // Enabling from the CLI clears a disabled choice from Windows Settings.
        reg::write_bytes(&keys.1, RUN_VALUE_NAME, &[0x07, 0, 0, 0, 0, 0, 0, 0]).expect("approval");
        assert!(
            status_at(&keys.0, &keys.1)
                .expect("status")
                .disabled_in_windows
        );
        enable_at(&keys.0, &keys.1, command).expect("enable again");
        let status = status_at(&keys.0, &keys.1).expect("status");
        assert!(status.active());
        assert!(!status.disabled_in_windows);

        // Disabling removes both the Run entry and the Windows approval value.
        disable_at(&keys.0, &keys.1).expect("disable");
        let status = status_at(&keys.0, &keys.1).expect("status");
        assert!(!status.registered());
        assert!(!status.active());
        assert_eq!(
            reg::read_raw(&keys.0, RUN_VALUE_NAME).expect("read Run key"),
            None,
            "Run entry removed"
        );
        assert_eq!(
            reg::read_raw(&keys.1, RUN_VALUE_NAME).expect("read approval key"),
            None,
            "approval value removed"
        );
        cleanup(&keys);
    }

    #[test]
    fn status_ignores_a_startup_approval_value_without_a_run_entry() {
        let keys = test_keys("orphan");
        cleanup(&keys);
        reg::write_bytes(&keys.1, RUN_VALUE_NAME, &[0x03, 0, 0, 0]).expect("approval");
        let status = status_at(&keys.0, &keys.1).expect("status");
        assert!(!status.registered());
        assert!(!status.disabled_in_windows);
        cleanup(&keys);
    }

    #[test]
    fn moved_executable_command_is_refreshed_only_for_our_own_entry() {
        let exe = Path::new(r"D:\Apps\rustunion.exe");
        let old = r#""C:\Old\rustunion.exe" host --bind 0.0.0.0 --port 4300 --hidden"#;
        assert_eq!(
            refresh_command_for(old, exe).as_deref(),
            Some(r#""D:\Apps\rustunion.exe" host --bind 0.0.0.0 --port 4300 --hidden"#)
        );
        let same = r#""D:\Apps\rustunion.exe" host --bind 0.0.0.0"#;
        assert_eq!(refresh_command_for(same, exe).as_deref(), Some(same));
        // Another executable name or another subcommand is left alone.
        assert_eq!(
            refresh_command_for(r#""C:\Old\other.exe" host --bind 0.0.0.0"#, exe),
            None
        );
        assert_eq!(
            refresh_command_for(r#""C:\Old\rustunion.exe" view 127.0.0.1:4252"#, exe),
            None
        );
        assert_eq!(refresh_command_for(r"C:\Old\rustunion.exe host", exe), None);
    }

    #[test]
    fn in_app_switch_keeps_custom_host_options_across_off_and_on() {
        let keys = test_keys("switch");
        cleanup(&keys);
        let file = std::env::temp_dir().join(format!(
            "rustunion-autostart-switch-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&file);
        let exe = Path::new(r"C:\Apps\rustunion.exe");
        let default_cmd = r#""C:\Apps\rustunion.exe" host --bind 0.0.0.0 --hidden"#;

        // No entry and no remembered options: the switch writes the defaults.
        assert_eq!(signin_args_at(&keys.0, &file), "--bind 0.0.0.0 --hidden");
        assert_eq!(
            set_enabled_at(&keys.0, &keys.1, exe, &file, true)
                .expect("on")
                .as_deref(),
            Some(default_cmd)
        );

        // Custom options stored by the CLI survive an off/on cycle through the switch, and
        // the app's Settings page shows these options while the switch is on or off.
        let custom = r#""C:\Apps\rustunion.exe" host --bind 0.0.0.0 --port 4300 --fps 60 --no-input --hidden"#;
        let custom_args = "--bind 0.0.0.0 --port 4300 --fps 60 --no-input --hidden";
        reg::write_string(&keys.0, RUN_VALUE_NAME, custom).expect("write custom command");
        assert_eq!(signin_args_at(&keys.0, &file), custom_args);
        assert_eq!(
            set_enabled_at(&keys.0, &keys.1, exe, &file, false).expect("off"),
            None
        );
        assert_eq!(
            reg::read_string(&keys.0, RUN_VALUE_NAME).expect("read"),
            None
        );
        assert_eq!(signin_args_at(&keys.0, &file), custom_args);
        assert_eq!(
            set_enabled_at(&keys.0, &keys.1, exe, &file, true)
                .expect("on again")
                .as_deref(),
            Some(custom)
        );
        assert_eq!(
            reg::read_string(&keys.0, RUN_VALUE_NAME).expect("read"),
            Some(custom.to_string())
        );
        assert_eq!(signin_args_at(&keys.0, &file), custom_args);

        // A foreign entry is replaced by our default entry, not copied.
        reg::write_string(
            &keys.0,
            RUN_VALUE_NAME,
            r#""C:\Tools\other.exe" host --bind 0.0.0.0"#,
        )
        .expect("write foreign command");
        assert_eq!(
            set_enabled_at(&keys.0, &keys.1, exe, &file, true)
                .expect("replace foreign")
                .as_deref(),
            Some(default_cmd)
        );
        assert_eq!(signin_args_at(&keys.0, &file), "--bind 0.0.0.0 --hidden");

        let _ = set_enabled_at(&keys.0, &keys.1, exe, &file, false);
        cleanup(&keys);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn reconcile_rewrites_a_moved_path_but_never_creates_or_overwrites_foreign_entries() {
        let keys = test_keys("reconcile");
        cleanup(&keys);
        let exe = Path::new(r"D:\Apps\rustunion.exe");

        // No entry: reconcile creates nothing.
        assert!(!reconcile_at(&keys.0, exe).expect("nothing to reconcile"));
        assert_eq!(reg::read_raw(&keys.0, RUN_VALUE_NAME).expect("read"), None);

        // Our entry from an old path is rewritten, keeping options and the approval choice.
        let old = r#""C:\Old\rustunion.exe" host --bind 0.0.0.0 --port 4300 --hidden"#;
        reg::write_string(&keys.0, RUN_VALUE_NAME, old).expect("write old command");
        reg::write_bytes(&keys.1, RUN_VALUE_NAME, &[0x03, 0, 0, 0, 0, 0, 0, 0]).expect("approval");
        assert!(reconcile_at(&keys.0, exe).expect("refresh our entry"));
        assert_eq!(
            status_at(&keys.0, &keys.1)
                .expect("status")
                .command
                .as_deref(),
            Some(r#""D:\Apps\rustunion.exe" host --bind 0.0.0.0 --port 4300 --hidden"#)
        );
        let status = status_at(&keys.0, &keys.1).expect("status after reconcile");
        assert!(
            status.disabled_in_windows,
            "reconcile must keep the Windows Settings on/off choice"
        );

        // A second reconcile on the current path changes nothing.
        assert!(!reconcile_at(&keys.0, exe).expect("already current"));

        // A foreign value is left untouched.
        let foreign = r#""C:\Tools\other.exe" host --bind 0.0.0.0"#;
        reg::write_string(&keys.0, RUN_VALUE_NAME, foreign).expect("write foreign command");
        assert!(!reconcile_at(&keys.0, exe).expect("keep foreign entry"));
        assert_eq!(
            reg::read_string(&keys.0, RUN_VALUE_NAME).expect("read"),
            Some(foreign.to_string())
        );
        cleanup(&keys);
    }
}
