# RustUnion user guide

RustUnion is a standalone Windows remote desktop app written in Rust. It streams a single
window or a whole display from one Windows PC to another, lets the viewer control the host with
its own mouse and keyboard, and reconnects on its own when the host is off or the connection
drops. Everything is inside the one `rustunion.exe`: screen capture, H.264 encoding and decoding,
encryption, pairing, the viewer window, input injection, the settings window and automatic
reconnect.

Its encrypted TCP channel (default port 4252) carries video, input and keepalives. RustUnion
has no external service, no installer and no runtime to install.

## How it works

```mermaid
flowchart LR
    subgraph Host[Host PC]
        Win[Window or display] --> WGC[Windows Graphics Capture<br/>kessel-video]
        WGC --> Enc[H.264 encoder<br/>Media Foundation MFT]
        Enc --> Chunk[Chunk + Noise encrypt]
        Chunk --> Tcp[TCP 4252]
        Input[SendInput<br/>mouse + keyboard] --> Desk[Windows desktop]
        Tcp -. encrypted input + keepalive .-> Input
    end
    subgraph Viewer[Viewer PC]
        Tcp --> Dec[Noise decrypt + reassemble]
        Dec --> Decode[H.264 decoder<br/>Media Foundation MFT]
        Decode --> Show[winit + softbuffer window<br/>or --headless]
        Mouse[Local mouse + keyboard] --> Send[InputQueue<br/>remote control]
        Send -.-> Tcp
    end
```

