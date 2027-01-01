//! Self-test checks for the in-app diagnostics view.
//!
//! All checks are local, read-only or short-lived probes: they never change settings, never
//! start a stream and never touch the clipboard or remote input.

use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;

/// One row in the diagnostics view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Short check name, for example `H.264 encoder`.
    pub name: String,
    /// False only for a real problem.
    pub ok: bool,
    /// What the check found.
    pub detail: String,
    /// Optional suggestion when something needs attention.
    pub hint: Option<String>,
}

impl Check {
    /// Creates a check row with no hint.
    pub fn new(name: impl Into<String>, ok: bool, detail: impl Into<String>) -> Self {
        Check {
            name: name.into(),
            ok,
            detail: detail.into(),
            hint: None,
        }
    }

    /// Adds a hint line.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Runs the local self-test. `data_dir` is the RustUnion data directory.
pub fn run_self_test(data_dir: &Path) -> Vec<Check> {
    let settings = crate::settings::Settings::load(data_dir);
    let mut checks = vec![
        version_check(),
        os_check(),
        elevation_check(),
        data_dir_check(data_dir),
        pairing_code_check(data_dir),
        port_check("Remote desktop port", settings.port),
        port_check("Desk port", crate::desk::DESK_DEFAULT_PORT),
    ];
    checks.extend(codec_checks());
    checks.push(log_check());
    checks
}

fn version_check() -> Check {
    Check::new(
        "App version",
        true,
        format!(
            "RustUnion {} (stream protocol v{}, desk protocol v{})",
            env!("CARGO_PKG_VERSION"),
            crate::protocol::PROTOCOL_VERSION,
            crate::desk::DESK_PROTOCOL_VERSION
        ),
    )
}

fn os_check() -> Check {
    Check::new(
        "Operating system",
        true,
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    )
}

#[cfg(windows)]
fn elevation_check() -> Check {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: `GetCurrentProcess` returns a pseudo handle that needs no cleanup;
    // `OpenProcessToken` writes an owned token handle that is closed again below; the buffer
    // passed to `GetTokenInformation` is a live `TOKEN_ELEVATION` of the given size.
    unsafe {
        let mut token = HANDLE::default();
        if let Err(error) = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) {
            return Check::new(
                "Administrator",
                false,
                format!("could not read the process token: {error}"),
            );
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        match result {
            Ok(()) if elevation.TokenIsElevated != 0 => {
                Check::new("Administrator", true, "running as administrator")
            }
            Ok(()) => Check::new(
                "Administrator",
                true,
                "running as a standard user (elevated windows and UAC prompts stay on this PC)",
            )
            .with_hint("Use \"Restart as administrator\" in Settings to control elevated windows."),
            Err(error) => Check::new(
                "Administrator",
                false,
                format!("could not read the elevation state: {error}"),
            ),
        }
    }
}

#[cfg(not(windows))]
fn elevation_check() -> Check {
    Check::new("Administrator", true, "not checked on this platform")
}

fn data_dir_check(data_dir: &Path) -> Check {
    let probe = data_dir.join(format!(
        ".selftest-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(&probe, b"ok")?;
        std::fs::remove_file(&probe)
    })();
    match result {
        Ok(()) => Check::new(
            "Data folder",
            true,
            format!("{} is writable", data_dir.display()),
        ),
        Err(error) => {
            let _ = std::fs::remove_file(&probe);
            Check::new(
                "Data folder",
                false,
                format!("{} is not writable: {error}", data_dir.display()),
            )
        }
    }
}

fn pairing_code_check(data_dir: &Path) -> Check {
    let path = crate::config::host_code_path(data_dir);
    if path.exists() {
        Check::new("Pairing code", true, format!("saved in {}", path.display()))
    } else {
        Check::new(
            "Pairing code",
            true,
            "not created yet; a new code is saved at the first host start",
        )
    }
}

fn port_check(name: &str, port: u16) -> Check {
    match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => {
            drop(listener);
            Check::new(name, true, format!("port {port} is free"))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => Check::new(
            name,
            true,
            format!("port {port} is in use (may be RustUnion itself)"),
        ),
        Err(error) => Check::new(
            name,
            false,
            format!("port {port} cannot be opened: {error}"),
        ),
    }
}

#[cfg(windows)]
fn codec_checks() -> Vec<Check> {
    use crate::winutil::system_backend;
    use kessel_video::{CodecDirection, Implementation, VideoCodec};

    let backend = match system_backend() {
        Ok(backend) => backend,
        Err(error) => {
            return vec![Check::new(
                "Video codecs",
                false,
                format!("video backend unavailable: {error}"),
            )];
        }
    };
    let caps = backend.capabilities();
    let describe = |direction: CodecDirection| -> (bool, String) {
        let entries: Vec<_> = caps
            .codecs
            .iter()
            .filter(|c| c.codec == VideoCodec::H264 && c.direction == direction)
            .collect();
        if entries.is_empty() {
            return (
                false,
                "no H.264 entry reported by the video backend".to_owned(),
            );
        }
        let mut hardware = Vec::new();
        let mut software = Vec::new();
        for entry in entries {
            match entry.implementation {
                Implementation::Hardware => hardware.push(entry.name.clone()),
                _ => software.push(entry.name.clone()),
            }
        }
        let mut parts = Vec::new();
        if !hardware.is_empty() {
            parts.push(format!("hardware: {}", hardware.join(", ")));
        }
        if !software.is_empty() {
            parts.push(format!("software: {}", software.join(", ")));
        }
        (true, parts.join("; "))
    };
    let (encode_ok, encode_detail) = describe(CodecDirection::Encode);
    let (decode_ok, decode_detail) = describe(CodecDirection::Decode);
    vec![
        Check::new("H.264 encoder", encode_ok, encode_detail),
        Check::new("H.264 decoder", decode_ok, decode_detail),
    ]
}

#[cfg(not(windows))]
fn codec_checks() -> Vec<Check> {
    vec![Check::new(
        "Video codecs",
        true,
        "not checked on this platform",
    )]
}

fn log_check() -> Check {
    let lines = crate::logbuf::recent_lines();
    let issues = lines
        .iter()
        .filter(|line| line.contains(" WARN ") || line.contains(" ERROR "))
        .count();
    Check::new(
        "Log",
        true,
        format!(
            "{} buffered log lines, {issues} warnings/errors",
            lines.len()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_check_reports_a_bound_port_as_in_use() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        let check = port_check("Test port", port);
        assert!(check.ok);
        assert!(check.detail.contains("in use"), "{}", check.detail);
        drop(listener);
        let check = port_check("Test port", port);
        assert!(check.ok);
        assert!(check.detail.contains("free"), "{}", check.detail);
    }

    #[test]
    fn data_dir_check_writes_and_removes_its_probe() {
        let dir =
            std::env::temp_dir().join(format!("rustunion-diagnostics-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let check = data_dir_check(&dir);
        assert!(check.ok, "{}", check.detail);
        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .expect("read temp dir")
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftover.is_empty(), "probe file was left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
