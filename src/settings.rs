//! Persistent settings for the RustUnion app window (sharing, viewer and startup options).
//!
//! The settings live in `settings.txt` in the per-user data directory
//! (`%LOCALAPPDATA%\RustUnion`, or `RUSTUNION_DATA_DIR`). The file is a small list of
//! `key=value` lines. Unknown keys and unreadable values are ignored, so a damaged file falls
//! back to defaults instead of blocking the app.

use std::fs;
use std::path::Path;

/// File in the data directory that stores the app settings.
pub const SETTINGS_FILE: &str = "settings.txt";

/// Frame rates offered in Settings.
pub const FPS_CHOICES: [u32; 4] = [15, 24, 30, 60];
/// Bitrates in Mbit/s offered in Settings.
pub const BITRATE_CHOICES: [u32; 5] = [2, 4, 8, 16, 32];
/// Maximum delivered sizes offered in Settings.
pub const MAX_SIZE_CHOICES: [(u32, u32); 4] =
    [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
/// Smallest port accepted in Settings.
pub const MIN_PORT: u16 = 1024;

/// Video quality presets offered in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityPreset {
    /// Adaptive bitrate with the default 30 fps, 8 Mbit/s and 1080p.
    Auto,
    /// Sharper, lower frame rate for reading text: 15 fps, 8 Mbit/s, 1080p.
    Text,
    /// Smoother motion: 60 fps, 16 Mbit/s, 1080p.
    Video,
}

impl QualityPreset {
    /// Presets in display order.
    pub const ALL: [QualityPreset; 3] = [
        QualityPreset::Auto,
        QualityPreset::Text,
        QualityPreset::Video,
    ];

    /// Short label for the preset button.
    pub fn title(self) -> &'static str {
        match self {
            QualityPreset::Auto => "Auto",
            QualityPreset::Text => "Text",
            QualityPreset::Video => "Video",
        }
    }

    /// Video settings of the preset: `(adaptive, fps, bitrate_mbps)`.
    fn values(self) -> (bool, u32, u32) {
        match self {
            QualityPreset::Auto => (true, 30, 8),
            QualityPreset::Text => (false, 15, 8),
            QualityPreset::Video => (false, 60, 16),
        }
    }
}

/// Delivered size shared by all quality presets.
const PRESET_MAX_SIZE: (u32, u32) = (1920, 1080);

