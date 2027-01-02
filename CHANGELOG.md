# Changelog

All notable changes to RustUnion are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions are
dated like Home Assistant: `YYYY.M.P` (year, month without a leading zero, patch). The patch
starts at `0` for the first release in a month and goes up by one for each later release in
that month. Releases up to 0.2.1 keep their old `0.x.y` names.

## [2027.1.5] - 2027-01-02

### Added

- **System audio in desk mode (Share input / Use input).** While the PC with control has the
  sharing PC's mouse and keyboard, the sharing PC streams its system audio (WASAPI loopback
  of the default output, PCM16) over the same encrypted desk link, and the PC with control
  plays it on its own default output. Audio starts when control crosses the edge (`Enter`)
  and stops when control returns (`Leave`, `Ctrl+Alt+Q`, disconnect). Handed-off windows'
  sound is part of the sharing PC's system audio. A **System audio** switch on **Settings →
  Mouse & keyboard** (`desk_audio` in `settings.txt`, default on) and `--no-audio` on `desk
  share`/`desk connect` turn it off. Desk
  protocol version 7 adds `AudioFormat` (tag 14) and `AudioChunk` (tag 15), so both PCs must
  run the same build or the handshake fails. Capture and playback errors are logged and the
  desk session continues without audio. Not yet verified with sound on two real PCs.
- **Turn transport encryption off on a private LAN.** A new **Encrypt connections** switch on
  **Settings → Remote desktop** (fifth row, under Software encoder; `encryption` in
  `settings.txt`, default on) and `--no-encryption` on `host`, `view`, `desk share` and
  `desk connect` send session data unencrypted. The Noise handshake still runs, so the
  pairing code is still checked and both PCs still show the same six-digit confirmation
  code; the handshake now carries a one-byte mode (`1` encrypted, `2` plain; no byte from
  older versions means encrypted) and the transport layer is skipped when both sides chose
  plain. Data frames on a plain link are a 4-byte big-endian length plus the raw message
  (at most 65 519 bytes) with no authentication tag. Both PCs must use the same setting: a
  mismatch is refused on both sides with `encryption settings do not match: this PC has
  encryption on/off and the other PC has it off/on ...` and is not treated as a wrong
  pairing code, so first-contact fallback does not run. An older RustUnion version always
  encrypts. On a plain link all session data (video, input, clipboard text, files, audio)
  and, in desk mode after first-contact pairing, the pairing code itself (`Paired`) travel
  in clear text. The setting is read when a host or desk task starts; the app shows a
  notice that a restart is needed, and the viewer opened from **Connect**, window handoff
  and the tray/autostart start follow the saved setting. Logs say `Encrypted channel
  established with ...` or `Unencrypted channel established with ... (encryption is off)`.
  Unit-tested; not verified with plaintext traffic on two real PCs.

### Fixed

- **Desk mode keeps control while a UAC prompt or the lock screen is open.** On the PC with
  remote control, the first blocked `SendInput` used to end remote control at once (`Leave`
  to the sharing PC), so after the UAC prompt closed the sharing PC had to cross the edge
  again. The client now checks whether the secure desktop is up (`OpenInputDesktop` and the
  desktop name): if it is, it releases held keys and buttons, keeps control, logs once
  (`Remote input is blocked while the secure desktop is open`) and resumes pointer and
  keyboard input without crossing the edge again when the prompt or lock screen closes. The
  prompt itself still cannot be controlled. A blocked `SendInput` caused by an elevated
  window in front (UIPI) still gives control back to the sharing PC. `Ctrl+Alt+Q` on the
  sharing PC ends control at any time. Not yet verified with a real UAC prompt on two PCs.

- **Settings and pairing files are saved atomically.** `settings.txt` and `host-code.txt` are
  now written to a temp file in the same folder and replaced in one step, so a crash or
  power loss cannot leave an empty or half-written file. A temporary read error on
  `host-code.txt` no longer overwrites the saved pairing code with a new one. The app
  window, viewer and desk mode now share one clipboard reader/writer: it caps the read
  before allocating, and frees the memory block when writing the clipboard fails. The mouse
  hook no longer
  makes a blocking cross-process title-bar check on every local left click. Approval
  requests are capped at 8 waiting prompts, and excess requests are denied at once. A name
  collision during file upload no longer panics. Unit-tested; not runtime-verified on two
  PCs.

### Changed

- **Less copying, CPU use and RAM in streaming and desk mode.** The viewer moves each frame
  into shared ownership instead of cloning it (about 8 MB per frame at 1080p, 33 MB at
  4K), releases the frame lock before drawing, and updates the window title only when its
  text changes. The transport reuses its send and receive buffers and writes length plus
  payload in one call. Protocol encoding reuses buffers, frame chunks are assembled without
  repeated reallocations, and audio capture reuses its PCM buffer. The desk host services
  audio before each queued video frame and sends at most one video frame per loop, so
  audio and input are not stuck behind two video frames. Desk mode and remote-desktop input
  reuse buffers, and remote mouse placement no longer allocates a list for every move.
  Audio silence is still sent, because the stream protocol has no silence flag or
  timestamps. The 1 ms read timeout stays for input latency. Unit-tested; CPU, fps and RAM
  were not measured on a running app.
- **Less UI and GDI churn.** The app window caches fonts, pens and brushes, reuses its
  backbuffer bitmap until the window size or DPI changes, uses fixed-size arrays for hit
  targets and the recent-PC list, copies only the visible log lines, and runs the self-test
  on a background thread so the window stays responsive. Unit-tested; the painted window
  and GDI handle life were not inspected at runtime.
- Desk mode: leaving through the bottom edge now enters at the bottom of the other PC,
  matching the top edge (the left and right edges still enter at the opposite edge). The
  client's return barrier is the same edge, and continued downward motion after entry does
  not bounce back. Unit-tested; not yet verified with a real mouse on two PCs.
