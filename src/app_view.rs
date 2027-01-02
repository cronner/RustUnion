//! Layout and painting for the RustUnion app window.
//!
//! [`targets`] is the single source of geometry for clickable elements: the window procedure
//! uses it for hit testing and keyboard focus, and [`paint`] uses the same rectangles, so the
//! drawn controls and the click areas cannot drift apart.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{HDC, IntersectClipRect, RestoreDC, SaveDC};
use windows::core::{PCWSTR, w};

use crate::app_ui::{
    AppState, DeskRole, Focus, HostPhase, LogModal, Page, SettingsTab, Target, ToggleId,
    UpdatePhase, VISIBLE_SOURCE_ROWS, desk_status_summary, remote_status_summary,
};
use crate::approval::PendingApproval;
use crate::desk::{Edge, boxes_bounds, desk_diagram, nearest_edge};
use crate::displays::fit_layout;
use crate::host::SourceKind;
use crate::settings::{BITRATE_CHOICES, FPS_CHOICES, MAX_SIZE_CHOICES, QualityPreset};
use crate::textfield::{FieldId, TextField};
use crate::uikit::{
    ACCENT, ACCENT_HOVER, ACCENT_PRESSED, BG, BUTTON_BG, BUTTON_BG_HOVER, BUTTON_BG_PRESSED,
    BUTTON_BORDER, BUTTON_BORDER_HOVER, CARD_BG, CARD_BG_HOVER, CARD_BORDER, CARD_BORDER_HOVER,
    DANGER_BG, DANGER_BG_HOVER, DANGER_BORDER, DT_CENTERED, DT_SINGLE, DT_WRAP, ERROR, INPUT_BG,
    INPUT_BORDER, Layout, ON_ACCENT, ROW_HOVER, ROW_SELECTED, SEGMENT_BG, SEGMENT_HOVER,
    SEGMENT_TEXT, SELECTION_BG, SEPARATOR, SIDEBAR_ACTIVE, SIDEBAR_BG, SIDEBAR_HOVER, SUCCESS,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, draw_line, draw_switch, draw_text, fill_ellipse,
    fill_polygon, fill_rect, fill_round, fill_round_border, rgb, stroke_round, text_width,
};

const SEGOE: PCWSTR = w!("Segoe UI");
const CONSOLAS: PCWSTR = w!("Consolas");
const DT_FIELD: u32 = windows::Win32::Graphics::Gdi::DT_LEFT.0
    | windows::Win32::Graphics::Gdi::DT_SINGLELINE.0
    | windows::Win32::Graphics::Gdi::DT_VCENTER.0
    | windows::Win32::Graphics::Gdi::DT_NOPREFIX.0;
const MUTED_DOT: windows::Win32::Foundation::COLORREF = rgb(100, 116, 139);

// ───────────────────────────── geometry ─────────────────────────────

fn nav_rect(l: Layout, page: Page) -> RECT {
    let y = match page {
        Page::Share => 104,
        Page::Connect => 150,
        Page::Displays => 196,
        Page::ShareInput => 274,
        Page::UseInput => 320,
        Page::Settings => 390,
    };
    l.rect((12, y, 176, 42))
}

fn share_button_rect(l: Layout) -> RECT {
    l.rect((776, 122, 136, 36))
}

fn refresh_rect(l: Layout) -> RECT {
    l.rect((502, 193, 74, 26))
}

pub(crate) fn source_list_rect(l: Layout) -> RECT {
    l.rect((228, 224, 348, 336))
}

fn source_row_rect(l: Layout, visible_row: usize) -> RECT {
    l.rect((233, 230 + visible_row as i32 * 46, 338, 44))
}

fn copy_code_rect(l: Layout) -> RECT {
    l.rect((878, 264, 32, 32))
}

fn copy_address_rect(l: Layout) -> RECT {
    l.rect((878, 340, 32, 32))
}

fn share_code_refresh_rect(l: Layout) -> RECT {
    l.rect((806, 232, 108, 24))
}

fn desk_code_refresh_rect(l: Layout) -> RECT {
    l.rect((806, 458, 108, 26))
}

fn settings_tab_rect(l: Layout, index: usize) -> RECT {
    l.rect((228 + index as i32 * 208, 56, 200, 30))
}

fn settings_mouse_card(l: Layout) -> RECT {
    l.rect((228, 96, 704, 236))
}

fn address_field_rect(l: Layout) -> RECT {
    l.rect((246, 132, 296, 40))
}

fn connect_find_button_rect(l: Layout) -> RECT {
    l.rect((550, 132, 72, 40))
}

fn code_field_rect(l: Layout) -> RECT {
    l.rect((246, 204, 380, 40))
}

fn connect_fullscreen_rect(l: Layout) -> RECT {
    l.rect((246, 252, 262, 38))
}

fn connect_button_rect(l: Layout) -> RECT {
    l.rect((782, 252, 132, 38))
}

fn display_button_rect(l: Layout) -> RECT {
    l.rect((752, 438, 160, 38))
}

fn settings_row_rect(l: Layout, row: i32) -> RECT {
    // Row 0 is the port field; rows 1..=5 are the toggle rows.
    l.rect((240, 190 + (row - 1) * 46, 324, 44))
}

fn autostart_row_rect(l: Layout) -> RECT {
    l.rect((240, 466, 324, 42))
}

fn desk_autostart_row_rect(l: Layout) -> RECT {
    l.rect((240, 514, 324, 42))
}

fn viewer_row_rect(l: Layout, row: i32) -> RECT {
    l.rect((604, 420 + row * 41, 312, 39))
}

fn adaptive_row_rect(l: Layout) -> RECT {
    l.rect((604, 320, 312, 42))
}

fn port_field_rect(l: Layout) -> RECT {
    l.rect((468, 150, 88, 30))
}

fn preset_button_rect(l: Layout, index: usize) -> RECT {
    l.rect((604 + index as i32 * 64, 132, 58, 26))
}

fn fps_segment_rect(l: Layout, index: usize) -> RECT {
    l.rect((604 + index as i32 * 79, 182, 73, 28))
}

fn bitrate_segment_rect(l: Layout, index: usize) -> RECT {
    l.rect((604 + index as i32 * 63, 234, 57, 28))
}

fn max_size_segment_rect(l: Layout, index: usize) -> RECT {
    l.rect((604 + index as i32 * 79, 286, 73, 28))
}

fn recent_card(l: Layout) -> RECT {
    l.rect((228, 360, 704, 224))
}

fn recent_row_rect(l: Layout, index: usize) -> RECT {
    l.rect((244, 390 + index as i32 * 23, 572, 22))
}

fn recent_wake_rect(l: Layout, index: usize) -> RECT {
    l.rect((824, 390 + index as i32 * 23, 84, 22))
}

/// Number of log lines visible in the log modal.
pub(crate) const LOG_MODAL_LINES: usize = 26;

fn modal_card(l: Layout) -> RECT {
    l.rect((228, 84, 704, 504))
}

fn modal_close_rect(l: Layout) -> RECT {
    l.rect((828, 538, 84, 34))
}

fn modal_copy_rect(l: Layout) -> RECT {
    l.rect((248, 538, 110, 34))
}

fn modal_clear_rect(l: Layout) -> RECT {
    l.rect((366, 538, 110, 34))
}

fn tools_updates_card(l: Layout) -> RECT {
    l.rect((228, 96, 344, 352))
}

fn tools_diag_card(l: Layout) -> RECT {
    l.rect((588, 96, 344, 352))
}

fn check_updates_button_rect(l: Layout) -> RECT {
    l.rect((244, 236, 150, 34))
}

fn open_download_button_rect(l: Layout) -> RECT {
    l.rect((402, 236, 154, 34))
}

fn restart_admin_button_rect(l: Layout) -> RECT {
    l.rect((244, 380, 216, 34))
}

fn run_selftest_button_rect(l: Layout) -> RECT {
    l.rect((604, 210, 132, 34))
}

fn view_log_button_rect(l: Layout) -> RECT {
    l.rect((748, 210, 120, 34))
}

fn copy_log_button_rect(l: Layout) -> RECT {
    l.rect((604, 330, 110, 34))
}

fn clear_log_button_rect(l: Layout) -> RECT {
    l.rect((722, 330, 110, 34))
}

const DESK_EDGE_CHOICES: [(&str, Edge); 4] = [
    ("Left", Edge::Left),
    ("Right", Edge::Right),
    ("Top", Edge::Top),
    ("Bottom", Edge::Bottom),
];

fn desk_share_card(l: Layout) -> RECT {
    l.rect((228, 96, 704, 478))
}

fn desk_connect_card(l: Layout) -> RECT {
    l.rect((228, 96, 704, 250))
}

/// Screen layout diagram on the Share input page: this PC's screens and the Other PC screen.
const DESK_DIAGRAM: (i32, i32, i32, i32) = (246, 152, 668, 194);
/// Margin between the diagram panel and the screens inside it.
const DESK_DIAGRAM_PAD: i32 = 18;

fn desk_edge_rect(l: Layout, index: usize) -> RECT {
    l.rect((246 + index as i32 * 92, 374, 84, 32))
}

fn desk_share_button_rect(l: Layout) -> RECT {
    l.rect((778, 414, 136, 36))
}

fn desk_allow_row_rect(l: Layout) -> RECT {
    l.rect((240, 492, 668, 46))
}

fn desk_address_field_rect(l: Layout) -> RECT {
    l.rect((246, 196, 204, 40))
}

fn desk_find_button_rect(l: Layout) -> RECT {
    l.rect((456, 196, 72, 40))
}

fn desk_code_field_rect(l: Layout) -> RECT {
    l.rect((542, 196, 240, 40))
}

fn desk_connect_button_rect(l: Layout) -> RECT {
    l.rect((798, 196, 116, 40))
}

/// Modal prompt for an incoming connection that waits for the user's approval.
const APPROVAL_CARD: (i32, i32, i32, i32) = (256, 182, 448, 270);

fn approval_card(l: Layout) -> RECT {
    l.rect(APPROVAL_CARD)
}

fn approval_deny_rect(l: Layout) -> RECT {
    l.rect((288, 392, 180, 40))
}

fn approval_approve_rect(l: Layout) -> RECT {
    l.rect((492, 392, 180, 40))
}

fn desk_settings_row_rect(l: Layout) -> RECT {
    l.rect((240, 170, 676, 50))
}

fn desk_audio_row_rect(l: Layout) -> RECT {
    l.rect((240, 222, 676, 50))
}

fn display_tiles(state: &AppState, l: Layout) -> Vec<RECT> {
    if state.displays.is_empty() {
        return Vec::new();
    }
    let monitors: Vec<(i32, i32, i32, i32)> = state
        .displays
        .iter()
        .map(|display| (display.x, display.y, display.width, display.height))
        .collect();
    fit_layout(
        (l.px(228), l.px(96), l.px(704), l.px(336)),
        &monitors,
        l.px(30),
    )
    .into_iter()
    .map(|(x, y, w, h)| RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    })
    .collect()
}

/// Fitted physical rectangles of this PC's screens and the Other PC screen for `edge`.
fn desk_diagram_px(state: &AppState, l: Layout, edge: Edge) -> (Vec<RECT>, RECT) {
    let screens: Vec<(i32, i32, i32, i32)> = state
        .displays
        .iter()
        .map(|display| (display.x, display.y, display.width, display.height))
        .collect();
    let diagram = desk_diagram(DESK_DIAGRAM, &screens, edge, DESK_DIAGRAM_PAD);
    let tiles = diagram
        .screens
        .into_iter()
        .map(|tile| l.rect(tile))
        .collect();
    (tiles, l.rect(diagram.other))
}

/// A rectangle as `(left, top, width, height)`.
fn rect_tuple(rect: RECT) -> (i32, i32, i32, i32) {
    (
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    )
}

/// A bar `thickness` pixels thick along `edge` of `rect`, inside the rectangle.
fn edge_bar(rect: RECT, edge: Edge, thickness: i32) -> RECT {
    match edge {
        Edge::Left => RECT {
            left: rect.left,
            top: rect.top,
            right: rect.left + thickness,
            bottom: rect.bottom,
        },
        Edge::Right => RECT {
            left: rect.right - thickness,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        },
        Edge::Top => RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.top + thickness,
        },
        Edge::Bottom => RECT {
            left: rect.left,
            top: rect.bottom - thickness,
            right: rect.right,
            bottom: rect.bottom,
        },
    }
}

