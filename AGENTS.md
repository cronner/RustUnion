# AGENTS.md

Guide for AI coding agents (and humans) working on RustUnion.

## Project in one paragraph

RustUnion is a standalone Windows remote desktop app written in Rust. One `rustunion.exe`
contains both sides: `host` captures a window or display with Windows Graphics Capture,
H.264-encodes it through Media Foundation (`kessel-video`), serves an encrypted TCP stream
(default port 4252) and injects remote mouse/keyboard input with `SendInput`; `view` decodes
and shows the stream in a `winit` + `softbuffer` window (or headless) and forwards local input.
It reconnects by itself after a host restart or network drop. The same binary opens a
custom-drawn dark settings window (`settings`, no arguments, or `Ctrl+Alt+S` in the viewer)
with the **Start host with Windows** switch. There are no other crates or services.

RustUnion is licensed GPL-3.0-or-later (see `LICENSE`). It began as the standalone
`deskunion-window` crate in [DeskUnion](https://github.com/luminusOS/deskunion).

## Quick facts

| Item | Value |
| --- | --- |
| Target | Windows 10 version 1903+ / Windows 11, x64 |
| Toolchain | Rust stable, MSVC, edition 2024, minimum Rust 1.88 (`rust-version`) |
| Binary | `target/release/rustunion.exe` (package and lib `rustunion`) |
| Version | `Cargo.toml` (`0.1.0`); tags are `vX.Y.Z` |
| Transport | Noise `NNpsk0` encrypted TCP, default port `4252` |
| Saved data | `%LOCALAPPDATA%\RustUnion` (override: `RUSTUNION_DATA_DIR`) |
| Autostart | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `RustUnionHost` |
| Test overrides | `RUSTUNION_AUTOSTART_KEY`, `RUSTUNION_AUTOSTART_APPROVED_KEY` |
| Settings window | Class `RustUnionSettings`, title `RustUnion — Settings` |

## Build and check

Run from the repository root in Git Bash on Windows:

```sh
export PATH="/c/Users/cronner/.cargo/bin:$PATH"   # only if cargo is not on PATH
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
./target/release/rustunion.exe --help
```

- Unit tests cover transport-independent modules on every platform; capture, input, viewer,
  autostart and settings UI compile and run on Windows only.
- Keep `cargo clippy --all-targets -- -D warnings` clean. Every `unsafe` block needs a
  targeted `// SAFETY:` comment; never add a module-wide `undocumented_unsafe_blocks` allow.
- Do not add dependencies unless they are needed; update the dependency list in
  `docs/guide.md` and `CHANGELOG.md` when you do.

## Repository layout

| Path | Contents |
| --- | --- |
| `src/main.rs` | Clap CLI (`list`, `host`, `view`, `demo`, `settings`, `autostart`); no arguments opens settings |
| `src/lib.rs` | Module exports; non-Windows modules compile everywhere, Windows modules behind `cfg(windows)` |
| `src/config.rs` | Data directory, saved `host-code.txt` and `viewer.txt` |
| `src/pairing.rs` | 120-bit pairing code generate/normalize/display and key derivation |
| `src/protocol.rs` | Wire messages, chunking, reassembly, frame gate, keepalive timing |
| `src/secure.rs` | Noise handshake and encrypted transport over TCP |
| `src/snapshot.rs` | PNG snapshot writer |
| `src/demo.rs` | Animated `RustUnion Demo` test window |
| `src/host.rs` | Source selection (`list`), capture, encode, input injection, host session loop |
| `src/input.rs` | Viewer mouse/keyboard mapping, input queue, release-on-reset, `--record-input` |
| `src/viewer.rs` | Viewer window (winit + softbuffer), reconnect loop, titles, shortcut chord |
| `src/settings_ui.rs` | Custom GDI settings window: layout, painting, mouse/keyboard, DWM dark frame |
| `src/autostart.rs` | `Run` entry, `StartupApproved` low bit, `autostart-args.txt`, moved-path reconcile, registry helpers |
| `src/winutil.rs` | `FreeConsole()` helper for `host --hidden` |
| `docs/guide.md` | Full user guide, protocol details, options, security and verification status |

## Architecture and invariants

- **One standalone binary.** No dependency on DeskUnion, GTK, a service, or another local
  crate. Keep new code inside this repo.
- **Transport:** one TCP connection at a time. Before stream data, both sides run Noise
  `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s` with a 32-byte key derived from the pairing code.
  H.264 access units are chunked at 60,000 bytes. Bump the protocol version when wire
  messages or serialization change.
- **Backpressure:** the host has a bounded four-frame queue; when full, whole frames drop and
  a fresh IDR is requested (`FrameGate`). The viewer can request a keyframe when decoding
  fails. Never deliver a frame whose reference chain was dropped.
- **Keepalive:** both sides send `KeepAlive` every 2 seconds and time out after 8 seconds of
  silence. The windowed viewer retries forever with 0.25, 0.5, 1, 2, 4, then 5 second delays;
  headless mode is one-shot unless `--reconnect` is given.
- **Input safety:** the host releases every held key and mouse button when a session ends, the
  viewer loses focus (`InputReset`) or the peer goes silent. Pointer drags clamp to the video
  edge and always send the release. `Ctrl+Alt+Del` is never sent. `--record-input FILE` logs
  events instead of injecting them.
- **Autostart:** `autostart::prepare_host_args` adds `--bind 0.0.0.0` and `--hidden` unless
  present. Turning the switch off remembers custom `host` options in `autostart-args.txt` and
  turning it on applies them again with the current executable path. `enable` clears the
  `StartupApproved` value so the in-app switch wins over Task Manager's Startup tab.
  `reconcile` rewrites a moved executable path only for our own entry (same exe name) and
  never creates an entry or touches foreign values.
- **Settings window:** custom GDI, not native controls. Logical client 520×300 at 96 DPI,
  scaled uniformly with the window DPI (`Layout::px`); dark palette `#141C26` background and
  `#F59E0B` amber accent. Click targets are the whole switch card and the Close button; Tab
  moves focus, Space/Enter activates, Esc closes, auto-repeat is ignored, and the amber focus
  ring is drawn only while the window has focus. The info row comes from
  `autostart::signin_args()`, never a hardcoded command string, and switches its label between
  `At sign-in:` and `When turned on:`. Long values and errors use `DT_END_ELLIPSIS` on one line.
  Keep the value column shared between both info rows. Custom controls have no UI Automation
  names/roles and ignore high-contrast/text-size settings; do not regress keyboard control.
- **Data files:** `host-code.txt` and `viewer.txt` are plain text under the data folder; keep
  the env override working for tests and portable use.

## Testing rules

- Do not move the developer PC's real mouse or keyboard in tests. Use protocol-level test
  clients, `--record-input`, or synthetic window messages (`PostMessage`/`SendMessage`) at
  scaled coordinates.
- Registry tests must use private key paths via `RUSTUNION_AUTOSTART_KEY` and
  `RUSTUNION_AUTOSTART_APPROVED_KEY` (unit tests or runtime). Never write to the real `Run`
  value in tests; check at the end that the private keys were deleted and the real key is
  untouched.
- Settings UI runtime checks: launch `rustunion settings` with the private env vars set,
  find the window by PID and class `RustUnionSettings`, scale logical coordinates by the
  actual client width/520, and clean up processes and temp data dirs afterwards.
- Record what was actually exercised in `docs/guide.md` under **Verification status**; list
  what was not verified there instead of implying it was.

## Code conventions

- Rust idioms: `Result`/`Option`, `thiserror` in library-style errors, `String` errors at the
  UI/CLI boundary, descriptive log lines, comments for non-obvious invariants.
- `src/main.rs` keeps `#![forbid(unsafe_code)]`; Windows FFI lives in the library modules with
  `// SAFETY:` comments and `cfg(windows)` gates.
- Windows-only code is gated by module (`#[cfg(windows)] pub mod ...`), not per-function stubs
  where practical. Non-Windows builds must still compile the transport-independent modules.
- Match the existing `rustfmt` style (`.rustfmt.toml`, max width 100, edition 2024).
- Update `README.md` for user-facing behavior, `docs/guide.md` for details/options/security
  and verification, and `CHANGELOG.md` under `[Unreleased]` for every notable change. Bump
  the version only as part of a release.

## Release process

1. Update `Cargo.toml` version and move `CHANGELOG.md` entries under the new version heading
   (Keep a Changelog format, `## [X.Y.Z] - YYYY-MM-DD`).
2. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and
   `cargo build --release`.
3. Commit, tag `vX.Y.Z`, and push `main` and the tag.
4. Build the assets, make the release notes from the matching `CHANGELOG.md` section, and
   create the release with GitHub CLI (Git Bash on Windows):

   ```sh
   export PATH="/c/Users/cronner/.cargo/bin:$PATH"
   cargo build --release
   rm -rf dist pack && mkdir -p dist pack
   cp target/release/rustunion.exe dist/rustunion.exe
   cp target/release/rustunion.exe README.md LICENSE CHANGELOG.md pack/
   mkdir -p pack/docs && cp docs/guide.md pack/docs/guide.md
   powershell.exe -NoProfile -Command "Compress-Archive -Path 'pack/*' -DestinationPath 'dist/rustunion-vX.Y.Z-windows-x64.zip' -Force"
   rm -rf pack
   awk '/^## \[X.Y.Z\]/{flag=1; next} /^## \[/{flag=0} flag' CHANGELOG.md > /tmp/rustunion-release-notes.md
   gh release create vX.Y.Z dist/rustunion.exe dist/rustunion-vX.Y.Z-windows-x64.zip \
     --title "RustUnion vX.Y.Z" --notes-file /tmp/rustunion-release-notes.md
   ```

   Replace `X.Y.Z` with the version. The zip contains `rustunion.exe`, `README.md`,
   `LICENSE`, `CHANGELOG.md` and `docs/guide.md`. `dist/` is ignored by git; if a release
   already exists, replace its assets with `gh release upload vX.Y.Z dist/rustunion.exe
   dist/rustunion-vX.Y.Z-windows-x64.zip --clobber`.
5. Check the release page: the tag matches `Cargo.toml`, the notes match the CHANGELOG
   section, the zip contains the guide, and both assets download. Do not claim a CI or
   release workflow exists; the repository currently has none.

## Known limits

- One viewer at a time; no audio, clipboard, file transfer or cross-PC window move.
- No connection rate limit; keep port 4252 on a trusted LAN and do not expose it to the internet.
- Pairing code and viewer profile are stored in plain text; there is no certificate pairing.
- Elevated windows ignore synthetic input from a non-elevated host (Windows UIPI).
- Not verified: two separate PCs over a real LAN, hardware H.264 decoding in the viewer, real
  physical input injection, a real Windows login with autostart, the `Ctrl+Alt+S` chord from
  physical keys, DPI scaling above 150%, and older Windows builds. Keep this list honest.
