# Changelog

All notable changes to RustUnion are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-29

First release of RustUnion as a standalone Windows remote desktop app.

### Added

- **Host:** stream a display or a single window from Windows Graphics Capture, H.264-encoded
  through Media Foundation (`kessel-video`, hardware MFT preferred, `--software` fallback).
  Options for bind address, port, frame rate, bitrate, max size, cursor, view-only mode,
  input recording, `--once`, `--hidden` and a fixed `--code`.
- **Viewer:** `winit` + `softbuffer` window with letterboxed scaling, a dimmed last frame and
  amber bar while disconnected, retry status in the title bar, and automatic reconnect with
  backoff (0.25, 0.5, 1, 2, 4, then 5 seconds). Headless decoding with `--headless`,
  `--exit-after-frames`, `--timeout`, `--reconnect` and `--snapshot FILE.png`.
- **Remote input:** mouse movement, five buttons, wheel and horizontal wheel, keyboard scan
  codes including extended keys and auto-repeat, drag clamping at the video edge, held-key
  release on focus loss, disconnect and timeout, and `--record-input FILE` for diagnostics.
- **Encryption and pairing:** Noise `NNpsk0_25519_ChaChaPoly_BLAKE2s` over TCP (default port
  4252) keyed by a 120-bit pairing code. The host saves `host-code.txt`; the viewer saves its
  last address and code in `viewer.txt` under `%LOCALAPPDATA%\RustUnion`.
- **Settings window:** custom-drawn dark GDI window matching the viewer palette (logical
  520×300, DPI-scaled) with the **Start host with Windows** switch card, amber toggle,
  aligned info rows showing the actual or remembered host options and `host-code.txt`, inline
  error text, and a Close button. Opens from `rustunion settings`, `rustunion` with no
  arguments, or `Ctrl+Alt+S` in the viewer. Mouse and keyboard control: Tab, Space/Enter, Esc;
  auto-repeat ignored; focus ring shown only while the window is active.
- **Autostart with Windows:** per-user `Run` entry `RustUnionHost` with default command
  `"<path>\rustunion.exe" host --bind 0.0.0.0 --hidden` (no console or tray icon), custom
  `host` options preserved across off/on in `autostart-args.txt`, StartupApproved handling,
  moved-executable path refresh, and the matching `autostart status|on|off` CLI.
- **Other CLI tools:** `list` for capture sources, `demo` for an animated loopback test window
  titled `RustUnion Demo`.
- English README, full user guide in `docs/guide.md`, and `AGENTS.md` for contributors and AI
  coding agents. The release zip contains `rustunion.exe`, `README.md`, `LICENSE`,
  `CHANGELOG.md` and `docs/guide.md`.

### Changed

- Renamed the app from `deskunion-window` (DeskUnion Remote) to RustUnion: binary and package
  `rustunion`, window titles `RustUnion — ...`, data folder `%LOCALAPPDATA%\RustUnion`,
  environment overrides `RUSTUNION_DATA_DIR`, `RUSTUNION_AUTOSTART_KEY` and
  `RUSTUNION_AUTOSTART_APPROVED_KEY`, and login value `RustUnionHost`.

### Security

- All stream, input and keepalive messages are encrypted and authenticated after the pairing
  code handshake; a wrong code is rejected without stopping the host.
- The pairing code and viewer profile are stored in plain text in the per-user profile folder.
  Anyone who can read them can connect while the host runs. There is no rate limit on the
  listening host; keep port 4252 on a trusted LAN and do not expose it to the internet.
- Remote input stops at Windows UIPI for elevated windows; run the host elevated if needed.
  `Ctrl+Alt+Del` cannot be sent.

### Notes

- Verified on one Windows 11 PC over loopback: 58 unit tests, clippy with `-D warnings`,
  release build, an encrypted loopback stream with decoded frames and a PNG snapshot,
  settings window interaction with synthetic mouse and keyboard messages using private
  registry keys at 150% display scaling, and the autostart switch with private Run keys.
- Not verified yet: two separate Windows PCs over a real LAN/firewall, hardware H.264 decoding
  in the viewer, real physical input injection into the host desktop, a real Windows login
  with autostart, the `Ctrl+Alt+S` chord from a physical keyboard, DPI scaling above 150%,
  and older Windows 10/11 DWM builds. The custom-drawn settings controls are not exposed to
  screen readers and do not follow Windows high-contrast or text-size settings.
- The settings window keeps its error footer on one line with ellipsis; very long registry
  error messages are shortened instead of wrapping into the Close button.