/// The Other PC screen in the diagram: follows the pointer while it is dragged, otherwise it
/// sits beside this PC at the chosen edge.
pub(crate) fn desk_other_rect(state: &AppState, l: Layout) -> RECT {
    if let Some(drag) = &state.desk_drag {
        let (_, tile) = desk_diagram_px(state, l, drag.origin);
        let width = tile.right - tile.left;
        let height = tile.bottom - tile.top;
        let panel = l.rect(DESK_DIAGRAM);
        let left =
            (drag.pointer.0 - drag.grab.0).clamp(panel.left, (panel.right - width).max(panel.left));
        let top =
            (drag.pointer.1 - drag.grab.1).clamp(panel.top, (panel.bottom - height).max(panel.top));
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    } else {
        desk_diagram_px(state, l, state.desk.edge).1
    }
}

/// The edge the dragged Other PC screen snaps to for a pointer at `pointer` in client pixels,
/// or `None` when no drag is in progress. This PC's screens stay in the layout they had when
/// the drag began, so the snap side does not move under the pointer; `from` is the center of
/// the Other PC screen at its resting place in that same layout.
pub(crate) fn desk_drag_candidate(state: &AppState, pointer: (i32, i32)) -> Option<Edge> {
    let drag = state.desk_drag?;
    let l = Layout::new(state.dpi);
    let (tiles, resting) = desk_diagram_px(state, l, drag.origin);
    let mut boxes = tiles.iter().map(|tile| rect_tuple(*tile));
    let bounds = match boxes.next() {
        Some((x0, y0, w0, h0)) => {
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (x0, y0, x0 + w0, y0 + h0);
            for (x, y, w, h) in boxes {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
            }
            (min_x, min_y, (max_x - min_x).max(0), (max_y - min_y).max(0))
        }
        None => (0, 0, 0, 0),
    };
    let from = (
        (resting.left + resting.right) / 2,
        (resting.top + resting.bottom) / 2,
    );
    Some(nearest_edge(bounds, from, pointer))
}

const MAX_TARGETS: usize = 64;

/// Fixed-capacity list of clickable rectangles, built on the stack without a heap allocation.
pub(crate) struct Targets {
    items: [(RECT, Target); MAX_TARGETS],
    len: usize,
}

impl Targets {
    fn new() -> Self {
        Targets {
            items: [(
                RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                Target::CloseModal,
            ); MAX_TARGETS],
            len: 0,
        }
    }

    fn push(&mut self, item: (RECT, Target)) {
        let slot = self
            .items
            .get_mut(self.len)
            .expect("too many clickable targets");
        *slot = item;
        self.len += 1;
    }
}

impl std::ops::Deref for Targets {
    type Target = [(RECT, Target)];

    fn deref(&self) -> &Self::Target {
        &self.items[..self.len]
    }
}

impl IntoIterator for Targets {
    type Item = (RECT, Target);
    type IntoIter = std::iter::Take<std::array::IntoIter<(RECT, Target), MAX_TARGETS>>;

    fn into_iter(self) -> Self::IntoIter {
        let len = self.len;
        self.items.into_iter().take(len)
    }
}

/// All clickable rectangles on the current page, in paint order.
pub(crate) fn targets(state: &AppState) -> Targets {
    let l = Layout::new(state.dpi);
    // The approval prompt is modal: while it is open nothing else on the page can be clicked.
    if state.pending_approval.is_some() {
        let mut out = Targets::new();
        out.push((approval_approve_rect(l), Target::ApprovalApprove));
        out.push((approval_deny_rect(l), Target::ApprovalDeny));
        return out;
    }
    // The log and self-test modals cover the page until they are closed.
    if state.log_modal.is_some() {
        let mut out = Targets::new();
        out.push((modal_close_rect(l), Target::CloseModal));
        out.push((modal_copy_rect(l), Target::CopyLog));
        out.push((modal_clear_rect(l), Target::ClearLog));
        return out;
    }
    if state.diag_modal.is_some() {
        let mut out = Targets::new();
        out.push((modal_close_rect(l), Target::CloseModal));
        return out;
    }
    let mut out = Targets::new();
    for page in Page::ALL {
        out.push((nav_rect(l, page), Target::Nav(page)));
    }
    match state.page {
        Page::Share => {
            out.push((share_button_rect(l), Target::StartStopSharing));
            out.push((refresh_rect(l), Target::RefreshSources));
            let (start, count) = state.visible_source_range();
            for row in 0..count {
                out.push((source_row_rect(l, row), Target::SourceRow(start + row)));
            }
            out.push((copy_code_rect(l), Target::CopyCode));
            out.push((share_code_refresh_rect(l), Target::RefreshCode));
            out.push((copy_address_rect(l), Target::CopyAddress));
        }
        Page::Connect => {
            out.push((address_field_rect(l), Target::Field(FieldId::Address)));
            out.push((connect_find_button_rect(l), Target::FindStreamHost));
            out.push((code_field_rect(l), Target::Field(FieldId::Code)));
            out.push((
                connect_fullscreen_rect(l),
                Target::Toggle(ToggleId::ViewerFullscreen),
            ));
            out.push((connect_button_rect(l), Target::Connect));
            for (row, index) in crate::app_ui::recent_indices(state, false)
                .into_iter()
                .enumerate()
            {
                out.push((recent_row_rect(l, row), Target::RecentPc(index)));
                out.push((recent_wake_rect(l, row), Target::WakeRecent(index)));
            }
        }
        Page::ShareInput => {
            for index in 0..DESK_EDGE_CHOICES.len() {
                out.push((desk_edge_rect(l, index), Target::SegmentDeskEdge(index)));
            }
            out.push((desk_other_rect(state, l), Target::DeskOtherScreen));
            out.push((desk_share_button_rect(l), Target::DeskShareToggle));
            out.push((desk_code_refresh_rect(l), Target::RefreshCode));
            out.push((
                desk_allow_row_rect(l),
                Target::Toggle(ToggleId::DeskAllowLan),
            ));
        }
        Page::UseInput => {
            out.push((
                desk_address_field_rect(l),
                Target::Field(FieldId::DeskAddress),
            ));
            out.push((desk_find_button_rect(l), Target::FindDeskHost));
            out.push((desk_code_field_rect(l), Target::Field(FieldId::DeskCode)));
            out.push((desk_connect_button_rect(l), Target::DeskConnectToggle));
            for (row, index) in crate::app_ui::recent_indices(state, true)
                .into_iter()
                .enumerate()
            {
                out.push((recent_row_rect(l, row), Target::RecentPc(index)));
                out.push((recent_wake_rect(l, row), Target::WakeRecent(index)));
            }
        }
        Page::Displays => {
            for (index, rect) in display_tiles(state, l).into_iter().enumerate() {
                out.push((rect, Target::DisplayTile(index)));
            }
            out.push((display_button_rect(l), Target::DisplayShareButton));
        }
        Page::Settings => {
            for index in 0..SettingsTab::ALL.len() {
                out.push((settings_tab_rect(l, index), Target::SettingsTab(index)));
            }
            match state.settings_tab {
                SettingsTab::RemoteDesktop => {
                    out.push((port_field_rect(l), Target::Field(FieldId::Port)));
                    let row_toggles = [
                        ToggleId::AllowLan,
                        ToggleId::RemoteInput,
                        ToggleId::ShowCursor,
                        ToggleId::SoftwareEncoder,
                        ToggleId::Encryption,
                    ];
                    for (index, toggle) in row_toggles.iter().enumerate() {
                        out.push((
                            settings_row_rect(l, 1 + index as i32),
                            Target::Toggle(*toggle),
                        ));
                    }
                    out.push((autostart_row_rect(l), Target::Toggle(ToggleId::Autostart)));
                    out.push((
                        desk_autostart_row_rect(l),
                        Target::Toggle(ToggleId::DeskAutostart),
                    ));
                    for index in 0..QualityPreset::ALL.len() {
                        out.push((preset_button_rect(l, index), Target::SegmentPreset(index)));
                    }
                    for index in 0..FPS_CHOICES.len() {
                        out.push((fps_segment_rect(l, index), Target::SegmentFps(index)));
                    }
                    for index in 0..BITRATE_CHOICES.len() {
                        out.push((
                            bitrate_segment_rect(l, index),
                            Target::SegmentBitrate(index),
                        ));
                    }
                    for index in 0..MAX_SIZE_CHOICES.len() {
                        out.push((
                            max_size_segment_rect(l, index),
                            Target::SegmentMaxSize(index),
                        ));
                    }
                    out.push((
                        viewer_row_rect(l, 0),
                        Target::Toggle(ToggleId::ViewerFullscreen),
                    ));
                    out.push((
                        viewer_row_rect(l, 1),
                        Target::Toggle(ToggleId::SoftwareDecoder),
                    ));
                    out.push((viewer_row_rect(l, 2), Target::Toggle(ToggleId::Audio)));
                    out.push((viewer_row_rect(l, 3), Target::Toggle(ToggleId::Clipboard)));
                    out.push((adaptive_row_rect(l), Target::Toggle(ToggleId::Adaptive)));
                }
                SettingsTab::MouseKeyboard => {
                    out.push((
                        desk_settings_row_rect(l),
                        Target::Toggle(ToggleId::DeskAllowLan),
                    ));
                    out.push((desk_audio_row_rect(l), Target::Toggle(ToggleId::DeskAudio)));
                }
                SettingsTab::Tools => {
                    out.push((check_updates_button_rect(l), Target::CheckUpdates));
                    if let UpdatePhase::Done(crate::update_check::UpdateStatus::Newer { .. }) =
                        state.update_snapshot().phase
                    {
                        out.push((open_download_button_rect(l), Target::OpenDownload));
                    }
                    out.push((run_selftest_button_rect(l), Target::RunSelfTest));
                    out.push((view_log_button_rect(l), Target::ViewLog));
                    out.push((copy_log_button_rect(l), Target::CopyLog));
                    out.push((clear_log_button_rect(l), Target::ClearLog));
                    if !state.elevated {
                        out.push((restart_admin_button_rect(l), Target::RestartAdmin));
                    }
                }
            }
        }
    }
    out
}

// ───────────────────────────── text fields ─────────────────────────────

fn field_face(id: FieldId) -> PCWSTR {
    if matches!(id, FieldId::Code | FieldId::DeskCode) {
        CONSOLAS
    } else {
        SEGOE
    }
}

/// Width of field text in physical pixels at the field font.
pub(crate) fn measure_field_text(hdc: HDC, layout: Layout, id: FieldId, text: &str) -> i32 {
    text_width(hdc, layout, text, 13, 400, field_face(id))
}

/// Horizontal scroll (physical pixels) that keeps the caret visible while `focused`, or the
/// stored scroll when not focused. Clamped so the text never scrolls past its ends.
pub(crate) fn field_scroll_px(
    hdc: HDC,
    layout: Layout,
    field: &TextField,
    id: FieldId,
    rect: RECT,
    focused: bool,
) -> i32 {
    let origin = rect.left + layout.px(12);
    let avail = ((rect.right - layout.px(12)) - origin).max(1);
    let total = measure_field_text(hdc, layout, id, &field.text());
    let max_scroll = (total - avail).max(0);
    if !focused {
        return field.scroll.clamp(0, max_scroll.max(0));
    }
    let caret_x = measure_field_text(hdc, layout, id, &field.prefix(field.caret()));
    let mut scroll = field.scroll;
    if caret_x - scroll > avail - layout.px(2) {
        scroll = caret_x - (avail - layout.px(2));
    }
    if caret_x - scroll < 0 {
        scroll = caret_x;
    }
    scroll.clamp(0, max_scroll.max(0))
}

