# RustUnion

**RustUnion** is a standalone Windows remote desktop app written in Rust. It streams a window
or a whole display from one Windows PC to another, lets the viewer control the host with its
own mouse and keyboard, and reconnects by itself when the host restarts or the network drops.
Everything is in one `rustunion.exe`: capture, H.264 encoding and decoding, encryption,
pairing, the viewer window, input injection, the settings window and Windows autostart.

> **Status:** 0.1.0, tested on one Windows 11 PC over loopback. A session between two separate
> PCs, real physical input injection and a real Windows login with autostart have not been
> verified yet. See [Verification](#verification).

## Features

- **Stream a display or a window** from Windows Graphics Capture, encoded to H.264 through
  Media Foundation (`kessel-video`; hardware encoder preferred, `--software` fallback).
- **View and control** from another PC with a `winit` + `softbuffer` viewer window: scaled
  frames with the aspect ratio kept, mouse and keyboard forwarding, wheel, extended keys,
  window dragging and drag clamping at the video edge.
- **Encrypted connection:** Noise `NNpsk0_25519_ChaChaPoly_BLAKE2s` over TCP (default port
  4252), authenticated by a 120-bit pairing code. The host keeps its code in `host-code.txt`
  and the viewer remembers the last address and code.
- **Reconnects on its own:** when the host is off or the connection drops, the viewer keeps
  the last frame dimmed, shows the retry state in the title bar and reconnects with backoff.
- **Safe input release:** held keys and buttons are released when the viewer loses focus, the
  session ends or the peer goes silent. `--record-input FILE` logs input instead of injecting
  it.
- **In-app settings window:** a dark, custom-drawn window matching the viewer (amber accent,
  switch card, aligned info rows, inline errors). Turn **Start host with Windows** on or off
  without opening Windows Settings. Press `Ctrl+Alt+S` in the viewer, or run `rustunion`
  with no arguments.
- **Autostart with Windows:** starts `rustunion.exe host --bind 0.0.0.0 --hidden` at login
  with no console window or tray icon. Custom host options are kept across off/on.
- **CLI for scripts:** `list`, `host`, `view`, `demo`, `settings` and `autostart status|on|off`.

## Download and install

1. Download `rustunion.exe` (or the zip with docs) from the
   [latest release](https://github.com/cronner/RustUnion/releases/latest).
2. Put `rustunion.exe` in any folder. There is no installer and no runtime to install.
3. Requirements: Windows 10 version 1903 or newer (Windows 11 recommended). On Windows N
   editions, install the Media Feature Pack for H.264.
4. On the host PC, allow TCP port 4252 (or your `--port`) on private networks when Windows
   Defender Firewall asks.

## Quick start

### Try it on one PC (loopback)

```sh
# Terminal 1: an animated test window titled "RustUnion Demo" (Esc closes it)
.\rustunion.exe demo

# Terminal 2: share that window (or omit --window to share the primary display)
.\rustunion.exe host --window "RustUnion Demo"

# Terminal 3: open the viewer and enter the pairing code printed by the host
.\rustunion.exe view 127.0.0.1:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
```

The next time, `.\rustunion.exe view` alone reuses the saved address and code.

### Between two PCs

1. On the PC whose screen you want to share (the **host**):

   ```sh
   .\rustunion.exe host --bind 0.0.0.0
   ```

   The host prints its pairing code. Without `--window` or `--id` it shares the primary
   display. Use `--window "Notepad"` or `list` to pick a window or display.
2. On the other PC (the **viewer**):

   ```sh
   .\rustunion.exe view 192.168.1.20:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
   ```

   Use the host's LAN address. The viewer dials the host; only the host needs the firewall
   port open. Both PCs must reach each other on the LAN (no NAT traversal).

In the viewer, `Ctrl+Alt+Q` closes the window and releases remote input; `Esc` is sent to the
remote PC as a normal key. `--fullscreen` opens the viewer borderless full screen and
`--no-reconnect` exits on disconnect instead of retrying.

### Start the host with Windows

Open the settings window from the viewer with `Ctrl+Alt+S`, or run:

```sh
.\rustunion.exe settings
```

Turn on **Start host with Windows**. Changes apply at once. The info rows show the host
options that apply at login (or that will apply when switched on) and the pairing-code file.
From the command line:

```sh
.\rustunion.exe autostart status
.\rustunion.exe autostart on -- --port 4300 --fps 60 --no-input
.\rustunion.exe autostart off
```

The login entry is `RustUnionHost` under the current user's `Run` key; no administrator rights
are needed. To stop a hidden host, turn the switch off and end `rustunion.exe` in Task Manager
(or sign out).

## Commands

| Command | Purpose |
| --- | --- |
| `rustunion` / `rustunion settings` | Open the settings window |
| `rustunion list` | List displays and visible windows with source ids |
| `rustunion host [OPTIONS]` | Share a display (default) or window and accept remote input |
| `rustunion view [HOST:PORT] [OPTIONS]` | Connect, view and control a host; retries automatically |
| `rustunion demo [--size WxH] [--fps N]` | Open an animated test window for loopback checks |
| `rustunion autostart [status\|on\|off] [-- HOST OPTIONS]` | Show or change the login entry |

Common host options: `--bind 0.0.0.0`, `--port 4252`, `--fps 30`, `--bitrate-mbps 8`,
`--max-size 1920x1080`, `--no-cursor`, `--no-input`, `--software`, `--once`, `--hidden`,
`--code CODE`. Common viewer options: `--code CODE`, `--headless`, `--exit-after-frames N`,
`--snapshot FILE.png`, `--reconnect`/`--no-reconnect`, `--fullscreen`, `--software`,
`--timeout SECONDS`.

See [docs/guide.md](docs/guide.md) for every option, how the protocol works, saved files,
security limits and verification details.

## Build from source

Requirements: Rust stable with the MSVC toolchain and Windows 10/11 SDK (Rust 1.88 or newer,
edition 2024).

```sh
cargo build --release
.\target\release\rustunion.exe --help
```

Checks used for changes:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Build the release profile for real-time frame rates; a debug build is much slower in the
pixel conversion path.

## Verification

Checked on the development PC (Windows 11, one machine, loopback, release build):

- `cargo test` — 58 unit tests: pairing, protocol, chunking, Noise handshake over loopback
  TCP, snapshot writing, retry timing, viewer titles/shortcuts, input queue, scan-code
  mapping, pointer clamping, record mode logging and release, autostart command quoting and
  private-key registry round trips, custom options across off/on, the sign-in options shown
  in settings, and the frame gate.
- `cargo clippy --all-targets -- -D warnings` and release build pass.
- Encrypted loopback stream: host streams the `RustUnion Demo` window at 570×360 @ 30 fps
  with the hardware encoder; headless viewer decodes 30 frames (0 decode errors) and writes
  a PNG snapshot.
- Settings window at 150% display scaling with private registry keys: off, on,
  custom-options and error states checked with synthetic window messages and screenshots;
  changes wrote only the private `Run` key.

Full verification details and limits are in [docs/guide.md](docs/guide.md#verification-status).

Not verified:

- A session between two physically separate Windows PCs over a real LAN and firewall.
- Hardware H.264 decoding in the viewer (the development PC used software decoding).
- Real physical mouse and keyboard injection into the host desktop (input mapping, record
  mode and release-on-reset are covered by unit tests only).
- A real Windows login/logout with autostart on, and the `Ctrl+Alt+S` chord from a physical
  keyboard.
- DPI scaling above 150%, older Windows 10/11 title-bar theming, and the Windows N editions
  without the Media Feature Pack.
- Screen-reader access to the custom-drawn settings controls, Windows high-contrast themes
  and the Windows text-size setting.

## Security and limits

- Anyone with the pairing code can view and control the host while it runs. Share it over a
  trusted channel. It is saved in plain text under `%LOCALAPPDATA%\RustUnion`; delete
  `host-code.txt` and `viewer.txt` to reset them.
- The host serves one viewer at a time and has no connection-attempt rate limit. Keep port
  4252 on a trusted LAN and do not expose it to the internet. There is no NAT traversal.
- Video and input only: no audio, clipboard, file transfer or cross-PC window move.
- Elevated windows ignore synthetic input from a non-elevated host (Windows UIPI). Run the
  host elevated if you need to control them. `Ctrl+Alt+Del` cannot be sent.
- Window capture includes the window frame and title bar; a client-area crop is future work.
- A static window produces only an initial frame until its content changes.

## Credits and license

RustUnion is licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).

RustUnion began as the standalone `deskunion-window` crate in
[DeskUnion](https://github.com/luminusOS/deskunion), which is a hard fork of
[lan-mouse](https://github.com/feschber/lan-mouse) by Ferdinand Schober. It uses
[`kessel-video`](https://crates.io/crates/kessel-video) (Windows Graphics Capture and Media
Foundation H.264), [`snow`](https://crates.io/crates/snow) (Noise), [`winit`](https://crates.io/crates/winit)
and [`softbuffer`](https://crates.io/crates/softbuffer) (viewer window), and the
[`windows`](https://crates.io/crates/windows) crate for Win32 APIs. All dependencies are
compatible with GPL-3.0-or-later.
