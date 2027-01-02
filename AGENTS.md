# AGENTS.md

Guide for AI coding agents (and humans) working on RustUnion.

## Project in one paragraph

RustUnion is a standalone Windows remote desktop app written in Rust. One `rustunion.exe`
contains both sides: `host` captures a window or display with Windows Graphics Capture,
H.264-encodes it through Media Foundation (`kessel-video`), serves an encrypted TCP stream
(default port 4252) and injects remote mouse/keyboard input with `SendInput`; `view` decodes
and shows the stream in a `winit` + `softbuffer` window (or headless) and forwards local input.
It reconnects by itself after a host restart or network drop. **Desk mode** (`desk share` /
`desk connect`) adds a software KVM: the sharing PC's low-level mouse/keyboard hooks send
input over a second encrypted desk link (default port 4260) when the pointer crosses a
chosen screen edge, and a window dragged over the edge is streamed back to the other PC in a
viewer window. Remote desktop sessions can also carry optional WASAPI loopback system audio,
clipboard text sync both ways and viewer→host drag-drop file upload, with adaptive bitrate.
A small UDP broadcast responder in `src/discovery.rs` lets the app (**Find**
buttons) and the CLI (`discover`, `desk connect` without an address, `view` without a saved
profile) find sharing PCs on the local network (UDP 4252 for the streaming host, UDP 4260
for desk sharing) without typing an IP address. Running `rustunion.exe` with no arguments opens a full custom-drawn dark app
window with six pages in two groups: **REMOTE DESKTOP** (**Share**, **Connect**, **Displays**)
and **MOUSE & KEYBOARD** (**Share input**, **Use input**), with **Settings** below a
separator. The two groups are separate features that run independently and can be used at
the same time: remote desktop sharing/viewing and the one mouse & keyboard task (share input
or use input) each run in their own thread with their own buttons and status. The app picks
the capture source, saves settings in `settings.txt` and manages the login entry. The viewer opened from Connect runs
as a child `rustunion.exe view ...` process because winit needs a process main thread. The
icon and version strings are embedded into the exe by `build.rs` with the `winresource` build
dependency. There are no other crates or services.