/// Options chosen in the app window. Defaults are tuned for a host on a home network that
/// another PC should be able to reach right away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// TCP port the host listens on.
    pub port: u16,
    /// Target frame rate for the host.
    pub fps: u32,
    /// Target video bitrate in Mbit/s for the host.
    pub bitrate_mbps: u32,
    /// Largest delivered width for the host, in pixels.
    pub max_width: u32,
    /// Largest delivered height for the host, in pixels.
    pub max_height: u32,
    /// Listen on all networks (`0.0.0.0`) instead of loopback only for the remote desktop host.
    pub allow_lan: bool,
    /// Listen on all networks (`0.0.0.0`) instead of loopback only for mouse & keyboard
    /// sharing (`Share input` in the app). It is independent of `allow_lan`; a settings file
    /// without this key starts it equal to `allow_lan` so LAN-off installs keep desk sharing
    /// on loopback.
    pub desk_allow_lan: bool,
    /// Accept remote mouse and keyboard input on the host.
    pub remote_input: bool,
    /// Draw the mouse cursor in display captures.
    pub show_cursor: bool,
    /// Force the software H.264 encoder on the host.
    pub software_encoder: bool,
    /// Force the software H.264 decoder in the viewer.
    pub software_decoder: bool,
    /// Open the viewer window in full-screen mode.
    pub viewer_fullscreen: bool,
    /// Last display chosen for sharing (`monitor:<n>`).
    pub last_source: String,
    /// Start Share input automatically when RustUnion starts in the notification area at
    /// sign-in.
    pub desk_autostart: bool,
    /// Encrypt remote desktop and desk links with Noise (default on). When off, session data
    /// is sent unencrypted on the network.
    pub encryption: bool,
    /// Send system audio from the host and play it in the viewer during remote desktop.
    pub audio: bool,
    /// Send the sharing PC's system audio to the PC with control during desk mode.
    pub desk_audio: bool,
    /// Sync copied text both ways between the host and the viewer.
    pub clipboard: bool,
    /// Let the host lower the video bitrate briefly when the connection cannot keep up.
    pub adaptive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            port: 4252,
            fps: 30,
            bitrate_mbps: 8,
            max_width: 1920,
            max_height: 1080,
            allow_lan: true,
            desk_allow_lan: true,
            remote_input: true,
            show_cursor: true,
            software_encoder: false,
            software_decoder: false,
            viewer_fullscreen: false,
            last_source: "monitor:0".into(),
            desk_autostart: false,
            encryption: true,
            audio: true,
            desk_audio: true,
            clipboard: true,
            adaptive: true,
        }
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    if ["1", "true", "yes", "on"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
    {
        Some(true)
    } else if ["0", "false", "no", "off"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
    {
        Some(false)
    } else {
        None
    }
}

fn nearest_choice(value: u32, choices: &[u32]) -> u32 {
    let mut best = choices[0];
    let mut best_distance = i64::MAX;
    for &choice in choices {
        let distance = (i64::from(choice) - i64::from(value)).abs();
        if distance < best_distance {
            best = choice;
            best_distance = distance;
        }
    }
    best
}

fn nearest_max_size(width: u32, height: u32) -> (u32, u32) {
    let mut best = MAX_SIZE_CHOICES[0];
    let mut best_distance = f64::MAX;
    for &(choice_w, choice_h) in &MAX_SIZE_CHOICES {
        let distance = (f64::from(width) / f64::from(choice_w) - 1.0).abs()
            + (f64::from(height) / f64::from(choice_h) - 1.0).abs();
        if distance < best_distance {
            best = (choice_w, choice_h);
            best_distance = distance;
        }
    }
    best
}

fn parse_max_size(value: &str) -> Option<(u32, u32)> {
    let (width, height) = value.split_once(['x', 'X'])?;
    let width: u32 = width.trim().parse().ok()?;
    let height: u32 = height.trim().parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(nearest_max_size(width, height))
}

/// True when `value` is a display id the host accepts (`monitor:<n>`).
pub fn valid_monitor_id(value: &str) -> bool {
    value
        .strip_prefix("monitor:")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Parses settings from the `key=value` text form. Missing or invalid values keep defaults.
pub fn from_text(text: &str) -> Settings {
    let mut settings = Settings::default();
    let mut allow_lan: Option<bool> = None;
    let mut desk_allow_lan: Option<bool> = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "port" => {
                if let Ok(port) = value.parse::<u16>()
                    && port >= MIN_PORT
                {
                    settings.port = port;
                }
            }
            "fps" => {
                if let Ok(fps) = value.parse::<u32>() {
                    settings.fps = nearest_choice(fps, &FPS_CHOICES);
                }
            }
            "bitrate_mbps" => {
                if let Ok(bitrate) = value.parse::<u32>() {
                    settings.bitrate_mbps = nearest_choice(bitrate, &BITRATE_CHOICES);
                }
            }
            "max_size" => {
                if let Some((width, height)) = parse_max_size(value) {
                    settings.max_width = width;
                    settings.max_height = height;
                }
            }
            "allow_lan" => {
                if let Some(flag) = parse_bool(value) {
                    allow_lan = Some(flag);
                }
            }
            "desk_allow_lan" => {
                if let Some(flag) = parse_bool(value) {
                    desk_allow_lan = Some(flag);
                }
            }
            "remote_input" => {
                if let Some(flag) = parse_bool(value) {
                    settings.remote_input = flag;
                }
            }
            "show_cursor" => {
                if let Some(flag) = parse_bool(value) {
                    settings.show_cursor = flag;
                }
            }
            "software_encoder" => {
                if let Some(flag) = parse_bool(value) {
                    settings.software_encoder = flag;
                }
            }
            "software_decoder" => {
                if let Some(flag) = parse_bool(value) {
                    settings.software_decoder = flag;
                }
            }
            "viewer_fullscreen" => {
                if let Some(flag) = parse_bool(value) {
                    settings.viewer_fullscreen = flag;
                }
            }
            "desk_autostart" => {
                if let Some(flag) = parse_bool(value) {
                    settings.desk_autostart = flag;
                }
            }
            "encryption" => {
                if let Some(flag) = parse_bool(value) {
                    settings.encryption = flag;
                }
            }
            "audio" => {
                if let Some(flag) = parse_bool(value) {
                    settings.audio = flag;
                }
            }
            "desk_audio" => {
                if let Some(flag) = parse_bool(value) {
                    settings.desk_audio = flag;
                }
            }
            "clipboard" => {
                if let Some(flag) = parse_bool(value) {
                    settings.clipboard = flag;
                }
            }
            "adaptive" => {
                if let Some(flag) = parse_bool(value) {
                    settings.adaptive = flag;
                }
            }
            "last_source" if valid_monitor_id(value) => {
                settings.last_source = value.to_string();
            }
            _ => {}
        }
    }
    settings.allow_lan = allow_lan.unwrap_or(settings.allow_lan);
    // Older settings files have no `desk_allow_lan`: desk sharing followed `allow_lan`, so a
    // LAN-off install stays on loopback after the upgrade.
    settings.desk_allow_lan = desk_allow_lan
        .or(allow_lan)
        .unwrap_or(settings.desk_allow_lan);
    settings
}

