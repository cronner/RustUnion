//! RustUnion: a standalone Windows remote desktop app with screen streaming, remote mouse and
//! keyboard control and automatic reconnect in one binary.
//!
//! The crate is split in two layers:
//!
//! - Transport-independent pieces (`config`, `pairing`, `protocol`, `secure`, `snapshot`) compile
//!   on every platform and are unit tested everywhere.
//! - The capture, encode, decode, display and input pipeline (`demo`, `host`, `input`, `viewer`)
//!   uses Windows Graphics Capture, Media Foundation and `SendInput`, plus a `winit` + `softbuffer`
//!   viewer window. It is compiled on Windows only.
//!
//! The stream uses its own encrypted TCP connection (default port 4252) with a persistent pairing
//! code. Nothing here depends on another DeskUnion component.

pub mod config;
pub mod pairing;
pub mod protocol;
pub mod secure;
pub mod snapshot;

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod demo;
#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod input;
#[cfg(windows)]
pub mod settings_ui;
#[cfg(windows)]
pub mod viewer;
#[cfg(windows)]
mod winutil;

#[cfg(windows)]
pub use winutil::hide_console_window;