fn paint_field(
    hdc: HDC,
    state: &AppState,
    l: Layout,
    id: FieldId,
    rect: RECT,
    placeholder: &str,
    invalid: bool,
) {
    let focused = state.focus == Focus::Field(id);
    let border = if invalid {
        ERROR
    } else if focused {
        ACCENT
    } else {
        INPUT_BORDER
    };
    let border_width = if focused || invalid {
        l.px(2).max(1)
    } else {
        l.px(1).max(1)
    };
    fill_round_border(hdc, rect, l.px(8), INPUT_BG, border, border_width);
    let field = state.field(id);
    let face = field_face(id);
    let text = field.text();
    let inner_left = rect.left + l.px(12);
    let inner_right = rect.right - l.px(12);
    let scroll = field_scroll_px(hdc, l, field, id, rect, focused);
    // SAFETY: `hdc` is a live device context; the clip and text state are restored with
    // RestoreDC before returning.
    let saved = unsafe { SaveDC(hdc) };
    // SAFETY: `hdc` is a live device context and the coordinates are plain integers.
    unsafe {
        let _ = IntersectClipRect(
            hdc,
            inner_left,
            rect.top + l.px(4),
            inner_right,
            rect.bottom - l.px(4),
        );
    }
    if text.is_empty() {
        draw_text(
            hdc,
            l,
            placeholder,
            13,
            400,
            face,
            TEXT_MUTED,
            RECT {
                left: inner_left,
                top: rect.top,
                right: inner_right,
                bottom: rect.bottom,
            },
            DT_SINGLE,
        );
    } else {
        if let Some((start, end)) = field.selection() {
            let x0 = inner_left + measure_field_text(hdc, l, id, &field.prefix(start)) - scroll;
            let x1 = inner_left + measure_field_text(hdc, l, id, &field.prefix(end)) - scroll;
            let selection = RECT {
                left: x0.max(inner_left),
                top: rect.top + l.px(8),
                right: x1.min(inner_right),
                bottom: rect.bottom - l.px(8),
            };
            if selection.right > selection.left {
                fill_rect(hdc, selection, SELECTION_BG);
            }
        }
        let total = measure_field_text(hdc, l, id, &text);
        let text_rect = RECT {
            left: inner_left - scroll,
            top: rect.top,
            right: inner_left - scroll + total.max(1) + l.px(2),
            bottom: rect.bottom,
        };
        draw_text(
            hdc,
            l,
            &text,
            13,
            400,
            face,
            TEXT_PRIMARY,
            text_rect,
            DT_FIELD,
        );
        if focused && state.window_active && state.caret_blink_on {
            let caret_x =
                inner_left + measure_field_text(hdc, l, id, &field.prefix(field.caret())) - scroll;
            fill_rect(
                hdc,
                RECT {
                    left: caret_x,
                    top: rect.top + l.px(9),
                    right: caret_x + l.px(2).max(1),
                    bottom: rect.bottom - l.px(9),
                },
                ACCENT,
            );
        }
    }
    // SAFETY: `saved` came from SaveDC on the same live device context above.
    unsafe {
        let _ = RestoreDC(hdc, saved);
    }
}

// ───────────────────────────── icons ─────────────────────────────

// Icons are drawn in a square box with physical top-left `(x, y)` and physical side `size`.
// Shapes are authored on an 18 × 18 grid and scaled into the box.
fn icon_x(x: i32, size: i32, logical: i32) -> i32 {
    x + (logical * size + 9) / 18
}

fn icon_rect(x: i32, y: i32, size: i32, a: i32, b: i32, c: i32, d: i32) -> RECT {
    RECT {
        left: icon_x(x, size, a),
        top: icon_x(y, size, b),
        right: icon_x(x, size, a + c),
        bottom: icon_x(y, size, b + d),
    }
}

fn icon_stroke(size: i32) -> i32 {
    (size / 9).max(1)
}

fn icon_monitor(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    stroke_round(
        hdc,
        icon_rect(x, y, size, 1, 2, 16, 11),
        size / 9,
        color,
        icon_stroke(size),
    );
    fill_rect(hdc, icon_rect(x, y, size, 8, 13, 2, 3), color);
    fill_round(hdc, icon_rect(x, y, size, 4, 15, 10, 2), size / 18, color);
}

fn icon_window(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    stroke_round(
        hdc,
        icon_rect(x, y, size, 1, 2, 16, 14),
        size / 9,
        color,
        icon_stroke(size),
    );
    fill_rect(hdc, icon_rect(x, y, size, 3, 6, 12, 1), color);
}

fn icon_arrow(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    let pts = |a: i32, b: i32| (icon_x(x, size, a), icon_x(y, size, b));
    let (x0, y0) = pts(2, 9);
    let (x1, y1) = pts(16, 9);
    draw_line(hdc, x0, y0, x1, y1, color, width);
    let (ax0, ay0) = pts(11, 4);
    let (ax1, ay1) = pts(11, 14);
    let (tip_x, tip_y) = pts(16, 9);
    draw_line(hdc, ax0, ay0, tip_x, tip_y, color, width);
    draw_line(hdc, ax1, ay1, tip_x, tip_y, color, width);
}

fn icon_layout(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    stroke_round(
        hdc,
        icon_rect(x, y, size, 0, 3, 8, 11),
        size / 9,
        color,
        width,
    );
    stroke_round(
        hdc,
        icon_rect(x, y, size, 10, 6, 8, 9),
        size / 9,
        color,
        width,
    );
}

fn icon_keyboard(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    stroke_round(
        hdc,
        icon_rect(x, y, size, 1, 4, 16, 10),
        size / 9,
        color,
        width,
    );
    for (col, row) in [(4, 8), (8, 8), (12, 8), (4, 11), (12, 11)] {
        fill_ellipse(hdc, icon_rect(x, y, size, col, row, 2, 2), color);
    }
    fill_rect(hdc, icon_rect(x, y, size, 7, 11, 4, 2), color);
}

fn icon_mouse(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    stroke_round(
        hdc,
        icon_rect(x, y, size, 4, 1, 9, 15),
        size / 4,
        color,
        width,
    );
    let (x0, y0) = (icon_x(x, size, 5), icon_x(y, size, 6));
    let (x1, y1) = (icon_x(x, size, 12), icon_x(y, size, 6));
    draw_line(hdc, x0, y0, x1, y1, color, width);
    fill_rect(hdc, icon_rect(x, y, size, 8, 3, 2, 3), color);
}

fn icon_sliders(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    for line_y in [4, 9, 14] {
        let (x0, y0) = (icon_x(x, size, 2), icon_x(y, size, line_y));
        let (x1, y1) = (icon_x(x, size, 16), icon_x(y, size, line_y));
        draw_line(hdc, x0, y0, x1, y1, color, width);
    }
    fill_ellipse(hdc, icon_rect(x, y, size, 8, 1, 6, 6), color);
    fill_ellipse(hdc, icon_rect(x, y, size, 2, 6, 6, 6), color);
    fill_ellipse(hdc, icon_rect(x, y, size, 10, 11, 6, 6), color);
}

fn icon_play(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let points = [
        POINT {
            x: icon_x(x, size, 5),
            y: icon_x(y, size, 2),
        },
        POINT {
            x: icon_x(x, size, 15),
            y: icon_x(y, size, 9),
        },
        POINT {
            x: icon_x(x, size, 5),
            y: icon_x(y, size, 16),
        },
    ];
    fill_polygon(hdc, &points, color);
}

fn icon_copy(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    stroke_round(
        hdc,
        icon_rect(x, y, size, 2, 2, 8, 10),
        size / 9,
        color,
        width,
    );
    stroke_round(
        hdc,
        icon_rect(x, y, size, 7, 6, 9, 10),
        size / 9,
        color,
        width,
    );
}

fn icon_check(hdc: HDC, x: i32, y: i32, size: i32, color: windows::Win32::Foundation::COLORREF) {
    let width = icon_stroke(size);
    let (x0, y0) = (icon_x(x, size, 4), icon_x(y, size, 9));
    let (x1, y1) = (icon_x(x, size, 7), icon_x(y, size, 13));
    let (x2, y2) = (icon_x(x, size, 14), icon_x(y, size, 5));
    draw_line(hdc, x0, y0, x1, y1, color, width);
    draw_line(hdc, x1, y1, x2, y2, color, width);
}

fn page_icon(
    hdc: HDC,
    page: Page,
    x: i32,
    y: i32,
    size: i32,
    color: windows::Win32::Foundation::COLORREF,
) {
    match page {
        Page::Share => icon_monitor(hdc, x, y, size, color),
        Page::Connect => icon_arrow(hdc, x, y, size, color),
        Page::Displays => icon_layout(hdc, x, y, size, color),
        Page::ShareInput => icon_keyboard(hdc, x, y, size, color),
        Page::UseInput => icon_mouse(hdc, x, y, size, color),
        Page::Settings => icon_sliders(hdc, x, y, size, color),
    }
}

// ───────────────────────────── controls ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

#[allow(clippy::too_many_arguments)]
type IconFn = fn(HDC, i32, i32, i32, windows::Win32::Foundation::COLORREF);

/// Fill, border and text colors for a button in the given state.
fn button_colors(
    kind: ButtonKind,
    hover: bool,
    pressed: bool,
) -> (
    windows::Win32::Foundation::COLORREF,
    windows::Win32::Foundation::COLORREF,
    windows::Win32::Foundation::COLORREF,
) {
    match kind {
        ButtonKind::Primary => (
            if pressed {
                ACCENT_PRESSED
            } else if hover {
                ACCENT_HOVER
            } else {
                ACCENT
            },
            if pressed {
                ACCENT_PRESSED
            } else if hover {
                ACCENT_HOVER
            } else {
                ACCENT
            },
            ON_ACCENT,
        ),
        ButtonKind::Secondary => (
            if pressed {
                BUTTON_BG_PRESSED
            } else if hover {
                BUTTON_BG_HOVER
            } else {
                BUTTON_BG
            },
            if hover {
                BUTTON_BORDER_HOVER
            } else {
                BUTTON_BORDER
            },
            TEXT_PRIMARY,
        ),
        ButtonKind::Danger => (
            if pressed {
                DANGER_BG
            } else if hover {
                DANGER_BG_HOVER
            } else {
                DANGER_BG
            },
            if hover { ERROR } else { DANGER_BORDER },
            rgb(254, 202, 202),
        ),
        ButtonKind::Ghost => (
            if pressed {
                BUTTON_BG_PRESSED
            } else if hover {
                SIDEBAR_HOVER
            } else {
                CARD_BG
            },
            CARD_BG,
            if hover { TEXT_PRIMARY } else { TEXT_SECONDARY },
        ),
    }
}

fn paint_button(
    hdc: HDC,
    l: Layout,
    rect: RECT,
    label: &str,
    kind: ButtonKind,
    hover: bool,
    pressed: bool,
) {
    let (fill, border, text_color) = button_colors(kind, hover, pressed);
    if kind == ButtonKind::Ghost && !hover && !pressed {
        // Blend into the card it sits on; no filled background needed.
        draw_text(hdc, l, label, 12, 500, SEGOE, text_color, rect, DT_CENTERED);
        return;
    }
    fill_round_border(hdc, rect, l.px(8), fill, border, l.px(1).max(1));
    draw_text(hdc, l, label, 13, 600, SEGOE, text_color, rect, DT_CENTERED);
}

/// Paints a normal action button with hover, press and focus ring.
fn paint_action_button(
    hdc: HDC,
    state: &AppState,
    l: Layout,
    rect: RECT,
    label: &str,
    target: Target,
    kind: ButtonKind,
) {
    let hover = state.hot == Some(target);
    let pressed = hover && state.pressed == Some(target);
    paint_button(hdc, l, rect, label, kind, hover, pressed);
    paint_focus_ring(hdc, l, state, target, rect, l.px(8));
}