- **Capture and codecs** come from [`kessel-video`](https://crates.io/crates/kessel-video) 0.1.10
  (MIT OR Apache-2.0): Windows Graphics Capture into BGRA frames, H.264 Constrained Baseline
  through Media Foundation, hardware MFT preferred with the Microsoft software MFT as fallback.
  Frames are Annex B access units with SPS/PPS before every IDR and no B-frames.
- **Transport** is a separate TCP connection. Before any stream data, both sides run the Noise
  protocol pattern `Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s` with a 32-byte key derived from the
  120-bit pairing code. Every later message is encrypted and authenticated. H.264 access units
  are split into chunks of at most 60,000 bytes so each fits one Noise message (65,535 bytes).
  Protocol version 2 adds remote input messages and keepalives.
- **Backpressure**: a bounded queue holds four encoded frames between the capture thread and the
  network thread. When it is full, whole frames are dropped and a fresh IDR is requested; the
  viewer never receives a frame that references a dropped one. The gate that enforces this is
  unit-tested (`FrameGate`). The viewer can request an IDR with `RequestKeyframe` if its decoder
  reports an error or overflows.
- **Viewer display** uses `winit` 0.30 and `softbuffer` 0.4. The decoded BGRA frame is scaled to
  fill the window with its aspect ratio kept. While disconnected, the last frame stays visible
  dimmed with an amber bar across the top and the title bar shows the retry state.
- **Keepalive and timeout**: both sides send `KeepAlive` every 2 seconds and treat 8 seconds
  without any message from the peer as a dead connection. A connection that dies silently is
  therefore noticed in about 8 seconds; a refused connection is noticed at once.
- **Automatic reconnect**: the windowed viewer retries forever (default) with delays of 0.25,
  0.5, 1, 2, 4 and then 5 seconds. The host keeps the same pairing code across restarts, so a
  viewer reconnects by itself after the host PC has been turned off and on again. The viewer
  window stays open, shows the dimmed last frame and reconnects when the host returns.

## Requirements

- Windows 10 version 1903 or newer (Windows 11 recommended). Capture and H.264 use Media
  Foundation; on Windows N editions without Media Foundation the host or viewer fails with a
  clear error from `kessel-video` unless the Media Feature Pack is installed.
- Build with Rust stable, the MSVC toolchain and a GPU driver that provides an H.264 MFT.
  `--software` forces the Microsoft software H.264 encoder or decoder; it worked on the
  development PC as well.
- Use a **release** build for real-time frame rates:

```sh
cargo build --release
```

The binary is `target/release/rustunion.exe` on Windows. A debug build runs, but the pixel
conversion path is far slower (about 6–7 fps instead of about 25–29 fps on the development PC).

## Saved pairing code and viewer profile

Both programs keep small text files in `%LOCALAPPDATA%\RustUnion` (overridable with the
environment variable `RUSTUNION_DATA_DIR`):

- `host-code.txt` — the host's pairing code. A host started without `--code` creates it on first
  start and reuses it after a restart, so viewers can reconnect automatically. `--code` uses the
  given code for this run and does not change the saved file.
- `viewer.txt` — the last viewer address and pairing code, saved when both values are given on
the command line (before the first connection attempt). Afterwards `rustunion view`
without arguments reuses them.

The pairing code is stored in **plain text** in the per-user profile folder. Anyone who can read
that file can connect to the host while it runs. Both files are only as private as the Windows
user profile. Delete them to reset the saved code or connection.

## Quick start on one PC (loopback)

Use three terminals, all in the repository root:

```sh
# Terminal 1: an animated test window titled "RustUnion Demo" (Esc closes it)
./target/release/rustunion.exe demo

# Terminal 2: stream the primary display by default, or pick a window with --window
./target/release/rustunion.exe host --window "RustUnion Demo"
# The host prints a pairing code such as ABCD-EFGH-IJKL-MNOP-QRST-UVWX and saves it.

# Terminal 3: open the viewer control window and paste the code
./target/release/rustunion.exe view 127.0.0.1:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
```

The next time, `rustunion.exe view` alone reuses the saved address and code.

Without `window` or `--id`, `host` streams the primary display (`monitor:0`) with the cursor
drawn (`--no-cursor` removes it) and accepts remote input (`--no-input` gives view-only mode).
Without a viewer window (for scripts and smoke tests):

```sh
./target/release/rustunion.exe view 127.0.0.1:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX \
  --headless --exit-after-frames 60 --timeout 30 --snapshot snapshot.png
```

Use `--reconnect` with `--headless` to make the headless viewer retry like the window does.

## Two-PC use

1. On the PC that shares its screen (host), choose the source. Run:

   ```sh
   .\rustunion.exe host --bind 0.0.0.0
   ```

   This shares the primary display. Use `--window "Notepad"` (exact title or a unique
   case-insensitive substring) or `--id monitor:0` / `--id window:<hwnd>` from `list` to choose
   something else. `--bind 0.0.0.0` is needed because the default `127.0.0.1` only accepts local
   connections. Allow TCP port 4252 (or the port chosen with `--port`) through Windows Defender
   Firewall on private networks when Windows asks. The host prints its pairing code.
2. On the other PC (viewer), run:

   ```sh
   .\rustunion.exe view 192.168.1.20:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
   ```

   Replace the address with the host's LAN address. There is no port forwarding and no NAT
   traversal: the viewer dials the host, so both PCs must reach each other on the LAN.

The viewer window opens immediately. If the host is off or unreachable it says
`connecting ...` / `reconnecting in N s` in the title bar and keeps trying. When the host comes
back it connects by itself and shows the stream. If the host PC is rebooted, start the host
again without `--code` (or with the same `--code`) and use the saved `host-code.txt`; the viewer
reconnects on its own.

### Leaving the viewer

- `Ctrl+Alt+Q` closes the viewer window locally. The host then releases every key and mouse
  button it still holds.
- `Esc` is sent to the host as a normal key, so the remote program receives it.
- Closing the viewer window with the mouse or `Alt+F4` behaves like `Ctrl+Alt+Q`.
- `--no-reconnect` makes the windowed viewer exit instead of retrying when the host disconnects.
- `--fullscreen` opens the window borderless full screen.

The host keeps listening for the next viewer after a session ends unless it was started with
`--once`. Only one viewer is served at a time.

## Remote mouse and keyboard

While the viewer window has focus and the host accepts input, the viewer forwards:

- pointer movement (normalised to the video area, so letterbox bars are ignored);
- left, right, middle, Back (X1) and Forward (X2) mouse buttons;
- wheel and horizontal wheel (touchpad pixel deltas are accumulated into wheel notches);
- keyboard keys as Windows set-1 scan codes, including extended keys (arrows, Insert, Delete,
  Home, End, Page Up/Down, Right Ctrl/Alt, numpad Enter, Windows keys) and auto-repeat.

**Dragging windows:** press and hold the left mouse button on the host window (for example its
title bar), move, and release. The button-down, every move and the button-up are sent in order
and injected with `SendInput`, so you can move and resize windows, select text, drag scrollbars
and drag-and-drop on the host desktop. While a button is held, the pointer is clamped to the
edge of the video if you move outside the video area or the viewer window, and the release is
still sent if it happens outside. This lets you drag a window farther than the viewer window
edge in several steps. `Alt+Tab`, `Win` and other modifier combinations are forwarded the same
way. Note that the drag only moves windows on the host PC's own desktop; it does not move a
window between the two PCs' separate desktops.

When no button is held, the host refreshes a window target's rectangle (the visible frame from
DWM extended frame bounds, with `GetWindowRect` as fallback) before each event. During a drag
the rectangle is frozen at the button-down moment and refreshed after the last button is
released, so dragging the captured window itself does not shift the coordinate mapping under
the pointer. A monitor target uses the monitor rectangle from the start of the session, so a
window dragged to the edge of the captured monitor stops at that edge.

