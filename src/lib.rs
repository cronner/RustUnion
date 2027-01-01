//! RustUnion: a standalone Windows remote desktop app with screen streaming, remote mouse and
//! keyboard control and automatic reconnect in one binary.
//!
//! The crate is split in two layers:
//!
//! - Transport-independent pieces (`approval`, `config`, `desk`, `discovery`, `pairing`,
//!   `protocol`, `secure`, `settings`, `snapshot`, `textfield`) compile on every platform and are
//!   unit tested everywhere.
//! - The app window (`app_ui`, `app_view`, `uikit`), display layout (`displays`), autostart and
//!   the capture, encode, decode, display and input pipeline (`demo`, `host`, `input`, `viewer`)
//!   use Windows Graphics Capture, Media Foundation, GDI and `SendInput`, plus a `winit` +
//!   `softbuffer` viewer window. They are compiled on Windows only.
//!
//! The stream uses its own encrypted TCP connection (default port 4252) with a persistent pairing
//! code; desk mode adds a second one (default port 4260). A small UDP broadcast responder in
//! `discovery` lets the app and the CLI find sharing PCs on the local network (UDP 4252 and
//! 4260) without typing an address. Nothing here depends on another DeskUnion component.

pub mod approval;
pub mod clipboard_sync;
pub mod config;
pub mod desk;
pub mod diagnostics;
pub mod discovery;
pub mod filexfer;
pub mod logbuf;
pub mod pairing;
pub mod protocol;
pub mod ratelimit;
pub mod recent;
pub mod secure;
pub mod settings;
pub mod snapshot;
pub mod textfield;
pub mod update_check;
pub mod wol;

#[cfg(windows)]
pub mod app_ui;
#[cfg(windows)]
mod app_view;
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod clipboard_win;
#[cfg(windows)]
pub mod demo;
#[cfg(windows)]
pub mod desk_win;
#[cfg(windows)]
pub mod displays;
#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
mod uikit;
#[cfg(windows)]
pub mod viewer;
#[cfg(windows)]
mod winutil;

#[cfg(windows)]
pub use winutil::{attach_parent_console, hide_console_window, message_box_error};