/// Paints a button with a small icon and its label centered together as one group.
#[allow(clippy::too_many_arguments)]
fn paint_button_with_icon(
    hdc: HDC,
    l: Layout,
    rect: RECT,
    label: &str,
    kind: ButtonKind,
    hover: bool,
    pressed: bool,
    draw_icon: IconFn,
) {
    let (fill, border, text_color) = button_colors(kind, hover, pressed);
    fill_round_border(hdc, rect, l.px(8), fill, border, l.px(1).max(1));
    let text_w = text_width(hdc, l, label, 13, 600, SEGOE);
    let icon_size = l.px(15);
    let gap = l.px(8);
    let total = icon_size + gap + text_w;
    let start = rect.left + ((rect.right - rect.left) - total) / 2;
    let icon_y = (rect.top + rect.bottom) / 2 - icon_size / 2;
    draw_icon(hdc, start, icon_y, icon_size, text_color);
    let text_rect = RECT {
        left: start + icon_size + gap,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    draw_text(
        hdc, l, label, 13, 600, SEGOE, text_color, text_rect, DT_SINGLE,
    );
}

fn paint_focus_ring(
    hdc: HDC,
    l: Layout,
    state: &AppState,
    target: Target,
    rect: RECT,
    radius: i32,
) {
    if state.show_focus_ring && state.focus == Focus::Target(target) && state.window_active {
        let ring = RECT {
            left: rect.left - l.px(3),
            top: rect.top - l.px(3),
            right: rect.right + l.px(3),
            bottom: rect.bottom + l.px(3),
        };
        stroke_round(hdc, ring, radius + l.px(3), ACCENT, l.px(2).max(1));
    }
}

fn paint_icon_button(
    hdc: HDC,
    state: &AppState,
    l: Layout,
    rect: RECT,
    target: Target,
    draw_icon: fn(HDC, i32, i32, i32, windows::Win32::Foundation::COLORREF),
) {
    let hover = state.hot == Some(target) || state.focus == Focus::Target(target);
    let pressed = hover && state.pressed == Some(target);
    let fill = if pressed {
        BUTTON_BG_PRESSED
    } else if hover {
        BUTTON_BG_HOVER
    } else {
        BUTTON_BG
    };
    let border = if hover {
        BUTTON_BORDER_HOVER
    } else {
        BUTTON_BORDER
    };
    fill_round_border(hdc, rect, l.px(7), fill, border, l.px(1).max(1));
    let icon_color = if hover { TEXT_PRIMARY } else { TEXT_SECONDARY };
    let size = l.px(18);
    let x = (rect.left + rect.right) / 2 - size / 2;
    let y = (rect.top + rect.bottom) / 2 - size / 2;
    draw_icon(hdc, x, y, size, icon_color);
    paint_focus_ring(hdc, l, state, target, rect, l.px(7));
}

#[allow(clippy::too_many_arguments)]
fn paint_toggle_row(
    hdc: HDC,
    state: &AppState,
    l: Layout,
    row_rect: RECT,
    title: &str,
    description: &str,
    on: bool,
    target: Target,
) {
    let hover = state.hot == Some(target);
    if hover {
        fill_round(hdc, row_rect, l.px(8), ROW_HOVER);
    }
    draw_text(
        hdc,
        l,
        title,
        13,
        600,
        SEGOE,
        TEXT_PRIMARY,
        RECT {
            left: row_rect.left + l.px(4),
            top: row_rect.top + l.px(2),
            right: row_rect.right - l.px(56),
            bottom: row_rect.top + l.px(20),
        },
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        description,
        11,
        400,
        SEGOE,
        TEXT_SECONDARY,
        RECT {
            left: row_rect.left + l.px(4),
            top: row_rect.top + l.px(21),
            right: row_rect.right - l.px(52),
            bottom: row_rect.top + l.px(37),
        },
        DT_SINGLE,
    );
    let switch_rect = RECT {
        left: row_rect.right - l.px(48),
        top: row_rect.top + l.px(12),
        right: row_rect.right - l.px(4),
        bottom: row_rect.top + l.px(36),
    };
    draw_switch(hdc, switch_rect, on, hover, l.px(12));
    paint_focus_ring(hdc, l, state, target, switch_rect, l.px(12));
}

#[allow(clippy::too_many_arguments)]
fn paint_segment(
    hdc: HDC,
    state: &AppState,
    l: Layout,
    rect: RECT,
    label: &str,
    selected: bool,
    target: Target,
) {
    let hover = state.hot == Some(target);
    let pressed = hover && state.pressed == Some(target);
    let (fill, border, text_color, weight) = if selected {
        (ACCENT, ACCENT, ON_ACCENT, 600)
    } else if pressed {
        (BUTTON_BG_PRESSED, BUTTON_BORDER_HOVER, TEXT_PRIMARY, 500)
    } else if hover {
        (SEGMENT_HOVER, BUTTON_BORDER_HOVER, TEXT_PRIMARY, 500)
    } else {
        (SEGMENT_BG, rgb(38, 52, 72), SEGMENT_TEXT, 500)
    };
    fill_round_border(hdc, rect, l.px(8), fill, border, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        label,
        12,
        weight,
        SEGOE,
        text_color,
        rect,
        DT_CENTERED,
    );
    if state.show_focus_ring && state.focus == Focus::Target(target) && state.window_active {
        let ring = RECT {
            left: rect.left - l.px(2),
            top: rect.top - l.px(2),
            right: rect.right + l.px(2),
            bottom: rect.bottom + l.px(2),
        };
        let ring_color = if selected { TEXT_PRIMARY } else { ACCENT };
        stroke_round(hdc, ring, l.px(9), ring_color, l.px(2).max(1));
    }
}

// ───────────────────────────── sidebar and chrome ─────────────────────────────

fn paint_sidebar(hdc: HDC, state: &AppState, l: Layout) {
    let width = l.px(200);
    let height = state.client_h;
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        SIDEBAR_BG,
    );
    fill_rect(
        hdc,
        RECT {
            left: width - l.px(1).max(1),
            top: 0,
            right: width,
            bottom: height,
        },
        SEPARATOR,
    );
    // Brand mark.
    let logo = l.rect((20, 22, 30, 30));
    fill_round(hdc, logo, l.px(8), ACCENT);
    draw_text(hdc, l, "R", 17, 700, SEGOE, ON_ACCENT, logo, DT_CENTERED);
    draw_text(
        hdc,
        l,
        "RustUnion",
        16,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((58, 21, 138, 22)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Remote desktop & desk",
        11,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((58, 42, 140, 16)),
        DT_SINGLE,
    );
    // Two groups: remote desktop and mouse & keyboard sharing are separate features.
    for (label, top) in [("REMOTE DESKTOP", 84), ("MOUSE & KEYBOARD", 254)] {
        draw_text(
            hdc,
            l,
            label,
            10,
            700,
            SEGOE,
            TEXT_MUTED,
            l.rect((30, top, 160, 14)),
            DT_SINGLE,
        );
    }
    let settings_separator = l.rect((20, 378, 160, 1));
    fill_rect(hdc, settings_separator, SEPARATOR);

    for page in Page::ALL {
        let rect = nav_rect(l, page);
        let active = state.page == page;
        let target = Target::Nav(page);
        let hover = state.hot == Some(target);
        if active {
            fill_round(hdc, rect, l.px(8), SIDEBAR_ACTIVE);
            let bar = RECT {
                left: rect.left,
                top: rect.top + l.px(9),
                right: rect.left + l.px(3),
                bottom: rect.bottom - l.px(9),
            };
            fill_round(hdc, bar, l.px(2), ACCENT);
        } else if hover {
            fill_round(hdc, rect, l.px(8), SIDEBAR_HOVER);
        }
        let icon_color = if active {
            ACCENT
        } else if hover {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };
        let icon_size = l.px(18);
        page_icon(
            hdc,
            page,
            rect.left + l.px(16),
            rect.top + ((rect.bottom - rect.top) - icon_size) / 2,
            icon_size,
            icon_color,
        );
        let label_color = if active || hover {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };
        let label_rect = RECT {
            left: rect.left + l.px(44),
            top: rect.top,
            right: rect.right - l.px(8),
            bottom: rect.bottom,
        };
        draw_text(
            hdc,
            l,
            page.title(),
            14,
            if active { 600 } else { 500 },
            SEGOE,
            label_color,
            label_rect,
            DT_SINGLE,
        );
        paint_focus_ring(hdc, l, state, target, rect, l.px(8));
    }

    // Bottom status block: one row per feature so both states stay visible at the same time.
    let separator_y = height - l.px(104);
    fill_rect(
        hdc,
        RECT {
            left: l.px(20),
            top: separator_y,
            right: l.px(180),
            bottom: separator_y + l.px(1).max(1),
        },
        SEPARATOR,
    );
    let sharing = state.host_running();
    let viewer = state.viewer_running();
    let desk = state.desk_running();
    let desk_role = state.desk_snapshot().role;
    let rows = [
        (
            sharing || viewer,
            format!("Remote desktop: {}", remote_status_summary(sharing, viewer)),
        ),
        (
            desk,
            format!("Mouse & keyboard: {}", desk_status_summary(desk, desk_role)),
        ),
    ];
    for (index, (on, text)) in rows.iter().enumerate() {
        let row_top = separator_y + l.px(8 + index as i32 * 20);
        fill_ellipse(
            hdc,
            RECT {
                left: l.px(24),
                top: row_top + l.px(4),
                right: l.px(32),
                bottom: row_top + l.px(12),
            },
            if *on { SUCCESS } else { MUTED_DOT },
        );
        draw_text(
            hdc,
            l,
            text,
            11,
            500,
            SEGOE,
            TEXT_SECONDARY,
            RECT {
                left: l.px(40),
                top: row_top,
                right: l.px(198),
                bottom: row_top + l.px(16),
            },
            DT_SINGLE,
        );
    }
    draw_text(
        hdc,
        l,
        concat!("Version ", env!("CARGO_PKG_VERSION")),
        11,
        400,
        SEGOE,
        TEXT_MUTED,
        RECT {
            left: l.px(20),
            top: height - l.px(34),
            right: l.px(190),
            bottom: height - l.px(16),
        },
        DT_SINGLE,
    );
}

fn paint_header(hdc: HDC, state: &AppState, l: Layout) {
    draw_text(
        hdc,
        l,
        state.page.title(),
        24,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((228, 20, 600, 32)),
        DT_SINGLE,
    );
    // Settings draws its two tabs in the subtitle row instead.
    if state.page != Page::Settings {
        draw_text(
            hdc,
            l,
            state.page.subtitle(),
            13,
            400,
            SEGOE,
            TEXT_SECONDARY,
            l.rect((228, 54, 704, 20)),
            DT_SINGLE,
        );
    }
}

fn paint_footer(hdc: HDC, state: &AppState, l: Layout) {
    let rect = RECT {
        left: l.px(228),
        top: state.client_h - l.px(42),
        right: l.px(228 + 704),
        bottom: state.client_h - l.px(18),
    };
    if let Some(notice) = &state.notice {
        draw_text(
            hdc,
            l,
            &notice.text,
            12,
            500,
            SEGOE,
            if notice.is_error {
                ERROR
            } else {
                TEXT_SECONDARY
            },
            rect,
            DT_SINGLE,
        );
    } else if let Some(error) = &state.autostart_error
        && state.page == Page::Settings
    {
        draw_text(
            hdc,
            l,
            &format!("Start with Windows: {error}"),
            12,
            500,
            SEGOE,
            ERROR,
            rect,
            DT_SINGLE,
        );
    } else if state.page == Page::Settings {
        let (text, color) = if state.port_invalid {
            ("Port must be 1024 to 65535.", ERROR)
        } else {
            ("Changes are saved immediately.", TEXT_MUTED)
        };
        draw_text(hdc, l, text, 12, 400, SEGOE, color, rect, DT_SINGLE);
    }
}

// ───────────────────────────── Share page ─────────────────────────────

fn pretty_address(state: &AppState, addr: &str) -> String {
    if let Some(port) = addr.strip_prefix("0.0.0.0:")
        && let Some(ip) = state.local_ip
    {
        return format!("{ip}:{port}");
    }
    addr.to_string()
}

fn selected_source_label(state: &AppState) -> String {
    state
        .sources
        .iter()
        .find(|row| row.id == state.selected_source)
        .map(|row| row.title.clone())
        .unwrap_or_else(|| state.selected_source.clone())
}

fn paint_share(hdc: HDC, state: &AppState, l: Layout) {
    // Host status card.
    let card = l.rect((228, 96, 704, 88));
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    let live = state.host_snapshot();
    let running = state.host_running();
    let (dot_color, title, subtitle, subtitle_color) = if !running {
        (
            MUTED_DOT,
            "Sharing is off".to_string(),
            "Choose what to share, then start.".to_string(),
            TEXT_SECONDARY,
        )
    } else {
        match &live.phase {
            HostPhase::Starting => (
                ACCENT,
                "Starting sharing...".to_string(),
                "Preparing the capture and the connection.".to_string(),
                TEXT_SECONDARY,
            ),
            HostPhase::Listening { addr } => (
                ACCENT,
                "Sharing is on - waiting for a viewer".to_string(),
                format!(
                    "Sharing {}. Listening on {}.",
                    selected_source_label(state),
                    pretty_address(state, addr)
                ),
                TEXT_SECONDARY,
            ),
            HostPhase::ViewerConnected { peer } => (
                SUCCESS,
                "Viewer connected".to_string(),
                format!("{peer} is connecting..."),
                TEXT_SECONDARY,
            ),
            HostPhase::Streaming {
                title,
                width,
                height,
                fps,
                encoder: _,
            } => (
                SUCCESS,
                "Viewer connected".to_string(),
                format!("\"{title}\" - {width} x {height} at {fps} fps"),
                TEXT_SECONDARY,
            ),
            HostPhase::Waiting { addr } => {
                let base = format!(
                    "Sharing {}. Listening on {}.",
                    selected_source_label(state),
                    pretty_address(state, addr)
                );
                let subtitle = match &live.last_error {
                    Some(error) => format!("{base} Last attempt: {error}"),
                    None => base,
                };
                (
                    ACCENT,
                    "Sharing is on - waiting for a viewer".to_string(),
                    subtitle,
                    TEXT_SECONDARY,
                )
            }
            HostPhase::Failed { error } => {
                (ERROR, "Sharing stopped".to_string(), error.clone(), ERROR)
            }
            HostPhase::Stopped => (
                MUTED_DOT,
                "Sharing is off".to_string(),
                "Choose what to share, then start.".to_string(),
                TEXT_SECONDARY,
            ),
        }
    };
    let dot = l.rect((248, 0, 12, 12));
    fill_ellipse(
        hdc,
        RECT {
            left: dot.left,
            top: l.px(96 + 24),
            right: dot.right,
            bottom: l.px(96 + 36),
        },
        dot_color,
    );
    draw_text(
        hdc,
        l,
        &title,
        16,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((270, 96 + 15, 505, 24)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        &subtitle,
        12,
        400,
        SEGOE,
        subtitle_color,
        l.rect((270, 96 + 42, 512, 18)),
        DT_SINGLE,
    );
    let button = share_button_rect(l);
    let hover = state.hot == Some(Target::StartStopSharing);
    let pressed = hover && state.pressed == Some(Target::StartStopSharing);
    if running {
        paint_button(
            hdc,
            l,
            button,
            "Stop sharing",
            ButtonKind::Danger,
            hover,
            pressed,
        );
    } else {
        paint_button_with_icon(
            hdc,
            l,
            button,
            "Start sharing",
            ButtonKind::Primary,
            hover,
            pressed,
            icon_play,
        );
    }
    paint_focus_ring(hdc, l, state, Target::StartStopSharing, button, l.px(8));

    // "What to share" heading and refresh button.
    draw_text(
        hdc,
        l,
        "What to share",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((228, 194, 260, 22)),
        DT_SINGLE,
    );
    let refresh = refresh_rect(l);
    let refresh_hover = state.hot == Some(Target::RefreshSources);
    paint_button(
        hdc,
        l,
        refresh,
        "Refresh",
        ButtonKind::Ghost,
        refresh_hover,
        refresh_hover && state.pressed == Some(Target::RefreshSources),
    );
    paint_focus_ring(hdc, l, state, Target::RefreshSources, refresh, l.px(8));

    // Source list.
    let list = source_list_rect(l);
    fill_round_border(hdc, list, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    if let Some(error) = &state.sources_error {
        draw_text(
            hdc,
            l,
            &format!("Could not list displays and windows: {error}"),
            12,
            400,
            SEGOE,
            ERROR,
            RECT {
                left: list.left + l.px(16),
                top: list.top + l.px(16),
                right: list.right - l.px(16),
                bottom: list.bottom - l.px(16),
            },
            DT_WRAP,
        );
    } else if state.sources.is_empty() {
        draw_text(
            hdc,
            l,
            "No displays or windows found. Click Refresh.",
            12,
            400,
            SEGOE,
            TEXT_SECONDARY,
            RECT {
                left: list.left + l.px(16),
                top: list.top + l.px(16),
                right: list.right - l.px(16),
                bottom: list.top + l.px(48),
            },
            DT_SINGLE,
        );
    } else {
        let (start, count) = state.visible_source_range();
        for visible in 0..count {
            let index = start + visible;
            let Some(row) = state.sources.get(index) else {
                continue;
            };
            let rect = source_row_rect(l, visible);
            let target = Target::SourceRow(index);
            let selected = row.id == state.selected_source;
            let hover = state.hot == Some(target);
            if selected {
                fill_round_border(hdc, rect, l.px(8), ROW_SELECTED, ACCENT, l.px(1).max(1));
            } else if hover {
                fill_round(hdc, rect, l.px(8), ROW_HOVER);
            }
            let icon_color = if selected { ACCENT } else { TEXT_SECONDARY };
            let icon_size = l.px(18);
            let icon_x = rect.left + l.px(12);
            let icon_y = (rect.top + rect.bottom) / 2 - icon_size / 2;
            match row.kind {
                SourceKind::Display => icon_monitor(hdc, icon_x, icon_y, icon_size, icon_color),
                SourceKind::Window => icon_window(hdc, icon_x, icon_y, icon_size, icon_color),
            }
            draw_text(
                hdc,
                l,
                &row.title,
                13,
                if selected { 600 } else { 500 },
                SEGOE,
                TEXT_PRIMARY,
                RECT {
                    left: rect.left + l.px(44),
                    top: rect.top + l.px(5),
                    right: rect.right - l.px(30),
                    bottom: rect.top + l.px(24),
                },
                DT_SINGLE,
            );
            let kind = match row.kind {
                SourceKind::Display => "Display",
                SourceKind::Window => "Window",
            };
            draw_text(
                hdc,
                l,
                &format!("{} x {}  ·  {}", row.width, row.height, kind),
                11,
                400,
                SEGOE,
                if selected { TEXT_SECONDARY } else { TEXT_MUTED },
                RECT {
                    left: rect.left + l.px(44),
                    top: rect.top + l.px(24),
                    right: rect.right - l.px(30),
                    bottom: rect.top + l.px(40),
                },
                DT_SINGLE,
            );
            if selected {
                let icon_size = l.px(18);
                icon_check(
                    hdc,
                    rect.right - l.px(30),
                    (rect.top + rect.bottom) / 2 - icon_size / 2,
                    icon_size,
                    ACCENT,
                );
            }
            paint_focus_ring(hdc, l, state, target, rect, l.px(8));
        }
        // Scrollbar.
        let total = state.sources.len();
        if total > VISIBLE_SOURCE_ROWS {
            let track = RECT {
                left: list.right - l.px(9),
                top: list.top + l.px(12),
                right: list.right - l.px(5),
                bottom: list.bottom - l.px(12),
            };
            fill_round(hdc, track, l.px(2), rgb(30, 41, 59));
            let track_h = track.bottom - track.top;
            let thumb_h = ((track_h as f64) * VISIBLE_SOURCE_ROWS as f64 / total as f64)
                .round()
                .max(l.px(24) as f64) as i32;
            let max_scroll = total - VISIBLE_SOURCE_ROWS;
            let max_top = track_h - thumb_h;
            let top = track.top
                + if max_scroll == 0 {
                    0
                } else {
                    ((max_top as f64) * state.source_scroll as f64 / max_scroll as f64).round()
                        as i32
                };
            fill_round(
                hdc,
                RECT {
                    left: track.left,
                    top,
                    right: track.right,
                    bottom: top + thumb_h.min(track_h),
                },
                l.px(2),
                rgb(100, 116, 139),
            );
        }
    }

    // Connection card: pairing code and address for the other PC.
    let info = l.rect((592, 224, 340, 252));
    fill_round_border(hdc, info, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "PAIRING CODE",
        11,
        600,
        SEGOE,
        TEXT_MUTED,
        l.rect((608, 238, 190, 14)),
        DT_SINGLE,
    );
    let refresh_target = Target::RefreshCode;
    let refresh_hover = state.hot == Some(refresh_target);
    let refresh_pressed = refresh_hover && state.pressed == Some(refresh_target);
    let refresh_button = share_code_refresh_rect(l);
    paint_button(
        hdc,
        l,
        refresh_button,
        "New code",
        ButtonKind::Secondary,
        refresh_hover,
        refresh_pressed,
    );
    paint_focus_ring(hdc, l, state, refresh_target, refresh_button, l.px(8));
    let code_box = l.rect((608, 258, 308, 44));
    fill_round_border(
        hdc,
        code_box,
        l.px(10),
        INPUT_BG,
        INPUT_BORDER,
        l.px(1).max(1),
    );
    draw_text(
        hdc,
        l,
        &state.code,
        14,
        600,
        CONSOLAS,
        TEXT_PRIMARY,
        l.rect((620, 258, 252, 44)),
        DT_SINGLE,
    );
    paint_icon_button(
        hdc,
        state,
        l,
        copy_code_rect(l),
        Target::CopyCode,
        icon_copy,
    );
    draw_text(
        hdc,
        l,
        "ADDRESS",
        11,
        600,
        SEGOE,
        TEXT_MUTED,
        l.rect((608, 318, 200, 14)),
        DT_SINGLE,
    );
    let address_box = l.rect((608, 336, 308, 40));
    fill_round_border(
        hdc,
        address_box,
        l.px(10),
        INPUT_BG,
        INPUT_BORDER,
        l.px(1).max(1),
    );
    draw_text(
        hdc,
        l,
        &state.connect_address(),
        13,
        500,
        CONSOLAS,
        TEXT_PRIMARY,
        l.rect((620, 336, 248, 40)),
        DT_SINGLE,
    );
    paint_icon_button(
        hdc,
        state,
        l,
        copy_address_rect(l),
        Target::CopyAddress,
        icon_copy,
    );
    if state.settings.allow_lan {
        draw_text(
            hdc,
            l,
            "On the other PC, open Connect and enter this address and code. Use the copy buttons to move them.",
            12,
            400,
            SEGOE,
            TEXT_MUTED,
            l.rect((608, 386, 308, 52)),
            DT_WRAP,
        );
    } else {
        draw_text(
            hdc,
            l,
            "Only this PC can connect. Turn on \"Allow other PCs\" in Settings to let another PC connect.",
            12,
            400,
            SEGOE,
            ACCENT,
            l.rect((608, 386, 308, 52)),
            DT_WRAP,
        );
    }
    draw_text(
        hdc,
        l,
        &format!(
            "{} fps  ·  {} Mbit/s  ·  max {} x {}",
            state.settings.fps,
            state.settings.bitrate_mbps,
            state.settings.max_width,
            state.settings.max_height
        ),
        11,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((608, 444, 308, 16)),
        DT_SINGLE,
    );
}

// ───────────────────────────── Connect page ─────────────────────────────

fn paint_connect(hdc: HDC, state: &AppState, l: Layout) {
    let card = l.rect((228, 96, 704, 228));
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Host address",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 112, 300, 16)),
        DT_SINGLE,
    );
    paint_field(
        hdc,
        state,
        l,
        FieldId::Address,
        address_field_rect(l),
        "192.168.1.20:4252",
        false,
    );
    let find_target = Target::FindStreamHost;
    let find_hover = state.hot == Some(find_target);
    let find_pressed = find_hover && state.pressed == Some(find_target);
    let find_button = connect_find_button_rect(l);
    paint_button(
        hdc,
        l,
        find_button,
        "Find",
        ButtonKind::Secondary,
        find_hover,
        find_pressed,
    );
    paint_focus_ring(hdc, l, state, find_target, find_button, l.px(8));
    draw_text(
        hdc,
        l,
        "Pairing code",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 184, 300, 16)),
        DT_SINGLE,
    );
    paint_field(
        hdc,
        state,
        l,
        FieldId::Code,
        code_field_rect(l),
        "Empty when pairing first time",
        false,
    );

    // Full-screen toggle.
    let row = connect_fullscreen_rect(l);
    let target = Target::Toggle(ToggleId::ViewerFullscreen);
    let hover = state.hot == Some(target);
    if hover {
        fill_round(hdc, row, l.px(8), ROW_HOVER);
    }
    let switch_rect = l.rect((246, 260, 40, 22));
    draw_switch(
        hdc,
        switch_rect,
        state.settings.viewer_fullscreen,
        hover,
        l.px(11),
    );
    draw_text(
        hdc,
        l,
        "Open in full screen",
        13,
        500,
        SEGOE,
        if hover { TEXT_PRIMARY } else { TEXT_SECONDARY },
        RECT {
            left: row.left + l.px(50),
            top: row.top,
            right: row.right,
            bottom: row.bottom,
        },
        DT_SINGLE,
    );
    paint_focus_ring(hdc, l, state, target, switch_rect, l.px(11));

    // Connect button.
    let button = connect_button_rect(l);
    let button_hover = state.hot == Some(Target::Connect);
    let button_pressed = button_hover && state.pressed == Some(Target::Connect);
    if state.viewer_running() {
        paint_button(
            hdc,
            l,
            button,
            "Viewer open",
            ButtonKind::Secondary,
            button_hover,
            button_pressed,
        );
    } else {
        paint_button(
            hdc,
            l,
            button,
            "Connect",
            ButtonKind::Primary,
            button_hover,
            button_pressed,
        );
        let icon_size = l.px(15);
        let icon_x = button.left + l.px(12);
        let icon_y = (button.top + button.bottom) / 2 - icon_size / 2;
        icon_arrow(hdc, icon_x, icon_y, icon_size, ON_ACCENT);
    }
    paint_focus_ring(hdc, l, state, Target::Connect, button, l.px(8));

    // Help text on the right side of the card.
    draw_text(
        hdc,
        l,
        "Start RustUnion on the other PC and click Find to locate it on your network. If the PCs are not paired yet, leave the code empty: both show the same code, then click Approve on the other PC.",
        12,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((664, 112, 250, 100)),
        DT_WRAP,
    );
    draw_text(
        hdc,
        l,
        "The viewer reconnects by itself when the other PC restarts or the network drops.",
        12,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((664, 198, 250, 60)),
        DT_WRAP,
    );

    // Viewer status line.
    if state.viewer_running() {
        draw_text(
            hdc,
            l,
            "Viewer is open. Close it with Ctrl+Alt+Q in the viewer window.",
            12,
            500,
            SEGOE,
            ACCENT,
            l.rect((228, 336, 704, 20)),
            DT_SINGLE,
        );
    }

    paint_recent_card(hdc, state, l);
}