When the viewer window loses focus it sends `InputReset`, and the host releases every key and
button it believes is held. The host also releases everything when a session ends or the viewer
vanishes, so a disconnect cannot leave a modifier stuck on the host.

`--record-input FILE` makes the host log the decoded input events to `FILE` instead of injecting
them. It is meant for diagnostics and tests and never moves the local mouse or keyboard.

Input mapping details and limits:

- `monitor:<n>` input aims at the monitor rectangle from Windows `EnumDisplayMonitors` (the same
  ordering `list` uses for displays). `window:<hwnd>` aims at that window's rectangle as it is
  when each event arrives. Coordinates are mapped through the host's virtual desktop, so scaled
  displays get the full physical area.
- Elevated (administrator) windows and the secure desktop ignore synthetic input from a
  non-elevated host because of Windows UIPI. Run the host elevated if you need to control
  elevated windows, or expect clicks and keys there to do nothing.
- `Ctrl+Alt+Del` cannot be sent (Windows only accepts it from the secure attention sequence).
- Keys that are not in the scan-code table (some media keys, Pause, and many international
  keys) are ignored. Character output depends on the host's keyboard layout; the viewer sends
  physical key positions, not characters.

## Options

### Host

| Option | Default | Meaning |
|---|---|---|
| `--window <title>` | – | Window title, exact title, or unique case-insensitive substring |
| `--id <id>` | – | Source id from `list` (`window:<hwnd>` or `monitor:<n>`); also selects displays |
| `--bind <ip>` | `127.0.0.1` | Listen address; `0.0.0.0` accepts other PCs |
| `--port <port>` | `4252` | TCP listen port |
| `--fps <n>` | `30` | Target frame rate, 1–60 |
| `--bitrate-mbps <n>` | `8` | Target H.264 bitrate, 1–100 Mbit/s |
| `--max-size <WxH>` | `1920x1080` | Downscale larger sources to fit this box |
| `--no-cursor` | off | Do not draw the mouse cursor in display captures |
| `--no-input` | off | Do not accept remote mouse and keyboard input (view-only host) |
| `--record-input <file>` | – | Log received input to the file instead of injecting it (cannot be combined with `--no-input`) |
| `--software` | off | Force the software H.264 encoder |
| `--once` | off | Exit after the first viewer session instead of waiting for the next viewer |
| `--hidden` | off | Detach from the console window (used by autostart) |
| `--code <code>` | saved code | Use this pairing code for this run without changing the saved code |