- Desk protocol version 7 (`AudioFormat`, `AudioChunk`) for desk-mode system audio. Older
  builds reject a desk connection with a protocol version error; update both PCs.

## [2027.1.4] - 2027-01-01

### Added

- **Remote desktop system audio.** The remote desktop host can stream Windows system audio
  (WASAPI loopback on the default output) to the viewer, which plays it on the PC's default
  output. New `AudioFormat`/`AudioChunk` messages (protocol version 5) and `--no-audio` to
  turn it off; the app has a **System audio** switch (on by default). Audio is off for
  handed-off windows.
- **Clipboard text sync in remote desktop.** Text copied on the host or in the viewer is
  copied on the other PC, up to 65 000 bytes per copy, with echo suppression; new
  `ClipboardText` message and
  `--no-clipboard` option; the app has a **Clipboard sync** switch (on by default). Desk mode
  keeps its existing clipboard sync.
- **Drag-drop file upload to the host.** Drop files on the viewer window to copy them to the
  sharing PC's `Downloads\RustUnion` folder (or the RustUnion data folder's `received`
  folder when there is no `USERPROFILE`), one file at a time, up to 8 GiB per file. New
  `FileOffer`/`FileChunk`/`FileDone`/`FileAck` messages; viewer-to-host only.
- **Adaptive bitrate and quality presets.** The host lowers the bitrate when frames are
  dropped and raises it again when the link recovers; **Settings → Video** has **Auto**,
  **Text** and **Video** presets (Auto keeps adaptive bitrate at 30 fps / 8 Mbit/s, Text
  15 fps / 8 Mbit/s, Video 60 fps / 16 Mbit/s). Adaptive bitrate is on by default and can be
  switched off in Settings.
- **Version exchange and update hint.** Host and viewer exchange app versions; the viewer
  title shows `host <version>` and `update one PC` when the two PCs run different builds.
  The host log and desk mode only log a mismatch. Desk protocol version 6 adds `Version`
  (tag 13).
- **Failed-handshake rate limit.** Stream host and desk host lock an IP out for 60 seconds
  after 5 failed handshakes within 60 seconds. A user's **Deny** is not counted as a failed
  handshake.
- **Viewer shortcuts and stats.** F11 toggles full screen, `Ctrl+Shift+P` pauses input,
  `Ctrl+Shift+B` sends back a handed-off window or closes the viewer, `Ctrl+Shift+Q`
  releases stuck input. The title shows fps, dropped frames, decoder and host version.
- **Recent PCs and Wake-on-LAN.** **Connect** and **Use input** remember up to 8 recently used
  PCs keyed by host and port (`recent_pcs.tsv`), each page showing the entries for its port;
  click one to fill the address, use **Wake** to send a magic packet (a missing MAC is
  looked up on a background thread), and **Connect** wakes a saved PC automatically when its
  MAC is known.
- **Settings → Tools.** Update check against GitHub releases (compares versions only, never
  downloads or installs; **Download page** opens the GitHub release page), **Restart as
  administrator**, **Run self-test** (10 checks), **View log** (last 300 lines), **Copy log**
  and **Clear log**. The log is kept in memory only.
- **Share input at sign-in** (`desk_autostart`, off by default) starts **Share input** from the
  `--tray` start together with the remote desktop host. The tray menu now toggles
  **Start Share input** / **Stop Share input** / **Stop Use input** dynamically.

### Changed

- Stream protocol version 5 (`Version`, `ClipboardText`, `AudioFormat`, `AudioChunk`,
  `FileOffer`, `FileChunk`, `FileDone`, `FileAck`) and desk protocol version 6 (`Version`).
- New `settings.txt` fields: `desk_autostart` (default off), `audio` (on), `clipboard` (on),
  `adaptive` (on). New CLI options `--no-audio` and `--no-clipboard` for `host` and `view`,
  and `--handoff` for `view`; handed-off window streams run without audio, clipboard or file
  upload.
- `README.md`, `docs/guide.md` and `docs/desk-two-pc-test.md` describe the new features, the
  protocol changes and the remaining manual two-PC checklist.

- Drag-drop uploads now abort on the viewer when the host rejects the offer or a chunk, and
  a silent audio packet is sized for PCM16 output. The stream host no longer counts a
  user's **Deny** toward the failed-handshake limit.
- Desk mode: leaving through the top edge now enters at the top of the other PC (the other
  edges keep entering at the opposite edge), and the client's return barrier is the edge
  where it entered. After entry the pointer must move `8` px further inward (`16` px from the
  edge) before the barrier edge returns control, so continued upward motion after a top entry
  does not bounce straight back to the sharing PC.

### Verification

- Covered by unit tests and loopback tests on one PC. Not exercised on a real desktop or two
  real PCs: system audio capture/playback, the Windows clipboard path, drag-drop upload,
  Wake-on-LAN, the elevated restart (UAC), GitHub update checks, the Tools dialogs, the tray
  menu and **Share input at sign-in**. `cargo check --target aarch64-pc-windows-msvc`
  passes, but no ARM64 release build or runtime test was made. Code signing is documented
  only (needs a certificate); accessibility, mixed multi-monitor share-all, multiple
  handed-off windows and a remembered handoff viewer size were not implemented.

## [2027.1.3] - 2027-01-01

### Fixed