// ───────────────────────────── Share input page ─────────────────────────────

/// Paints the screen layout diagram: this PC's monitors as one desktop with the Other PC
/// screen beside it at the chosen edge, or under the pointer while it is dragged.
fn paint_desk_diagram(hdc: HDC, state: &AppState, l: Layout) {
    let panel = l.rect(DESK_DIAGRAM);
    fill_round_border(hdc, panel, l.px(10), INPUT_BG, INPUT_BORDER, l.px(1).max(1));
    let origin = state
        .desk_drag
        .map(|drag| drag.origin)
        .unwrap_or(state.desk.edge);
    let (tiles, _) = desk_diagram_px(state, l, origin);
    let other = desk_other_rect(state, l);
    let dragging = state.desk_drag.is_some();
    if let Some(drag) = &state.desk_drag {
        // The side the Other PC screen snaps to if the button is released now.
        let boxes: Vec<(i32, i32, i32, i32)> = tiles.iter().map(|tile| rect_tuple(*tile)).collect();
        let (bx, by, bw, bh) = boxes_bounds(&boxes);
        let block = RECT {
            left: bx,
            top: by,
            right: bx + bw,
            bottom: by + bh,
        };
        let snap = edge_bar(block, drag.candidate, l.px(4).max(2));
        fill_round(hdc, snap, l.px(2), ACCENT);
    }
    // This PC's monitors; the main display carries the label.
    let label_index = state
        .displays
        .iter()
        .position(|display| display.primary)
        .unwrap_or(0)
        .min(tiles.len().saturating_sub(1));
    for (index, tile) in tiles.iter().copied().enumerate() {
        fill_round_border(
            hdc,
            tile,
            l.px(6),
            rgb(30, 43, 60),
            CARD_BORDER_HOVER,
            l.px(1).max(1),
        );
        if index == label_index {
            draw_text(
                hdc,
                l,
                "This PC",
                11,
                600,
                SEGOE,
                TEXT_SECONDARY,
                tile,
                DT_CENTERED,
            );
        }
    }
    // The Other PC screen, which can be dragged to another side.
    let hover = state.hot == Some(Target::DeskOtherScreen);
    let fill = if dragging || hover {
        ROW_SELECTED
    } else {
        rgb(33, 48, 67)
    };
    let border = if dragging || hover {
        ACCENT_HOVER
    } else {
        ACCENT
    };
    fill_round_border(hdc, other, l.px(6), fill, border, l.px(2).max(1));
    draw_text(
        hdc,
        l,
        "Other PC",
        11,
        700,
        SEGOE,
        TEXT_PRIMARY,
        other,
        DT_CENTERED,
    );
}

