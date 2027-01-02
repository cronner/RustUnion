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

**Status bug found (fixed after the test, not yet re-tested on two PCs):** when the host
stops **Share input**, the client's **Use input** page kept showing `Connected to "AI-PC".`
and `Mouse & keyboard: In use` while the desk thread retried in the background (the client
error path with `reconnect: true` did not emit `DeskEvent::Disconnected`). TCP 4260 was
closed on both PCs and remote desktop was unaffected. Clicking **Stop** reset the page. The
error path now emits `DeskEvent::Disconnected`, so the page should show `Connection lost.
Retrying...` on the next test.

**User report after 2026.12.4 (not yet re-tested):** on the real two-PC setup (sharing PC
at 150% scaling, other PC at 100%) edge crossing with the physical mouse worked, but the
pointer was much too fast on the other PC. That report is the reason for the protocol-version
3 pointer fix (logical pixels and absolute placement on the receiving PC).

**User report after 2026.12.5 (not yet re-tested):** the mouse locked on both PCs in desk
mode. The capture of the DeskUnion log showed control bouncing back and forth at the
barrier edge. RustUnion now has the same handover grace after a return as DeskUnion (300 ms,
`desk::HANDOVER_GRACE`) and puts the cursor back inside the edge when the session ends while
the other PC has control.

