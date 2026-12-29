# RustUnion user guide

RustUnion is a standalone Windows remote desktop app written in Rust. It streams a single
window or a whole display from one Windows PC to another, lets the viewer control the host with
its own mouse and keyboard, and reconnects on its own when the host is off or the connection
drops. Everything is inside the one `rustunion.exe`: screen capture, H.264 encoding and decoding,
encryption, pairing, the viewer window, input injection, the app window and automatic
reconnect.

RustUnion has two separate parts that run on their own and can be used at the same time:
**remote desktop** (share a screen, view and control it) and **mouse & keyboard sharing**
(share one physical mouse and keyboard between two PCs and hand a dragged window over; the
app calls it **Share input** and **Use input**, and the CLI calls it desk mode). Its
encrypted TCP channel (default port 4252) carries video, input and keepalives. **Desk mode**
adds a second, small encrypted link (default port 4260) that shares one physical mouse and
keyboard between two PCs and can hand a dragged window from one PC to the other. **LAN auto
discovery** lets the app and the CLI find sharing PCs on the local network over a small UDP
broadcast on fixed ports, so the other PC's IP address usually does not have to be typed.
RustUnion has no external service, no installer and no runtime to install.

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

## Desk mode: shared mouse and keyboard and window handoff

Desk mode turns two PCs into one desk, in the spirit of DeskUnion/Synergy. In the app it is
the **Mouse & keyboard** group: **Share input** on the PC with the physical mouse and
keyboard, and **Use input** on the other PC. It runs next to the remote desktop part: sharing
or viewing a screen does not stop or block input sharing, and the other way around. Only one
mouse & keyboard task at a time runs on a PC (either **Share input** or **Use input**).

- **One physical mouse and keyboard.** On the PC with the real mouse and keyboard, Desk mode
  (`desk share`, or **Share input → Share** in the app) listens on TCP 4260 with the same Noise
  handshake and pairing code as the streaming host (`host-code.txt`). The other PC connects
  (`desk connect HOST:PORT`, or **Use input → Connect**) and learns from the greeting which
  edge of the sharing PC the client sits at; its own barrier is the opposite edge.
- **Crossing the edge.** Low-level mouse and keyboard hooks (`WH_MOUSE_LL`,
  `WH_KEYBOARD_LL`) on the sharing PC watch the pointer. When it crosses the chosen edge
  (for example the right edge), the cursor is parked in the middle of the display, the
  crossing event is swallowed, and every further motion, button, wheel step and key press is
  sent over the encrypted desk link as relative motion, button events, wheel deltas and
  set-1 scan codes (extended keys marked with `0xE0`). On the other PC the events are injected
  with `SendInput`; the cursor is first warped `8` px inside its barrier edge so it has room
  to move. The hooks ignore injected events on the sharing side so they do not echo back.
- **Returning.** The client's mouse hook watches the injected pointer for its barrier edge.
  When the pointer touches it, the client releases all held keys and buttons, sends `Leave`
  and stops injecting; the sharing PC moves the cursor `2` px back inside the edge where it
  left. `Ctrl+Alt+Q` on the sharing PC does the same from that side (the Q key is recognised
  by scan code, so it works on any layout). `Leave` is also sent when `SendInput` is blocked
  (for example by a higher-privilege window) or when the session ends, and both sides release
  every key and button they still hold.
- **Copy and paste.** Both PCs share plain text through the desk link while it is connected,
  in both directions and whatever PC has control. Each side remembers the Windows clipboard
  sequence number (`GetClipboardSequenceNumber`) when the session starts, so existing
  clipboard content is never sent at connect time. A session polls the clipboard every
  200 ms; when the sequence number changes and the clipboard holds plain Unicode text
  (`CF_UNICODETEXT`, 1 to 65 000 bytes in UTF-8, no NUL; the cap keeps a full message plus
  the 16-byte Noise tag inside one encrypted message), it sends `Clipboard { text }`. The
  other PC puts the text on its clipboard and remembers the sequence number of that write,
  so the text is not sent back; the same remembered text is also not sent again. Images,
  files and other formats are ignored, and copying a non-text item clears the memory so the
  same text copied later is sent again. A busy clipboard (another app holds it open) is
  retried at the next poll for reads, and up to three times 15 ms apart for writes; a write
  that still fails is logged and skipped. If both PCs copy at the same moment, each keeps
  the text it received and no loop starts. Clipboard polling needs no input control, so it
  also works while the pointer is on the sharing PC, and copying inside a handed-off window
  syncs through the same desk link.
- **Dragging a window to the other PC.** When the physical left-button drag that crosses the
  edge started on a title bar (tracked left-button press plus `WM_NCHITTEST` `HTCAPTION`),
  the sharing PC first injects a left-button release so the window's local move loop ends and
  it stops following the cursor. It then hides the window in place: it adds `WS_EX_LAYERED`
  with alpha 0 and makes it topmost, so the window is invisible but stays on-screen and
  capturable. It starts a temporary one-shot streaming host for `window:<hwnd>` on a free
  port with the same pairing code, waits until that stream reports that it is listening, and
  sends `WindowEnter { title, width, height, port }` before `Enter`. The client
  spawns its own executable as `rustunion.exe view SERVER:PORT --code CODE --no-reconnect
  --position X,Y --size WxH`, which opens a normal viewer window near the client's barrier
  edge, centered on the pointer. Remote input reaches the hidden window because it is
  topmost and brought to the foreground (`SetForegroundWindow` with `AttachThreadInput`).
  While control is back on the sharing PC the hidden window is also `WS_EX_TRANSPARENT`, so
  local clicks pass through it; when control enters the client again it becomes interactive
  again.
- **Sending the window back.** Drag the viewer window to the client's barrier edge with the
  left button held: the client's hook sends `WindowReturn { y }` (the pointer height as a
  fraction of the display) and `Leave`, closes the viewer and stops injecting. The sharing
  PC stops the temporary stream host and restores the window's style, topmost state and
  position near its own edge at the dragged height, and brings it to the foreground. Closing
  the viewer window, pressing `Ctrl+Alt+Q` while it is handed off, a disconnect, **Stop** or
  closing the app window restores the original window as well. Closing the app window waits
  up to 3 seconds for desk mode to restore the window before the app exits; killing the
  process outright (for example Ctrl+C in a terminal during `desk share`) cannot restore it.