fn paint_share_input(hdc: HDC, state: &AppState, l: Layout) {
    let live = state.desk_snapshot();
    let running = state.desk_running();
    let host_active = running && live.role == DeskRole::Host;
    let client_active = running && live.role == DeskRole::Client;

    let card = desk_share_card(l);
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Drag the Other PC screen to the side of this PC where it sits.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 110, 660, 18)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "The pointer leaves at that edge; copied text is shared both ways and windows can be dragged over.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 130, 660, 18)),
        DT_SINGLE,
    );
    paint_desk_diagram(hdc, state, l);
    let shown_edge = state
        .desk_drag
        .map(|drag| drag.candidate)
        .unwrap_or(state.desk.edge);
    draw_text(
        hdc,
        l,
        "The other PC sits at",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 354, 300, 16)),
        DT_SINGLE,
    );
    for (index, (label, edge)) in DESK_EDGE_CHOICES.iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            desk_edge_rect(l, index),
            label,
            shown_edge == *edge,
            Target::SegmentDeskEdge(index),
        );
    }
    let share_button = desk_share_button_rect(l);
    let share_target = Target::DeskShareToggle;
    let share_hover = state.hot == Some(share_target) && (!running || host_active);
    let share_pressed = share_hover && state.pressed == Some(share_target);
    if host_active {
        paint_button(
            hdc,
            l,
            share_button,
            "Stop",
            ButtonKind::Danger,
            share_hover,
            share_pressed,
        );
    } else if client_active {
        paint_button(
            hdc,
            l,
            share_button,
            "Share",
            ButtonKind::Secondary,
            false,
            false,
        );
    } else {
        paint_button(
            hdc,
            l,
            share_button,
            "Share",
            ButtonKind::Primary,
            share_hover,
            share_pressed,
        );
    }
    paint_focus_ring(hdc, l, state, share_target, share_button, l.px(8));
    let host_status = if live.role == DeskRole::Host {
        live.status_line()
    } else if client_active {
        "Not sharing. Stop Use input before sharing this PC.".into()
    } else {
        "Not sharing.".into()
    };
    draw_text(
        hdc,
        l,
        &host_status,
        13,
        600,
        SEGOE,
        if host_active { ACCENT } else { TEXT_SECONDARY },
        l.rect((246, 420, 520, 20)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        &format!("Pairing code: {}", state.code),
        12,
        400,
        CONSOLAS,
        TEXT_MUTED,
        l.rect((246, 464, 550, 18)),
        DT_SINGLE,
    );
    let refresh_target = Target::RefreshCode;
    let refresh_hover = state.hot == Some(refresh_target);
    let refresh_pressed = refresh_hover && state.pressed == Some(refresh_target);
    let refresh_button = desk_code_refresh_rect(l);
    paint_button(
        hdc,
        l,
        refresh_button,
        "New code",
        ButtonKind::Secondary,
        refresh_hover,
        refresh_pressed,
    );
    paint_focus_ring(hdc, l, state, refresh_target, refresh_button, l.px(8));
    paint_toggle_row(
        hdc,
        state,
        l,
        desk_allow_row_rect(l),
        "Allow another PC on the network",
        "Listen on all networks and answer Find. Off listens on this PC only (127.0.0.1).",
        state.settings.desk_allow_lan,
        Target::Toggle(ToggleId::DeskAllowLan),
    );
    draw_text(
        hdc,
        l,
        "Runs on its own; remote desktop sharing and viewing keep working at the same time.",
        12,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((246, 546, 660, 18)),
        DT_SINGLE,
    );
}

// ───────────────────────────── Use input page ─────────────────────────────

fn paint_use_input(hdc: HDC, state: &AppState, l: Layout) {
    let live = state.desk_snapshot();
    let running = state.desk_running();
    let host_active = running && live.role == DeskRole::Host;
    let client_active = running && live.role == DeskRole::Client;

    let card = desk_connect_card(l);
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Connect to the PC that shares its mouse and keyboard. Find looks on your local network and connects.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 114, 660, 18)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Drag a handed-off window to your screen edge to send it back.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 134, 660, 18)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Address",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((246, 174, 200, 16)),
        DT_SINGLE,
    );
    paint_field(
        hdc,
        state,
        l,
        FieldId::DeskAddress,
        desk_address_field_rect(l),
        "192.168.1.20",
        false,
    );
    let find_target = Target::FindDeskHost;
    let find_hover = state.hot == Some(find_target);
    let find_pressed = find_hover && state.pressed == Some(find_target);
    let find_button = desk_find_button_rect(l);
    paint_button(
        hdc,
        l,
        find_button,
        "Find",
        ButtonKind::Secondary,
        find_hover,
        find_pressed,
    );
    paint_focus_ring(hdc, l, state, find_target, find_button, l.px(8));
    draw_text(
        hdc,
        l,
        "Pairing code",
        12,
        600,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((542, 174, 200, 16)),
        DT_SINGLE,
    );
    paint_field(
        hdc,
        state,
        l,
        FieldId::DeskCode,
        desk_code_field_rect(l),
        "Empty when pairing first time",
        false,
    );
    let connect_button = desk_connect_button_rect(l);
    let connect_target = Target::DeskConnectToggle;
    let connect_hover = state.hot == Some(connect_target) && (!running || client_active);
    let connect_pressed = connect_hover && state.pressed == Some(connect_target);
    if client_active {
        paint_button(
            hdc,
            l,
            connect_button,
            "Stop",
            ButtonKind::Danger,
            connect_hover,
            connect_pressed,
        );
    } else if host_active {
        paint_button(
            hdc,
            l,
            connect_button,
            "Connect",
            ButtonKind::Secondary,
            false,
            false,
        );
    } else {
        paint_button(
            hdc,
            l,
            connect_button,
            "Connect",
            ButtonKind::Primary,
            connect_hover,
            connect_pressed,
        );
    }
    paint_focus_ring(hdc, l, state, connect_target, connect_button, l.px(8));
    let client_status = if live.role == DeskRole::Client {
        live.status_line()
    } else if host_active {
        "Not connected. Stop Share input before using another PC.".into()
    } else {
        "Not connected.".into()
    };
    draw_text(
        hdc,
        l,
        &client_status,
        13,
        600,
        SEGOE,
        if client_active {
            ACCENT
        } else {
            TEXT_SECONDARY
        },
        l.rect((246, 254, 660, 20)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Ctrl+Alt+Q on the sharing PC ends control at once. One mouse & keyboard task runs at a time on this PC; remote desktop sharing and viewing keep working.",
        12,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((246, 282, 660, 40)),
        DT_WRAP,
    );
    paint_recent_card(hdc, state, l);
}

// ───────────────────────────── Displays page ─────────────────────────────

