# Desk mode: checklist for two PCs

A short step-by-step check of mouse & keyboard sharing (desk mode: **Share input** and **Use
input**) on two real Windows PCs on the same network (same LAN or Wi-Fi). Do it once after
installing RustUnion; it takes about ten minutes. The mouse and keyboard checks use the
physical mouse and keyboard of the sharing PC. Remote desktop sharing and viewing are a
separate part of the app and can stay on at the same time.

## Test plan and result from 2026-12-29 (release 2026.12.4)

Two real Windows PCs on the same LAN, with private data folders and private autostart
registry keys. The UI was operated with synthetic window messages (no real mouse or keyboard
was moved) and screenshots were read with Windows OCR:

- Host `AI-PC`: Windows 11 IoT Enterprise LTSC 26100, 3840×2160 at 150% scaling. Shares
  **Display 1 (main)** and **Share input**.
- Client `cronner-pc`: Windows 11 Pro 10.0.26300, 2560×1440 at 100% scaling. Uses **Connect**
  (viewer) and **Use input**. An older 2026.12.2 RustUnion host in the background was left
  untouched.
- A test window on the host showed a running clock and frame tick counter, so live video
  could be checked in viewer screenshots.

Steps and results (all passed unless noted):

1. **Remote desktop only:** host **Share → Start sharing**, client **Connect → Connect**.
   Host listened on TCP/UDP 4252 and showed `Viewer connected`, `"Display 1 (main)" - 1920 x
   1080 at 30 fps`; the client viewer was titled `RustUnion - "Display 1 (main)" 1920x1080 @
   30 fps - remote control (Ctrl+Alt+S settings, Ctrl+Alt+Q exits)`; two captures 2.5 s apart
   differed and the clock/tick changed. Footers: host `Remote desktop: Sharing` / `Mouse &
   keyboard: Off`; client `Remote desktop: Viewer open` / `Mouse & keyboard: Off`.
2. **Both at the same time:** host **Share input → Share**, client **Use input → Find →
   Connect** while the viewer ran. **Find** filled `192.168.1.141:4260` and showed `Found
   "AI-PC" at 192.168.1.141:4260 (edge right).` Client: `Connected to "AI-PC".`, footer
   `Remote desktop: Viewer open` / `Mouse & keyboard: In use`. Host: `"Windows PC" is
   connected.`, footer `Remote desktop: Sharing` / `Mouse & keyboard: Sharing`. TCP 4252 and
   4260 were established at the same time and the viewer frames kept changing.
3. **Host stops remote desktop sharing while Use input is connected:** 4252 closed; 4260
   stayed established; host footer became `Remote desktop: Off` / `Mouse & keyboard:
   Sharing`. The client viewer kept its last frame and retried (`RustUnion - connecting
   (attempt 8) ... (Ctrl+Alt+S settings)`) while Use input stayed `Connected to "AI-PC".`.
   Starting sharing again made the viewer reconnect by itself over a new TCP
   connection with live 1920x1080 @ 30 fps frames; the 4260 connection was unchanged.
4. **Client stops Use input while the viewer runs:** 4260 closed; the viewer stayed live.
   Host showed `The other PC disconnected. Waiting for it again.` and stayed listening on
   4260 with the screen still shared. **Connect** again restored `Connected to "AI-PC".` and
   4260 while the viewer kept running.
5. **Host stops Share input while the viewer and Use input are active:** 4260 (listener and
   connection) closed; 4252 stayed established and the viewer stayed live. Host footer:
   `Remote desktop: Sharing` / `Mouse & keyboard: Off`. On the client, TCP 4260 was gone but
   the Use input page **still showed** `Connected to "AI-PC".` and `Mouse & keyboard: In
   use` (checked again 10 s later) instead of `Connection lost. Retrying...` - see the known
   status bug below. Clicking **Stop** cleared it to `Not connected.` / `Mouse & keyboard:
   Off`; remote desktop stayed live. Starting both again worked.
6. **Viewer closed while Use input is connected:** closing the viewer window (`WM_CLOSE`)
   ended the viewer process and its 4252 connection while 4260 stayed established. Client
   footer: `Remote desktop: Off` / `Mouse & keyboard: In use`; host still shared remote
   desktop (listening on 4252) and input (`"Windows PC" is connected.`). Reopening the
   viewer from **Connect** gave live frames again with TCP 4252 and 4260 both established and
   the same 4260 connection still up.