Without `--window` and `--id`, the host shares the primary display (`monitor:0`). Without
`--code`, it loads or creates the pairing code in `host-code.txt`.

### Viewer

| Option | Default | Meaning |
|---|---|---|
| `<HOST:PORT>` | saved address | Host address, for example `192.168.1.20:4252` |
| `--code <code>` | saved code | Pairing code shown by the host (dashes and spaces are optional) |
| `--headless` | off | Decode and count frames without opening a window |
| `--exit-after-frames <n>` | – | Stop after `n` decoded frames |
| `--snapshot <file.png>` | – | Save the last decoded frame as a PNG |
| `--software` | off | Force the software H.264 decoder |
| `--timeout <seconds>` | – | Headless safety timeout |
| `--reconnect` | off in headless, on in a window | Retry when the host is unreachable or disconnects |
| `--no-reconnect` | off | Exit instead of retrying when the host is unreachable or disconnects |
| `--fullscreen` | off | Open the viewer window in borderless full screen |

The windowed viewer reconnects by default and keeps the window open. Headless mode is one-shot
unless `--reconnect` is given. Both print a summary at the end; with reconnects it includes the
total frames across all sessions and the number of reconnects.

### Autostart with Windows

The host can start together with Windows. Turn it on or off in the app:

- Run `rustunion` with no arguments (or `rustunion settings`), or press
  **Ctrl+Alt+S** in the viewer window, to open the app's settings window and turn on **Start
  host with Windows** (or click the switch card).
- `rustunion autostart status|on|off` gives the same switch on the command line for
  scripts (`status` is the default when no action is given).

The switch applies at once and is saved for the current user; no administrator rights are
needed. When it is on, Windows starts `rustunion.exe host --bind 0.0.0.0 --hidden` at
login: the primary display is shared on port 4252 with remote input enabled, using the saved
pairing code (`host-code.txt` in the data folder). The host runs hidden in the background
without a console window or tray icon. `autostart status` shows the stored command. To stop a
hidden host, turn the switch off and end `rustunion.exe` in Task Manager (or sign out).
Start `rustunion host --bind 0.0.0.0` without `--hidden` when you want to see the pairing
code and log in a console window.

The CLI can store extra `host` options after `--`; `--bind 0.0.0.0` and `--hidden` are added
automatically unless they are given. The options are checked with the same parser as `host`
before they are saved (for example, `--port 0` and a malformed `--code` are rejected):

```sh
rustunion autostart on -- --port 4300 --fps 60 --no-input
```

The switch keeps custom `host` options stored in the entry: turning it off remembers them in
`autostart-args.txt` in the data folder and turning it on applies them again (with the current
executable path); without stored options it uses the default command above. The settings window
uses the same dark palette and amber accent as the viewer: a heading, one switch card with the
toggle on the right, two aligned info rows and Close at the bottom right. The first info row
shows the host options that apply at sign-in, or that will apply when the switch is turned on
(including remembered custom options), and the second shows the pairing-code file; long options
are shortened with an ellipsis. It works with mouse and keyboard: click the card or Close, Tab
moves focus, Space/Enter activates, and Esc closes the window. The entry is a single value named
`RustUnionHost` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; only that
value is touched. If the entry is turned off in Task Manager's Startup tab, `autostart status`
reports it as off and turning
the in-app switch on clears that choice. The host refreshes the stored path by itself when it
starts from a new location (same executable name): the old path is replaced and the `host`
options are kept. You can also run `autostart on` again after moving `rustunion.exe`.

## Security and limitations

- The pairing code is 120 random bits shown as 24 base32 characters. Anyone who knows it can
  connect, view and control the host while the host runs, so share it over a trusted channel.
  The host code and the viewer profile are saved in plain text under
  `%LOCALAPPDATA%\RustUnion`; delete those files to reset them. There are no long-term
  identities, certificate pairing or per-client authorisation list.
