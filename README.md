# RustUnion

**RustUnion** is a standalone Windows remote desktop and mouse & keyboard sharing app
written in Rust. It streams a window or a whole display from one Windows PC to another, lets
the viewer control the host with its own mouse and keyboard, and reconnects by itself when
the host restarts or the network drops. Remote desktop and mouse & keyboard sharing are two
separate parts that run on their own and can be used at the same time. Everything is in one
`rustunion.exe`: capture, H.264 encoding and decoding, encryption, pairing, the viewer
window, input injection, the app window and Windows autostart.

> **Status:** 2027.1.5. The 2026.12.4 base was verified on one Windows 11 PC over loopback
> and on two real Windows 11 PCs on one LAN (remote desktop + mouse & keyboard link at the
> same time, app **Find** for the desk host, stop independence and viewer reconnect). In the
> user's 2026.12.4 test, physical edge crossing between two PCs worked but the pointer was
> much too fast on the 100% PC when shared from the 150% PC; the protocol-version-3 fix is
> unit-tested but not yet re-tested on two PCs. Real physical input injection in general,
> window handoff, clipboard transfer between two PCs, hardware H.264 decoding, CLI discovery
> across two PCs and a real Windows login with autostart have not been verified yet. The
> notification-area icon and the Start with Windows tray start have not been checked visually
> on a desktop yet. See [Verification](#verification).
>
> Changes in 2026.12.5 (shorter pairing codes with **New code**, Settings tabs, layout-aware
> key input, lower-latency video, a window-handoff fix, natural pointer speed across PCs with
> different display scaling, minimize to the notification area, **Start with Windows** in the
> notification area and the Windows installer) are unit-tested; the installer was built and
> silently installed and uninstalled on one PC, but the changes are not yet verified on two
> real PCs.
>
> Changes in 2027.1.0 (an approval code shown on both PCs with **Approve**/**Deny**, the screen
> layout diagram on the **Share input** page, a covered shared window coming to the front
> before remote clicks and wheel events with the pointer move and the click in one
> `SendInput` call, and a fix for the desk-mode edge bounce) are unit-tested; the approval
> prompt, the screen layout drag and the new window-click handling have not yet been tried on
> two real PCs.
>
> Changes in 2027.1.1 (first-contact pairing: leave the pairing code empty, both PCs show the
> same code derived from the encrypted handshake, and after **Approve** on the sharing PC its
> pairing code is sent to the other PC and saved (shown on **Connect** when the viewer closes);
> stream protocol version 4 and desk protocol version 5) are unit-tested; the two-PC flow has
> not been tried yet. Changes in 2027.1.2: **Find** on **Use input** and **Connect** starts
> connecting at once when exactly one PC answers, so no separate **Connect** click is needed.
> Changes in 2027.1.3: a handed-off window streams with the app's Video settings (60 fps and
> 16 Mbit/s are recommended for video) and no longer captures the sharing PC's pointer, so no
> second cursor jumps and dances in the window; the viewer scales frames bilinearly so a
> resized viewer stays smooth. Unit-tested, not yet verified on two PCs.
>
> Changes in 2027.1.4 (stream protocol version 5, desk protocol version 6): optional
> WASAPI loopback **system audio** for remote desktop (on by default in the app settings and
> in the command-line `host`/`view`, off for handed-off windows; `--no-audio` turns it off),
> optional remote desktop **clipboard text** sync both ways (on by default in the app and
> CLI, off for handed-off windows; `--no-clipboard` turns it off), **drag-and-drop file upload** from
> the viewer to the host's `Downloads\RustUnion` (viewer to host only, `.part` then rename,
> sanitized names, max 8 GiB), **adaptive bitrate** with **Auto/Text/Video** quality
> presets and a 15/24/30/60 fps choice, a **failed-handshake rate limit** (5 failures per
> 60 s locks an IP out for 60 s on both stream and desk hosts), **version exchange** with an
> `update one PC` warning in the viewer title and log-only warnings on desk links, viewer
> hotkeys (`F11` full screen, `Ctrl+Shift+P` pause input, `Ctrl+Shift+B` send back or close,
> `Ctrl+Shift+Q` release input) and an fps/drops/codec/host-version stats line, **Recent PCs**
> with **Wake** (Wake-on-LAN), a dynamic tray menu (**Start/Stop Share input** or **Stop Use
> input**), optional **Share input at sign-in**, and a **Tools** settings tab: GitHub
> **Check for updates** (lookup only, never downloads or installs), **Restart as
> administrator**, **Run self-test**, and an in-memory **View log** (last 300 lines) with
> **Copy log** / **Clear log**. These are unit-tested only; the audio, clipboard, file drop,
> WOL, UAC restart, update network check, tray menu and new settings screens have not been
> verified at runtime on one or two PCs. See [Verification](#verification).
>
> Changes in 2027.1.5: in desk mode the PC with remote control now keeps control while a UAC prompt
> or the lock screen is open (the secure desktop, which cannot be controlled) and resumes
> pointer and keyboard input when it closes, instead of giving control back at the first
> blocked `SendInput`. A blocked `SendInput` from an elevated window in front still returns
> control. The change builds and passes the existing tests; a real UAC prompt on two PCs has
> not been tried yet.
>
> Also in 2027.1.5: in desk mode the sharing PC now sends its **system audio** (WASAPI
> loopback of the default output) to the PC that has control, which plays it on its own
> default output. Audio starts when control crosses the edge and stops when control returns
> to the sharing PC. Desk protocol version 7 adds `AudioFormat` and `AudioChunk`, so both PCs
> must run the same build (older builds reject the connection). The **System audio** switch
> on **Settings → Mouse & keyboard** (`desk_audio`, default on) and `--no-audio` on `desk
> share`/`desk connect` turn it off. Untested with sound on two real PCs.
>
> Also in 2027.1.5: transport encryption can be turned off for a private LAN. The default is
> still encrypted; **Encrypt connections** on **Settings → Remote desktop** (or `encryption=0`
> in `settings.txt`, `--no-encryption` on `host`, `view`, `desk share` and `desk connect`)
> sends all session data in plain text. The Noise handshake still runs to check the pairing
> code and derive the six-digit confirmation code, and both PCs must use the same setting;
> otherwise the connection is refused with a message naming the mismatch, and the connecting
> PC stops instead of retrying. Older RustUnion versions always encrypt and do not send the
> mode byte, so they cannot connect to a PC with encryption off (the older side shows a closed
> connection or a decrypt error, not the mismatch message). Unit-tested only; plaintext
> traffic on two real PCs and the mismatch message in the app have not been checked.
>
> Versions are dated like Home Assistant (`YYYY.M.P`: year, month without a leading zero,
> patch). The patch starts at `0` for the first release in a month and goes up by one for
> each later release in the same month (for example `2026.12.0`, then `2026.12.1`;
> January 2027 starts at `2027.1.0`). See [Versioning](docs/guide.md#versioning).

## Features

- **App window with six pages in two groups** (dark theme, amber accent, custom-drawn, no
  console window): **REMOTE DESKTOP** (**Share**, **Connect**, **Displays**) and **MOUSE &
  KEYBOARD** (**Share input**, **Use input**), with **Settings** below them:
  - **Share** — start and stop sharing your screen, pick a display or window from the live
    source list, see the pairing code and LAN address with copy buttons and **New code**,
    and watch the host status (waiting, viewer connected, streaming).
  - **Connect** — enter the host address and pairing code (or click **Find** to locate a host
    on your local network) and open the viewer; full-screen toggle and built-in tips. A
    **Recent PCs** card lists up to the last 8 hosts (click to fill the address; **Wake**
    sends a Wake-on-LAN magic packet, and a saved MAC address is used automatically when
    connecting). On the
    first connection leave the pairing code empty: both PCs show the same six-digit code,
    and after **Approve** on the sharing PC it sends its pairing code and the connecting PC
    saves it. The sharing PC must approve the connection when the code it shows matches the
    code in the viewer's title bar.
  - **Displays** — your real Windows screen arrangement drawn to scale; click a display tile
    to choose what to share and start or stop sharing from there.
  - **Share input** — share this PC's mouse, keyboard, copied text and sound (the other PC
    hears this PC's system audio while it has control): drag the **Other PC**
    screen in the screen layout diagram to the side of this PC where it sits (or pick
    **Left** / **Right** / **Top** / **Bottom**), start or stop with **Share** / **Stop**,
    see the desk status and pairing code with **New code**, and switch **Allow another PC on
    the network**.
  - **Use input** — use another PC's mouse, keyboard and copied text, hear its system audio
    while you have control, and get windows sent
    over: address field with **Find**, pairing code field (leave it empty on the first
    connection) and **Connect** / **Stop**, and the same **Recent PCs** card. While it waits for approval the status line
    shows the code; the sharing PC approves the connection when the codes match, and the
    connecting PC saves the pairing code it receives.
  - **Settings** — three tabs: **Remote desktop** (port, Allow other PCs, Remote control, Show
    cursor, Software encoder, **Encrypt connections**; Startup card with **Start with Windows** and **Share input at
    sign-in**; Video card with **Auto/Text/Video** presets, frame rate 15/24/30/60, bitrate
    2–32 Mbit/s, maximum size 720p to 4K and **Adaptive quality (Auto)**; Viewer card with
    open full screen, software decoder, **System audio** and **Clipboard sync**),
    **Mouse & keyboard** (**Allow another PC**, the desk LAN switch `desk_allow_lan`; and
    **System audio**, the desk audio switch `desk_audio`),
    and **Tools** (update check, **Restart as administrator**, **Run self-test**, **View
    log**, **Copy log**, **Clear log**). Details are in [docs/guide.md](docs/guide.md).
  - **Pairing codes:** a new host code has 16 characters (80 bits) in four groups, for
    example `ABCD-EFGH-IJKL-MNOP`. **New code** on **Share** or **Share input** saves a fresh
    code to `host-code.txt`; a running remote desktop host or **Share input** stops and starts
    again with the new code. Older 24-character codes from earlier versions still work.
  - The sidebar footer shows two rows at the same time: **Remote desktop** (Off, Sharing,
    Viewer open, Both on) and **Mouse & keyboard** (Off, Sharing, In use).
- **App icon:** an amber rounded tile with a dark bold "R", the same mark as the sidebar
  logo. It is embedded in `rustunion.exe` for the Explorer file icon and the taskbar button,
  and set as the window icon on the app window, the viewer and the demo window.
- **Notification area (tray):** the app window's minimize button hides it from the taskbar
  and shows the app icon in the notification area by the clock. Click or double-click   the icon to restore the window; right-click it for **Open RustUnion**, **Start Share
  input** / **Stop Share input** (or **Stop Use input**) and **Exit**. **Exit**
  stops sharing like closing the window. The icon returns if Explorer restarts, and clicking
  minimize falls back to a normal minimized window if the icon cannot be created.
- **Two separate parts that can run at the same time:** remote desktop sharing, remote
  desktop viewing, sharing input and using input have their own threads, buttons and status
  lines and do not stop each other. Share the screen and share input, or share the screen
  and use another PC's input, at the same time. One mouse & keyboard task runs at a time on
  a PC; the other mouse & keyboard page says to stop the running task first.
- **Approve each connection with a matching code, without typing the pairing code:** on
  the first connection between two PCs, leave the pairing code field empty (on **Connect** or
  **Use input**). Both PCs derive the same six-digit code (for example `482 913`) from the
  encrypted handshake: the sharing PC shows it in a prompt with the other PC's name, and the
  connecting PC shows it in the viewer window's title bar (or the **Use input** status line).
  Click **Approve** on the sharing PC when the codes match; **Deny** or `Esc` rejects the
  connection and the connecting PC stops instead of retrying. After **Approve**, the sharing
  PC sends its pairing code over the encrypted link and the connecting PC saves it, so later
  connections and window handoff need no code. A code shown on the connecting PC that does
  not match the sharing PC fails with a request to update RustUnion on both PCs. The prompt
  opens over any page and brings the app window forward, also from the notification area.
  Typing a pairing code still works, and the command-line `host` and `desk share` accept
  only a PC that already has the pairing code (no approval prompt).
- **Mouse & keyboard sharing (desk mode, software KVM):** the PC with the physical mouse and
  keyboard (**Share input**) listens on TCP port 4260 (encrypted with the same Noise handshake
  and pairing code). Move the pointer out
  of the chosen screen edge and the other PC takes over mouse and keyboard with
  `SendInput`; move its pointer back to its edge (or press `Ctrl+Alt+Q` on the sharing PC) to
  get control back. No video window is involved while you just share input. While the other
  PC has control, the sharing PC also sends its system audio (WASAPI loopback of the default
  output, PCM16) over the same encrypted link, and the PC with control plays it on its own
  default output; audio starts when control crosses the edge and stops when control returns.
  Turn it off with the **System audio** switch on **Settings → Mouse & keyboard** or
  `--no-audio`.
- **Drag windows between PCs (Use input):** start dragging a window by its title bar and
  cross the edge; the window disappears on the sharing PC, appears in a viewer window near
  the other PC's edge and accepts the shared mouse and keyboard. Drag that viewer window to
  the screen edge (or close it) to send the window back to the sharing PC.
- **Copy and paste (Use input, and remote desktop when enabled):** plain text copied on
  either PC (`Ctrl+C`) goes over the encrypted link and lands on the other PC's clipboard,
  ready for `Ctrl+V` there. Desk mode does this while the link is connected; remote desktop
  mode does it when **Settings → Remote desktop → Clipboard sync** is on. On the command
  line, `host` and `view` enable clipboard sync by default and `--no-clipboard` disables
  it; handed-off windows never sync the clipboard. Up to 65 000 bytes (about 64 KiB) per
  copy, text only.
  Existing clipboard content is not sent when the link connects, and text received from the
  other PC is not echoed back.
- **Remote desktop extras (when enabled):** **System audio** streams the host's default
  playback endpoint as PCM16 over the same encrypted stream (WASAPI loopback; host mix
  format; viewer plays it on its default output). With the viewer focused, **F11** toggles
  full screen, `Ctrl+Shift+P` pauses input forwarding, `Ctrl+Shift+B` sends a handed-off
  window back or closes the viewer, and `Ctrl+Shift+Q` releases held input. The host sends
  its version after `StreamInfo` (the viewer sends its version too); the viewer title shows
  `host <version>` and `update one PC` when the versions differ. Drag files from Explorer onto the viewer to upload them to the
  host's `Downloads\RustUnion` (or the data folder's `received` directory when there is no
  user profile), max 8 GiB per file; the host does not send files to the viewer.
- **LAN auto discovery:** no need to look up the other PC's IP address. A streaming host or
  desk sharing that listens on a LAN address (`--bind 0.0.0.0`; **Allow other PCs** for the
  remote desktop host or **Allow another PC on the network** for **Share input** in the app)
  answers a small UDP broadcast request on UDP 4252 (streaming host) or UDP 4260 (desk
  sharing). **Find** on the Connect and Use input pages fills in the found PC's address, and
  when exactly one PC answers it also starts connecting at once;
  `rustunion discover` lists every RustUnion PC on the local network with its address, and
  `desk connect` and `view` work without an address when exactly one answers. Replies never
  contain the pairing code; a PC without the code pairs on first contact after **Approve**
  on the sharing PC.
- **Stream a display or a window** from Windows Graphics Capture, encoded to H.264 through
  Media Foundation (`kessel-video`; hardware encoder preferred, `--software` fallback).
- **View and control** from another PC with a `winit` + `softbuffer` viewer window: scaled
  frames with the aspect ratio kept, mouse and keyboard forwarding, wheel, extended keys,
  window dragging and drag clamping at the video edge. A remote click or wheel event on a
  shared window first brings that window to the front on the host (with a short wait and one
  Alt-tap retry if Windows keeps another window in front), and the pointer move and the click
  go in one `SendInput` call, so it also works when another window covers it there.
- **Encrypted connection:** Noise `NNpsk0_25519_ChaChaPoly_BLAKE2s` over TCP (default port
  4252), authenticated by an 80-bit pairing code (16 characters; older 24-character codes
  are accepted too) or by first-contact pairing with the fixed pairing key and an approval
  prompt on the sharing PC. The host keeps its code in `host-code.txt`; the viewer saves the
  last address and the code it paired or connected with. Encryption is on by default.
  **Encrypt connections** on **Settings → Remote desktop** (`encryption=0` in `settings.txt`,
  or `--no-encryption` on `host`, `view`, `desk share` and `desk connect`) turns it off for a
  private LAN: the Noise handshake still runs to verify the pairing code and show the
  confirmation code, but the video, input, audio, clipboard text and files then travel in
  plain text on the network. Both PCs must use the same setting; a mismatch is refused with
  a message that says which PC has encryption on and which has it off. Older versions always
  encrypt; with encryption off, first-contact pairing in desk mode also sends the pairing
  code (`Paired`) in clear text.
- **Reconnects on its own:** when the host is off or the connection drops, the viewer keeps
  the last frame dimmed, shows the retry state in the title bar and reconnects with backoff.
- **Safe input release:** held keys and buttons are released when the viewer loses focus, the
  session ends or the peer goes silent. `--record-input FILE` logs input instead of injecting
  it.
- **Autostart with Windows:** **Settings → Start with Windows** (or `autostart on`) starts
  RustUnion in the notification area at login and immediately starts remote desktop sharing
  with the saved port, video and input options and the same pairing code from
  `host-code.txt`. Click the icon to open the window. **Share input at sign-in** (default
  off) also starts **Share input** at login; otherwise mouse & keyboard sharing is not
  started automatically. `autostart on -- <host options>` still stores the old hidden host
  command for custom command-line options.
- **CLI for scripts:** `list`, `host`, `view`, `desk share|connect`, `discover`, `demo`,
  `settings` and `autostart status|on|off`. The command-line `host` and `desk share` accept
  connections without the approval prompt; the app window asks.
  The binary is a GUI program, so double-clicking it never opens a console; command-line runs
  from `cmd.exe`, PowerShell, Git Bash or scripts still print their output. In an interactive
  `cmd.exe` window the prompt returns at once while the output still prints; PowerShell, Git
  Bash, pipes and scripts wait as usual.

## Download and install

1. Download `rustunion-2027.1.5-windows-x64-setup.exe` from the
   [latest release](https://github.com/cronner/RustUnion/releases/latest) and run it. The
   installer is per-user and needs no administrator rights. It installs to
   `%LOCALAPPDATA%\Programs\RustUnion`, creates a Start menu shortcut and offers an optional
   desktop shortcut and an optional **Start with Windows** task. Uninstall it from Windows
   Settings → Apps; the pairing code, settings and viewer profile stay in
   `%LOCALAPPDATA%\RustUnion`. The installer is not code-signed, so Windows SmartScreen may
   ask for confirmation (**More info → Run anyway**).
2. Or download the portable `rustunion.exe` (or the zip with docs) and put it in any folder.
   There is no runtime to install.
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
   (or type the address), leave the pairing code empty on the first connection (or type the
   saved code), and click **Connect**. The viewer opens in its own window with the
   confirmation code in its title bar; on the sharing PC, click **Approve** when the code in
   the prompt matches. The pairing code is sent to the connecting PC and saved. The viewer
   reconnects by itself if the connection drops.
4. For mouse & keyboard sharing, open **Share input** on the PC with the physical mouse and
   keyboard, choose the edge where the other PC sits and click **Share**. On the other PC,
   open **Use input**, click **Find**, leave the pairing code empty on the first connection
   (or type the saved code) and click **Connect**. When the sharing PC shows the prompt with
   the same code as the Use input page, click **Approve**. Remote desktop sharing and viewing
   keep running on both PCs at the same time.

### Try it on one PC (loopback, command line)

```sh
# Terminal 1: an animated test window titled "RustUnion Demo" (Esc closes it)
.\rustunion.exe demo

# Terminal 2: share that window (or omit --window to share the primary display)
.\rustunion.exe host --window "RustUnion Demo"

# Terminal 3: open the viewer and enter the pairing code printed by the host
.\rustunion.exe view 127.0.0.1:4252 --code ABCD-EFGH-IJKL-MNOP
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
   .\rustunion.exe view --code ABCD-EFGH-IJKL-MNOP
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

### Share one mouse and keyboard and move windows (Share input / Use input)

1. On the PC with the physical mouse and keyboard, open **Share input**, drag the **Other
   PC** screen in the layout to the side where it sits (or pick **Left**, **Right**, **Top**
   or **Bottom**) and click **Share** (or run `rustunion.exe desk share --edge right`). It
   shows the listening address and the pairing code from `host-code.txt`.
2. On the other PC, open **Use input**, click **Find** to fill in the sharing PC's address
   (or type it), enter the same pairing code and click **Connect** (or run `rustunion.exe
   desk connect --code CODE`, which finds the only sharing PC on the local network, or
   `rustunion.exe desk connect 192.168.1.20:4260 --code CODE`).
3. Move the pointer to the chosen edge on the sharing PC: the other PC now gets mouse and
   keyboard and plays the sharing PC's system sound while it has control. Move its pointer
   back to its edge to return, or press `Ctrl+Alt+Q` on the sharing PC; sound stops when
   control returns.
4. Copy text on either PC (`Ctrl+C`) and paste it on the other (`Ctrl+V`). Text is shared
   both ways while the desk link is connected.
5. Drag a window by its title bar over the edge: it opens in a viewer window on the other PC.
   Drag that viewer window to the edge or close it to send the window back. The handed-off
   window streams with the **Settings** video values (frame rate, bitrate, maximum size,
   software encoder) with no captured pointer in the picture; for video in the window, choose
   60 fps and 16 Mbit/s in **Settings** (the next window you hand off uses the new values).

Both PCs need TCP port 4260 open on private networks, and for window handoff the sharing PC
must allow `rustunion.exe` (it opens a temporary stream port). For discovery allow UDP 4260
(desk sharing) and UDP 4252 (streaming host) on private networks on the sharing PC. Without
`--code` a connecting PC uses its saved `viewer.txt` code for that host; with no saved code
(for example for a desk host on port 4260) it pairs on first contact with an app host. Without
`--bind 0.0.0.0` (command line) or **Allow another PC on the network** (on **Share input** or
**Settings → Mouse & keyboard**) mouse & keyboard sharing only listens on loopback and does
not answer discovery; **Allow other PCs** belongs to the remote desktop host and does not
change this. Remote desktop sharing and viewing keep running while you share or use input.
One mouse & keyboard task runs at a time on a PC (either **Share input** or **Use input**).
An existing `settings.txt` without `desk_allow_lan` starts it equal to `allow_lan`, so an
install with LAN off keeps desk sharing on loopback after the upgrade.
A step-by-step check on two real PCs is in [docs/desk-two-pc-test.md](docs/desk-two-pc-test.md).

### Start with Windows in the notification area

Open the app (`rustunion.exe`, `rustunion.exe settings`, or `Ctrl+Alt+S` in the viewer) and
turn on **Settings → Start with Windows**. The line under it shows `tray; same code
ABCD-EFGH-IJKL-MNOP`, with the pairing code from `host-code.txt`. At Windows login,
RustUnion opens hidden in the notification area by the clock and starts remote desktop
sharing with the saved port, video, input and display settings. The pairing code is the same
one the app shows; **New code** changes it for the next login too. If a display or the
capture service is not ready at login, the tray start retries sharing every 5 seconds until
the host is listening. Click the notification-area
icon to open the window, or right-click it and choose **Open RustUnion**, **Start Share
input** / **Stop Share input** (or **Stop Use input**) or **Exit**. Mouse & keyboard sharing
starts at login only when **Settings → Share input at sign-in** is on.
From the command line:

```sh
.\rustunion.exe autostart status
.\rustunion.exe autostart on
.\rustunion.exe autostart off
```

`autostart on` writes the same tray entry (`"rustunion.exe" --tray`). With old custom host
options after `--` (for example `autostart on -- --port 4300 --fps 60 --no-input`), it still
stores a hidden `host` command instead; `autostart off` removes it without remembering the
options, and opening the app then replaces that entry with the tray entry.

The login entry is `RustUnionHost` under the current user's `Run` key; no administrator rights
are needed. Changing settings updates the entry. The window can also be minimized to the
notification area by hand; click the icon to restore it. **Exit** on the tray menu or closing
the window stops sharing and ends RustUnion.

## Commands

| Command | Purpose |
| --- | --- |
| `rustunion` | Open the app window on Share |
| `rustunion --tray` | Open the app hidden in the notification area and start remote desktop sharing, plus Share input when **Share input at sign-in** is on (used by Start with Windows) |
| `rustunion settings` | Open the app window on Settings (brings an open window forward) |
| `rustunion list` | List displays and visible windows with source ids |
| `rustunion host [OPTIONS]` | Share a display (default) or window and accept remote input |
| `rustunion view [HOST:PORT] [OPTIONS]` | Connect, view and control a host; retries automatically; without an address it uses `viewer.txt`, or else a host found on the local network |
| `rustunion desk share [OPTIONS]` | Share this PC's mouse, keyboard and copied text; the other PC sits at `--edge left\|right\|top\|bottom` |
| `rustunion desk connect [HOST[:PORT]] [OPTIONS]` | Use another PC's mouse, keyboard and copied text, and get handed-off windows; without an address it finds the only sharing PC on the local network |
| `rustunion discover [--timeout SECONDS]` | List RustUnion PCs on the local network (desk sharing and streaming hosts) with address and ready-to-use commands |
| `rustunion demo [--size WxH] [--fps N]` | Open an animated test window for loopback checks |
| `rustunion autostart [status\|on\|off] [-- HOST OPTIONS]` | Show or change the login entry (tray start by default; custom `host` options after `--` use the legacy hidden host) |

Common host options: `--bind 0.0.0.0`, `--port 4252`, `--fps 30`, `--bitrate-mbps 8`,
`--max-size 1920x1080`, `--no-cursor`, `--no-input`, `--no-audio`, `--no-clipboard`,
`--software`, `--once`, `--hidden`, `--code CODE`, `--no-encryption`. Common viewer options: `--code CODE`,
`--no-audio`, `--no-clipboard`, `--no-encryption`, `--headless`, `--exit-after-frames N`, `--snapshot FILE.png`,
`--reconnect`/`--no-reconnect`, `--fullscreen`, `--position X,Y`, `--size WxH`, `--software`,
`--timeout SECONDS`. Desk options: `desk share --bind 0.0.0.0
--port 4260 --edge right --code CODE --no-audio --no-encryption`; `desk connect [HOST:PORT] --code CODE
[--no-reconnect] [--no-audio] [--no-encryption]`. Discovery: `discover --timeout 1.5` (0.2 to 10 seconds, default 1.5).

See [docs/guide.md](docs/guide.md) for every option, how the protocol works, saved files,
security limits and verification details.

## Build from source

Requirements: Rust stable with the MSVC toolchain and Windows 10/11 SDK (Rust 1.88 or newer,
edition 2024).

```sh
cargo build --release
.\target\release\rustunion.exe --help
```

To build the installer, install Inno Setup 6.3 or newer and run `ISCC.exe installer\rustunion.iss`
from the repository root after the release build. It writes
`dist\rustunion-2027.1.5-windows-x64-setup.exe`.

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
2026.12.4 for the split, desk and discovery checks, 2026.12.2/2026.12.3 for the earlier desk
and discovery checks), unless a bullet says it was run on two real PCs:

- Changes in 2027.1.5 (desk mode keeps control during a UAC prompt or lock screen, and resumes input
  when it closes; desk mode sends the sharing PC's system audio to the PC with control;
  desk protocol version 7; transport encryption can be turned off): `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test` and `cargo build --release` pass
  on one PC. Unit tests cover desk protocol v7 `AudioFormat`/`AudioChunk` encode/decode and
  validation, the encryption mode byte in the Noise handshake (encrypted and plain round
  trips, empty payload from older peers read as encrypted, unknown mode rejected), plain
  frame framing, mismatch refusal (an encrypted client is refused by a plain host and the
  other way around, with the host sending its mode answer first),   and the `encryption` setting
  (`settings.txt` load/save, default on). Not checked with
  a real UAC prompt or lock screen, or on two PCs; the secure desktop check
  (`OpenInputDesktop`), the resume path, WASAPI loopback capture on the sharing PC and
  playback on the PC with control are runtime unverified. Turning encryption off was not
  checked on a network: the plaintext frames, the mismatch message in the app and UI
  toggle/notice, the `--no-encryption` flag on the CLI and the viewer child from
  **Connect** are unit-tested or compiled only. The 2027.1.5 performance pass (shared
  frames without cloning, reused transport/protocol/audio/desk buffers, one-call frame
  writes, cached GDI objects and backbuffer, capped clipboard read, atomic settings and
  host-code saves, background self-test, capped approval queue) is unit-tested and builds
  with `cargo build --release`; actual CPU, memory and fps use, the painted window and
  two-PC behavior were not measured or inspected.
- Changes in 2027.1.4: `cargo test` (232 tests; one LAN-discovery search test can fail
  in parallel runs and passes alone) covers the new modules: WASAPI loopback audio format and
  chunk handling; remote desktop clipboard message encode/decode, size limit (65 000 bytes)
  and echo suppression; drag-and-drop file upload (sanitized names, `.part` then rename,
  max 8 GiB, chunks); failed-handshake rate limiter (5 failures per 60 s, 60 s lockout);
  version exchange and title formatting (`host <ver>`, `update one PC`); adaptive bitrate
  step rules (lower 15 %/s on drops, floor `max(base/4, 300 kbit/s)`, raise 10 % every 5 s)
  and `QualityPreset` mapping; `recent_pcs.tsv` load/save/limit and Wake-on-LAN
  magic packet; update-check version compare and URL validation; self-test and log ring
  buffer; desk protocol v6 `Version`; viewer hotkeys; new settings fields. Only unit tests
  and `cargo build --release` ran: no audio device, real clipboard, drag-and-drop, WOL,
  UAC restart, GitHub update request, self-test window, Tools tab screenshot, tray menu,
  Share input at sign-in login, or two-PC run was exercised. The winit viewer, GDI app
  window and Windows clipboard/audio code compile and are linked, but their runtime
  behavior is unverified. `cargo check --target aarch64-pc-windows-msvc` passes; no ARM64
  build or runtime test was made.
- Changes in 2026.12.5: `cargo test` (128 tests) covers 16-character and legacy
  24-character pairing codes, `rotate_host_code`, **New code**, the Settings tabs, the shared
  key builder (layout virtual keys without `KEYEVENTF_SCANCODE`, scan-code fallback, extended
  keys) and `ToUnicodeEx` checks for Danish `ø`, `æ`, `å`, shifted capitals and AltGr `@`,
  US/German layout mapping, viewer blit scaling, desk motion conversion between display
  scalings and absolute pointer clamping, the tray autostart command and moved-path refresh,
  legacy host-entry detection for our own executable name, the Start with Windows summary
  with the same pairing code, the autostart retry phase (retries until the host listens), and
  the existing frame gate and desk geometry. `ISCC.exe installer\rustunion.iss` built
  `dist/rustunion-2026.12.5-windows-x64-setup.exe`; a silent install into a temporary folder
  installed the app and docs, the installed `rustunion.exe --version` reported `2026.12.5`,
  and the uninstaller removed the test install cleanly. The optional **Start with Windows**
  task and uninstall cleanup of an autostart entry were not run.
  A loopback release host and headless viewer
  authenticated with a new 16-character code and with an older 24-character code and each
  decoded 3 frames with 0 decode errors (software decoder). The notification-area icon,
  minimize-to-tray, the tray menu, the `--tray` startup and the login retry were not exercised
  because another RustUnion instance was already running and the project rules forbid real
  desktop interaction; the app window was not inspected visually for this change. Real
  two-PC checks are still open.
- `cargo test` — 162 unit tests: pairing (including six-digit confirmation codes from the
  handshake hash and first-contact pairing), protocol (including `ConnectRequest`,
  `ApproveCode`, `ApprovalDenied` and `Paired`), chunking, Noise handshake over loopback
  TCP, snapshot writing, retry timing, viewer titles/shortcuts, input queue, scan-code
  mapping, pointer clamping, window activation before remote clicks (including the Alt-tap
  input builder), batched pointer move + button/wheel input builders, record mode, autostart
  quoting and private-key registry round
  trips, settings file parsing and login arguments, display layout fitting, text-field
  editing and filters, the embedded app icon PNG, the frame gate, plus desk mode: message
  encode/decode and limits, edge-crossing geometry, cursor parking/return/warp points, the
  handover grace after control returns, the approval queue (approve, deny, stop, arrival
  order), the desk screen layout diagram and drag-to-edge side
  picking, window placement and return position, address parsing, title sanitizing,
  clipboard message encode/decode/size rules, the clipboard echo-suppression tracker,
  simulated clipboard sync
  between two endpoints (both directions, no echo, busy clipboard, non-text copies), a
  maximum-size clipboard message through a real encrypted connection pair, three real
  encrypted desk links over loopback (greeting, clean stop, wrong pairing code rejected;
  approval code with Deny and Approve; clipboard text both ways with echo suppression and
  keepalive over a simulated clipboard), the viewer's wait for approval and stop on Deny
  over a real encrypted loopback pair, and the app's modal prompt blocking the page and
  answering the host,
  and LAN discovery: reply encode/decode limits, malformed, truncated and trailing-byte
  datagrams rejected, a real responder over loopback (answer, wrong kind ignored, non-request
  datagrams ignored, port closed on drop), two services found in one search, an empty search,
  result sorting (other PCs before this PC), computer-name cleaning, and the app's **Find**
  logic (rescan versus stepping through fresh results, wrap-around, 15 s expiry, field fill,
  notices for one and several PCs, and keeping an address typed during a search), and the
  split app: `desk_allow_lan` defaults/parsing/round-trip, old settings files without
  `desk_allow_lan` keeping desk sharing on loopback when `allow_lan=0`, six-page index
  round-trip, the two sidebar status summaries (and that the widest row fits its column at
  96 and 150% DPI), the bind address following each host's own LAN switch, and separate
  controls on Share input, Use input and Settings. The approval prompt was painted
  off-screen for both questions and checked at 96 DPI; clicking Approve/Deny in the real
  app window and the two-PC flow have not been tried yet.
- `cargo clippy --all-targets -- -D warnings` and the release build pass. The exe uses the
  Windows GUI subsystem, `--help` from Git Bash and `cmd /c "rustunion.exe --version"` both
  print output, and `rustunion 2026.12.4` is printed.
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
  on the Desk page (now **Use input**, re-checked in 2026.12.4 above) filled
  `192.168.1.141:4360` and showed `Found "TestDesk" at 192.168.1.141:4360 (edge right).`;
  with no host running, Connect **Find** showed `No host PC answered on the local network
  (check sharing and Windows Firewall).` Screenshots of both pages (footer `Version
  2026.12.3`) were inspected. Loopback-only listeners and the one-shot handoff host skip the
  responder (code path, not exercised at runtime).
- **Remote desktop and mouse & keyboard as separate parts** (release build 2026.12.4, one
  PC, 150% scaling, private data folder and registry keys, synthetic window messages,
  screenshots of all six pages inspected): the sidebar showed **REMOTE DESKTOP** (Share,
  Connect, Displays), **MOUSE & KEYBOARD** (Share input, Use input) and Settings below a
  separator, with footer rows `Remote desktop: Off` and `Mouse & keyboard: Off`. **Share
  input → Share** opened `0.0.0.0:4260` TCP and UDP 4260 only; `discover` listed only the
  desk service, and the footer showed `Remote desktop: Off` / `Mouse & keyboard: Sharing`.
  **Share → Start sharing** then opened TCP/UDP 4252 as well; `discover` listed `AI-PC
  192.168.1.141:4252 remote desktop` and `AI-PC 192.168.1.141:4260 desk`, the footer showed
  `Remote desktop: Sharing` and `Mouse & keyboard: Sharing`, and a headless `view
  127.0.0.1:4252 --code ...` decoded 3 frames (0 decode errors) while input was shared. **Stop
  sharing** on Share closed 4252 and UDP 4252 while 4260 and UDP 4260 stayed open; `discover`
  still listed the desk service and Share input still showed **Stop** and `Listening on
  0.0.0.0:4260; waiting for the other PC.` Using a headless `desk share --port 4360 --name
  TestDesk --code <same code>` and a fresh data folder: **Use input → Find** filled
  `192.168.1.141:4360` and showed `Found "TestDesk" at 192.168.1.141:4360 (edge right).`;
  **Connect** with an empty code field (saved code) connected (`Connected to "TestDesk".`,
  TCP `192.168.1.141:60695 -> 192.168.1.141:4360` established), and the footer showed `Remote
  desktop: Off` / `Mouse & keyboard: In use`. With **Use input** still connected, **Share →
  Start sharing** opened TCP/UDP 4252 while the desk link stayed up, the headless viewer
  again decoded 3 frames, and a screenshot showed `Remote desktop: Sharing` and `Mouse &
  keyboard: In use` in the footer. **Stop** on Use input closed the desk connection while the
  remote desktop host stayed on. While Use input was active, Share input showed `Not sharing.
  Stop Use input before sharing this PC.` with a disabled **Share** button, and a click gave
  `Stop Use input first.` without opening a listener; while Share input was active, Use
  input showed `Not connected. Stop Share input before using another PC.`, a disabled
  **Connect** button and, on click, `Stop Share input first.` With the app's own Connect
  viewer opened against a loopback host (an older `settings.txt` with `allow_lan=0` and no
  `desk_allow_lan`), the host bound `127.0.0.1:4252` only, a child viewer process was
  running, and the screenshot showed `Remote desktop: Both on` on one line in the footer;
  closing the app ended the viewer (no `rustunion` processes left). The older settings file
  also kept the desk host on `127.0.0.1:4260` only (no UDP). With **Settings → Mouse & keyboard →
  Allow another PC** switched off, `settings.txt` got `desk_allow_lan=0`, Share input listened
  on `127.0.0.1:4260` only (no UDP) and answered no discovery, and toggling it back on while
  sharing showed `Saved. Stop sharing input and start again to use the new option.`
  (`desk_allow_lan=1`); the remote desktop host with its own **Allow other PCs** on still
  bound `0.0.0.0:4252` and UDP `0.0.0.0:4252` while the desk host stayed on `127.0.0.1:4260`.
  All listeners were gone after stopping, and closing the app exited with code 0.
- **App window** at 150% scaling with private registry test keys and a private data folder,
  driven by synthetic window messages and checked with screenshots of every page: Share
  (source list, Start sharing → listening on 192.168.1.141:5055, Stop sharing), Connect
  (typed address, pasted pairing code), Displays (3840×2160 tile, Share this display →
  listening on 0.0.0.0:4252), Settings (defaults, toggles, 60 fps / 16 Mbit/s / 1440p, port
  5055 saved, invalid port 999 rejected with `Port must be 1024 to 65535. Kept 5055.`,
  Start host with Windows writing only the private `Run` value, following settings changes,
  and clearing it when turned off; that was the 2026.12.4 behavior before the
  notification-area change, and the new **Start with Windows** tray entry is not yet
  exercised in the app).
- **Mouse & keyboard pages in the app**: checked in 2026.12.4 on the separate **Share
  input** and **Use input** pages (bullet above); the earlier 2026.12.3 **Desk** page check
  (sidebar icon, five pages, **Share** → `0.0.0.0:4260 LISTENING`, **Stop** → `Not
  sharing.`, idle and listening screenshots) is replaced by it.
- **Viewer placement for handed-off windows**: `view ... --position 120,140 --size 700x420`
  opened a streaming viewer whose outer window rect was `120,140` with a `700x420` client
  area (hardware H.264 encoder, `RustUnion Demo`, 30 fps).
- **Desk link and clipboard loopback**: `desk share` and `desk connect` (release build) over
  `127.0.0.1` with the test pairing code connected, stayed connected for a few seconds with
  clipboard polling active, and were then ended after the check; the real clipboard was not
  written. The mouse & keyboard pages with the clipboard wording and footer `Version
  2026.12.4` were inspected in screenshots at 150% scaling.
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
- **Two real Windows PCs over LAN** (release build 2026.12.4, 2026-12-29; host `AI-PC`,
  Windows 11 IoT Enterprise LTSC 26100, 3840×2160 at 150%; client `cronner-pc`, Windows 11
  Pro 10.0.26300, 2560×1440 at 100%; Private firewall rule; private data folders and
  autostart keys; synthetic window messages; screenshots read with Windows OCR; no real
  mouse or keyboard moved): remote desktop viewing and **Use input** ran at the same time
  over the LAN (TCP 4252 and 4260; host 4K → viewer 1920×1080 @ 30 fps with changing frames;
  app **Find** showed `Found "AI-PC" at 192.168.1.141:4260 (edge right).`; host footer
  `Remote desktop: Sharing` / `Mouse & keyboard: Sharing`, client footer `Remote desktop:
  Viewer open` / `Mouse & keyboard: In use`). Stopping host remote desktop sharing, client
  **Use input**, host **Share input**, or closing the viewer (`WM_CLOSE`) left the other part
  running; the viewer reconnected by itself after sharing restarted, and reopening it from
  **Connect** restored live frames. The run found a status issue: after the host stopped
  **Share input**, the client **Use input** page kept showing `Connected to "AI-PC".` and
  `Mouse & keyboard: In use` while the link retried (remote desktop stayed live). It was
  fixed after 2026.12.4 by emitting the disconnect event on the retry path; not yet
  re-tested on two PCs. Step list, exact strings and limits:
  [docs/desk-two-pc-test.md](docs/desk-two-pc-test.md) and
  [docs/guide.md](docs/guide.md#verification-status).
- **Single instance**: a second `rustunion.exe settings` exited at once and brought the open
  window to the Settings page; closing the app exited with code 0.

Full verification details and limits are in [docs/guide.md](docs/guide.md#verification-status).

Not verified:

- Changes in 2026.12.5 on two real PCs: lower-latency streaming (no periodic
  IDR, two-frame queue), Danish layout input, **New code** restarting running sharing, the
  Settings tabs, dragging a window across the edge with the fixed handoff tracking, the new
  logical-pixel/absolute pointer movement that fixes the pointer being too fast on the
  other PC, minimize to the notification area and **Start with Windows** in the notification
  area. Unit tests cover the code paths; real two-PC use has not been checked.
- The notification-area icon and menu, minimizing and restoring the app window, the `--tray`
  start, and Start with Windows at a real Windows login (including replacing an older hidden
  host entry and a restart of Explorer). These use Windows shell APIs and have not been run
  on the desktop; the icon and menu should be checked by hand.
- The interactive installer wizard, the optional desktop shortcut and Start with Windows
  task, updates over an older install, and uninstall of a running app were not exercised by
  the silent installer check.
- Two-PC runs other than the 2026-12-29 `AI-PC` host → `cronner-pc` client LAN run: the
  reverse direction, other Windows builds or PCs, Wi-Fi/VLAN, the Public firewall profile,
  and real login/autostart.
- Auto discovery over Wi-Fi, VLAN or a Public firewall profile, remote desktop **Find**, CLI
  `discover` on two PCs, and stepping through several found PCs with **Find** (one PC can run
  only one responder per UDP port); the responder, search and stepping logic are unit-tested,
  and one desk host was found from the second real PC with **Find** on 2026-12-29.
- Hardware H.264 decoding in the viewer (the development PC used software decoding).
- Real physical mouse and keyboard input into the host desktop (viewer or desk mode), and
  closing the viewer from the app flow with the title-bar X or `Ctrl+Alt+Q` (a standalone
  viewer closed cleanly on `WM_CLOSE`; the viewer was also closed with `WM_CLOSE` and
  reopened from **Connect** on two real PCs on 2026-12-29). A user reported on 2026-12-31
  that, in the viewer, the shared app window or screen was shown but clicks did nothing and
  the pointer in the viewer window jumped around. Clicking a shared window now brings it to
  the front on the host first, sends the pointer move and the click in one `SendInput` call,
  and retries once with an Alt tap and logs a warning if Windows keeps another window in
  front. The decision and the input builders are unit-tested; `force_foreground`, the Alt-tap
  fallback, the batch and the warning log were not exercised with a real covered window, and
  this has not been re-tested on two PCs.
- Desk mode on two separate PCs with real physical mouse and keyboard: edge crossing,
  `SendInput` injection on the other PC, `Ctrl+Alt+Q`, and teleporting the cursor back. The
  hooks and injection are Windows APIs, the protocol and geometry are unit-tested over
  loopback; the app-level desk link and status ran on two real PCs on 2026-12-29, but no
  physical mouse or keyboard was moved.
- Dragging a real window across the edge (window handoff). The pieces were checked
  separately: Windows Graphics Capture streams an alpha-0 layered window, the temporary
  stream host works, and the viewer opens at the requested position and size; the physical
  drag across the edge was not performed.
- Clipboard transfer between two real PCs with the real Windows clipboard; the new remote
  desktop clipboard sync. The message format, echo suppression and two-sided sync are
  unit-tested with a simulated clipboard; the Win32 clipboard read/write code ran on the
  development PC, but no test wrote the real clipboard.
- System audio (WASAPI loopback capture in the host, playback in the viewer), drag-and-drop
  file upload, Wake-on-LAN packet delivery, the failed-handshake lockout on a real remote
  address, the GitHub update check over the network, **Restart as administrator** (UAC), the
  self-test and View log windows, the Tools tab appearance, the dynamic tray menu, the
  hotkeys in a handed-off viewer, and Share input at sign-in at a real login.
- The icon as actually drawn on the taskbar itself (the Explorer file icon was extracted
  through the shell and matched), and icon rendering at other DPI scalings.
- A real Windows login/logout with autostart on, and the `Ctrl+Alt+S` chord from a physical
  keyboard.
- Multi-monitor arrangements (the two-PC PCs had one display each), DPI scaling other than
  100% and 150% (for example 200%), older Windows 10/11 builds, and the Windows N editions
  without the Media Feature Pack.
- Screen-reader access to the custom-drawn app controls and Windows high-contrast or
  text-size settings.

## Security and limits

- Anyone with the pairing code can view and control the host while it runs. Share it over a
  trusted channel. It is saved in plain text under `%LOCALAPPDATA%\RustUnion`; delete
  `host-code.txt` and `viewer.txt` to reset them.
- The host serves one viewer at a time. Failed handshakes are rate-limited: 5 failures
  within 60 s lock that IP address out for 60 s (both stream and desk hosts). Keep ports
  4252 and 4260 on a trusted LAN and do not expose them to the internet. There is no NAT
  traversal.
- Remote desktop mode streams video and input, plus optional **system audio** (WASAPI
  loopback of the host's default output, on in the app's Remote desktop settings and in
  command-line `host`/`view`, off for handed-off windows and with `--no-audio`) and optional
  **clipboard text** both ways (65 000 bytes per copy, on in the app and command-line
  `host`/`view`, off for handed-off windows and with `--no-clipboard`). The
  viewer can upload files to the host by drag-and-drop (viewer to host only; host saves in
  `Downloads\RustUnion`, else the data folder's `received` subfolder; `.part` then rename;
  sanitized names; max 8 GiB per file). There is no host-to-viewer file transfer and no
  remote desktop image transfer. Moving a window between PCs exists only in **Desk mode**,
  and it is a live stream of the original window, not a transfer of the program: the window
  stays hidden on the sharing PC until it comes back, and only one window can be handed off
  at a time.
- Remote desktop clipboard sync and desk-mode clipboard sync send plain text over the
  encrypted link; do not copy passwords or secrets you do not want on the other PC. Desk
  mode sends the sharing PC's default-output sound as uncompressed PCM16 to the PC with
  control while it has control, and has no file transfer. The viewer can send a file to the
  host only in remote desktop mode, and the host accepts it only while an approved session
  is connected.
- Elevated windows ignore synthetic input from a non-elevated RustUnion (Windows UIPI), in
  remote desktop mode and in desk mode. Run RustUnion elevated if you need to control them.
  `Ctrl+Alt+Del` cannot be sent, and the Windows secure desktop (UAC prompts, lock screen)
  cannot be controlled remotely. In desk mode the PC with control keeps control while a UAC
  prompt or the lock screen is open and resumes input when it closes; `Ctrl+Alt+Q` on the
  sharing PC ends control at any time.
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