**Verified on two real PCs:** remote desktop viewing and the desk link at the same time over
real LAN and the Private-profile firewall rule, app **Find** for the desk host, live H.264
frames (1920×1080 at 30 fps) from the 4K host, the status lines and footers above, viewer
reconnect after a host stop/start, and that stopping or closing one part (host remote desktop
sharing, client Use input, host Share input, or the viewer) leaves the other part running.

**Known status bug found:** when the host stops **Share input**, the client's **Use input**
page keeps showing `Connected to "AI-PC".` and `Mouse & keyboard: In use` while the desk
thread retries in the background (the client error path with `reconnect: true` does not emit
`DeskEvent::Disconnected`). TCP 4260 is closed on both PCs and remote desktop is unaffected.
Clicking **Stop** resets the page.

**Still not tested:** physical mouse/keyboard edge crossing, cursor parking/warp/relative
motion/buttons/wheel/keys, `SendInput` injection, `Ctrl+Alt+Q`, and the barrier-edge return;
window handoff; clipboard sync through the real Windows clipboard; keyboard/mouse input into
the host through the viewer; closing the viewer with the title-bar X or `Ctrl+Alt+Q` (it was
closed with `WM_CLOSE`); hardware H.264 decoding in the viewer; CLI `discover`, remote
desktop **Find** and stepping through several found PCs on two PCs; the reverse sharing
direction, other Windows builds/PCs, Wi-Fi/VLAN, Public firewall profile, multi-monitor,
other DPI scaling, and real login/autostart.

## Before you start

- Both PCs: Windows 10 version 1903 or newer and the same RustUnion release
  (`rustunion.exe --version` prints the version).
- Both PCs are on the same local network and can reach each other (no guest Wi-Fi isolation
  and no NAT between them).
- Windows Defender Firewall on both PCs: allow `rustunion.exe` on **Private** networks. The
  sharing PC needs TCP port **4260** for the desk link, and **UDP 4260** (plus UDP 4252 for a
  streaming host) so the other PC's **Find** button and `rustunion discover` can see it.
  Window handoff also opens a temporary stream port on the sharing PC, which the other PC's
  viewer connects to, so allow the program rather than only port 4260.
- On the sharing PC: **Share input → Allow another PC on the network** on (the default), and
  **Remote control** on (needed for a handed-off window to take input). Or start it from the
  command line with `--bind 0.0.0.0`. **Allow other PCs** on **Settings** is the remote
  desktop host's switch and does not change mouse & keyboard sharing.
- Use a normal desktop session on both PCs. UAC prompts, the lock screen and other secure
  desktops are outside desk mode.
- Close full-screen exclusive games; some games and anti-cheat tools block synthetic input.

## Set it up

1. Sharing PC (the one with the physical mouse and keyboard): open **Share input**, choose
   the edge where the other PC sits (for example **Right** if the other PC is to the right),
   and click **Share**. The card shows `Listening on 0.0.0.0:4260; waiting for the other PC.`
   and the pairing code. Note this PC's address, for example `192.168.1.20`.
   Command line: `rustunion.exe desk share --edge right`.
2. Other PC: open **Use input** and click **Find** next to the address: the sharing PC's
   address is filled in and the footer shows its name, address and edge (click **Find** again
   to step through several PCs). Enter the pairing code and click **Connect**. The status
   shows the connected PC. Command line: `rustunion.exe discover` lists the sharing PC, and
   `rustunion.exe desk connect --code CODE` finds the only sharing PC on the local network
   by itself (or pass the address: `rustunion.exe desk connect 192.168.1.20:4260 --code
   CODE`).
3. If the connection is refused or the pairing code is wrong, check the code, the address
   and the firewall rule, then try again. If **Find** finds no PC, check UDP 4260 on the
   sharing PC's firewall and that both PCs are on the same network (not guest Wi-Fi).

## Check the mouse and keyboard

On the sharing PC:

- [ ] Move the pointer to the chosen edge and keep moving. It leaves the sharing PC and moves
      on the other PC.
- [ ] Click, double-click, right-click and drag on the other PC.
- [ ] Use the wheel (and a tilt wheel or horizontal wheel, if the mouse has one).
- [ ] Type on the other PC: letters, capital letters, symbols, `Enter`, `Tab`, `Backspace`,
      arrow keys and a shortcut with `Ctrl` and `Alt`.
- [ ] Hold `Shift` while moving to select text, then release it: selection works and the key
      is not stuck.
- [ ] Move the pointer back to the other PC's edge on the side facing the sharing PC (the
      opposite edge). Control returns to the sharing PC with the pointer just inside the
      chosen edge.