- **Handed-off windows: no ghost cursor and better quality.** A window dragged over the desk
  edge to the other PC is now streamed with the app's Video settings (frame rate, bitrate,
  maximum size, software encoder; defaults 30 fps, 8 Mbit/s, 1920×1080) instead of a fixed
  30 fps, 6 Mbit/s and 1920×1200 stream. Choose 60 fps and 16 Mbit/s in **Settings** for video
  such as a browser playing Twitch in a handed-off window; a change applies to the next window
  handed off, without restarting **Share input**. The temporary stream no longer
  captures the sharing PC's pointer, so a second cursor no longer jumps and dances behind
  the viewer's own cursor. Invalid stream settings in `desk share` are refused and the
  hidden window is restored with an error.
- **Smooth viewer scaling.** The viewer now scales decoded frames bilinearly (and copies
  them pixel for pixel when the frame exactly matches the target size), so a viewer window
  that is larger or smaller than the stream no longer shows jagged or blocky pixels.

## [2027.1.2] - 2027-01-01

### Fixed

- **Find starts the connection.** When **Find** on **Use input** or **Connect** finds
  exactly one PC, the app connects to it at once, so the other PC shows the approval prompt
  with the code and the user only clicks **Approve** when the two codes match. A code left
  in the field from another PC or an older pairing is cleared first; the client uses the
  saved code for that host or pairs on first contact. With several PCs found, **Find** steps
  through them as before and **Connect** starts the connection.

## [2027.1.1] - 2027-01-01

### Added

- **First-contact pairing without typing the pairing code.** Leave the pairing code field
  empty on **Connect** or **Use input** on a PC that has not paired with the sharing PC yet.
  The connecting PC runs the Noise handshake with a fixed pairing key (`pairing_psk()`), and
  both PCs derive the same six-digit confirmation code from the handshake hash
  (`confirmation_code_from_hash`), so the code in the viewer's title bar or the **Use input**
  status line matches the prompt on the sharing PC without a code being sent in clear and
  without randomness. Click **Approve** on the sharing PC: it sends its saved pairing code
  over the encrypted link (`Message::Paired` / `DeskMessage::Paired`), and the connecting PC
  saves it to `viewer.txt` and uses it for reconnects and window handoff. **Use input**
  fills in the code at once; **Connect** shows it when the viewer closes. A **Use input**
  client saves the streaming port (4252) for that host, not the desk port. The connecting PC
  always verifies the host's `ApproveCode` against the handshake-derived code and stops
  with a message to update both PCs on a mismatch. Typing a pairing code still works as
  before, and a wrong typed code is refused before any prompt. Only a saved code that the
  host no longer accepts (or an empty code) falls back to pairing on a fresh TCP
  connection. A host without an
  approval prompt (the command-line `host` and `desk share`) accepts only the pairing-code
  key, so it never accepts an anonymous first-contact pairing. `viewer.txt` may now hold an
  address with an empty `code=` (not paired yet), and the app's **Connect** with an empty
  code no longer saves an empty profile. Stream protocol version 4 adds `Paired` (tag 14)
  before `StreamInfo`; desk protocol version 5 adds `Paired` (tag 12) before `Welcome`.
  Window handoff needs a pairing code (`spawn_viewer` omits `--code` when it is unknown and
  the session reports that the code is needed once). Unit tests cover the fixed pairing key,
  the handshake-derived code, first-contact pairing and approval over loopback for the viewer
  and the desk host (including `Paired`), the code mismatch error, the saved-code fallback to
  pairing, the refusal of a typed wrong code, and the saved-profile resolution with an empty
  code. Not yet verified on two real PCs.

## [2027.1.0] - 2027-01-01

### Added

- **Approve each connection with a matching code.** Pressing **Connect** (remote desktop) or
  **Use input → Connect** no longer starts the session silently: the sharing PC shows a
  prompt over its current page (also bringing the window back from the notification area)
  with the other PC's name and a six-digit code such as `482 913`, and the connecting PC
  shows the same code (in the viewer window's title bar for **Connect**, and in the
  **Use input** status line `Waiting for approval on the other PC. Code: ...`). Click
  **Approve** on the sharing PC when the codes match; **Deny**, `Esc` or closing the app
  rejects the connection, and the connecting PC stops instead of retrying (the viewer window
  stays open with `The other PC declined the connection.` in its title until you close it;
  **Use input** shows `Stopped: The other PC declined the connection.`). While the prompt
  is open it blocks the rest of the window; Space or Enter activates the focused **Approve**
  button and Tab moves between **Approve** and **Deny**. The pairing code is still required
  for the encrypted Noise handshake, so a wrong pairing code never reaches the prompt.
  Stream protocol version 3 adds `ConnectRequest`, `ApproveCode` and `ApprovalDenied`; desk
  protocol version 4 adds `ApproveCode` and `ApprovalDenied`. The app window always asks;
  the command-line `host` and `desk share` accept connections without asking (for scripts
  and tests). Unit tests cover the approval queue, the six-digit codes, the new messages in
  both protocols, the viewer's wait and stop on deny over a loopback link, the desk link's
  deny and approve over loopback and the modal prompt answering the host. The prompt was
  painted off-screen and checked for both questions; clicking Approve/Deny in the real app
  window and the two-PC flow have not been tried yet.
- **Screen layout diagram on the Share input page.** Like Synergy/Deskflow, Barrier and
  ShareMouse, the sharing PC now shows the screens as a small layout: this PC's monitors as
  one desktop (from the real Windows arrangement) and the other PC as a screen beside it at
  the chosen edge. Drag the **Other PC** screen to the side where it sits (left, right, above
  or below) and the edge follows; the side it will snap to is marked while dragging and the
  **Left / Right / Top / Bottom** buttons light up with it. `Esc` cancels a drag. The card is
  taller to fit the layout. Unit tests cover the layout geometry, the drag-to-edge logic and
  the text widths; the page was painted off-screen and checked, but clicking and dragging
  it in the real window has not been tried yet.

### Fixed