- **Limits of window handoff.** The window is not moved as an operating-system window: it
  stays on the sharing PC and the other PC shows a live H.264 stream of it in a viewer
  window, so a window can only be used on one PC at a time. One window is handed off at a
  time; the temporary stream runs at 30 fps with up to 6 Mbit/s and captures up to
  1920×1200. The temporary stream listens on loopback only when the desk host is loopback
  only, and on all interfaces otherwise. The sharing PC's hooks and the temporary host both
  require the interaction to
  start on the sharing PC's own desktop (no secure desktop, no elevated window without
  elevation). Windows Graphics Capture was checked to capture an alpha-0 layered window,
  which is what makes the invisible-window handoff work.

## LAN auto discovery

A PC that shares does not have to be looked up by IP address:

- **Who answers.** `host` and `desk share` start a small responder when their TCP listener is
  not loopback-only (`--bind 0.0.0.0`; **Allow other PCs** for the remote desktop host and
  **Allow another PC on the network** for **Share input** in the app). It listens on all IPv4
  interfaces on a fixed UDP discovery port: **UDP 4252** for the streaming host (`host`) and
  **UDP 4260** for desk sharing (`desk share`). A loopback-only listener (`--bind 127.0.0.1`,
  or the matching app switch off) does not answer. The temporary one-shot
  streaming host that carries a handed-off window (`--once`) never answers either. Both
  discover and share can run on the same PC.
- **Protocol.** A client sends the datagram `RUSTUNION-DISCOVER 1` to the limited broadcast
  address `255.255.255.255` on the discovery port of the service it looks for. Every
  answering service sends one unicast datagram from its LAN address: `RUSTUNION-HERE 1`, one
  service-kind byte (`1` streaming host, `2` desk sharing), the TCP port of the service
  (2 bytes, big endian), the name length (1 byte), the UTF-8 computer name (1 to 64 bytes,
  no control characters) and, for desk sharing only, one edge byte (`0` left, `1` right, `2`
  top, `3` bottom). The client takes the IP address from the datagram source. Anything
  malformed, truncated, with trailing bytes or with an unknown kind or edge is ignored. One
  entry is kept per PC and service. There is no pairing code and no secret in a request or
  reply.
- **App.** The **Connect** page (remote desktop) has a **Find** button next to the host
  address, and the **Use input** page (mouse & keyboard) has one next to the address field.
  **Find** searches for 1.5 seconds in the background and fills in the address of the found
  PC. With one PC found, the search happens again after 15 seconds; with several PCs, the
  first press fills in the first PC (other PCs before this PC, then by name) and further
  presses within 15 seconds step through the list without searching again. The footer shows
  the PC name, address and (for desk sharing) the edge, for example
  `Found "TestDesk" at 192.168.1.20:4260 (edge right).`, or an error that says what to
  check when nothing answers. If you type an address while a search runs, the finished search
  keeps your text and the footer says `kept your typed address.` Typing an address by hand
  still works as before.
- **Command line.** `rustunion discover` asks both services and prints a table with name,
  address, service and details, plus the matching `rustunion view IP:PORT` and `rustunion
  desk connect IP:PORT` lines (one for the first host and the first sharing PC).
  `rustunion desk connect` without `HOST:PORT` uses the sharing PC when exactly one answers
  and prints `Found "NAME" at IP:PORT; the other PC sits at the right edge.`; with none or
  several it prints an error and asks for `HOST:PORT`. `rustunion view` without an address
  uses the saved `viewer.txt`; if there is none, it falls back to discovery the same way
  (exactly one streaming host; then a missing `--code` still reports the saved-code error).
  A corrupt or incomplete `viewer.txt` keeps its own error and does not start a search.
- **Result order.** Results from this PC (its default-route address or loopback) sort after
  other PCs, so a PC that shares and searches at the same time still picks the other PC
  first.
- **Firewall.** Allow UDP 4252 and UDP 4260 inbound on the private network for
  `rustunion.exe` (or the ports) on the PC that shares. TCP 4252/4260 are still needed for
  the actual connections. Discovery uses only the limited broadcast address, so it stays on
  the local network segment; routers do not forward it, and guest Wi-Fi or VLAN isolation
  blocks it. Windows sends the limited broadcast on the interface of the default route, so a
  PC with several active adapters (for example Ethernet and a VPN) may miss it on the other
  adapter. If nothing answers, type the address instead; discovery is a convenience.
- **No authentication.** Replies are not authenticated. Anyone on the same local network can
  send a request and see which PCs share, and anyone can forge a reply. A forged reply only
  changes which address **Find** fills in; every real connection still runs the Noise
  handshake and needs the pairing code. Replies never contain the pairing code.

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

## Saved pairing code, viewer profile and app settings

RustUnion keeps small text files in `%LOCALAPPDATA%\RustUnion` (overridable with the
environment variable `RUSTUNION_DATA_DIR`):

- `host-code.txt` — the host's pairing code. A host started without `--code` creates it on first
  start and reuses it after a restart, so viewers can reconnect automatically. `--code` uses the
  given code for this run and does not change the saved file.
- `viewer.txt` — the last viewer address and pairing code, saved when both values are given on
the command line (before the first connection attempt) or when Connect is used in the app.
  Afterwards `rustunion view` without arguments reuses them.
- `settings.txt` — the app's saved settings as `key=value` lines: `port`, `fps`,
  `bitrate_mbps`, `max_size`, `allow_lan` (remote desktop host), `desk_allow_lan` (mouse &
  keyboard host on **Share input**), `remote_input`, `show_cursor`, `software_encoder`,
  `software_decoder`, `viewer_fullscreen` and `last_source` (the last shared display,
  `monitor:<n>`; windows cannot be addressed after a reboot). Deleted or missing values fall
  back to defaults (port 4252, 30 fps, 8 Mbit/s, 1920x1080, LAN for both hosts, remote input
  and cursor on, software encoder/decoder off, `last_source=monitor:0`). A file without
  `desk_allow_lan` uses `allow_lan` for it, so LAN-off installs keep desk sharing on
  loopback.
- `autostart-args.txt` — remembered custom `host` options from the `autostart` CLI only; the
  app builds its login command from `settings.txt` (see below).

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

## The RustUnion app window

Run `rustunion.exe` with no arguments (or double-click it) to open the app window. It uses
the dark palette and amber accent of the viewer, opens without a console window, shows the
amber "R" app icon in its title bar, and has six pages in the left sidebar in two groups:
**REMOTE DESKTOP** (**Share**, **Connect**, **Displays**) and **MOUSE & KEYBOARD** (**Share
input**, **Use input**), with **Settings** below a separator. The icon is also embedded in
the exe, where Windows uses it for the Explorer file icon and the taskbar button; the viewer
and demo windows carry the same icon:

- **Share** — the host status card (off, starting, waiting for a viewer, viewer connected,
  stopped with an error), **Start sharing** / **Stop sharing**, and the list of capture
  sources: every display and visible window with its size. Click a row to choose what to
  share; **Refresh** rescans and the mouse wheel scrolls long lists. The card on the right
  shows the pairing code and the address to give the other PC, each with a copy button. While
  sharing, it shows the listening address and a short summary of the stream.
- **Connect** — the host address and pairing code fields, a **Find** button next to the
  host address that locates a host on the local network and fills in its address, an **Open
  in full screen** switch and **Connect**. A pasted 24-character code is grouped with dashes automatically; the code
  and address are saved to `viewer.txt`. **Connect** opens the viewer in its own window (a
  separate `rustunion.exe view` process) and the rest of the page shows the viewing tips
  while it is open.
- **Share input** (under **MOUSE & KEYBOARD**) — share this PC's mouse, keyboard and copied
  text: choose the edge where the other PC sits (**Left**, **Right**, **Top**, **Bottom**)
  and click **Share**; the card shows the desk status (`Listening on 0.0.0.0:4260; waiting
  for the other PC.`, connected PC, which PC has control, window handed off/returned), the
  pairing code from `host-code.txt`, and **Allow another PC on the network** (on:
  `0.0.0.0:4260` and answers **Find**; off: `127.0.0.1:4260` only; saved as
  `desk_allow_lan`). The port is always 4260. While sharing input, the button is **Stop**
  and the Use input page says to stop it first.
- **Use input** (under **MOUSE & KEYBOARD**) — use another PC's mouse, keyboard and copied
  text: address field with a **Find** button that fills in a sharing PC found on the local
  network, pairing code field (empty uses the saved code) and **Connect** / **Stop**; the
  status line shows connecting, connected, control on either PC, or retrying. While
  connected, the Share input page says to stop it first.
- **Displays** — the real Windows screen arrangement drawn to scale (positions, relative
  sizes, main display marked). Click a display tile to make it the shared source, then use
  **Share this display** / **Stop sharing**.
- **Settings** — all options save at once:
  - **Remote desktop:** port (1024–65535; an invalid value is restored when the field loses
    focus with an error in the footer), **Allow other PCs** (bind `0.0.0.0`; off binds
    `127.0.0.1`), **Remote control**, **Show cursor**, **Software encoder**.
  - **Startup:** **Start host with Windows** and the exact login command that applies (or
    will apply when switched on).
  - **Video:** frame rate 15/24/30/60, bitrate 2/4/8/16/32 Mbit/s, maximum size
    720p/1080p/1440p/4K.
  - **Viewer:** open full screen, software decoder.
  - **Mouse & keyboard:** **Allow another PC** (`desk_allow_lan`: accept mouse & keyboard
    links on the local network; off listens on `127.0.0.1` only). The same switch is on
    **Share input**. A settings file without `desk_allow_lan` starts it equal to
    `allow_lan`, so LAN-off installs keep desk sharing on loopback.

The remote desktop pages (**Share**, **Connect**, **Displays**) and the mouse & keyboard
pages (**Share input**, **Use input**) are separate tasks. Starting or stopping the screen
stream never stops or blocks the mouse & keyboard link and the other way around, and both
can be used at the same time. Only one mouse & keyboard task at a time runs on a PC: while
one runs, the other page's button is disabled and its status says to stop it first (for
example `Not connected. Stop Share input before using another PC.`). The sidebar footer shows
two rows at once: **Remote desktop** (`Off`, `Sharing`, `Viewer open`, `Both on`)
and **Mouse & keyboard** (`Off`, `Sharing`, `In use`).