- [ ] Enter the other PC again and press `Ctrl+Alt+Q` on the sharing PC's physical keyboard.
      Control returns at once.
- [ ] Press `Caps Lock` once while the other PC has control: both PCs agree on its state after
      control returns, and no key stays held.

## Check copy and paste

While both PCs show connected (control can be on either PC):

- [ ] On the sharing PC, copy a line of text (`Ctrl+C`). On the other PC, click a text field
      and paste (`Ctrl+V`): the text appears within about a second.
- [ ] Copy text on the other PC and paste it on the sharing PC: it appears there too.
- [ ] Include Danish letters, emoji and several lines: they arrive unchanged.
- [ ] Copy a large text (more than 65 000 bytes, for example 70 000 plain letters): it is not
      sent, and the next smaller copy works again. Images and files are not transferred.
- [ ] Copying text on either PC replaces the other PC's clipboard (text only).
- [ ] After **Stop** or closing the link, copying on one PC no longer changes the other PC's
      clipboard.

## Check window handoff

- [ ] On the sharing PC, open Notepad or a similar normal window. Drag it by the title bar to
      the chosen edge and keep the left button held while crossing. The window disappears on
      the sharing PC and opens as a RustUnion viewer window near the other PC's edge.
- [ ] Click inside that viewer window and type: the text appears in the original program (the
      hidden window on the sharing PC).
- [ ] Copy text inside the handed-off window and paste it in a program on the other PC, and
      the other way around.
- [ ] Drag the viewer window by its title bar to the other PC's barrier edge (the side facing
      the sharing PC). The viewer closes, and the original window appears again on the sharing
      PC near that edge, at the height where the viewer was released.
- [ ] Hand a window over again and close the viewer window with its X instead: the window
      returns to the sharing PC too.
- [ ] With a window handed off, press `Ctrl+Alt+Q` on the sharing PC: the viewer closes and
      the window returns.
- [ ] Click **Stop** on either PC (or close the app window): held keys are released and a
      handed-off window comes back. Killing the process in Task Manager, or pressing `Ctrl+C`
      in a terminal, cannot restore it.

## If something does not work

| What you see | What to check |
|---|---|
| `waiting for the other PC` never changes | Address and port 4260, the firewall rule on the sharing PC, and that both PCs are on the same network. |
| **Find** finds no PC, or `desk connect` without an address reports none | UDP 4260 must be allowed on the sharing PC (Windows Firewall, Private network); the sharing PC must be sharing input (**Share input → Share**) with **Allow another PC on the network** on (or `--bind 0.0.0.0`); both PCs must be on the same network and not on guest Wi-Fi or VLAN isolation. Typing the address always works. |
| Pairing or handshake errors | The pairing code must be identical on both PCs; copy it from the sharing PC. |
| The pointer crosses the edge, but nothing happens | Some security tools block Windows hooks. Close games and overlays and start RustUnion normally. |
| The pointer moves on the other PC, but clicks or keys do nothing | The target window may be elevated (Task Manager, an installer). Windows blocks synthetic input from a non-elevated app; run RustUnion as administrator if you need that. |
| Paste gets nothing | Text only, at most 65 000 bytes (about 64 KiB). The link must be connected, and another app may be holding the clipboard briefly, so try again. |
| A handed-off window does not open | Allow `rustunion.exe` on Private networks and make sure **Remote control** is on for the sharing PC; the viewer connects to the temporary stream there. |
| A handed-off window looks frozen | Its program may be busy or showing a UAC prompt. The window still lives on the sharing PC; only its picture is streamed. |
| Typing goes to the wrong place after a handoff | Click once inside the viewer window, then type. |
| Use input still says `Connected to ...` after the other PC stopped **Share input** | Known status bug (2026-12-29). The desk link is closed and retries in the background. Click **Stop**, then **Connect** again, or wait for the other PC to share input again. Remote desktop keeps working. |

## What to expect

- Remote desktop sharing or viewing can stay on at the same time; it does not stop or block
  mouse & keyboard sharing. One mouse & keyboard task runs at a time on a PC (either **Share
  input** or **Use input**); the other page says to stop it first.
- The other PC's desktop and its windows do not move. Mouse, keyboard and copied text are
  shared, plus the one window you hand over (shown as a live stream in a viewer window).
- A handed-off window is still running on the sharing PC. Only one window can be handed off
  at a time, and it cannot be used on both PCs at once.
- Sound, printers, drives, files and images are not shared.
- `Ctrl+Alt+Del` and the secure desktop are never sent.

If something fails, note the two Windows versions, the RustUnion version and the checklist
item that failed.