impl Settings {
    /// Serializes the settings to the `key=value` text form.
    pub fn to_text(&self) -> String {
        let bool_text = |value: bool| if value { "1" } else { "0" };
        format!(
            "port={}\nfps={}\nbitrate_mbps={}\nmax_size={}x{}\nallow_lan={}\ndesk_allow_lan={}\nremote_input={}\nshow_cursor={}\nsoftware_encoder={}\nsoftware_decoder={}\nviewer_fullscreen={}\nlast_source={}\ndesk_autostart={}\nencryption={}\naudio={}\ndesk_audio={}\nclipboard={}\nadaptive={}\n",
            self.port,
            self.fps,
            self.bitrate_mbps,
            self.max_width,
            self.max_height,
            bool_text(self.allow_lan),
            bool_text(self.desk_allow_lan),
            bool_text(self.remote_input),
            bool_text(self.show_cursor),
            bool_text(self.software_encoder),
            bool_text(self.software_decoder),
            bool_text(self.viewer_fullscreen),
            self.last_source,
            bool_text(self.desk_autostart),
            bool_text(self.encryption),
            bool_text(self.audio),
            bool_text(self.desk_audio),
            bool_text(self.clipboard),
            bool_text(self.adaptive),
        )
    }

    /// Loads `settings.txt` from `dir`. A missing or unreadable file gives defaults.
    pub fn load(dir: &Path) -> Settings {
        match fs::read_to_string(dir.join(SETTINGS_FILE)) {
            Ok(text) => from_text(&text),
            Err(_) => Settings::default(),
        }
    }