fn paint_displays(hdc: HDC, state: &AppState, l: Layout) {
    let canvas = l.rect((228, 96, 704, 336));
    fill_round_border(hdc, canvas, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    if let Some(error) = &state.displays_error {
        draw_text(
            hdc,
            l,
            error,
            13,
            400,
            SEGOE,
            ERROR,
            l.rect((260, 240, 640, 30)),
            DT_CENTERED,
        );
    }
    let effective = state
        .selected_display_index()
        .or_else(|| state.displays.iter().position(|display| display.primary))
        .unwrap_or(0);
    let tiles = display_tiles(state, l);
    for (index, tile) in tiles.iter().copied().enumerate() {
        let Some(display) = state.displays.get(index) else {
            continue;
        };
        let target = Target::DisplayTile(index);
        let selected = index == effective;
        let hover = state.hot == Some(target);
        let fill = if selected {
            ROW_SELECTED
        } else if hover {
            CARD_BG_HOVER
        } else {
            rgb(30, 43, 60)
        };
        let border = if selected {
            ACCENT
        } else if hover {
            CARD_BORDER_HOVER
        } else {
            CARD_BORDER
        };
        fill_round_border(
            hdc,
            tile,
            l.px(12),
            fill,
            border,
            if selected {
                l.px(2).max(1)
            } else {
                l.px(1).max(1)
            },
        );
        let tile_w = tile.right - tile.left;
        let tile_h = tile.bottom - tile.top;
        let center_x = (tile.left + tile.right) / 2;
        let compact = tile_h < l.px(86) || tile_w < l.px(90);
        let badge = l.px(26);
        let content_h = if compact {
            badge + l.px(4) + l.px(16)
        } else if display.primary {
            badge + l.px(5) + l.px(18) + l.px(15) + l.px(15)
        } else {
            badge + l.px(5) + l.px(18) + l.px(15)
        };
        let top = tile.top + ((tile_h - content_h) / 2).max(l.px(6));
        let badge_rect = RECT {
            left: center_x - badge / 2,
            top,
            right: center_x + badge / 2,
            bottom: top + badge,
        };
        fill_ellipse(
            hdc,
            badge_rect,
            if selected { ACCENT } else { rgb(71, 85, 105) },
        );
        draw_text(
            hdc,
            l,
            &display.number.to_string(),
            12,
            700,
            SEGOE,
            if selected { ON_ACCENT } else { TEXT_PRIMARY },
            badge_rect,
            DT_CENTERED,
        );
        if compact {
            draw_text(
                hdc,
                l,
                &format!("Display {}", display.number),
                12,
                600,
                SEGOE,
                TEXT_PRIMARY,
                RECT {
                    left: tile.left + l.px(4),
                    top: top + badge + l.px(4),
                    right: tile.right - l.px(4),
                    bottom: top + badge + l.px(20),
                },
                DT_CENTERED,
            );
        } else {
            draw_text(
                hdc,
                l,
                &format!("Display {}", display.number),
                14,
                600,
                SEGOE,
                TEXT_PRIMARY,
                RECT {
                    left: tile.left + l.px(6),
                    top: top + badge + l.px(4),
                    right: tile.right - l.px(6),
                    bottom: top + badge + l.px(22),
                },
                DT_CENTERED,
            );
            draw_text(
                hdc,
                l,
                &format!("{} x {}", display.width, display.height),
                11,
                400,
                SEGOE,
                TEXT_SECONDARY,
                RECT {
                    left: tile.left + l.px(6),
                    top: top + badge + l.px(22),
                    right: tile.right - l.px(6),
                    bottom: top + badge + l.px(38),
                },
                DT_CENTERED,
            );
            if display.primary {
                draw_text(
                    hdc,
                    l,
                    "Primary",
                    10,
                    600,
                    SEGOE,
                    ACCENT,
                    RECT {
                        left: tile.left + l.px(6),
                        top: top + badge + l.px(38),
                        right: tile.right - l.px(6),
                        bottom: top + badge + l.px(53),
                    },
                    DT_CENTERED,
                );
            }
        }
        if selected && tile_w >= l.px(80) && tile_h >= l.px(64) {
            let mark = l.px(20);
            let mark_rect = RECT {
                left: tile.right - mark - l.px(8),
                top: tile.top + l.px(8),
                right: tile.right - l.px(8),
                bottom: tile.top + l.px(8) + mark,
            };
            fill_ellipse(hdc, mark_rect, ACCENT);
            icon_check(hdc, mark_rect.left, mark_rect.top, mark, ON_ACCENT);
        }
        paint_focus_ring(hdc, l, state, target, tile, l.px(12));
    }

    // Selected display summary and action button.
    let summary = state.displays.get(effective).map(|display| {
        format!(
            "Selected: {}  ·  {} x {}  ·  {}",
            display.title,
            display.width,
            display.height,
            if display.primary {
                "Primary"
            } else {
                "Secondary"
            }
        )
    });
    if let Some(text) = summary {
        draw_text(
            hdc,
            l,
            &text,
            13,
            500,
            SEGOE,
            TEXT_SECONDARY,
            l.rect((228, 446, 520, 24)),
            DT_SINGLE,
        );
    }
    let button = display_button_rect(l);
    let hover = state.hot == Some(Target::DisplayShareButton);
    let pressed = hover && state.pressed == Some(Target::DisplayShareButton);
    if state.host_running() {
        paint_button(
            hdc,
            l,
            button,
            "Stop sharing",
            ButtonKind::Danger,
            hover,
            pressed,
        );
    } else {
        paint_button_with_icon(
            hdc,
            l,
            button,
            "Share this display",
            ButtonKind::Primary,
            hover,
            pressed,
            icon_play,
        );
    }
    paint_focus_ring(hdc, l, state, Target::DisplayShareButton, button, l.px(8));
    draw_text(
        hdc,
        l,
        "Click a display to choose what the host shares. Windows and the pairing code are on the Share page.",
        12,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((228, 492, 704, 18)),
        DT_SINGLE,
    );
}

// ───────────────────────────── Settings page ─────────────────────────────

fn paint_settings(hdc: HDC, state: &AppState, l: Layout) {
    for (index, tab) in SettingsTab::ALL.iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            settings_tab_rect(l, index),
            tab.title(),
            state.settings_tab == *tab,
            Target::SettingsTab(index),
        );
    }
    if state.settings_tab == SettingsTab::MouseKeyboard {
        paint_mouse_settings(hdc, state, l);
        return;
    }
    if state.settings_tab == SettingsTab::Tools {
        paint_tools_settings(hdc, state, l);
        return;
    }
    // Sharing card.
    let sharing = l.rect((228, 96, 344, 334));
    fill_round_border(hdc, sharing, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Remote desktop",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 108, 200, 22)),
        DT_SINGLE,
    );
    // Row 0: port.
    let port_row = l.rect((244, 140, 312, 48));
    draw_text(
        hdc,
        l,
        "Port",
        13,
        600,
        SEGOE,
        TEXT_PRIMARY,
        RECT {
            left: port_row.left,
            top: port_row.top + l.px(2),
            right: l.px(460),
            bottom: port_row.top + l.px(20),
        },
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "TCP port for incoming viewers.",
        11,
        400,
        SEGOE,
        TEXT_SECONDARY,
        RECT {
            left: port_row.left,
            top: port_row.top + l.px(21),
            right: l.px(460),
            bottom: port_row.top + l.px(37),
        },
        DT_SINGLE,
    );
    paint_field(
        hdc,
        state,
        l,
        FieldId::Port,
        port_field_rect(l),
        "4252",
        state.port_invalid,
    );

    let row_toggles = [
        (
            ToggleId::AllowLan,
            "Allow other PCs",
            "Accept viewers on the local network.",
            state.settings.allow_lan,
        ),
        (
            ToggleId::RemoteInput,
            "Remote control",
            "Accept mouse and keyboard input.",
            state.settings.remote_input,
        ),
        (
            ToggleId::ShowCursor,
            "Show cursor",
            "Draw the pointer in display captures.",
            state.settings.show_cursor,
        ),
        (
            ToggleId::SoftwareEncoder,
            "Software encoder",
            "Fallback when hardware encoding fails.",
            state.settings.software_encoder,
        ),
        (
            ToggleId::Encryption,
            "Encrypt connections",
            "Off sends session data unencrypted.",
            state.settings.encryption,
        ),
    ];
    for (index, (toggle, title, description, on)) in row_toggles.iter().enumerate() {
        let rect = settings_row_rect(l, 1 + index as i32);
        paint_toggle_row(
            hdc,
            state,
            l,
            rect,
            title,
            description,
            *on,
            Target::Toggle(*toggle),
        );
    }

    // Startup card.
    let startup = l.rect((228, 438, 344, 150));
    fill_round_border(hdc, startup, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Startup",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 446, 200, 22)),
        DT_SINGLE,
    );
    paint_toggle_row(
        hdc,
        state,
        l,
        autostart_row_rect(l),
        "Start with Windows",
        "Starts in tray with the same pairing code.",
        state.autostart_active,
        Target::Toggle(ToggleId::Autostart),
    );
    paint_toggle_row(
        hdc,
        state,
        l,
        desk_autostart_row_rect(l),
        "Share input at sign-in",
        "Start Share input with the tray app.",
        state.settings.desk_autostart,
        Target::Toggle(ToggleId::DeskAutostart),
    );
    let label = if state.autostart_active {
        "At sign-in: "
    } else {
        "When turned on: "
    };
    draw_text(
        hdc,
        l,
        &format!("{label}{}", state.login_summary()),
        10,
        400,
        CONSOLAS,
        TEXT_MUTED,
        l.rect((244, 560, 312, 16)),
        DT_SINGLE,
    );

    // Video card.
    let video = l.rect((588, 96, 344, 278));
    fill_round_border(hdc, video, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Video",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((604, 108, 200, 22)),
        DT_SINGLE,
    );
    let active_preset = state.settings.active_preset();
    for (index, preset) in QualityPreset::ALL.iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            preset_button_rect(l, index),
            preset.title(),
            active_preset == Some(*preset),
            Target::SegmentPreset(index),
        );
    }
    draw_text(
        hdc,
        l,
        "Presets",
        10,
        400,
        SEGOE,
        TEXT_MUTED,
        l.rect((800, 132, 100, 26)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        &format!("Frame rate  ·  {} fps", state.settings.fps),
        12,
        500,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((604, 164, 312, 16)),
        DT_SINGLE,
    );
    let fps_index = FPS_CHOICES
        .iter()
        .position(|&fps| fps == state.settings.fps)
        .unwrap_or(2);
    for (index, fps) in FPS_CHOICES.iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            fps_segment_rect(l, index),
            &format!("{fps} fps"),
            index == fps_index,
            Target::SegmentFps(index),
        );
    }
    draw_text(
        hdc,
        l,
        &format!("Bitrate  ·  {} Mbit/s", state.settings.bitrate_mbps),
        12,
        500,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((604, 216, 312, 16)),
        DT_SINGLE,
    );
    let bitrate_index = BITRATE_CHOICES
        .iter()
        .position(|&bitrate| bitrate == state.settings.bitrate_mbps)
        .unwrap_or(2);
    for (index, bitrate) in BITRATE_CHOICES.iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            bitrate_segment_rect(l, index),
            &bitrate.to_string(),
            index == bitrate_index,
            Target::SegmentBitrate(index),
        );
    }
    draw_text(
        hdc,
        l,
        &format!(
            "Maximum size  ·  {} x {}",
            state.settings.max_width, state.settings.max_height
        ),
        12,
        500,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((604, 268, 312, 16)),
        DT_SINGLE,
    );
    let size_index = MAX_SIZE_CHOICES
        .iter()
        .position(|&(width, height)| {
            (width, height) == (state.settings.max_width, state.settings.max_height)
        })
        .unwrap_or(1);
    for (index, label) in ["720p", "1080p", "1440p", "4K"].iter().enumerate() {
        paint_segment(
            hdc,
            state,
            l,
            max_size_segment_rect(l, index),
            label,
            index == size_index,
            Target::SegmentMaxSize(index),
        );
    }
    paint_toggle_row(
        hdc,
        state,
        l,
        adaptive_row_rect(l),
        "Adaptive quality (Auto)",
        "Lower bitrate if frames drop.",
        state.settings.adaptive,
        Target::Toggle(ToggleId::Adaptive),
    );

    // Viewer card.
    let viewer = l.rect((588, 386, 344, 200));
    fill_round_border(hdc, viewer, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Viewer",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((604, 396, 200, 22)),
        DT_SINGLE,
    );
    let viewer_toggles = [
        (
            ToggleId::ViewerFullscreen,
            "Open full screen",
            "Start the viewer borderless full screen.",
            state.settings.viewer_fullscreen,
        ),
        (
            ToggleId::SoftwareDecoder,
            "Software decoder",
            "Fallback when hardware decoding fails.",
            state.settings.software_decoder,
        ),
        (
            ToggleId::Audio,
            "System audio",
            "Play host audio in the viewer.",
            state.settings.audio,
        ),
        (
            ToggleId::Clipboard,
            "Clipboard sync",
            "Share copied text both ways.",
            state.settings.clipboard,
        ),
    ];
    for (index, (toggle, title, description, on)) in viewer_toggles.iter().enumerate() {
        paint_toggle_row(
            hdc,
            state,
            l,
            viewer_row_rect(l, index as i32),
            title,
            description,
            *on,
            Target::Toggle(*toggle),
        );
    }
}

/// Mouse & keyboard tab: only options for Share input and Use input. Remote desktop host and
/// viewer options live on the other tab.
fn paint_mouse_settings(hdc: HDC, state: &AppState, l: Layout) {
    let card = settings_mouse_card(l);
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Mouse & keyboard",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 108, 400, 22)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Used by Share input and Use input. Share input can start at sign-in when Share input at sign-in is on.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((244, 134, 660, 22)),
        DT_WRAP,
    );
    paint_toggle_row(
        hdc,
        state,
        l,
        desk_settings_row_rect(l),
        "Allow another PC",
        "Accept mouse & keyboard links on the local network.",
        state.settings.desk_allow_lan,
        Target::Toggle(ToggleId::DeskAllowLan),
    );
    paint_toggle_row(
        hdc,
        state,
        l,
        desk_audio_row_rect(l),
        "System audio",
        "Send this PC's sound while it shares input, and play the sharing PC's sound with Use input.",
        state.settings.desk_audio,
        Target::Toggle(ToggleId::DeskAudio),
    );
    draw_text(
        hdc,
        l,
        "The desk link uses TCP port 4260 and the same pairing code as remote desktop.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((244, 284, 660, 20)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Change the code with New code on the Share or Share input page. Running sharing restarts with it.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((244, 306, 660, 20)),
        DT_SINGLE,
    );
}

// ───────────────────────────── recent PCs ─────────────────────────────