- **Remote desktop: clicks and wheel events could miss a shared window.** A shared window
  is captured even when another window covers it on the host desktop, and the approval prompt
  brings the RustUnion app window to the front on the sharing PC. In that case the injected
  clicks and wheel events can go to the window in front instead of the shared window. The
  host now brings a shared window to the foreground (and restores it if it is minimized)
  before a remote mouse button press or wheel event, so the event lands in the shared window.
  After the raise the host waits briefly (about 60 ms) and checks `GetForegroundWindow`; if
  Windows still keeps another window in front, it taps Alt once (Alt down and Alt up in one
  `SendInput` call, which resets Windows' foreground lock) and raises the window again. The
  Alt tap goes to whichever window is in front first, so a covering window with a menu bar
  can briefly enter menu mode. If the window is still not in front, the host logs one warning
  for the session and waits 1 s before it tries to raise again, so a window that cannot come
  forward does not stall every click with the full retry. The pointer move
  and the button or wheel event are now sent in one `SendInput` call, so local mouse movement
  on the host cannot come between placing the pointer and the click. Monitor shares and
  keyboard input are unchanged; keyboard keys still go to the host's foreground window. The
  activation decision, the batched mouse input builders and the Alt-tap input builder are
  unit-tested; the foreground change itself and the Alt-tap fallback have not been exercised
  with a real covered window, and this likely cause of the user report of 2026-12-31 has not
  been re-tested on two PCs.
- **Desk mode: mouse control can bounce at the screen edge and appear stuck.** When control
  returned to the PC with the physical mouse, the cursor was placed `2` px inside the edge,
  so the next physical mouse event that still went toward the edge crossed straight back to
  the other PC. The same bounce pattern appears in the DeskUnion log, where the client
  entered this device several times in one second. The sharing PC now ignores a new crossing
  for `300` ms after control returns, by touching its barrier edge or with `Ctrl+Alt+Q` (the
  same handover grace as DeskUnion), and keeps the pointer on its own display during that
  time; keep pushing past the edge after the grace to cross. Two more ways the pointer could
  stay parked are fixed as well: when the session ends while the other PC still has control
  (disconnect, **Stop** or `Ctrl+Alt+Q`), the cursor is put back inside the edge instead of
  staying in the middle of the display, and a hook event that cannot be queued because the
  session loop fell behind now releases remote control instead of being dropped silently.
  Unit tests cover the grace and the edge geometry; the two-PC behaviour has not been
  re-tested yet.

## [2026.12.5] - 2026-12-30

### Added

- **Windows installer.** `rustunion-2026.12.5-windows-x64-setup.exe` installs RustUnion for
  the current user without administrator rights (default `%LOCALAPPDATA%\Programs\RustUnion`),
  with a Start menu shortcut, an optional desktop shortcut and an optional **Start with
  Windows** task that writes the same `"<exe>" --tray` login entry. Uninstall removes the app
  and its autostart entry when it points to the installed copy; the pairing code, settings
  and viewer profile stay in `%LOCALAPPDATA%\RustUnion`. The installer is not code-signed,
  so Windows SmartScreen may ask for confirmation. Built with Inno Setup 6.7.4 from
  `installer/rustunion.iss`; a silent install and uninstall were tested, but the optional
  Start with Windows task was not selected in that test.
- **Notification-area icon and minimize to tray.** The minimize button now hides the app
  window from the taskbar and shows its icon in the notification area by the clock. Click or
  double-click the icon to restore the window; right-click it for **Open RustUnion** and
  **Exit**. **Exit** stops sharing the same way as closing the window. The icon is registered
  again when Explorer restarts, and minimizing falls back to a normal minimized window if
  the icon cannot be registered. Not yet checked on a physical desktop. The `--tray` flag
  starts the app hidden in the notification area.
- **Start with Windows in the notification area.** The Settings switch is now **Start with
  Windows** (previously **Start host with Windows**) and shows `tray; same code` with
  the pairing code. It writes `"<rustunion.exe>" --tray` in the existing `RustUnionHost`
  `Run` value: at login RustUnion opens hidden in the notification area and starts remote
  desktop sharing with the saved settings and the same pairing code from `host-code.txt`.
  Mouse & keyboard sharing still does not start automatically. If a display or the capture
  service is not ready at login, the tray start retries sharing every 5 seconds until the
  host is listening. An older hidden-host entry for this executable is replaced when the app
  starts (an entry for another executable name is left alone), settings changes rewrite the
  entry, and `rustunion autostart on` without extra options writes the tray entry;
  `autostart on -- <host options>` keeps the legacy hidden host with custom options, which
  `autostart off` removes without saving them for later. Not yet tested with a real Windows
  login.
- **Shorter pairing codes and New code.** New host pairing codes have 16 characters (80 bits)
  in four groups, such as `ABCD-EFGH-IJKL-MNOP`, instead of 24 characters (120 bits). Older
  24-character codes in `host-code.txt`, `viewer.txt` or typed into **Connect** / **Use
  input** are still accepted. **New code** on **Share** and **Share input** saves a fresh
  code to `host-code.txt`; a running remote desktop host or **Share input** stops and starts
  again with the new code, and **Use input** keeps its current session until it stops.
- **Settings tabs.** The Settings page now has two tabs, **Remote desktop** and **Mouse &
  keyboard**. Remote desktop, startup, video and viewer options are on the first tab; the
  second has only **Allow another PC** (`desk_allow_lan`) and notes about port 4260, the
  shared pairing code and **New code**.

### Changed

- **Desk protocol version 3.** `DeskInput::Move` now carries logical (96-DPI) pixels instead
  of physical pixels, and the receiving PC places the pointer at an absolute desktop
  position. Desk mode therefore needs the same RustUnion build on both PCs; older peers are
  rejected at the greeting.
- **Lower-latency video.** The host no longer encodes a periodic IDR every five seconds;
  keyframes are sent at the start, after dropped frames and when the viewer requests one.
  The backlog queue between capture and network is two frames instead of four, the encode
  loop polls every 1 ms instead of 2 ms, and the viewer's same-width blit path skips the
  per-pixel scale table. These changes reduce queued frames and stalls; the actual latency
  on two PCs has not been measured yet.
- **Danish and other keyboard layouts.** Remote desktop input and desk input now share one
  key builder that sends each key as the virtual key for the foreground window's keyboard
  layout, without `KEYEVENTF_SCANCODE` (Windows ignores `wVk` when that flag is set), with
  the scan code in `wScan`; it falls back to scan codes only when the layout has no virtual
  key. The target window translates the virtual key with its own layout, so Danish Æ/Ø/Å and
  AltGr characters (for example `@` on AltGr+2) follow the layout active on the receiving
  PC. Unit tests translate the generated keys through `ToUnicodeEx` with the Danish layout;
  real two-PC input has not been re-tested yet.
- **Docs: two-PC test plan and results (2026-12-29, release 2026.12.4).** Recorded what was
  verified on two real Windows PCs over a LAN (host `AI-PC`, client `cronner-pc`): remote
  desktop and **Use input** at the same time, app **Find**, live 1920x1080 @ 30 fps frames,
  stop independence, viewer reconnect, and what is still not tested (physical mouse/keyboard
  edge crossing and injection, `Ctrl+Alt+Q`, window handoff, real clipboard, viewer input,
  hardware H.264 decoding, reverse direction/other PCs, and more). Also recorded a status
  bug found: after the host stops **Share input**, the client **Use input** page keeps
  showing `Connected to ...` / `Mouse & keyboard: In use` while the link retries. The bug
  was fixed in the same unreleased cycle (see Fixed). Details: `docs/desk-two-pc-test.md`
  and `docs/guide.md`.

### Fixed

- **Pointer too fast on the other PC (desk mode).** The sharing PC measured motion in physical
  pixels and injected it as relative mouse events on the other PC, so display scaling
  (for example 150% on the sharing PC and 100% on the other) and the receiving PC's Windows
  pointer speed and acceleration multiplied the motion. Motion is now converted to logical
  pixels with the DPI of the display where the sharing PC parks the cursor (fractional
  remainders are carried), and the other PC applies it at its own DPI by placing the pointer
  absolutely (`MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`). The barrier return also
  checks the outermost inside pixel of the edge, because absolute placement keeps the pointer
  on the desktop. Unit tests cover the conversion, remainders, pointer stepping and edge
  detection; two-PC pointer speed has not been re-tested yet.
- **Dragging a window to the other PC.** Window handoff tested the title-bar hit again at the
  edge crossing with the old button-down coordinates. By then the window had moved with the
  pointer, so the point was no longer on its title bar and the window was not handed off.
  The sharing PC now records the window under the button press and accepts it at the
  crossing when that same window is still the foreground window, visible and titled. A
  failed handoff is also shown in the app status instead of only being logged.
- **Use input status after the other PC stops Share input.** The desk client's reconnect
  error path now emits `DeskEvent::Disconnected` once a session has connected, so the page
  leaves `Connected to ...` / `In use` and shows `Connection lost. Retrying...` while it
  retries. A failed first connect stays in `Connecting...` instead of claiming a lost
  connection. Remote desktop is not affected. Not yet re-tested on two real PCs.

## [2026.12.4] - 2026-12-29

### Changed

- **Remote desktop and mouse & keyboard are now two separate parts of the app.** The
  sidebar has two groups: **REMOTE DESKTOP** (**Share**, **Connect**, **Displays**) and
  **MOUSE & KEYBOARD** (**Share input**, **Use input**), with **Settings** below a separator.
  The old **Desk** page is split into **Share input** (share this PC's mouse, keyboard and
  copied text) and **Use input** (use another PC's mouse, keyboard and copied text), each
  with its own page, button, status line and tips. New sidebar icons: a keyboard for **Share
  input** and a mouse for **Use input**; the tagline is "Remote desktop & desk".
- **Independent features that can run at the same time.** Remote desktop sharing, remote
  desktop viewing, sharing input and using input each run in their own thread and do not
  stop each other: you can share the screen and share input, or share the screen and use
  another PC's input, at the same time. One mouse & keyboard task still runs at a time on a
  PC: while one runs, the other page's button is disabled and its status says to stop the
  running task (for example `Not connected. Stop Share input before using another PC.`).
- **Two-row sidebar status:** the footer shows **Remote desktop** (Off, Sharing, Viewer open,
  Both on) and **Mouse & keyboard** (Off, Sharing, In use) at the same time. The widest row
  fits its column at 96 and 150% DPI (unit-tested).
- **Mouse & keyboard wording in the app:** notices and hints now use **Share input** and
  **Use input** instead of "desk mode": `Share input: sharing this PC's mouse and
  keyboard.`, `Use input: connecting...`, `Stopping mouse & keyboard task...`, `Stop Share
  input first.` / `Stop Use input first.`, `Stop Share input before changing the edge.`,
  `Mouse & keyboard stopped: ...` and `The mouse & keyboard task stopped unexpectedly.` The
  Find hint when no desk PC answers now says `check Share input and Windows Firewall`, and
  the Settings description says `Accept mouse & keyboard links on the local network.`
- **New setting `desk_allow_lan`** (default on; `desk_allow_lan=1` or `0` in `settings.txt`):
  the mouse & keyboard host has its own LAN switch, **Allow another PC on the network**, on
  the **Share input** page and in the new **Mouse & keyboard** card on **Settings**. It
  replaces the shared rule where desk listening followed **Allow other PCs**. On listens on
  `0.0.0.0:4260` and answers **Find**; off listens on `127.0.0.1:4260` only. **Allow other
  PCs** still controls the remote desktop host. Existing `settings.txt` files without
  `desk_allow_lan` start it equal to `allow_lan`, so an install with LAN off keeps desk
  sharing on loopback after the upgrade. Changing the switch while sharing input saves at
  once and shows `Saved. Stop sharing input and start again to use the new option.`
- **Settings** page: the left card is now titled **Remote desktop**; the **Mouse & keyboard**
  card with **Allow another PC** is in the right column below **Viewer**.
- **Tests:** 122 unit tests, including `desk_allow_lan` defaults/parsing/round-trip, old
  settings files without `desk_allow_lan` keeping loopback when `allow_lan=0`, six-page
  round-trip, the two sidebar status summaries (with row-width checks at 96 and 150% DPI),
  the bind address following each host's LAN switch (`allow_lan` / `desk_allow_lan`) and
  separate controls on the Share input, Use input and Settings pages.

## [2026.12.3] - 2026-12-29

### Added

- **LAN auto discovery:** no need to look up and type the other PC's IP address. A streaming
  `host` or `desk share` that listens on a LAN address (`--bind 0.0.0.0`, or **Allow other
  PCs** in the app) answers a small UDP broadcast request on a fixed port: UDP 4252 for the
  streaming host and UDP 4260 for desk sharing. The reply carries only the computer name, the
  service kind, the TCP port and, for desk sharing, the edge; never the pairing code. A
  loopback-only listener and the temporary one-shot host used for handed-off windows do not
  answer. Messages and replies are plain UDP, so anyone on the same local network can send
  them; every real connection still needs the pairing code.
  - **App:** new **Find** buttons next to the address fields on the **Connect** and **Desk**
    pages. **Find** searches the local network and fills in the address of the found PC; with
    several found PCs, **Find** steps through them. If you type an address while a search
    runs, the finished search keeps your text and says so in the footer. The footer shows the
    PC name, address and edge, or what to check when no PC answers. The Connect help text now
    mentions **Find**.
  - **CLI:** `rustunion discover [--timeout SECONDS]` lists every RustUnion PC found on the
    local network (name, address, service, details) and prints the matching `rustunion view
    IP:PORT` and `rustunion desk connect IP:PORT` commands. `rustunion desk connect` works
    without `HOST:PORT` (it needs exactly one answering sharing PC; with none or several it
    prints what to check or pass). `rustunion view` without an address falls back to
    discovery when no saved `viewer.txt` exists; a corrupt or incomplete `viewer.txt` is still
    reported as an error and does not start a search.
- **Discovery log lines:** `host` and `desk share` print `Findable on the local network ...
  (UDP 4252/4260)` when they answer discovery, and `LAN discovery is off: ...` on stderr if
  the UDP port cannot be opened (the service itself keeps running).
- **Discovery unit tests:** reply encode/decode limits, malformed and truncated datagrams,
  responder over loopback (answer, wrong kind, non-request datagrams, stop on drop), finding
  two services in one search, an empty search, result sorting (other PCs before this PC),
  computer-name cleaning, and the app's Find logic: rescan versus stepping through fresh
  results (wrap-around, 15 s expiry, other kind, empty list), field filling and notice text
  for one and several PCs, and keeping an address typed while a search runs.

## [2026.12.2] - 2026-12-29

### Added

- **Copy and paste in desk mode:** plain Unicode text copied on either PC (`Ctrl+C`) is sent
  over the encrypted desk link and put on the other PC's clipboard for `Ctrl+V` there. It
  works both ways while the link is connected, whatever PC has input control, and also for
  text copied inside a handed-off window. Copies of 1 byte to 65 000 bytes (about 64 KiB,
  UTF-8) are synced; that cap keeps one message plus the 16-byte Noise tag inside a single
  encrypted message. Empty text, NUL characters and larger text stay on the PC where they
  were copied. Images,
  files and other clipboard formats are ignored. Existing clipboard content is not sent when
  the link connects, and text received from the other PC is not echoed back. Sessions poll
  the clipboard every 200 ms; a busy clipboard is retried (reads at the next poll, writes up
  to three times, 15 ms apart). Console logs show only character counts, never the text.
- **Two-PC desk test checklist:** `docs/desk-two-pc-test.md` walks through setup, mouse and
  keyboard, copy and paste and window handoff, with a troubleshooting table.

### Changed

- **Desk protocol version 2:** adds the `Clipboard { text }` message (tag 9, allowed above the
  1024-byte limit of other messages). A 2026.12.1 peer is rejected at the greeting with a
  version error instead of failing on the first copy.
- The Desk page subtitle, the Share card description and the `desk share` / `desk connect`
  help texts now mention shared copied text.

### Notes

- Verification for 2026.12.2: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test` (107 tests, including clipboard
  message round trip and limits, the echo-suppression tracker, simulated two-sided
  clipboard sync, a maximum-size clipboard message through a real encrypted connection, and
  the loopback desk link moving clipboard text both ways without echo), the release build
  (`rustunion 2026.12.2` prints from `--version`), the Desk
  page at 150% scaling with the new wording and footer `Version 2026.12.2` (screenshot),
  and a loopback `desk share`/`desk connect` run (release build) that connected and stayed
  connected for a few seconds with clipboard polling active before the processes were ended.
  Clipboard sync between two real PCs with the real Windows clipboard was not run: no test
  wrote the real clipboard. Real physical mouse and keyboard sharing and real window
  dragging between two PCs are still not verified; `docs/desk-two-pc-test.md` is the
  checklist for those.

## [2026.12.1] - 2026-12-29

### Added

- **Desk mode (software KVM):** share one physical mouse and keyboard between two PCs.
  `rustunion desk share [--bind 0.0.0.0] [--port 4260] [--edge left|right|top|bottom]`
  listens on TCP 4260 with the existing Noise handshake and pairing code;
  `rustunion desk connect HOST[:PORT]` uses the other PC's mouse and keyboard. The sharing
  PC's low-level hooks detect the pointer leaving the chosen edge, park the cursor in the
  middle of the display and send relative motion, buttons, wheel and scan-code keys over the
  encrypted link. The other PC injects them with `SendInput`, warps the cursor inside its
  barrier edge, and returns control when the pointer touches that edge again or when
  `Ctrl+Alt+Q` is pressed on the sharing PC. Held keys and buttons are released on every
  leave, disconnect and blocked `SendInput`.
- **Drag windows between PCs (Desk mode):** a left-button drag that starts on a window title
  bar and crosses the edge hides the window on the sharing PC (alpha-0 layered window, kept
  topmost and still captured), streams it through a temporary one-shot host on a free port,
  and opens a normal RustUnion viewer on the other PC near its edge. Remote input lands in
  the hidden window. Dragging that viewer window to the edge (or closing it) stops the
  stream and puts the original window back on the sharing PC at the dragged height;
  `Ctrl+Alt+Q`, disconnects, **Stop** and closing the app window (it waits up to 3 seconds for
  the restore) restore it too; killing the process outright cannot. The temporary stream is
  loopback-only when the desk host is loopback-only. Only one window is handed off at a
  time.
- **New viewer options** `--position X,Y` and `--size WIDTHxHEIGHT` (physical pixels) for the
  initial viewer window; used for handed-off windows and also usable from the command line.
- **Desk page in the app:** fifth sidebar page with the edge choice and **Share** button, the
  desk status and pairing code, address and pairing code fields with **Connect**, and
  **Stop** while a desk task runs. The sidebar shows `Desk mode is on`.
- **`src/desk.rs`** (cross-platform): desk message encode/decode with validation and limits,
  edge-crossing geometry, cursor parking/return/warp points, window placement and return
  position, `DeskEvent`s, and unit tests.
- **`src/desk_win.rs`** (Windows): low-level mouse/keyboard hook thread, `SendInput`
  emulator with held-key release, encrypted desk host/client sessions with keepalives,
  temporary window-stream host, window hide/restore, foreground helper, address parsing and
  loopback link tests.

### Changed

- `Page` indices shift: Desk is page 2, Displays is 3 and Settings is 4; `settings` still
  opens Settings through `Page::Settings`. The app window now has five pages and the text
  field model has five fields (two for the Desk page).
- README, `docs/guide.md` and `AGENTS.md` describe desk mode, its options, limits and the
  RustDesk license assessment.

### Notes

- **RustDesk:** no code was taken from RustDesk. Its repository `LICENCE` file is the GNU
  Affero General Public License v3.0; RustUnion is GPL-3.0-or-later. AGPL-3.0 code can be
  combined with GPLv3 through AGPLv3/GPLv3 section 13, but the combined work would then be
  under AGPL-3.0's network source-offer obligation, so RustDesk code was deliberately not
  copied. RustDesk is also a remote-desktop product without seamless mouse/keyboard sharing
  or dragging windows between computers, so its code would not supply those features anyway.
  The desk mode code follows RustUnion's own earlier `deskunion-window` lineage and the
  DeskUnion (GPL-3.0-or-later) hook flow, with attribution in the source and docs.
- Verified on one Windows 11 PC (150% scaling): 101 unit tests, clippy with `-D warnings` and
  the release build; the Desk page was opened at runtime and **Share**/**Stop** opened and
  closed a listener on `0.0.0.0:4260` from the app; `view --position 120,140 --size 700x420`
  opened a streaming viewer at that outer position with a 700x420 client area; two encrypted
  desk links over loopback passed (greeting, keepalive, clean stop, wrong code rejected).
  Not verified: two real PCs with physical mouse/keyboard (edge crossing, injection,
  `Ctrl+Alt+Q`) and the physical drag of a real window across the edge.

## [2026.12.0] - 2026-12-29

First date-based release. Content is the same as 0.2.1, with the new version string.

### Changed

- **Date-based versions**: versions and tags now follow the release date (`YYYY.M.P`, for
  example `2026.12.0`), the same scheme Home Assistant uses. The first release of a month is
  `.0`; each later release in that month goes up by one (`.1`, `.2`, ...). The app window
  footer, `rustunion.exe --version`, the exe version resource and the release file names show
  the date version. Earlier tags `v0.1.0`, `v0.2.0` and `v0.2.1` stay as they are.

### Notes

- Verified on one Windows 11 PC (150% scaling): 80 unit tests, clippy with `-D warnings` and
  the release build; `rustunion.exe --version` prints `rustunion 2026.12.0` from Git Bash and
  `cmd.exe`; the app window footer shows `Version 2026.12.0`; the exe version resource
  reports `FileVersion` and `ProductVersion` `2026.12.0`; the GitHub tag and release are
  `2026.12.0` with `rustunion.exe` and `rustunion-2026.12.0-windows-x64.zip`.

## [0.2.1] - 2026-12-29

### Added

- **App icon**: an amber rounded tile with a dark bold "R", the same mark as the sidebar
  logo. `assets/make_icon.ps1` draws it into `assets/rustunion.ico` (16, 20, 24, 32, 40,
  48, 64 and 128 px as 32-bit DIB entries, 256 px as PNG) and `assets/icon-64.png`.
- **Windows resources**: `build.rs` embeds the icon (resource id 1) and version strings
  (`ProductName`, `FileDescription`, `OriginalFilename`, `LegalCopyright`) into
  `rustunion.exe` with the `winresource` build dependency, so Windows uses it for the
  Explorer file icon, the taskbar button and the default window icon. Building now needs the
  Windows SDK `rc.exe`.
- **Window icons**: the app window loads the embedded icon at the system large and small
  sizes (`LoadImageW`, class `hIcon`/`hIconSm`, `WM_SETICON`, with the generic application
  icon as fallback). The viewer and demo windows set the same icon from the embedded 64 px
  PNG (`with_window_icon`).

### Notes

- Verified on one Windows 11 PC (150% scaling): 80 unit tests, clippy with `-D warnings` and
  the release build; `ExtractIconEx` returned 48×48 and 24×24 icons from the exe and
  `LoadImageW` loaded resource 1 at 16, 32, 48 and 256 px; the shell's file icon for the exe
  (`SHGetFileInfo`, 32×32 and 16×16) was the same amber "R"; version info showed 0.2.1; the
  app window had `WM_GETICON` and class icons (48×48 and 24×24), the viewer and demo windows
  had the 64×64 icon as small icon, and title-bar screenshots showed the icon.
- Not verified: the icon as drawn on the taskbar itself (the Explorer file icon was checked
  through the shell), other DPI scalings, and high-contrast themes.

## [0.2.0] - 2026-12-29

RustUnion is now a full desktop app instead of a command-line engine with a small autostart
dialog.

### Added

- **App window** (`RustUnionMain`, title `RustUnion`, logical 960×640, resizable, min 960×640,
  dark custom-drawn GDI UI with the amber accent) with four pages:
  - **Share**: host status card, Start sharing / Stop sharing, live source list of displays and
    windows with Refresh and mouse-wheel scrolling, pairing code and address with copy
    buttons, and live status while listening, connecting and streaming.
  - **Connect**: host address and pairing code fields (caret, selection by mouse and
    keyboard, Ctrl+A/C/V/X, WM_PASTE, code auto-formatted in groups of four), full-screen
    toggle, Connect button that opens the viewer in its own process, and usage tips.
  - **Displays**: the real Windows screen arrangement drawn from monitor positions, click a
    tile to pick the shared display, and Share this display / Stop sharing.
  - **Settings**: port (validated 1024–65535, restored on blur), Allow other PCs, Remote
    control, Show cursor, Software encoder, **Start host with Windows** with a live preview of
    the login command, frame rate 15/24/30/60, bitrate 2/4/8/16/32 Mbit/s, maximum size
    720p/1080p/1440p/4K, viewer full screen and software decoder.
- **Saved app settings** in `settings.txt` in the data folder (`%LOCALAPPDATA%\RustUnion` or
  `RUSTUNION_DATA_DIR`): port, fps, bitrate, max size, allow LAN, remote input, cursor,
  software encoder/decoder, viewer full screen and the last shared display (`monitor:<n>`).
- **Host inside the app**: `host::run_host_controlled` runs the host in a thread with a stop
  flag and live events (listening, viewer connected, streaming, disconnected, error, stopped).
  The app can start and stop sharing on the same port without restarting the window.
- **Single instance**: a second launch brings the open window forward; `rustunion settings`
  switches it to the Settings page. `Ctrl+Alt+S` in the viewer now brings up the app window on
  Settings (or starts it there).
- **Viewer from the app**: Connect starts `rustunion.exe view ...` as a child process and the
  app reports when it closes.
- **DPI-aware layout**: per-monitor-v2 DPI awareness, logical 960×640 client area, handles
  `WM_DPICHANGED`.

### Changed

- **No console window:** the binary uses the Windows GUI subsystem. Double-clicking opens the
  app; `cmd.exe`/PowerShell command-line runs attach to the parent console so `--help`, `list`,
  `host`, `view` and the other subcommands still print normally, and Git Bash pipes keep
  working. Errors at GUI launch appear in a message box.
- GUI host options come from the saved settings: `--bind 0.0.0.0` when Allow other PCs is on
  (otherwise `127.0.0.1`), selected port, fps, bitrate, maximum size, cursor, input, software
  encoder and the selected display or window source. The login entry uses the last shared
  display (`monitor:<n>`), since a window cannot be addressed after a reboot.
- **Start host with Windows** in Settings writes the login command from the current settings
  (`host --bind 0.0.0.0 --port ... --fps ... --bitrate-mbps ... --max-size ... [--no-cursor]
  [--no-input] [--software] --id <source> --hidden`) and updates it when settings change.
- Host accept loop polls the stop flag when controlled by the app, and accepted sockets are
  switched back to blocking mode (Windows lets a socket accepted from a non-blocking listener
  inherit non-blocking mode).
- Replaced the 520×300 settings window (`src/settings_ui.rs`) with the app window; `rustunion`
  opens Share and `rustunion settings` opens Settings.
- New modules: `settings`, `textfield`, `uikit`, `displays`, `app_view`, `app_ui`.

### Notes

- Verified on one Windows 11 PC (150% scaling, loopback): 79 unit tests, clippy with
  `-D warnings`, release build; GUI screenshots of all four pages with synthetic messages;
  settings persistence and port validation; autostart with private registry keys; host
  start/stop from the app (listening sockets checked); headless viewer decoded 3 frames from
  the app-hosted stream; Connect opened the viewer process and the app showed Viewer
  connected and closing the app ended the viewer process; navigation to Settings kept a
  maximized window maximized; second-instance navigation; `cmd` and Git Bash CLI output.
- Not verified yet: two separate PCs over a real LAN/firewall, hardware H.264 decoding in the
  viewer, real physical input injection, closing the viewer with its X button or Ctrl+Alt+Q
  (window logic unchanged from 0.1.0), a real Windows login with autostart, the Ctrl+Alt+S
  chord from a physical keyboard, multi-monitor layouts, DPI other than 150%, older Windows
  builds, screen readers and high-contrast themes.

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