- The listening host accepts connections one at a time and has no attempt rate limit. Each
  handshake has a total 8-second deadline (it cannot be stretched by trickling bytes), but the
  single-threaded accept loop means repeated or slow connection attempts can delay the next
  legitimate viewer. Keep port 4252 on the LAN and do not expose it to the internet.
- One viewer at a time. A new viewer gets a fresh capture session. The host reuses the same
  pairing code until the saved file is deleted or `--code` is given.
- On a silent network drop (for example a pulled cable) the host notices after about 8 seconds
  (keepalives run every 2 seconds) and releases every held key and button then. The viewer's
  input queue drops old pointer moves first and then old presses when a slow connection fills
  it, so releases are kept as long as possible; a stall longer than the queue can cover can
  still delay a release.
- Remote input has no extra authentication beyond the pairing code; anyone with the code gets
  full mouse and keyboard control of the host unless `--no-input` is set.
- Video and input only. There is no audio, clipboard, file transfer or cross-PC window move.
- Window capture through `kessel-video`/Windows Graphics Capture includes the window frame and
  title bar; a crop to the client area is future work.
- The host's input thread sets per-monitor DPI awareness so monitor and window rectangles are
  in physical pixels. The sizes printed by `list` can still differ from the physical capture
  size on scaled displays; the coded size from `StreamInfo` is authoritative, and the viewer
  scales to fit its window and resizes once to the stream size unless it is full screen.
- A static window produces only an initial frame (and periodic IDRs once input frames arrive);
  Windows Graphics Capture delivers frames when the window content changes.
- The viewer window is software-rendered with `softbuffer` and uses nearest-neighbour scaling.
- Autostart is controlled in the app's settings window (`rustunion settings` or
  Ctrl+Alt+S in the viewer) and stored under the per-user `Run` key. The host runs hidden at
  login with no tray icon, so stopping it needs Task Manager (or turning the switch off and
  ending the process). Log lines are not saved to a file. Keep the pairing code file if viewers
  should reconnect after a reboot. The settings window is custom-drawn with GDI: its switch
  and Close button are not exposed to screen readers (UI Automation/MSAA) and do not follow
  Windows high-contrast themes or the Windows text-size setting.

## Heritage and design notes