**User report after 2026.12.5 (remote desktop, 2026-12-31, not yet re-tested):** the shared
app window or screen was shown in the viewer on the other PC, but clicks did nothing in the
shared app and the pointer in the viewer window jumped around. The sharing PC now brings a
shared window to the foreground before a remote mouse button press or wheel event (the
approval prompt brings the RustUnion app window forward and may cover it), waits briefly and
retries once with an Alt tap if Windows keeps another window in front; the pointer move and
the click go in one `SendInput` call. Check that a covered window receives remote clicks, and
look in the sharing PC's host log for the warning `could not bring the shared window to the
foreground` if a click still goes to the wrong window.

**Still not tested by the developer:** cursor parking/warp/pointer motion/buttons/wheel/keys
and `SendInput` injection with the protocol-version-3 fix, `Ctrl+Alt+Q`, the barrier-edge
return and the handover grace after it, no bounce at the edge when pushing toward it just
after a return, the cursor being back inside the edge when the session ends during remote
control, and whether the pointer speed matches across different display scaling and mouse
settings; window handoff; clipboard sync through the real Windows clipboard; keyboard/mouse
input into the host through the viewer; closing the viewer with the title-bar X or
`Ctrl+Alt+Q` (it was closed with `WM_CLOSE`); hardware H.264 decoding in the viewer; CLI
`discover`, remote desktop **Find** and stepping through several found PCs on two PCs; the
notification-area icon and menu, minimize to tray, the `--tray` start and **Start with
Windows** at a real login; the reverse sharing direction, other Windows builds/PCs,
Wi-Fi/VLAN, Public firewall profile, multi-monitor, other DPI scaling, and real
login/autostart.

**Changes in 2026.12.5, not yet tested on two PCs:** 16-character pairing
codes and **New code** (including restart of a running host or Share input), the two
**Settings** tabs, Danish keyboard layout input on the receiving PC, the lower-latency video
settings (no periodic IDR, two-frame queue), the status line after the other PC stops **Share
input**, dragging a real window across the edge with the fixed handoff tracking, the
pointer-speed fix (desk protocol version 3: logical pixels and absolute pointer placement on
the receiving PC), minimize to the notification area and **Start with Windows** in the
notification area. The pointer-speed fix is a response to the 2026.12.4 test where the
pointer was much too fast after crossing from the 150% sharing PC to the 100% PC.

**Changes in 2027.1.0, not yet tested on two PCs:** the approval code shown on both PCs with
**Approve**/**Deny** (remote desktop and **Use input**), the screen layout diagram on the
**Share input** page, a covered shared window coming to the front before remote clicks and
wheel events (with the short wait, the Alt-tap retry, the warning in the host log and the
pointer move and click in one `SendInput` call), and the desk-mode edge bounce fix (300 ms
handover grace, cursor put back inside the edge when a session ends during remote control).

**Changes in 2027.1.1, not yet tested on two PCs:** first-contact pairing without typing the
pairing code (leave the code field empty on **Connect** or **Use input**; both PCs show the
same confirmation code derived from the handshake, and after **Approve** the sharing PC
sends its pairing code, which the other PC saves; **Use input** shows it at once and
**Connect** shows it when the viewer closes), the mismatch error when the PCs run
different builds, and window handoff now needing a pairing code (it works after the first
**Approve**).

**Changes in 2027.1.2, not yet tested on two PCs:** **Find** on **Use input** and **Connect**
starts the connection at once when exactly one PC answers (code field cleared first, so a
saved code for that host or first-contact pairing is used), so the other PC shows the
approval prompt without a separate **Connect** click. With several PCs found, **Find** only
steps through the list as before and **Connect** starts the connection.

**Changes in 2027.1.3, not yet tested on two PCs:** a handed-off window stream uses the
Video settings (frame rate, bitrate, maximum size, software encoder; a change applies to the
next handoff without restarting **Share input**) instead of a fixed 30 fps / 6 Mbit/s /
1920×1200 stream, and it no longer captures the sharing PC's pointer, so no second cursor
jumps or dances behind the viewer's own cursor. The viewer scales frames bilinearly, so a
viewer window larger or smaller than the stream stays smooth; for a browser playing video
such as Twitch, choose 60 fps and 16 Mbit/s in **Settings**.

**Changes in 2027.1.4, not yet tested on two PCs:** remote desktop adds optional system audio
(WASAPI loopback), clipboard text sync both ways, drag-drop file upload from the viewer to
`Downloads\RustUnion` on the host, adaptive bitrate and Auto/Text/Video presets, a version
mismatch hint in the viewer title, and a 5-failures/60 s → 60 s failed-handshake rate limit
per IP (host and desk host). Desk mode adds the `Version` message (protocol version 6,
mismatch only logged) and optional **Share input at sign-in** (`desk_autostart`). A handed-off
window has audio and clipboard sync off and its viewer shows `Ctrl+Shift+B: send back`. The
app adds a **Tools** settings tab (update check, administrator restart, self-test, in-memory
log), dynamic tray entry **Start/Stop Share input** / **Stop Use input**, Recent PCs with
Wake-on-LAN on **Connect** and **Use input**, and viewer shortcuts F11, `Ctrl+Shift+P`,
`Ctrl+Shift+B`, `Ctrl+Shift+Q`. None of these has run on two real PCs yet; the steps below
are the manual checklist for them.

**Changes in 2027.1.5 (desk protocol version 7), not yet tested on two PCs:** desk mode sends the
sharing PC's system audio (WASAPI loopback of the default output) to the PC with control,
which plays it on its own default output while it has control; audio starts when control
crosses the edge and stops when control returns. Desk mode also keeps control while a UAC
prompt or the lock screen is open. Both PCs must run the same build or the handshake fails.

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
  command line with `--bind 0.0.0.0`. **Allow other PCs** on **Settings → Remote desktop**
  is the remote desktop host's switch and does not change mouse & keyboard sharing;
  **Allow another PC** is on the **Mouse & keyboard** tab and on **Share input**.
- Use a normal desktop session on both PCs. UAC prompts, the lock screen and other secure
  desktops are outside desk mode: they cannot receive synthetic input. While one is open on
  the PC with control, that PC keeps control and input resumes when it closes (see the
  checklist item under **Check the mouse and keyboard**).
- Close full-screen exclusive games; some games and anti-cheat tools block synthetic input.

## Set it up

1. Sharing PC (the one with the physical mouse and keyboard): open **Share input**. The
   layout diagram shows **This PC** (your monitors from the real Windows arrangement) and
   **Other PC**. Drag **Other PC** to the side where it sits (for example to the right of
   **This PC**), or click **Right**; then click **Share**. While dragging, the tile follows
   the pointer and the side it will snap to is marked. The card shows `Listening on
   0.0.0.0:4260; waiting for the other PC.`
   and the 16-character pairing code (four groups, for example `ABCD-EFGH-IJKL-MNOP`).
   Note this PC's address, for example `192.168.1.20`.
   Command line: `rustunion.exe desk share --edge right`.
2. Other PC: open **Use input** and click **Find** next to the address: the sharing PC's
   address is filled in, the footer shows its name, address and edge, and Use input starts
   connecting at once when exactly one sharing PC answers. With several sharing PCs, click
   **Find** again to step through them and click **Connect** to start; without a saved code
   it pairs on first contact, and you can also type the address and click **Connect**. The
   sharing PC now shows a prompt with this PC's name and a six-digit
   code, and the Use input status line shows `Waiting for approval on the other PC. Code:
   ...`. Click **Approve** on the sharing PC when the codes match; the status then shows the
   connected PC, and the Use input pairing code field is filled in with the code received
   from the sharing PC. Command line:
   `rustunion.exe discover` lists the sharing PC, and
   `rustunion.exe desk connect --code CODE` finds the only sharing PC on the local network
   by itself (or pass the address: `rustunion.exe desk connect 192.168.1.20:4260 --code
   CODE`). A state folder without a saved code pairs on first contact (`desk connect` without
   `--code`, app host only).
3. If the connection is refused or the pairing code is wrong, check the code, the address
   and the firewall rule, then try again. If **Find** finds no PC, check UDP 4260 on the
   sharing PC's firewall and that both PCs are on the same network (not guest Wi-Fi).

## Check the mouse and keyboard

On the sharing PC:

- [ ] Move the pointer to the chosen edge and keep moving. It leaves the sharing PC and moves
      on the other PC.
- [ ] Choose **Top** on the sharing PC, move the pointer into its top edge and keep moving
      upward: the pointer enters at the top of the other PC, `8` px inside, and stays on the
      other PC instead of bouncing back. Move it `8` px further inward (`16` px from the top
      edge, down the screen), then back to the top edge: control returns just inside the
      sharing PC's top edge.
- [ ] Choose **Bottom** on the sharing PC, move the pointer into its bottom edge and keep
      moving downward: the pointer enters at the bottom of the other PC, `8` px inside, and
      stays on the other PC instead of bouncing back. Move it `8` px further inward (`16` px
      from the bottom edge, up the screen), then back to the bottom edge: control returns
      just inside the sharing PC's bottom edge.
- [ ] Move the pointer on the other PC at a normal pace and across the screen: the speed
      matches the sharing PC's pointer (also when the PCs have different display scaling, for
      example 150% and 100%, or different Windows pointer-speed settings). Small slow moves
      are smooth and do not jump. Both PCs must run the same build (desk protocol version 7).
- [ ] Click, double-click, right-click and drag on the other PC.
- [ ] Use the wheel (and a tilt wheel or horizontal wheel, if the mouse has one).
- [ ] Type on the other PC: letters, capital letters, symbols, `Enter`, `Tab`, `Backspace`,
      arrow keys and a shortcut with `Ctrl` and `Alt`.
- [ ] With the other PC on a Danish layout, type `æ`, `ø`, `å` and capital `Æ`, `Ø`, `Å`, plus
      AltGr characters such as `@`: the characters follow the receiving PC's keyboard layout.
- [ ] Hold `Shift` while moving to select text, then release it: selection works and the key
      is not stuck.
- [ ] Move the pointer back to the other PC's barrier edge (the same edge where it entered).
      Control returns to the sharing PC with the pointer just inside the chosen edge.
- [ ] Enter the other PC again and press `Ctrl+Alt+Q` on the sharing PC's physical keyboard.
      Control returns at once.
- [ ] With the other PC under control, raise a UAC prompt on it (for example open the other
      PC's Start menu with the remote keyboard and choose an administrator program such as
      Command Prompt → **Run as administrator**). The pointer stops on the other PC and the
      log shows `Remote input is blocked while the secure desktop is open` once; control is
      kept (no `ControlReturned`/`Local` state on the sharing PC). Answer or cancel the prompt
      on the other PC with its own mouse or keyboard: afterwards the pointer and keyboard work
      again at once without crossing the edge, and no key or button is stuck. Repeat and press
      `Ctrl+Alt+Q` on the sharing PC while the UAC prompt is open: control returns at once.
      (Not yet tested on two PCs.)
- [ ] Press `Caps Lock` once while the other PC has control: both PCs agree on its state after
      control returns, and no key stays held.

## Check the screen layout diagram

- [ ] On the sharing PC, open **Share input** with sharing stopped: **This PC** shows the
      real monitor arrangement (for two monitors side by side, two tiles as one desktop)
      and **Other PC** sits beside it at the chosen edge.
- [ ] Drag **Other PC** toward each side of **This PC**: the tile follows the pointer, the
      bar on the matching side of **This PC** and the matching **Left** / **Right** / **Top**
      / **Bottom** button light up, and on release the edge is set and the diagram redraws
      with the Other PC on that side.
- [ ] Start a drag and press `Esc`: the drag is cancelled and the edge stays as it was.
- [ ] Start **Share**, then try to drag **Other PC** or click an edge button: the footer says
      `Stop Share input before changing the edge.` and the edge stays.

## Check the pairing code and Settings

- [ ] On the sharing PC, open **Share** (and **Share input**): the pairing code has 16
      characters in four groups, such as `ABCD-EFGH-IJKL-MNOP`.
- [ ] With **Share input** (and/or the remote desktop host) running, click **New code**. The
      shown code changes to a different 16-character code and sharing restarts with it. A
      viewer or **Use input** still using the old code is refused; entering the new code on
      the other PC connects again.
- [ ] The new code is the same on **Share** and **Share input**, and a restart of RustUnion
      keeps it (it is saved in `host-code.txt`).
- [ ] Open **Settings**: the tabs **Remote desktop**, **Mouse & keyboard** and **Tools** show
      separate cards. The remote desktop, startup, video and viewer options are only on
      **Remote desktop**; the **Mouse & keyboard** tab has **Allow another PC**, **System
      audio** and the notes; **Tools** has Updates, Administrator and Diagnostics cards.
- [ ] An older 24-character code in `host-code.txt` or typed on **Connect** / **Use input**
      still connects (backward compatibility).

## Check connection approval

- [ ] Delete `viewer.txt` on the other PC (or use a fresh data folder), start **Share
      input** on the sharing PC, and click **Connect** on the other PC's **Use input** page
      with the pairing code field empty: the sharing PC's app window comes forward with a
      prompt and a six-digit code, and the Use input status line shows the same code. Click
      **Approve**: Use input connects, the pairing code field is filled in with the sharing
      PC's code, and a second connection (and window handoff) works without typing a code.
- [ ] With **Share input** running on the sharing PC, click **Connect** on the other PC's
      **Use input** page with the right pairing code: the sharing PC's app window comes
      forward with a prompt `Allow "<name>" to use this PC's mouse and keyboard?` and a
      six-digit code such as `482 913`. The Use input page shows `Waiting for approval on the
      other PC. Code: ...` with the same code.
