//! Front end for `rustunion`: the desktop app window and the command line.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

use std::net::IpAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum, value_parser};

#[derive(Parser)]
#[command(
    name = "rustunion",
    version,
    about = "Windows remote desktop and mouse & keyboard sharing over encrypted connections",
    after_help = "Run without a command to open the RustUnion app window: Remote desktop (Share, Connect, Displays), Mouse & keyboard (Share input, Use input) and Settings."
)]
struct Cli {
    /// Open the app in the notification area instead of on the desktop (used by Start with
    /// Windows)
    #[arg(long)]
    tray: bool,
    /// Internal: started again by "Restart as administrator"; waits for the old instance to
    /// exit before taking over the single-instance lock.
    #[arg(long, hide = true)]
    elevated_restart: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List capture sources (displays and visible windows)
    List,
    /// Share a display (default) or window and accept remote mouse and keyboard input
    Host(HostArgs),
    /// Connect to a host, view it and control it with local mouse and keyboard; retries on its own
    View(ViewArgs),
    /// Share one mouse, keyboard and copied text with another PC (software KVM), and drag windows
    Desk(DeskArgs),
    /// Find RustUnion PCs on the local network (desk sharing and streaming hosts)
    Discover(DiscoverArgs),
    /// Open an animated test window for loopback tests
    Demo(DemoArgs),
    /// Open the app window on the Settings page
    Settings,
    /// Show or change whether RustUnion starts with Windows in the notification area (same
    /// setting as in the app)
    Autostart(AutostartArgs),
}

#[derive(Args)]
struct HostArgs {
    /// Window title, exact title, or unique case-insensitive title substring
    #[arg(long, conflicts_with = "id")]
    window: Option<String>,
    /// Source id from `list` (`window:<hwnd>` or `monitor:<n>`); selects displays too
    #[arg(long)]
    id: Option<String>,
    /// Address to listen on; use 0.0.0.0 to accept viewers from other PCs
    #[arg(long, default_value = "127.0.0.1")]
    bind: IpAddr,
    /// TCP port to listen on
    #[arg(long, default_value_t = 4252, value_parser = value_parser!(u16).range(1..))]
    port: u16,
    /// Target frame rate (1-60)
    #[arg(long, default_value_t = 30, value_parser = value_parser!(u32).range(1..=60))]
    fps: u32,
    /// Target video bitrate in megabits per second (1-100)
    #[arg(long, default_value_t = 8, value_parser = value_parser!(u32).range(1..=100))]
    bitrate_mbps: u32,
    /// Maximum delivered size as WIDTHxHEIGHT (larger sources are scaled to fit)
    #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
    max_size: (u32, u32),
    /// Do not draw the mouse cursor in display captures
    #[arg(long)]
    no_cursor: bool,
    /// Do not accept remote mouse and keyboard input (view-only host)
    #[arg(long)]
    no_input: bool,
    /// Record received remote input to FILE instead of injecting it (diagnostics)
    #[arg(long, value_name = "FILE", conflicts_with = "no_input")]
    record_input: Option<PathBuf>,
    /// Force the software H.264 encoder instead of preferring hardware
    #[arg(long)]
    software: bool,
    /// Do not encrypt the stream (session data is sent unencrypted; trusted networks only)
    #[arg(long)]
    no_encryption: bool,
    /// Do not send system audio to the viewer
    #[arg(long)]
    no_audio: bool,
    /// Do not sync clipboard text with the viewer
    #[arg(long)]
    no_clipboard: bool,
    /// Exit after the first successful viewer session
    #[arg(long)]
    once: bool,
    /// Detach from the console window (used by autostart)
    #[arg(long)]
    hidden: bool,
    /// Pairing code for this run (default: saved host-code.txt, created on first start)
    #[arg(long)]
    code: Option<String>,
}

