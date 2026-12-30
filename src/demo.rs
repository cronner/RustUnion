//! An animated test window used to check capture, encoding and playback on one computer.
//!
//! The pattern is deliberately bandwidth-friendly (flat fills and sharp edges) so it also shows
//! H.264 artefacts and tearing clearly.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

/// Window title of the demo and the name to pass to `host --window`.
pub const DEMO_TITLE: &str = "RustUnion Demo";

/// Options for the demo window.
#[derive(Clone, Debug)]
pub struct DemoOptions {
    /// Initial inner width in physical pixels.
    pub width: u32,
    /// Initial inner height in physical pixels.
    pub height: u32,
    /// Animation frame rate.
    pub fps: u32,
}

impl Default for DemoOptions {
    fn default() -> Self {
        DemoOptions {
            width: 960,
            height: 540,
            fps: 30,
        }
    }
}

/// Opens the animated demo window on the calling thread and blocks until it is closed (Esc or
/// the close button).
pub fn run_demo(options: DemoOptions) -> Result<(), String> {
    if !(64..=4096).contains(&options.width) || !(64..=4096).contains(&options.height) {
        return Err(format!(
            "demo size {}x{} is outside 64..=4096",
            options.width, options.height
        ));
    }
    if !(1..=120).contains(&options.fps) {
        return Err(format!("demo fps {} is outside 1..=120", options.fps));
    }
    let event_loop = EventLoop::new().map_err(|e| format!("event loop: {e}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = DemoApp::new(options);
    event_loop
        .run_app(&mut app)
        .map_err(|e| format!("demo event loop: {e}"))?;
    if let Some(error) = app.error {
        return Err(error);
    }
    Ok(())
}

struct DemoApp {
    requested: (u32, u32),
    interval: Duration,
    window: Option<Arc<Window>>,
    context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    started: Instant,
    next_frame: Instant,
    frame_index: u64,
    error: Option<String>,
}

impl DemoApp {
    fn new(options: DemoOptions) -> Self {
        let now = Instant::now();
        DemoApp {
            requested: (options.width, options.height),
            interval: Duration::from_secs_f64(1.0 / f64::from(options.fps.max(1))),
            window: None,
            context: None,
            surface: None,
            started: now,
            next_frame: now,
            frame_index: 0,
            error: None,
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, message: String) {
        self.error = Some(message);
        event_loop.exit();
    }

    fn draw(&mut self) {
        let (Some(window), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let (Some(nw), Some(nh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        if let Err(e) = surface.resize(nw, nh) {
            self.error = Some(format!("demo surface resize: {e}"));
            return;
        }
        let mut buffer = match surface.buffer_mut() {
            Ok(buffer) => buffer,
            Err(e) => {
                self.error = Some(format!("demo buffer: {e}"));
                return;
            }
        };
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        draw_pattern(
            size.width,
            size.height,
            self.frame_index,
            elapsed_ms,
            &mut buffer,
        );
        if let Err(e) = buffer.present() {
            self.error = Some(format!("demo present: {e}"));
            return;
        }
        self.frame_index = self.frame_index.wrapping_add(1);
    }
}

fn triangle(position: u64, period: u64) -> u64 {
    let p = position % period.max(1);
    let half = period / 2;
    if p < half { p } else { period - p }
}

struct Canvas<'a> {
    buf: &'a mut [u32],
    win_w: u32,
    win_h: u32,
}

impl Canvas<'_> {
    fn fill_row(&mut self, y: u32, color: u32) {
        if y >= self.win_h {
            return;
        }
        let start = y as usize * self.win_w as usize;
        self.buf[start..start + self.win_w as usize].fill(color);
    }

    fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: u32) {
        let x0 = x.min(self.win_w);
        let y0 = y.min(self.win_h);
        let x1 = x.saturating_add(w).min(self.win_w);
        let y1 = y.saturating_add(h).min(self.win_h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for row in y0..y1 {
            let start = row as usize * self.win_w as usize + x0 as usize;
            let end = row as usize * self.win_w as usize + x1 as usize;
            self.buf[start..end].fill(color);
        }
    }
}

/// Draws one frame of the demo pattern. Pure function so it is easy to reason about.
fn draw_pattern(win_w: u32, win_h: u32, frame: u64, elapsed_ms: u64, buf: &mut [u32]) {
    let (w, h) = (u64::from(win_w), u64::from(win_h));
    let mut canvas = Canvas { buf, win_w, win_h };

    // Background: navy-to-teal rows, one sine per row is cheap and gives smooth motion.
    let phase = elapsed_ms as f32 / 1000.0;
    for y in 0..win_h {
        let fy = f32::from(y as u16) / win_h.max(1) as f32;
        let t = (fy * 3.0 + phase * 0.6).sin() * 0.5 + 0.5;
        let r = (18.0 + 20.0 * t) as u32;
        let g = (34.0 + 70.0 * t) as u32;
        let b = (70.0 + 105.0 * (1.0 - t)) as u32;
        let color = (r << 16) | (g << 8) | b;
        canvas.fill_row(y, color);
    }

    // Slow sweeping vertical stripe behind the foreground.
    let stripe_w = (w / 8).max(8) as u32;
    let stripe_x =
        (triangle(elapsed_ms / 12, 2000) * (w.saturating_sub(u64::from(stripe_w)))) / 1000;
    canvas.fill_rect(stripe_x as u32, 0, stripe_w, win_h, 0x00_2a_5a_8c);

    // Grid lines every eighth of the window.
    let grid_color = 0x00_6a_8a_aa;
    for i in 1..8u32 {
        let x = win_w * i / 8;
        canvas.fill_rect(x, 0, 2, win_h, grid_color);
        let y = win_h * i / 8;
        canvas.fill_rect(0, y, win_w, 2, grid_color);
    }

    // Top colour bars (75% bars, like a simple test card).
    let bars: [u32; 8] = [
        0x00_ff_ff_ff,
        0x00_ff_e0_00,
        0x00_00_e0_e0,
        0x00_00_c0_00,
        0x00_e0_00_e0,
        0x00_e0_00_00,
        0x00_00_00_e0,
        0x00_10_10_10,
    ];
    let bar_h = (win_h / 6).max(8);
    for (i, &color) in bars.iter().enumerate() {
        let x0 = win_w * i as u32 / bars.len() as u32;
        let x1 = win_w * (i as u32 + 1) / bars.len() as u32;
        canvas.fill_rect(x0, 0, x1.saturating_sub(x0), bar_h, color);
    }

    // Bouncing box with a smaller dark core, so motion and tearing are obvious.
    let box_size = ((w.min(h) * 16) / 100).max(24) as u32;
    let box_span_x = w.saturating_sub(u64::from(box_size)).max(1);
    let box_span_y = h.saturating_sub(u64::from(box_size)).max(1);
    let box_x = ((triangle(elapsed_ms, 3200) * box_span_x) / 1600) as u32;
    let box_y = ((triangle(elapsed_ms + 700, 2600) * box_span_y) / 1300) as u32;
    canvas.fill_rect(box_x, box_y, box_size, box_size, 0x00_ff_a0_20);
    let inset = (box_size / 4).max(4);
    canvas.fill_rect(
        box_x + inset,
        box_y + inset,
        box_size.saturating_sub(inset * 2),
        box_size.saturating_sub(inset * 2),
        0x00_20_10_08,
    );

    // Bottom strip: a progress bar that restarts every 4 seconds.
    let strip_h = (win_h / 18).max(12);
    let strip_y = win_h.saturating_sub(strip_h);
    canvas.fill_rect(0, strip_y, win_w, strip_h, 0x00_00_00_00);
    let progress = (elapsed_ms % 4000) * 1000 / 4000;
    let progress_w = ((w * progress) / 1000) as u32;
    canvas.fill_rect(
        0,
        strip_y + 2,
        progress_w,
        strip_h.saturating_sub(4),
        0x00_40_e0_60,
    );
    // Small blinking marker at the left edge, one toggle every 500 ms.
    if (elapsed_ms / 500).is_multiple_of(2) {
        let marker = strip_h.min(win_w);
        canvas.fill_rect(
            2,
            strip_y + 1,
            marker,
            strip_h.saturating_sub(2),
            0x00_ff_30_30,
        );
    }

    // Frame parity marker in the top-left corner (alternates white/black every frame).
    let corner = bar_h.min(win_w / 8).max(4);
    canvas.fill_rect(
        4,
        bar_h + 4,
        corner,
        corner,
        if frame.is_multiple_of(2) {
            0x00_ff_ff_ff
        } else {
            0x00_00_00_00
        },
    );
}

impl ApplicationHandler for DemoApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(DEMO_TITLE)
            .with_window_icon(crate::winutil::app_window_icon())
            .with_inner_size(PhysicalSize::new(self.requested.0, self.requested.1))
            .with_min_inner_size(PhysicalSize::new(160, 90));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(e) => {
                self.fail(event_loop, format!("could not create demo window: {e}"));
                return;
            }
        };
        let context = match Context::new(window.clone()) {
            Ok(context) => context,
            Err(e) => {
                self.fail(event_loop, format!("demo softbuffer context: {e}"));
                return;
            }
        };
        let surface = match Surface::new(&context, window.clone()) {
            Ok(surface) => surface,
            Err(e) => {
                self.fail(event_loop, format!("demo softbuffer surface: {e}"));
                return;
            }
        };
        self.window = Some(window);
        self.context = Some(context);
        self.surface = Some(surface);
        self.next_frame = Instant::now();
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                if self.error.is_some() {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if now >= self.next_frame {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            self.next_frame = now + self.interval;
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_bounces_between_zero_and_half_period() {
        assert_eq!(triangle(0, 100), 0);
        assert_eq!(triangle(25, 100), 25);
        assert_eq!(triangle(50, 100), 50);
        assert_eq!(triangle(75, 100), 25);
        assert_eq!(triangle(100, 100), 0);
    }

    #[test]
    fn pattern_fills_every_pixel_and_has_color_bars() {
        let (w, h) = (640u32, 360u32);
        let mut buf = vec![0u32; (w * h) as usize];
        draw_pattern(w, h, 0, 1234, &mut buf);
        // Top-left bar is white, second bar is yellow, and the bottom strip exists.
        assert_eq!(buf[10 * w as usize + 10], 0x00_ff_ff_ff);
        let bar_w = w / 8;
        assert_eq!(buf[10 * w as usize + (bar_w + 10) as usize], 0x00_ff_e0_00);
        let strip_y = h - (h / 18).max(12);
        assert_eq!(
            buf[strip_y as usize * w as usize + (w - 5) as usize],
            0x00_00_00_00
        );
    }

    #[test]
    fn pattern_is_deterministic_per_input() {
        let mut a = vec![0u32; 320 * 180];
        let mut b = vec![0u32; 320 * 180];
        draw_pattern(320, 180, 5, 1500, &mut a);
        draw_pattern(320, 180, 5, 1500, &mut b);
        assert_eq!(a, b);
        draw_pattern(320, 180, 6, 1533, &mut b);
        assert_ne!(a, b);
    }
}