Host options are read when sharing starts: stop sharing and start again after changing the
port, video, input or source options. The window can be resized; the layout scales with the
Windows display scaling. It is a single instance: starting `rustunion.exe settings` again
activates the open window and switches it to Settings, and `Ctrl+Alt+S` in the viewer brings
the app up on Settings (starting it if needed). Fields support the mouse, caret movement,
selection, Ctrl+A/C/V/X, Tab between controls and Space/Enter to activate buttons and
switches. Mouse clicks do not show focus rings; they appear after keyboard navigation.
Closing the app also closes a viewer that was opened from Connect.
The binary is a Windows GUI program, so double-clicking never opens a console window.
Command-line subcommands (`--help`, `list`, `host`, `view`, `desk`, `demo`, `autostart`) still
print to `cmd.exe`, PowerShell, Git Bash and scripts. In an interactive `cmd.exe` window the prompt
returns at once while the output still appears; PowerShell, Git Bash, pipes and scripts wait
for the program to finish.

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
way. Note that in remote desktop mode the drag only moves windows on the host PC's own
desktop; moving a window between the two PCs' separate desktops is done with **Desk mode**
(see [Desk mode](#desk-mode-shared-mouse-and-keyboard-and-window-handoff)).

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
| `<HOST:PORT>` | saved `viewer.txt` address, else a streaming host found on the local network | Host address, for example `192.168.1.20:4252` |
| `--code <code>` | saved code | Pairing code shown by the host (dashes and spaces are optional) |
| `--headless` | off | Decode and count frames without opening a window |
| `--exit-after-frames <n>` | – | Stop after `n` decoded frames |
| `--snapshot <file.png>` | – | Save the last decoded frame as a PNG |
| `--software` | off | Force the software H.264 decoder |
| `--timeout <seconds>` | – | Headless safety timeout |
| `--reconnect` | off in headless, on in a window | Retry when the host is unreachable or disconnects |
| `--no-reconnect` | off | Exit instead of retrying when the host is unreachable or disconnects |
| `--fullscreen` | off | Open the viewer window in borderless full screen |
| `--position <X,Y>` | centered | Initial outer window position in physical pixels (not with `--fullscreen`) |
| `--size <WxH>` | 1280×720 | Initial inner window size in physical pixels; the window keeps this size instead of resizing to the stream |

The windowed viewer reconnects by default and keeps the window open. Headless mode is one-shot
unless `--reconnect` is given. Both print a summary at the end; with reconnects it includes the
total frames across all sessions and the number of reconnects.

### Desk

| Command / option | Default | Meaning |
|---|---|---|
| `desk share` | – | Share this PC's physical mouse and keyboard and copied text |
| `--bind <ip>` | `0.0.0.0` | Listen address for `desk share`; `127.0.0.1` accepts this PC only |
| `--port <port>` | `4260` | TCP port of the desk link |
| `--edge <edge>` | `right` | Screen edge of the sharing PC where the other PC sits (`left`, `right`, `top`, `bottom`) |
| `desk connect [HOST:PORT]` | local discovery | Use the other PC's mouse and keyboard; copied text is shared both ways automatically; port defaults to 4260; without `HOST:PORT` the only sharing PC that answers discovery is used |
| `--code <code>` | saved code | Pairing code: `desk share` uses `host-code.txt`; `desk connect` tries `viewer.txt`, then `host-code.txt` |
| `--no-reconnect` | off (connect retries) | Exit instead of retrying when the connection fails or ends |
| `--name <name>` | Windows computer name | Name shown on the other PC |

Desk mode keeps the pairing code from `host-code.txt` across restarts, like the streaming
host. The client retries with delays of 0.25, 0.5, 1, 2, 4, then 5 seconds. Keep TCP port 4260
open in Windows Firewall on the sharing PC, and UDP 4260 (desk sharing) and UDP 4252
(streaming host) for discovery. `desk share` and `host` print `Findable on the local network
... (UDP 4260)` / `(UDP 4252)` while they answer discovery, and `LAN discovery is off: ...`
on stderr (the service still runs) when the UDP port cannot be opened. The app uses
`--bind 0.0.0.0` when **Allow another PC on the network** is on (on **Share input** or
**Settings → Mouse & keyboard**) and `127.0.0.1` otherwise, always on port 4260 and with the
saved host code; **Allow other PCs** is the remote desktop host's switch and does not change
desk listening. Clipboard text sync needs no option: it is on whenever a desk link is connected. Window
handoff also opens a temporary stream port on the sharing PC besides 4260, so allow
`rustunion.exe` in Windows Firewall. A step-by-step checklist for two real PCs is in
[desk-two-pc-test.md](desk-two-pc-test.md).

### Discover

| Command / option | Default | Meaning |
|---|---|---|
| `discover` | – | List RustUnion PCs on the local network: name, address, service, details, and the matching `view` / `desk connect` commands |
| `--timeout <seconds>` | `1.5` | How long to wait for replies, 0.2 to 10 seconds |

Discovery is described under [LAN auto discovery](#lan-auto-discovery). The fixed UDP ports
are 4252 (streaming host) and 4260 (desk sharing); the TCP port in a reply is the real
listening port, so a custom `--port` is advertised correctly. A search without replies prints
what to check (both PCs on the same network, sharing running, Windows Firewall).

### Autostart with Windows

The host can start together with Windows. Turn it on or off in the app:

- Run `rustunion` with no arguments (or `rustunion settings`), or press
  **Ctrl+Alt+S** in the viewer window, to open the app window. On **Settings**, turn on
  **Start host with Windows** in the Startup card.
- `rustunion autostart status|on|off` gives the same switch on the command line for
  scripts (`status` is the default when no action is given).

The switch applies at once and is saved for the current user; no administrator rights are
needed. When it is on, the app writes the login command from the current settings:
`rustunion.exe host --bind 0.0.0.0 --port <port> --fps <fps> --bitrate-mbps <n>
--max-size <WxH> [--no-cursor] [--no-input] [--software] --id <source> --hidden` (the line
below the switch previews it, shortened with an ellipsis). At login Windows starts that
command: the chosen display (the saved `last_source`, a `monitor:<n>` id) is shared on the
chosen port with remote input enabled, using the saved pairing code (`host-code.txt` in the
data folder). The host runs hidden in the
background without a console window or tray icon. Changing settings while the switch is on
rewrites the entry. `autostart status` shows the stored command. To stop a hidden host, turn
the switch off and end `rustunion.exe` in Task Manager (or sign out). Start
`rustunion host --bind 0.0.0.0` without `--hidden` when you want to see the pairing code and
log in a console window.

The CLI can store extra `host` options after `--`; `--bind 0.0.0.0` and `--hidden` are added
automatically unless they are given. The options are checked with the same parser as `host`
before they are saved (for example, `--port 0` and a malformed `--code` are rejected):

```sh
rustunion autostart on -- --port 4300 --fps 60 --no-input
```

The CLI keeps custom `host` options stored in the entry: turning it off remembers them in
`autostart-args.txt` in the data folder and turning it on applies them again (with the current
executable path); without stored options it uses the default command
`host --bind 0.0.0.0 --hidden`. The app does not use `autostart-args.txt`: its switch always
builds the command from `settings.txt`, and turning it off clears the value. The entry is a
single value named `RustUnionHost` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`;
only that value is touched. If the entry is turned off in Task Manager's Startup tab, `autostart status`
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
- Remote desktop mode is video and input only: no audio, clipboard or file transfer. Moving a
  window between PCs exists only in desk mode, and it is a live stream of the original window
  (the source window stays hidden on the sharing PC) rather than an OS-level move; one window
  at a time.
- Auto discovery is unauthenticated plain UDP broadcast on the local network. Anyone on the
  same network can ask which PCs share, and a reply can be forged to point **Find** at
  another address; it only supplies an address, and the pairing code is still required to
  connect, so a false reply gives no access by itself. Replies reveal the computer name, the
  service, its TCP port and (desk mode) the chosen edge. The request goes only to
  255.255.255.255, never to the internet, and works only on the same broadcast domain. Type
  the address if you need certainty, and allow UDP 4252/4260 in Windows Firewall on the
  sharing PC.
- Desk mode uses global low-level hooks and `SendInput`. Anyone with the pairing code can take
  over the mouse, keyboard and the desk link while it runs; there is no extra permission
  prompt. The client can send input and open handed-off viewer windows, and a handed-off
  window keeps streaming until it is returned, closed, the control chord is pressed, or the
  link closes. Elevated windows ignore synthetic input from a non-elevated RustUnion (UIPI),
  and the secure desktop (UAC prompts, lock screen) cannot be controlled. Some games and
  anti-cheat software block synthetic input; full-screen exclusive games may not react. Multi
  PC desk mode is meant for a trusted LAN; ports 4252 and 4260 should not be exposed to the
  internet.
- Remote desktop and mouse & keyboard sharing are independent tasks. Anyone who can reach
  port 4260 and knows the pairing code can take over mouse and keyboard while **Share
  input** runs, also while remote desktop sharing or viewing is on. **Allow another PC on
  the network** off limits the desk host to this PC.
- While a desk link is connected, plain text copied on either PC replaces the other PC's
  clipboard. Only Unicode text is sent (no images or files), at most 65 000 bytes (about
  64 KiB) per copy, inside
  the encrypted link; larger text stays on the PC where it was copied. Do not copy passwords
  or other secrets you do not want on the other PC.
- Window capture through `kessel-video`/Windows Graphics Capture includes the window frame and
  title bar; a crop to the client area is future work.
- The host's input thread sets per-monitor DPI awareness so monitor and window rectangles are
  in physical pixels. The sizes printed by `list` can still differ from the physical capture
  size on scaled displays; the coded size from `StreamInfo` is authoritative, and the viewer
  scales to fit its window and resizes once to the stream size unless it is full screen.
- A static window produces only an initial frame (and periodic IDRs once input frames arrive);
  Windows Graphics Capture delivers frames when the window content changes.
- The viewer window is software-rendered with `softbuffer` and uses nearest-neighbour scaling.
- The app shows and controls only the hosts it started itself. A host started at login by
  autostart or from the command line is not shown in the app; **Start sharing** (or **Share
  input**) then reports that the port or address is in use. Stop that host from Task Manager
  first. Autostart starts only the remote desktop host, never mouse & keyboard sharing.
- Autostart is controlled on the app's Settings page (`rustunion settings` or Ctrl+Alt+S in
  the viewer) and stored under the per-user `Run` key. The host runs hidden at login with no
  tray icon, so stopping it needs Task Manager (or turning the switch off and ending the
  process). Log lines are not saved to a file. Keep the pairing code file if viewers should
  reconnect after a reboot. The app window is custom-drawn with GDI: its buttons, switches,
  fields and tiles are not exposed to screen readers (UI Automation/MSAA) and do not follow
  Windows high-contrast themes or the Windows text-size setting. Multi-monitor layouts and
  DPI scaling other than 100% and 150% have not been checked in the app window.

## Heritage and design notes

RustUnion began as the standalone `deskunion-window` crate in
[DeskUnion](https://github.com/luminusOS/deskunion), whose main connection is a single
DTLS-over-UDP association on port 4242 for input, clipboard and audio. Putting variable-bitrate
H.264 video on that datagram path would need fragmentation, congestion control and flow
control inside the protocol, so the window-streaming feature used its own encrypted TCP stream.
RustUnion keeps that design as its own app: one TCP channel for video, input and keepalives,
with no dependency on DeskUnion.

LAN discovery (`src/discovery.rs`) is a separate, tiny UDP request/reply protocol: the
request `RUSTUNION-DISCOVER 1` is broadcast to `255.255.255.255` on UDP 4252 or 4260, and a
service that listens on a LAN address answers `RUSTUNION-HERE 1` with its kind, TCP port,
computer name and (desk mode) edge. It is deliberately unauthenticated and carries no
pairing code; the idea follows the discovery in DeskUnion and similar KVM tools, but the
format is RustUnion's own.

Desk mode reuses the same encrypted connection and pairing code on a second TCP port (4260)
with a small message format (`src/desk.rs`, protocol version 2: `Hello`, `Welcome`, `Enter`,
`Leave`, `Input`, `WindowEnter`, `WindowReturn`, `Ping`, `Pong`, `Clipboard`). The low-level
hook flow (edge crossing,
cursor parking in the display center, entry warp inside the edge, release on disconnect) is
adapted from DeskUnion (GPL-3.0-or-later), a hard fork of lan-mouse; `src/desk.rs` and
`src/desk_win.rs` carry the attribution. RustDesk was evaluated as a code source and not
used: its repository `LICENCE` is the GNU Affero General Public License v3.0. AGPL-3.0 code
may be combined with GPLv3 under AGPLv3/GPLv3 section 13, but the combined work would then
be governed by AGPL-3.0's network source-offer obligation, and RustDesk (a remote-desktop
product) has no seamless edge-based mouse/keyboard sharing or window dragging between
computers. Its relevant building blocks (scan-code `SendInput` injection, input mapping, a
global hook loop) were written for RustUnion from the Win32 APIs instead.

## Next steps

- Authenticated discovery (a signed reply) and wake-on-LAN.
- Allow several viewers, per-viewer input permission, and a jitter/latency readout.
- Optional client-area crop for window capture and a hardware overlay renderer for 4K/60 fps.
- Optional file transfer between the two PCs, clipboard images and an opt-out for text sync
  in desk mode.
- Desk mode: meaningful multi-monitor edge maps, a nicer handoff (client-area crop, more
  than one handed-off window), file transfer, and real two-PC verification of hooks,
  injection, clipboard sync and window handoff.
- A saved-connections list and quality presets in the viewer.
- Screen-reader names and roles (UI Automation) and high-contrast support for the app window.
- Multi-monitor layout checks and DPI scaling above 150% for the app window.

## Versioning

RustUnion uses date-based versions like Home Assistant: `YYYY.M.P`, for example `2026.12.0`.
The first number is the year, the second is the month without a leading zero, and the last
is the patch. The patch starts at `0` for the first release in a month and goes up by one
for each later release in the same month (`2026.12.0`, `2026.12.1`, ...); a new month
starts again at `.0` and the month has no leading zero (January 2027 is `2027.1.0`). The
version is shown in the app window footer and by
`rustunion.exe --version`. Git tags and release names use the same text without a `v`
prefix. Releases up to 0.2.1 keep their old `0.x.y` names.

## Dependencies and license

RustUnion is licensed under GPL-3.0-or-later. All dependencies are compatible with that license:
`kessel-video` (MIT OR Apache-2.0), `snow` (Apache-2.0 OR MIT), `winit` (Apache-2.0),
`softbuffer` (MIT OR Apache-2.0), `windows` (MIT OR Apache-2.0), `png` (MIT OR Apache-2.0),
`sha2` (MIT OR Apache-2.0), `getrandom` (MIT OR Apache-2.0), `clap` (MIT OR Apache-2.0),
`thiserror` (MIT OR Apache-2.0), `log`/`env_logger` (MIT OR Apache-2.0), and the build
dependency `winresource` (MIT), which embeds the app icon and version strings into the exe.

## Verification status

Verified on the development PC (Windows 11, one display, 150% scaling, one machine,
loopback, release build 2026.12.4 for the split, desk and discovery checks, 2026.12.2 for
the earlier desk checks), unless a bullet says it was run on two real PCs:

- `cargo test` — 122 unit tests: pairing code parsing and keys, protocol encode/decode, input
  validation and roundtrips, keepalive timing, multi-chunk reassembly, Noise
  handshake/roundtrip/wrong-code rejection over real loopback TCP sockets, PNG snapshot
  writing, demo pattern, blit scaling/letterboxing/dimming, retry backoff and total
  aggregation, viewer titles, local viewer shortcuts, input queue coalescing and
  release-preserving eviction, scan-code table, pointer mapping with drag clamping, wheel
  accumulation, monitor/window input rectangles, record mode input logging and release,
  autostart command quoting/default args and registry round-trip with the StartupApproved
  on/off value, moved-path reconcile, in-app switch keeping custom host options across off/on,
  settings file defaults/parsing/saving and login arguments, display layout fitting, text
  field editing/selection/filters/code grouping, layout scaling, the embedded app icon PNG,
  the keyframe/backpressure gate state machine, desk message encode/decode/limits,
  edge-crossing geometry, parking/return/warp points, viewer placement and returned-window
  position, desk address parsing, title sanitizing, clipboard message encode/decode/size
  rules, the clipboard echo-suppression tracker, simulated clipboard sync between two
  endpoints (both directions, no echo, busy clipboard, non-text copies), a maximum-size
  clipboard message through a real encrypted connection pair, two real encrypted desk
  links over loopback (greeting, clean stop, wrong pairing code rejected before any desk
  message; clipboard text both ways with echo suppression and keepalive over a simulated
  clipboard), and LAN discovery: reply encode/decode limits, malformed, truncated and
  trailing-byte datagrams rejected, a real responder over loopback (answer, wrong kind and
  non-request datagrams ignored, port closed when dropped), two services found in one search,
  an empty search, result sorting (other PCs before this PC, loopback last), computer-name
  cleaning, and the app's **Find** logic: rescan versus stepping through fresh results
  (wrap-around, 15 s expiry, other kind, empty list), field filling and notice text for one
  and several PCs, and keeping an address typed while a search runs; and the split app:
  `desk_allow_lan` defaults/parsing/round-trip, old settings files without `desk_allow_lan`
  keeping desk sharing on loopback when `allow_lan=0`, six-page index round-trip, the two
  sidebar status summaries (and that the widest row fits its column at 96 and 150% DPI),
  the bind address following each host's own LAN switch, and separate controls on Share
  input, Use input and Settings.
- `cargo clippy --all-targets -- -D warnings` and `cargo build --release` pass. The
  executable's PE subsystem is Windows GUI (2); `rustunion.exe --version` prints
  `rustunion 2026.12.4` and `--help` lists the subcommands from Git Bash, and
  `cmd /c "rustunion.exe --version"` also prints output.
- **App icon**: `ExtractIconEx` returned a 48×48 large icon and a 24×24 small icon from
  `rustunion.exe` (system icon sizes at 150% scaling), and `LoadImageW` loaded icon resource
  1 at 16, 32, 48 and 256 (PNG) pixels. The version resource reported `ProductName`
  `RustUnion`, `FileDescription` `RustUnion remote desktop`, `FileVersion` and
  `ProductVersion` `2026.12.0`, `OriginalFilename` `rustunion.exe` and `LegalCopyright`
  `GPL-3.0-or-later`. A launched app window returned icon handles for `WM_GETICON` big,
  small and small-2, had class `hIcon` and `hIconSm` (48×48 and 24×24), and showed
  `Version 2026.12.0` in its footer. A viewer window and a demo window returned the embedded
  64×64 icon for small icons; their big icon is left to the exe icon resource. The shell's
  file icon for the exe (`SHGetFileInfo`, 32×32 large and 16×16 small) was the same amber
  "R". Screenshots of the app, viewer and demo windows showed the amber "R" icon in the
  title bar, and the 256 px icon loaded from the exe resource was saved and inspected.
- **Separated remote desktop and mouse & keyboard** (release build 2026.12.4, one PC,
  150% scaling, private data folder and registry keys, synthetic window messages,
  screenshots of all six pages inspected): the sidebar showed **REMOTE DESKTOP** (Share,
  Connect, Displays), **MOUSE & KEYBOARD** (Share input, Use input) and Settings below a
  separator, with footer rows `Remote desktop: Off` and `Mouse & keyboard: Off`. On Share
  input, **Share** opened `0.0.0.0:4260` TCP and UDP 4260 only, `discover` listed only the
  desk service and the footer showed `Remote desktop: Off` / `Mouse & keyboard: Sharing`;
  **Share → Start sharing** then opened TCP/UDP 4252, `discover` listed `AI-PC
  192.168.1.141:4252 remote desktop` and `AI-PC 192.168.1.141:4260 desk`, the footer showed
  `Remote desktop: Sharing` / `Mouse & keyboard: Sharing`, and a headless `view
  127.0.0.1:4252 --code ...` decoded 3 frames (0 decode errors) while input was shared.
  **Stop sharing** on Share closed 4252 and UDP 4252; 4260, UDP 4260, the desk discovery
  reply and the Share input `Listening on 0.0.0.0:4260; waiting for the other PC.` state
  stayed. With a headless `desk share --port 4360 --name TestDesk --code <same code>`,
  **Use input → Find** filled `192.168.1.141:4360` and showed `Found "TestDesk" at
  192.168.1.141:4360 (edge right).`; **Connect** with an empty code field (saved host code)
  connected (`Connected to "TestDesk".`, TCP `192.168.1.141:60695 -> 192.168.1.141:4360`
  established) and the footer showed `Remote desktop: Off` / `Mouse & keyboard: In use`.
  With Use input still connected, **Share → Start sharing** opened TCP/UDP 4252, the desk
  link stayed connected, the headless viewer again decoded 3 frames, and the footer showed
  `Remote desktop: Sharing` / `Mouse & keyboard: In use`. **Stop** on Use input closed the
  desk connection while the remote desktop host stayed on. While Use input was active,
  Share input showed `Not sharing. Stop Use input before sharing this PC.`, a disabled
  **Share** button and, on click, `Stop Use input first.` with no new listener; while Share
  input was active, Use input showed `Not connected. Stop Share input before using another
  PC.`, a disabled **Connect** button and, on click, `Stop Share input first.` With the
  app's own Connect viewer opened against a loopback host (an older `settings.txt` with
  `allow_lan=0` and no `desk_allow_lan`), the host bound `127.0.0.1:4252` only, a child
  viewer process ran, the screenshot showed `Remote desktop: Both on` on one line in the
  footer, and closing the app ended the viewer (no `rustunion` processes left). The older
  settings file also kept the desk host on `127.0.0.1:4260` only (no UDP). With **Settings →
  Mouse & keyboard → Allow another PC** off, `settings.txt` had `desk_allow_lan=0`, Share
  input listened on `127.0.0.1:4260` only (no UDP) and answered no discovery; turning it
  back on while sharing showed `Saved. Stop sharing input and start again to use the new
  option.` (`desk_allow_lan=1`), and a remote desktop host with **Allow other PCs** on bound
  `0.0.0.0:4252` + UDP `0.0.0.0:4252` while the desk host stayed on `127.0.0.1:4260`. All
  listeners were gone after stopping; closing the app exited with code 0.
- **Two real Windows PCs over a LAN** (release build 2026.12.4, 2026-12-29; host `AI-PC`,
  Windows 11 IoT Enterprise LTSC 26100, 3840×2160 at 150%; client `cronner-pc`, Windows 11
  Pro 10.0.26300, 2560×1440 at 100%; Private firewall rule; private data folders and
  autostart keys; synthetic window messages; screenshots read with Windows OCR; no real
  mouse or keyboard moved): remote desktop viewing and **Use input** ran at the same time
  over the LAN (TCP/UDP 4252 and 4260; host `Viewer connected` / `"Display 1 (main)" - 1920
  x 1080 at 30 fps`; viewer title `RustUnion - "Display 1 (main)" 1920x1080 @ 30 fps -
  remote control (Ctrl+Alt+S settings, Ctrl+Alt+Q exits)` with changing live frames; client
  **Find** filled `192.168.1.141:4260` (`Found "AI-PC" at 192.168.1.141:4260 (edge
  right).`) and connected (`Connected to "AI-PC".`); footers `Remote desktop: Sharing` /
  `Mouse & keyboard: Sharing` on the host and `Remote desktop: Viewer open` / `Mouse &
  keyboard: In use` on the client). Stopping host remote desktop sharing, client **Use
  input**, host **Share input**, or closing the viewer with `WM_CLOSE` left the other part
  running; the viewer reconnected by itself after sharing restarted, and reopening it from
  **Connect** restored live frames. **Known issue found:** after the host stops **Share
  input**, the client Use input page still shows `Connected to ...` and `Mouse & keyboard:
  In use` (checked again 10 s later) although TCP 4260 is closed on both PCs, instead of
  `Connection lost. Retrying...`; the reconnect error path in `desk_win.rs` does not emit
  `DeskEvent::Disconnected` when `reconnect` is true. Clicking **Stop** clears it; remote
  desktop stays live. Step-by-step details: `docs/desk-two-pc-test.md`.
- **App window pages**: launched with a private `RUSTUNION_DATA_DIR` and private registry
  test keys (`RUSTUNION_AUTOSTART_KEY`, `RUSTUNION_AUTOSTART_APPROVED_KEY`), driven by
  synthetic window messages at 150% scaling, and checked with client-area screenshots:
  - **Share**: title `RustUnion`, logical client 960×640, sidebar with Share/Connect/Displays/
    Settings, status card, source list (`Display 1 (main)` 3840×2160 plus visible windows),
    Refresh, pairing code and address box with copy buttons, complete 29-character code shown
    without clipping, Start sharing button. Clicking **Start sharing** changed the card to
    `Sharing is on - waiting for a viewer` with `Listening on 192.168.1.141:<port>` and
    `Stop sharing`; netstat showed the app process listening on `0.0.0.0:5055` after the port
    change described below. Clicking **Stop sharing** returned to `Sharing is off`.
  - **Connect**: placeholder sample address/code when empty; typed `192.168.1.50:4252` into
    the address field; a clipboard `WM_PASTE` of `abcd efgh ijkl mnop qrst uvwx` produced
    `ABCD-EFGH-IJKL-MNOP-QRST-UVWX`.
  - **Displays**: the 3840×2160 display drawn as one tile with number, name, size, `Primary`
    and check mark inside the layout card; the selected-source line, **Share this display**
    and **Stop sharing** states. Clicking **Share this display** started the host
    (`0.0.0.0:4252 LISTENING`, process id of the app); stopping closed it.
  - **Settings**: port, **Allow other PCs**, **Remote control**, **Show cursor**, **Software
    encoder**, **Start host with Windows** with command preview, frame rate, bitrate, maximum
    size, viewer switches. Clicking 60 fps, 16 Mbit/s and 1440p wrote `fps=60`,
    `bitrate_mbps=16`, `max_size=2560x1440` to `settings.txt`. Setting the port to 5055 saved
    `port=5055`; typing `999` and leaving the field restored `5055` and showed
    `Port must be 1024 to 65535. Kept 5055.` in the footer without saving the bad value.
  - **Autostart**: turning **Start host with Windows** on wrote only the private `Run` value
    `"<path>\rustunion.exe" host --bind 0.0.0.0 --port 4252 --fps 30 --bitrate-mbps 8 --max-size 1920x1080 --id monitor:0 --hidden`.
    After changing fps/bitrate/size/port the same value was rewritten with the new options;
    turning the switch off removed the value. The private registry key was deleted afterwards.
  - **Single instance**: while the app was open on Share, a second `rustunion.exe settings`
    exited at once and the open window switched to the Settings page. Closing it ended the
    process (exit code 0).
- **Loopback stream from the app**: with the app hosting the primary display on port 4252,
  `rustunion.exe view 127.0.0.1:4252 --code <code> --headless --exit-after-frames 3
  --no-reconnect --timeout 25` connected, authenticated, reported `Stream: "Display 1 (main)"
  1920x1080 @ 30 fps (H.264, remote control)` and decoded 3 frames (0 decode errors, software
  decoder, exit FrameLimit). The host log showed the Intel Quick Sync hardware H.264 encoder
  and returned to `Waiting for the next viewer`.
- **Viewer from Connect**: after typing `127.0.0.1:4252` and pasting the host code, clicking
  **Connect** saved `viewer.txt`, changed the button to `Viewer open`, showed the tip notice,
  and started a child `rustunion.exe` process whose window title was `RustUnion - "Display 1
  (main)" 1920x1080 @ 30 fps - remote control (Ctrl+Alt+S settings, Ctrl+Alt+Q exits)`. The
  app's Share page showed **Viewer connected** with `"Display 1 (main)" - 1920 x 1080 at 30
  fps` and the footer `Sharing · Viewer open`. The viewer window content itself was not
  inspected or saved. A second run repeated the flow and closed the app with `WM_CLOSE`: the
  viewer child process ended with the app, the host stopped and port 4252 was no longer
  listening. A viewer started on its own with `view 127.0.0.1:<closed port> --code ...`
  showed the connecting banner and its title-bar icon, and exited with code 0 after a posted
  `WM_CLOSE` (within 8 seconds). Closing the viewer from the app flow and the `Ctrl+Alt+Q`
  shortcut were not exercised.
- **Mouse & keyboard pages in the app**: the earlier single **Desk** page check (2026.12.3:
  sidebar icon, five pages, edge selection, **Share** → `Listening on 0.0.0.0:4260; waiting
  for the other PC.` and a real `0.0.0.0:4260` listener, **Stop** → `Not sharing.`) is
  replaced by the separate **Share input** and **Use input** pages checked in 2026.12.4
  (bullet above), including idle, listening, connected, blocked and stopped states.
- **LAN discovery**: release build 2026.12.3 on one PC. With `desk share --bind 0.0.0.0
  --port 4360 --name TestDesk` and a streaming `host --bind 0.0.0.0 --port 4352` running,
  `rustunion discover` listed `AI-PC 192.168.1.141:4352 remote desktop streaming host` and
  `TestDesk 192.168.1.141:4360 desk other PC at the right edge` with the matching `view` and
  `desk connect` commands. `rustunion desk connect --code ... --no-reconnect` without an
  address printed `Found "TestDesk" at 192.168.1.141:4360; the other PC sits at the right
  edge.` and connected (host log: `Desk client "AI-PC" connected from 192.168.1.141:...`).
  `rustunion view --code ... --headless --exit-after-frames 3 --no-reconnect` without an
  address and with an empty data folder printed `Found "AI-PC" at 192.168.1.141:4352 on the
  local network.`, connected and decoded 3 frames with 0 decode errors (software decoder).
  Without `--code` in an empty folder it printed the same `Found` line and then failed with
  `no saved pairing code; pass --code <code> the first time`; with an incomplete `viewer.txt`
  it failed at once with `saved connection ...\viewer.txt is incomplete; pass <HOST:PORT>
  and --code to replace it` and printed no `Found` line. Without any responder, `discover`
  printed the no-PC hint; `--timeout 0.1` was rejected with the 0.2–10 range error. In the
  app at 150% scaling, clicking **Find** on the Connect page filled `192.168.1.141:4352` and
  showed `Found "AI-PC" at 192.168.1.141:4352.`; clicking **Find** on the Desk page (now
  **Use input**, re-checked in 2026.12.4 above) filled `192.168.1.141:4360` and showed
  `Found "TestDesk" at 192.168.1.141:4360 (edge right).`; with no host running, Connect
  **Find** showed `No host PC answered on the local network (check sharing and Windows
  Firewall).` Screenshots of both pages (footer `Version 2026.12.3`) were inspected. The
  one-shot handoff host and loopback-only listeners skip discovery (covered by code review
  and unit tests, not by a runtime capture).
- **Desk link and clipboard loopback**: `desk share` and `desk connect` (release build) over
  `127.0.0.1` with the test pairing code connected, stayed connected for a few seconds with
  clipboard polling active, and were then ended after the check; the real clipboard was not
  written. The mouse & keyboard pages with the clipboard wording and footer `Version
  2026.12.4` were inspected in screenshots at 150% scaling.
- **Handoff prerequisites**: a demo window made alpha-0 layered (with and without
  `WS_EX_TRANSPARENT`) in a temporary experiment was captured and decoded by the streaming
  host and headless viewer (3 frames, non-black); `view 127.0.0.1:4298 --position 120,140
  --size 700x420` opened a live viewer with outer rect at `120,140` and a `700x420` client
  area (`RustUnion Demo` 644x406 @ 30 fps, hardware H.264 encoder). The physical drag across
  an edge that triggers the handoff was not performed.
- **Navigation and window state**: a maximized window stayed maximized when the Settings
navigation was posted to it (the window is restored only when minimized).

Not verified:

- Two-PC runs other than the 2026-12-29 `AI-PC` host → `cronner-pc` client LAN run: the
  reverse direction, other Windows builds or PCs, Wi-Fi/VLAN, the Public firewall profile,
  real login/autostart, and using the app windows with a physical mouse and keyboard. The
  app's **Find** for the desk host was checked on the two real PCs; remote desktop **Find**,
  CLI `discover`, and stepping through several found PCs were not.
- Auto discovery across Wi-Fi, VLAN or Public firewall profiles, and stepping through
  several found PCs with **Find** (one PC can run only one responder per UDP port): the
  responder, the search, the single-PC fill and the stepping logic (unit-tested) were
  checked on one PC, and one desk host was found from the second real PC with **Find** on
  2026-12-29.
- Desk mode between two PCs with a real physical mouse and keyboard: edge crossing, parked
  cursor, relative motion/buttons/wheel/keys, `SendInput` injection on the other PC,
  `Ctrl+Alt+Q`, the barrier-edge return, and real drags across the edge. The protocol,
  geometry, hooks and encryption are unit-tested over loopback, the listener starts from the
  app, and the app-level desk link and status ran on two real PCs on 2026-12-29, but no
  physical mouse or keyboard was moved in any test.
- The physical window handoff was not tested: dragging a real window by its title bar over the
  edge, the hidden window receiving injected input, and dragging the viewer window back over
  the edge. The pieces (WGC on alpha-0 layered windows, temporary host, positioned viewer)
  were each checked separately.
- Clipboard transfer between two real PCs with the real Windows clipboard. The message format,
  echo suppression and two-sided sync are unit-tested with a simulated clipboard; the Win32
  clipboard read/write code and the desk session loop (including clipboard polling) ran on
  the development PC, but no test wrote the real clipboard.
- A hardware H.264 decoder in the viewer (the viewer selected the software decoder on the
  development PC).
- Real physical mouse and keyboard input from the viewer into the host desktop, including
  actually dragging a window with `SendInput`. Input mapping, record mode and release-on-reset
  are covered by unit tests; UIPI/elevated windows and physical input from the viewer into a
  real second PC were not tested.
- Closing the viewer from the app flow with the title-bar X or `Ctrl+Alt+Q`, and the
  `Ctrl+Alt+S` chord from a physical keyboard (the viewer was closed with `WM_CLOSE` and
  reopened from **Connect** on two real PCs on 2026-12-29; the title-bar X click and
  `Ctrl+Alt+Q` were not exercised; viewer close and shortcut handling are unit-tested and
  `open_settings` is covered by the single-instance navigation test above).
- A real Windows login/logout with autostart on, including the detached console of
  `host --hidden`. The login entry and StartupApproved handling are covered by unit tests and
  the private-key app test above.
- Multi-monitor arrangements (the development PC and both two-PC machines had one display
  each), so the multi-tile layout, clicking between tiles and mixed-DPI monitor rows were
  not seen at runtime.
- DPI scaling other than 100% and 150% (for example 200%), older Windows 10/11 DWM title-bar
  colors/theming, and Windows N editions without the Media Feature Pack.
- Screen-reader access to the custom-drawn app controls (buttons, switches, text fields,
  display tiles), Windows high-contrast themes and the Windows text-size setting.
- Rendered performance on other GPUs, 4K sources or 60 fps targets.
- Capture of elevated (UAC) or DRM-protected windows.
- The icon as actually drawn on the Windows taskbar itself (the Explorer file icon was
  extracted through the shell's `SHGetFileInfo` and matched), and icon rendering at other
  DPI scalings or in high-contrast themes.