RustUnion is licensed GPL-3.0-or-later (see `LICENSE`). It began as the standalone
`deskunion-window` crate in [DeskUnion](https://github.com/luminusOS/deskunion).

## Quick facts

| Item | Value |
| --- | --- |
| Target | Windows 10 version 1903+ / Windows 11, x64 |
| Toolchain | Rust stable, MSVC, edition 2024, minimum Rust 1.88 (`rust-version`) |
| Binary | `target/release/rustunion.exe` (package and lib `rustunion`), Windows GUI subsystem |
| Version | `Cargo.toml` (`2027.1.5`) and `installer/rustunion.iss`; date-based `YYYY.M.P` like Home Assistant, tag is the version without a `v` prefix |
| App icon | `assets/rustunion.ico` (16–256 px), embedded as resource id 1; amber rounded tile with a dark bold "R" |
| Transport | Noise `NNpsk0` TCP, encrypted by default (can be turned off per PC with `encryption=0` / `--no-encryption`; the handshake still runs and carries a 1-byte mode), default port `4252` (desk mode: `4260`); stream protocol version 5 (desk protocol version 7); LAN discovery over UDP broadcast `4252` (streaming host) and `4260` (desk sharing) |
| Saved data | `%LOCALAPPDATA%\RustUnion` (override: `RUSTUNION_DATA_DIR`): `host-code.txt`, `viewer.txt`, `settings.txt`, `recent_pcs.tsv` |
| Autostart | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `RustUnionHost` |
| Test overrides | `RUSTUNION_AUTOSTART_KEY`, `RUSTUNION_AUTOSTART_APPROVED_KEY`, `RUSTUNION_DATA_DIR` |
| App window | Class `RustUnionMain`, title `RustUnion`, logical client 960×640, single instance mutex `Local\RustUnion.MainWindow` |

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
  app window, display layout and autostart compile and run on Windows only.
- Keep `cargo clippy --all-targets -- -D warnings` clean. Every `unsafe` block needs a
  targeted `// SAFETY:` comment; never add a module-wide `undocumented_unsafe_blocks` allow.
- Do not add dependencies unless they are needed; update the dependency list in
  `docs/guide.md` and `CHANGELOG.md` when you do.
- The build script needs the Windows SDK `rc.exe` (installed with the MSVC build tools) to
  embed the icon resource. Regenerate the icon files with
  `powershell.exe -NoProfile -ExecutionPolicy Bypass -File assets/make_icon.ps1` after
  editing the drawing code there.
- The installer is built from the repository root after `cargo build --release` with Inno
  Setup 6.3 or newer: `ISCC.exe installer\rustunion.iss`. It needs
  `target\release\rustunion.exe` and writes to `dist/` (ignored by git).

## Repository layout

| Path | Contents |
| --- | --- |
| `src/main.rs` | Clap CLI (`list`, `host`, `view`, `desk share|connect`, `discover`, `demo`, `settings`, `autostart`, root `--tray`); no arguments opens the app on Share, `--tray` opens it hidden in the notification area and starts sharing, `settings` on Settings; `host`/`view` have `--no-audio`/`--no-clipboard`, `desk share`/`desk connect` have `--no-audio`, all four have `--no-encryption`, `view` has `--handoff` and hidden `--elevated-restart`; wires console attach and GUI error box; `desk connect` without `HOST:PORT` and `view` without a saved profile use discovery |
| `src/lib.rs` | Module exports; non-Windows modules compile everywhere, Windows modules behind `cfg(windows)` |
| `src/approval.rs` | Cross-platform incoming-connection approval queue (`ApprovalCenter`, `ApprovalKind`, `PendingApproval`, `MAX_PENDING` = 8, `version()` for cheap polling): host threads ask, the app window shows the modal prompt and answers; extra requests are denied at once |
| `src/audio.rs` | WASAPI loopback capture (`SystemAudioCapture`, `poll_pcm_into` into a reused PCM buffer; host and desk mode both use it), mix-format parsing/conversion to PCM16 LE, output playback (`AudioPlayer`), tests |
| `src/clipboard_sync.rs` | Cross-platform remote desktop clipboard text tracker (`ClipboardSync`, 200 ms poll, 65 000-byte cap, echo suppression), tests |
| `src/clipboard_win.rs` | Win32 `CF_UNICODETEXT` read/write (`SystemClipboard`, `ClipboardIo`), tests with a fake |
| `src/filexfer.rs` | Viewer→host file receiver (`FileReceiver`): name sanitizing, unique ` (n)` names, `.part` then rename, 8 GiB limit, tests |
| `src/ratelimit.rs` | Failed-handshake `RateLimiter` (5 failures/60 s → 60 s lockout per IP), tests |
| `src/recent.rs` | Recent PCs list in `recent_pcs.tsv` (load/save/add, max 8), tests |
| `src/wol.rs` | Wake-on-LAN magic packet and `SendARP` MAC lookup (`wake`, `resolve_mac`), tests |
| `src/update_check.rs` | GitHub latest-release check over WinHTTP (`check_for_update`, JSON parser, version compare), tests |
| `src/diagnostics.rs` | Self-test checks (`run_self_test`, 10 checks) for the Tools tab |
| `src/logbuf.rs` | In-memory 300-line log ring (`install`, `recent_lines`, `clear`), tests |
| `src/config.rs` | Data directory, saved `host-code.txt` and `viewer.txt`; `write_atomic` (temp file + `MoveFileExW` replace) used for settings and saved data; transient read errors keep `host-code.txt` |
| `src/desk.rs` | Cross-platform desk mode: message format (version 7, including `Version`, `AudioFormat`, `AudioChunk`), edge-crossing geometry, parking/return/warp points, screen layout diagram (`desk_diagram`, `nearest_edge`, `fit_boxes`, `boxes_bounds`), window placement, `DeskEvent`, tests |
| `src/discovery.rs` | Cross-platform LAN discovery: UDP broadcast request `RUSTUNION-DISCOVER 1`, reply `RUSTUNION-HERE 1` + kind, TCP port, name, edge; `Responder`, `discover`, `sort_found`, `local_ipv4`, `computer_name`, tests |
| `src/desk_win.rs` | Windows desk mode: low-level hook thread, `SendInput` emulator, host/client sessions (failed-handshake limiter, `Version` exchange, desk-mode system audio via `audio::SystemAudioCapture`/`audio::AudioPlayer` while the client has control), window handoff stream and restore (`--handoff` viewer child), loopback link tests |
| `src/pairing.rs` | 80-bit (16-character) pairing code generate/normalize/display, fixed `pairing_psk()` for first-contact pairing, six-digit `confirmation_code_from_hash()` derived from the Noise handshake hash, and key derivation; older 24-character codes are still accepted |
| `src/protocol.rs` | Wire messages (protocol version 5: approval messages, `Paired`, `Version`, `ClipboardText`, `AudioFormat`, `AudioChunk`, `FileOffer`, `FileChunk`, `FileDone`, `FileAck`), chunking, reassembly, frame gate, keepalive timing |
| `src/secure.rs` | Noise handshake and transport over TCP: `Encryption::{On, Off}` selects the transport after the handshake (the handshake message carries a mode byte; empty = encrypted, unknown = `EncryptionMismatch`); encrypted wrappers `connect`/`accept` (pairing code) and `connect_pairing`/`accept_pairing` (first-contact pairing), plus `*_with(..., Encryption)` used by host/viewer/desk_win; plain frames are 4-byte BE length + raw bytes up to `MAX_PLAINTEXT_LEN`; `encrypted()` |
| `src/snapshot.rs` | PNG snapshot writer |
| `src/demo.rs` | Animated `RustUnion Demo` test window |
| `src/host.rs` | Source selection (`list`), capture, encode, input injection, host loop; `run_host_controlled` with stop flag and `HostEvent`s; optional system audio, clipboard text, file receiving and the adaptive-bitrate loop; failed-handshake limiter |
| `src/input.rs` | Viewer mouse/keyboard mapping, input queue, release-on-reset, window activation before remote clicks/wheel, `--record-input` |
| `src/viewer.rs` | Viewer window (winit + softbuffer), reconnect loop, titles/stats (`NN fps · drops N · H264 <codec> · host <version>`, `update one PC`), optional initial `--position`/`--size`, shortcuts (`Ctrl+Alt+S` settings, F11, `Ctrl+Shift+P/B/Q`), audio playback, clipboard sync, drag-drop upload |
| `src/settings.rs` | `Settings` struct (`allow_lan`, `desk_allow_lan`, `desk_audio`, `desk_autostart`, `encryption`, `audio`, `clipboard`, `adaptive`), `QualityPreset::{Auto, Text, Video}`, defaults, `settings.txt` load/save, choice tables |
| `src/displays.rs` | `EnumDisplayMonitors` display list (`monitor:<n>` order) and `fit_layout` |
| `src/textfield.rs` | Platform-neutral text field model, filters, selection, code grouping for 16- and 24-character codes |
| `src/uikit.rs` | Palette, `Layout` DPI scaler, GDI helpers (per-thread font/pen/brush cache, UTF-16 scratch, `clear_gdi_caches`), clipboard wrappers over `clipboard_win` (`read_text`/`write_text`) |
| `src/app_ui.rs` | App window class, state, hit testing, controllers (host/viewer/desk/settings/autostart), update check, administrator restart, recent PCs/WoL, self-test/log modals, wndproc, notification-area icon/dynamic menu, DWM style, single instance, tests |
| `src/app_view.rs` | App layout geometry, paint code for sidebar/header/footer and the six pages, three Settings tabs (`Remote desktop`, `Mouse & keyboard`, `Tools`), recent-PC cards, modal paint, icons, text fields |
| `src/autostart.rs` | `Run` entry (`--tray` app start and legacy `host ...` form), `StartupApproved` low bit, moved-path reconcile, registry helpers |
| `src/winutil.rs` | Console hide/attach helpers, GUI error box, backend/codec helpers, frame helpers, `app_window_icon()` for winit windows |
| `build.rs` | Embeds the icon (`assets/rustunion.ico`, resource id 1) and version strings into `rustunion.exe` via `winresource` |
| `installer/rustunion.iss` | Inno Setup 6.3+ script for the per-user Windows installer (`dist/rustunion-<version>-windows-x64-setup.exe`), optional desktop shortcut and Start with Windows task, uninstall cleanup |
| `assets/rustunion.ico` | Multi-size app icon (16, 20, 24, 32, 40, 48, 64, 128 as 32-bit DIB, 256 as PNG) |
| `assets/icon-64.png` | 64 px PNG of the icon, embedded for the viewer and demo windows |
| `assets/make_icon.ps1` | Redraws the icon and writes both icon files (System.Drawing) |
| `docs/guide.md` | Full user guide, protocol details, options, security and verification status |
| `docs/desk-two-pc-test.md` | Step-by-step checklist for testing desk mode on two real PCs |

## Architecture and invariants

- **One standalone binary.** No dependency on DeskUnion, GTK, a service, or another local
  crate. Keep new code inside this repo.
- **GUI subsystem, CLI output kept.** `#![cfg_attr(windows, windows_subsystem = "windows")]`
  in `main.rs`; when arguments are present `attach_parent_console()` attaches to the parent
  console (or keeps an inherited pipe), so `cmd.exe`/PowerShell/Git Bash see output. GUI launch
  errors go to `message_box_error`. Do not turn the crate into a console binary.
- **Transport:** one TCP connection at a time. Before stream data, both sides run Noise
  `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s` with a 32-byte key derived from the pairing code.
  H.264 access units are chunked at 60,000 bytes. `SecureConnection` reuses its send
  buffer, 16 KB read scratch and protocol encode scratch (single `write_all` for length +
  payload); `protocol` has reusable `encode_*_into` helpers. The viewer shares frames as
  `Arc<VideoFrame>` and releases the frame lock before `blit_frame`; its title updates only
  when the text changes. The host polls audio before each queued video frame and sends at
  most one video frame per loop. Bump the protocol version when wire
  messages or serialization change. Transport encryption can be turned off per PC
  (`Encryption::{On, Off}`): the handshake message payload carries one mode byte (`1`
  encrypted, `2` plain; empty from older peers = encrypted; anything else =
  `SecureError::EncryptionMismatch`), and with `Off` the transport is skipped and frames
  are a 4-byte BE length plus raw message bytes (max `MAX_PLAINTEXT_LEN` 65 519). Mode
  mismatch is `EncryptionMismatch`, not `Handshake`, so it never triggers the
  first-contact fallback; the host always writes its own mode answer before returning it.
  The existing `connect`/`accept`/`connect_pairing`/`accept_pairing` are encrypted
  wrappers; `*_with(..., Encryption)` is the full API. The mode travels in the Noise
  handshake, not in the stream/desk protocol, so protocol versions are unchanged.
- **Backpressure:** the host has a bounded two-frame queue; when full, whole frames drop and
  a fresh IDR is requested (`FrameGate`). The encoder has no periodic keyframe interval:
  keyframes are sent at the start, after drops and when the viewer requests one. The viewer
  can request a keyframe when decoding fails. Never deliver a frame whose reference chain was
  dropped.
- **Keepalive:** both sides send `KeepAlive` every 2 seconds and time out after 8 seconds of
  silence. The windowed viewer retries forever with 0.25, 0.5, 1, 2, 4, then 5 second delays;
  headless mode is one-shot unless `--reconnect` is given.
- **Input safety:** the host releases every held key and mouse button when a session ends, the
  viewer loses focus (`InputReset`) or the peer goes silent. Pointer drags clamp to the video
  edge and always send the release. `Ctrl+Alt+Del` is never sent. `--record-input FILE` logs
  events instead of injecting them.
- **App window:** custom GDI, not native controls; logical client 960×640 (min and initial
  size) scaled with `Layout::px` at the window DPI. Per-monitor-v2 awareness is set first; the
  initial DPI comes from a screen DC (`GetDeviceCaps(LOGPIXELSX)`) because `GetDpiForSystem`
  returns 96 for per-monitor aware processes; `WM_DPICHANGED` updates `state.dpi` and resizes.
  The binary stays GUI-subsystem; `WM_ERASEBKGND` returns 1 and `WM_PAINT` paints through a
  persistent backbuffer bitmap (`BackBuffer`, resized only when the client size changes and
  freed on drop). `uikit` caches GDI fonts/pens/brushes per thread and a UTF-16 scratch
  buffer; `AppState::drop` calls `uikit::clear_gdi_caches()` and `WM_DPICHANGED` resets the
  caches and backbuffer. Hit testing and recent-PC indices use fixed stack arrays
  (`app_view::Targets`, `app_ui::RecentIndices`). The self-test runs on a background thread
  (`SelfTestUi`) and is polled by the timer. Pages: Share, Connect, Displays (group REMOTE DESKTOP), Share input, Use
  input (group MOUSE & KEYBOARD), Settings; the sidebar footer shows two status rows, one
  for remote desktop and one for mouse & keyboard. Mouse: hover, click, drag-select,
  wheel scroll of the source list; keyboard: Tab/Shift+Tab focus order, Space/Enter activate,
  Esc leaves fields, Ctrl+A/C/V/X and `WM_PASTE` in fields, auto-repeat ignored. Focus rings
  are drawn only after keyboard navigation (`show_focus_ring`); mouse clicks keep the UI quiet.
  Custom controls are not exposed to UI Automation and ignore high-contrast/text-size settings;
  do not regress keyboard control.
  **Share input screen layout diagram:** `app_view::paint_desk_diagram` draws this PC's
  displays (real arrangement) and the Other PC as tiles from `desk::desk_diagram` inside
  `DESK_DIAGRAM` (logical `(246, 152, 668, 194)`, pad 18). `Target::DeskOtherScreen` is the
  Other PC tile (`app_view::desk_other_rect`): a press starts `AppState::desk_drag`
  (`DeskEdgeDrag { grab, pointer, origin, candidate }`, `start_desk_drag`, `SetCapture`),
  unless Share input runs (then the stop-first notice shows and no drag starts);
  `WM_MOUSEMOVE` updates pointer and `candidate` via `app_view::desk_drag_candidate`
  (`desk::nearest_edge(block, from, pointer)` on this PC's block from the origin layout, so
  the block stays put; `from` is the resting tile center: bands above/below/left/right of
  the block pick that side, corners follow the drag direction from `from`), the tile follows
  the clamped pointer, and `WM_LBUTTONUP` drops it (`finish_desk_drag` → `set_desk_edge`,
  focus moves to the chosen edge's button). `Esc`, `WM_CAPTURECHANGED` or `WM_DPICHANGED`
  cancels without a change. The four
  `Target::SegmentDeskEdge` buttons stay in Tab order and call the same `set_desk_edge`
  (refused with a notice while Share input runs); they show the drag's candidate while
  dragging. `displays::fit_layout` delegates to `desk::fit_boxes`.
- **App controllers:** the host runs in a thread (`run_host_controlled`) with an `Arc<AtomicBool>`
  stop flag and a shared `HostLive` snapshot updated by `HostEvent`s; the UI polls every 150 ms
  with a timer. **New code** calls `config::rotate_host_code` and sets `restart_host` /
  `restart_desk_host`; when a running host or Share input thread has ended, the poll starts it
  again with the new code (a user stop clears the flags first). The **Settings** page has
  three tabs, **Remote desktop**, **Mouse & keyboard** and **Tools** (`SettingsTab`): the
  remote controls, startup (`desk_autostart`), video (Auto/Text/Video presets, `adaptive`),
  viewer (`audio`, `clipboard`) cards are on the first, plus the `encryption` toggle as the
  fifth row of the remote card (**Encrypt connections**, default on; off sends session data
  unencrypted, for a private LAN); `desk_allow_lan` and `desk_audio`
  (**System audio** for Share input and Use input) are on the second; Tools has Updates, Administrator and Diagnostics cards with modal self-test/log.
  Starting sharing validates settings, picks the selected `SourceChoice` and
  binds `0.0.0.0` when Allow other PCs (`allow_lan`) is on, otherwise `127.0.0.1`. Stopping
  asks the host to stop between sessions and frames. Accepted sockets must be switched back
  to blocking mode on Windows (non-blocking is inherited from the listener). The remote
  desktop host and the desk task run in separate threads; starting or stopping one never
  stops the other, so both can be used at the same time. One desk task at a time (host or
  client): `toggle_desk` refuses the other role with `Stop the running desk mode first.`
  and the other page disables its button and shows a stop-first status (`Stop Share input
  first.` or `Stop Use input first.`). The desk host binds `bind_addr(settings.desk_allow_lan)`
  (`0.0.0.0` or `127.0.0.1`); `allow_lan` only controls the remote desktop host. Existing
  settings files without `desk_allow_lan` parse it from `allow_lan` so LAN-off installs stay
  on loopback. Autostart starts the remote desktop host, inside the app's `--tray`
  start, and also **Share input** when `desk_autostart` is on. **Notification area:** the minimize button hides the window to the tray instead of
  the taskbar (`WM_SYSCOMMAND` `SC_MINIMIZE` and `WM_SIZE` `SIZE_MINIMIZED` call
  `minimize_to_tray`); `Shell_NotifyIconW` registers `WM_APP_TRAY`/`WM_APP_RESTORE` with the
  small app icon (`tray_icon()` caches the HICON in `TRAY_ICON_HANDLE`). Left click restores,
  right click shows a popup menu (**Open RustUnion** = `WM_COMMAND` id 1, **Exit** = id 2,
  which posts `WM_CLOSE`; dynamic id 3 `TRAY_MENU_TOGGLE_DESK` shows **Start Share input**,
  **Stop Share input** or **Stop Use input** depending on the desk state). The icon is removed on restore/close and re-added on the registered
  `TaskbarCreated` message and by the 150 ms poll while hidden and not yet registered.
  `show_app_in_tray` (from `--tray`) starts hidden, calls `start_sharing` with the saved
  settings and pairing code, and adds the icon, and also starts **Share input** when
  `desk_autostart` is on; a normal second launch posts
  `WM_APP_RESTORE` so a hidden window comes back. A tray start sets `auto_start_pending`;
  the 150 ms poll retries `start_sharing` every 5 s (`AUTO_START_RETRY`) while no host runs
  until `host_phase_active` sees the host listening, and a manual start, Stop or turning
  Start with Windows off clears the pending retry.
- **Connection approval and first-contact pairing:** `crate::approval::ApprovalCenter` is
  the queue between the host threads and the app window. `HostOptions::approval` and
  `DeskHostOptions::approval` are `Some(Arc<ApprovalCenter>)` in the app
  (`start_sharing`, `start_desk_host`) and `None` in the CLI and tests. The Noise handshake
  uses either a pairing-code PSK (`SecureConnection::connect` / `accept`) or, when the
  connecting PC has no code yet, the fixed `pairing::pairing_psk()` (`connect_pairing` /
  `accept_pairing`, tag in `secure::SecureConnection::pairing()`). A host with approval on
  calls `accept_pairing(stream, &psk)`: it tries the host's own pairing-code PSK first and
  then the fixed pairing key on a fresh handshake. A host without approval accepts only the
  pairing-code PSK (`accept`), so a CLI host never accepts an anonymous first-contact
  pairing. All of these run the Noise handshake (and derive the confirmation code) even
  with encryption off; the runtime calls the `*_with(..., settings.encryption)` forms
  (host, viewer/connect, desk host client, handoff host options, spawned viewer child).
  Both sides derive the six-digit confirmation code from the Noise handshake
  hash (`pairing::confirmation_code_from_hash(handshake.get_handshake_hash())`,
  `SecureConnection::confirmation_code()`, for example `482 913`), so the prompt code is
  not random; the connecting PC always verifies the host's `ApproveCode` against it and
  fails with an update-both-PCs hint on a mismatch. The host prints the code and blocks in
  `ApprovalCenter::ask` (checks its stop flag every 50 ms). The app's 150 ms poll mirrors
  `ApprovalCenter::pending()` into `AppState::pending_approval`, brings the window forward
  (`restore_from_tray`) and shows a modal prompt (`app_view::paint_approval`: Approve and
  Deny buttons, `Target::ApprovalApprove` / `Target::ApprovalDeny`). While a prompt is open
  `targets()` returns only the two buttons and `focus_order` only those two; `Esc` denies,
  Space/Enter activates the focused Approve button, and `answer_approval` answers the center
  and moves on to the next pending request. Stream protocol version 5: the viewer first
  sends `ConnectRequest { name }`; with approval on, the host answers `ApproveCode { code }`
  and, on a pairing connection after approval, `Paired { code }` with its saved pairing
  code before `StreamInfo`, or `ApprovalDenied`. The host sends `Version` right after
  `StreamInfo`; each side compares the peer version with its own (viewer title shows
  `host <ver>` and `update one PC` on a mismatch, the session continues; host and desk only
  log). Version 5 adds tags 15–18 (`Version`, `ClipboardText`, `AudioFormat`,
  `AudioChunk`) and tags 19–22 (`FileOffer`, `FileChunk`, `FileDone`, `FileAck`); the cap
  `MAX_MESSAGE_SIZE` still covers clipboard text (65 000 bytes). A denied viewer ends with
  `ViewerExit::Denied` and the GUI and headless loops do not retry. Desk protocol version
  6: after `Hello` and the version check the host sends `ApproveCode { code }`, then on
  approval `Paired { code }` when the client paired on first contact, then `Welcome`, then
  `Version { version }` (tag 13; a mismatch is only logged), or `ApprovalDenied`; the client emits `DeskEvent::ApprovalCode` (shown as
  `DeskPhase::WaitingApproval { code }` on **Use input**) and `DeskEvent::Paired` (its
  `DeskLive::paired_code` is copied into the code fields by the poll loop) and
  `DeskEvent::ConnectionDenied`, which ends the client (`ClientOnce::Denied`, no reconnect).
  The viewer and desk client save a received `Paired` code with
  `config::save_viewer_profile` and update their PSK for later reconnects. The desk client
  saves the host with the streaming port (`DEFAULT_STREAM_PORT`, 4252), keeping an existing
  `viewer.txt` address for the same host, never the desk port (`viewer_profile_address`);
  the viewer saves the address it connected to. The app fills `FieldId::Code` with the saved
  code when the viewer process ends and from `DeskEvent::Paired` for **Use input**.
  `ViewerOptions::allow_pairing_fallback` is false for a typed `--code`: a refused typed code
  is reported; a saved code that the host no longer accepts (or an empty/omitted code) falls
  back to pairing on a fresh TCP connection. `desk_win::run_client_once` has the same rule
  via `allow_pairing_fallback` (true when `--code` is omitted). Empty code fields mean "not
  paired yet": `config::resolve_viewer_profile` returns `ViewerProfile { address, code: "" }`
  without saving, and `desk_win::resolve_client_code` returns `None` unless the saved viewer
  profile matches the host and has a non-empty code. The app's **Connect** omits `--code`
  when the field holds the saved code for that address, so a stale saved code can fall back
  to pairing.
  Window handoff needs the code (`spawn_viewer` passes `--code` only when it is known);
  `run_client_session` emits a `DeskEvent::Error` when the code is missing. Handed-off
  window streams and the CLI leave `approval` as `None`.
- **Remote input on a window source:** before a remote mouse button press or wheel event
  (with no button held), `InputHandler::focus_target` calls `winutil::force_foreground`
  when the shared window is not the foreground window (`activation_needed`, unit-tested).
  `force_foreground` returns `bool` (is the window foreground afterwards): it joins the
  foreground and target thread input queues around `SetForegroundWindow` +
  `BringWindowToTop` (`AttachThreadInput` trick, shared with the desk window handoff;
  `ShowWindow(SW_RESTORE)` first when the window is iconic), polls `GetForegroundWindow` for
  up to about 60 ms, and if Windows still keeps another window in front, taps Alt once (Alt
  down + Alt up in one `SendInput` call, `winutil::alt_key_input`, unit-tested) and raises
  again (and sends a separate Alt-up if Windows accepted fewer than both events).
  `focus_target` logs one `warn!` per session (`focus_failed_logged`) if the window still is
  not in front, and then skips the raise for 1 s (`FOCUS_RETRY_COOLDOWN`) so the wait and Alt
  tap do not stall the host session loop on every click. `InputMode::Record` never activates and monitor targets are
  unchanged. Without this, a shared window that another window covers on the host (for
  example the RustUnion app window that the approval prompt brings forward) shows in the
  stream but gets no clicks or wheel events. Keyboard input still goes to the host's
  foreground window.
- **Batched pointer events:** `InputHandler` sends the absolute pointer move and the button
  or wheel event in one `SendInput` call (`pointer_event_batch`; pure builders
  `pointer_mouse_input`, `button_mouse_input`, `wheel_mouse_inputs`, unit-tested), so local
  mouse movement on the host cannot come between placing the pointer and the click.
  `release_all` sends all held-button releases in one batch. `send_inputs` counts a call as
  failed when Windows accepted fewer inputs than sent.
- **Desk mode:** `desk::DeskMessage` on the existing Noise `SecureConnection` with the saved
  pairing code (`host-code.txt`). The client (`resolve_client_code`) uses an explicit
  `--code` or a saved `viewer.txt` code whose host matches the address; otherwise it pairs
  on first contact (`connect_pairing`) and saves the code the host sends after approval.
  Key injection on
  both the remote desktop host (`input.rs::inject_key`) and the desk host
  (`desk_win.rs::key_input`) uses the shared `input::key_data`/`keyboard_input` builder: it
  sends the virtual key for the keyboard layout of the foreground window's thread
  (`input::foreground_keyboard_layout`) without `KEYEVENTF_SCANCODE` (Windows ignores `wVk`
  when that flag is set), keeps the scan code in `wScan`, and falls back to scan-code
  injection only when the layout has no virtual key. That makes Danish and other layouts on
  the receiving PC apply to the remote key.
  The sharing side (`desk_win` server) runs `WH_MOUSE_LL`/`WH_KEYBOARD_LL` hooks on a dedicated message-loop
  thread. Crossing the configured edge parks the cursor at the display center, sends
  pointer-motion deltas (`Move`, logical pixels), buttons, wheel and scan-code keys, and
  ignores injected events.
  While active, physical deltas are measured against `GetCursorPos()` (injected input for a
  handed-off window can move the cursor) and the cursor is put back on the parking point.
  `Move` carries logical (96-DPI) pixels: the server converts physical pixels with
  `desk::scale_to_logical` using the DPI of the parked display (`GetDpiForMonitor`, stored in
  `ACTIVE_DPI`) and carries fractional remainders in `MOTION_REMAINDER`. The client injects
  with `SendInput`; `Emulator::move_pointer` applies the delta at the client's DPI with
  `desk::logical_motion_step` and places the pointer absolutely
  (`MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` via
  `input::normalized_to_desktop`), so client pointer speed/acceleration and DPI scaling do
  not multiply the motion. `run_client_session` calls `input::ensure_dpi_awareness()` so the
  virtual-desktop bounds and cursor positions are physical pixels. The client's mouse hook
  watches injected moves for the barrier edge (`crossed_edge` or `at_barrier_edge`, because
  absolute placement keeps the cursor inside the desktop) to send `Leave`; `Ctrl+Alt+Q` on
  the sharing PC does the same. `release_active()` records when control returned
  (`RELEASED_AT`); the server ignores a new crossing within `desk::HANDOVER_GRACE` (300 ms,
  as in DeskUnion), lets the event pass and keeps `PREV` clamped on the display. Leaving
  `hook_thread_main` calls `release_active()` so the cursor is not left parked when the
  session ends while remote control is active. `send_hook_event` sets the global
  `HOOK_EVENTS_LOST` when the 4096-slot channel is full; the host session then calls
  `hook.release()`, and the client session releases all keys/buttons, sends `Leave` and emits
  `ControlReturned` (if it was injecting), so a dropped `Return`/`Entered` cannot lock the
  pointer. `Enter` warps the cursor `WARP_INSET` px inside the client's
  entry edge (`desk::entry_edge_for`: top → top and bottom → bottom, left/right →
  opposite) and resets the
  emulator's tracked cursor; the return barrier is that entry edge and is armed only after
  the pointer moves `CLIENT_ENTRY_CLEARANCE` (16 px) inward from the outer edge (`RETURN_ARMED`,
  reset on resync), so continued motion toward the edge after entry does not bounce back.
  When `SendInput` fails in the client input handler, `secure_desktop_active()`
  (`OpenInputDesktop` + `GetUserObjectInformationW(UOI_NAME)`: `ERROR_ACCESS_DENIED` or a name
  other than `Default`) tells the two cases apart: on the secure desktop (UAC prompt, lock
  screen) the client releases held keys/buttons, keeps control (`emulation_active` stays set)
  and logs once, and input resumes when `SendInput` works again; for any other block (an
  elevated window in front, UIPI) it sends `Leave` and emits `ControlReturned` as before. The
  blocked flag is only used while `emulation_active` is set, is cleared on `Enter`, and is
  cleared when input works again or another block sends `Leave`.
  `Leave` and disconnects release all held keys/buttons and clear that cursor. Keep all geometry in `desk.rs` and unit-tested;
  keep hooks and `SendInput` in `desk_win.rs` with `// SAFETY:` comments. Injected events
  always pass through the hooks untouched. Desk protocol version 7 is required (logical
  `Move` units, the approval messages, `Paired`, `Version`, `AudioFormat` and `AudioChunk`). The desk host uses the same
  failed-handshake limiter as the stream host (5 failures/60 s → 60 s lockout per IP).
- **LAN discovery:** `src/discovery.rs` is plain unauthenticated UDP. The request
  `RUSTUNION-DISCOVER 1` goes to `255.255.255.255` on `STREAM_DISCOVERY_PORT` (4252) and
  `DESK_DISCOVERY_PORT` (4260); a service whose TCP listener is not loopback-only answers
  `RUSTUNION-HERE 1`, kind byte (1 Stream, 2 Desk), TCP port (u16 big endian), name length,
  UTF-8 name (1..=64 bytes, no control characters) and for Desk one `Edge` byte. Never put
  the pairing code or any other secret in a reply; connections still use the Noise handshake.
  `Responder` binds `0.0.0.0:<discovery port>`, answers only the exact request from the
  source address, and stops on `Drop` (keep the guard alive for the listener's lifetime).
  `host::run_host_loop` starts it only when `!bind.is_loopback() && !options.once` (the
  handed-off-window host is `once` and must not advertise); `desk_win::run_desk_host_with`
  starts it only when `!options.bind.is_loopback()`. A bind failure prints to stderr and the
  service keeps running. Discovery results from this PC (`local_ipv4()` or loopback) sort
  last. The app's `ScanUi` runs one search thread at a time (150 ms timer poll joins it);
  fresh results for the same kind are reused and **Find** steps through them. `find_decision`
  (pure, unit-tested) decides scan versus step; a finished search does not overwrite an
  address typed while it ran (`field_before`). When **Find** filled in the address and
  exactly one PC was found, `auto_connect_after_find` clears the leftover code field and
  starts the desk client (`start_desk_client`) or the viewer (`connect_viewer`) at once
  (empty code = saved viewer code for that host or first-contact pairing, never a typed
  code); with several results **Find** only steps and **Connect** starts. `view` falls back
  to discovery only when
  `viewer.txt` is absent (`Ok(None)`); a corrupt or incomplete profile keeps its error.
- **Clipboard sync (desk mode):** `DeskMessage::Clipboard { text }` (protocol version 2, tag
  9, 1..=65 000 bytes UTF-8, no NUL, allowed above the 1024-byte limit of other messages)
  moves plain text both ways whenever the desk link is connected, regardless of input
  control. The 65 000-byte cap is set by a compile-time assertion so one encoded message plus
  the 16-byte Noise tag fits `secure::MAX_NOISE_MESSAGE` (65 535 bytes).
  `desk::ClipboardTracker` (portable, unit-tested) remembers the last handled clipboard
  sequence number and last text: nothing on the clipboard at connect time is sent, and
  remote text written locally is not echoed back. `desk_win` polls
  `GetClipboardSequenceNumber` every 200 ms and reads/writes `CF_UNICODETEXT` through
  `ClipboardIo`/`SystemClipboard` (desk mode, viewer and the app window all delegate to the
  shared `clipboard_win` reader/writer, which caps the read at 65 000 UTF-8 bytes / UTF-16
  units before allocating and frees the memory block when writing fails); tests use
  `FakeClipboard` (the loopback
  link test passes it through `run_desk_host_with`), never the real clipboard. A busy
  clipboard is retried
  (reads at the next poll, writes up to three times) and logs show only character counts,
  never the text. Images, files and text over 65 000 bytes are not synced.
  Bump `DESK_PROTOCOL_VERSION` when the message format or meaning changes (version 3 changed
  `Move` to logical pixels and absolute client placement; version 7 added `AudioFormat`
  and `AudioChunk`).
- **System audio (desk mode):** while the client has control (`Enter`..`Leave`), the
  sharing PC captures its default output with `audio::SystemAudioCapture` and sends
  `DeskMessage::AudioFormat` (tag 14: sample rate 8 000..=192 000, 1..=2 channels, 16-bit
  PCM) once after `Enter`, then `DeskMessage::AudioChunk` (tag 15: 1..=32 000 bytes PCM16
  LE, allowed above the 1024-byte limit of other messages). The client opens
  `audio::AudioPlayer` on its own default output when `AudioFormat` arrives while
  `emulation_active` is set, and pushes each chunk while `is_open()` is true; chunks
  without an open player are ignored. Capture and player are dropped when control ends (`DeskMessage::Leave` on the
  host, `Leave`/`Return`/`HOOK_EVENTS_LOST`/failed injection on the client, and the end of
  the session), so no audio is sent or played without control. The **System audio** switch
  on Settings → Mouse & keyboard (`desk_audio`, default on) and `--no-audio` on `desk
  share`/`desk connect` turn it off: the host then sends no `AudioFormat`/`AudioChunk`, and
  the client ignores any that arrive. The option is read when a desk task starts, so a
  change takes effect on the next start. Toggling it while Share input or Use input runs
  shows the stop-and-start-again notice.
  The host polls every 10 ms, sends at most four chunks per tick and drops further backlog
  (`desk system audio backlog dropped`); a capture error logs `desk system audio capture
  ended` and drops the capture, a start or playback open error is logged
  (`desk system audio is off`, `desk system audio playback unavailable`) and the desk
  session continues without audio; if playback stops after opening, the client logs `desk
  system audio playback ended` once and drops the player for that control session. Handed-off window streams stay `--handoff` without audio; their
  sound is part of the sharing PC's system audio. `MAX_AUDIO_MESSAGE` has a compile-time
  assertion so one encoded chunk plus the 16-byte Noise tag fits `secure::MAX_NOISE_MESSAGE`.
- **Window handoff (desk mode):** at a physical `WM_LBUTTONDOWN`, the mouse hook only
  records a lightweight `WindowCandidate` (`WindowFromPoint`/`GetAncestor`); the
  `WM_NCHITTEST` caption check (`caption_hit`, 50 ms timeout) runs later on the session
  thread via `WindowCandidate::handoffable`, so the low-level hook never waits on another
  program. A candidate that passes stores that window handle in `LEFT_DOWN_WINDOW`.
  At the edge crossing `dragged_window()` accepts it only if the same window is still the
  foreground window, visible, titled and not the shell or our own process; never re-test the
  old press point, since the window has moved with the pointer. The sharing side injects
  a left-button release to end the local move loop, hides the window (`WS_EX_LAYERED` alpha
  0, topmost, removed from `WS_EX_TRANSPARENT` while remote), starts
  `host::run_host_controlled` on `window:<hwnd>` with `once: true` on a free port (loopback
  when the desk host is loopback-only), waits for `HostEvent::Listening`, then sends
  `WindowEnter`; the stream options come from `DeskHostOptions` via `handoff_host_options`:
  `DeskVideo { fps, bitrate_bps, max_width, max_height, software }` behind
  `DeskHostOptions.video: Arc<Mutex<DeskVideo>>` (defaults 30 fps, 8 Mbit/s, 1920×1080,
  hardware encoder), which the app updates from `Settings` in `sync_desk_video` from
  `save_settings` and `start_desk_host`, so a Settings change applies to the next handoff
  without stopping **Share input**; and `cursor: false` so
  WGC does not capture the sharing PC's pointer into the picture (the viewer draws its own
  cursor from the injected mouse position; capturing it produced a second cursor that
  jumped and danced behind the viewer's pointer); the client spawns `rustunion.exe view HOST:PORT --code CODE --no-reconnect
  --position X,Y --size WxH` near its barrier edge. Remote input reaches the hidden window
  because it is topmost and focused. The client's hook sends `WindowReturn` when the viewer
  is the foreground window during a drag across the barrier; the sharing side stops the
  host and restores style, position and foreground; the client then sends `Leave` and closes
  its viewer. Closing the viewer, a session end, **Stop**, or closing the app window (it
  waits up to 3 s for the desk task) restores the window too (`HandoffGuard`). A failed
  handoff emits `DeskEvent::Error` so the app shows it instead of only logging it. The
  client reconnect error path emits `DeskEvent::Disconnected` so **Use input** leaves the
  connected phase while it retries. Windows Graphics Capture was checked to capture alpha-0
  layered windows; only one handoff at a time. The viewer's `blit_frame` scales with
  bilinear interpolation (`scale_taps`, 8.8 fixed point, clamped at the edges) and copies
  pixel for pixel when the frame exactly matches the target rect, so a resized viewer stays
  smooth; `fit_rect` still centres and letterboxes (dimmed overlay uses 45 % per channel).
- **Viewer from the app:** Connect saves `viewer.txt` (unless the field holds the saved code
  for that address, or is empty) and spawns the current executable with
  `view HOST:PORT [--code CODE] [--software] [--fullscreen] [--no-audio] [--no-clipboard]
  [--no-encryption]` (the last when `settings.encryption` is off) as a child process with null
  stdio. The handoff viewer is spawned separately by `desk_win` with `--handoff` (and
  `--no-encryption` when `desk.encryption` is off). When the viewer closes, the poll loop reloads `viewer.txt` and fills in the code
  for the same address.
  Until the host user approves, the viewer title bar shows `waiting for approval — code ...`
  (`ViewerStatus::WaitingApproval`).
  Do not run the winit event loop in a worker thread: winit panics outside the main thread and
  release builds use `panic = "abort"`. The UI polls the child with `try_wait`.
- **Settings:** the app Settings page shows three tabs (`SettingsTab`): Remote desktop with
  the remote desktop, startup, video and viewer cards, Mouse & keyboard with
  `Allow another PC` and **System audio** (`desk_audio`), and Tools with Updates,
  Administrator and Diagnostics. `settings.txt`
  is `key=value` lines in the data folder. Defaults: port 4252, fps 30, bitrate 8 Mbit/s,
  1920×1080, allow LAN, desk LAN (`desk_allow_lan`), desk audio (`desk_audio`),
  `desk_autostart` off, remote input and cursor on, software encoder/decoder and viewer full
  screen off, `audio`, `clipboard`, `adaptive` and `encryption` on, `last_source=monitor:0`.
  The remote card also has the fifth toggle **Encrypt connections** (`encryption`, default
  on; off shows a notice that session data is unencrypted and, while a host or desk task
  runs, to stop and start it again). `QualityPreset::{Auto, Text, Video}` sets
  adaptive/fps/bitrate/1080p; `active_preset` derives the shown preset (custom when none
  matches). Port input is validated
  1024–65535; an invalid value is restored on blur with an error notice. Every change saves
  at once and rewrites the autostart command when autostart is on (`sync_login_entry`).
- **Autostart:** the app's **Start with Windows** switch calls `autostart::enable_tray()`,
  which writes the quoted executable plus `--tray` (no host args). At login the tray start
  loads `settings.txt` and `host-code.txt` in `show_app_with` and starts the remote desktop
  host, so the same pairing code and saved settings apply. If `desk_autostart` (**Share input
  at sign-in**) is on, the same `--tray` start also starts **Share input** with the saved
  desk settings. `enable_tray` clears
  `StartupApproved` so the in-app switch wins over Task Manager's Startup tab. When the app
  starts, `migrate_legacy_autostart` replaces an older hidden-host entry of ours
  (`is_own_host_command`: the `host` form and the same executable file name) with the tray
  entry; an entry for another executable name is left alone. The CLI's legacy custom host
  path still uses `autostart::prepare_host_args` (`--bind 0.0.0.0`, `--hidden` unless present)
  and `autostart::enable(host_args)`; a legacy hidden host has no window or tray icon and is
  not shown in the app. Custom options after `--` are one-shot: `autostart off` removes the
  entry without saving them. `reconcile` rewrites a moved executable path for both the
  `--tray` entry and legacy `host` entries, only for our own value, and never creates an
  entry or touches foreign values.
- **Icon:** `build.rs` sets `assets/rustunion.ico` as resource id 1 (`APP_ICON_RESOURCE`
  in `app_ui.rs` must match). The app window loads it at `SM_CXICON`/`SM_CXSMICON` with
  `LoadImageW`, sets the window class `hIcon`/`hIconSm` and sends `WM_SETICON`, falling back to
  `IDI_APPLICATION` only if the resource is missing. The notification-area icon loads the
  same embedded icon at `SM_CXSMICON` once and caches it. Winit windows (viewer, demo) use
  `window_attributes.with_window_icon(winutil::app_window_icon())`, which decodes
  `assets/icon-64.png`; winit sets only the small icon, and Windows falls back to the exe's
  icon resource for the big icon. Keep the sidebar "R" tile and the icon drawing alike.
- **Single instance:** a named mutex plus `FindWindowW("RustUnionMain", "RustUnion")`; a
  second normal launch posts `WM_APP_RESTORE` (and `WM_APP_NAVIGATE`, wparam = `Page` index,
  when started with `settings`), which also removes the tray icon when the window was hidden;
  `--tray` does not bring an existing window forward. `viewer` calls
  `app_ui::open_settings()` on `Ctrl+Alt+S`.
- **Data files:** `host-code.txt`, `viewer.txt`, `settings.txt` and `recent_pcs.tsv` are plain
  text under the data folder; keep the env overrides working for tests and portable use.
- **Remote desktop extras (protocol version 5):** all host-side extras are opt-in via
  `HostOptions { audio, clipboard, adaptive }` (defaults false/false/true; CLI `host` sets
  audio/clipboard from `--no-audio`/`--no-clipboard`, the app from `settings.txt`).
  **Audio:** `SystemAudioCapture` (WASAPI loopback on the default render endpoint) sends
  `AudioFormat { sample_rate, channels, bits: 16 }` then `AudioChunk { data }` ≤ 32,000 bytes;
  the viewer opens `AudioPlayer` on its default output and never plays in headless mode. A
  capture/playback failure logs a warning and leaves video running; handoff sets audio and
  clipboard false. **Clipboard:** portable `clipboard_sync::ClipboardSync` + Win32
  `SystemClipboard`, 200 ms poll, `ClipboardText { text }` 1..=65 000 UTF-8 bytes, no initial
  send, echo suppression; no images/files. **Files:** viewer drag-drop queues files
  (`queue_upload`), sends `FileOffer`/`FileChunk` (≤ 60,000 bytes)/`FileDone` one file at a
  time and accepts `FileAck`; host `FileReceiver` sanitizes the name, writes `.part` and
  renames, rejects > 8 GiB, saves to `%USERPROFILE%\Downloads\RustUnion` (or
  `data_dir\received`), uses ` (n)` on clashes; viewer→host only. **Adaptive:** host loop
  checks once per second, lowers the encoder target 15 %/s on frame drops down to
  `max(base/4, 300 kbit/s)`, raises 10 % every 5 s back to base; encoder reconfigured on the
  fly (`set_rates`). **Rate limiter:** `ratelimit::RateLimiter::new(5, 60 s, 60 s)` per peer IP
  in host and desk host; success clears failures. **Version:** host and viewer send `Version`
  after `StreamInfo` and compare; viewer title shows `host <ver>`/`update one PC`, host and
  desk only log. **Viewer shortcuts/stats:** title `NN fps · drops N · H264 <codec> · host
  <ver>`; F11 full screen, `Ctrl+Shift+P` pause input, `Ctrl+Shift+B` send back/close,
  `Ctrl+Shift+Q` release input; `--handoff` marks a handoff viewer and shows
  `Ctrl+Shift+B: send back`. **Recent PCs/WoL:** `recent.rs` stores up to 8 hosts in
  `recent_pcs.tsv`; `wol.rs` sends 3 magic packets to `255.255.255.255:9` and resolves a MAC
  with `SendARP`; **Connect** auto-wakes a saved MAC. **Tools:** `update_check` uses WinHTTP
  with a 5 s timeout to read `api.github.com/repos/cronner/RustUnion/releases/latest` and
  only compares versions; **Download page** opens a URL only after `valid_release_url`
  (`https://github.com/cronner/RustUnion/`, ≤ 512 chars); `restart_as_admin` re-runs the exe
  elevated (`runas`) with hidden `--elevated-restart` and posts `WM_CLOSE` after UAC success;
  `diagnostics::run_self_test` returns 10 checks; `logbuf` keeps the last 300 log lines in
  memory only. Tray menu id 3 (`TRAY_MENU_TOGGLE_DESK`) is dynamic (**Start Share input** /
  **Stop Share input** / **Stop Use input**).

## Testing rules

- Do not move the developer PC's real mouse or keyboard in tests. Use protocol-level test
  clients, `--record-input`, or synthetic window messages (`PostMessage`/`SendMessage`) at
  physical coordinates (logical values × window DPI / 96).
- Registry tests must use private key paths via `RUSTUNION_AUTOSTART_KEY` and
  `RUSTUNION_AUTOSTART_APPROVED_KEY` (unit tests or runtime) and a private
  `RUSTUNION_DATA_DIR`. Never write to the real `Run` value in tests; check at the end that
  the private keys were deleted and the real key is untouched.
- App UI runtime checks: launch `rustunion.exe` (or `rustunion.exe settings`) with the private
  env vars set, make the test process DPI aware, find the window by class `RustUnionMain` /
  title `RustUnion`, scale logical coordinates by `GetDpiForWindow / 96`, and capture client
  content by cropping the client area out of a `PrintWindow` bitmap of the full window (a
  GDI HDC from the test process cannot be used directly in the app process). Note the viewer
  opened from Connect is a child `rustunion.exe` process with its own window. Clean up all
  processes, temp data and private registry keys afterwards.
- Record what was actually exercised in `docs/guide.md` under **Verification status**; list
  what was not verified there instead of implying it was.

## Code conventions

- Rust idioms: `Result`/`Option`, `thiserror` in library-style errors, `String` errors at the
  UI/CLI boundary, descriptive log lines, comments for non-obvious invariants.
- `src/main.rs` keeps `#![forbid(unsafe_code)]`; Windows FFI lives in the library modules with
  `// SAFETY:` comments and `cfg(windows)` gates.
- Windows-only code is gated by module (`#[cfg(windows)] pub mod ...`), not per-function stubs
  where practical. Non-Windows builds must still compile the transport-independent modules
  (`config`, `desk`, `discovery`, `pairing`, `protocol`, `secure`, `settings`, `snapshot`,
  `textfield`).
- Match the existing `rustfmt` style (`.rustfmt.toml`, max width 100, edition 2024).
- Update `README.md` for user-facing behavior, `docs/guide.md` for details/options/security
  and verification, and `CHANGELOG.md` under `[Unreleased]` for every notable change. Bump
  the version only as part of a release.

## Release process

1. Pick the date version `YYYY.M.P` like Home Assistant: year, month without a leading zero,
   patch starting at `0` for the first release in a month and going up by one for each later
   release in the same month (for example `2026.12.0`, then `2026.12.1`). Update
   `Cargo.toml`, `installer/rustunion.iss` (`AppVersion`) and `README.md`/`docs/guide.md`
   asset names to it, and move `CHANGELOG.md` entries under
   the new version heading (Keep a Changelog format, `## [YYYY.M.P] - YYYY-MM-DD`). Releases
   up to 0.2.1 keep their old `0.x.y` headings and `v` tags. Cargo reads the year as the
   SemVer major, so each new year is a major step for Cargo; that is expected and harmless
   for this app.
2. Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and
   `cargo build --release`.
3. Commit, tag `YYYY.M.P` (no `v` prefix), and push `main` and the tag.
4. Build the assets, make the release notes from the matching `CHANGELOG.md` section, and
   create the release with GitHub CLI (Git Bash on Windows):

   ```sh
   export PATH="/c/Users/cronner/.cargo/bin:$PATH"
   cargo build --release
   rm -rf dist pack && mkdir -p dist pack
   cp target/release/rustunion.exe dist/rustunion.exe
   cp target/release/rustunion.exe README.md LICENSE CHANGELOG.md pack/
   mkdir -p pack/docs && cp docs/guide.md docs/desk-two-pc-test.md pack/docs/
   powershell.exe -NoProfile -Command "Compress-Archive -Path 'pack/*' -DestinationPath 'dist/rustunion-YYYY.M.P-windows-x64.zip' -Force"
   rm -rf pack
   ISCC.exe installer\rustunion.iss
   awk '/^## \[YYYY.M.P\]/{flag=1; next} /^## \[/{flag=0} flag' CHANGELOG.md > /tmp/rustunion-release-notes.md
   gh release create YYYY.M.P dist/rustunion.exe dist/rustunion-YYYY.M.P-windows-x64.zip \
     dist/rustunion-YYYY.M.P-windows-x64-setup.exe \
     --title "RustUnion YYYY.M.P" --notes-file /tmp/rustunion-release-notes.md
   ```

   Replace `YYYY.M.P` with the version (for example `2026.12.0`). The zip contains
   `rustunion.exe`, `README.md`, `LICENSE`, `CHANGELOG.md`, `docs/guide.md` and
   `docs/desk-two-pc-test.md`. `ISCC.exe` is the Inno Setup compiler (6.3 or newer, for
   example `C:\Program Files (x86)\Inno Setup 6\ISCC.exe`). `dist/` is ignored by git; if a
   release already exists, replace its assets with `gh release upload YYYY.M.P
   dist/rustunion.exe dist/rustunion-YYYY.M.P-windows-x64.zip
   dist/rustunion-YYYY.M.P-windows-x64-setup.exe --clobber`.
5. Check the release page: the tag matches `Cargo.toml` and `installer/rustunion.iss`, the
   notes match the CHANGELOG section, the zip contains the guide, and all three assets
   download. Do not claim a CI or release workflow exists; the repository currently has
   none.

## Known limits

- Remote desktop and mouse & keyboard sharing are separate tasks that run independently and
  can be used at the same time; one mouse & keyboard task (share input or use input) at a
  time per PC. Autostart starts the remote desktop host; **Share input at sign-in**
  (`desk_autostart`, off by default) also starts **Share input** from the same tray start.
- One viewer at a time. Remote desktop has optional system audio and clipboard text sync
  (both sides, 65 000 bytes per copy) when enabled on the host (`--no-audio` /
  `--no-clipboard` turn them off; the app enables them from `settings.txt`), and
  viewer→host drag-drop file upload (≤ 8 GiB per file, saved under
  `%USERPROFILE%\Downloads\RustUnion` or `data_dir\received`); no host→viewer transfer, no
  images/files over the clipboard. Desk mode syncs plain text both ways while connected and
  sends the sharing PC's system audio to the PC with control while it has control (on by
  default; `desk_audio` / **System audio** switch and `--no-audio` turn it off); it has
  no file transfer, and handoff sessions run without their own audio, clipboard or file
  upload (handoff host sets audio/clipboard false; handed-off window sound is part of the
  sharing PC's system audio). Window move between PCs exists only in
  desk mode: it streams the original window in a viewer window (the source window stays
  hidden on the sharing PC) and handles one window at a time.
- Transport encryption is on by default and can be turned off per PC (**Encrypt connections**
  / `encryption` in `settings.txt` / `--no-encryption` on `host`, `view`, `desk share`,
  `desk connect`). With it off the Noise handshake still checks the pairing code and yields
  the confirmation code, but all session data travels in clear text (and desk first-contact
  `Paired` is sent in clear). Both PCs must use the same setting; a mismatch fails with
  `SecureError::EncryptionMismatch` on both sides (older peers always encrypt). The setting
  is read when a host or desk task starts; spawned viewer and handoff children follow it.
- Failed handshakes are rate-limited on stream and desk hosts: 5 failures in 60 s locks that
  peer IP out for 60 s (a success clears the count). Keep ports 4252 and 4260 on a trusted
  LAN and do not expose them to the internet. Discovery is unauthenticated UDP broadcast on
  4252/4260: replies are spoofable, reveal the computer name, service, TCP port and edge to
  the local network, and work only on the same broadcast domain. It advertises the
  name/ports only; the pairing code is never sent.
- Not done/skipped: code signing (only documented, needs a certificate); accessibility; mixed
  multi-monitor share-all and live monitor switching (each source is shared separately);
  multiple handed-off windows and a remembered handoff viewer size; per-frame latency in the
  viewer title; viewer upload progress is console log only; ARM64 `cargo check --target
  aarch64-pc-windows-msvc` passes, but there is no ARM64 release build or runtime test.
- Changes in 2027.1.5 (desk protocol 7: system audio in desk mode; transport encryption can be
  turned off; desk mode keeps control while the secure desktop is open; desk bottom edge
  enters at the bottom; less copying, CPU and RAM in streaming, desk mode and the app window;
  atomic settings and host-code saves; capped approval queue) are covered by unit tests and
  loopback tests on one PC only; real sound, plaintext traffic on a LAN, a real UAC prompt,
  physical edge crossing, measured CPU/RAM and the painted app window were not verified. See
  `docs/desk-two-pc-test.md` for the manual checklist.
- Changes in 2027.1.4 (stream protocol 5, desk protocol 6: version exchange and mismatch
  warnings, optional WASAPI loopback audio, remote desktop clipboard text, viewer→host
  drag-drop file upload, adaptive bitrate, failed-handshake rate limiter, three Settings tabs
  with Tools (update check, restart as administrator, self-test, in-memory log), recent PCs
  with Wake-on-LAN, dynamic tray menu, Share input at sign-in, viewer shortcuts/stats) are
  covered by unit tests and loopback tests on one PC only; GUI, audio, real clipboard,
  drag-drop, Wake-on-LAN, UAC and update-network behavior have not been exercised on a
  desktop or on two real PCs. Real audio output, WOL waking a sleeping PC, UAC elevation,
  GitHub network responses, elevated restart and sign-in autostart remain unverified; see
  `docs/desk-two-pc-test.md` for the manual checklist.
- Pairing code and viewer profile are stored in plain text; there is no certificate pairing.
- Elevated windows ignore synthetic input from a non-elevated host (Windows UIPI), in remote
  desktop and desk mode. The secure desktop (UAC, lock screen) cannot be controlled. In desk
  mode the client keeps control while the secure desktop is up and resumes input when it
  closes; `Ctrl+Alt+Q` on the sharing PC ends control.
- Desk mode relies on global hooks and `SendInput`: some games/anti-cheat block synthetic
  input, and full-screen exclusive games may not react.
- No code was taken from RustDesk (AGPL-3.0) because combining it with GPL-3.0-or-later would
  put the app under AGPL-3.0's network source offer; RustDesk also has no edge KVM or window
  handoff. Desk mode follows the GPL-compatible DeskUnion hook flow with attribution.
- Changes in 2026.12.5 (16-character pairing codes and **New code**, Settings
  tabs, layout-aware key input, no periodic IDR with a two-frame queue, handoff window
  tracking, logical-pixel/absolute pointer movement, minimize to the notification area,
  **Start with Windows** in the notification area, the reconnect `Disconnected` event and the
  Windows installer) are unit-tested on one PC; the installer was built and silently
  installed and uninstalled on one PC. They have not yet been verified on two real PCs. Real latency,
  Danish input through the viewer or desk link, **New code** restarting running sharing,
  pointer speed across different display scalings/mouse settings, and a physical window
  drag across the edge still need the two-PC checklist. The notification-area icon/menu,
  minimizing/restoring, the `--tray` start and a real Windows login with the tray entry were
  not exercised on the desktop.
- Two real PCs over a real LAN were verified on 2026-12-29 (release 2026.12.4): `AI-PC`
  (Windows 11 IoT Enterprise LTSC 26100, 150% DPI) hosting and `cronner-pc` (Windows 11 Pro
  10.0.26300, 100% DPI) viewing, remote desktop and desk link at the same time, app **Find**
  for the desk host, footers/status lines, stop independence (host remote desktop stop,
  client Use input stop, host Share input stop, viewer `WM_CLOSE`), and viewer reconnect.
  No physical mouse or keyboard was moved.
- Not verified: physical desk-mode edge crossing/injection/`Ctrl+Alt+Q`, window handoff,
  clipboard transfer through the real Windows clipboard, hardware H.264 decoding in the
  viewer, real physical input injection (remote desktop or desk), real Windows login with
  autostart, the notification-area icon/menu and Start with Windows tray start on a physical
  desktop, the installer's interactive wizard, optional desktop shortcut and Start with
  Windows task, installer updates and uninstall of an autostart entry, the `Ctrl+Alt+S` chord
  from physical keys, multi-monitor layouts, DPI scaling
  other than 100% and 150%, older Windows builds, CLI `discover`/remote desktop **Find**
  on two PCs, and two-PC runs other than the 2026-12-29 `AI-PC` host → `cronner-pc` client
  LAN run (reverse direction, Wi-Fi/VLAN, Public firewall profile). Keep this list honest.
  `docs/desk-two-pc-test.md` has the step list and the remaining physical checklist.
- Fixed after the 2026-12-29 two-PC run (not yet re-tested on two PCs): when the sharing PC
  stops **Share input**, the client's **Use input** page used to keep showing `Connected to
  ...` and `Mouse & keyboard: In use` while the desk thread retried, instead of `Connection
  lost. Retrying...`. Cause: the client reconnect error path in `desk_win.rs` did not emit
  `DeskEvent::Disconnected` when `reconnect` is true; it now emits it. Remote desktop was not
  affected.