RustUnion began as the standalone `deskunion-window` crate in
[DeskUnion](https://github.com/luminusOS/deskunion), whose main connection is a single
DTLS-over-UDP association on port 4242 for input, clipboard and audio. Putting variable-bitrate
H.264 video on that datagram path would need fragmentation, congestion control and flow
control inside the protocol, so the window-streaming feature used its own encrypted TCP stream.
RustUnion keeps that design as its own app: one TCP channel for video, input and keepalives,
with no dependency on DeskUnion.

## Next steps

- Allow several viewers, per-viewer input permission, and a jitter/latency readout.
- Optional client-area crop for window capture and a hardware overlay renderer for 4K/60 fps.
- Optional transfer of clipboard and files between the two PCs.
- A saved-connections list and quality presets in the viewer.
- Screen-reader names and roles (UI Automation) and high-contrast support for the settings
  window.

## Dependencies and license

RustUnion is licensed under GPL-3.0-or-later. All dependencies are compatible with that license:
`kessel-video` (MIT OR Apache-2.0), `snow` (Apache-2.0 OR MIT), `winit` (Apache-2.0),
`softbuffer` (MIT OR Apache-2.0), `windows` (MIT OR Apache-2.0), `png` (MIT OR Apache-2.0),
`sha2` (MIT OR Apache-2.0), `getrandom` (MIT OR Apache-2.0), `clap` (MIT OR Apache-2.0),
`thiserror` (MIT OR Apache-2.0), `log`/`env_logger` (MIT OR Apache-2.0).

## Verification status

Verified on the development PC (Windows 11, one machine, loopback, release build 0.1.0):

- `cargo test` — 58 unit tests: pairing code parsing and keys, protocol encode/decode, input
  validation and roundtrips, keepalive timing, multi-chunk reassembly, Noise
  handshake/roundtrip/wrong-code rejection over real loopback TCP sockets, PNG snapshot
  writing, demo pattern, blit scaling/letterboxing/dimming, retry backoff and total
  aggregation, viewer titles, local viewer shortcuts, input queue coalescing and
  release-preserving eviction, scan-code table, pointer mapping with drag clamping, wheel
  accumulation, monitor/window input rectangles, record mode input logging and release,
  autostart command quoting/default args and registry round-trip with the StartupApproved
  on/off value, moved-path reconcile, in-app switch keeping custom host options across off/on
  and the options shown in the settings window, and the keyframe/backpressure gate state
  machine.
- `cargo clippy --all-targets -- -D warnings` and `cargo build --release` pass.
  `rustunion.exe --version` prints `rustunion 0.1.0`, and `--help` lists all six subcommands.
- **One-shot encrypted loopback stream**: the host streamed `RustUnion Demo` at 570×360 @
  30 fps with the Intel Quick Sync hardware H.264 encoder. The headless viewer decoded 30
  frames (32 received, 1 keyframe, 0 decode errors, software decoder) and saved a 570×360 PNG
  snapshot.
- **Settings window**: `rustunion settings` opened the custom-drawn dark window at 150%
  display scaling with private registry test keys. Screenshots of the off, on, custom-options
  and error states were checked: title bar `RustUnion — Settings`, heading, switch card with
  the amber toggle on the right, aligned info rows and Close button all fit inside the logical
  520×300 client area without clipping or overlap. A script sent window messages (not physical
  mouse or keyboard input): the window first showed the switch off with no login entry;
  clicking the card turned it on and wrote
  `"<path>\rustunion.exe" host --bind 0.0.0.0 --hidden`; a repeated Space keydown
  (auto-repeat bit set) did nothing; Tab moved focus to Close and Enter closed the window with
  exit code 0. A second run started with the entry written by
  `autostart on -- --port 4300 --fps 60 --no-input`: the window showed
  `host --bind 0.0.0.0 --port 4300 --fps 60 --no-inpu…` (ellipsis), a card click turned it off,
  removed the `Run` value and saved the options in `autostart-args.txt`, and the next click
  turned it on again with the custom command restored and the file removed. Clicking Close
  ended the process with exit code 0. An invalid private registry key path showed the inline
  error `Could not read the setting: ...` on one line without covering the Close button, and
  Esc closed it with exit code 0. All private test keys were deleted and the real `Run` value
  was absent afterwards.

Not verified:

- A session between two physically separate Windows PCs, through a real LAN and firewall.
- A hardware H.264 decoder in the viewer (the viewer selected the software decoder on the
  development PC).
- Real physical mouse and keyboard input from the viewer into the host desktop, including
  actually dragging a window with `SendInput`. Input mapping, record mode and release-on-reset
  are covered by unit tests; UIPI/elevated windows and the host's real screen mapping need a
  two-PC check.
- A real Windows login/logout with autostart on, including the detached console of
  `host --hidden`. The login entry and StartupApproved handling are covered by unit tests with
  private test keys; the settings window check above used synthetic messages.
- Opening the settings window with `Ctrl+Alt+S` from a physical keyboard (the chord matching
  is unit-tested and the window was opened with `rustunion settings`). `Ctrl+Alt+Q`,
  `--fullscreen`, and clicking Close with a physical mouse were not exercised.
- DPI scaling above 150% (for example 200%), older Windows 10/11 DWM title-bar colors, and
  Windows N editions without the Media Feature Pack.
- Screen-reader access to the custom-drawn settings controls, Windows high-contrast themes and
  the Windows text-size setting.
- Rendered performance on other GPUs, 4K sources or 60 fps targets.
- Capture of elevated (UAC) or DRM-protected windows.