#[derive(Args)]
struct ViewArgs {
    /// Host address as HOST:PORT (for example 192.168.1.20:4252); default: saved address, then a
    /// streaming host found on the local network
    address: Option<String>,
    /// Pairing code shown by the host; default: saved code from the last view
    #[arg(long)]
    code: Option<String>,
    /// Decode and count frames without opening a viewer window
    #[arg(long)]
    headless: bool,
    /// Stop after this many decoded frames
    #[arg(long, value_parser = value_parser!(u64).range(1..))]
    exit_after_frames: Option<u64>,
    /// Save the last decoded frame as a PNG file
    #[arg(long)]
    snapshot: Option<PathBuf>,
    /// Force the software H.264 decoder instead of preferring hardware
    #[arg(long)]
    software: bool,
    /// Headless safety timeout in seconds (ignored with a window)
    #[arg(long, value_parser = value_parser!(u64).range(1..))]
    timeout: Option<u64>,
    /// Keep retrying in headless mode when the host is unreachable or disconnects (a window
    /// already retries by default)
    #[arg(long)]
    reconnect: bool,
    /// Exit instead of retrying when the host is unreachable or disconnects
    #[arg(long, conflicts_with = "reconnect")]
    no_reconnect: bool,
    /// Open the viewer window in full-screen mode
    #[arg(long)]
    fullscreen: bool,
    /// Open the viewer window at X,Y in physical pixels (for example 100,80)
    #[arg(long, value_name = "X,Y", value_parser = parse_position, conflicts_with = "fullscreen")]
    position: Option<(i32, i32)>,
    /// Open the viewer window with this inner size in physical pixels as WIDTHxHEIGHT
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_size)]
    size: Option<(u32, u32)>,
    /// Do not encrypt the stream (session data is sent unencrypted; trusted networks only)
    #[arg(long)]
    no_encryption: bool,
    /// Do not play system audio from the host
    #[arg(long)]
    no_audio: bool,
    /// Do not sync clipboard text with the host
    #[arg(long)]
    no_clipboard: bool,
    /// Opened for a handed-off window; shows the send-back hint and hotkey
    #[arg(long)]
    handoff: bool,
}

#[derive(Args)]
struct DeskArgs {
    #[command(subcommand)]
    action: DeskAction,
}

#[derive(Subcommand)]
enum DeskAction {
    /// Share this PC's mouse, keyboard and copied text; the other PC sits at the chosen edge
    Share(DeskShareArgs),
    /// Use another PC's mouse, keyboard and copied text, and get windows dragged over from it
    Connect(DeskConnectArgs),
}

#[derive(Args)]
struct DeskShareArgs {
    /// Address to listen on; use 0.0.0.0 to accept another PC
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// TCP port for the desk link
    #[arg(long, default_value_t = 4260, value_parser = value_parser!(u16).range(1..))]
    port: u16,
    /// Screen edge of this PC where the other PC sits
    #[arg(long, value_enum, default_value_t = EdgeArg::Right)]
    edge: EdgeArg,
    /// Pairing code for this run (default: saved host-code.txt, created on first start)
    #[arg(long)]
    code: Option<String>,
    /// Computer name shown on the other PC
    #[arg(long)]
    name: Option<String>,
    /// Do not encrypt the link (mouse, keyboard, clipboard and audio are sent unencrypted;
    /// trusted networks only)
    #[arg(long)]
    no_encryption: bool,
    /// Do not send this PC's system audio to the other PC
    #[arg(long)]
    no_audio: bool,
}

#[derive(Args)]
struct DeskConnectArgs {
    /// Address of the sharing PC as HOST:PORT (for example 192.168.1.20:4260; default port 4260);
    /// omit it to find the sharing PC on the local network
    address: Option<String>,
    /// Pairing code of the sharing PC (default: saved viewer code, then saved host code)
    #[arg(long)]
    code: Option<String>,
    /// Exit instead of retrying when the connection fails or ends
    #[arg(long)]
    no_reconnect: bool,
    /// Computer name shown on the sharing PC
    #[arg(long)]
    name: Option<String>,
    /// Do not encrypt the link (mouse, keyboard, clipboard and audio are sent unencrypted;
    /// trusted networks only)
    #[arg(long)]
    no_encryption: bool,
    /// Do not play the sharing PC's system audio
    #[arg(long)]
    no_audio: bool,
}

