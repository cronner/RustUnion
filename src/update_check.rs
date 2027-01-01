//! Update check against the latest GitHub release of RustUnion.
//!
//! The check only asks the GitHub API for the newest release tag and page URL. It never
//! downloads or installs anything. JSON parsing and version comparison are pure and tested on
//! every platform; the HTTPS request uses WinHTTP and exists on Windows only.

use std::time::Duration;

/// Address of the latest release API endpoint.
#[cfg(windows)]
const LATEST_RELEASE_URL: &str = "/repos/cronner/RustUnion/releases/latest";
/// Fallback release page when the API response has no usable `html_url`.
const FALLBACK_RELEASE_URL: &str = "https://github.com/cronner/RustUnion/releases";
/// Largest API response accepted (GitHub's release JSON is a few KiB).
#[cfg(windows)]
const MAX_RESPONSE_BYTES: usize = 512 * 1024;
/// Largest release tag accepted, in bytes.
const MAX_VERSION_LEN: usize = 64;

/// The newest release published on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Version without a leading `v`, for example `2027.1.4`.
    pub version: String,
    /// Release page URL on GitHub.
    pub url: String,
}

/// Result of checking whether a newer release exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// The running version is the newest release (or newer).
    UpToDate,
    /// A newer release exists.
    Newer {
        /// Version of the newer release.
        version: String,
        /// Release page URL.
        url: String,
    },
    /// The check could not complete (offline, timeout, HTTP error).
    Failed(String),
}

/// Version of the running program.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Parses a GitHub `releases/latest` JSON response into its tag and page URL.
pub fn parse_latest_release(json: &str) -> Result<ReleaseInfo, String> {
    let tag = find_json_string(json, "tag_name")
        .ok_or_else(|| "release response has no tag_name".to_owned())?;
    let version = normalize_version(&tag);
    if version.is_empty() || version.len() > MAX_VERSION_LEN {
        return Err("release tag_name is empty or too long".into());
    }
    let url = match find_json_string(json, "html_url") {
        Some(url) if valid_release_url(&url) => url,
        _ => FALLBACK_RELEASE_URL.to_owned(),
    };
    Ok(ReleaseInfo { version, url })
}

/// Strips whitespace and a leading `v` from a release tag.
fn normalize_version(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).trim().to_owned()
}

/// True when `url` is an HTTPS page under the RustUnion GitHub repository.
fn valid_release_url(url: &str) -> bool {
    let prefix = "https://github.com/cronner/RustUnion/";
    url.len() <= 512
        && url
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        && !url.contains([' ', '\n', '\r', '\t'])
}

