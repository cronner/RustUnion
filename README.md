# RustUnion

**RustUnion** is a standalone Windows remote desktop app written in Rust. It streams a window
or a whole display from one Windows PC to another, lets the viewer control the host with its
own mouse and keyboard, and reconnects by itself when the host restarts or the network drops.
Everything is in one `rustunion.exe`: capture, H.264 encoding and decoding, encryption,
pairing, the viewer window, input injection, the app window and Windows autostart.

> **Status:** 2026.12.3, tested on one Windows 11 PC over loopback. A session between two separate
> PCs, real physical input injection, real edge crossing between two PCs, clipboard transfer
> between two PCs, LAN auto discovery across two PCs and a real Windows login with autostart
> have not been verified yet. See [Verification](#verification).
>
> Versions are dated like Home Assistant (`YYYY.M.P`: year, month without a leading zero,
> patch). The patch starts at `0` for the first release in a month and goes up by one for
> each later release in the same month (for example `2026.12.0`, then `2026.12.1`;
> January 2027 starts at `2027.1.0`). See [Versioning](docs/guide.md#versioning).

## Features

- **App window with five pages** (dark theme, amber accent, custom-drawn, no console window):
  - **Share** — start and stop sharing, pick a display or window from the live source list,
    see the pairing code and LAN address with copy buttons, and watch the host status
    (waiting, viewer connected, streaming).
  - **Connect** — enter the host address and pairing code (or click **Find** to locate a host
    on your local network) and open the viewer; full-screen toggle and built-in tips.
  - **Desk** — share this PC's mouse, keyboard and copied text at a chosen screen edge
    (**Share**), or connect to a PC that shares (**Connect**, with a **Find** button that
    fills in the sharing PC's address); shows the desk status and pairing code.
  - **Displays** — your real Windows screen arrangement drawn to scale; click a display tile
    to choose what to share and start or stop sharing from there.
  - **Settings** — port, Allow other PCs, Remote control, Show cursor, Software encoder,
    **Start host with Windows**, frame rate (15/24/30/60), bitrate (2–32 Mbit/s), maximum size
    (720p to 4K) and viewer options.
- **App icon:** an amber rounded tile with a dark bold "R", the same mark as the sidebar
  logo. It is embedded in `rustunion.exe` for the Explorer file icon and the taskbar button,
  and set as the window icon on the app window, the viewer and the demo window.
- **Desk mode (software KVM):** the PC with the physical mouse and keyboard listens on TCP
  port 4260 (encrypted with the same Noise handshake and pairing code). Move the pointer out
  of the chosen screen edge and the other PC takes over mouse and keyboard with
  `SendInput`; move its pointer back to its edge (or press `Ctrl+Alt+Q` on the sharing PC) to
  get control back. No video window is involved while you just share input.
- **Drag windows between PCs (Desk mode):** start dragging a window by its title bar and
  cross the edge; the window disappears on the sharing PC, appears in a viewer window near
  the other PC's edge and accepts the shared mouse and keyboard. Drag that viewer window to
  the screen edge (or close it) to send the window back to the sharing PC.
- **Copy and paste (Desk mode):** plain text copied on either PC (`Ctrl+C`) goes over the
  encrypted desk link and lands on the other PC's clipboard, ready for `Ctrl+V` there. It
  works both ways while the link is connected, up to 65 000 bytes (about 64 KiB) per copy,
  text only. Existing clipboard content is not sent when the link connects, and text received
  from the other PC is not echoed back.
- **LAN auto discovery:** no need to look up the other PC's IP address. A streaming host or
  desk sharing that listens on a LAN address (`--bind 0.0.0.0`, or **Allow other PCs** in the
  app) answers a small UDP broadcast request on UDP 4252 (streaming host) or UDP 4260 (desk
  sharing). **Find** on the Connect and Desk pages fills in the found PC's address;
  `rustunion discover` lists every RustUnion PC on the local network with its address, and
  `desk connect` and `view` work without an address when exactly one answers. Replies never
  contain the pairing code, and every connection still needs it.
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
- **Autostart with Windows:** the switch on the Settings page (or `autostart on|off`) starts
  the host at login, hidden in the background, with the port, video and input options from
  the saved app settings.
- **CLI for scripts:** `list`, `host`, `view`, `desk share|connect`, `discover`, `demo`,
  `settings` and `autostart status|on|off`.
  The binary is a GUI program, so double-clicking it never opens a console; command-line runs
  from `cmd.exe`, PowerShell, Git Bash or scripts still print their output. In an interactive
  `cmd.exe` window the prompt returns at once while the output still prints; PowerShell, Git
  Bash, pipes and scripts wait as usual.

## Download and install

1. Download `rustunion.exe` (or the zip with docs) from the
   [latest release](https://github.com/cronner/RustUnion/releases/latest).
2. Put `rustunion.exe` in any folder. There is no installer and no runtime to install.
3. Requirements: Windows 10 version 1903 or newer (Windows 11 recommended). On Windows N
   editions, install the Media Feature Pack for H.264.
4. On the host PC, allow TCP port 4252 (or your port) on private networks when Windows
   Defender Firewall asks. For auto discovery, allow UDP ports 4252 and 4260 on the private
   network too (allow `rustunion.exe`, or the ports, inbound).

## Quick start

### With the app window

1. Start `rustunion.exe` (double-click, or run `rustunion` with no arguments). The app opens
   on **Share**.
2. Pick a display or window under **What to share** and click **Start sharing** (or choose a
   display on **Displays** and click **Share this display**). The status card shows the
   address and the pairing code; copy them with the buttons next to each field.
3. On the other PC, open **Connect**, click **Find** to fill in a host on your local network
   (or type the address), enter the pairing code, and click **Connect**. The viewer opens in
   its own window and reconnects by itself if the connection drops.

### Try it on one PC (loopback, command line)

```sh
# Terminal 1: an animated test window titled "RustUnion Demo" (Esc closes it)
.\rustunion.exe demo

# Terminal 2: share that window (or omit --window to share the primary display)
.\rustunion.exe host --window "RustUnion Demo"

# Terminal 3: open the viewer and enter the pairing code printed by the host
.\rustunion.exe view 127.0.0.1:4252 --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
```

The next time, `.\rustunion.exe view` alone reuses the saved address and code.

### Between two PCs (command line)

1. On the PC whose screen you want to share (the **host**):

   ```sh
   .\rustunion.exe host --bind 0.0.0.0
   ```

   The host prints its pairing code. Without `--window` or `--id` it shares the primary
   display. Use `--window "Notepad"` or `list` to pick a window or display.
2. On the other PC (the **viewer**), find the host and connect:

   ```sh
   .\rustunion.exe discover
   .\rustunion.exe view --code ABCD-EFGH-IJKL-MNOP-QRST-UVWX
   ```

   `discover` lists the host with its LAN address. `view` without an address uses the saved
   `viewer.txt`, or else the only streaming host that answers discovery;
   `.\rustunion.exe view 192.168.1.20:4252 --code ...` works too. The viewer dials the host;
   only the host needs the firewall port open, plus UDP 4252/4260 for discovery. Both PCs must
   reach each other on the LAN (no NAT traversal).

In the viewer, `Ctrl+Alt+Q` closes the window and releases remote input; `Ctrl+Alt+S` brings
the RustUnion app window up on Settings; `Esc` is sent to the remote PC as a normal key.
`--fullscreen` opens the viewer borderless full screen and `--no-reconnect` exits on
disconnect instead of retrying.

### Share one mouse and keyboard and move windows (Desk mode)

1. On the PC with the physical mouse and keyboard, open **Desk**, choose the screen edge
   where the other PC sits and click **Share** (or run `rustunion.exe desk share --edge right`).
   It prints the listening address and the pairing code from `host-code.txt`.
2. On the other PC, open **Desk**, click **Find** to fill in the sharing PC's address (or type
   it), enter the same pairing code and click **Connect** (or run `rustunion.exe desk connect
   --code CODE`, which finds the only sharing PC on the local network, or `rustunion.exe desk
   connect 192.168.1.20:4260 --code CODE`).
3. Move the pointer to the chosen edge on the sharing PC: the other PC now gets mouse and
   keyboard. Move its pointer back to its edge to return, or press `Ctrl+Alt+Q` on the
   sharing PC.
4. Copy text on either PC (`Ctrl+C`) and paste it on the other (`Ctrl+V`). Text is shared
   both ways while the desk link is connected.
5. Drag a window by its title bar over the edge: it opens in a viewer window on the other PC.
   Drag that viewer window to the edge or close it to send the window back.

Both PCs need TCP port 4260 open on private networks, and for window handoff the sharing PC
must allow `rustunion.exe` (it opens a temporary stream port). For discovery allow UDP 4260
(desk sharing) and UDP 4252 (streaming host) on private networks on the sharing PC. Without
`--code` the client uses its saved `viewer.txt` code, then its own `host-code.txt`. Without
`--bind 0.0.0.0` (command line) or **Allow other PCs** (app Settings) desk mode only listens
on loopback and does not answer discovery; the temporary one-shot host for handed-off
windows never answers discovery. A step-by-step check on two real PCs is in
[docs/desk-two-pc-test.md](docs/desk-two-pc-test.md).

### Start the host with Windows

Open the app (`rustunion.exe`, `rustunion.exe settings`, or `Ctrl+Alt+S` in the viewer) and
turn on **Settings → Start host with Windows**. The line under it previews the exact login
command, and the entry follows later changes to port, video, input and the last shared
display.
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
| `rustunion` | Open the app window on Share |
| `rustunion settings` | Open the app window on Settings (brings an open window forward) |
| `rustunion list` | List displays and visible windows with source ids |
| `rustunion host [OPTIONS]` | Share a display (default) or window and accept remote input |
| `rustunion view [HOST:PORT] [OPTIONS]` | Connect, view and control a host; retries automatically; without an address it uses `viewer.txt`, or else a host found on the local network |
| `rustunion desk share [OPTIONS]` | Share this PC's mouse, keyboard and copied text; the other PC sits at `--edge left\|right\|top\|bottom` |
| `rustunion desk connect [HOST[:PORT]] [OPTIONS]` | Use another PC's mouse, keyboard and copied text, and get handed-off windows; without an address it finds the only sharing PC on the local network |
| `rustunion discover [--timeout SECONDS]` | List RustUnion PCs on the local network (desk sharing and streaming hosts) with address and ready-to-use commands |
| `rustunion demo [--size WxH] [--fps N]` | Open an animated test window for loopback checks |
| `rustunion autostart [status\|on\|off] [-- HOST OPTIONS]` | Show or change the login entry |

Common host options: `--bind 0.0.0.0`, `--port 4252`, `--fps 30`, `--bitrate-mbps 8`,
`--max-size 1920x1080`, `--no-cursor`, `--no-input`, `--software`, `--once`, `--hidden`,
`--code CODE`. Common viewer options: `--code CODE`, `--headless`, `--exit-after-frames N`,
`--snapshot FILE.png`, `--reconnect`/`--no-reconnect`, `--fullscreen`, `--position X,Y`,
`--size WxH`, `--software`, `--timeout SECONDS`. Desk options: `desk share --bind 0.0.0.0
--port 4260 --edge right --code CODE`; `desk connect [HOST:PORT] --code CODE
[--no-reconnect]`. Discovery: `discover --timeout 1.5` (0.2 to 10 seconds, default 1.5).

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

Checked on the development PC (Windows 11, one display, 150% scaling, loopback, release build
2026.12.3 for the release and discovery checks, 2026.12.2 for the desk checks):

- `cargo test` — 117 unit tests: pairing, protocol, chunking, Noise handshake over loopback
  TCP, snapshot writing, retry timing, viewer titles/shortcuts, input queue, scan-code
  mapping, pointer clamping, record mode, autostart quoting and private-key registry round
  trips, settings file parsing and login arguments, display layout fitting, text-field
  editing and filters, the embedded app icon PNG, the frame gate, plus desk mode: message
  encode/decode and limits, edge-crossing geometry, cursor parking/return/warp points, window
  placement and return position, address parsing, title sanitizing, clipboard message
  encode/decode/size rules, the clipboard echo-suppression tracker, simulated clipboard sync
  between two endpoints (both directions, no echo, busy clipboard, non-text copies), a
  maximum-size clipboard message through a real encrypted connection pair, two real
  encrypted desk links over loopback (greeting, clean stop, wrong pairing code rejected;
  clipboard text both ways with echo suppression and keepalive over a simulated clipboard),
  and LAN discovery: reply encode/decode limits, malformed, truncated and trailing-byte
  datagrams rejected, a real responder over loopback (answer, wrong kind ignored, non-request
  datagrams ignored, port closed on drop), two services found in one search, an empty search,
  result sorting (other PCs before this PC), computer-name cleaning, and the app's **Find**
  logic (rescan versus stepping through fresh results, wrap-around, 15 s expiry, field fill,
  notices for one and several PCs, and keeping an address typed during a search).
- `cargo clippy --all-targets -- -D warnings` and the release build pass. The exe uses the
  Windows GUI subsystem, `--help` from Git Bash and `cmd /c "rustunion.exe --version"` both
  print output, and `rustunion 2026.12.3` is printed.
- **LAN discovery** (release build 2026.12.3, one PC, over the LAN address broadcast): with
  `desk share --bind 0.0.0.0 --port 4360 --name TestDesk` and a streaming `host --bind
  0.0.0.0 --port 4352` running, `rustunion discover` listed both `AI-PC 192.168.1.141:4352
  remote desktop streaming host` and `TestDesk 192.168.1.141:4360 desk other PC at the right
  edge` with the matching `view` and `desk connect` commands. `rustunion desk connect --code
  ... --no-reconnect` without an address printed `Found "TestDesk" at 192.168.1.141:4360;
  the other PC sits at the right edge.` and connected (host log: `Desk client "AI-PC"
  connected`). `rustunion view --code ... --headless --exit-after-frames 3 --no-reconnect`
  without an address and with an empty data folder printed `Found "AI-PC" at
  192.168.1.141:4352 on the local network.`, connected and decoded 3 frames with 0 decode
  errors (software decoder). Without `--code` in an empty folder it printed the same `Found`
  line and then failed with `no saved pairing code; pass --code <code> the first time`; with
  an incomplete `viewer.txt` it failed at once with the saved-connection error and did not
  search. Without any responder, `discover` printed the no-PC hint; `--timeout 0.1` was
  rejected. In the app at 150% scaling, clicking **Find** on the Connect page filled
  `192.168.1.141:4352` and showed `Found "AI-PC" at 192.168.1.141:4352.`; clicking **Find**
  on the Desk page filled `192.168.1.141:4360` and showed `Found "TestDesk" at
  192.168.1.141:4360 (edge right).`; with no host running, Connect **Find** showed `No host
  PC answered on the local network (check sharing and Windows Firewall).` Screenshots of
  both pages (footer `Version 2026.12.3`) were inspected. Loopback-only listeners and the
  one-shot handoff host skip the responder (code path, not exercised at runtime).
- **App window** at 150% scaling with private registry test keys and a private data folder,
  driven by synthetic window messages and checked with screenshots of every page: Share
  (source list, Start sharing → listening on 192.168.1.141:5055, Stop sharing), Connect
  (typed address, pasted pairing code), Displays (3840×2160 tile, Share this display →
  listening on 0.0.0.0:4252), Settings (defaults, toggles, 60 fps / 16 Mbit/s / 1440p, port
  5055 saved, invalid port 999 rejected with `Port must be 1024 to 65535. Kept 5055.`,
  Start host with Windows writing only the private `Run` value, following settings changes,
  and clearing it when turned off).
- **Desk page in the app**: launched at 150% scaling with private data/registry settings,
  opened on **Desk** with the new sidebar icon and five pages. Clicking **Share** started
  the desk listener (`0.0.0.0:4260 LISTENING`, app process id), changed the button to **Stop**,
  showed `Listening on 0.0.0.0:4260; waiting for the other PC.` and `Desk mode is on` in the
  sidebar; clicking **Stop** closed the listener and returned to `Not sharing.` Screenshots of
  the idle and listening states were inspected.
- **Viewer placement for handed-off windows**: `view ... --position 120,140 --size 700x420`
  opened a streaming viewer whose outer window rect was `120,140` with a `700x420` client
  area (hardware H.264 encoder, `RustUnion Demo`, 30 fps).
- **Desk link and clipboard loopback**: `desk share` and `desk connect` (release build) over
  `127.0.0.1` with the test pairing code connected, stayed connected for a few seconds with
  clipboard polling active, and were then ended after the check; the real clipboard was not
  written. The Desk page with the new clipboard wording and footer `Version 2026.12.2` was
  inspected in a screenshot at 150% scaling.
- **Loopback stream from the app**: with the app hosting the primary display, the headless
  viewer decoded 3 frames (0 decode errors) with the hardware H.264 encoder; from Connect,
  the viewer opened as its own process titled
  `RustUnion - "Display 1 (main)" 1920x1080 @ 30 fps - remote control ...` and the app showed
  **Viewer connected**. Closing the app also ended the viewer process and stopped the host.
- **Navigation while maximized**: posting the Settings navigation to a maximized window kept
  it maximized (it is only restored when minimized).
- **App icon**: `ExtractIconEx` returned a 48×48 and a 24×24 icon from the exe, and
  `LoadImageW` loaded resource 1 at 16, 32, 48 and 256 (PNG) pixels. The shell's file icon
  for the exe (`SHGetFileInfo`, 32×32 and 16×16) was the same amber "R". Version info showed
  `RustUnion`, `RustUnion remote desktop`, `2026.12.0` (also `FileVersion` and
  `ProductVersion`) and `rustunion.exe`. The app window reported big, small and class icons
  (48×48 and 24×24) and its footer showed `Version 2026.12.0`; the viewer and demo windows
  had the 64×64 icon as their small icon; title-bar screenshots showed the amber "R" icon.
- **Single instance**: a second `rustunion.exe settings` exited at once and brought the open
  window to the Settings page; closing the app exited with code 0.

Full verification details and limits are in [docs/guide.md](docs/guide.md#verification-status).

Not verified:

- A session between two physically separate Windows PCs over a real LAN and firewall.
- Auto discovery between two physically separate PCs over a real LAN, Wi-Fi or firewall, and
  stepping through several found PCs with **Find** (one PC can only run one responder per UDP
  port); the responder, search, single-PC fill and the stepping logic (unit-tested) were
  checked on one PC only.
- Hardware H.264 decoding in the viewer (the development PC used software decoding).
- Real physical mouse and keyboard injection into the host desktop, and closing the viewer
  from the app flow with the title-bar X or `Ctrl+Alt+Q` (a standalone viewer closed cleanly
  on `WM_CLOSE`).
- Desk mode on two separate PCs with real physical mouse and keyboard: edge crossing,
  `SendInput` injection on the other PC, `Ctrl+Alt+Q`, and teleporting the cursor back. The
  hooks and injection are Windows APIs, the protocol and geometry are unit-tested over
  loopback, and the app listener and viewer placement were exercised, but no physical mouse
  or keyboard was moved.
- Dragging a real window across the edge (window handoff). The pieces were checked
  separately: Windows Graphics Capture streams an alpha-0 layered window, the temporary
  stream host works, and the viewer opens at the requested position and size; the physical
  drag across the edge was not performed.
- Clipboard transfer between two real PCs with the real Windows clipboard. The message
  format, echo suppression and two-sided sync are unit-tested with a simulated clipboard;
  the Win32 clipboard read/write code and the desk session loop (including clipboard
  polling) ran on the development PC, but no test wrote the real clipboard.
- The icon as actually drawn on the taskbar itself (the Explorer file icon was extracted
  through the shell and matched), and icon rendering at other DPI scalings.
- A real Windows login/logout with autostart on, and the `Ctrl+Alt+S` chord from a physical
  keyboard.
- Multi-monitor arrangements (the development PC has one display), DPI scaling other than
  150%, older Windows 10/11 builds, and the Windows N editions without the Media Feature Pack.
- Screen-reader access to the custom-drawn app controls and Windows high-contrast or
  text-size settings.

## Security and limits

- Anyone with the pairing code can view and control the host while it runs. Share it over a
  trusted channel. It is saved in plain text under `%LOCALAPPDATA%\RustUnion`; delete
  `host-code.txt` and `viewer.txt` to reset them.
- The host serves one viewer at a time and has no connection-attempt rate limit. Keep port
  4252 on a trusted LAN and do not expose it to the internet. There is no NAT traversal.
- Remote desktop mode is video and input only: no audio, clipboard or file transfer. Moving
  a window between PCs exists only in **Desk mode**, and it is a live stream of the original
  window, not a transfer of the program: the window stays hidden on the sharing PC until it
  comes back, and only one window can be handed off at a time.
- Elevated windows ignore synthetic input from a non-elevated RustUnion (Windows UIPI), in
  remote desktop mode and in desk mode. Run RustUnion elevated if you need to control them.
  `Ctrl+Alt+Del` cannot be sent, and the Windows secure desktop (UAC prompts, lock screen)
  cannot be controlled remotely.
- Desk mode uses global low-level mouse and keyboard hooks and synthetic input (`SendInput`).
  Some games and anti-cheat software block synthetic input; full-screen exclusive games may
  not react. Multi-PC desk mode is meant for a trusted LAN; anyone with the pairing code can
  take over the keyboard, mouse and the connection while it runs.
- Auto discovery is unauthenticated plain UDP broadcast on the local network. Anyone on the
  same network can ask which PCs share, and a reply can be forged; it only supplies an
  address, and the pairing code is still required to connect, so a false reply gives no
  access by itself. Replies reveal the computer name, the service, its TCP port and (desk
  mode) the chosen edge. The request goes only to 255.255.255.255, never to the internet, and
  reaches only the same broadcast domain. Type the address if you need certainty, and allow
  UDP 4252/4260 in Windows Firewall on the sharing PC.
- While a desk link is connected, plain text copied on either PC replaces the other PC's
  clipboard. Only Unicode text is sent (no images or files), at most 65 000 bytes (about
  64 KiB) per copy, inside
  the encrypted link; larger text stays on the PC where it was copied. Do not copy passwords
  or other secrets you do not want on the other PC.
- Window capture includes the window frame and title bar; a client-area crop is future work.
- A static window produces only an initial frame until its content changes.

## Credits and license

RustUnion is licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).

RustUnion began as the standalone `deskunion-window` crate in
[DeskUnion](https://github.com/luminusOS/deskunion), which is a hard fork of
[lan-mouse](https://github.com/feschber/lan-mouse) by Ferdinand Schober. The desk mode
low-level hook flow, barrier crossing, cursor parking and entry warp follow DeskUnion
(GPL-3.0-or-later); see `src/desk.rs` and `src/desk_win.rs`. No code was taken from
[RustDesk](https://github.com/rustdesk/rustdesk): RustDesk is AGPL-3.0, and taking its code
into this GPL-3.0-or-later app would put the combined work under AGPL-3.0's network source
offer; RustDesk is a remote-desktop product and does not implement seamless mouse/keyboard
sharing or dragging windows between computers anyway. The MIT-licensed upstream ideas
(scan-code input injection, a global-hook event loop) were written here instead. It uses
[`kessel-video`](https://crates.io/crates/kessel-video) (Windows Graphics Capture and Media
Foundation H.264), [`snow`](https://crates.io/crates/snow) (Noise), [`winit`](https://crates.io/crates/winit)
and [`softbuffer`](https://crates.io/crates/softbuffer) (viewer window), and the
[`windows`](https://crates.io/crates/windows) crate for Win32 APIs. The build script uses
[`winresource`](https://crates.io/crates/winresource) (MIT) to embed the app icon and version
strings into the exe. All dependencies are compatible with GPL-3.0-or-later.