#[derive(Args)]
struct DiscoverArgs {
    /// How many seconds to wait for replies (0.2-10)
    #[arg(long, default_value = "1.5", value_parser = parse_timeout_seconds)]
    timeout: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum EdgeArg {
    Left,
    Right,
    Top,
    Bottom,
}

impl From<EdgeArg> for rustunion::desk::Edge {
    fn from(edge: EdgeArg) -> Self {
        match edge {
            EdgeArg::Left => rustunion::desk::Edge::Left,
            EdgeArg::Right => rustunion::desk::Edge::Right,
            EdgeArg::Top => rustunion::desk::Edge::Top,
            EdgeArg::Bottom => rustunion::desk::Edge::Bottom,
        }
    }
}

#[derive(Args)]
struct DemoArgs {
    /// Window size in physical pixels as WIDTHxHEIGHT
    #[arg(long, default_value = "960x540", value_parser = parse_size)]
    size: (u32, u32),
    /// Animation frame rate (1-120)
    #[arg(long, default_value_t = 30, value_parser = value_parser!(u32).range(1..=120))]
    fps: u32,
}

#[derive(Args)]
struct AutostartArgs {
    /// Show status, turn the login entry on, or turn it off
    #[arg(value_enum, default_value_t = AutostartAction::Status)]
    action: AutostartAction,
    /// Legacy: extra options for a hidden `host` at login, after `--` (without them the app
    /// starts in the notification area and shares with the saved settings and pairing code)
    #[arg(last = true)]
    host_args: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum AutostartAction {
    Status,
    On,
    Off,
}

fn parse_size(input: &str) -> Result<(u32, u32), String> {
    let Some((width, height)) = input.split_once(['x', 'X']) else {
        return Err("expected WIDTHxHEIGHT, for example 1920x1080".into());
    };
    let width: u32 = width
        .trim()
        .parse()
        .map_err(|_| format!("invalid width {width:?}"))?;
    let height: u32 = height
        .trim()
        .parse()
        .map_err(|_| format!("invalid height {height:?}"))?;
    if !(16..=8192).contains(&width) || !(16..=8192).contains(&height) {
        return Err("width and height must be between 16 and 8192".into());
    }
    Ok((width, height))
}

fn parse_timeout_seconds(input: &str) -> Result<f32, String> {
    let value: f32 = input
        .trim()
        .parse()
        .map_err(|_| format!("invalid number of seconds {input:?}"))?;
    if !(0.2..=10.0).contains(&value) {
        return Err("timeout must be between 0.2 and 10 seconds".into());
    }
    Ok(value)
}

fn parse_position(input: &str) -> Result<(i32, i32), String> {
    let Some((x, y)) = input.split_once(',') else {
        return Err("expected X,Y, for example 100,80".into());
    };
    let x: i32 = x
        .trim()
        .parse()
        .map_err(|_| format!("invalid x position {x:?}"))?;
    let y: i32 = y
        .trim()
        .parse()
        .map_err(|_| format!("invalid y position {y:?}"))?;
    Ok((x, y))
}

fn main() -> std::process::ExitCode {
    // The binary is a GUI-subsystem program so double-clicking it never opens a console. For
    // command-line use, give output a visible stream when started from cmd.exe or PowerShell.
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        rustunion::attach_parent_console();
    }
    rustunion::logbuf::install();
    let cli = Cli::parse();
    let gui_launch = matches!(cli.command, None | Some(Command::Settings));
    match run(cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            if gui_launch {
                #[cfg(windows)]
                rustunion::message_box_error("RustUnion", &error);
                #[cfg(not(windows))]
                eprintln!("error: {error}");
            } else {
                eprintln!("error: {error}");
            }
            std::process::ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
fn run(cli: Cli) -> Result<(), String> {
    use std::time::Duration;

    use rustunion::discovery::{self, Service, ServiceKind};
    use rustunion::{demo, host, viewer};

    let start_in_tray = cli.tray;
    let elevated_restart = cli.elevated_restart;
    match cli.command {
        None if elevated_restart => {
            rustunion::app_ui::show_app_restarted(rustunion::app_ui::Page::Share, start_in_tray)
        }
        None if start_in_tray => {
            rustunion::app_ui::show_app_in_tray(rustunion::app_ui::Page::Share)
        }
        None => rustunion::app_ui::show_app(rustunion::app_ui::Page::Share),
        Some(Command::List) => {
            let rows = host::list_sources()?;
            println!("{:<18} {:<8} {:<11} TITLE", "ID", "KIND", "SIZE");
            for row in rows {
                let title = match &row.app {
                    Some(app) if !app.is_empty() && !row.title.contains(app) => {
                        format!("{} [{app}]", row.title)
                    }
                    _ => row.title,
                };
                println!(
                    "{:<18} {:<8} {:<11} {}",
                    row.id,
                    row.kind.as_str(),
                    format!("{}x{}", row.width, row.height),
                    title
                );
            }
            Ok(())
        }
        Some(Command::Host(args)) => {
            if args.hidden {
                rustunion::hide_console_window();
            }
            let options = host::HostOptions {
                bind: args.bind,
                port: args.port,
                fps: args.fps,
                bitrate_bps: args.bitrate_mbps.saturating_mul(1_000_000),
                max_width: args.max_size.0,
                max_height: args.max_size.1,
                cursor: !args.no_cursor,
                input: !args.no_input,
                record_input: args.record_input,
                software: args.software,
                encryption: !args.no_encryption,
                audio: !args.no_audio,
                clipboard: !args.no_clipboard,
                adaptive: true,
                once: args.once,
                code: args.code,
                approval: None,
            };
            options.validate()?;
            // Without a selector the host shares the primary display, ready for remote control.
            let id = args
                .id
                .or_else(|| args.window.is_none().then(|| "monitor:0".to_string()));
            let source = host::resolve_source(args.window.as_deref(), id.as_deref())?;
            host::run_host(options, source)
        }
        Some(Command::View(args)) => {
            let dir = rustunion::config::data_dir();
            let resolved = rustunion::config::resolve_viewer_profile(
                &dir,
                args.address.as_deref(),
                args.code.as_deref(),
            );
            let (profile, used_saved) = match resolved {
                Ok(pair) => pair,
                // No address given: look for a streaming host on the local network, but only
                // when there is no saved viewer profile at all. A corrupt or incomplete
                // profile is reported as it is instead of starting a search.
                Err(error) if args.address.is_none() => {
                    match rustunion::config::load_viewer_profile(&dir) {
                        Ok(None) => {}
                        Ok(Some(_)) | Err(_) => return Err(error),
                    }
                    let found = find_one(ServiceKind::Stream, discovery::DISCOVERY_TIMEOUT)
                        .map_err(|message| {
                            format!("{error}; {message} (or pass <HOST:PORT> --code <code>)")
                        })?;
                    println!(
                        "Found \"{}\" at {} on the local network.",
                        found.name,
                        found.address()
                    );
                    let address = found.address();
                    rustunion::config::resolve_viewer_profile(
                        &dir,
                        Some(&address),
                        args.code.as_deref(),
                    )?
                }
                Err(error) => return Err(error),
            };
            if used_saved && !profile.code.is_empty() {
                println!(
                    "Using saved connection to {} ({}).",
                    profile.address,
                    if args.code.is_none() {
                        "saved pairing code"
                    } else {
                        "saved address"
                    }
                );
            } else if profile.code.is_empty() {
                println!(
                    "No pairing code for {}. Both PCs show a code; approve the connection on the other PC when the codes match.",
                    profile.address
                );
            }
            let reconnect = if args.no_reconnect {
                false
            } else if args.headless {
                args.reconnect
            } else {
                true
            };
            let options = viewer::ViewerOptions {
                address: profile.address,
                code: profile.code,
                headless: args.headless,
                exit_after_frames: args.exit_after_frames,
                snapshot: args.snapshot,
                software_decode: args.software,
                timeout: if args.headless {
                    args.timeout.map(Duration::from_secs)
                } else {
                    None
                },
                reconnect,
                fullscreen: args.fullscreen,
                position: args.position,
                size: args.size,
                // A typed --code that the host refuses is reported; a saved or empty code falls
                // back to first-contact pairing.
                allow_pairing_fallback: args.code.is_none(),
                encryption: !args.no_encryption,
                audio: !args.no_audio,
                clipboard: !args.no_clipboard,
                handoff: args.handoff,
            };
            viewer::run_viewer(options)
        }
        Some(Command::Desk(args)) => match args.action {
            DeskAction::Share(share) => rustunion::desk_win::run_desk_host(
                rustunion::desk_win::DeskHostOptions {
                    bind: share.bind,
                    port: share.port,
                    edge: share.edge.into(),
                    code: share.code,
                    name: share.name,
                    encryption: !share.no_encryption,
                    audio: !share.no_audio,
                    approval: None,
                    ..rustunion::desk_win::DeskHostOptions::default()
                },
                Box::new(|_| {}),
            ),
            DeskAction::Connect(connect) => {
                let address = match connect.address {
                    Some(address) => address,
                    None => {
                        let found = find_one(ServiceKind::Desk, discovery::DISCOVERY_TIMEOUT)
                            .map_err(|message| format!("{message} (or pass HOST:PORT)"))?;
                        let detail = match found.service {
                            Service::Desk { edge } => {
                                format!("; the other PC sits at the {} edge", edge.name())
                            }
                            Service::Stream => String::new(),
                        };
                        println!("Found \"{}\" at {}{detail}.", found.name, found.address());
                        found.address()
                    }
                };
                rustunion::desk_win::run_desk_client(
                    rustunion::desk_win::DeskClientOptions {
                        address,
                        code: connect.code,
                        reconnect: !connect.no_reconnect,
                        name: connect.name,
                        encryption: !connect.no_encryption,
                        audio: !connect.no_audio,
                    },
                    Box::new(|_| {}),
                )
            }
        },
        Some(Command::Discover(args)) => {
            println!(
                "Searching the local network for RustUnion PCs ({:.1} s)...",
                args.timeout
            );
            let found = discovery::discover(
                &[ServiceKind::Stream, ServiceKind::Desk],
                Duration::from_secs_f32(args.timeout),
            );
            if found.is_empty() {
                println!(
                    "No RustUnion PC answered. The other PC must be sharing or hosting, both PCs must be on the same local network, and RustUnion must be allowed in Windows Firewall on the sharing PC (UDP 4252 and 4260)."
                );
                return Ok(());
            }
            println!("{:<24} {:<22} {:<15} DETAILS", "NAME", "ADDRESS", "SERVICE");
            for item in &found {
                let (service, details) = match item.service {
                    Service::Stream => ("remote desktop", "streaming host".to_owned()),
                    Service::Desk { edge } => {
                        ("desk", format!("other PC at the {} edge", edge.name()))
                    }
                };
                println!(
                    "{:<24} {:<22} {:<15} {}",
                    item.name,
                    item.address(),
                    service,
                    details
                );
            }
            if let Some(host) = found.iter().find(|item| item.kind() == ServiceKind::Stream) {
                println!("View a host:  rustunion view {}", host.address());
            }
            if let Some(desk) = found.iter().find(|item| item.kind() == ServiceKind::Desk) {
                println!("Share input:  rustunion desk connect {}", desk.address());
            }
            Ok(())
        }
        Some(Command::Demo(args)) => demo::run_demo(demo::DemoOptions {
            width: args.size.0,
            height: args.size.1,
            fps: args.fps,
        }),
        Some(Command::Settings) if elevated_restart => {
            rustunion::app_ui::show_app_restarted(rustunion::app_ui::Page::Settings, false)
        }
        Some(Command::Settings) => rustunion::app_ui::show_app(rustunion::app_ui::Page::Settings),
        Some(Command::Autostart(args)) => run_autostart(args),
    }
}

/// Look for exactly one RustUnion service of `kind` on the local network.
#[cfg(windows)]
fn find_one(
    kind: rustunion::discovery::ServiceKind,
    timeout: std::time::Duration,
) -> Result<rustunion::discovery::Found, String> {
    let found = rustunion::discovery::discover(&[kind], timeout);
    match found.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(format!(
            "no {} answered on the local network (check that the other PC is sharing and allows RustUnion in Windows Firewall; UDP {})",
            kind.label(),
            kind.discovery_port()
        )),
        many => Err(format!(
            "several PCs answered on the local network ({})",
            many.iter()
                .map(|item| format!("\"{}\" at {}", item.name, item.address()))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(windows)]
fn run_autostart(args: AutostartArgs) -> Result<(), String> {
    use rustunion::autostart;

    match args.action {
        AutostartAction::Status => {
            if !args.host_args.is_empty() {
                return Err("host options are only used with `autostart on`".into());
            }
            let status = autostart::status()?;
            match &status.command {
                None => println!(
                    "Autostart: off. Turn it on in the app settings (`rustunion settings`) or with `rustunion autostart on`."
                ),
                Some(_) if status.disabled_in_windows => println!(
                    "Autostart: off. Turn it on in the app settings (`rustunion settings`) or with `rustunion autostart on`."
                ),
                Some(command) => {
                    println!("Autostart: on.\nAt Windows login this runs: {command}");
                }
            }
            Ok(())
        }
        AutostartAction::Off => {
            if !args.host_args.is_empty() {
                return Err("host options are only used with `autostart on`".into());
            }
            autostart::disable()?;
            println!("Autostart turned off. The Windows login entry was removed.");
            Ok(())
        }
        AutostartAction::On if args.host_args.is_empty() => {
            let command = autostart::enable_tray()?;
            println!(
                "Autostart turned on. At Windows login RustUnion starts in the notification area:\n  {command}"
            );
            println!(
                "Sharing starts automatically with the same saved pairing code (host-code.txt). Change it in the app settings (`rustunion settings`) or with `rustunion autostart off`."
            );
            Ok(())
        }
        AutostartAction::On => {
            let host_args = autostart::prepare_host_args(&args.host_args);
            // Validate the stored command with the same parser the host uses at login.
            let mut argv = vec!["rustunion".to_string(), "host".to_string()];
            argv.extend(host_args.iter().cloned());
            let parsed = Cli::try_parse_from(&argv)
                .map_err(|e| format!("host options after `--` are not valid: {e}"))?;
            if let Some(Command::Host(host)) = parsed.command
                && let Some(code) = &host.code
            {
                rustunion::pairing::normalize_code(code)
                    .map_err(|e| format!("--code after `--` is not valid: {e}"))?;
            }
            let command = autostart::enable(&host_args)?;
            println!("Autostart turned on. At Windows login this runs:\n  {command}");
            println!(
                "Change it in the app settings (`rustunion settings`) or with `rustunion autostart off`."
            );
            Ok(())
        }
    }
}

#[cfg(not(windows))]
fn run(_cli: Cli) -> Result<(), String> {
    Err(
        "rustunion runs on Windows only (capture uses Windows Graphics Capture and Media Foundation)"
            .into(),
    )
}