/// Compares two version strings numerically, segment by segment.
///
/// Leading `v` is ignored and missing trailing segments count as zero, so `2027.1` equals
/// `2027.1.0` and `2027.1.10` is newer than `2027.1.9`. A pre-release suffix (`-beta.1` or
/// `+build`) is ignored. Strings with no numeric segment are never newer.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let Some(latest_parts) = version_parts(latest) else {
        return false;
    };
    let Some(current_parts) = version_parts(current) else {
        return false;
    };
    let length = latest_parts.len().max(current_parts.len());
    for index in 0..length {
        let left = latest_parts.get(index).copied().unwrap_or(0);
        let right = current_parts.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

/// Numeric segments of a dotted version, without pre-release or build metadata.
fn version_parts(version: &str) -> Option<Vec<u64>> {
    let trimmed = normalize_version(version);
    let core = trimmed.split(['-', '+']).next().unwrap_or_default().trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for segment in core.split('.') {
        if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(segment.parse::<u64>().ok()?);
    }
    Some(parts)
}

/// Checks the GitHub API for the newest release and compares it with `current`.
pub fn check_status(current: &str, timeout: Duration) -> UpdateStatus {
    match check_for_update(timeout) {
        Ok(release) => {
            if is_newer(&release.version, current) {
                UpdateStatus::Newer {
                    version: release.version,
                    url: release.url,
                }
            } else {
                UpdateStatus::UpToDate
            }
        }
        Err(error) => UpdateStatus::Failed(error),
    }
}

/// Requests the latest release from GitHub. Never downloads the release itself.
#[cfg(windows)]
pub fn check_for_update(timeout: Duration) -> Result<ReleaseInfo, String> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    let timeout_ms = i32::try_from(timeout.as_millis())
        .unwrap_or(60_000)
        .clamp(1_000, 60_000);
    let user_agent = format!("RustUnion/{}", current_version());
    let agent_wide = wide_nul(&user_agent);

    // SAFETY: `agent_wide` is a NUL-terminated UTF-16 string that outlives the call. The
    // returned handle is null on failure and is owned by `Session` afterwards.
    let session = unsafe {
        let automatic = WinHttpOpen(
            PCWSTR(agent_wide.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if !automatic.is_null() {
            automatic
        } else {
            WinHttpOpen(
                PCWSTR(agent_wide.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        }
    };
    if session.is_null() {
        return Err("could not start WinHTTP".into());
    }
    let session = WinHttpHandle(session);

    // SAFETY: `session` is a valid WinHTTP session handle; the timeouts are plain integers.
    let timeout_result =
        unsafe { WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms) };
    if let Err(error) = timeout_result {
        return Err(format!("could not set update-check timeout: {error}"));
    }

    let host_wide = wide_nul("api.github.com");
    // SAFETY: `session` is valid and `host_wide` is NUL-terminated; port 443 is HTTPS.
    let connection = unsafe { WinHttpConnect(session.0, PCWSTR(host_wide.as_ptr()), 443, 0) };
    if connection.is_null() {
        return Err("could not connect to api.github.com".into());
    }
    let connection = WinHttpHandle(connection);

    let verb_wide = wide_nul("GET");
    let path_wide = wide_nul(LATEST_RELEASE_URL);
    // SAFETY: handles and strings are valid for the duration of the call. `accept_types` is
    // null, which asks for any response type.
    let request = unsafe {
        WinHttpOpenRequest(
            connection.0,
            PCWSTR(verb_wide.as_ptr()),
            PCWSTR(path_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if request.is_null() {
        return Err("could not create update-check request".into());
    }
    let request = WinHttpHandle(request);

    let headers = format!(
        "Accept: application/vnd.github+json\r\nUser-Agent: {user_agent}\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
    );
    let headers_wide: Vec<u16> = headers.encode_utf16().collect();
    // SAFETY: `request` is valid, the header slice is initialized UTF-16, and there is no
    // request body.
    if let Err(error) = unsafe { WinHttpSendRequest(request.0, Some(&headers_wide), None, 0, 0, 0) }
    {
        return Err(format!("could not send update check: {error}"));
    }
    // SAFETY: `request` is a valid request handle and no context is needed.
    if let Err(error) = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) } {
        return Err(format!("could not read update response: {error}"));
    }

    let mut status: u32 = 0;
    let mut status_len = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: `request` is valid, the output buffer is a `u32` of the given length, and no
    // header name is used for the numeric status query.
    let status_result = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut status_len,
            std::ptr::null_mut(),
        )
    };
    if let Err(error) = status_result {
        return Err(format!("could not read update status: {error}"));
    }
    if status != 200 {
        return Err(format!("GitHub answered with HTTP {status}"));
    }

    let mut body = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let mut read: u32 = 0;
        // SAFETY: `request` is valid and `buffer` is writable for its full length.
        if let Err(error) = unsafe {
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                u32::try_from(buffer.len()).unwrap_or(8192),
                &mut read,
            )
        } {
            return Err(format!("could not read update response body: {error}"));
        }
        if read == 0 {
            break;
        }
        let read = usize::try_from(read).unwrap_or(0);
        if body.len() + read > MAX_RESPONSE_BYTES {
            return Err("update response is too large".into());
        }
        body.extend_from_slice(&buffer[..read.min(buffer.len())]);
    }
    let text = String::from_utf8_lossy(&body);
    parse_latest_release(&text)
}

/// Update check is only implemented on Windows.
#[cfg(not(windows))]
pub fn check_for_update(_timeout: Duration) -> Result<ReleaseInfo, String> {
    Err("update check is only available on Windows".into())
}

/// Owns a WinHTTP handle and closes it on drop.
#[cfg(windows)]
struct WinHttpHandle(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle was created by WinHTTP and is closed exactly once here.
            let _ = unsafe { windows::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0) };
        }
    }
}

#[cfg(windows)]
fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Finds a top-level-looking string field `"key": "value"` and decodes JSON escapes.
fn find_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let bytes = json.as_bytes();
    let mut search_from = 0usize;
    while let Some(offset) = json[search_from..].find(&needle) {
        let mut index = search_from + offset + needle.len();
        // Skip whitespace and the colon between the key and the value.
        let mut cursor = index;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b':' {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len() && bytes[cursor] == b'"' {
                index = cursor + 1;
                return parse_json_string(json, index);
            }
        }
        search_from = search_from + offset + needle.len();
        if search_from >= json.len() {
            break;
        }
    }
    None
}