- [ ] Click **Deny** on the sharing PC: the prompt closes, nothing connects, and Use input
      shows `Stopped: The other PC declined the connection.` and stops (it does not retry).
- [ ] Click **Connect** again and click **Approve** when the codes match: Use input shows
      `Connected to "<name>".` and the session works as before.
- [ ] Press `Esc` while the prompt is open: the connection is denied, as with **Deny**.
- [ ] With the prompt open, `Tab` moves between **Approve** and **Deny**, Space or Enter
      activates the focused button, and the rest of the window cannot be clicked.
- [ ] Minimize the app to the notification area, then click **Connect** on the other PC: the
      app window comes back with the prompt.
- [ ] On the **Connect** page with the pairing code field empty and no saved code for that
      host: click **Connect**, see the same six-digit code in the viewer title bar and on the
      sharing PC, click **Approve**, and the stream starts while the pairing code is saved;
      close the viewer and check that **Connect** now shows the saved code.
- [ ] On the **Connect** page, click **Connect** with the right pairing code: the viewer
      window's title bar shows `waiting for approval — code ...`, and the sharing PC shows
      `Allow "<name>" to view and control this PC?` with the same code. **Approve** starts
      the stream; **Deny** leaves the viewer window open with `The other PC declined the
      connection.` in its title and it does not reconnect (close the window yourself).