    /// Saves `settings.txt` in `dir` atomically, creating the directory when needed.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        crate::config::write_atomic(&dir.join(SETTINGS_FILE), &self.to_text())
    }

    /// Bitrate in bits per second for the host.
    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate_mbps.saturating_mul(1_000_000)
    }

    /// Applies a quality preset to the video settings.
    pub fn apply_preset(&mut self, preset: QualityPreset) {
        let (adaptive, fps, bitrate_mbps) = preset.values();
        self.adaptive = adaptive;
        self.fps = fps;
        self.bitrate_mbps = bitrate_mbps;
        (self.max_width, self.max_height) = PRESET_MAX_SIZE;
    }

    /// The preset that matches the current video settings, if any.
    pub fn active_preset(&self) -> Option<QualityPreset> {
        QualityPreset::ALL.into_iter().find(|&preset| {
            let (adaptive, fps, bitrate_mbps) = preset.values();
            self.adaptive == adaptive
                && self.fps == fps
                && self.bitrate_mbps == bitrate_mbps
                && (self.max_width, self.max_height) == PRESET_MAX_SIZE
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rustunion-settings-{}-{label}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn defaults_are_lan_ready_and_roundtrip() {
        let defaults = Settings::default();
        assert_eq!(defaults.port, 4252);
        assert!(defaults.allow_lan);
        assert!(defaults.desk_allow_lan);
        assert!(defaults.remote_input);
        assert!(defaults.show_cursor);
        assert!(defaults.encryption);
        assert!(defaults.audio);
        assert!(defaults.desk_audio);
        assert!(defaults.clipboard);
        assert!(defaults.adaptive);
        assert!(!defaults.desk_autostart);
        assert_eq!(from_text(&defaults.to_text()), defaults);
    }

    #[test]
    fn values_roundtrip_and_unknown_keys_are_ignored() {
        let settings = Settings {
            port: 4300,
            fps: 60,
            bitrate_mbps: 16,
            max_width: 2560,
            max_height: 1440,
            allow_lan: false,
            desk_allow_lan: false,
            remote_input: false,
            show_cursor: false,
            software_encoder: true,
            software_decoder: true,
            viewer_fullscreen: true,
            last_source: "monitor:2".into(),
            desk_autostart: true,
            encryption: false,
            audio: false,
            desk_audio: false,
            clipboard: false,
            adaptive: false,
        };
        let text = format!("{}mystery=42\nnot a line\n", settings.to_text());
        assert_eq!(from_text(&text), settings);
    }

    #[test]
    fn invalid_values_fall_back_or_snap_to_choices() {
        let parsed = from_text(
            "port=80\nfps=45\nbitrate_mbps=11\nmax_size=1600x900\nallow_lan=maybe\ndesk_allow_lan=off\nremote_input=0\nlast_source=window:123\n",
        );
        assert_eq!(parsed.port, 4252);
        assert_eq!(parsed.fps, 30);
        // 11 Mbit/s is the same distance from 8 and 16; the lower choice wins.
        assert_eq!(parsed.bitrate_mbps, 8);
        assert_eq!((parsed.max_width, parsed.max_height), (1920, 1080));
        assert!(parsed.allow_lan);
        assert!(!parsed.desk_allow_lan);
        assert!(from_text("desk_allow_lan=maybe\n").desk_allow_lan);
        assert!(!parsed.remote_input);
        assert_eq!(parsed.last_source, "monitor:0");
        assert_eq!(from_text("port=65535\n").port, 65535);
        assert_eq!(from_text("port=99999\n").port, 4252);
    }

    #[test]
    fn old_settings_without_desk_lan_keep_desk_on_loopback() {
        let old_off = from_text("port=4252\nallow_lan=0\n");
        assert!(!old_off.allow_lan);
        assert!(!old_off.desk_allow_lan);
        let old_on = from_text("allow_lan=1\n");
        assert!(old_on.allow_lan);
        assert!(old_on.desk_allow_lan);
        let separate = from_text("allow_lan=0\ndesk_allow_lan=1\n");
        assert!(!separate.allow_lan);
        assert!(separate.desk_allow_lan);
        let separate_off = from_text("allow_lan=1\ndesk_allow_lan=0\n");
        assert!(separate_off.allow_lan);
        assert!(!separate_off.desk_allow_lan);
        assert!(from_text("").desk_allow_lan);
        let saved = from_text(&old_off.to_text());
        assert!(!saved.allow_lan);
        assert!(!saved.desk_allow_lan);
    }

    #[test]
    fn save_and_load_use_the_data_directory() {
        let dir = temp_dir("save");
        let _ = fs::remove_dir_all(&dir);
        let settings = Settings {
            port: 5000,
            viewer_fullscreen: true,
            ..Settings::default()
        };
        settings.save(&dir).unwrap();
        assert!(dir.join(SETTINGS_FILE).exists());
        assert_eq!(Settings::load(&dir), settings);
        let changed = Settings {
            fps: 60,
            encryption: false,
            ..settings.clone()
        };
        changed.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), changed);
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![SETTINGS_FILE.to_string()]);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(Settings::load(&dir), Settings::default());
    }

    #[test]
    fn old_files_without_new_keys_keep_new_defaults() {
        let parsed = from_text("port=4252\nfps=30\nbitrate_mbps=8\nmax_size=1920x1080\n");
        assert!(parsed.audio);
        assert!(parsed.encryption);
        assert!(parsed.desk_audio);
        assert!(parsed.clipboard);
        assert!(parsed.adaptive);
        assert!(!parsed.desk_autostart);
        let custom = from_text("desk_autostart=on\naudio=off\nclipboard=0\nadaptive=no\n");
        assert!(custom.desk_autostart);
        assert!(!custom.audio);
        assert!(!custom.clipboard);
        assert!(!from_text("desk_audio=off\n").desk_audio);
        assert!(from_text("desk_audio=maybe\n").desk_audio);
        assert!(!from_text("desk_audio=0\n").desk_audio);
        assert!(!from_text("encryption=off\n").encryption);
        assert!(from_text("encryption=maybe\n").encryption);
        assert!(!from_text("encryption=0\n").encryption);
        assert!(!custom.adaptive);
    }

    #[test]
    fn quality_presets_set_video_fields_and_detect_the_active_one() {
        let mut settings = Settings::default();
        assert_eq!(settings.active_preset(), Some(QualityPreset::Auto));
        settings.apply_preset(QualityPreset::Text);
        assert_eq!(settings.fps, 15);
        assert_eq!(settings.bitrate_mbps, 8);
        assert!(!settings.adaptive);
        assert_eq!((settings.max_width, settings.max_height), (1920, 1080));
        assert_eq!(settings.active_preset(), Some(QualityPreset::Text));
        settings.apply_preset(QualityPreset::Video);
        assert_eq!(settings.fps, 60);
        assert_eq!(settings.bitrate_mbps, 16);
        assert!(!settings.adaptive);
        assert_eq!(settings.active_preset(), Some(QualityPreset::Video));
        settings.apply_preset(QualityPreset::Auto);
        assert!(settings.adaptive);
        assert_eq!(settings.fps, 30);
        assert_eq!(settings.bitrate_mbps, 8);
        assert_eq!(settings.active_preset(), Some(QualityPreset::Auto));
        settings.max_width = 2560;
        settings.max_height = 1440;
        assert_eq!(settings.active_preset(), None);
    }
}