/// Decodes a JSON string starting just after its opening quote.
fn parse_json_string(json: &str, start: usize) -> Option<String> {
    let mut result = String::new();
    let mut chars = json[start..].char_indices();
    while let Some((offset, ch)) = chars.next() {
        match ch {
            '"' => return Some(result),
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    '"' => result.push('"'),
                    '\\' => result.push('\\'),
                    '/' => result.push('/'),
                    'b' => result.push('\u{0008}'),
                    'f' => result.push('\u{000C}'),
                    'n' => result.push('\n'),
                    'r' => result.push('\r'),
                    't' => result.push('\t'),
                    'u' => {
                        let first = read_hex4(&mut chars)?;
                        if (0xD800..=0xDBFF).contains(&first) {
                            // A high surrogate needs a following low surrogate.
                            let mut lookahead = chars.clone();
                            if lookahead.next().map(|(_, c)| c) == Some('\\')
                                && lookahead.next().map(|(_, c)| c) == Some('u')
                            {
                                let second = read_hex4(&mut lookahead)?;
                                if (0xDC00..=0xDFFF).contains(&second) {
                                    chars = lookahead;
                                    let code = 0x10000
                                        + ((u32::from(first) - 0xD800) << 10)
                                        + (u32::from(second) - 0xDC00);
                                    result.push(char::from_u32(code)?);
                                    continue;
                                }
                            }
                            result.push(char::REPLACEMENT_CHARACTER);
                        } else if (0xDC00..=0xDFFF).contains(&first) {
                            result.push(char::REPLACEMENT_CHARACTER);
                        } else {
                            result.push(char::from_u32(u32::from(first))?);
                        }
                    }
                    other => result.push(other),
                }
                let _ = offset;
            }
            c if (c as u32) < 0x20 => return None,
            c => result.push(c),
        }
    }
    None
}

/// Reads four hexadecimal digits for a `\u` escape.
fn read_hex4(chars: &mut std::str::CharIndices<'_>) -> Option<u16> {
    let mut value: u16 = 0;
    for _ in 0..4 {
        let (_, digit) = chars.next()?;
        value = value.checked_mul(16)? + digit.to_digit(16)? as u16;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "url": "https://api.github.com/repos/cronner/RustUnion/releases/1",
        "html_url": "https://github.com/cronner/RustUnion/releases/tag/2027.1.4",
        "tag_name": "v2027.1.4",
        "name": "RustUnion 2027.1.4 \"Remote\"\nrelease",
        "draft": false
    }"#;

    #[test]
    fn parses_tag_and_release_url() {
        let release = parse_latest_release(SAMPLE).expect("sample parses");
        assert_eq!(release.version, "2027.1.4");
        assert_eq!(
            release.url,
            "https://github.com/cronner/RustUnion/releases/tag/2027.1.4"
        );
    }

    #[test]
    fn decodes_json_escapes() {
        let json = r#"{"tag_name": "2027.1.4", "html_url": "https://github.com/cronner/RustUnion/releases/tag/2027.1.4", "name": "a\"b\\c\/d\u00e5\ud83c\udf89"}"#;
        let release = parse_latest_release(json).expect("escaped json parses");
        assert_eq!(release.version, "2027.1.4");
        assert_eq!(
            find_json_string(json, "name").as_deref(),
            Some("a\"b\\c/då🎉")
        );
    }

    #[test]
    fn missing_tag_or_bad_url_is_handled() {
        assert!(parse_latest_release("{}").is_err());
        assert!(parse_latest_release(r#"{"tag_name": ""}"#).is_err());
        assert!(parse_latest_release(r#"{"tag_name": "v"}"#).is_err());
        let release = parse_latest_release(
            r#"{"tag_name": "2027.2.0", "html_url": "https://evil.example/"}"#,
        )
        .expect("tag still parses");
        assert_eq!(release.version, "2027.2.0");
        assert_eq!(release.url, FALLBACK_RELEASE_URL);
    }

    #[test]
    fn version_compare_is_numeric() {
        assert!(is_newer("2027.1.4", "2027.1.3"));
        assert!(is_newer("v2027.1.10", "2027.1.9"));
        assert!(is_newer("2027.2", "2027.1.99"));
        assert!(is_newer("2027.1.4", "2027.1"));
        assert!(!is_newer("2027.1.3", "2027.1.3"));
        assert!(!is_newer("2027.1.2", "2027.1.3"));
        assert!(!is_newer("2027.1.3-beta.1", "2027.1.3"));
        assert!(!is_newer("not-a-version", "2027.1.3"));
        assert!(!is_newer("2027.1.3", "garbage"));
        assert_eq!(normalize_version(" V2027.1.4 "), "2027.1.4");
    }

    #[test]
    fn status_reports_newer_and_up_to_date() {
        // Exercise the decision helper directly without touching the network.
        let release = ReleaseInfo {
            version: "9999.1.0".into(),
            url: "https://github.com/cronner/RustUnion/releases/latest".into(),
        };
        let current = current_version();
        assert!(is_newer(&release.version, current));
        assert!(!is_newer(current, current));
        match UpdateStatus::Failed("offline".into()) {
            UpdateStatus::Failed(message) => assert_eq!(message, "offline"),
            _ => panic!("wrong variant"),
        }
    }
}