/// Paints the Recent PCs card shared by the Connect and Use input pages.
fn paint_recent_card(hdc: HDC, state: &AppState, l: Layout) {
    let card = recent_card(l);
    fill_round_border(hdc, card, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Recent PCs",
        14,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 368, 300, 20)),
        DT_SINGLE,
    );
    let indices = crate::app_ui::recent_indices(state, state.page == Page::UseInput);
    if indices.is_empty() {
        draw_text(
            hdc,
            l,
            "No recent PCs yet. Connect to a PC and it appears here; Wake sends a Wake-on-LAN packet when its MAC address is known.",
            12,
            400,
            SEGOE,
            TEXT_SECONDARY,
            l.rect((244, 394, 660, 64)),
            DT_WRAP,
        );
        return;
    }
    for (pos, &index) in indices.iter().enumerate() {
        let pc = &state.recent[index];
        let row = recent_row_rect(l, pos);
        let target = Target::RecentPc(index);
        let hover = state.hot == Some(target);
        if hover {
            fill_round(hdc, row, l.px(6), ROW_HOVER);
        }
        let text = if pc.name.is_empty() || pc.name.eq_ignore_ascii_case(&pc.address) {
            pc.address.clone()
        } else {
            format!("{}  ·  {}", pc.name, pc.address)
        };
        draw_text(
            hdc,
            l,
            &text,
            12,
            500,
            SEGOE,
            TEXT_PRIMARY,
            RECT {
                left: row.left + l.px(6),
                top: row.top,
                right: row.right - l.px(6),
                bottom: row.bottom,
            },
            DT_SINGLE,
        );
        paint_focus_ring(hdc, l, state, target, row, l.px(6));
        let wake = recent_wake_rect(l, pos);
        paint_action_button(
            hdc,
            state,
            l,
            wake,
            "Wake",
            Target::WakeRecent(index),
            ButtonKind::Secondary,
        );
    }
}

// ───────────────────────────── settings tools tab ─────────────────────────────

fn paint_tools_settings(hdc: HDC, state: &AppState, l: Layout) {
    // Updates and administrator card.
    let updates = tools_updates_card(l);
    fill_round_border(hdc, updates, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Updates",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 108, 200, 22)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        &format!("RustUnion {}", crate::update_check::current_version()),
        13,
        500,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 136, 312, 18)),
        DT_SINGLE,
    );
    let update = state.update_snapshot();
    let status_text = crate::app_ui::update_status_text(&update.phase);
    let status_color = match &update.phase {
        UpdatePhase::Done(crate::update_check::UpdateStatus::Newer { .. }) => ACCENT,
        UpdatePhase::Done(crate::update_check::UpdateStatus::Failed(_)) => ERROR,
        _ => TEXT_SECONDARY,
    };
    draw_text(
        hdc,
        l,
        &status_text,
        12,
        400,
        SEGOE,
        status_color,
        l.rect((244, 162, 312, 66)),
        DT_WRAP,
    );
    paint_action_button(
        hdc,
        state,
        l,
        check_updates_button_rect(l),
        "Check for updates",
        Target::CheckUpdates,
        ButtonKind::Secondary,
    );
    let newer = matches!(
        update.phase,
        UpdatePhase::Done(crate::update_check::UpdateStatus::Newer { .. })
    );
    if newer {
        paint_action_button(
            hdc,
            state,
            l,
            open_download_button_rect(l),
            "Download page",
            Target::OpenDownload,
            ButtonKind::Primary,
        );
    }
    draw_text(
        hdc,
        l,
        "Administrator",
        14,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((244, 294, 200, 20)),
        DT_SINGLE,
    );
    let admin_text = if state.elevated {
        "Running as administrator. Elevated windows can be controlled."
    } else {
        "Running as standard user. Elevated windows and UAC prompts stay on this PC."
    };
    draw_text(
        hdc,
        l,
        admin_text,
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((244, 320, 312, 48)),
        DT_WRAP,
    );
    if !state.elevated {
        paint_action_button(
            hdc,
            state,
            l,
            restart_admin_button_rect(l),
            "Restart as administrator",
            Target::RestartAdmin,
            ButtonKind::Secondary,
        );
        draw_text(
            hdc,
            l,
            "RustUnion closes and opens again after UAC.",
            10,
            400,
            SEGOE,
            TEXT_MUTED,
            l.rect((244, 422, 312, 16)),
            DT_SINGLE,
        );
    }

    // Diagnostics card.
    let diag = tools_diag_card(l);
    fill_round_border(hdc, diag, l.px(12), CARD_BG, CARD_BORDER, l.px(1).max(1));
    draw_text(
        hdc,
        l,
        "Diagnostics",
        15,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((604, 108, 200, 22)),
        DT_SINGLE,
    );
    draw_text(
        hdc,
        l,
        "Run local checks for codecs, ports, files and logs. Nothing leaves this PC.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((604, 136, 312, 54)),
        DT_WRAP,
    );
    paint_action_button(
        hdc,
        state,
        l,
        run_selftest_button_rect(l),
        "Run self-test",
        Target::RunSelfTest,
        ButtonKind::Primary,
    );
    paint_action_button(
        hdc,
        state,
        l,
        view_log_button_rect(l),
        "View log",
        Target::ViewLog,
        ButtonKind::Secondary,
    );
    draw_text(
        hdc,
        l,
        "The log keeps the last 300 lines from this run. Copy or clear them here or in the log view.",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((604, 264, 312, 50)),
        DT_WRAP,
    );
    paint_action_button(
        hdc,
        state,
        l,
        copy_log_button_rect(l),
        "Copy log",
        Target::CopyLog,
        ButtonKind::Secondary,
    );
    paint_action_button(
        hdc,
        state,
        l,
        clear_log_button_rect(l),
        "Clear log",
        Target::ClearLog,
        ButtonKind::Secondary,
    );
}

// ───────────────────────────── log and self-test modals ─────────────────────────────

fn paint_log_modal(hdc: HDC, state: &AppState, l: Layout, modal: &LogModal) {
    let card = modal_card(l);
    fill_round_border(hdc, card, l.px(14), CARD_BG, ACCENT, l.px(2).max(1));
    draw_text(
        hdc,
        l,
        "Log",
        16,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((248, 96, 400, 22)),
        DT_SINGLE,
    );
    let total = crate::logbuf::len();
    draw_text(
        hdc,
        l,
        &format!("{total} line(s) from this run - scroll with the mouse wheel."),
        11,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((248, 122, 600, 16)),
        DT_SINGLE,
    );
    let end = total.saturating_sub(modal.scroll_from_bottom);
    let start = end.saturating_sub(LOG_MODAL_LINES);
    if start == end {
        draw_text(
            hdc,
            l,
            "No log lines yet.",
            12,
            400,
            SEGOE,
            TEXT_SECONDARY,
            l.rect((248, 146, 400, 18)),
            DT_SINGLE,
        );
    } else {
        let lines = crate::logbuf::lines_range(start, end);
        for (index, line) in lines.iter().enumerate() {
            let y = 142 + index as i32 * 15;
            let color = if line.contains("ERROR") {
                ERROR
            } else if line.contains("WARN") {
                ACCENT
            } else {
                TEXT_SECONDARY
            };
            draw_text(
                hdc,
                l,
                line,
                11,
                400,
                CONSOLAS,
                color,
                l.rect((248, y, 664, 15)),
                DT_SINGLE,
            );
        }
    }
    paint_action_button(
        hdc,
        state,
        l,
        modal_copy_rect(l),
        "Copy log",
        Target::CopyLog,
        ButtonKind::Secondary,
    );
    paint_action_button(
        hdc,
        state,
        l,
        modal_clear_rect(l),
        "Clear log",
        Target::ClearLog,
        ButtonKind::Secondary,
    );
    paint_action_button(
        hdc,
        state,
        l,
        modal_close_rect(l),
        "Close",
        Target::CloseModal,
        ButtonKind::Primary,
    );
}

fn paint_diag_modal(hdc: HDC, state: &AppState, l: Layout, checks: &[crate::diagnostics::Check]) {
    let card = modal_card(l);
    fill_round_border(hdc, card, l.px(14), CARD_BG, ACCENT, l.px(2).max(1));
    draw_text(
        hdc,
        l,
        "Self-test results",
        16,
        600,
        SEGOE,
        TEXT_PRIMARY,
        l.rect((248, 96, 400, 22)),
        DT_SINGLE,
    );
    let failed = checks.iter().filter(|check| !check.ok).count();
    let summary = if failed == 0 {
        "All checks passed.".to_string()
    } else {
        format!("{failed} check(s) need attention.")
    };
    draw_text(
        hdc,
        l,
        &summary,
        11,
        500,
        SEGOE,
        if failed == 0 { SUCCESS } else { ERROR },
        l.rect((248, 122, 600, 16)),
        DT_SINGLE,
    );
    for (index, check) in checks.iter().take(10).enumerate() {
        let top = 150 + index as i32 * 38;
        let headline = format!(
            "{}  ·  {}",
            if check.ok { "OK" } else { "PROBLEM" },
            check.name
        );
        draw_text(
            hdc,
            l,
            &headline,
            12,
            600,
            SEGOE,
            if check.ok { TEXT_PRIMARY } else { ERROR },
            l.rect((248, top, 664, 17)),
            DT_SINGLE,
        );
        let detail = match &check.hint {
            Some(hint) => format!("{} - {hint}", check.detail),
            None => check.detail.clone(),
        };
        draw_text(
            hdc,
            l,
            &detail,
            11,
            400,
            SEGOE,
            TEXT_SECONDARY,
            l.rect((248, top + 17, 664, 16)),
            DT_SINGLE,
        );
    }
    paint_action_button(
        hdc,
        state,
        l,
        modal_close_rect(l),
        "Close",
        Target::CloseModal,
        ButtonKind::Primary,
    );
}

// ───────────────────────────── approval prompt ─────────────────────────────

/// Paints the modal prompt for an incoming viewer or Use input connection over the page.
fn paint_approval(hdc: HDC, state: &AppState, l: Layout, pending: &PendingApproval) {
    let card = approval_card(l);
    fill_round_border(hdc, card, l.px(14), CARD_BG, ACCENT, l.px(2).max(1));
    let name = crate::winutil::truncate_utf8(&pending.name, 40);
    draw_text(
        hdc,
        l,
        &pending.kind.question(name),
        16,
        600,
        SEGOE,
        TEXT_PRIMARY,
        RECT {
            left: card.left + l.px(24),
            top: card.top + l.px(22),
            right: card.right - l.px(24),
            bottom: card.top + l.px(76),
        },
        DT_WRAP,
    );
    draw_text(
        hdc,
        l,
        "Check that this code matches the one on the other PC:",
        12,
        400,
        SEGOE,
        TEXT_SECONDARY,
        l.rect((280, 264, 400, 18)),
        DT_SINGLE,
    );
    let code_box = l.rect((280, 290, 400, 62));
    fill_round_border(
        hdc,
        code_box,
        l.px(10),
        INPUT_BG,
        INPUT_BORDER,
        l.px(1).max(1),
    );
    draw_text(
        hdc,
        l,
        &pending.code,
        30,
        700,
        CONSOLAS,
        ACCENT,
        code_box,
        DT_CENTERED,
    );
    let deny = approval_deny_rect(l);
    let deny_hover = state.hot == Some(Target::ApprovalDeny);
    let deny_pressed = deny_hover && state.pressed == Some(Target::ApprovalDeny);
    paint_button(
        hdc,
        l,
        deny,
        "Deny",
        ButtonKind::Secondary,
        deny_hover,
        deny_pressed,
    );
    paint_focus_ring(hdc, l, state, Target::ApprovalDeny, deny, l.px(8));
    let approve = approval_approve_rect(l);
    let approve_hover = state.hot == Some(Target::ApprovalApprove);
    let approve_pressed = approve_hover && state.pressed == Some(Target::ApprovalApprove);
    paint_button(
        hdc,
        l,
        approve,
        "Approve",
        ButtonKind::Primary,
        approve_hover,
        approve_pressed,
    );
    paint_focus_ring(hdc, l, state, Target::ApprovalApprove, approve, l.px(8));
}

/// Paints the whole app window for `state`.
pub(crate) fn paint(_hwnd: HWND, hdc: HDC, state: &AppState) {
    let l = Layout::new(state.dpi);
    let width = state.client_w.max(1);
    let height = state.client_h.max(1);
    fill_rect(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        BG,
    );
    paint_sidebar(hdc, state, l);
    paint_header(hdc, state, l);
    match state.page {
        Page::Share => paint_share(hdc, state, l),
        Page::Connect => paint_connect(hdc, state, l),
        Page::Displays => paint_displays(hdc, state, l),
        Page::ShareInput => paint_share_input(hdc, state, l),
        Page::UseInput => paint_use_input(hdc, state, l),
        Page::Settings => paint_settings(hdc, state, l),
    }
    paint_footer(hdc, state, l);
    if let Some(modal) = &state.log_modal {
        paint_log_modal(hdc, state, l, modal);
    }
    if let Some(checks) = &state.diag_modal {
        paint_diag_modal(hdc, state, l, checks);
    }
    if let Some(pending) = &state.pending_approval {
        paint_approval(hdc, state, l, pending);
    }
}