- [ ] Run an older build on one PC and try to pair (empty code): the connection stops
      without a session (a handshake or protocol version error); update RustUnion on both
      PCs and connect again.
- [ ] Enter a wrong pairing code on **Connect** or **Use input**: the connection is refused
      as before and no prompt appears on the sharing PC.
- [ ] With the viewer connected to a shared **window** that another window covers on the
      sharing PC (for example the RustUnion app window), click in the viewer on the shared
      window: the shared window comes to the front on the sharing PC and the click lands in
      it. The same with the mouse wheel.

## Check the notification area and Start with Windows

- [ ] Minimize the app window with the minimize button: it disappears from the taskbar and
      the amber "R" icon appears in the notification area by the clock. Sharing keeps
      running.
- [ ] Click the notification-area icon: the window returns and the icon disappears from the
      notification area. Minimize again and try double-click too.
- [ ] Minimize again, right-click the icon and choose **Open RustUnion**: the window returns.
      Minimize, right-click and choose **Exit**: the app closes and sharing stops (the host
      port is no longer listening).
- [ ] On **Settings → Remote desktop**, the Startup card has **Start with Windows** and the
      line `At sign-in: tray; same code ...` (or `When turned on: ...`) with the same
      code as **Share**.
- [ ] Turn on **Start with Windows** while using private test registry keys or a test PC:
      `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value `RustUnionHost` becomes
      `"<path>\rustunion.exe" --tray`. Turn it off again: the value disappears.
- [ ] Optional on a test PC: sign out and sign in again with **Start with Windows** on.
      RustUnion starts hidden in the notification area, remote desktop sharing listens on
      the saved port, and the other PC connects with the same pairing code. If a display or
      capture service is not ready at login, sharing retries every 5 seconds until it
      listens. Clicking the icon opens the window showing the same code; **Exit** stops
      sharing. Mouse & keyboard sharing starts by itself only when **Share input at sign-in** is
      on; otherwise start it with **Share input** or the tray entry.
- [ ] With the app in the notification area, right-click the icon: the Share input entry
      reads **Start Share input** while idle, **Stop Share input** while sharing input, and
      **Stop Use input** while using input.
- [ ] Turn on **Settings → Remote desktop → Startup → Share input at sign-in** (`desk_autostart`)
      and restart the app with `--tray` (or sign in again on a test PC): **Share input**
      starts with remote desktop sharing; turning it off stops auto-starting it.

## Check the installer

- [ ] Run `rustunion-2027.1.5-windows-x64-setup.exe` as a normal user: no administrator
      prompt appears, the app is installed under `%LOCALAPPDATA%\Programs\RustUnion`, and the
      Start menu shortcut opens RustUnion. Check the optional desktop shortcut and the
      optional **Start with Windows** task separately.
- [ ] With the **Start with Windows** task selected, `RustUnionHost` under
      `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` points to the installed
      `rustunion.exe --tray`.
- [ ] `rustunion.exe --version` (installed copy) and the app footer show `2027.1.4`.
- [ ] Uninstall **RustUnion** from Windows Settings → Apps: the program and shortcuts are
      removed, `RustUnionHost` is removed when it pointed to the installed copy, and
      `%LOCALAPPDATA%\RustUnion` with the pairing code and settings is kept.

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

## Check desk-mode sound

With both PCs connected in desk mode and each PC using its default playback device:

- [ ] Play music on the sharing PC, then move the pointer across the edge: the sound plays
      on the PC with control within about a second and stays in sync.
- [ ] While the other PC has control, start a video on the sharing PC with the shared
      keyboard: its sound plays on the PC with control too.
- [ ] Move the pointer back to the sharing PC's edge (or press `Ctrl+Alt+Q` on the sharing
      PC): sound on the other PC stops at once, and the sharing PC plays its own sound as
      usual.
- [ ] Cross the edge again: the sound comes back.
- [ ] Hand off a window playing video with sound: the sound is heard on the PC with control.
- [ ] Stop **Share input** or disconnect while the other PC has control: sound on the other
      PC stops and the session ends cleanly.
- [ ] Switch **System audio** off on **Settings → Mouse & keyboard** (or start with
      `--no-audio`) and start the desk link again: the PC with control hears no sound from
      the sharing PC, and the desk link still works.
- [ ] If the sharing PC has no playback device (or the PC with control has no output
      device): the session continues without sound and the log shows
      `desk system audio is off` or `desk system audio playback unavailable`.

## Check window handoff

- [ ] On the sharing PC, open Notepad or a similar normal window. Drag it by the title bar to
      the chosen edge and keep the left button held while crossing. The window disappears on
      the sharing PC and opens as a RustUnion viewer window near the other PC's edge.
- [ ] Click inside that viewer window and type: the text appears in the original program (the
      hidden window on the sharing PC).
- [ ] Move the pointer inside the viewer window: only the viewer's own cursor is visible. No
      second cursor appears in the picture, and the pointer follows your hand without jumping
      or dancing.
- [ ] Hand off a browser playing a video (for example Twitch) after choosing 60 fps and
      16 Mbit/s in **Settings** on the sharing PC: the video plays smoothly at 60 fps without
      visible stutter or heavy blockiness. A setting change applies the next time a window is
      handed off.
- [ ] Resize or maximise the viewer window: the picture stays smooth (no jagged or doubled
      pixel edges) and keeps its proportions with black bars where the shapes differ.
- [ ] Copy text inside the handed-off window and paste it in a program on the other PC, and
      the other way around.
- [ ] Drag the viewer window by its title bar to the other PC's barrier edge (the same edge
      where the pointer enters). The viewer closes, and the original window appears again on
      the sharing PC near that edge, at the height where the viewer was released.
- [ ] Hand a window over again and close the viewer window with its X instead: the window
      returns to the sharing PC too.
- [ ] With a window handed off, press `Ctrl+Alt+Q` on the sharing PC: the viewer closes and
      the window returns.
- [ ] Click **Stop** on either PC (or close the app window): held keys are released and a
      handed-off window comes back. Killing the process in Task Manager, or pressing `Ctrl+C`
      in a terminal, cannot restore it.

## Check the 2027.1.4 remote desktop features

On both PCs, start remote desktop sharing with **Settings → Remote desktop** defaults
(**System audio** and **Clipboard sync** on in the Viewer card, **Adaptive quality** on):

- [ ] **Clipboard:** copy text on the host, paste on the viewer PC within about a second;
      copy text on the viewer PC, paste on the host. With **Clipboard sync** off on the viewer
      (or `--no-clipboard`), copying does not transfer. Pre-existing text is not sent at
      connect. Images and files are not transferred.
- [ ] **System audio:** play sound on the host (for example a voice recording); it plays on
      the viewer PC's default output. With **System audio** off (or `--no-audio` on either
      side), the host's sound stays local. If the host has no playback device, video still
      works and the host log has a warning.
- [ ] **File upload:** drag a file from Explorer onto the viewer window. It lands in
      `%USERPROFILE%\Downloads\RustUnion` on the host (or
      `%LOCALAPPDATA%\RustUnion\received` when the Downloads folder is missing), is renamed
      `name (1).ext` on a name clash, and `.part` disappears when done. Drag a folder or a
      file over 8 GiB: it is rejected. Drag two files: they arrive one at a time.
- [ ] **Title, version and stats:** the viewer title shows `NN fps · drops N · H264 <codec>
      · host <version>`. With two different builds on the PCs, the title also shows `update
      one PC`; with equal builds it does not.
- [ ] **Presets and adaptive:** pick **Auto**, **Text** and **Video** in the host's Video card
      and restart sharing; frame rate/bitrate change as shown. With **Adaptive quality** off
      the title/stream stays fixed; with it on and a congested link the host lowers and then
      raises the bitrate (watch the host log).
- [ ] **Rate limit:** enter a wrong pairing code 5 times within a minute from the same PC:
      the next attempt is refused for 60 seconds (`too many failed attempts`), then works
      again. Also check the desk link does the same on port 4260.
- [ ] **Viewer shortcuts:** F11 toggles full screen; `Ctrl+Shift+P` pauses and resumes input
      forwarding; `Ctrl+Shift+Q` releases held keys and buttons; `Ctrl+Shift+B` sends a
      handed-off window back (or closes a normal viewer).
- [ ] **Recent PCs and Wake-on-LAN:** connect to a host once, close the viewer, return to
      **Connect** (and **Use input**): the host is listed under Recent PCs with its name and
      address; click it to fill the address. **Wake** sends a magic packet (`255.255.255.255:9`,
      three copies) for a saved or ARP-resolved MAC; a PC with Wake-on-LAN enabled in firmware
      and Windows wakes up. **Connect** also wakes a saved MAC automatically. After 8 hosts,
      the oldest leaves the list. On two PCs, `recent_pcs.tsv` in `%LOCALAPPDATA%\RustUnion`
      on the PC that connected holds the entries.
- [ ] **Tools → Diagnostics:** **Run self-test** opens a modal with 10 checks and the
      window stays responsive while they run; **View log** shows the last 300 log lines
      (mouse wheel scrolls), **Copy log** / **Clear log** work, and the log is not saved to
      disk.
- [ ] **Idle and load:** with the app open but no session running, the window repaints
      smoothly after resizing (no flicker or missing content). During a stream with sound,
      video and audio stay smooth together, and memory use does not grow over several
      minutes.
- [ ] **Tools → Updates:** at startup and with **Check for updates**, the status shows
      `Checking...`, then `up to date` or `Version ... is available` with **Download page**
      (opens the GitHub release page in the default browser). Disconnect the network: it
      shows `Could not check for updates: ...` and the rest of the app keeps working. The
      app never downloads or installs an update.
- [ ] **Tools → Administrator:** when not elevated, **Restart as administrator** shows the
      Windows UAC prompt; canceling shows `Could not restart as administrator. UAC was
      cancelled or access was denied.` and leaves the app open; approving restarts the app
      elevated and the card shows the elevated status.
- [ ] **Desk link:** with two builds, the **Use input** / **Share input** log shows a version
      mismatch note; the link still works. Handoff: the handed-off viewer title shows
      `Ctrl+Shift+B: send back` and the chord returns the window.
- [ ] **Encryption off (LAN only test):** turn **Encrypt connections** off on **Settings →
      Remote desktop** on both PCs (or start the CLI with `--no-encryption` on both). The
      toggle notice says `Saved. Session data is sent unencrypted. Use only on a trusted
      network.` (and, while a host or desk task runs, to stop and start it again). Start
      **Share** / **Share input** again and connect from the other PC: both sides log
      `Unencrypted channel established with ... (encryption is off)`, the connection and
      video/input/audio work, and a network capture shows plain text instead of Noise
      frames. With typed pairing codes and first contact the six-digit confirmation code
      still matches on both PCs. Then set encryption on at one PC only and connect: the
      connection is refused on both sides with `encryption settings do not match: this PC
      has encryption on and the other PC has it off ...` (the same in desk mode, shown in
      the app as `A PC at ... was rejected: ...`), the connecting PC stops with the message
      and does not retry in a loop (the viewer window keeps it in its title; Use input
      shows `Stopped: ...`), and it is not reported as a wrong pairing code. Also check **Connect**: the
      viewer stays encrypted while the saved setting is on and logs the unencrypted line
      when it is off.

## If something does not work

| What you see | What to check |
|---|---|
| `waiting for the other PC` never changes | Address and port 4260, the firewall rule on the sharing PC, and that both PCs are on the same network. |
| **Find** finds no PC, or `desk connect` without an address reports none | UDP 4260 must be allowed on the sharing PC (Windows Firewall, Private network); the sharing PC must be sharing input (**Share input → Share**) with **Allow another PC on the network** on (or `--bind 0.0.0.0`); both PCs must be on the same network and not on guest Wi-Fi or VLAN isolation. Typing the address always works. |
| Pairing or handshake errors | Leave the code field empty on first contact (and click **Approve** on the sharing PC), or copy the pairing code from the sharing PC. Both PCs must run the same version. |
| `encryption settings do not match` | Both PCs must use the same **Encrypt connections** setting (on or off): set it on both, then stop and start the host, **Share input** or the other connection. Older RustUnion versions always encrypt, so they only match an encrypted PC. An unknown mode error means one PC runs an older or newer incompatible build. |
| The other PC waits for approval and no prompt appears | The prompt shows in the app window on the sharing PC, which comes forward when the request arrives. The command-line `host` and `desk share` accept connections with the pairing code without a prompt. |
| The pointer crosses the edge, but nothing happens | Some security tools block Windows hooks. Close games and overlays and start RustUnion normally. |
| The pointer is much too fast on the other PC | Both PCs must run the same build with the protocol-version-3 pointer fix; older builds use physical pixels and relative injection. Also check Windows' pointer speed and acceleration settings on the PC with the physical mouse, since the other PC follows the sharing PC's pointer speed. |
| The pointer moves on the other PC, but clicks or keys do nothing | The target window may be elevated (Task Manager, an installer). Windows blocks synthetic input from a non-elevated app; run RustUnion as administrator if you need that. If the whole desktop is blocked and control stays on the other PC, a UAC prompt or the lock screen is open: it cannot be controlled, so answer it on the other PC; input works again when it closes, or press `Ctrl+Alt+Q` on the sharing PC to end control. |
| Paste gets nothing | Text only, at most 65 000 bytes (about 64 KiB). The link must be connected, and another app may be holding the clipboard briefly, so try again. |
| A handed-off window does not open | Allow `rustunion.exe` on Private networks and make sure **Remote control** is on for the sharing PC; the viewer connects to the temporary stream there. |
| A handed-off window looks frozen | Its program may be busy or showing a UAC prompt. The window still lives on the sharing PC; only its picture is streamed. |
| A second cursor jumps or dances inside a handed-off window | Use version 2027.1.3 or newer, where the handed-off stream does not capture the sharing PC's pointer; the viewer draws its own cursor. |
| Video in a handed-off window stutters or looks blocky | Choose 60 fps and 16 Mbit/s in **Settings** on the sharing PC and hand the window off again; the stream reads the video settings each time a window is handed off, without restarting **Share input**. |
| No sound on the viewer PC | Check **System audio** in the viewer's **Viewer** card (or omit `--no-audio`), the host's `audio` option/`--no-audio`, and that both PCs have a default playback device. Only the host's default output is captured; video continues without sound. |
| Clipboard text does not sync | Both sides need clipboard on (host `clipboard`, viewer **Clipboard sync**), and text must be plain Unicode text of at most 65 000 bytes. Images/files are never sent. The viewer's own clipboard write is not echoed back. |
| No sound on the PC with control in desk mode | Sound is only sent while the other PC has control. Check that **System audio** is on in **Settings → Mouse & keyboard** on both PCs (and that `desk share`/`desk connect` were not started with `--no-audio`), that both PCs have a default playback device and that both run the same build (desk protocol version 7). Only the sharing PC's default output is captured; the desk session continues without sound if capture or playback fails. |
| A dropped file never arrives | Only a file (not a folder) of at most 8 GiB, viewer → host only. The host saves to `Downloads\RustUnion` (or `received`), and the viewer console shows offer/progress/errors. |
| `update one PC` in the viewer title | The two builds differ. Update both PCs to the same version; the stream still works. |
| Check for updates fails | The PC needs HTTPS access to `api.github.com` and the check times out after 5 seconds. Use **Download page** or the GitHub releases page manually; the app never auto-installs. |
| Self-test shows a failed check | Read the detail line: port in use, encoder/decoder init failure or missing data folder are the usual causes. |
| Typing goes to the wrong place after a handoff | Click once inside the viewer window, then type. |
| Use input still says `Connected to ...` after the other PC stopped **Share input** | On 2026.12.4 and older this was a known status bug. Newer builds show `Connection lost. Retrying...`; if not, click **Stop**, then **Connect** again, or wait for the other PC to share input again. Remote desktop keeps working. |
| The other PC rejects the code after **New code** | Enter the new 16-character code on the other PC (or copy it again). **New code** replaces the saved host code, so the old code no longer works. |
| Typing gives US symbols instead of Danish `æ ø å` | Check that the receiving PC has the Danish layout active for the foreground window and that both PCs run a build with the layout-aware input fix; click inside the target window and try again. |

## What to expect

- Remote desktop sharing or viewing can stay on at the same time; it does not stop or block
  mouse & keyboard sharing. One mouse & keyboard task runs at a time on a PC (either **Share
  input** or **Use input**); the other page says to stop it first.
- The other PC's desktop and its windows do not move. Mouse, keyboard and copied text are
  shared, plus the one window you hand over (shown as a live stream in a viewer window).
- A handed-off window is still running on the sharing PC. Only one window can be handed off
  at a time, and it cannot be used on both PCs at once.
- For remote desktop, optional system audio (host default playback device), clipboard text in
  both directions and files dropped on the viewer (viewer → host only) are supported when
  enabled. Printer, drive and image sharing are not supported. Desk mode shares copied text
  and the sharing PC's system audio while the other PC has control, and no files.
- `Ctrl+Alt+Del` and the secure desktop are never sent.

If something fails, note the two Windows versions, the RustUnion version and the checklist
item that failed.
